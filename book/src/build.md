# Build & Toolchain

minix.rs builds as a single Cargo workspace. The non-Cargo steps are fetching the prebuilt Limine
binary and, for the C programs in the root filesystem, building the musl fork into a sysroot with
`tools/build-musl.sh` (or pointing the build at the minix.rs SDK — see
[The C toolchain and the musl port](libc/overview.md)); `kernel/build.rs` then compiles and links
the C programs itself. A host tool, `tools/mkimage`, writes the boot disk image, and
`tools/qemu-run.sh` runs it and launches QEMU.

## Prerequisites

- **Rust nightly**, pinned in `rust-toolchain.toml` (a bare `nightly` would let new lints or fmt
  rules break the build with no code change).
- **QEMU** with `qemu-system-aarch64`.
- **aarch64 UEFI firmware** (edk2 / OVMF). `tools/qemu-run.sh` auto-detects it in common locations,
  or set `QEMU_EFI_AARCH64=/path/to/edk2-aarch64-code.fd`.

## Quick start

```sh
# Fetch the pinned Limine release into external/limine/dist/, checked against the
# SHA-256 in the Makefile. Optional: the runner does this before every image build.
make -C external/limine

# Build the kernel for aarch64 (the primary target)
cargo kernel-aarch64

# Build + boot under QEMU. The kernel runs indefinitely once EL0 starts, so a
# timeout is mandatory. Redirect to a file when you need to grep the log.
# Budget ~8 s for the rebuild, the disk image and UEFI firmware startup before
# the kernel's first byte -- `timeout 8` can yield a log with no kernel output
# at all. A boot meant to be checked with `tools/check-boot-log.sh` is given
# 60 s, and is taken in the flavour CI builds: `MINIXRS_SDK=/nonexistent`
# selects the in-tree musl build of the C programs even when a minix.rs SDK is
# installed (CI gives each full boot 180 s). It needs far less: the boot runs
# its proofs, comes to REST, and prints nothing more -- on the machine it was
# measured on the last required line, `minix.rs init: battery ok`, arrives
# about 25 s after `cargo run` starts, most of that the host's waiting (the
# firmware, the feeder's pauses, the typing) rather than the guest's work. A
# checked boot is FED its console input -- stdin is tools/feed-console.sh,
# pointed at the log the boot is writing (see "Feeding the console" below) --
# and TYPED AT: tools/screendump.sh runs beside it, types a line on the
# keyboard and checks the screen (see "The screen check" below). Without the
# second script the boot never finishes its proofs, and loses the three marker
# lines only a key can cause and init's `battery ok` with them.
tools/screendump.sh disk.log screen.ppm &
dumper=$!
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  < <(tools/feed-console.sh disk.log) > disk.log 2>&1
wait "$dumper"
tools/check-boot-log.sh gpu disk.log

# A boot with the demo stubs A-D: --features boot-stubs turns them on (they are
# off by default). Build first -- the feature rebuilds the kernel and PM. The
# short unfed form below is the one CI runs, checked against the stubs' own
# marker file. See "Boot stubs" under Cargo workspace below.
MINIXRS_SDK=/nonexistent cargo kernel-aarch64 --features boot-stubs
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  --features boot-stubs > stubs.log 2>&1
tools/check-boot-log.sh stubs stubs.log
```

`cargo run` invokes the cargo runner (`tools/qemu-run.sh`), which builds one GPT disk image —
`target/disk.img`, written by the host tool `tools/mkimage`: a FAT32 ESP holding Limine, its
configuration and the freshly built kernel, plus the root filesystem partition — and boots QEMU with
that image as its only drive (see [Boot](boot/overview.md#disk-image-and-qemu) for the image layout
and the exact QEMU command). The firmware loads the kernel from the disk and MFS mounts its root
from the same disk through `virtio-blk`, the one driver that can serve it. `MINIXRS_ROOT=rootless`
in the environment builds the image without the root partition instead, so `virtio-blk` declines it
and MFS mounts nothing; `MINIXRS_ROOT=nodisk` puts the disk where only the firmware can see it, with
the same end. Both are for running by hand (see
[The root device](boot/overview.md#the-root-device)). The image is rebuilt on every run; to boot one
again as it was left — the persistence proof — see
[Booting the same image twice](boot/overview.md#booting-the-same-image-twice). Every boot also has a
display that nothing shows unless asked — a virtio GPU, or `ramfb` with `MINIXRS_FB=ramfb`, which is
the other machine CI boots — and a keyboard; `MINIXRS_DISPLAY=window` opens a window that shows the
one and types at the other (see [The screen](#the-screen)). Early serial output looks like:

```text
minix.rs booting on aarch64
[limine] base revision 6 el=1
HHDM offset: 0xffff000000000000
```

## Cargo workspace

The root `Cargo.toml` declares every crate as a workspace member: `kernel`, `kernel-shared`,
`minixrs-ipc`, `minixrs-abi-note`, `server-rt`, the six `servers/*`, `drivers/{driver-rt,tty,memory,
virtio-blk,virtio-console,virtio-input,virtio-net,virtio-gpu}` and `fs/mfs`,
`userland/{init,battery,worker,bigprog}`, the umbrella crate `minixrs`, and the four host tools
`tools/{gen-c-headers,mkfs-mfs,mkimage,fbcheck}`. Three more members are still empty stubs:
`fs/pfs`, `userland/sh` and `userland/coreutils`. The C programs `userland/hello`,
`userland/fileio`, `userland/args`, `userland/spawn` and `userland/fds` are not Cargo members;
`kernel/build.rs` builds them, one per row of its `C_PROGRAMS` table
([Adding a C program](./libc/overview.md#adding-a-c-program)).

The kernel builds against the **builtin `aarch64-unknown-none` target** — not a custom JSON spec.
`.cargo/config.toml` wires the details:

```toml
[target.aarch64-unknown-none]
runner   = "tools/qemu-run.sh"
rustflags = ["-C", "link-arg=-Tkernel/src/arch/aarch64/linker.ld"]

[alias]
kernel-aarch64 = "build -p minixrs-kernel --target aarch64-unknown-none --release"
```

The `x86_64-unknown-none` target block is scaffolding for the planned port; the kernel does not boot
on x86_64 yet. There is deliberately **no `kernel-x86_64` alias** — `forced-target` (below) pins the
kernel to aarch64 and overrides the `--target` in an alias, so one would silently build aarch64
rather than fail. Phase 8 must relax `forced-target` before adding it back.

### Assembly and the boot image (`kernel/build.rs`)

The kernel's `build.rs` does two build-time jobs:

- **Assembly** — it assembles the kernel's `.S` files with `clang` and passes the resulting objects
  straight to the linker. When `CARGO_CFG_TARGET_OS != "none"` it instead emits a `cargo::error=`
  line and stops, because a host build of the kernel is always a mistake (see
  [The kernel is not host-buildable](#the-kernel-is-not-host-buildable)). The demo-stub blob
  `user_stub.S` is assembled only when the `boot-stubs` feature is on (see
  [Boot stubs](#boot-stubs-boot-stubs-feature)).
- **Boot-image packing** — it builds each boot server for the custom EL0 user target
  `tools/targets/aarch64-unknown-minixrs.json` (via `-Zbuild-std`) into one shared nested
  `CARGO_TARGET_DIR` (`target/minixrs-user`, so `core`/`alloc` are compiled once rather than per
  crate), checks each ELF carries the minixrs identity note, packs them into the MXBI archive
  (`pack_mxbi`), and emits `BOOT_IMAGE_PATH` for the kernel to `include_bytes!`. There is no
  separate `mkbootimage` tool. See [Boot](boot/overview.md) for the archive format and module set.
  The root filesystem image is not packed: the script builds it and writes it to `rootfs.img` in the
  cargo profile directory that holds the kernel ELF — outside `OUT_DIR`, which is unusual for a
  build script, because that is the one place the runner can find it from the kernel path it is
  handed. The runner passes it to `tools/mkimage` as the root partition's contents (see
  [The disk image](boot/overview.md#the-disk-image)).

### Boot stubs (`boot-stubs` feature)

A kernel built with the **`boot-stubs` cargo feature** installs four hand-written EL0 demo stubs A–D
at boot — a live regression battery for the IPC primitives from a process with no runtime (A↔B
ping-pong, and A's bad-pointer probes that the kernel must answer `EFAULT`), SCHED delegation (C),
and the VM page-fault / SIGSEGV path (D). **The feature is off by default**, and `--features
boot-stubs` turns it on. It was on by default until pre-Phase-7 chunk 6, and went off for one
reason: stubs A, B and C never block — A and B ping-pong, C sends a kernel call in a loop — so a
boot that has them always has something runnable, never reaches the kernel's idle loop, and can
never come to rest. The default boot is now required to idle (`[idle] wake ok` is one of its
markers). The stubs are still the only exercise of what they exercise, so CI keeps one short boot
with them on ([CI](#ci)), checked against a marker file of its own: the eleven lines only the stubs
cause. `--no-default-features` is still accepted and changes nothing, since the default feature list
is empty.

The feature lives on two crates — the **kernel** (gates the stub code in `arch::aarch64::userland`)
and **PM** (decides whether the stubs' `mproc` slots are seeded). Because `build.rs` builds each
server in a *separate* nested cargo invocation with its own feature resolution, it reads
`CARGO_FEATURE_BOOT_STUBS` and, when the kernel has the stubs, passes `--features boot-stubs` to the
nested PM build too — keeping the two in lockstep. The feature is intentionally **not** placed on
`kernel-shared`: a shared crate's feature is enabled for every dependent (`minixrs-ipc`,
`server-rt`) once any one of them asks for it — cargo *feature unification* — so it could not be
kept off there. So `NR_STUB_PROCS` (= 4) and `FORK_POOL_BASE` (= 20) are constant regardless of the
feature — a default boot leaves proc slots 16–19 reserved and empty; it does not renumber the fork
pool, which is slots 20–63 either way.

The stubs address five processes by boot endpoint — A, B, PM, VM and the `SYSTEM` task — and
`user_stub.S` defines none of those numbers. `build.rs` computes each as `boot_endpoint` of the
process's constant in `kernel-shared/src/com.rs` and passes it to `clang` as a `-D` define
(`ENDPOINT_A`, `ENDPOINT_B`, `ENDPOINT_PM`, `ENDPOINT_VM`, `ENDPOINT_SYS`), for that file only; the
file is preprocessed, and an `#error` at its head refuses to assemble it without all five. So a boot
slot added below the stubs, which moves their slots, moves their endpoints with no edit to the
assembly. The call numbers the stubs send (`PM_FORK`, `VM_BRK` and the rest) are literals in the
file: they are part of the frozen ABI and do not move.

### The tick trace (`tick-trace` feature)

Another kernel feature, **`tick-trace`, is off by default**. A kernel built with it writes one byte
to the UART on every timer tick that finds a process running — the first byte of that process's
name, or `?` — which makes preemption visible as it happens:

```sh
# the default boot, stub-free
timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release --features tick-trace
# with the demo stubs on as well
timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  --features boot-stubs,tick-trace
```

It is a debugging aid for a boot run by hand and nothing else. The bytes go out on the same serial
line as the console and the kernel's trace lines, wherever the tick happens to fall, so they land in
the middle of console lines. No marker file, script or CI job sets the feature, and a log made with
it is not one to check: a console-line marker can be split by a tick byte, and
[the screen check](#the-screen-check) fails on such a log by design, since it passes over no byte.
Until pre-Phase-7 chunk 4 the byte was printed by every kernel, and the checks carried allowances
for it; a default build now prints none.

## The kernel is not host-buildable

`minixrs-kernel` compiles for `target_os = "none"` and nothing else: the ELF-only `link_section`
attributes, the `_start` entry path, the panic handler, and the assembled `.S` objects all require
it. It used to collapse to an empty `fn main() {}` on the host so that `cargo check --workspace`
stayed green — at the cost of hiding every module behind `#[cfg(target_os = "none")]`, and therefore
hiding all 48 kernel source files from every lint gate. That arrangement is gone.

Rather than hide the crate from workspace commands, `kernel/Cargo.toml` pins its build target:

```toml
cargo-features = ["per-package-target"]

[package]
forced-target = "aarch64-unknown-none"

[[bin]]
name = "minixrs-kernel"
path = "src/main.rs"
test = false      # no_std/no_main: a --test build needs the `test` crate (std)
bench = false
```

Every cargo invocation therefore cross-compiles the kernel instead of failing on it — bare or
`--workspace`, and from any IDE:

```sh
cargo check --workspace --all-targets     # ok: kernel cross-compiled
cargo clippy --workspace --all-targets    # ok, and it genuinely LINTS kernel code
cargo test --workspace                    # ok: kernel has no test target
```

That last point is the payoff: kernel code is now visible to the lint gates instead of merely hidden
from them. `forced-target` wins even over an explicit `--target x86_64-apple-darwin`, so a host
build is unreachable, and no `--exclude` or per-developer editor setting is required.

Three things to know:

- **`per-package-target` is unstable**
  ([cargo#9406](https://github.com/rust-lang/cargo/issues/9406)), hence the `cargo-features` opt-in
  and the nightly pin in `rust-toolchain.toml`. If a future bump drops it, cargo fails loudly on the
  manifest; the fallback is a workspace `default-members` list omitting `"kernel"`.
- **`test = false` is required.** Without it, `cargo check --all-targets` builds a phantom test
  harness for the kernel bin and fails with `E0463: can't find crate for test`.
- `build.rs`'s `cargo::error=` and `main.rs`'s `#[cfg(not(target_os = "none"))] compile_error!` are
  now unreachable defense-in-depth, kept in case `forced-target` ever stops applying.

No `cfg(target_os = ...)` gates remain under `kernel/src/`.

The `cfg_attr(target_os = "minixrs", …)` attributes in `servers/*` and `userland/*` are a different
thing: those crates *are* host-built and host-tested, and the attribute only hides an ELF section
specifier from a Mach-O host. (They keyed on `target_os = "none"` until M1 moved the user-space
binaries onto the `aarch64-unknown-minixrs` target.)

## Host tests

Logic that can run off-target lives in `kernel-shared` and in the host-testable server crates:

```sh
cargo test -p minixrs-kernel-shared
cargo test -p minixrs-gen-c-headers    # the C ABI header generator
cargo test -p minixrs-mkimage          # the disk-image writer, read back by independent readers
cargo test -p minixrs-tty              # the console renderer and the keymap, and the input ring
cargo test -p minixrs-virtio-input     # the keyboard driver's pure half: bring-up verdicts, events
cargo test -p minixrs-virtio-net       # the network driver's pure half: features, layout, frames
cargo test -p minixrs-virtio-gpu       # the GPU driver's pure half: commands, layout, the flush
cargo test -p minixrs-fbcheck          # the screen check and the typist, against a mock QMP
```

There is no `#[cfg(test)]` code under `kernel/src/` — the crate cannot be host-tested and in-QEMU
test infrastructure does not exist yet, so such tests would never run. Pure predicates over shared
ABI types belong in `kernel-shared` instead (`user_va_ok` in `kernel-shared/src/message.rs` is the
worked example); hardware and raw-pointer behaviour stays in the kernel. QEMU is the primary
verification for kernel code, and CI smoke-boots it (below).

## CI

`.github/workflows/ci.yml` runs on every PR and on pushes to `main`. It has thirteen jobs. Eleven
are gates that run in parallel — the same eleven the repository's `docs/conventions/ci.md` counts;
`qemu-smoke` and `miri` first wait on `boot-scope`, which is a classifier rather than a gate, and
`sonar` waits on `coverage`:

| Job             | Blocking? | What it checks                                                                                                                                                                                                          |
| --------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `fmt`           | yes       | `cargo fmt --all --check` (covers the kernel too), `dprint check`, the markdown link checker, and the network-capture checker's self-test                                                                               |
| `clippy`        | yes       | `cargo clippy --workspace --exclude minixrs-kernel --all-targets -- -D warnings` (host target; kernel excluded for runner cost, see below); the MFS server's bin; `cargo doc -D warnings` for the five published crates |
| `clippy-kernel` | yes       | `cargo clippy -p minixrs-kernel --target aarch64-unknown-none -- -D warnings`, twice: default features (stub-free) and `--features boot-stubs`                                                                          |
| `c-headers`     | yes       | regenerates the C ABI headers from `kernel-shared` and compiles them with `clang -std=c11 -fsyntax-only` (host + both musl triples)                                                                                     |
| `audit`         | yes       | `cargo-audit` advisory scan                                                                                                                                                                                             |
| `deny`          | yes       | `cargo-deny` (licenses / bans, config in `deny.toml`)                                                                                                                                                                   |
| `dco`           | yes       | every commit in the PR carries a `Signed-off-by:` trailer (pull requests only)                                                                                                                                          |
| `geiger`        | advisory  | `unsafe` surface report (per package, kernel filtered out)                                                                                                                                                              |
| `miri`          | advisory  | UB check on the host-testable crates                                                                                                                                                                                    |
| `boot-scope`    | —         | classifies the change with `tools/boot-relevant.sh`; `qemu-smoke` and `miri` skip when it says docs-only                                                                                                                |
| `qemu-smoke`    | yes       | boots the kernel four times — the default machine, a reboot of that image, the `ramfb` machine, the demo stubs — greps the serial logs, types, checks the screen and the network captures                               |
| `coverage`      | yes       | `cargo-llvm-cov` → `lcov.info` (kernel excluded)                                                                                                                                                                        |
| `sonar`         | —         | feeds LCOV to SonarQube Cloud                                                                                                                                                                                           |

Notes: CI's `clippy` and `coverage` exclude the kernel for **runner cost, not correctness** —
`forced-target` means they could build it, but only by having the x86 runner cross-assemble the `.S`
files and run one nested build per entry of `kernel/build.rs`'s `servers` array on a blocking gate.
So **`clippy-kernel` is the only CI job that compiles kernel code** (a local `cargo clippy
--workspace` does lint it) — which is why it blocks and runs on a native `ubuntu-24.04-arm` runner.
It passes no `--all-targets`: the kernel is `no_std`/`no_main`, so there is no test harness to
build. `qemu-smoke` (also `ubuntu-24.04-arm`) boots four times, each with its root on the disk: the
default machine for 180 s, then a 90 s reboot of the image that boot wrote
(`MINIXRS_VBLK_IMAGE=target/disk.img`), then the firmware-framebuffer machine (`MINIXRS_FB=ramfb`)
for 180 s on a fresh image, and last a 90 s boot of a kernel built with `--features boot-stubs`. The
order is load-bearing: the third boot rebuilds `target/disk.img`, so the reboot has to come before
it. The two full boots — the first and the third — are
[fed their console input](#feeding-the-console) and [typed at](#typing-and-the-typed-look); the
reboot and the stubs boot are neither. It requires exit status 124 of all four — the `timeout(1)`
status a healthy, never-exiting kernel must produce. It then runs `tools/check-boot-log.sh
<gpu|reboot|ramfb|stubs> <log>` on each log, in that order. The two full boots are checked against
the common marker files `tests/qemu-boot.expected` / `.forbidden` plus their machine's own pair
(`tests/qemu-boot.gpu.*` or `tests/qemu-boot.ramfb.*`); the reboot is checked against
`tests/qemu-boot.reboot.*` alone; the stubs boot against `tests/qemu-boot.stubs.expected`, with
`tests/qemu-boot.stubs.forbidden`, the common forbidden file and the default machine's. (The first
boot's files keep the name `disk` — `qemu-disk.log`, `fb-disk.*`, `net-disk.pcap` — though its check
is `gpu`. Until pre-Phase-7 chunk 9 the third boot was of a disk with no root partition, on which
MFS mounted a ramdisk; that root is retired and no CI boot is without a disk root. Until pre-Phase-7
chunk 6 there were three boots and each full one was given 1200 s: the demo stubs ran in every boot
and the proofs' fork rotation never ended, so a boot took minutes to reach its last marker and never
came to rest.) Since slice 6.7 each full boot is also [screen-checked](#the-screen-check), and since
slice 6.8 typed at by the same script: `tools/screendump.sh` runs beside it, and the job fails like
a missing marker unless the script exits 0 **and** its output holds both verdicts — a `typed=yes` on
an `ok` or `early` line and an `ok … scrolled=yes`, which one line normally carries. The two are
looked for as text as well as through the exit status, so that a script which somehow exited 0
without having typed cannot pass. The dumps it took (`fb-disk.ppm` and `fb-ramfb.ppm`, and the typed
look's copies `fb-disk.typed.ppm` and `fb-ramfb.typed.ppm`) and its output are uploaded with the
four logs. Since slice 6.9 every boot also leaves a capture of what crossed
[the network card](boot/overview.md#the-network-card) — each boot names its own, `net-disk.pcap`,
`net-reboot.pcap`, `net-ramfb.pcap` and `net-stubs.pcap`, because the runner deletes an earlier
capture at the same path — and a step after the log check runs `tools/check-netdump.py` on the two
full boots', one taken through `SYS_DEVIO` and one through a mapped page. It fails the job unless
each holds the driver's boot frame, byte for byte, and slirp's reply after it; the four captures are
uploaded with the logs. The checker's `--self-test` runs in `fmt`, beside the link checker's. There
is no separate `cargo test` job: the host tests run inside `coverage`. Keep the expectations
timing-robust (first occurrences, never counts), because CI's runner and a local machine run the
boot at different speeds. `Cargo.lock` is committed so `audit` / `deny` are reproducible, and
third-party actions are pinned to commit SHAs.

## Generated C headers

The musl fork's view of the minix.rs ABI is **generated, never committed** (phase-5 decision D8):
`tools/gen-c-headers` depends on `kernel-shared` as an ordinary Rust crate and prints C from the
live constants, so the Rust and C views cannot drift.

```sh
cargo gen-c-headers                 # -> target/gen-c-headers/
cargo gen-c-headers /some/sysroot   # explicit output directory
cargo gen-c-headers --stdout        # eyeball the output
```

It emits `include/minixrs/{ipc,com,callnr,errno}.h`, plus two artifacts that make the CI gate real:
`abi-selftest.c` — a header is never a translation unit on its own, so without a `.c` file none of
the generated `_Static_assert`s would ever fire — and `abi-check/errno.h`, a CI-only stand-in for
the C library's `<errno.h>`.

Two things the headers are careful about:

- **`_PROC_NR` vs `_EP`.** Every process gets both. minix.rs sign-extends the endpoint proc field
  instead of using MINIX 3's offset bias, so for the kernel tasks the boot endpoint is *not* the
  process number (`SYSTEM_PROC_NR` is −2, `SYSTEM_EP` is 32766). Naming a task by its `_PROC_NR` in
  an IPC call is a bug, and the header asserts the C decode macro against the Rust-computed
  endpoints.
- **The POSIX errno block is asserted, never defined.** minix.rs adopts musl's numbering verbatim,
  so those values must come from the C library's own `<errno.h>`; `minixrs/errno.h` defines only the
  MINIX 200-band and puts the POSIX checks behind `MINIXRS_ABI_CHECK_POSIX_ERRNO`, which the musl
  build defines. See [System Calls & ABI](reference/syscalls.md).

## Debugging: QEMU trace forensics

User-space servers run at EL0 with no console — they cannot print. All server behavior is observed
through kernel-side traces (`[as]`, `[ipc]`, `[ksys]`, `[pf]`, `[alarm]`). Reading those logs has
some sharp edges worth knowing:

- **`grep -a`.** A boot log is not sure to be text: the firmware's escape sequences come before the
  kernel's banner, and a guest program can write any byte. `grep` reports a match in a file it takes
  for binary only as "Binary file matches", so force text mode with `grep -a` (or `grep -aF`), as
  every script in `tools/` does. Redirect the run to a file and grep that — a live tail loses lines.
- **Kernel lines begin mid-line.** The serial line has two writers, TTY with the console's bytes and
  the kernel with whole trace lines, and a kernel line can begin in the middle of a console line,
  which carries on after it. A kernel-printed line is therefore always found whole; a console line
  (`minix.rs battery: …`) can be split, which is why the marker files assert short substrings of
  those. (A kernel built with [`tick-trace`](#the-tick-trace-tick-trace-feature) adds a third
  writer, a byte per tick.)
- **TCG time skew.** QEMU under TCG advances *guest* time slower than wall clock, so a `timeout N`
  run reaches far fewer than `N × 100` ticks. For time-based behavior (alarms, quanta) read
  uptime-stamped traces (e.g. `[alarm … at=N]`) as the real clock, and run 20–25 s to observe
  several periods.
- **Sampling asymmetry.** `[ipc N]` head-traces the first ~12 calls *plus* every 100th; `[ksys N]`
  samples only every 100th, with no head carve-out. A server's first or rare kernel call (e.g. a
  startup `SYS_GETINFO`) shows on `[ipc]`, not `[ksys]`.
- **Zero `[ipc]` samples ≠ a stuck caller.** A blocking `SENDREC` client (the battery's fork/wait
  rounds, say) round-trips far too rarely for the modulo sampler to catch. Confirm liveness through
  its downstream head-carved `[ksys …]` traces (`SYS_FORK` / `SYS_EXIT` are head-carved), or add a
  temporary `[DBG]` trace in `ipc::do_ipc` keyed on the caller's proc number — and remove it before
  committing.
- **The acceptance harness.** `tools/check-boot-log.sh <gpu|ramfb> <log>` greps a captured log
  against `tests/qemu-boot.expected` and `tests/qemu-boot.forbidden`, which hold for every full
  boot, and against the named machine's own `tests/qemu-boot.<machine>.expected` / `.forbidden` —
  the same check the `qemu-smoke` CI job runs on each of its two full boots. The machine is the
  `MINIXRS_FB` the boot ran with (`gpu` when unset) and the argument is required: the two pairs each
  require what the other forbids, so a boot that lost its `MINIXRS_FB` on the way to QEMU fails
  instead of passing as the other machine. A third value, `reboot`, checks the second boot of a used
  disk image against `tests/qemu-boot.reboot.*` and nothing else, and a fourth, `stubs`, checks the
  short boot of a `--features boot-stubs` kernel against `tests/qemu-boot.stubs.expected` — the
  lines only the demo stubs cause — with that pair's forbidden file, the common one and the `gpu`
  one. There are ten marker files in all, five pairs. The names `disk` and `ramdisk`, which the
  checker took until pre-Phase-7 chunk 9, are refused with a message each. No pair describes a boot
  without a disk root: a `MINIXRS_ROOT=rootless` or `nodisk` log fails every kind, on `[diag mfs]
  bdev.root FAIL` among much else. Update the marker files in the same change when trace formats or
  the boot roster shift.
- **Feeding and typing.** Some required lines of a full boot depend on the host — on
  [the feeder](#feeding-the-console) for console input and on
  [the typing script](#typing-and-the-typed-look) for the keyboard's — and their absence is a
  missing script, not a regression. Which lines each script causes, and how to read a log that lacks
  them, is a working rule: "Markers" in the repository's `docs/conventions/testing-and-markers.md`.
- **The stubs drown the trace.** In a `--features boot-stubs` boot stub C's `SYS_GETINFO` loop
  dominates the `[ipc]`/`[ksys]` sample stream, and everything else is thousands of times rarer in
  it. The default boot has no stubs (see [Boot stubs](#boot-stubs-boot-stubs-feature)), so its trace
  shows only the servers, `init` and the programs the battery runs; chase a server or musl issue
  there, and turn the stubs on only for what they exercise.

## Feeding the console

QEMU runs with `-serial stdio`, so the boot's standard input is the PL011's receive side, and since
slice 6.5 something reads it: a child of [the battery](servers/overview.md#the-battery) blocks in
`read(0)` and reports what arrives ([Drivers](drivers/overview.md#what-the-boot-log-proves) has the
whole path). Since slice 6.6 there is a second console, `/dev/hvc0`, whose host side is
[a pair of FIFOs](boot/overview.md#the-second-console), and a second child of the battery that
writes to it and reads from it ([Drivers](drivers/overview.md#the-proof-on-a-fed-boot)). A boot that
is to pass `tools/check-boot-log.sh` is therefore given its input on both by
`tools/feed-console.sh`:

```sh
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  < <(tools/feed-console.sh disk.log) > disk.log 2>&1
```

Since slice 6.8 the feeder is necessary and no longer sufficient. The machine has
[a keyboard](boot/overview.md#the-keyboard) as well, the first child reads a second line from it
once it has said `stdin ok`, and the marker files require that line too. The keys are typed by
`tools/screendump.sh`, not by this script, so a boot checked against the marker files needs
[both scripts](#typing-and-the-typed-look) beside it. What follows is the feeder's half.

The script is the boot's stdin and is pointed at the log the same boot is writing. It is a process
substitution rather than a pipe so that the shell does not wait for it and the command's exit status
is still `timeout`'s. It works in four stages, the second console first:

1. It reads `target/hvc0.out` until the guest's own line, `minix.rs hvc0 out`, has come out of it.
   That is the guest-to-host direction, seen on the host. The firmware's boot text is on the same
   port, so the line is looked for as a substring of everything read so far.
2. It waits a few seconds (`SETTLE`), then writes `minix.rs hvc0 in` and a newline — seventeen bytes
   — to `target/hvc0.in`.
3. It polls the serial log for **both** `[diag vfs] cons.beside ok` — VFS's line saying it served a
   file read while a console read was parked — and `minix.rs battery: hvc0 ok`, the second child's
   verdict on stage 2.
4. It writes `minix.rs stdin` and a newline — fifteen bytes — to its standard output, which is
   QEMU's serial port, and exits.

Each probe goes out in **two pieces**: the first nine bytes, a three-second pause, then the rest
(`SPLIT` and `GAP` in the script). Bytes written together arrive at a driver as a single interrupt,
and a probe that needs only one interrupt cannot tell a driver that re-arms its interrupt line from
one that does not. The second piece needs a second interrupt, so `stdin ok` appears only if TTY
re-armed its line after the first — and `hvc0 ok` only if the virtio console driver re-armed *and*
gave its one receive buffer back to the device. The pauses are guesses rather than measurements — if
two pieces ever arrived together the boot would still pass, with that one property unproved — so
leave them generous, and feed a boot by hand the same way if what is being tested is a receive path.
`SETTLE` is the same kind of guess: it gives the second child's read time to be parked inside VFS
before the bytes arrive, which is the case the read exists to exercise.

**The serial console is fed only after the second console's proof has passed.** That is deliberate:
it keeps the `read(0)` reader parked for the whole of the `hvc0` exchange, so that VFS can be seen
passing over it to answer the other reader (`[diag vfs] cons.other ok`). The price is a coupling — a
boot whose virtio console is broken loses `stdin ok` as well as `hvc0 ok`, and everything behind
them, since nothing is typed until `stdin ok` and the battery's `kbd wait` have been seen. The
host-dependent lines come in an order, so the first one missing names the cause; the order is with
the rule above. (`kbd wait` is the battery saying its rotation is over and the `read(0)` child is
the only child it has left, which needs the `/dev/hvc0` child to have been answered; whether it or
`stdin ok` comes first is the feeder's clock against the guest's.)

Before stage 1 the script **empties both FIFOs** if they already exist. A pipe can still hold an
earlier boot's bytes after QEMU has exited, and an old copy of the guest's line would make the
feeder answer a machine that is still in its firmware. That is safe only because the script starts
with the boot command; started against a boot that is already running, it may throw the guest's line
away and then never feed.

Waiting for lines in the log, rather than for a delay, does two jobs. It makes the proof causal: the
reading process cannot be woken before VFS has been seen serving somebody else beside it. And it
keeps the bytes away from the boot loader — anything on stdin before the kernel starts is consumed
by the firmware or Limine and never reaches TTY. The script wants to see stage 3's lines on two
polls in a row, because the log path is usually one an earlier boot wrote and the shell starts the
script an instant before truncating it.

- If a line it waits for never appears the script gives up `FEED_CONSOLE_CEILING` seconds after it
  started (1800 by default), whichever stage it is in. CI sets it to 280, above its full boots' 180
  s timeout. It also gives up as soon as QEMU closes `target/hvc0.out`, since nothing more can
  arrive.
- `MINIXRS_HVC0=<base>` moves the FIFO pair for the runner and the script alike.
- Closing QEMU's stdin is harmless — QEMU carries on at EOF — so the script does not linger once it
  has written.
- The strings the script sends and waits for and the ones the battery holds are copies; a host test
  in `userland/battery` reads the script and fails if any differs.
- An **unfed** boot is healthy and prints everything except the host-dependent lines: both readers
  stay parked, the battery waits behind them for good, and `init` never gets a battery to reap.
  Nothing is runnable, so the machine is at rest all the same. The reboot of a disk image and the
  stubs boot are run unfed and untyped, since their marker sets need no input.
- A boot run by hand with a terminal attached delivers whatever is typed at the terminal to that
  same reader, which will almost certainly print `stdin FAIL` — correct, and harmless outside a
  checked boot. What is typed at the terminal is not echoed: it arrives on the serial line, and TTY
  echoes [keyboard input only](drivers/overview.md#echo). The console has no line discipline yet.

## The screen

Every boot has a display — by default a virtio GPU, which shows the surface TTY
[draws the console on](drivers/overview.md#the-screen) — and by default nothing shows it. To watch a
boot, ask for a window:

```sh
MINIXRS_DISPLAY=window timeout 600 cargo run -p minixrs-kernel --target aarch64-unknown-none --release
```

(The `timeout` there is only how long the window stays open: the boot has written everything it is
going to within a second or so of the kernel's banner, and then waits for input.)

QEMU opens its own display window and the serial log stays on the terminal as before. The guest's
screen is 800×600, which a high-density display shows very small, so the window scales: drag it
larger or maximise it and the picture is zoomed to fit. The window shows only what user space writes
to the console; the kernel's trace lines and the servers' `[diag]` lines are on the serial line
alone. Until the GPU driver's first scanout the window shows QEMU's own placeholder, "display output
is not active".

`MINIXRS_FB=ramfb` swaps the GPU for slice 6.7's `ramfb`, the firmware-set framebuffer. That is the
second machine: CI boots it, fed, typed and screen-checked like the default one, and its log is
checked as `ramfb` (it fails `gpu`, which requires the GPU's lines). The runner has no display-less
mode: a boot with no display at all is run by hand from the command line the runner prints.

Since slice 6.8 the window can be typed into. The machine's only keyboard is
[a virtio keyboard](boot/overview.md#the-keyboard), so keys pressed in the window reach the
`virtio-input` driver, TTY turns them into bytes and echoes the printable ones on the screen, and
they are delivered to whoever reads the console. On this unfed boot nobody takes them for long: the
battery's console reader is still waiting for the serial probe, so the first fifteen bytes typed end
in a `stdin FAIL` line and nothing reads after that — `init` reads the console only once the battery
has exited, and an unfed battery never does. The echo carries on regardless until 256 bytes are
waiting unread — TTY shows only input its ring accepted — and then stops for the rest of the boot.
(On a fed and typed boot the battery finishes, `init` finds it has no child left and parks in a
console read that discards what arrives, and the echo never stops — on this default boot; a
`boot-stubs` boot's `init` never gets there, as [init: PID 1](servers/overview.md#init-pid-1)
describes.) US layout, Shift, Ctrl and Caps Lock; no arrow or function keys, no auto-repeat, and
Backspace shows nothing. A reader that does something with the bytes is Phase 7's shell. This window
boot is checked by hand; what CI proves is the same path driven over QMP, below. `MINIXRS_DISPLAY`
and the QMP socket's `MINIXRS_QMP` are described with the runner, under
[The display](boot/overview.md#the-display).

### The screen check

That the screen shows the right thing is checked from the host, with no window involved. Every boot
has a QMP socket (`target/qmp.sock`), and a host tool, `minixrs-fbcheck` (`tools/fbcheck`), uses it
to take a picture of the running guest and decide whether the picture is this boot's console.

What is on the screen depends on how far the boot has got, so there is no fixed image to compare it
with, and the check is against two things that *are* known — the renderer and the boot's own serial
log — in three steps, the first failure being the answer:

1. **Geometry.** The dump is exactly the size TTY reported in its `[diag tty] fb ok w=… h=… cols=…
   rows=…` line (the last one in the log, read exactly), and the renderer library derives the same
   grid from that size.
2. **Every cell is a glyph.** Each 8×16 cell decodes, pixel for pixel, to one printable character in
   the console's two colours, and every pixel outside the grid is background. The decoded text is
   then painted again with the same library and must reproduce the dump exactly.
3. **The text is the boot's, and it is where the boot put it.** At least eight rows are non-blank,
   and the screen, read top to bottom, is one unbroken stretch of what the console wrote, byte for
   byte: each row where the row above leaves off, a line ending where a row stops short of the last
   column, a line wrapping where it does not.

Step 3 is what makes this more than the renderer agreeing with itself: the serial log was written by
TTY's UART sink, which shares nothing with the renderer but the bytes. It is also not a plain
substring search, because the serial line has a second writer: the kernel writes whole trace lines,
which can begin in the middle of a console line. So the check cuts the log at TTY's `fb ok` line,
removes every kernel line from the rest (a `[`, a lower-case name, then a space or `]`, through the
end of the line), and walks the screen's rows through what is left — the console's bytes and nothing
else. A row's text must be there byte for byte, followed by at most the blanks a screen cannot show
and then a line end, or by nothing where the row reached the last column and the line wrapped. No
byte is passed over, a letter no more than any other. A row cut short, shifted, repeated, out of
order, left over from before a scroll, or one character off breaks the stretch and is refused. Two
rows are read more loosely: the last non-blank row needs only its text to be there, since it may be
a line still being written, and a scrolled screen's top row may begin anywhere in a line.

**A pass also needs a screen that has scrolled.** Until it has, nothing has exercised the scroll
path — the text grid shifting up and the screen being repainted from it. The check can tell from the
dump and the log alone: a screen that has not scrolled begins with the first thing the console wrote
(TTY's banner); one that has begins later in the stream and is written down to its last rows. A
screen that is right but has not scrolled is reported as *early*, not as a pass. In practice the
screen has scrolled long before the script first looks: the battery writes some eight hundred
console rows, and the screen holds thirty-seven.

The check can be exact because the kernel writes to the serial line a whole line at a time: its
per-tick byte exists only in a [`tick-trace`](#the-tick-trace-tick-trace-feature) build, and a log
from one fails here. What the check still does not see — the end of the last row, the head of a
scrolled screen's top row, a screen that stopped being drawn — is listed in the repository's
`docs/conventions/testing-and-markers.md`.

### Typing, and the typed look

Since slice 6.8 the check also *types*. A key pressed on the machine's keyboard is supposed to
become a byte from `read(0)` and a character on the screen, because TTY echoes keyboard input. The
serial log can show the first — the battery's `kbd ok` — and cannot show the second: the echo
reaches the UART a character at a time, a scheduling round apart, and a kernel line can land between
any two of them, so no `grep` is sure to find the line. The screen is the only place the typed line
is sure to exist whole. So `minixrs-fbcheck` has a fourth command, `type`, which sends a string to
the guest's keyboard over the same QMP socket, and the checks take a row to look for:

- **`type <socket> <text>`** sends each character as one QMP `send-key`: a press and release of the
  key a US keyboard has for it, with `shift` held where it needs it. Every printable ASCII character
  has a key, and a newline is the return key; a tab, any other control character or anything outside
  ASCII fails the whole command before a key is sent. No escapes are read, so a newline is typed by
  passing one (`$'ok\n'` in a shell). Each key is held `--hold-ms` milliseconds (default 100) and
  the next sent `--gap-ms` after its release (default 400). The guest is not stopped.
- **`--typed <row>`**, on `check` and `dump-and-check`, asks for one row of the screen to be `<row>`
  **exactly**: from column 0, character for character, with only blanks after it. It is read from
  the decoded cells alone, never from the log — a row one letter short is not the row. A screen that
  is right and shows it ends its verdict line ` typed=yes`; one that is right and does not is `FAIL
  typed row not on screen`.

**In the log the typed row is a row like any other.** `--typed` adds a requirement on the screen and
changes nothing about step 3. The row's bytes reach the log differently from a program's line — TTY
echoes a character each time it is scheduled after a key arrives, so kernel lines can stand between
any two characters — but kernel lines are removed as they are everywhere, and what is left is the
row, byte for byte, however slowly it was typed.

`tools/screendump.sh <qemu-log> <out.ppm>` wraps all of it for a boot in progress. It runs
**beside** a fed boot, as a background job pointed at the log that boot is writing:

```sh
tools/screendump.sh disk.log screen.ppm &
dumper=$!
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  < <(tools/feed-console.sh disk.log) > disk.log 2>&1
wait "$dumper"      # 0: the typed row was seen, and a dump of a scrolled screen passed
```

Typing and dumping are one script because QMP serves one client at a time. The script used only to
observe the boot; it now drives the keyboard half of it, so a typing fault fails the screen check,
and a boot checked against the marker files needs this script as well as the feeder. It works in
seven stages, one sequence on the one socket:

1. **Build.** It builds `minixrs-fbcheck` once (`cargo build --release -p minixrs-fbcheck`) and from
   then on runs the binary directly. `MINIXRS_FBCHECK=<binary>` names one already built and skips
   the build, which is what CI does so that no cargo runs beside the boot.
2. **Wait for the feeder to finish.** It polls the log for `minix.rs battery: stdin ok` — the last
   line [the feeder](#feeding-the-console) causes, so nothing the script does to the guest can
   disturb the feeder's timed exchanges. It is also the line after which the battery's child reads
   fd 0 a second time: a key typed before it would land in the read that is waiting for the serial
   probe and print `stdin FAIL`. Like the feeder the script wants the line on two polls in a row,
   because the log is usually one an earlier boot wrote. An unfed boot never prints it, and the
   script then waits out its ceiling and fails.
3. **Wait for the guest to be waiting for the keys.** It polls for `minix.rs battery: kbd wait`. The
   typed row has to come out clean — thirteen echoed characters on one row from column 0, nothing
   else written into it — and every other process writes whole lines, so one line from anybody
   during the typing breaks it. The battery prints `kbd wait` when its rotation is over and the
   `read(0)` child is the only child it has left, and then blocks in `wait()` for that child. With
   stage 2's line in the log as well, that child is blocked in its second `read(0)` and `init` is
   blocked in its own `wait()` for the battery. So from the later of the two lines onwards **no
   process can write to the console until the child has read a whole line from the keyboard** — that
   is, until this script has typed it — and the later line ended a row, so the cursor is at
   column 0. The silence is not a stretch of the boot that has to be long enough: it lasts until the
   keys arrive, on any host, at any speed. Both lines are needed, in either order: `kbd wait` alone
   says who is left, not that the child has finished with the serial probe, and `stdin ok` alone
   says nothing about a rotation that may still be writing.
4. **Type**, once: `minixrs-fbcheck type --hold-ms 100 --gap-ms 400 <socket> $'Minix.rs kbd!\n'` —
   fourteen keys, `M` and `!` with Shift held, the newline as the return key. The text is the
   battery's [keyboard probe](servers/overview.md#the-battery), and a host test in
   `userland/battery` holds the two copies together. A `type` that fails is fatal; there is no
   second attempt, since half a line typed twice is not the probe.
5. **Wait for the child's verdict**, `minix.rs battery: kbd ok`, for at most sixty seconds from the
   end of the typing. If it does not come, a key was lost on the way and the child is parked one
   byte short; `minix.rs battery: kbd FAIL` instead means the count was right and the bytes were
   not. Either ends the script with status 1. The line says the keys became bytes and nothing about
   the screen.
6. **The typed look**, at once: `minixrs-fbcheck dump-and-check --scrolled --typed 'Minix.rs kbd!'
   <socket> <out.ppm> <qemu-log>`. One dump, judged twice: it must be the boot's console and one of
   its rows must be the typed text exactly. The screen scrolled long before the gate, so the usual
   answer is `ok … scrolled=yes typed=yes` — both verdicts from one dump — and the script exits 0
   here. `early … (not scrolled yet) typed=yes` settles this stage alone and leaves the scroll to
   stage 7. The dump is copied to `<out>.typed.ppm`, since a later look overwrites `<out.ppm>`.
   Anything else uses up one of three tries, a second apart.
7. **Only if the screen had not scrolled: look until it has, or until the boot rests.** With
   `dump-and-check --scrolled` — no `--typed` now. A scrolled screen that passes ends the script. A
   failed look uses up one of ten tries — a dump can catch a glyph half painted or a scroll half
   repainted, and the next look is of a different instant. But the boot is about to come to rest:
   once the child has said `kbd ok` the battery exits and `init` prints `minix.rs init: battery ok`,
   after which no process writes to the console again (only TTY's echo would, if somebody typed). So
   the stage waits for that line (at most ten seconds before each look), and once it is in the log a
   screen found right but unscrolled on two looks a second apart **fails at once** — fewer rows were
   written before the gate than the screen holds, so the scroll path was never exercised, which is
   what the check exists to report.

Every look, stage 6's included, stops the guest over QMP, has QEMU write the screen to `<out.ppm>`,
lets the guest run again — always, whatever the dump did — and only then reads the log and checks.
So each one pauses the guest for the milliseconds the dump takes.

**The script exits 0 only with both verdicts**: a `typed=yes` from stage 6 and a `scrolled=yes` from
stage 6 or 7.

**The pace is slow on purpose, and only its lower bound is tight.** The keyboard's driver posts
eight event buffers, a key edge takes two of them (four with Shift), and QEMU silently drops an
event that finds none free. With the demo stubs on, the driver gets the CPU once per scheduling
round — 50 ms of guest time; an interrupt's notification does not preempt — so no round may hold
more than eight buffers' worth of key edges. On the machine this was measured on, a key every 49 ms
lost nothing in 90 keys and a key every 38 ms lost keys. That floor moves with the host: the round
is guest time but QEMU delivers keys on the host's clock, so a QEMU starved of host CPU fits more
keys into one round. A key every half second is ten times the slowest period that lost nothing.
There is no upper bound from the check: slow typing puts nothing into the serial log but the echo
itself. Nor is there one from the console: nothing else can write between the first key and the
child's `kbd ok`, however long the keys take. A lost key shows as a missing `kbd ok`, never as a
`FAIL` line. (The floor above was measured with the demo stubs on, where the driver waits a whole
scheduling round for the CPU; the pace was left there when the stubs went off by default.)

**It does not need the stubs, and once it did.** Until pre-Phase-7 chunk 6 the script typed in a
quiet stretch of the boot — after one of the proofs' lines, before a battery of 256 doomed writes —
that was only long enough because stub C's flood slowed everything down; against a stub-free boot it
typed into a console the fork rotation was still writing to, and failed. The gate is now a point the
guest cannot leave until the keys arrive, so the script passes beside the default boot and beside a
fed boot with the stubs on.

The script writes everything to stderr. `<out.ppm>` is overwritten by each look and never deleted,
so when the script ends it is the last dump taken; `<out>.typed.ppm` is the typed look's. It finds
the socket through `MINIXRS_QMP` as the runner does, and these variables adjust it:

| Variable                 | Default | Meaning                                                                       |
| ------------------------ | ------: | ----------------------------------------------------------------------------- |
| `SCREENDUMP_GAP`         |      10 | seconds between stage 7's looks until the boot rests (may be fractional)      |
| `SCREENDUMP_TRIES`       |      10 | failed looks allowed in stage 7; an *early* look is not one                   |
| `SCREENDUMP_TYPED_TRIES` |       3 | failed looks allowed in stage 6                                               |
| `SCREENDUMP_KEY_HOLD_MS` |     100 | how long each key is held                                                     |
| `SCREENDUMP_KEY_GAP_MS`  |     400 | from a key's release to the next key                                          |
| `SCREENDUMP_KBD_WAIT`    |      60 | seconds stage 5 waits for `kbd ok` after the typing                           |
| `SCREENDUMP_CEILING`     |    1300 | seconds after its start at which the script gives up, whatever stage it is in |

It cannot see QEMU exit, so a script still waiting at a gate when the boot is stopped waits out its
ceiling; CI instead kills one that is still running when the boot's timeout fires, and counts it as
failed.

The tool can also be used by hand, against any running boot or any dump:

```sh
cargo build --release -p minixrs-fbcheck
target/release/minixrs-fbcheck dump target/qmp.sock screen.ppm            # stop, screendump, cont
target/release/minixrs-fbcheck check screen.ppm disk.log                  # the three steps above
target/release/minixrs-fbcheck check --scrolled screen.ppm disk.log       # …and it must have scrolled
target/release/minixrs-fbcheck dump-and-check --scrolled target/qmp.sock screen.ppm disk.log
target/release/minixrs-fbcheck type target/qmp.sock $'hello\n'            # press keys on the keyboard
target/release/minixrs-fbcheck check --typed 'hello' screen.ppm disk.log  # …and one row must be this
```

The dump is a binary PPM (`P6`). One line says what happened:

| Line                                           | On     | Exit |
| ---------------------------------------------- | ------ | ---: |
| `fbcheck: ok <fields> scrolled=yes` (or `=no`) | stdout |    0 |
| `fbcheck: early <fields> (not scrolled yet)`   | stdout |    2 |
| `fbcheck: FAIL <reason>`                       | stderr |    1 |
| `fbcheck: dumped <file>` (`dump` only)         | stdout |    0 |
| `fbcheck: typed n=<keys>` (`type` only)        | stdout |    0 |

A usage error exits 64. Without `--scrolled`, a screen that is right but has not scrolled is `ok …
scrolled=no`, exit 0; with it, that screen is `early`, exit 2 — look again later. A wrong screen is
`FAIL` either way. With `--typed`, the `ok` and `early` lines end ` typed=yes`; without it they are
exactly as in the table.

`<fields>` is `<w>x<h> <cols>x<rows> rows=<n> wraps=<n>`: the screen's size in pixels and in cells
(`800x600 100x37` under QEMU), then two counts. `rows` is the non-blank rows. `wraps` is the rows
that reached the last column and whose line carried straight on in the row below — wrapped lines.

## Debugging with GDB

QEMU's GDB stub works through the runner's pass-through args:

```sh
# Terminal 1 — QEMU paused, waiting for a debugger (-S), stub on :1234 (-s)
cargo run -p minixrs-kernel --target aarch64-unknown-none --release -- -s -S

# Terminal 2
rust-gdb target/aarch64-unknown-none/release/minixrs-kernel \
    -ex "target remote :1234" -ex "break kmain" -ex "continue"
```

# Servers and Drivers

Conventions for the user-space half of minix.rs: how a server or driver crate is built and branded,
how it reaches its receive loop, how it finds its peers, how PM drives the process lifecycle, and
the request/reply contracts that bind every band. The kernel-side halves of these rules live in
[kernel.md](./kernel.md); request numbers, band bases, payload offsets and the ABI freeze live in
[abi.md](./abi.md); the lint and arithmetic traps that bite server code live in
[rust-style.md](./rust-style.md). Link across, never duplicate.

## Building a user-space server

User-space servers build as freestanding `#![no_std]`/`#![no_main]` ELFs linked with their own
`user.ld` (page-aligned PT_LOADs, base `0x10_0000`; the kernel sets `sp_el0`, so `_start` needs no
stack setup). Since M1 the kernel's `build.rs` builds them for the **custom target
`tools/targets/aarch64-unknown-minixrs.json`** (the pinned nightly's `aarch64-unknown-none` spec
plus `"os": "minixrs"`; regenerate on nightly bumps with `rustc -Zunstable-options --print
target-spec-json --target aarch64-unknown-none` and re-apply the `"os"` line) via
`-Zjson-target-spec -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem`, all into
**one shared** nested `CARGO_TARGET_DIR` (`target/minixrs-user` — separate from the outer `target/`
root, so nested cargo can't deadlock on the kernel build's lock, but shared across every entry of
`kernel/build.rs`'s `servers` array so build-std compiles core/alloc once, not once per crate).

The `-T<user.ld>` link arg comes from **each crate's own `build.rs`**, cfg-gated on `target_os =
"minixrs"` (host `check`/`clippy` stay linker-flag-free); `kernel/build.rs` injects no rustflags and
scrubs inherited ones. `boot_image/elf.rs` is the minimal ET_EXEC/AArch64 loader (PT_LOAD →
`alloc_frame` + HHDM copy + map; BSS via zeroed frames). The workspace `[workspace.lints.rust]
unexpected_cfgs` check-cfg shim in the root `Cargo.toml` is what keeps host clippy green on the
`"minixrs"` cfg — delete it at M5 when the real rustc target exists.

`-Zjson-target-spec` must be passed **explicitly** at that call site even if your builds work
without it: a *global* `~/.cargo/config.toml` carrying `[unstable] json-target-spec = true`
(RustRover needs one for `.json` specs) silently satisfies the gate on your machine while CI, which
has no such file, fails the nested build. Same class of trap for any unstable cargo flag — reproduce
a suspected config-masking failure with `CARGO_UNSTABLE_<FLAG>=false cargo …`, which overrides the
config the way a bare CI runner does.

### Branding

Every user-space binary crate invokes `minixrs_abi_note::brand!()` at the crate root, emitting the
28-byte minixrs ELF identity note (owner `"minixrs\0"`, type 1, `[abi_version=1, flags=0]`; spec in
the tooling repo's `docs/abi-note.md`) into `.note.minixrs.ident` — a dedicated PT_NOTE phdr at the
start of the RO PT_LOAD, per the `user.ld` dual-assignment rule (`KEEP()` is mandatory, and the rule
must stay ahead of the `/DISCARD/ *(.note.*)` line).

The kernel **refuses unbranded ELFs**: `kernel-shared::brand::scan_brand` (pure, host-tested) runs
in `elf::load_into` (`ElfError::MissingBrand`/`UnsupportedAbi` → `[brand] reject: …` trace, then
boot panic / exec `ENOMEM`) and again as a pack-time assertion in `kernel/build.rs` — so a new
binary crate that forgets `brand!()` fails the kernel build, not the boot. `[brand]` traces appear
only on failure; a healthy boot has none.

### Watching dependencies

When a boot server gains a new path dependency, add that crate's `src` dir to `kernel/build.rs`'s
server `rerun-if-changed` list (a directory is watched recursively) — otherwise edits to the dep
silently embed a stale server ELF. That list covers *shared* inputs only (`minixrs-ipc`,
`server-rt`, `kernel-shared`, `minixrs-abi-note`, plus the target JSON); a newly added boot crate
needs no entry of its own — `build_server` already watches each crate's
`src`/`user.ld`/`Cargo.toml`/`build.rs`.

**A boot crate that embeds a file from outside its `src` needs a watch of its own.** There is one
today: TTY's renderer `include_bytes!`s its font from `drivers/tty/font/`, which sits beside `src`
rather than under it, so `build_boot_image` prints a `rerun-if-changed` for that directory for
`minixrs-tty` alone (slice 6.7). The nested cargo tracks the font file by itself; the line is what
makes the *outer* build re-run and re-pack the archive when the font is swapped. Without it a
changed font builds a new TTY ELF that the kernel never embeds.

### ELF-only attributes, and why `forbid(unsafe_code)` is unusable

ELF-only attributes on server crates (`#[unsafe(link_section = ".text._start")]`, etc.) must be
`#[cfg_attr(target_os = "minixrs", ...)]`-gated (the M1 target; they read `"none"` before that) —
`cargo check --workspace` also builds servers for the Mach-O host, which rejects ELF section
specifiers.

Relatedly, `#![forbid(unsafe_code)]` is unusable on any freestanding binary crate here — edition
2024's `unsafe(no_mangle)` / `unsafe(link_section)` on `_start` trip the `unsafe_code` lint — so a
crate with no `unsafe` *block* (e.g. `drivers/memory`) says so in its crate docs instead of
asserting it with the attribute. A crate's **library** half has no `_start` and can assert it:
`drivers/tty/src/lib.rs` does.

## Verifying server behaviour

A server runs at EL0 and cannot print, so its behaviour is verified from kernel-side traces, not
from server-side logging. The traces, the two samplers' different sampling rules, and the
`SYS_DIAGCTL` diagnostic channel are documented once, in
[`testing-and-markers.md`](./testing-and-markers.md#verifying-server-behaviour) — this file does not
restate them.

## SEF: the receive loop

System servers drive their receive loop through `server-rt`'s SEF (slice 4.1+):

```rust
let sef = sef_startup(SefConfig { init_fresh, signal_handler });
loop {
    if sef.receive(&mut msg) != OK { continue }
    match msg.m_type { /* … */ }
}
```

Callbacks pass via the config struct and are carried in the returned `Sef` handle (no global
`setcb`/static state, so `server-rt` is `#![forbid(unsafe_code)]`). `sef_startup` learns the
server's endpoint and name via `SYS_GETINFO(GET_WHOAMI)` (through `server-rt::sys_getinfo`),
announces the server via `diag_print`, and `sef.receive` filters SEF control messages, returning
only application messages.

The pure classifier lives in `server-rt/src/classify.rs` (host-tested; the IPC glue in `sef.rs` is
coverage-excluded like the server `main.rs`es) and gates each control event on `m_source`, not
`m_type` alone — NOTIFY ping from RS, `SEF_SIGNAL` from PM/RS, `SEF_INIT` from RS — so a client
holding only an `ipc_to` bit to the server can't spoof a signal or init.

Shared client-side helpers belong in `server-rt`, not in per-server copies: `payload.rs`
(`rd_i32`/`wr_i32`/`rd_u64`/`wr_u64`/`buf_addr`), `kcall.rs` (`sys_safecopy`/`sys_copy`),
`diag_fmt`, `sys_getinfo`, `sef_retrieve_from_ds`, and `cdev.rs`'s four-field CDEV parse. Payload
accessors use `checked_add` — see [rust-style.md](./rust-style.md).

## The MXBI archive

Boot servers are packed into a single **MXBI archive** (slice 4.2+): `kernel/build.rs`'s
`build_server(name, dir, …)` builds each server crate into the shared nested `CARGO_TARGET_DIR`
`target/minixrs-user`, `pack_mxbi` concatenates them under a 16-byte header (`magic "MXBI"` / ver /
count / total) plus 32-byte records `{proc_nr:i32, offset:u32, len:u32, name:[u8;20]}` (all LE), and
emits `BOOT_IMAGE_PATH`.

To add a boot server, append a `(crate, dir, proc_nr)` row to the `servers` array (proc_nr from
`kernel-shared/com.rs`) and watch its `src` dir. The `env!("BOOT_IMAGE_PATH")` `include_bytes!`
lives only in `boot_image/mod.rs`, which is `#[cfg(target_os = "none")]` — that gate is what keeps
host `cargo check`/`test` (env unset) compiling, so never reference `BOOT_IMAGE_PATH` from a
host-compiled module. `boot_image::BootImage::iter()` drives `userland::load_boot_server(nr, elf)`
(the generalized `vm_bootstrap`); all servers share one stack range — `uspace::USER_STACK_BASE ..
USER_STACK_TOP`, 16 pages — since each has its own TTBR0.

No new boot priv wiring is needed — `init_boot_image` already grants every boot server `SRV_T`
`ipc_to` over `[0, n_active)`.

**A negative `proc_nr` is the exec-only sentinel.** The `userland.rs` load loop skips any negative
`proc_nr`, so a module packed under `com::EXEC_ONLY_PROC_NR = -1` is resolvable by name through
`BootImage::module_by_name` but **never boot-loaded** — no `[as]` line, no proc slot, no priv slot.
That is how `userland/worker` gets into the archive as an exec target only (slice 4.7 — see
[phase-4-servers.md](../plans/phase-4-servers.md)).

**Array position is load-bearing.** DS ordering is a chain — `ds < tty < memory < vblk < mfs < vfs <
pm`, plus `vcon < vfs` since slice 6.6 and `vinput < vfs` since slice 6.8 — and it is satisfied only
by array position in `kernel/build.rs`, so that a server is in its receive loop before its first
client looks it up (slice 5.8 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)). `vcon`
(proc 12) is packed directly after `vblk`; all its place has to satisfy is `vcon < vfs`, and that
link has the ordinary fallback behind it: a `vcon` lookup that misses prints `vcon.ds FAIL …
fallback=…` (forbidden) and nothing else moves. **No boot polices that link**, though: with the row
moved after `vfs` the lookup still succeeded (6.6's mutation 10), because it is VFS's fourth
blocking call and `vcon` has published by then. `vinput` (proc 13) is packed directly after `vcon`
and needs two links. `ds < vinput`, because it publishes unconditionally in `init_fresh`. And
`vinput < vfs`, which is **not a DS link at all**: nothing looks `vinput` up — TTY and VFS both name
it by boot endpoint — but VFS's prologue sends it one blocking `CDEV_READ`, the
[`kbd.deny` probe](#prologue-ordering). There is no lookup, so there is no fallback line, and **no
marker polices this link either**: a `vinput` that has not reached its receive loop just keeps VFS
waiting until it has. There is no `vinput < tty` link, although TTY is its one client: TTY is packed
before it and sends it nothing until its first `NOTIFY` (see
[TTY is a CDEV client of the keyboard](#tty-is-a-cdev-client-of-the-keyboard)). `vnet` (proc 14,
slice 6.9) is packed directly after `vinput` and needs one link, `ds < vnet`, for its unconditional
publish: it has no client, nothing looks it up and nothing sends it anything (see
[A driver with no band](#a-driver-with-no-band-answers-every-request-enosys)). `vgpu` (proc 15,
slice 6.10) is packed directly after `vnet` and needs **no** link: it does not publish to DS, and
TTY, the one process that sends it anything, notifies it by boot endpoint — a notification to a
process not yet in its receive loop is latched, not lost. The `vblk < mfs` link is the one with **no
boot endpoint to fall back to**: MFS reads a missing `vblk` as "no virtio-mmio disk attached",
prints `bdev.root FAIL vblk=absent` and mounts nothing, so a `vblk` that had not published when MFS
looked would give a boot with no root. The marker files catch it twice: every full boot requires
`bdev.ds ok name=vblk` and forbids `bdev.root FAIL` (the common pair; until pre-Phase-7 chunk 9 a
miss mounted `memory`'s ramdisk without a word and only the markers said so; slices 6.3 and 6.4 —
see [the 6.3 design](../superpowers/specs/2026-11-21-virtio-blk-design.md) and
[the 6.4 design](../superpowers/specs/2026-11-21-mkimage-gpt-disk-design.md)).

## DS: discovering peers

Servers discover each other via **DS** (the name→endpoint registry, `servers/ds/`): every server
publishes its endpoint at SEF init by setting `init_fresh: Some(...)` to a callback that calls
`server-rt::sef_publish_to_ds(name)` (a `DS_PUBLISH` SENDREC; key = 16-byte NUL-padded name in
payload `0..16`, and no endpoint — DS registers the kernel-stamped `m_source`, so a server can
publish only itself; an endpoint `i32` rides in `16..20` only on a `DS_RETRIEVE` reply).

**DS is the exception** — it seeds its *own* entry in-process in `ds_init` (`registry::publish(name,
endpoint)`), because a SENDREC to itself before reaching its receive loop would deadlock. The
registry is a static `[Entry; 16]` `UnsafeCell` newtype like `vm/region.rs`; its pure
`publish`/`retrieve`/`check` are host-tested, the SEF/IPC `main.rs` is coverage-excluded (add each
new server `main.rs`, glob-covered, plus any new `server-rt` IPC-trap module like `ds.rs`
explicitly, to `sonar.coverage.exclusions`).

**Publish-before-retrieve is not deterministic.** It holds only because of the packing order above,
so every DS lookup must **fall back to `boot_endpoint(…)`** and emit a distinguishable diag line —
that keeps the rest of the proof alive while only the `*.ds ok` marker for that lookup disappears
(slices 5.3 and 5.8 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

**A lookup whose miss is a real answer is the exception: it has no boot endpoint to fall back to.**
MFS's `vblk` lookup is the one. "No `vblk` in DS" is how a boot with no virtio-mmio disk looks
(since slice 6.4 only the hand-run `MINIXRS_ROOT=nodisk` boot; every CI boot attaches the boot
disk), so guessing a boot endpoint would send requests to a driver with no device. The miss is
reported instead — `bdev.root FAIL vblk=absent`, forbidden in every marker set — and nothing is
mounted. The `gpu`, `ramfb` and `reboot` checks also require a line MFS prints only after a hit (see
[`testing-and-markers.md`](./testing-and-markers.md#markers)); the `stubs` check only forbids the
failure line. Until pre-Phase-7 chunk 9 the miss was healthy and silent, because MFS then mounted
`memory`'s ramdisk.

**A server publishes before anything in it can block.** The publish goes in `init_fresh` and nothing
ahead of it may wait on a device, a peer or an interrupt. A server that blocks first is descheduled
with its name absent, the next server in packing order runs, and its lookup misses — on every boot,
not occasionally. DS has no blocking lookup and a retry loop in the client is polling.
[Block drivers](#block-drivers) has the case that forced the rule.

## Privilege wiring

`init_boot_image` fills a boot server's `ipc_to` only for active boot priv slots `[0, n_active)`
(0–20 since slice 6.10). A hand-installed stub in a higher priv slot (22+) that a server must
*reply* to needs the reverse `ipc_to` bit opened explicitly — see `install_stub_d_priv` opening VM→D
after setting D→VM.

A boot process's priv id is its `IMAGE` index in `kernel/src/proc/table.rs`, so adding image rows
moves what is "above the image". The five virtio driver rows take priv ids 16–20, `USER_PRIV_ID` is
`N_IMAGE` (21), and the four demo stubs' dedicated priv ids are `USER_PRIV_ID + 1..=4` (22–25) —
above the user slot, so `install_stub_privs` can never overwrite an image row's privileges. Two
compile-time asserts pin it (`USER_PRIV_ID >= N_IMAGE`; the lowest stub priv id above
`USER_PRIV_ID`); the next row added to the image fails the build instead of colliding. With the
stubs on, a collision does not show as a `FAIL` line: it hangs the boot, and a default boot — which
installs no stub — cannot see it at all.

The shared user priv slot is the same shape: `populate_user_priv`'s `USER_IPC_TO` widens
`USER_PRIV_ID` (slot 21), and **every entry costs a pair of bits**, because the slot is above
`n_active`. Drop the forward bit and a client's SENDREC is refused and every downstream marker
vanishes; drop the reverse and the request still *happens* and only the reply is refused, so the
client hangs mid-SENDREC and takes the rest of its cycle's markers with it (slice 5.4 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

## VM: regions and unmapping

VM (`servers/vm/`) tracks per-process memory as a static `[ClientRegions; MAX_CLIENTS]` keyed by
proc number. `MAX_CLIENTS = NR_SERVED_PROCS` (64 —
[`abi.md`](./abi.md#nr_served_procs-the-one-capacity-ceiling)), so the table covers PM's whole fork
pool; each client holds up to `MAX_REGIONS = 16` regions — the two are not the same number. **The
table is `.data`, not `.bss`** — an empty entry is not all zeroes — so the ceiling is paid in the
image: 408 bytes an entry and seven pages at 64, as slice 7.2 measured it (no test holds the
figure). VM owns no heap allocator (the kernel owns frames). Each region is a half-open `[start,
end)` tagged `Kind::{Heap, Mmap, Stack, Unused}`; `Stack` is the kernel-mapped initial stack,
recorded and never faulted against. A page fault is satisfied only when its address lies inside a
region; an out-of-region fault is a SIGSEGV that kills: VM raises `SYS_KILL(faulter, SIGSEGV)`, the
faulter stays blocked on `RTS_PAGEFAULT` until PM's `drain_ksigs` terminates it, and its parent's
`wait` reports signal 11. VM prints nothing for it
([the book](../../book/src/memory/overview.md#vm-server-region-tracking) has the path).
`VM_BRK`/`VM_MMAP`/`VM_MUNMAP` all ride the single D→VM SENDREC edge, so adding an mmap client needs
no new priv wiring beyond the brk one.

`SYS_VMCTL(VMCTL_PT_UNMAP)` returns `EINVAL` (no panic, no frame freed) when nothing is mapped at
the target VA — so VM's `munmap` can sweep a region page-by-page with `VMCTL_PT_UNMAP` and ignore
the never-faulted pages. Keep the unmap sweep capped at the region's own `end` so an overstated
`len` can't reach a neighbour's frames.

A region base is not enough on its own: two regions grow on request (the mmap bump cursor, and the
heap's end via `set_brk`), so **both** carry a runtime `region::REGION_LIMIT` check (`ENOMEM` past
it). `REGION_LIMIT` is a re-export of `kernel-shared::uspace::USER_REGION_LIMIT`, the start of the
stack's guard page; the kernel-owned windows all lie above the stack, which is why adding one needs
no VM edit — see [kernel.md](./kernel.md).

**No two regions of a process may overlap, and two rules hold that** (slice 7.2; the mechanics are
in the book, under [`brk`](../../book/src/memory/overview.md#brk) for the first and
[`mmap` / `munmap`](../../book/src/memory/overview.md#mmap--munmap) for the second). Keep both, and
keep them paired:

- **`set_brk` refuses a heap that would overlap a live `Mmap` region** — `ENOMEM`, tested on the
  page-aligned end, half-open so that touching is allowed, against *every* mapping slot (slots are
  reused out of address order), and before any region is mutated. The rule is unqualified: there is
  no exemption for a shrink, and none is needed while the next rule holds.
- **`mmap` bumps from `max(mmap_next, heap end)`**, and advances the cursor from the base it used.
  It does not refuse on the heap's account — the cursor never rewinds, so a refusal would be
  permanent. Without this rule the first one has nothing to stop at when no mapping is live: the
  heap passes the cursor and the next mapping lands inside it.

The first rule alone was the slice's spec; the second was found by the task that built the first.
The price of the pair is recorded as a debt: a heap that has passed the cursor cannot grow again
once anything is mapped above it.

## PM: the process lifecycle

**A user process drives its whole lifecycle through PM, never through the kernel.** That is the
POSIX shape — user → PM for `PM_FORK`/`PM_EXIT`/`PM_WAIT`/`PM_EXEC`/`PM_KILL`, and PM issues the
kernel calls on the caller's behalf. The shared `USER_PRIV_ID` was opened `ipc_to = {PM}` alone for
exactly that reason (widened to `{PM, VFS}` in slice 5.4 and to `{PM, VFS, VM}` in pre-Phase-6
chunk 5) (slice 4.6b — see [phase-4-servers.md](../plans/phase-4-servers.md)).

### `handle_fork`: a fixed order the frozen-child invariant depends on

PM owns the whole tree, in this order and no other:

1. read the parent's **pid** from the caller's slot (`mproc::getpid`; a slot with no live process in
   it is `EINVAL`), allocate an `mproc` child slot from the fork pool `[FORK_POOL_BASE =
   NR_BOOT_PROCS + NR_STUB_PROCS, NR_MPROCS = NR_SERVED_PROCS)` — slots 20 to 63 — and take the
   child's pid from the counter (`mproc::alloc_pid`). **The slot index *is* the child's kernel
   proc-nr**, so the pool's base moves with `NR_STUB_PROCS` (see
   [build-and-boot.md](./build-and-boot.md)). A full pool or a full pid space is `EAGAIN`, here,
   before any kernel work — so there is nothing to undo, and a fork that fails at a later step
   simply skips its pid;
2. `SYS_FORK(parent_e, child_nr)`;
3. `VM_FORK(parent_e, child_e)`;
4. `SCHEDULING_START`;
5. `VFS_PM_FORK(parent_e, child_e)` (slice 7.1) — VFS makes the child's descriptor row a copy of the
   parent's ([The fd table](#the-fd-table));
6. `SYS_PRIVCTL(PRIVCTL_SET_USER)` release;
7. reply to **both** halves of the shared SENDREC — child `m_type = 0`, parent `m_type = child_pid`
   (MINIX fork-returns-twice).

**Why the order is safe:** the kernel's frozen-child rule — `do_fork`'s freeze plus
`sched::rts_unset`'s enqueue-on-last-bit invariant, both in [kernel.md](./kernel.md) — means steps 4
to 6 cannot make the child runnable, so **only step 7, PM's reply, can**. The child therefore cannot
run before its identity, memory, scheduling and descriptors are built. **A step that gives a forked
child something it must have before its first instruction goes ahead of the release**, as step 5
did: a child that could send VFS a request against a row not yet filled is the defect the order
exists to exclude.

**PM rolls back at every step.** `SYS_FORK`, `VM_FORK`, `SCHEDULING_START`, `VFS_PM_FORK` and
`SYS_PRIVCTL` each check their result and, on error, `SYS_EXIT` the child plus `mproc::cleanup` the
slot before returning the errno to the parent. Every rollback after `SCHEDULING_START` does
`SCHEDULING_STOP` **first**, while the endpoint is still valid — mirroring `terminate`. **A rollback
undoes every server's half, so it grows with the order**: a refused release (step 6) comes after VFS
has filled the child's row, so that rollback also sends `VFS_PM_EXIT` for the child, after the
`SYS_EXIT`, and traces a refusal as `[diag pm] vfs.exit FAIL e=… rc=…` — without it the dead child's
row would hold references to the parent's open files until the slot's next fork overwrote them
(found in review; ruling 18 of
[7.1's plan](../superpowers/plans/2026-12-26-descriptor-model.md#rulings) — "ruling N" in this
file's 7.1 passages is a row of that table). A refused `VFS_PM_FORK` needs none: VFS changes nothing
when it refuses. The last three steps are boot-server-backed and cannot fail with correct wiring, so
their guards are defence in depth against ever recording an unrunnable child, which would hang the
parent's `wait()` forever.

Fork needs **no new priv wiring**: PM↔VM, PM↔SCHED and PM↔VFS are boot-server `[0, n_active)` edges,
and child↔PM is the `USER_PRIV_ID` edge.

VM's half is `region::fork(parent_nr, child_nr)`, which copies the **whole `ClientRegions`** as a
`Copy` snapshot (slice 4.6b — see [phase-4-servers.md](../plans/phase-4-servers.md)).

### `handle_exec`: nothing is told before `SYS_EXEC`, and nothing runs before the release

(slice 7.1 — see [the design](../superpowers/specs/2026-12-26-descriptor-model-design.md))

Both source forms — a module name, and a path VFS staged — end in `finish_exec` once `SYS_EXEC` has
succeeded. The kernel has left the process **frozen**
([`kernel.md`](./kernel.md#exec--the-kernel-call)), and PM owes it three things, in this order:

1. `VFS_PM_EXEC(target_e)` — VFS closes the close-on-exec descriptors. A refusal is `[diag pm]
   vfs.exec FAIL e=… rc=…`.
2. `VM_EXEC(target_e, image_end)` — VM drops the old image's regions. A refusal is `[diag pm]
   exec.vm FAIL e=… rc=…`.
3. `SYS_PRIVCTL(PRIVCTL_SET_USER)` — the release. Only now does the new image run.

- **Neither notification goes before `SYS_EXEC`.** Every refusal that leaves the caller on its old
  image is made inside that call, so a server told earlier would have to be told to take it back on
  every failed exec — and the battery's `exec.deny` sends PM hundreds of those a boot.
- **Neither refusal stops the release, and neither is relayed.** There is no caller left to relay
  to, and the release is the one step that cannot be skipped: a process never released never runs
  and keeps its slot. All three lines are forbidden markers.
- **A refused release ends the process**: `[diag pm] exec.release FAIL e=… rc=…`, then `terminate(…,
  status_signaled(SIGKILL))`, so the parent's `wait` returns instead of hanging on a process that
  has a new image and can never run it. (The name is `exec.release`, not `exec.privctl`: it says
  what failed for the process, and it does not collide with fork's use of the same kernel call.)
- **PM does not check who sends `PM_EXEC`** (ruling 17). The release writes the shared user
  privilege over whatever the target had, so the hold relies on every caller already being on it —
  true of `init` and everything forked from it, and no server, driver or stub sends the request.
  Whoever first lets a server or a driver exec through PM owns that question
  ([`kernel.md`](./kernel.md#exec--the-kernel-call)).

### One termination path: `terminate`

A process ends in one of three ways — it calls `exit` (`handle_exit`), another process signals it
(`handle_kill`), or the kernel does (`drain_ksigs`) — and **all three end in `terminate(slot,
endpoint, status)`** (pre-Phase-7 chunk 8; until then the kill path was a second, shorter road that
recorded no signal, told SCHED nothing and woke nobody). Slice 7.1 added a fourth caller that no
healthy boot reaches: `finish_exec`, for a process whose release was refused. In order:

1. **`SCHEDULING_STOP` before `SYS_EXIT`, always** — once `SYS_EXIT` bumps the endpoint generation,
   `okendpt` rejects the endpoint and the stop can no longer be issued. The answer is not looked at.
2. **`SYS_EXIT`.** The kernel takes the process off whatever it was blocked on — a `PM_WAIT` PM
   never answered, or a request still queued for PM, which is unlinked and never delivered.
3. **Only if that succeeded:** `VFS_PM_EXIT`; then **zombie, orphans, wake, in that order** —
   `mproc::set_zombie` with the status, `mproc::orphan` with the dead process's pid (read *before*
   the zombie is marked: a zombie answers no `getpid`), and `mproc::wake_parent` — a parent blocked
   in a `wait` this child satisfies is sent the pid and the status and the zombie is reaped on the
   spot. `terminate` is IPC and has no host test: a test helper in `mproc` mirrors the three calls,
   and the function itself is held by reading.

**`VFS_PM_EXIT`'s answer is read** (slice 7.1; it was discarded until then — 6.6's debt 13).
Anything but `OK`, a failed trap included, is `[diag pm] vfs.exit FAIL e=… rc=…`, forbidden. The
zombie and the wake follow all the same: the process is dead whatever VFS said, and withholding them
would hang its parent. The one known cause is `ELOCKED` — a process that dies while VFS is itself
blocked sending to PM in its prologue ([Prologue ordering](#prologue-ordering)) — and its cost is a
row that is not emptied until the slot's next fork overwrites it. **Never discard the answer to a
notification whose loss leaves another server holding state for a dead process.**

**A refused `SYS_EXIT` changes nothing in `mproc`**: the slot stays live beside the live kernel
proc, `terminate` prints `[diag pm] exit FAIL e=… rc=…` (forbidden) and returns the kernel's errno,
and the caller decides what that owes — a reply to a killer, a `SYS_ENDKSIG` to the kernel. Step 1
is not undone. No healthy boot produces one and no way to provoke one was found.

**The status tells an exit from a death.** `status_exited(code)` is `(code & 0xff) << 8`;
`status_signaled(sig)` is `sig & 0x7f` — the layout musl's `WIFEXITED` / `WIFSIGNALED` read. Rust
parents read it with `kernel-shared::wstatus::decode`, which is strict: a word that is neither form
is `Other` and is printed whole. PM **sends the dead process no reply** — not to an exiting caller,
and not to a caller whose `PM_KILL` named itself (judged on the endpoint against the kernel-stamped
`m_source`, never on a pid from the payload).

### `handle_wait`: a pid and options

`PM_WAIT` carries a pid and option bits (`PM_WAIT_PID_OFF`, `PM_WAIT_OPTIONS_OFF`; chunk 8), and a
zeroed payload — every request before chunk 8 — is still "any child, block". `mproc::wait` decides
and does the bookkeeping; the handler only replies. In this order:

1. an option bit other than `WNOHANG | WUNTRACED | WCONTINUED` is `EINVAL` — before the table is
   consulted, so the answer does not depend on what children the caller has (the last two are
   accepted and do nothing: nothing ever stops);
2. `pid < -1` is `ECHILD` (a process group; none exists). `-1` and `0` both mean any child;
3. no selected child, live or zombie, is `ECHILD`;
4. a selected zombie is reaped — reply its pid in `m_type` (always above 0) and its status;
5. otherwise a selected child is alive: with `WNOHANG` reply 0 (status 0, nothing recorded);
   without, set `MF_WAITING` and the awaited pid and **suspend** the parent with no reply until
   `terminate` wakes it.

**A parent waiting for child A is not woken by the death of child B** — B stays a zombie for a later
wait. **There is no async `SIGCHLD`**: its default is to be ignored and nothing can install a
handler, so parent-notify is the zombie plus wait-reap handshake and nothing else.

### `handle_kill`: default dispositions only

`PM_KILL(pid, sig)` (chunk 8) is judged by `mproc::kill_decide`, which changes nothing, **in this
order**: a signal outside `0..NSIG` is `EINVAL`; a pid of 0 or below is `ESRCH` (no group exists);
an unknown pid or a zombie's is `ESRCH`; **a boot server or `init` (`MF_PRIV_PROC`) is `EPERM`
whatever the signal — the probe, signal 0, included**, since POSIX has signal 0 run the same checks
as a real one; then signal 0 is the probe (`OK`, nothing delivered); then the disposition table.

There are no handlers, so the default is the only disposition (`mproc::disposition`): `SIGCHLD`,
`SIGURG`, `SIGWINCH` and `SIGCONT` are ignored as POSIX defaults them, and `SIGSTOP`, `SIGTSTP`,
`SIGTTIN` and `SIGTTOU` are **ignored too** — nothing can stop, and terminating on a stop signal
would be wrong. An ignored signal replies `OK`. Every other number terminates: PM calls `terminate`
**directly**, not through `SYS_KILL` and the kernel's queue, and replies `OK` afterwards — or the
kernel's errno verbatim if the exit was refused. **There is no permission check between user
processes**: there are no uids yet.

### A process is its pid, not its slot

Slice 7.2
([J2](../plans/phase-7-userland.md#j2-pm-gives-a-process-an-identity-that-outlives-its-slot)); how
each works is in [the book](../../book/src/servers/overview.md#pids-parents-and-orphans). The rules
to keep:

- **Store a pid, compare a pid.** `MProc::parent` is the parent's pid. A slot says only *who is
  asking* — it comes from the kernel-stamped endpoint — and is never stored as an identity: the next
  fork may hand it to a stranger. A new field that names another process names it by pid.
- **Every death path runs `orphan`.** There is one, `terminate`, and it stays one. A live child of
  the dead process becomes `init`'s (`INIT_PID`), with no wake; a zombie child is freed on the spot
  and handed to nobody. A path that skipped it would leave entries naming a pid that is gone — an
  unreapable zombie holding a fork slot for the rest of the boot.
- **`orphan_in` ignores a pid of 0 or below** (PM's is 0, and PM is RS's parent), and has **no**
  case for RS's or `init`'s pid. PM does not refuse a `PM_EXIT` from a boot server or from `init`,
  so one would reach it; nothing sends one. RS restarting a server will need a rule here.
- **A pid comes from `alloc_pid`, and from nowhere else.** The counter steps forward, skips any pid
  an in-use entry holds — live or zombie — and wraps at `PID_MAX` (30 000, PM-local) to 2. So a
  reaped pid is `ESRCH` to `kill` until the counter comes round, and no program needs to order its
  probes around a pid being handed out again. `pid_in_use_in` is the one predicate the scan asks;
  **slice 7.8 owes it a second clause** — a pid that names a live process group.

### `mproc` keeps its logic host-testable

`servers/pm/src/mproc.rs` stores a generation-aware `endpoint` per slot (`boot_endpoint(slot)` for
seeded procs, the `SYS_FORK` reply for children) plus the parent's pid, `exit_status`, the awaited
`wait_pid` and `MF_WAITING`. The entries and the pid counter are **one** `Table` in one `UnsafeCell`
static, for the reason VFS's filps and rows are: one borrow reaches both. **Decide, then do**: every
decision — which child a wait takes, what a signal does, what status the parent reads, what becomes
of a dead process's children, whether a death wakes a parent — is a pure `*_in` helper that takes
the slot table as a parameter, and the two termination deciders (`kill_decide_in`, `ksig_decide_in`)
take it by shared reference and change nothing, so the slot becomes a zombie only after `SYS_EXIT`
succeeded. That is what makes them host-tested with no IPC (slice 4.6b — see
[phase-4-servers.md](../plans/phase-4-servers.md); the deciders are chunk 8's).

### Draining kernel signals

`SYS_GETKSIG` **hands off** the pending-signal bitmap, so PM must dispose of every returned
endpoint: `SYS_ENDKSIG` for a survivor, `terminate` with **no** `SYS_ENDKSIG` after for a
termination. A full exit zeroes the signal state and frees the slot, so a post-exit acknowledge just
bounces off `okendpt` with `EDEADSRCDST` (slices 4.5 and 4.6a — see
[phase-4-servers.md](../plans/phase-4-servers.md)). A *refused* exit falls back to `SYS_ENDKSIG`, so
every drained endpoint is still disposed of exactly once.

**The bitmap is read against the same disposition table `PM_KILL` uses** (`mproc::ksig_decide`,
chunk 8): an ordinary live process is terminated with the **lowest-numbered pending signal that
terminates** in its status, and everything else is acknowledged and lives — a boot server or `init`,
a slot with no live process, a process whose pending signals are all ignored. Because this road now
runs `terminate`, SCHED hears of a kernel-raised kill too: on the stubs boot stub D's `SYS_EXIT`
comes one stub-C quantum later than it used to, its zombie carries status 11, and `init`'s first
any-child wait reaps it and prints `minix.rs init: reaped status=0xb`.

## init: PID 1

`init` (`INIT_PROC_NR = 10`) is a **real boot process**, not a hand-installed stub: it is packed
into the MXBI archive like any server and the ordinary `userland.rs` load loop loads it, clears
`RTS_NO_PRIV` and enqueues it — **no PM hand-release**, unlike a frozen stub's `PRIVCTL_SET_USER`.

**It carries user-grade privilege, which is the point.** Its `BootEntry.trap_mask` is `USR_T`, not
`SRV_T`, and it is pointed at the shared user priv slot rather than a dedicated server-grade one
(the `init_boot_image` special-case is in [kernel.md](./kernel.md)). So init SENDRECs its servers
and **makes no kernel calls at all** — exactly the forked-child profile. `USR_T` admits **SENDREC
only**: a user-grade `ipc_receive` fails `ETRAPDENIED`. To block a user-grade process, SENDREC a
request its server holds: init parks in a console read, which VFS parks until input arrives.

**init does four things and proves nothing itself** (pre-Phase-7 chunk 6; until then init *was* the
boot's test suite, and the proofs are now [the battery](#the-battery)'s):

1. **Says hello** — `minix.rs init: hello via VFS write`, PID 1's own first write, through VFS and
   TTY.
2. **Starts the battery.** It forks, and the child `PM_EXEC`s the boot module `battery` — a module
   name, not a path. A refused fork prints `minix.rs init: battery FAIL fork rc=-N`; a refused exec
   is printed by the child (`battery FAIL exec rc=-N`), which then exits with its own positive
   status so the parent's reap prints `battery FAIL status=0x4500` under it.
3. **Reaps every child it has, until it has none** (slice 7.2). One loop on `PM_WAIT` for any child;
   the decision is the pure `step`. Any pid that is not the battery's is a child init never forked —
   an orphan PM handed it, or with `boot-stubs` a demo stub, stub D's zombie being what the first
   `wait()` returns — and gets **`minix.rs init: reaped status=0x<hex>`**, the status whole and **no
   pid**. The battery's pid gets the one verdict line: **`minix.rs init: battery ok`** when the
   status is exactly a normal exit with `execstack::BATTERY_PASS` (`0x42`); otherwise a forbidden
   line — **`minix.rs init: battery FAIL killed sig=<n>`** for a battery a signal ended, **`minix.rs
   init: battery FAIL status=0x<hex>`** for any other exit, status 0 (an `exit(0)`) included
   ([Exit-status probes](./testing-and-markers.md#exit-status-probes)).
4. **Parks** in a `read(0)` loop, discarding what it reads, once `PM_WAIT` answers anything that is
   not a pid.

**`PM_WAIT` is never issued again after an answer that is not a pid.** `ECHILD` is final: every
forked process descends from init and PM keeps every orphan under it, so a childless init means no
forked process exists and none can appear. A loop that asked again would never block — PID 1
runnable for the rest of the boot. The loop therefore leaves through one test placed *after* the
match (`Step::ends_the_waiting`), so no arm can keep it running by forgetting to break. With the
battery judged the non-pid answer parks init in silence; with the battery still out it prints
`battery FAIL wait rc=-N` first, `ECHILD` included. A refused fork of the battery prints its line
and enters the same loop, so a stubs boot's children are still reaped.

**A `reaped` line carries no pid, and its status is its only identity.** It is a boot marker, and a
pid is a number any later fork moves. So a program that means its orphan to be recognised exits with
a code nothing else in the boot uses. The battery pins its own codes with a `const` assertion, and
no other program's: what that assertion holds, and what holds the rest, is under
[Markers](./testing-and-markers.md#markers). The line contains neither `battery` nor `FAIL`, so
nothing that reads the log for a verdict takes it for one.

**`battery ok` means the battery ran to its end, not that every proof passed.** A failed proof
prints its own forbidden line and the battery carries on to the same exit, so read the line with the
forbidden list, never instead of it.

**The verdict needs a fed and typed boot.** The battery exits only after both its proof children
have, and they wait for the feeder and the dumper. On any other boot init stays blocked in step 3
for good and prints no verdict — a boot at rest all the same, since nothing is runnable. It still
reaps: an orphan that dies while init is blocked there wakes it, and the `reaped` line needs no
host's help.

**On a `boot-stubs` boot init never reaches step 4.** Stubs A, B and C are its children and never
exit, so it rests in `PM_WAIT` for good — blocked, not spinning — and nothing drains the console
after the battery ends. A drain there needs a second process.

**A battery killed is reaped like one that exited, and named.** PM wakes a waiting parent for a
death as for an exit and the status carries the signal, so a battery a signal ends — before init's
wait or during it — is `battery FAIL killed sig=<n>`, and `status=0x0` reaches init only from an
`exit(0)`. ([Pre-Phase-7 chunk 8](../plans/phase-7-prep.md#chunk-8-processes-from-c) closed the gap:
before it a kill during the wait woke nobody and init said nothing at all. The line was hand-run
once with a battery made to fault: init had been waiting since before the battery's first line, so
that run is the waiting-parent wake.)

**The park is a console read, never `PM_WAIT`.** With no child left PM answers `ECHILD` at once, and
a loop on that spins — the boot would never rest. A read of an empty console is parked inside VFS,
so init is not runnable and costs nothing. The side effect is that **init eats console input once it
has no child left**: on a default boot, whatever is typed after `battery ok` is read and thrown
away, which also means keyboard echo no longer stops at 256 unread bytes on such a boot. Phase 7
replaces the loop with whatever PID 1 respawns.

`MF_PRIV_PROC` stays set on init's `mproc` seed (unkillable PID 1: a `PM_KILL` naming it is `EPERM`,
a kernel-raised signal is acknowledged). That flag gates only the kill paths — not fork, wait or
getpid — so PM still serves init as an ordinary client.

The `userland/init` crate is **freestanding, like `worker` and not like a server**: dependencies are
`minixrs-ipc`, `kernel-shared` and the brand's `minixrs-abi-note` only, with **no `server-rt` and no
SEF**, its `_start` shim and panic handler are `not(test)`-gated, and its `user.ld` is the
**servers'** script, not `worker`'s (slice 4.8 — see
[phase-4-servers.md](../plans/phase-4-servers.md)): it is `servers/pm/user.ld` but for the header
comment, text at the load base with no ELF headers mapped. `worker`'s was the same until slice 5.5
gave it `FILEHDR PHDRS` and a text start of `SIZEOF_HEADERS` above the base, so that `SYS_EXEC` has
an `AT_PHDR` to hand an exec'd program; init is boot-loaded, gets no auxv, and did not change. A
host test holds `tools/screendump.sh`'s copy of the `battery ok` line to init's.

## The battery

`userland/battery` (package `minixrs-battery`, pre-Phase-7 chunk 6) holds **every proof an ordinary
user process makes of the system at boot**. It is the file that was init's `main.rs`, moved with its
history; init forks and execs it. It is packed into the MXBI archive as an **exec-only module**
named `battery`, like `worker` and `bigprog` — not a boot process, and not on the root filesystem —
and is freestanding in the same way init is, with its own copy of init's `user.ld` (its `EFAULT`
probe's unmapped address depends on that link layout; so, though it is exec'd, it has no mapped
program headers and gets no `AT_PHDR`, which it does not read). Every line it prints begins
`minix.rs battery: `. It is user-grade — SENDREC to PM, VFS and VM, no kernel calls — and it is the
first *forked* process that itself forks, waits and exits, which is the profile a shell has.

**Its order is fixed, and each step is where it is for a reason** (the reasons are comments in
`main`; do not reorder it): the console write proofs; the two proof children; the read path, the
device nodes, the persistence probe, then the write battery and the probes after it, with the leak
probe last among the filesystem probes; the exec denials; the `pm.enosys` probe; the rotation;
`spawn`; the descriptor proofs; the identity and capacity proofs; the end. The standing rule is the
one under [Prologue ordering](#prologue-ordering): a hang must localize to the newest probe, and a
battery of malformed requests goes after the proofs it could take down.

**The exec denials are nineteen probes, and eleven of them are the kernel's** (`exec_denials`, one
line: `minix.rs battery: exec.deny ok n=19`, or a forbidden `exec.deny FAIL <probe>`). Every one is
the battery asking to be replaced and being refused, so the battery still running afterwards is the
proof that a refused exec leaves its caller alone. The first eight are refused for their target —
seven `PM_EXEC`s and one `VFS_EXEC_STAGE` sent past PM. The other eleven (chunk 8's second review)
carry an **argument block** and name `worker`, a module that loads, so that the block is the one
thing wrong and the kernel's `frame_from_block` is what answers: four `EFAULT` (address 0, past
`USER_VA_TOP`, wrapping, unmapped), four `EINVAL` (`argc` 0, a negative `envc`, no final NUL, a
wrong NUL count), two `E2BIG` (a length past `PM_EXEC_ARGS_MAX`, a frame past one page), and
`block-leak`, one refusal 256 times. Three rules they depend on:

- **The image must load.** A block is judged after `load_exec_image`; aimed at a bad image the probe
  would report the image's errno and test nothing of the block.
- **A valid block is a local on the battery's stack.** The kernel's copy does not demand-fault, so a
  block in a page VM has not backed yet is `EFAULT` for the wrong reason. The two `EINVAL` probes
  that are judged after the copy are the control for the `EFAULT` ones.
- **A count that must be refused is sent with a block that would otherwise be accepted.**
  `argc-zero` sends one string as `argc = 0, envc = 1`: with `argc = 0, envc = 0` the NUL count
  would refuse it as well, and the `argc < 1` rule could be deleted unseen. The price is the usual
  one for a denial probe here — if it is wrongly accepted the battery becomes `worker`.

**The `pm.enosys` probe is the last thing before the rotation** (pre-Phase-7 chunk 8). It sends PM
the **last number of PM's band**, `PM_RQ_BASE + 0xFF`, with a zeroed payload and requires `ENOSYS`:
`minix.rs battery: pm.enosys ok`, or a forbidden `pm.enosys FAIL rc=<N>` / `pm.enosys FAIL trap
rc=<N>`. The reply itself is the assertion — a PM that drops what it does not know leaves the
battery blocked there for good, so the regression shows as that line *and everything after it* going
missing, not as a `FAIL` line. The number is the top of the band and not `PM_RQ_BASE + NR_PM_MSGS`
on purpose: the first unassigned number is unassigned only until the next request is added (chunk 8
itself took it, for `PM_KILL`), and two const-asserts fail the build the day the top of the band
stops being free. It forks nothing.

**`spawn` runs once, after the rotation and not in it** (chunk 8, `spawn_proof`). The battery forks,
the child execs `/bin/spawn` with no argument block, and the battery waits for it **by pid** — not
for any child, so a proof child exiting meanwhile stays a zombie for the end to reap (the descriptor
proofs' waits, below, are by pid for the same reason). `spawn` (`userland/spawn/spawn.c`) is the C
program that proves processes from C: it forks a child that checks `getppid()` and `execve`s
`/bin/args` with three arguments and one environment string, waits for it by pid and requires exit
status 4 (`args` exits with its `argc` when given arguments); forks a child that spins, polls it
once with `WNOHANG` (0), kills it with `SIGTERM` and requires a status naming signal 15; then checks
five refusals. Its lines are its own (`minix.rs spawn: …`); the battery adds **`minix.rs battery:
spawn ok`** for exit 0, or a forbidden `spawn FAIL status=0x<hex>` / `killed sig=<n>` / `fork rc=-N`
/ `wait …`. Three rules it depends on:

- **Not a rotation entry**: it forks, and a forking child inside a round would move the fork slots
  the markers name and spend the pool's headroom at its widest point. After the rotation `spawn` and
  its one live child take two slots on top of the battery's three — five of the 44.
- **A `spawn` failure does not change the battery's exit status** — its forbidden lines fail the
  boot, the rule every proof follows — with one exception: a failed by-pid wait leaves a child that
  may be alive, which the end treats as an abandoned round.
- **In the worker-fallback flavour the stand-in's exit code is accepted**, so that boot prints
  `battery: spawn ok` without `spawn` having run; `spawn`'s own lines are what say the real one did.

**The descriptor proofs run once, after `spawn`** (slice 7.1, `fd_proofs`): six probes by raw IPC,
one line each, a failed one reported and stepped over, then `/bin/fds`. What each proves is in
[the book](../../book/src/servers/overview.md#the-descriptor-proofs) and the lines are under
[Markers](./testing-and-markers.md#markers); the rules they were written to are these.

- **After the rotation, for `spawn`'s reason**: `fd.inherit`, `fd.cloexec` and `fds` fork, and each
  child takes a slot no marker names. Each is reaped **by pid**, and a failed wait is treated as an
  abandoned round.
- **`fd.inherit` is the slice's proof**: the child writes through a descriptor it never opened and
  the parent's `lseek(fd, 0, SEEK_CUR)` says 5. The offset is asked of the *parent's* descriptor,
  untouched since the open — `got=0` is a child that wrote through an open file of its own.
- **A size VFS keeps to itself is found, not imported.** `fd.deny` fills its row by `dup` —
  `F_DUPFD` with argument 0 — until `EMFILE`, each answer having to be the next number up, and takes
  the first number it could not have as the row's size. The battery does not name `NR_FDS`, which is
  not ABI.
- **A refusal is probed with one hole in the row.** Three of `fd.deny`'s twenty need the row full;
  the other seventeen are sent with exactly one free descriptor — the "closed descriptor" several of
  them name, and the place a wrongly accepted request would land, so that it is accepted visibly
  instead of being refused for want of room.
- **An exact answer where the request names one.** `fd.dup` requires the copy to be exactly the next
  descriptor and `F_DUPFD` to land exactly on its floor, not merely "at or above" (ruling 20): a
  looser check passes a VFS that allocates from the wrong end.
- **Only the new image can judge close-on-exec.** `fd.cloexec`'s child opens three descriptors,
  marks two (one by `O_CLOEXEC`, one by `F_SETFD`) and execs `/bin/fds` as `fds check +<kept>
  -<gone> -<gone>`; the verdict is the judge's exit status. The judge asks with a zero-length
  `write`, so a descriptor meant to survive must be open for writing — VFS judges the access mode
  before the length ([Open flags and dispatch](#open-flags-and-dispatch)).
- **`vfs.pm` names nobody.** Its `VFS_PM_FORK` and `VFS_PM_EXEC` carry `NONE` as every endpoint, so
  a VFS whose `EPERM` gate is missing answers `EINVAL` and touches no row: the probe fails without
  damaging the process that sent it.
- **`fds` is a row of `C_PROGRAMS` and a name in `worker`'s `ARGV0_NAMES`**, and the one name
  `worker` accepts an argument block under. In the worker-fallback flavour `fd.cloexec ok` and `fds
  ok` print and say only that the exec and the wait worked (ruling 21) — observed on that flavour's
  boot of 2026-12-27, where `fds`'s own eight lines are missing ([`ci.md`](./ci.md)).
- **`fds ok` and `fds`'s last seven lines need the musl fork's `dup`/`dup3`/`fcntl` commit**, which
  `external/musl` pins since the slice's bump — the hand-off rule,
  [`abi.md`](./abi.md#the-forks-half-is-a-hand-off-not-an-edit). Against a library without it the
  run is `fds: dup FAIL dup rc=-1 errno=38` and `battery: fds FAIL exit status=0x200`, a line and a
  status; against the SDK's older one, `fds: inherit FAIL fork rc=-1 errno=38` and `status=0x100`.

**The identity and capacity proofs run once, after the descriptor proofs and last of all** (slice
7.2, `identity_proofs`): `orphan`, `orphan.zombie`, `pid.fresh`, `vm.brk` and `proc.cap`, by raw
IPC, a line each, a failed one reported and stepped over. What each proves is in
[the book](../../book/src/servers/overview.md#the-identity-and-capacity-proofs) and what moves each
line is under [Markers](./testing-and-markers.md#markers); the rules they were written to are these.

- **After the rotation, for `spawn`'s reason**, and four of the five fork. **`proc.cap` is last, and
  the two orphan probes come before it**: it counts the pool to the last slot, so it is also what
  says they left none behind.
- **A process the battery cannot wait for proves itself.** `orphan`'s grandchild is init's child by
  the time it passes; it prints its own `ok` line and exits with a code only it uses, and init's
  `reaped status=0xa500` is the other half of the proof. Nothing orders init's line against the
  battery's.
- **A poll for another process's progress is bounded.** The grandchild asks `PM_GETPID` until its
  parent is pid 1, and `orphan.zombie`'s middle process asks `PM_KILL(child, 0)` until `ESRCH`, each
  at most `IDENTITY_POLL_TRIES` (10 000) times: a PM that never obliges costs a `FAIL` line, not a
  process spinning for the rest of the boot. The battery's own poll for `orphan`'s grandchild to be
  gone is bounded at four times that (`ORPHAN_GONE_TRIES`), so that the watcher outlasts the process
  it watches.
- **Fill a pool with waiters, not with spinners, readers or zombies.** `proc.cap`'s chain is
  processes each blocked in `PM_WAIT` for the next: every link alive, none runnable. Spinners starve
  the boot; console readers collide on VFS's one waiter; zombies hold PM's slot and exercise no
  other server's row.
- **An exact count needs every other holder accounted for or waited out.** The battery polls its
  proof children with `WNOHANG` and counts the unreaped ones. The one holder that is not its child,
  the orphan's grandchild, it waits out by pid: the middle process, which got the pid from its
  `fork`, writes it through a descriptor it inherited from the battery, and the battery reads it
  back and asks `PM_KILL(pid, 0)` until `ESRCH`. **A pid crosses a fork upwards through a shared
  open file**, there being no pipe yet; the grandchild closes its inherited copy first, by the
  descriptor rule under [Markers](./testing-and-markers.md#markers). `ESRCH` says dead, not reaped,
  and `proc.cap`'s retry is for the difference: the rule — which outcome is taken again, how often,
  and why that weakens nothing — is under [Markers](./testing-and-markers.md#markers).
- **A line written while the whole pool is blocked is a whole line.** The deepest link writes
  `proc.cap top depth=<d> attempt=<n>` — not a byte, which would be glued to the battery's next
  line. That line is not a marker; [Markers](./testing-and-markers.md#markers) has the rule and the
  reason.
- **A failed probe does not change the battery's exit status**, as for every proof; only a forked
  child the battery could not reap does, as an abandoned round.
- **All five are Rust on raw IPC**, so the worker-fallback flavour owes every one of their lines.

**The proof children are forked in a fixed order, hold a fork slot each, and are reaped by pid.**
The `read(0)` child is the battery's first fork and the `/dev/hvc0` child its second, both through
one `fork_proof_child`. The order is load-bearing: the serial reader has to be the *older* entry in
VFS's park table for the per-driver walk to have something to pass over (see
[Parking a console read](#parking-a-console-read)). Neither is one of the rotation's children, and
each comes back whenever its console happens to be fed — in the middle of the rotation or after it,
by the feeder's clock — so **every `wait()` in the battery checks the reaped pid against both
first**: one reaped during a round is absorbed and does not count towards the round, which waits
again. What the slots do to the fork-cycle markers, and why a proof child closes its descriptor
before it exits, are in [`testing-and-markers.md`](./testing-and-markers.md#markers).

**The `read(0)` child reads two lines, and the keyboard's is the second** (slice 6.8, K12). Having
printed `stdin ok` for the serial probe it reads fd 0 again — the same descriptor and the same input
ring in TTY, which the keyboard also fills — until it holds the fourteen bytes `tools/screendump.sh`
types over QMP, and prints `kbd ok n=14` or one `kbd FAIL …` line. After `stdin FAIL` it exits
without a keyboard line. It writes **no prompt**: the echo of what was typed is TTY's, not the
child's, and what makes the typed row clean is when the host types
([The typed look](./testing-and-markers.md#the-typed-look)). The child's exit status is the last
verdict it gave. Extending the first child rather than forking a third keeps the fork order above;
the price is that the two proofs share one reap. A fed boot nobody types at leaves the child parked
in its second read for the rest of the boot, exactly as an unfed one leaves it in its first.

**The rotation is three rounds of five, forked together and reaped together** (`ROTATION_ROUNDS`,
`ROTATION`). A round forks `worker`, `/bin/hello`, `bigprog`, `/bin/fileio` and `/bin/args` — two
module names and three paths, so both exec forms run — and then reaps all five before the next round
forks anything. (Four until pre-Phase-7 chunk 7 added `args`, the C program of two source files.)
Three things follow, each by construction:

- **The five overlap.** The C programs running side by side — `hello` and `fileio` above all — is
  what proves per-process `TPIDR_EL0`; until chunk 6 that overlap existed only because stub D's
  zombie left the endless rotation one child deep.
- **At most one `fileio` is alive**, which matters because it truncates and rewrites the one
  `/etc/seekhole` ([Writing probes and denial batteries](#writing-probes-and-denial-batteries)).
- **Each round reuses the fork slots of the one before** under an advanced endpoint generation — by
  construction, and **no longer proved by the `ok` line**: the rule that says why, and which line
  proves it now, is "Raising a capacity can void a proof" under
  [Mutation testing](./testing-and-markers.md#mutation-testing). The first round is every program's
  first exec, which their own markers need; the second is the exec-teardown proof one pass cannot
  give; the third reuses a slot that has already been reused once, so the second round's own
  teardown is exercised too — a probe proves as many events as it causes.

**`worker` must stay first in `ROTATION`**: slice 5.5's `exec stack ok` is keyed on the pid of the
first child forked from slot 0, so reordering the array silently retires that marker. **And a new
entry goes last**: the fork-slot markers name the first round's slots in array order, and each entry
is one more fork, exec and exit ahead of lines the kernel's trace heads have to hold — the count and
the constants are under the fork-cycle bullet of [Markers](./testing-and-markers.md#markers).

**Every child's exit status is checked**, not only the first `worker`'s: `worker` exits with
`EXEC_STACK_PROBE_PASS`, the other four with 0 (a C program replaced by the `worker` fallback may
exit with `worker`'s code). After the last round, if every fork worked, every status was right and
the children reaped number rounds × `ROTATION.len()`, the battery prints **`minix.rs battery:
rotation ok rounds=3 n=15`**, both numbers formatted from the constant and the count. Anything else
is a forbidden `rotation FAIL round=<r> …` line as it happens — a wrong status, a refused fork or
exec, a failed `wait` — and no `ok` line; a failure does not stop the remaining rounds. **A child a
signal ended is named as one**: `rotation FAIL round=<r> pid=<p> killed sig=<n>` in place of the
`status=0x<hex>` spelling, whether the kill landed before the battery's `wait()` or during it, and
the round still ends (chunk 8; the same words — `killed sig=<n>` — follow `exec stack FAIL`, `stdin
FAIL` and `hvc0 FAIL` for those children). What the status check cannot see is a program that exits
0 having done nothing: for the four that exit 0, their console lines are what prove they ran.

**The end is a line and an exit.** After the identity proofs the battery waits for its proof
children. When the `/dev/hvc0` child has been reaped and the `read(0)` child is the only child left,
it prints **`minix.rs battery: kbd wait`** once and waits again; when that child is reaped it exits
with `BATTERY_PASS`. The line is the typed look's gate: what it promises, when it is withheld and
why the dumper needs `stdin ok` beside it are under
[The typed look](./testing-and-markers.md#the-typed-look). **After an abandoned round — or a failed
wait for `spawn` or for a child of the descriptor or identity proofs — the battery never exits with
`BATTERY_PASS`**: that status says every child the battery forked was reaped, and a round whose
`wait` failed left children that may still be alive. `kbd wait` is withheld then, so while the
`read(0)` child is alive the battery stays blocked behind it; and when no proof child is left to
wait for it exits with `ENDED_EARLY` (1), which init reports as `battery FAIL status=0x100`. A
failed `wait` here prints `end FAIL wait rc=-N` (forbidden) and exits the same way.

**Without a feeder and a dumper the battery never exits.** Unfed, both proof children stay parked
and the battery stays in `wait()` behind them, holding three fork slots — its own and theirs — for
the whole boot; fed but not typed at, it prints `kbd wait` and waits for keys that never come. A
host test in the crate holds `tools/feed-console.sh`'s and `tools/screendump.sh`'s copies of its
probe and verdict text to its own.

## The grant pool: the client side

`server-rt::GrantPool<const N>` is **a value the server owns** — a `main`-frame local, never
`init_fresh`'s frame. That ownership is what keeps `server-rt` `#![forbid(unsafe_code)]`: there is
no static to hand out and no interior mutability to justify.

`ensure_registered` compares the pool's live address against the last registered one and re-issues
`SYS_SETGRANT` if they differ, so a pool that moved is re-registered rather than silently describing
the wrong memory. The kernel half of the grant contract is in [kernel.md](./kernel.md); the
`GrantEntry` ABI is in [abi.md](./abi.md) (slice 5.2 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

## Request and reply contracts

These bind every band. The band bases and request numbers themselves are in [abi.md](./abi.md).

### Always reply

A server or driver **replies** to an unknown `m_type` — with `ENOSYS` — where DS may drop one. A
driver's and a server's clients all SENDREC, and a dropped request blocks the caller forever (slices
5.3 and 5.4 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

**Who does what, exactly** (read in the source, pre-Phase-7 chunk 8). **PM, VFS, VM and every driver
answer `ENOSYS`** — PM only since chunk 8: its dispatch ended `_ => {}` until then, and the
battery's [`pm.enosys` probe](#the-battery) now holds the arm on every boot. **DS, SCHED and RS
still drop**: DS by this rule's own allowance, SCHED and RS because nothing user-reachable is their
client (the shared USER slot may send to PM, VFS and VM only, and RS serves no requests at all).
SCHED's drop was looked at in chunk 8 and left alone on purpose. So the phase file's old sentence
that PM "alone" dropped unknown requests was wrong twice over, and every server a user process can
reach now replies.

Two things are not exceptions to this, though they look like one. **A notification is not a
request** — its sender is not in a SENDREC — so VFS replies to none, whoever sent it; and **a reply
may be deferred**, as long as exactly one is eventually sent. Both arrived with slice 6.5 and both
are stated under [Parking a console read](#parking-a-console-read).

**The hazard this rule carries: two processes that each answer an unknown message can answer each
other for ever.** The rule assumes every message a server receives is a request from a caller
blocked in `SENDREC`. A message that is *not* one — a reply that arrives at the receive loop instead
of at the `SENDREC` it belonged to — is unknown to the receiver, gets `ENOSYS` **sent** back, is
unknown to *that* receiver, and so on. Slice 6.5 saw VFS and TTY trade 32,525 of them, silently:
nothing fails, nothing prints, and both servers keep serving in between. That time the stray message
came from a kernel defect, since fixed
([`kernel.md`](./kernel.md#a-pending-notification-is-never-the-reply-to-a-sendrec)) — but the defect
was only one way in. **A notification that reaches a server's request dispatch starts the same
exchange**: 6.5's mutation run let TTY's notification fall into VFS's dispatch, VFS answered TTY's
notification with `ENOSYS`, and from that first notification onward the two traded replies, VFS's
console `SENDREC`s answered `ELOCKED`, userland output collapsed from 8,489 lines to 54, and **no
`FAIL` line printed**. So the hazard is one misplaced arm away in any server that is both called and
notified by the same peer, and a boot that falls into it degrades silently rather than failing. The
rule stands unhardened all the same — the fix, never answering a reply-shaped message, changes what
every server's unknown-message arm does — and the exposure is a carried debt
([`phase-6-virtio.md`](../plans/phase-6-virtio.md#slice-65-tty-rx--pl011-receive-interrupt--cdev_read)).
**Slice 6.8 narrowed it for one pair and paid nothing.** TTY and `vinput` are the second pair in
which one process both `SENDREC`s and is notified by the other, and there TTY never answers its peer
at all: a notification from `vinput` starts a pull, and **any other message from `vinput` is dropped
ahead of the request dispatch** (see
[TTY is a CDEV client of the keyboard](#tty-is-a-cdev-client-of-the-keyboard)). That is sound only
because `vinput` is never TTY's client, so nothing it sends outside a reply can be a request; it
takes TTY's side out of the exchange for that pair and no other. VFS and TTY, VFS and `vcon`, and
every pair to come are exactly as exposed as before. Until the debt is paid: handle `NOTIFY_MESSAGE`
**before** the request dispatch in every receive loop, never send a server a message outside a
`SENDREC`, and read a stray `ENOSYS` exchange in a trace — or a boot whose output thins out with
nothing reported — as exactly this.

### Define and refuse, never fold into `ENOSYS`

A request you know about but decline gets its own errno, never `ENOSYS` — because `ENOSYS` is
already the unknown-`m_type` answer, and reusing it makes "doesn't know about this" and "knows and
refuses" indistinguishable. `BDEV_WRITE` was defined this way and answered `EROFS` (it stores for
real as of slice 5.10a), and VFS's `do_write` answered `Ok(Fd::File { .. }) => EROFS` rather than
folding it into the unused case — in both cases the refusal arm was the one-line landing site for
the real implementation (slices 5.7, 5.8 and 5.10a — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)). PM's `PM_GRANT_TEST` is the same shape since
pre-Phase-7 chunk 8: the demo request is VFS's alone, and **any other sender is answered `EPERM`**,
not the unknown-request `ENOSYS` and not the silent drop it got before. VFS's own is a plain
`ipc_send` and is still not answered.

### The granter is `m_source`, never a payload field

No request in the CDEV, BDEV or FS bands carries a `granter` field: the server takes it from the
kernel-stamped `m_source`. The general confused-deputy rule this follows from is in
[kernel.md](./kernel.md#grants--the-governed-cross-address-space-copy).

The rule binds the *granting* side too: when VFS issues a `CPF_MAGIC` grant naming a caller's
buffer, the owner is the kernel-stamped `m_source`, never a payload field — VFS holds `SYS_PROC`, so
a caller-supplied owner would let any client aim that copy at a third party. **There must never be a
field for it.** Same for a control-plane `sys_copy(caller_e, …)`: `SYS_COPY` has no per-target
authorization at all, so a payload-supplied source would let any client read any process through the
server (slices 5.4, 5.7 and 5.8 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Short transfers: who may, who may not

Reply `m_type` **is the byte count** (`>= 0`) on `CDEV_WRITE`, `CDEV_READ`, `BDEV_READ`,
`VFS_WRITE`/`VFS_READ`, `FS_READ` and `FS_WRITE`.

- **`CDEV_WRITE` over `CDEV_MAX_IO = 256` is a short write, not a failure** — POSIX `write()`, and
  what lets a driver stage through a `main`-frame buffer with no allocator; the client re-sends with
  `offset` advanced.
- **`CDEV_READ`: `0` is EOF and a short read is legal**, so VFS sends one request and never loops.
  One negative answer is not a failure either: **`EAGAIN` means nothing is buffered and the driver
  owes the caller one `NOTIFY`** — see
  [A character driver never withholds a `CDEV_READ` reply](#a-character-driver-never-withholds-a-cdev_read-reply).
- **`FS_READ` is clamped — a short read, not `EINVAL`** — and **a short `FS_WRITE` is normal**: the
  client is VFS, whose job is hiding staging from POSIX, and a read is short at EOF regardless.
- **`BDEV` refuses an over-long or out-of-range request with `EINVAL`, not a short read.** Its
  client is a filesystem that cannot interpret half a block. `EIO` is not available for this: on the
  BDEV band it means the request was well-formed and the *device* failed, and since slice 6.3
  `virtio-blk` really answers it (see [Block drivers](#block-drivers)).
- **`VFS_EXEC_STAGE` is the exception inside VFS: a short stream is `EIO`, not a short stage.** It
  is the one VFS transfer that may not be partial — an ELF cannot be loaded in pieces by a loader
  with no filesystem — so the surrounding "short transfers are normal" contract for
  `FS_READ`/`FS_WRITE` does **not** apply to it. State the exception before writing another staging
  path, or the wrong rule gets copied (slice 5.9 — see
  [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

These are not inconsistent: refuse when the client cannot use a fraction, clamp when it can (slices
5.3, 5.7, 5.8 and 5.10a — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Error relay

A negative `SYS_SAFECOPY` result is relayed **verbatim** — `EPERM` (bad grant) and `EFAULT`
(unmapped buffer) are different client bugs and must stay distinguishable.

A `BDEV_READ` failure inside MFS becomes **`EIO`**, because MFS's client addressed a *file*, not a
block. The two rules read as contradictory and are not: relay verbatim when the caller owns the
object that failed; translate when it does not (slices 5.3 and 5.8 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Control plane travels inline; data travels by grant

A path, a name or a key rides **inline in the payload**, NUL-padded to a fixed width — `FS_PATH_OFF`
NUL-padded to `FS_PATH_MAX = 64` (so the longest path is 63 bytes, and a field with no NUL is
`ENAMETOOLONG` rather than a truncation that could resolve to another file), the `PM_EXEC` name, the
`DS_PUBLISH` key. Inline costs the callee no staging buffer — its scarcest resource — and deletes
the confused-deputy question, because there is no granter.

Data travels by grant with **no granter field and no grant-offset field**. Two shapes follow from
that, and both are deliberate:

- The CDEV loop advances a payload `offset` against one standing grant.
- VFS **re-grants per round** on `FS_WRITE` — a fresh magic grant over exactly the bytes that round
  will move, revoked after. Do not add an offset field to buy the other shape: re-granting is what
  keeps the confused-deputy surface at zero, and it costs one kernel call a round.

`FS_WRITE` reuses `FS_READ`'s payload field for field (inode, grant id, byte count, position) and
`FS_CREATE` reuses `FS_LOOKUP`'s wire codec verbatim, request and reply alike — one wire codec and
one clamp serve both directions. Only the grant's direction bit differs (`CPF_READ` vs `CPF_WRITE`),
checked by the kernel's `verify_grant` and **re-implemented by no server** (slices 5.8, 5.10a and
5.10b — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Don't stub a request nobody consumes

A request without a consumer is better absent than stubbed. MFS keeps **no per-open state**, so
there is no PUTNODE — which is also why `VFS_CLOSE` sends the FS nothing — and `FS_LOOKUP`'s reply
carries mode and size instead of a separate stat (slice 5.8 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

## The 64 KiB stack

A server gets exactly `uspace::USER_STACK_BYTES` — 16 pages, all mapped eagerly at image load, with
an unmapped guard page (`uspace::USER_STACK_GUARD_BYTES`) immediately below and
`uspace::USER_REGION_LIMIT` below that. Overrunning the stack now *faults* in the guard page instead
of walking silently into the mmap arena — but a fault is still a crash: VM turns it into a SIGSEGV
that prints nothing `tests/qemu-boot.forbidden` catches, so the failure is still silent in the log.

- **A 4 KiB block buffer is a `main`-frame local again.** Under the old one-page stack it could not
  be — the frame base would have landed below the mapping — so `fs/mfs` kept its block and staging
  buffers in `.bss`. Sixteen pages made a block-sized local plausible again, which is precisely what
  `fs/mfs/src/lib.rs`'s `const _` tripwire was written to prompt. It has **fired and been
  re-aimed**: it now asserts `MFS_BLOCK_SIZE * 4 <= USER_STACK_BYTES`, the margin that keeps two
  block buffers plus ordinary frame overhead comfortably inside a frame. That margin, not the buffer
  count, is what `uspace::USER_STACK_BYTES` is published for — a server author has to be able to
  answer "may this be a local at all?" from a constant rather than from a comment.
- **Bigger buffers still belong in `.bss`.** VFS's 512 KiB exec stage would overflow a 64 KiB stack
  eight times over, so it stays a static, and so does `virtio-blk`'s 20 480-byte partition-table
  buffer (five blocks, read once per boot) — the same `UnsafeCell` newtype with a hand-written
  `Sync`. The stack grew enough to make a *block* a local, not enough to make a half-megabyte
  staging buffer one.
- MFS's move out of `.bss` does **not** weaken TTY's "stage in `main`'s frame, not a static" rule —
  it satisfies it. That rule's load-bearing half is *the buffer outlives every call that names it*,
  and `main` never returns, so a `main`-frame local is as stable as a static: MFS's grant to the
  block driver it selected is still issued once at boot (on a boot with no root it is issued to a
  `vblk` that declined and then revoked, and nothing replaces it) and `ensure_registered` still
  never re-fires. A **helper's** frame would compile and then leave the driver safecopying into a
  dead one; that is the shape to refuse.
- The capability token around MFS's block buffer is independent of where the buffer lives. Its
  load-bearing half is that `Blocks::read(&mut self) -> &[u8; N]` makes "hold a directory block
  across the next fetch" a borrow-check error, and that survived the move from `.bss` to `main`'s
  frame unchanged.
- **TTY's `main` frame is 21 696 bytes — a third of the stack — and that is the console, not a
  leak.** The text grid and the shadow of what has been painted (`Grid`, `paint::Shown`) are 10 240
  bytes each, and both are `main`-frame locals passed down by `&mut`, so that no static and no
  `unsafe` is needed to reach them (slice 6.7, at 21 376 bytes; it was 11 136 with the grid alone).
  Slice 6.8's keyboard added 320: the one-entry `GrantPool`, the keymap's five flags, and the locals
  of the inlined `kbd_pull` — two 64-byte arrays and a request `Message`. Two things follow. A third
  array of that size does not go in the same frame without a look at the budget. And **measure this
  frame by reading its prologue, not with the one-liner**, which reports 5312 for it (`0x1000 +
  0x4c0`; 4992 at 6.7's size): a frame this large is a stack-probe loop, the blind spot described
  beside the recipe in [build-and-boot.md](./build-and-boot.md).
- **Do not grow a server's stack for a demo.** 64 KiB rather than 256 KiB is deliberate: at 256 KiB
  a server author stops thinking about the stack budget at all, which is the discipline this
  constant exists to enforce.

Check the largest stack frame in a built server whenever a handler grows a buffer — the
`llvm-objdump` recipe is in [build-and-boot.md](./build-and-boot.md), and note the warning there
that the obvious one-line version of it under-reports large frames by 7.5x (slices 5.7 and 5.8 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md); the stack grew to 64 KiB in the user-VA-map slice
— see [phase-6-prep.md](../plans/phase-6-prep.md)).

## Drivers

### Replying, relaying, and register layouts

Beyond the shared contracts above, the driver-specific rules:

- PL011 register offsets are **duplicated** in `kernel/src/arch/aarch64/uart.rs` and
  `drivers/tty/src/pl011.rs` and cannot be shared: the kernel crate is bare-metal-only and pinned by
  `forced-target`, so it can never be a user-space dependency, and a register layout is a hardware
  fact, not a shared ABI.
- **QEMU 11.0.3's PL011 has no TX FIFO:** `INT_TX` is set on every `DR` write and cleared by a
  `UARTICR` write. Acking with `UARTICR` instead of clearing `TXIM` re-fires on every byte printed
  (6.1 measured 83,741 interrupts in 60 s) while `irq ok` still prints. Disarm the TX interrupt by
  clearing `TXIM`, and leave it clear: the kernel's polled console writes the same UART.
- **TTY's line has one owner with three phases, and a `FAIL` line for each way it can stop.**
  `irq.rs`'s `IrqService` runs the two-round TX delivery proof (`Proof`), then sets `RXIM | RTIM`,
  prints `rx on` and services receive for the rest of the boot (`Rx`); `Stopped` is a line left
  masked after a failure that has already been printed. A proof round that goes wrong prints `irq
  FAIL bits=…` or `irq FAIL enable rc=…`, receive is never turned on, and — since slice 6.6 — the
  service enters `Stopped` (before, it stayed in `Proof`, and could print `irq ok` after an `irq
  FAIL bits`). The transition is one pure function, `Phase::after(rearm)`, host-tested per cause,
  and nothing leaves `Stopped`: `IrqService::can_receive` is `false` from then on, which is what
  makes a read answer `EIO` (see
  [the `CDEV_READ` contract](#a-character-driver-never-withholds-a-cdev_read-reply)). In the `Rx`
  phase a notification that drains nothing is legal once — it is the price of acknowledging before
  draining — but `RX_EMPTY_STORM` (64) **consecutive** empty ones print `rx FAIL storm` and the line
  is not re-armed, and a refused re-arm prints `rx FAIL enable rc=…`. A byte that finds the 256-byte
  input ring full is dropped (the newest is the one lost) and the first drop of a boot prints `rx
  overflow`. All of these are forbidden markers. 6.1's post-proof `irq FAIL extra` guard — every
  notification after the proof was a failure — is gone: it could not survive a line that is meant to
  keep firing. The storm guard is what would now report a line that keeps firing with nothing to
  receive; the count is a pure `EmptyRun`, host-tested, because no healthy boot reaches it — and no
  unhealthy one that QEMU can be made to produce: skipping the drain leaves bytes stuck in silence
  rather than a storm, since QEMU drops the line on the `UARTICR` write. `rx FAIL storm` has host
  coverage only.
- **A driver that owns an interrupt line claims and re-arms it through `minixrs-driver-rt`'s
  `IrqLine`** (`drivers/tty` does since slice 6.2). The crate's `src` is on the shared
  `rerun-if-changed` list in `kernel/build.rs`, so an edit re-embeds every driver ELF.
  `drivers/memory` deliberately does not depend on it: it has no interrupt and no device.

- **A driver identifies an interrupt by `m_source == boot_endpoint(HARDWARE)`, never by payload,**
  and re-arms with `IRQ_ENABLE` only after draining and acknowledging at the device — the kernel
  leaves the line masked until then, and a re-enable before the device is quiet re-enters at once
  (slice 6.1 — see
  [I12](../superpowers/specs/2026-09-29-sys-irqctl-design.md#i12--one-pattern-for-tty-rx-virtio-console-and-virtio-blk)).
  For a **virtio** device the acknowledgement comes *before* the drain: `InterruptStatus` is a
  level, so acknowledge exactly the bits read, walk the used ring until `pop_used` returns
  `Ok(None)`, then `rearm` — an acknowledgement placed after the walk would clear a completion that
  landed between the last pop and the ack, and the re-arm would find the line low. The order is
  written once, in `driver-rt`'s crate documentation. Re-arm after **every** interrupt on a healthy
  device, including one whose walk completed nothing: 6.3's mutation that dropped the re-arm hung
  the disk boot before `root ok`
- **PL011 receive takes the virtio order too: acknowledge, drain to empty, re-arm** (slice 6.5, R4).
  TTY writes `UARTICR = RXIC | RTIC`, reads `DR` until `FR.RXFE`, then `IRQ_ENABLE`. I12's original
  text had the drain first, and for an *event* source that loses a keystroke: a byte landing between
  the last `RXFE` test and a later `UARTICR` write has its interrupt acknowledged away with the byte
  still in the FIFO, and the re-arm finds the line low until the next byte arrives. Acknowledged
  first, a late byte raises a fresh interrupt that the re-arm takes; the cost is at most one
  notification that finds the FIFO empty. The TX *proof* keeps the other order (clear `TXIM`, then
  re-arm), because its source is a condition, not an event. TTY writes neither `UARTLCR_H` nor
  `UARTIFLS` — the kernel's console shares the UART and the loop is right with the FIFO on or off —
  and it sets `RTIM` beside `RXIM` so a FIFO holding fewer bytes than its trigger level still
  interrupts. **The order is held by this argument and by no test**: under QEMU, draining first
  moves no marker. The re-arm is a different matter — a dropped `IRQ_ENABLE` loses `stdin ok`, but
  only because the feeder sends its probe in two chunks (see
  [Fed boots](./build-and-boot.md#fed-boots))
- **A driver that wakes a waiter does it after the re-arm**, so its line is live again before the
  waiter can come back with a request. In TTY that is why `IrqService::on_notify` only *reports*
  that bytes arrived and `main` sends the `NOTIFY`; in `virtio-console` it is why `on_interrupt`
  returns what its two walks found and `service` sends the `NOTIFY` afterwards, and `virtio-input`'s
  `service` does the same for its one walk
- **`pop_used` returning `Err(QueueFault)` ends the device, it is not an element to skip.** A fault
  is sticky — nothing was consumed, so popping again reports it again — so stop the walk, write
  `FAILED`, print one `virtio FAIL step=io …` line, leave the line masked, and answer `EIO` from
  then on. The same goes for anything else that leaves a request unanswerable: a `rearm` that fails
  (the next completion would never arrive, so the next request would hang) and a failed receive
  while a request is in flight. 6.2's queue skipped a bad used element silently. **A used element
  nobody was waiting for is a fault too, even when the queue itself accepts it**: `virtio-console`
  ends its device on a `transmitq` completion for a head that is not the one in flight, and on a
  `receiveq` completion while its one buffer is already held (`port.rs`'s `Fault`). `virtio-input`
  ends its device on a used element that is not exactly one 8-byte event, on a head that is none of
  its buffers, and on a buffer that will not chain back — and a wrong length is decided before the
  bytes are looked at, which is also what keeps a device returning zero-length elements from being
  re-posted for ever (`events.rs`'s `decode_used` and `InFlight`). And a **character** driver that
  ends its device also sends its recorded waiter one `NOTIFY`, so a parked reader's retry hears the
  `EIO`
- **A driver waiting for its own completion receives from `HARDWARE` only**, blocked, never polling.
  The filter is what makes one-request-in-flight need no queue in the driver: a second client stays
  a blocked sender in the kernel until the main loop receives again. **Every interrupt taken in that
  wait goes through the driver's one handler**, not a cut-down copy of it: `virtio-console`'s
  transmit wait walks `receiveq` as well as `transmitq`, so input that lands during a write is taken
  and its waiter notified from inside the wait (VFS is mid-`SENDREC` to the driver then, and the
  kernel keeps the notification for its next plain `RECEIVE`). The cost is stated, not hidden — a
  device that never completes hangs the driver with its client behind it, nothing reports it (RS
  pings DS, VM, SCHED, VFS and PM, never a driver — the symptom is the marker set going missing
  behind a silent `vblk` and MFS), and there is no timeout because no user-space driver holds an
  alarm
- **A virtio driver brings its device up after `sef_startup`, in straight-line code, never inside an
  `init_fresh` callback**: a callback that returns non-`OK` fails startup and leaves the driver
  spinning with no way to say why, where bring-up after the handshake can print one `[diag]` verdict
  line. No bring-up step waits on a register or a ring; and a failed step prints its name (`virtio
  FAIL step=<step>`), abandons the rest, and leaves the driver in its receive loop, replying to
  every request rather than dropping it. A driver whose `SYS_GETINFO(GET_VIRTIO_MMIO)` answers
  `ENOENT` has no device: it prints `no device` and stays in its receive loop, answering `ENXIO`.
  For `vblk` that is healthy, not a failure; for `vcon`, `vinput`, `vnet` and `vgpu` the line is
  forbidden, because the runner attaches a console, a keyboard, a network card and (unless
  `MINIXRS_FB=ramfb`, whose marker set requires `[diag vgpu] no device` instead) a GPU to every
  boot. The one thing that **does** belong in `init_fresh` is the DS publish, and nothing in it
  touches the device. **Whether a driver publishes at all, and whether it does without a device, is
  decided by what a miss means to its client.** `vblk` publishes only when `GET_VIRTIO_MMIO`
  assigned it a device, because MFS reads a miss as "no disk" (see [Block drivers](#block-drivers)).
  `vcon` publishes unconditionally (slice 6.6, C4): nothing selects between consoles, so a miss
  would carry no meaning, and with the name always there VFS's lookup keeps the ordinary rule — a
  `boot_endpoint` fallback and a distinguishable line. `vinput` publishes unconditionally too (slice
  6.8, K2), for a weaker reason: nothing looks its name up at all, and it is there because every
  process in the boot image can be found; so does `vnet` (slice 6.9). **`vgpu` does not publish at
  all** (slice 6.10's ruling): nothing looks it up, TTY names it by boot endpoint, no boot driver
  can restart so a lookup could never answer anything else, and DS's table is a fixed `[Entry; 16]`
  — 13 keys are in use with `vgpu` out of it (12 publishers and DS's own), so publishing would have
  spent one of three spare slots on a name nobody reads. **Not every virtio driver publishes**; a
  driver that has a client to find it does
- **Read a device's configuration space before `DRIVER_OK`, never after** (slice 6.8, measured on
  QEMU 11.0.3). A selector write to a *live* virtio device is a configuration change, and the device
  reports it: one write to `virtio-input`'s `select` after `DRIVER_OK` moved `ConfigGeneration` 0 →
  1 and raised the line with `InterruptStatus = 0x3`, where the same writes between `FEATURES_OK`
  and `DRIVER_OK` left both at 0. A driver that asks its device what it is once it is running pays
  an interrupt per question and has to tell them from real ones. So every configuration read sits
  between `negotiate` and `driver_ok`, which is also the earliest virtio allows a driver to *write*
  device configuration. `virtio-input` asks all four of its questions there
- **An 8-bit configuration field is read and written byte-wide, through `driver-rt`** (slice 6.8,
  K4, which paid 6.2's sub-word debt). virtio requires the access width to match the field, and
  `config_read_raw` does aligned 32-bit accesses, good for 32- and 64-bit fields only. For a `u8`
  field use `transport::config_read_u8`; for a lone write, `config_write_u8`, which has no
  generation check because a write reads nothing; and for selector fields whose effect is then read
  back, `config_write_then_read_u8`, which does the writes and the reads as **one**
  generation-checked attempt and samples the generation *after* the writes, so a device that counts
  the driver's own write as a change still reads stably. There is still no 16-bit accessor, because
  no driver has a 16-bit field to touch; the next one that does adds the pair
- **A virtio driver never exits and never execs.** Its DMA run is ordinary RAM that every
  address-space teardown frees while the device may still be writing to it; `do_exit` and `do_exec`
  halt the kernel for a process holding a virtio assignment until a device-reset path exists
  ([`kernel.md`](./kernel.md#virtio-devices-and-the-dma-window))
- **`driver-rt` is the one place virtio register knowledge lives.** The negotiation sequence, the
  `VIRTIO_F_VERSION_1` requirement and the version-2-only refusal belong to its `Transport` and
  `negotiate`; a driver passes the optional features it wants and decides what a refusal means
- **`driver-rt`'s `unsafe` is confined to `mmio.rs` (register accesses, the byte-wide configuration
  ones of slice 6.8 included), `dma.rs` (every access to memory the device shares) and `adopt.rs`
  (the one call of each `unsafe` constructor, slice 6.9's fix round); keep `queue.rs`, `devio.rs`,
  `gpt.rs`, `cdev.rs`, `reply.rs` and every driver's bring-up and request path free of it.**
  (`devio.rs`, slice 6.10, maps nothing and makes kernel calls, so it has nothing to vouch for.)
  (`gpt.rs`, the partition-table parser added in 6.4, is pure: byte slices in, no I/O, no `unsafe`,
  `checked_*` arithmetic throughout — see [Block drivers](#block-drivers).) `DmaRegion::new` is the
  one `unsafe` constructor — its contract is that the kernel-reported run stays mapped for the life
  of the process and that **no Rust reference to it ever exists**, since the device writes it too,
  and that the run is adopted **once**. Queue memory comes off the front with
  `DmaRegion::split_queue`, which consumes the region, refuses one that has already lent a buffer,
  and returns a `QueueMem` (not `Copy`, no writable view) plus the remainder; data buffers are
  `DmaBuf`s from the remainder's `buf`, bounds-checked and volatile. `VirtQueue::new` takes the
  `QueueMem`, `VirtQueue::add` takes `DmaBuf`s and `Transport::queue_enable` takes the queue. That
  is why those three are safe functions: every address the device is given derives from the one
  constructor, and **no buffer handle can ever overlap a ring**, so safe code cannot rewrite a
  descriptor and aim the device outside the run. (The first cut handed the queue a `Copy` `DmaBuf`
  like any other, and review found exactly that hole: keep a copy, `write_from` over a descriptor's
  address, notify.) Read the run before the split with `DmaRegion::peek`, which lends nothing. A new
  driver gets its region from `adopt` and its buffers the same way, and adds **no** `unsafe` block
  for either — never a raw `(pa, len)` pair and never a `&mut [u8]` over the run — 6.2's queue held
  one, which was a contract the driver could not keep once the queue outlived bring-up. A driver
  with two queues calls `split_queue` twice, on the region and then on its remainder, before it
  takes any buffer (`virtio-console`'s `vcon_layout`). A transfer shorter than the buffer it is
  staged in chains `DmaBuf::prefix(len)`, which can only narrow — a driver-to-device chain must
  carry exactly the bytes to send. What the handles do not buy: two data buffers can still overlap
  each other (a logic bug: the device corrupts the driver's own data), and none of it constrains a
  hostile driver — there is no IOMMU
- **A helper every virtio driver needs has one home, in `driver-rt`** (slice 6.8, K5). `cookie_ok`
  (`dma.rs`), the check of the kernel's stamp on the DMA run, and `reply` (`reply.rs`), the one
  function in the crate that sends a message, were private copies in `virtio-blk` and
  `virtio-console` until the third virtio driver arrived; all three now call the crate's. A fourth
  driver does not grow a fourth copy. TTY, which is not a virtio driver, still has its own `reply`.
  Bring-up steps 1–3 got the same treatment once a fourth driver carried them (slice 6.9's fix
  round, when SonarCloud's duplication gate failed on the fourth copy): `adopt::adopt(expected_id)`
  asks `GET_VIRTIO_MMIO` and `GET_DMA`, checks the cookie, builds the transport the reply's `access`
  names and checks `DeviceID`, printing each refusal's line itself, and is refused on a second call
  (`virtio FAIL step=adopt again`) — that once-only latch is what lets a safe function make the two
  adoptions. A driver calls it as its first step and prints nothing for those three
- **A driver is generic over its transport, and `adopt` chooses it** (slice 6.10, G4). Since 6.10 a
  device whose register page holds another present device is mapped to nobody and its driver reaches
  it through `SYS_DEVIO` ([`kernel.md`](./kernel.md#virtio-devices-and-the-dma-window)). `driver-rt`
  has two transports over one register layout — `MmioTransport` (volatile accesses through the
  mapped page) and `DevioTransport` (one `SYS_DEVIO` per access) — which share every multi-access
  sequence through `mmio.rs`'s private `Regs` trait, so the order of writes cannot drift between
  them; a host test holds every access those sequences make to `devio_check`. `adopt` decides which
  from `GET_VIRTIO_MMIO`'s `access` with the pure `window_verdict` (an unknown access, or an MMIO
  answer with a VA of 0 or not 0x200-aligned, is refused) and hands back an `AnyTransport`, an enum
  that implements `Transport` by delegation. **A driver names `AnyTransport` and nothing more
  specific** — none knows, and none needs to know, which it got; `vnet` moved to devio in 6.10 with
  no change above `adopt` but that type name, and 6.9's proofs were its re-proof. A refused devio
  access is a defect, not a device state: it prints `devio FAIL op=… width=… off=… rc=…` once
  (forbidden) and then reads 0 / drops the write, so the driver fails its own bring-up step with its
  own line rather than spinning in a silent panic. The price of devio is a kernel call per register
  access, so a driver whose steady state touches registers often (a disk) belongs in a page of its
  own
- **`Transport::notify` carries its own barrier.** `MmioTransport::notify` issues a `SeqCst` fence
  before the `QueueNotify` write, so the store that published `avail.idx` is ordered before the
  device is told to look whatever the caller did in between. Do not rely on `VirtQueue::add`
  happening to end in one. `DevioTransport` keeps the same promise differently: the kernel issues
  `dsb st` before every devio write, and the user side adds a `compiler_fence` so no ring store
  moves past the call. A third transport owes the property too
- **A mock device must model the device's refusals, not accept every write.** 6.2's `negotiate`
  re-set a status bit the device had just cleared; the mock transport stored whatever it was sent,
  so the host test passed while QEMU dropped the whole write. A mock that cannot say no proves only
  that the driver talks
- **Run `cargo miri test -p minixrs-driver-rt` after touching its `unsafe`** (the crate is in the
  `-p` list of CI's advisory `miri` job as well, but that job cannot fail a PR, so the local run is
  the one that counts). 6.2's first virtqueue wrote through a pointer taken from a shared borrow:
  every host test passed, and Miri rejected it under both aliasing models. `queue.rs`'s tests are
  what drive `dma.rs` under Miri, so a queue change is a reason to run it as well

### TTY's screen: a library half, and stores only

(slice 6.7 — see [the design](../superpowers/specs/2026-11-26-framebuffer-console-design.md). The
kernel's half — the window, the mapping, the carve — is in
[`kernel.md`](./kernel.md#the-framebuffer-window).)

- **`drivers/tty` is a library and a binary, with no feature gate between them.** The library
  (`minixrs_tty`, `src/lib.rs`) is five pure modules — `font`, `grid`, `keymap`, `paint`, `reply` —
  under `#![forbid(unsafe_code)]`, all host-tested (`keymap` joined in slice 6.8; it is the
  keyboard's half, not the renderer's, and is in the library for the same reason: it is a decision).
  The binary (`src/main.rs` with `input`, `irq`, `pl011`) is the driver and the only half that
  touches a device. Unlike `fs/mfs` ([Crate shape](#crate-shape)) there is no `server` feature,
  because nothing reaches this library from a build script — so the binary stays visible to every CI
  job and needs no extra clippy step. `tools/fbcheck` depends on the library, which is the point: a
  screen dump is decoded by the code that painted it.
- **The binary uses the library as a dependency, never as modules.** `use minixrs_tty::…`; a `mod
  grid;` in `main.rs` would compile a second, private copy. And the `[[bin]]`'s `name` must stay
  equal to the package name: `build_server` looks the ELF up by that basename.
- **A decision goes in the library; the binary gets a call and a store.** What a byte does to the
  text (`grid`), which pixels a glyph is (`font`, `paint`), whether the kernel's description of the
  framebuffer may be believed (`reply`), what byte a key types (`keymap`) — each is a pure function
  with a host test. What is left in `main.rs` is one kernel call, one verdict line and one store.
  Keep it that way: a branch added to the binary is a branch no host test and, mostly, no boot
  marker can reach.
- **The device-store rule: the framebuffer is touched by one aligned volatile `u32` store, and by
  nothing else.** `Screen::store` — `write_volatile` at `FB_VA + y * pitch + x * 4` — is the only
  code that names the mapping. No load, ever; no reference or slice over it; no
  `copy_nonoverlapping`, `copy_within`, `fill` or `memset`. A firmware framebuffer's mapping has
  Device attributes (phase decision H9), and a bulk operation is exactly where a compiler emits the
  unaligned, merged or widened accesses device memory does not tolerate. The GPU surface (slice
  6.10) is mapped Normal; TTY knows the source (it notifies the GPU driver only for that one) but
  `Screen::store` does not, so the rule holds for both. The rule is structural — `paint::Surface`
  has a `store` and no load — so the way to break it is to add a method to that trait. Do not.
- **The store checks its own bound, in pixels.** `x < width && y < height` on every call, although
  `paint` never asks for more: it is the last line before a device. In pixels and not in mapped
  pages, because the kernel maps `ceil(pitch * height / 4096)` pages and the last of them can run
  past the framebuffer (0x400 bytes on QEMU) into memory that is not the screen's — on a firmware
  framebuffer; on the GPU surface the slack is the surface's own.
- **A scroll shifts the grid and repaints only the cells whose byte changed.** With no reads there
  is no moving pixels; the screen is brought up to date from the grid, against `paint::Shown`, the
  byte last painted in each cell. Repainting every cell on every scroll was the first cut and cost
  the console about five sixths of its throughput (473 600 stores per newline on a full 100×37
  screen; the measurement is in the design's section 7).
- **Every paint after the start-up clear goes through `paint_cell_diff` or `paint_diff`.** That is
  what keeps `Shown` true: it starts as what `clear` leaves and is written only in the same step as
  the stores it records. `paint_cell` and `paint_all` know nothing of it — they are for a host
  renderer with no shadow (`fbcheck`'s re-render) — and one call to either from the binary leaves
  stale glyphs behind every later scroll.
- **One output path: `console_write`, UART first.** The banner, every `CDEV_WRITE` and, since slice
  6.8, the echo of what the keyboard typed go through it, and it writes the whole buffer to the
  PL011 before it draws a byte, so no serial marker's timing depends on painting. Since slice 6.10
  it ends, on a GPU surface and only when the grid changed, with one `NOTIFY` to `vgpu` — see
  [A driver notified by TTY](#a-driver-notified-by-tty-the-gpu). A new place that emits console
  bytes calls `console_write`; one that called `pl011::write` directly would put text on the serial
  line that the screen never shows. Kernel output and `[diag]` lines are not console output and
  never reach the screen.
- **TTY re-validates the kernel's reply instead of trusting it**, and prints exactly one `fb` line:
  `fb ok …`, `fb none rc=…` or `fb FAIL <reason>` — `source` among the reasons since slice 6.10, for
  a source byte that is neither firmware nor GPU. The reply is all that stands between a wrong
  number and a store through a device mapping. The kernel applied the format conditions first, so
  `fb FAIL` for any reason but one means the kernel's validator and TTY's have drifted apart — when
  one side's conditions change, change the other's (`kernel-shared::framebuffer::validate` and
  `paint::Format::new` with `reply::accept`). The one is `grid`: the kernel accepts a screen smaller
  than one 8×16 cell (any non-zero size passes it) and TTY refuses it, which is a difference in what
  each is asked, not a disagreement.
- **The console's state is a `main`-frame local, which is why `main` writes the banner.** A SEF
  callback is a plain `fn` pointer and cannot reach `main`'s locals without a static and the
  `unsafe` that goes with one, so the banner moved out of `tty_init` (which now only publishes to
  DS) to straight after `sef_startup` returns. Nothing runs between the two, so the serial log's
  order did not change. The frame's size is under [The 64 KiB stack](#the-64-kib-stack).
- **The font is the upstream file, byte for byte, with its licence beside it.**
  `drivers/tty/font/README.md` records the release, both digests and how to update; `font.rs` checks
  the file's header at build time and a host test pins the ASCII-identity the renderer's indexing
  relies on. Spleen is BSD-2-Clause and is not relicensed; a replacement font has to be BSD- or
  MIT-licensed and vendored the same way. The directory needs its own build watch — see
  [Watching dependencies](#watching-dependencies).
- **What proves it.** The serial markers say TTY believed it had a screen; only
  [the screen check](./testing-and-markers.md#the-screen-check) says the pixels are right.

### Block drivers

- **A block driver must not depend on the filesystem format.** `virtio-blk`'s root check is
  device-level: `mkfs-mfs` writes a 32-byte **image header** into block 0's unused boot block (bytes
  `0..1024`, which MFS never reads) plus a 32-byte **tail label** in a reserved last zone, and the
  driver verifies those (label, block count, tail label) on the root partition, read through its
  queue. Format-level facts are verified by a *client* through a real BDEV round trip. The driver
  does not depend on `minixrs-mfs`. (`virtio-blk` is the only block driver: `memory` was one until
  pre-Phase-7 chunk 9, serving the same image out of RAM with the same check, and is a character
  driver now — a BDEV request to it is `ENOSYS`, its answer to any request type it does not know.)
- **BDEV parse *and* validation live in `server-rt::bdev`, and no block driver carries its own range
  checks.** The module was shared so that two drivers refused the same requests with the same errno
  in the same order; a second block driver uses it for the same reason. Since slice 6.4 the
  validation is two functions, because *which minors exist* is the one thing that differs by driver:
  `validate_range(req, blocks)` is the length, grant-id, zero-length and block-range checks against
  a block count and never reads the minor; `validate_read(req, blocks)` is the minor check for a
  driver whose only minor is `BDEV_MINOR_ROOT`, followed by `validate_range` — no driver in the tree
  calls it since `memory` stopped being a block driver, and its host tests are what hold it.
  `virtio-blk` **resolves the minor to an extent first** (`ENXIO` if it has none) and then calls
  `validate_range` with *that extent's* block count. Either way a request meets the minor check
  first and the same checks after it. A driver that calls `validate_range` without its own minor
  check has no minor check at all.
- **A partition's first block is added after the range check, by `checked_add`, in one place.**
  `validate_range` answers in blocks relative to the extent; `virtio-blk`'s `Extent::sector` adds
  the extent's first block and refuses a block outside the extent again on its own. A request can
  therefore never reach past its partition into the next one, and the order (resolve the minor,
  validate, then translate) lives in `MinorTable::locate` so no request path can reorder it. The
  driver's main loop reaches it through `part::locate`, which decides the no-root case first.
- **`EIO` is real on the BDEV band and means exactly one thing: the request was well-formed and the
  device failed.** `virtio-blk` answers it for a status byte other than `0` and for a broken device.
  Preset the status byte to a value the device never reports (`0xFF`) before every request, so a
  completion that left it alone reads as a failure rather than as whatever the last request left
  there. Never use `EIO` for a caller's mistake (that is `EINVAL` / `ENXIO`, from the shared
  validation) or for a refused grant or unmapped buffer (relayed verbatim, see
  [Error relay](#error-relay)).
- **Minor 0 is "the root filesystem this driver serves" on every block driver** — `BDEV_MINOR_ROOT`,
  a literal 0 (until pre-Phase-7 chunk 9 an alias of `BDEV_MINOR_RAMDISK`, the retired `memory`
  ramdisk's only minor; the value did not move). On `virtio-blk` it is the GPT partition carrying
  `rootfs::ROOT_PARTITION_TYPE_GUID` — selected **by type, never by position**, and two partitions
  of that type is a refusal (`root FAIL gpt ambiguous`), not first-wins. Minor 1
  (`BDEV_MINOR_WHOLE_DISK`) is the whole disk and minor `1 + n` is GPT partition *n*, counted from 1
  by slot; a partition that does not start and end on a 4096-byte block boundary has no minor. Every
  minor is read-write.
- **A driver that has a device but no minix.rs root on it answers `ENXIO` to every BDEV request, on
  every minor**, well-formed or not — a failed bring-up, no acceptable partition table, no root
  partition, a read-only disk, labels that do not match. The whole-disk minor is included: with no
  root there are no minors at all. A zero-length request is included too — it is the request MFS
  probes with, and a `0` there would mount a disk with no root. The gate is `part::locate` called
  with no table: a pure function, so host tests hold it. Keep it there. As a `match` arm in
  `main.rs` it had no test, and no boot marker can cover it, because on the rootless boot MFS sends
  the driver nothing after the probe it refused.
- **The partition table is read by the driver and parsed by `driver-rt::gpt`.** The driver reads
  whole-disk blocks 0–4 through its ordinary request path and hands the bytes over — after
  `part::geometry` has refused a device that does not have five whole blocks, so the driver never
  asks a device for sectors past its end and leaves the refusal to it. Only the **primary** header
  and entry array are consulted; a disk whose primary copy is damaged has no root as far as the
  driver is concerned, and repairing from the backup is a tool's job. The writer (`tools/mkimage`)
  shares no code with the parser — a host test in the tool parses a built image with the driver's
  parser, so the two are derived separately and checked against each other.
- **Flush before the reply.** When the device accepted `VIRTIO_BLK_F_FLUSH`, every `BDEV_WRITE`
  whose device write succeeded is followed by a `VIRTIO_BLK_T_FLUSH` — a two-descriptor chain,
  header and status, completed by interrupt like any request — before the client is answered, and a
  failed flush makes the reply `EIO`. No flush follows a zero-length write, a refused grant or a
  failed device write. There is no BDEV flush request: write-through is the driver's, so a client
  that was told a write succeeded needs nothing more. The decision (`blk::flush_after`) and the
  reply (`blk::write_reply`) are pure and host-tested; the call in `main.rs` is evidenced only by
  the `flush ok n=1` marker, and the three "no flush" cases only by reading: each is an early return
  ahead of the call, so `flush_after`'s tests for them exercise arms the driver never reaches.
- **A read-only disk is declined as a root, not mounted.** The driver requests `VIRTIO_BLK_F_RO` so
  a read-only device says so, and answers `root FAIL readonly`; MFS mounts nothing. Nothing above
  the driver can mount a filesystem read-only, and before 6.4 such a disk mounted and failed at its
  first write.
- **A block driver publishes when it has a device and gives its verdict by how it answers** (slice
  6.3, B1, which amends phase decision H5). `vblk` publishes in `init_fresh` if `GET_VIRTIO_MMIO`
  assigned it a device, and only afterwards brings the device up and reads the blocks that say
  whether it carries a root. Publishing after the verdict cannot work: the verdict takes several
  completion interrupts, the driver blocks for each, and MFS — packed after it, behind `vcon` and
  `vinput` — runs meanwhile, finds no `vblk`, and reports no root. Checking for the root inside
  `init_fresh` blocks before the publish just the same. Published first, the client's SENDREC waits
  in the kernel until the driver reaches its receive loop, which is after the verdict, so nothing
  races and nothing is answered early. The consequence for every client: **a DS entry for a block
  driver is not a root** — ask it.
- **Take the client's bytes before touching the device on a write, and read before overlaying on a
  partial one.** A whole-block `BDEV_WRITE` does its `SAFECOPY_FROM` first, so a bad grant never
  reaches the device. A write of fewer than 4096 bytes replaces the start of the block and must
  leave the rest alone, which a sector device gets only from read-modify-write: fetch the block into
  the bounce buffer, copy the client's bytes over its start, write it back. Skip the fetch and the
  driver stores whatever the bounce buffer last held.
- **Block-to-sector arithmetic is `checked_mul`**, like every other offset computed from a request:
  drivers ship `--release` with `overflow-checks = false`, where `block * 8` on a large block wraps
  and names a valid sector (see [`rust-style.md`](./rust-style.md)).
- That header ABI lives in **`kernel-shared::rootfs`** — mkfs writes it, `virtio-blk` and MFS read
  it, and none may depend on the others; `image.rs` re-exports it. `kernel-shared::rootfs` also
  holds the image's *contents* (`ROOTFS_MOTD`, `ROOTFS_PATTERN_*`, `ROOTFS_HELLO_PATH`,
  `rootfs_pattern_byte`), so a read proof is a *check* against the constant rather than a
  transcription of it.
- **The `memory` driver contains no `unsafe` block** — its one transfer is a `sys_safecopy` out of a
  constant, so an unmapped client buffer is an `EFAULT` *return value*. `virtio-blk` cannot say the
  same: `main.rs` has three `unsafe` blocks — the `driver-rt` constructors for its DMA run and its
  register window, and the one borrow of its static partition-table buffer — plus that buffer's
  `unsafe impl Sync`; its pure modules have none.

### Minors are a per-driver namespace

`/dev/null` and `/dev/zero` are **CDEV minors 3 and 5 of the memory driver** (MINIX 3's
`NULL_DEV`/`ZERO_DEV`), its only minors. A CDEV minor and a BDEV minor of the same value are
different things — the request band tells them apart, and nothing asserts `CDEV_MINOR_*` against
`BDEV_MINOR_*`. BDEV minors are per driver too: `virtio-blk` has the table under
[Block drivers](#block-drivers).

**Three CDEV minors are all 0, on different drivers**: `CDEV_MINOR_CONSOLE` is TTY's,
`CDEV_MINOR_HVC0` (slice 6.6) is `virtio-console`'s and `CDEV_MINOR_KBD` (slice 6.8) is
`virtio-input`'s. The driver a request is addressed to, never the minor value, tells them apart, and
each has its own constant so that no reader takes one for the other — use the one that belongs to
the driver being addressed.

The four-field CDEV parse lives in **`server-rt::cdev`**, which every character driver uses.
**Validation is shared by the drivers that serve exactly one minor and stage through `CDEV_MAX_IO`**
— TTY and `virtio-console` call `driver-rt::cdev`'s `validate_read` / `validate_write(req, minor)`,
each passing its own minor, and `virtio-input` calls `validate_read` alone, having no write to
validate — and stays the memory driver's own, since it serves two minors and never clamps.

**The memory driver never clamps.** `CDEV_MAX_IO` protects TTY's stack staging buffer and there is
no staging here, so a null or zero write answers the whole count with **no copy at all** — an
unmapped buffer *succeeds*, which is Linux's behaviour, so **never aim a `bad-buf` probe at
`/dev/null`** — and a zero read fills the whole request from a 256-byte static in `CDEV_MAX_IO`
steps, reporting partial progress on a mid-way failure (slice 5.11 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Don't answer for a driver

A device `read()` is a real `CDEV_READ` to the descriptor's driver, the console's included, and the
answer is the driver's: VFS does not guess what a driver would say. Slice 5.11 made that so while
TTY still answered `ENOSYS` from its unknown-request arm (see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)); since slice 6.5 TTY serves the request. The
prediction that went with the rule — that receive would be one arm in TTY and nothing in VFS — was
wrong, and the next rule is what it cost.

VFS relays every driver answer but one. `EAGAIN` is a statement about *when*, not a result, and VFS
[parks the read](#parking-a-console-read) instead of handing it to the caller.

### A character driver never withholds a `CDEV_READ` reply

A character driver answers **every** `CDEV_READ` at once, whether or not it has anything to give.
Its client is VFS — or, for the keyboard driver, TTY — and a VFS left blocked in a `SENDREC` to a
driver serves nobody else — one process waiting on a keyboard would stop every file operation in the
system. So (slice 6.5, R1):

- **With input buffered**, copy `min(len, buffered, CDEV_MAX_IO)` bytes to the grant and reply the
  count — at least one.
- **With nothing buffered**, reply **`EAGAIN`**, record the caller's endpoint as the *waiter*, and
  when input next arrives send that endpoint **one `NOTIFY`** and forget it. The caller asks again
  with an ordinary `CDEV_READ`. The notification means "ask again", not "this read is ready", so the
  retry may itself hear `EAGAIN`.
- **Record the waiter before replying `EAGAIN`.** A single-threaded driver takes no interrupt
  between the two, so the notification for the next byte cannot be decided before the waiter exists;
  and the caller parks before its next plain `RECEIVE`, which is the only place a notification sent
  early can be delivered. Those two are the servers' part of why there is no lost wakeup. The third
  part is the kernel's, and the argument is false without it:
  [a pending notification is never the reply to a `SENDREC`](./kernel.md#a-pending-notification-is-never-the-reply-to-a-sendrec).
- **A wake-up `NOTIFY` that fails keeps the waiter.** It is the only wake-up a parked reader gets,
  so a driver checks `ipc_notify`'s result: on anything but `OK` it records the waiter again, so the
  next arrival tries again, and prints `rx FAIL notify rc=…` once per boot — forbidden, under the
  `[diag tty] rx FAIL`, `[diag vcon] rx FAIL` and `[diag vinput] rx FAIL` lines. A reader left
  parked with nothing in the log would look exactly like one nobody typed at.
- **A driver that answers `EAGAIN` without owing a `NOTIFY` hangs its reader**, silently: VFS parks
  on the answer, whoever gave it, and nothing else will ever retry the read. So a driver that cannot
  deliver the notification must not say `EAGAIN`.
- **A device that can deliver no more input answers `EIO`, and its driver wakes whoever is parked on
  it** (slice 6.6, C9, which paid 6.5's first debt). `read_plan`'s third argument is `can_receive` —
  whether input can still arrive. It is `false` for TTY when its interrupt claim was refused at boot
  **or its line has stopped since** (a proof round gone wrong, `rx FAIL storm`, `rx FAIL enable`),
  and for a virtio driver once it has marked its device `FAILED`; it is `true` for a device that is
  merely not receiving *yet* (TTY during its delivery proof), where `EAGAIN` is still a promise the
  driver can keep. Two halves, and the second is the one that is easy to leave out: answer `EIO` to
  every later read, **and send the recorded waiter one `NOTIFY` on the transition**, because a
  reader already parked would otherwise wait for an interrupt that can no longer come. Its retry
  then hears the `EIO`. The wake-up is sent once — a stopped device never restarts — and both
  drivers decide it in a pure function (`Phase::after` and `can_receive` in TTY's `irq.rs`,
  `wake_due` in `virtio-console`'s `port.rs`). **`EIO` comes before the buffer**: bytes still
  buffered when a device stops are not readable. No healthy boot reaches any of this and no mutation
  QEMU can be made to produce does; it is held by host tests and by reading.
- **`0` stays EOF** and is never sent for a non-zero request by a driver that can say `EAGAIN`. A
  **zero-length** read answers `0` *before the buffer is looked at* — never `EAGAIN` — and records
  no waiter, so it cannot be used to take the one notification. Validation runs before that, by
  `CDEV_WRITE`'s rules in `CDEV_WRITE`'s order (`driver-rt::cdev`'s two validators call one
  function), so a zero-length read with a bad minor or grant id is still the error it is.
- **Peek, copy, then consume.** A copy the kernel refuses (`EPERM`, `EFAULT`, relayed verbatim)
  consumes nothing: the bytes are still owed to whoever asks next. TTY's ring has `peek` and
  `consume` as two calls for exactly this, and `virtio-console`'s `Rx` has `peek` and `advance`.
  **In `virtio-console` the order is proved on every fed boot**: the battery's second proof child
  reads `/dev/hvc0` into an unmapped address, hears `EFAULT`, and must then read the whole probe — a
  driver that advanced before its copy returned comes up short and `hvc0 ok` is absent. **In TTY's
  `do_read` it is still not proved by anything** — no host test calls it and no boot refuses a
  console copy with bytes buffered — so it is a line to check by reading whenever that function
  changes (the recipe is 6.6's debt 4 in
  [`phase-6-virtio.md`](../plans/phase-6-virtio.md#slice-66-virtio-console-as-a-second-cdev-backend)).
- **One waiter, not a queue; the last asker wins.** Every reader goes through VFS, so one endpoint
  to notify is the whole state. A second, different endpoint asking while one is recorded replaces
  it, and the first would never be notified — unreachable while VFS is the only CDEV client of TTY
  and of `virtio-console`, pinned by a host test, and a debt the day a second client appears.
  `virtio-input` uses the same `Waiter` and cannot reach the case at all: it answers one endpoint
  only, so its waiter is always TTY.
- **The bytes are raw, and a read echoes nothing.** No CR→LF, no erase, no line buffering: a line
  discipline without `termios` to turn it off is a policy with no way out, and canonical mode waits
  for Phase 7. What echo there is (slice 6.8, K10) happens when a **keyboard** byte *arrives*, not
  when anything is read: a byte TTY's keymap produced, **that the input ring accepted**, and that is
  printable ASCII (`0x20..=0x7E`) or `\n`, is written back through `console_write`, one write per
  pull. A byte the full ring dropped is not echoed, so the screen never shows input no reader will
  get — which is why typing with nobody reading stops echoing once 256 bytes (`TTY_INPUT_MAX`) are
  unread. Nothing else is echoed: no `^X` notation, no erase for Backspace, no `\r`. **Serial input
  is not echoed, and the PL011 receive path was not edited to make it so** (K10, K17): the serial
  line is the CI and debugging path, its input is a host script's probe, and its place as the
  primary console is temporary — it holds until x86_64 lands (Phase 8), after which the framebuffer
  becomes primary and serial secondary, and that reversal is what decides serial echo. The rule is
  three pure functions in `drivers/tty/src/input.rs` (`keys_to_bytes`, `accept_keyboard`,
  `echo_of`), called from the keyboard arm alone; an echo call added to the `HARDWARE` arm would put
  every fed boot's probe on the console.

The memory driver never answers `EAGAIN` — `/dev/null` and `/dev/zero` always have an answer — and
so owes nobody a notification.

**The pure half of this contract is `driver-rt::cdev`** (slice 6.6; it was
`drivers/tty/src/cdev.rs`): `Waiter`, `ReadPlan` / `read_plan`, `read_len`, and `validate_read` /
`validate_write(req, minor)`. TTY, `virtio-console` and, since slice 6.8, `virtio-input` all call
it, and each driver's `main` does what it decides; the next driver uses it rather than copying
"record the waiter before answering `EAGAIN`" again. `virtio-input` implements the driver side with
TTY as the *caller* (R12, which turns phase decision H8's notify-then-pull to face both ways); what
it adds to the contract is under
[The keyboard answers TTY and nobody else](#the-keyboard-answers-tty-and-nobody-else), and TTY's
side under [TTY is a CDEV client of the keyboard](#tty-is-a-cdev-client-of-the-keyboard). Designs:
[`2026-11-23-tty-rx-design.md`](../superpowers/specs/2026-11-23-tty-rx-design.md),
[`2026-11-24-virtio-console-design.md`](../superpowers/specs/2026-11-24-virtio-console-design.md)
and [`2026-11-27-virtio-input-design.md`](../superpowers/specs/2026-11-27-virtio-input-design.md).

### A second backend on the CDEV band

What a character driver owes before VFS can route a node to it — the list `virtio-console` was
written against (slice 6.6), and the one the next backend starts from:

- **The read contract above, through `driver-rt::cdev`**, in its order: validate; a zero-length read
  is `0`; a stopped device is `EIO`; nothing to give records the waiter and *then* answers `EAGAIN`;
  otherwise peek, copy, and consume only after the copy returned `OK`.
- **A write is copied in before the device is touched**, so a refused grant or an unmapped buffer is
  relayed verbatim and nothing reaches the device; a zero-length write answers `0` and touches
  nothing, broken device or not, so it cannot be used to probe a grant; a write longer than
  `CDEV_MAX_IO` is a short write, which VFS's loop absorbs.
- **The granter of every copy is the kernel-stamped `m_source`**, never a payload field.
- **Exactly one minor, with its own named constant**, and `ENXIO` for any other.
- **No working device is `ENXIO` for every request, decided before the request is parsed** — a
  malformed one and a zero-length one included (`port::absent_reply`). A device that came up and
  broke later is a different case: it exists, and says `EIO`.
- **A DS name, and a decision about publishing without a device** (above).
- **A `NOTIFY_MESSAGE` that is not from `HARDWARE` is dropped, never answered**, and every other
  unknown `m_type` is answered `ENOSYS`.
- **Backpressure belongs to the device when the device can apply it.** TTY has an input ring and an
  overflow line because a UART cannot make its sender wait. A virtqueue can: `virtio-console` keeps
  its one receive buffer *held* until a reader has drained it, the device has nowhere to put more
  input, and the host's end of the chardev waits. So it has no ring, no `rx overflow` line and no
  byte it can drop — and no storm guard, since `InterruptStatus` is cleared by the acknowledgement.
  Do not add a ring to a driver whose device can be made to wait. **A virtio keyboard cannot be**
  (slice 6.8, measured): a report that does not fit the buffers posted is dropped by the device,
  whole and without a word. So `virtio-input` does the opposite — every event buffer goes straight
  back to the device inside the walk, and the records wait in a ring on the driver's side.

And what VFS owes in the same change, each with a tripwire that fails until it is grown: a
`CharDriver` variant (and its place in `CharDriver::ALL`), a row in the
[device-node table](#the-device-node-table), a field and two `match` arms in `retry.rs`'s
`CharPeers`, a side of `can_say_eagain`, and a DS lookup in the prologue —
[after `grant_test`](#prologue-ordering).

### The keyboard answers TTY and nobody else

`virtio-input` (`vinput`, slice 6.8) is a character driver that VFS routes **no** node to: it has no
`CharDriver` variant, no row in the device-node table and no DS lookup anywhere. It keeps the read
contract above and differs from the list in four ways, each decided in its pure `events.rs`:

- **Every request whose kernel-stamped `m_source` is not TTY's boot endpoint is `EPERM`, and that
  gate comes before everything else** (K6) — before the request number, the minor, the grant, the
  length, and before the driver asks itself whether it has a device. A foreign caller therefore
  learns nothing about the keyboard, not even whether one is attached. Keystrokes go to the terminal
  driver and nowhere else; it is also what keeps the one-waiter rule from mattering here. VFS's
  [`kbd.deny` probe](#prologue-ordering) holds the gate on every boot. Then, in order: `ENOSYS` for
  a request that is neither `CDEV_READ` nor `CDEV_WRITE` — **before** the absent-device `ENXIO`, as
  in `vcon`; `ENXIO` for either request with no working device; and a flat `EINVAL` for every
  `CDEV_WRITE`, unvalidated, because a keyboard takes no bytes (so a write to a wrong minor is
  `EINVAL` here, and so is a write to a broken keyboard).
- **The waiter is seeded.** It is set to TTY's endpoint before the first message is received, so the
  first key notifies TTY without TTY having asked. That is what removes a `vinput < tty` start
  order: TTY never has to prime the driver with a read.
- **Whole records only.** What crosses is `kernel-shared::input::KeyEvent`, 4 bytes — an evdev key
  code and press/release/repeat, no text; the keymap is TTY's (phase decision H8). A read moves
  `min(want, buffered)` rounded **down** to whole records, and a non-zero read too short to hold one
  is `EINVAL`, decided before the device is consulted and before `Empty`, so that it never parks a
  waiter it could not satisfy.
- **A full ring drops the newest record, counts it, and prints nothing.** 64 records. What can be
  lost that way is a key *release*, which leaves a modifier held in TTY's keymap until the key is
  pressed again.

The record, the minor and the evdev constants are Rust-only and emitted into no generated C header
(K16); see [`abi.md`](./abi.md) for what that means under the D8 freeze.

### TTY is a CDEV client of the keyboard

Since slice 6.8 TTY is on **both** sides of the `CDEV_READ` contract: the driver side toward VFS,
and the calling side toward `virtio-input`. For that one peer it is what VFS is to TTY — a
grant-giving client, with a `GrantPool<1>` in `main`'s frame. The rules of the keyboard arm
(`kbd_pull` in `drivers/tty/src/main.rs`; K7, K8):

- **The keyboard is named by its boot endpoint, not through DS.** TTY starts before `vinput`, and no
  Phase 6 driver can exit or restart, so a lookup could only ever return the same answer. When
  drivers can restart, this arm needs a lookup, as every boot-endpoint fallback then does.
- **The arm sits ahead of the request dispatch and ahead of TTY's one-shot notify probe**, keyed on
  the kernel-stamped `m_source`, so neither can ever be aimed at `vinput`.
- **A notification from `vinput` starts a pull; any other message from it is dropped, never
  answered.** `vinput` is never TTY's client, so nothing it sends outside a reply can be a request.
  This is the narrowing recorded under [Always reply](#always-reply).
- **One pull is one grant, one `SENDREC`, one revoke.** The grant is writable, direct, over the
  staging buffer, to `vinput` alone, and it is **revoked before the reply is looked at**, so it is
  not live across two pulls. The one exception is a revoke that fails: the grant may then still be
  live and the pool's one slot is still taken, so a failed revoke, on any turn — the `EAGAIN` turn
  included — prints `kbd FAIL revoke rc=…` and ends the keyboard (when the answer was itself a
  fault, that fault's line is the one printed). The staging buffer is the one `main`-frame buffer
  every request already uses, for the reason under [The 64 KiB stack](#the-64-kib-stack) with the
  direction reversed: here TTY is the granter and the kernel writes the buffer on `vinput`'s behalf
  while TTY is inside the `SENDREC`.
- **The walk ends at `EAGAIN` or at a fault, and has no cap.** `EAGAIN` is `vinput` recording TTY as
  its waiter; stopping anywhere short of it leaves the driver owing no notification and the keyboard
  dead. `vinput` never blocks, so each `SENDREC` returns at once and the walk is bounded by typing
  speed.
- **A fault ends the keyboard for the boot, and says so once.** A refused grant, an errno that is
  not `EAGAIN`, a count that is not whole records, a failed `SENDREC` or revoke each stop the walk —
  asking again could spin — and print one `[diag tty] kbd FAIL …` line (`grant rc=`, `pull rc=`,
  `pull count=`, `sendrec rc=`, `revoke rc=`), forbidden. Nothing re-primes the driver afterwards.
- **Records become bytes in TTY** (`minixrs_tty::keymap`), and the bytes go into the ring the PL011
  fills; a reader cannot tell the two sources apart and is woken the same way, by one `NOTIFY` after
  the walk if any byte arrived (`wake_waiter`, shared with the serial arm). The decisions of one
  pull — what the answer means, the records as bytes, which bytes are echoed — are pure functions in
  `input.rs`; the echo rule itself is stated under
  [the read contract](#a-character-driver-never-withholds-a-cdev_read-reply).
- **A read's `EIO` still follows the serial line alone.** A boot whose PL011 line is dead refuses
  console reads even with a working keyboard. That is the serial-primary arrangement showing
  through, and it is left for the slice that reverses it (K17).

`[diag tty] kbd ok n=<n>` is printed for the first pull of a boot that returned records; what `n`
counts, and why a marker asserts the line only up to `n=`, is under
[Markers](./testing-and-markers.md#markers).

### A driver with no band answers every request `ENOSYS`

`virtio-net` (`vnet`, slice 6.9) is the first **request-free** driver: phase decision H10 gives it
no request band, so no message type means anything to it and no client exists. What it still owes:

- **Every request is answered, `ENOSYS`, whoever sent it and whatever it is** (spec N7). There is
  nothing to define and refuse — [Define and refuse](#define-and-refuse-never-fold-into-enosys) is
  about requests a driver knows — but [Always reply](#always-reply) holds in full: a caller is
  inside a `SENDREC` and a dropped request blocks it for ever. The reply overwrites `m_source`, so
  the target is read off the message first.
- **A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt path, any other notification is dropped**,
  neither is answered, and both are handled ahead of the `ENOSYS` arm, so a notification can never
  start the answer-for-answer exchange [Always reply](#always-reply) warns of.
- **It publishes to DS unconditionally** and is in its receive loop whatever its device did, as
  `vcon` and `vinput` are; its one ordering link is `ds < vnet` ([above](#the-mxbi-archive)). `vgpu`
  (slice 6.10), the second request-free driver, owes the same two things and differs in one: it does
  not publish ([Drivers](#drivers), the bring-up rules).
- **What it does on its own is limited to bring-up and the proofs** — one boot frame, sent once, and
  a report of what arrives (the driver's module documentation and
  [the book](../../book/src/drivers/overview.md#virtio-net)). **A slice that needs a client to
  trigger a send has outgrown H10**: it allocates a band first, as a deliberate ABI decision under
  [the D8 freeze](./abi.md), and replaces the `ENOSYS` arm.

### A driver notified by TTY: the GPU

`virtio-gpu` (`vgpu`, slice 6.10 — see
[the design](../superpowers/specs/2026-12-06-virtio-gpu-design.md)) shows a surface another process
draws on. The kernel allocates the GPU surface, maps it Normal into TTY, and tells `vgpu` only its
physical address (`GET_SCANOUT`); `vgpu` never maps it. The rules the pair keeps:

- **TTY notifies, and never waits.** After a `console_write` that changed the grid on a surface
  whose `source` is GPU, TTY sends `vgpu` one `NOTIFY` by boot endpoint. A notification cannot
  block, and the kernel's pending bit coalesces any number into one, so the console never waits on
  the display. A failed notify prints `[diag tty] fb notify FAIL rc=…` once (forbidden) and the
  write carries on. On a firmware framebuffer TTY notifies nobody. No new `ipc_to` edge was needed:
  `SRV_T` rows reach every active slot.
- **`vgpu` coalesces in a pure state machine** (`flush.rs`): idle + notify → post a pair
  (`TRANSFER_TO_HOST_2D` then `RESOURCE_FLUSH`, one queue notification); in flight + notify → owe
  one; the pair's last completion → post the owed pair or go idle; a completion while idle → a
  fault. At most one pair in flight and one owed, whatever the write rate. The transfer is the whole
  surface; a dirty-rectangle protocol would need TTY to report what it painted, which is a request
  band for one consumer.
- **The notify is the only edge between them.** TTY sends `vgpu` nothing else, `vgpu` sends TTY
  nothing, and neither is the other's client, so the answer-for-answer exchange
  [Always reply](#always-reply) warns of cannot start between them: `vgpu` drops every notification
  that is not `HARDWARE`'s or TTY's, and answers every request `ENOSYS`.
- **Bring-up waits by a receive filtered to `HARDWARE`**, as `virtio-blk`'s submit does, so TTY's
  early notifications stay pending in the kernel until the main loop; bring-up ends by posting one
  flush, so whatever TTY drew before the scanout existed is shown.

## VFS

### Absorbing short writes

`CDEV_MAX_IO` is a driver staging detail that must not reach `write()`'s return. VFS's write loop:

- re-sends with `offset` advanced over the *same* grant until the buffer is out;
- clamps `off` with `.min(len)`, so an over-reporting driver cannot walk past the buffer;
- breaks on `n == 0` rather than spinning;
- on an error **after partial progress, reports the progress** (POSIX: those bytes really went out).

**VFS does not loop on read** — POSIX allows a short `read()`; it loops on `write` because it may
not. `rw.rs` (formerly `write.rs`) holds the direction-agnostic step logic, since "a peer reporting
0" is EOF on a read and a stall on a write, and `advance`'s rules are otherwise identical; `open.rs`
holds what differs.

**Lift a retry loop's body into a step function.** A retry loop's rules for a misbehaving peer — a
driver reporting `0`, or more than it was asked for — are unreachable while the peer works, so a
pure step function is the only way to test them. It also keeps them Sonar-measured, since `main.rs`
is coverage-excluded and a sibling module is not (slices 5.4 and 5.8 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Parking a console read

VFS's half of the rule above (slice 6.5, R2). A `CDEV_READ` answered `EAGAIN` is neither relayed nor
waited on:

- **Park on the answer, not on the device.** `do_read` revokes the grant, records `{caller endpoint,
  fd, buf, len}` in the park table (`servers/vfs/src/park.rs`), sends **no reply**, and returns to
  `RECEIVE`. The caller stays blocked in its own `SENDREC`. VFS does not special-case the console:
  whichever driver says `EAGAIN` has promised a `NOTIFY`.
- **No grant is held while a read is parked.** The entry is the raw request; each attempt issues a
  fresh magic grant and revokes it before the attempt ends, so a reader nobody types for costs no
  slot of `GRANT_SLOTS`.
- **`rw::admit` still runs first** — the access mode, then `rw::validate`'s length and buffer checks
  — so a read that is malformed, or through a write-only descriptor, is refused and never parked.
- **Retry on the driver's notification, oldest first, and only that driver's readers** (per driver
  since slice 6.6, C10). A `NOTIFY_MESSAGE` whose kernel-stamped `m_source` is a driver that can say
  `EAGAIN` runs `retry_parked` on that driver's behalf. The entries are taken in sequence order and
  `retry.rs`'s pure `step(notifier, resolved)` decides each from what its descriptor resolves to
  *now*:
  - `Step::Skip` — the descriptor is another driver's. The entry stays parked, untouched — no grant,
    no request, no reply — and the walk moves past it.
  - `Step::Ask` — it is the notifier's: grant afresh, send `CDEV_READ`, revoke. Any answer but
    `EAGAIN` — a count or an error — is sent as the reply to that reader's original `VFS_READ` and
    the entry is freed (freed *before* the reply goes out). **The first `EAGAIN` from the notifier
    ends the walk**: that driver is empty again and the refusal re-armed its waiter, so asking for
    its readers further back would only collect the same answer.
  - `Step::Reply(EBADF)` — the descriptor is no longer a character device. Answered and freed on any
    driver's walk.

  VFS therefore never spins on `EAGAIN`, and a spurious notification costs one round — **per
  driver**: a walk sends at most one `CDEV_READ` that is answered `EAGAIN`, and it goes to the
  driver that notified.
- **A notification speaks for its sender's input only.** 6.5's walk asked the oldest entry's driver,
  whoever had notified, and stopped at the first `EAGAIN`. With one notifier that is the same thing.
  With two it hangs: a reader parked on TTY ahead of one parked on `vcon` turns every `vcon`
  notification into a question to TTY, an `EAGAIN`, and a return, and the `vcon` reader waits on
  bytes its driver already holds. Widening the notifier check alone — which is all 6.5's R12 said
  6.6 would need — produces exactly that.
- **Walk with a cursor, not by removing the head.** `ParkTable::oldest_after(seq)` returns the
  oldest entry strictly newer than `seq`; the walk keeps the sequence number of the last entry it
  left parked and never looks at that entry, or anything older, again. Every pass frees the entry it
  looked at, moves the cursor forward, or returns, so the walk terminates. A cursor must not be
  carried across a `park` (parking can renumber); the walk runs to completion inside one pass of the
  receive loop, where nothing parks. `ParkTable::oldest` is test-only now.
- **Which driver an entry belongs to is not stored.** The descriptor is re-resolved at every retry,
  and a second copy of the answer in the entry could disagree with it. One table serves every
  driver, indexed by proc slot — which is what makes it unable to fill.
- **The notifier set is `CharPeers::notifier`, not a comparison in `main.rs`.** `CharPeers`
  (`retry.rs`) holds the character drivers' endpoints, resolved once in the prologue;
  `CharPeers::endpoint(dev)` is the one place a `CharDriver` becomes an address (it replaced
  `main.rs`'s `cdev_endpoint`), and `notifier(source)` compares the whole endpoint, generation
  included, against the drivers `can_say_eagain` admits — TTY and `vcon`, not the memory driver,
  whose notification is dropped like a stranger's. `can_say_eagain` has no wildcard arm, so a new
  driver must be placed on one side or the other.
- **Never reply to a notification** — a console driver's or anyone else's. The check sits before the
  request dispatch, so a `NOTIFY_MESSAGE` cannot fall into the `_ => ENOSYS` arm and have an
  unasked-for message sent at a driver — which does not fail the boot, it quietly ruins it (the
  hazard under [Always reply](#always-reply)). A notification from any other source is dropped.
  (RS's heartbeat never gets that far: `sef.receive` answers it.)
- **One entry per proc slot, so the table cannot fill.** A process blocked in `SENDREC` has one
  request outstanding; the table is sized from `NR_SERVED_PROCS` and there is no "too many readers"
  errno. Re-parking replaces the slot's entry and goes to the back of the order.
- **Three things free an entry besides an answer.** `VFS_PM_EXIT` frees the exiting process's entry
  *before* its descriptor row is emptied, so VFS never replies to a dead endpoint (`ParkTable::free`
  is host-tested; the call in `do_pm_exit` is not, and no boot kills a parked reader). `VFS_PM_FORK`
  (slice 7.1) drops whatever is parked in the child's slot — a previous occupant's, if its exit
  never arrived — and does it **after the request has been judged**, inside `fd::pm_fork_in`, so a
  refused fork changes neither the rows nor the park table. That is why `fd.rs` knows `ParkTable`:
  the order "judge, then free" is one pure function's, host-tested, rather than the order of two
  statements in a handler. `VFS_PM_EXEC` leaves a parked entry alone — a process that execs got
  there from its `PM_EXEC`, not from a `read` it is blocked in. And `evict_stale(m_source)` runs on
  every ordinary request: VFS keeps no process table, so a request from a slot is its only evidence
  of who holds it, and an entry stored there under a different endpoint is a previous occupant's
  whose exit never arrived. The entry stores the whole endpoint, generation included, and the late
  reply and the retry's grant are addressed to *it*.
- **The table is a `main`-frame value handed down by `&mut`**, the `GrantPool` arrangement, not an
  `UnsafeCell` static like `fd.rs` — which is what keeps `park.rs` free of `unsafe` and its host
  tests single-owner.

Four markers, all VFS's because nothing outside VFS can know any of them: `[diag vfs] cons.notify
ok` for the first notification of a boot that reaches the receive loop **from TTY**, `[diag vfs]
cons.park` at the first park, `[diag vfs] cons.beside ok` the first time a file read that made a
real `FS_READ` round trip completes while a read is parked, and — since slice 6.6 — `[diag vfs]
cons.other ok` the first time one walk passes over a read parked on another driver and then has a
real `CDEV_READ` answer for one of the notifier's behind it. The first is TTY's
[notify probe](#writing-probes-and-denial-batteries) arriving, before anything is parked, and proves
a kernel rule rather than anything about parking; it stays keyed to TTY, whose probe arranges it,
and a notification from `vcon` prints nothing there. `cons.beside ok` is ordered, not synchronised —
see [Fed boots](./build-and-boot.md#fed-boots). `cons.other ok` is a **fed** boot's line, and it
proves that a pass-over happened at *some* `vcon` walk, not which child parked first: were the
`/dev/hvc0` reader the older of the two, the first walk would answer it with nothing passed over,
its next read would park behind the `read(0)` reader, and the second chunk's walk would print the
line anyway. The battery's fork order makes the first walk the one that does it, and the feeder
keeps a serial reader parked throughout by not feeding the serial console until `hvc0 ok` is in the
log. An `EBADF` step or a grant errno behind the pass-over does not earn the line — it is about the
notifier being *asked*. The pass-over's flag (`retry::Walk`) is made fresh for each notification, so
the claim is about one walk.

### Grants on the write path

VFS is the granter: `do_write` issues a **`CPF_MAGIC` grant naming the caller's buffer with the
driver as grantee**, so the bytes move in **one** copy, caller → driver, and VFS never touches them.
The owner is `m_source` — see the confused-deputy rule above.

`user_range_ok` in `do_write` is **defence in depth, not the gate**: removing it moves no marker,
because the kernel's page-table walk answers `EFAULT` regardless (slice 5.4 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### The fd table

`servers/vfs/src/fd.rs` and `servers/vfs/src/filp.rs` (two layers since slice 7.1 — see
[the design](../superpowers/specs/2026-12-26-descriptor-model-design.md); how it works is in
[the book](../../book/src/servers/overview.md#the-descriptor-table)):

- **A descriptor is a reference, not an open file.** A row is `[Option<Desc>; NR_FDS]` and a `Desc`
  is a filp index and a close-on-exec flag; the object, the offset and the access mode are in the
  `Filp`, with a count of the descriptors that name it. **Anything two descriptors must share goes
  in the filp; anything they may differ in goes in the `Desc`** — close-on-exec is the only such
  thing today.
- **`count == 0` is a free filp, and the only thing that says so.** Every path that adds a
  descriptor holds a reference and every path that removes one releases it; `fd.rs`'s tests check
  the whole table after each scenario (every count equals the number of descriptors naming that
  filp). A new operation on rows gets the same check.
- **Take the new reference before dropping the old one.** `dup_in` onto an open target holds the
  source's filp first and closes the target second, so a target that was the last *other* reference
  to the same filp cannot free it in between. Removing that close moves no boot marker — four host
  tests are what hold it (7.1's mutation record, plan task 6).
- **`NR_FDS` (16) and `NR_FILPS` (128) are VFS-local, not ABI.** No client imports either; the
  battery finds the row's size by filling it ([The battery](#the-battery)). `NR_FDS` was 4, then 8,
  each sizing chosen to keep two failure modes distinguishable; at 16 it is sized for a shell. Rows
  are sized from `com::NR_SERVED_PROCS` with the usual `const _` guard.
- **Every row starts with descriptors 0, 1 and 2 on one console filp** (`CONSOLE_FILP`, read-write,
  its count three per row), built by `Table::new`, a `const fn`. That default serves only a process
  the kernel loaded at boot: a forked process's row is filled by `VFS_PM_FORK` and by nothing else,
  and `VFS_PM_EXIT` leaves a row **empty**, not reset. There is no `DEFAULT_ROW` to put back.
- **A filp carries no cached size** — EOF is `n == 0`, one source of truth, and a cached size is
  exactly what a write path would invalidate.
- `Object::CharDev { dev: CharDriver, minor }` names its driver with an **enum, not an `Endpoint`**,
  because the table is built in a `const fn`. `CharDriver` (in `filp.rs` now) has three variants —
  `Tty`, `Memory`, `Vcon` — and `CharDriver::ALL` lists them once each; iterate that instead of
  naming drivers in a table or a test. Its tripwire is a `match` with no wildcard, so a new variant
  does not compile until it is given a place and the test fails until `ALL` has grown.
- **One static, in `fd.rs`**: the filps and the rows are one `Table` in one `UnsafeCell` newtype
  (the `vm/region.rs` shape), because every operation that changes a row changes a count and two
  statics would be two borrows to keep from overlapping. `filp.rs` has no static and no `unsafe`.
  **The rule is never hold a table borrow across a SENDREC.** `resolve` returns an `Open` — filp
  index, object, offset and mode, `Copy` — so the borrow dies inside the call, and the handler
  writes the new offset back **by filp index** (`advance`) after the round trip.
- **Every helper takes the table as a borrow (`*_in(&Table, …)` / `&mut Table`), and that is
  design-for-change, not style.** The table was an immutable `static` while nothing mutated it
  (which is how VFS kept zero `unsafe`); the borrowed-slice helpers are what let it survive the
  switch to an `UnsafeCell` newtype, and then to two layers, with the tests untouched in shape.
  Write a pure table helper that way from the start. Exactly one test names the live static.
- **Allocation is lowest-free from 0, scanning upwards** — not from 3: `close(1); open(…)` has to
  land on 1, which is how a shell redirects. A `.rposition()` returns the top of the row and passes
  every "did I get a descriptor" check.
- **`EMFILE` before `ENFILE`.** A full row is the caller's own limit and is reported first when the
  open-file table is full too (`vacancy_in`; ruling 6).
- **`VFS_DUP` always names its target; plain `dup` is `F_DUPFD` with argument 0.** No value of
  `VFS_DUP_NEWFD_OFF` is special: a target outside the row is `EBADF`, `-1` included, and the
  request never answers `EMFILE`. The first build read `-1` as "the lowest free descriptor", which
  made C's `dup2(fd, -1)` — `SYS_dup3(fd, -1, 0)` from musl — succeed as a `dup`; review caught it
  before the C library was written. **Do not put a sentinel in a field that carries a caller's own
  argument.** `fd.deny` holds it at boot with a target of `-1` twice, in a full row (where the wrong
  reading says `EMFILE`) and with a hole (where it succeeds).
- **A request's refusals and their order live in one pure function** — `dup_in` is `VFS_DUP` whole,
  `fcntl_in` is `VFS_FCNTL` whole — so the handler in `main.rs` is a parse (`desc.rs`), one call and
  a reply, and the precedence is host-tested with two faults at once. The orders themselves are in
  the requests' doc comments in `callnr.rs`. The endpoints in the PM-only requests are used for
  their proc number alone, generation ignored, as `VFS_PM_EXIT`'s always was (ruling 12): VFS keeps
  no process table to check one against.
- **The three PM-only requests check `m_source` before they read the payload** (`VFS_PM_EXIT`,
  `VFS_PM_FORK`, `VFS_PM_EXEC`; `EPERM`). They are the only descriptor requests that name a process
  in the payload, and the check is what makes that safe. No host test holds the two new gates — the
  battery's `vfs.pm` probe does.
- **`[diag vfs] pm-exit freed=N` counts open files freed, not descriptors closed**, and is printed
  only for N > 0. Until 7.1 it was `pm-exit reset closed=N`. A fork into a row that still held
  something, and an exec's sweep, print nothing.

(slices 5.4, 5.8 and 7.1 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md) and
[phase-7-userland.md](../plans/phase-7-userland.md))

### The device-node table

`servers/vfs/src/dev.rs` is a four-row device-node table — `/dev/console` (TTY, minor 0),
`/dev/null` and `/dev/zero` (the memory driver, minors 3 and 5) and, since slice 6.6, `/dev/hvc0`
(`virtio-console`, `CDEV_MINOR_HVC0`) — consulted **after the path copy and before the mount** — a
device open needs no filesystem. So `open("/dev/hvc0")` succeeds whatever state the driver is in,
and the first `read` or `write` hears its answer. `NR_DEV_NODES` and the "uses every driver" test
are the tripwires: the test iterates `CharDriver::ALL`, so a driver with no node fails it.
`O_CREAT`/`O_TRUNC` are ignored on a hit, the match is exact bytes (there is no `/dev` on the
image), and `/dev/other` falls through to MFS's `ENOENT`. Paths are `callnr::DEV_*_PATH` so clients
and VFS cannot drift (slice 5.11 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Open flags and dispatch

`VFS_OPEN` gained `VFS_FLAGS_OFF` (an `i32`, `fcntl`'s values) without moving `NR_VFS_MSGS` — a new
*field* on an existing request, not a new request. Dispatch:

- `O_CREAT` on a lookup miss → `FS_CREATE`;
- `O_TRUNC` on a lookup hit → `FS_TRUNC`;
- `O_CREAT | O_TRUNC` on a miss takes the create arm and **stops**, because a fresh file is already
  empty.

**The descriptor is allocated before `FS_TRUNC` is sent, and handed back if the truncate fails**
(slice 5.10b — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)): a caller whose `open` failed
for want of a descriptor must not find its file emptied, and a failed truncate must not leave a
descriptor onto a half-truncated file. (This paragraph said the truncate ran *before* the descriptor
was installed until slice 7.1's documentation pass; `do_open` has always been the other way round.)

Slice 7.1 added three things to `open`:

- **The access mode is recorded and enforced.** `open::validate_flags` returns `OpenFlags { mode,
  create, truncate, cloexec }`; the mode goes into the filp, for a device node as for a file, and
  `rw::admit` answers `EBADF` to a `read` through a write-only descriptor or a `write` through a
  read-only one. **The mode is judged before the length and the buffer**, so a zero-length transfer
  the wrong way is `EBADF` too (ruling 7) — which is what lets a zero-length `write` serve as "is
  this descriptor open for writing" (`fds check`). An access mode of 3 is `EINVAL`. There is still
  no permission check behind any of it.
- **`O_CLOEXEC` is in `O_KNOWN`** and sets the new descriptor's flag.
- **A create asks for room first.** `fd::room` is called before `FS_CREATE`, so an `open(O_CREAT)`
  that is going to fail with `EMFILE` or `ENFILE` leaves no new empty file behind — and it answers
  ahead of whatever `FS_CREATE` would have said (ruling 15). It is a **check, not a reservation**
  (ruling 11): nothing can take the entry between the check and `fd::open`, because VFS serves one
  request at a time and the round trip to MFS in between serves none.

### Exec staging

`VFS_EXEC_STAGE` reads a binary off the filesystem into a VFS-owned buffer so that `SYS_EXEC` can
load it by grant. Four rules:

- **The path travels inline**, with no `SYS_COPY`. Its client is PM, which already holds the path
  inline — so there is no source process to misname, and the control-plane-travels-inline rule above
  applies with the confused-deputy question deleted outright.
- **A short stream is `EIO`, not a short stage** — the exception recorded under "Short transfers"
  above, and the one place in VFS where a partial transfer is not a legitimate answer.
- **The 512 KiB staging buffer is a `.bss` static.** It is the buffer a 64 KiB stack still cannot
  hold — eight times over — which is why it stayed static when MFS's block buffer became a `main`
  local. Unlike that buffer it needs **no capability token and no borrow discipline**: VFS never
  dereferences the staged bytes, it only wants the buffer's address, which is why the crate keeps
  zero `unsafe` blocks.
- **Nothing releases the stage grant.** Re-granting per request bumps the sequence and kills the
  previous id, and PM serialises exec (slice 5.9 — see
  [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).
- **The cap was 256 KiB until phase-7-prep chunk 2, and a toolchain bump filled it**: `/bin/fileio`
  (stdio + malloc) was 259,752 B, about 2.3 KB under, and the `compiler_builtins` of
  nightly-2026-12-13 made it 266,048 B with no source change, so it went to 512 KiB.
  [Chunk 7](../plans/phase-7-prep.md#chunk-7-userland-build-pipeline) kept that number and changed
  what it bounds: the **installed** file is the stripped copy (`/bin/fileio` is 152,872 B of the
  266,048 linked), and `kernel/build.rs` fails the build, naming `VFS_EXEC_MAX`, for any C program
  whose installed bytes do not fit. Check `ls -l target/<name>/<name>.stripped` before a C program
  grows, and after a nightly bump. The streaming loader stays deferred until a stripped program
  comes within sight of the cap.

### Prologue ordering

VFS's probe batteries run in a fixed order in `main`'s prologue, each new one appended **last** (the
retired BDEV demo, then `fs.deny`, then `mem.deny`, then — since slice 6.8 — `kbd.deny`), so that a
hang localizes to the newest battery instead of blacking out every earlier slice's markers.
`kbd.deny` is one `CDEV_READ` to `virtio-input`, well-formed in every respect and sent by the wrong
process: it must answer `EPERM` (`[diag vfs] kbd.deny ok`), and nothing but the driver's check of
`m_source` can make it so — drop the gate and the reply is `EAGAIN`, `kbd.deny FAIL rc=-11`. It is a
blocking call on a fifth peer, named by boot endpoint, which is the `vinput < vfs` link under
[The MXBI archive](#the-mxbi-archive). **Do not tidy the prologue into alphabetical order** (slices
5.7 and 5.11 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

**`grant_test` comes first — before every blocking call in the prologue, the DS lookups included**
(slice 6.6). It is VFS's one `ipc_send` to PM, and PM `SENDREC`s VFS as soon as a user process dies
(`VFS_PM_EXIT`) — and, since slice 7.1, forks or execs (`VFS_PM_FORK`, `VFS_PM_EXEC`). If PM is
already blocked there when VFS sends, the kernel's cycle check refuses the send rather than
deadlock, and PM's four grant lines — `grant.test ok`, `copy ok`, `magic ok`, `grant.deny ok` —
never print. Every blocking call ahead of the send is a window in which a process can run and die,
and the boot stubs supply one that does: stub D faults by design. Slice 6.6 added a fourth DS lookup
ahead of `grant_test` and lost the race on 3 stubs-on boots of 3. So:

- `grant_test` stays the first thing `main` does after building its grant pool; a new lookup, probe
  or peer goes **after** it.
- Its send result is checked and printed — `[diag vfs] grant.test FAIL send rc=…`, forbidden — so a
  refusal names itself instead of leaving four of PM's markers missing with nothing to say why.
  **Never discard the result of a send whose failure silences another server's markers.**
- This is an ordering fix, not a retry: a stub that faulted before VFS's first instruction after
  `sef_startup` would still win. The forbidden line is what would say so.

**A change to a server's prologue has not been verified until a stubs-on full boot has passed.**
Tasks 2 to 4 of slice 6.6 — VFS's node and walk, the driver's pure half, and the driver itself —
were verified stub-free, and the defect above, which Task 2 introduced, stayed in the tree through
all three: no stub, no early death, no race. Task 5's first stubs-on boot found it. Since
pre-Phase-7 chunk 6 the stub-free boot is the default one and the only kind CI runs in full, so this
check is **run by hand, and owed by any change to a server's prologue, to its lookups, or to
anything that shifts when a server first blocks**:

- Build and boot with `--features boot-stubs`, **fed and typed** like any full boot (the form is
  under [Fed boots](./build-and-boot.md#fed-boots), with the feature added to the build and to
  `cargo run`), and give it time: stub C's kernel-call flood shares the CPU with every server, so
  the boot is many times slower than the default one. The timeout the last one was run under, and
  how long it took, are in [`build-and-boot.md`](./build-and-boot.md)'s boot-command block ("A boot
  WITH the demo stubs").
- It must pass `check-boot-log.sh gpu` **but for one line**: `MISSING [idle] wake ok`, which a
  stubs-on boot can never print. Any other `MISSING` or any `FORBIDDEN` is a finding. The same log
  must pass `check-boot-log.sh stubs` whole.
- Record the boot in the slice's phase-file record; nothing in CI will.

**What CI's stubs boot covers, and what it does not.** `qemu-smoke`'s fourth boot is stubs-on, but
short, unfed and checked against `tests/qemu-boot.stubs.expected` and the forbidden files only
([`ci.md`](./ci.md)). It proves the stubs still run and still fault as designed, and that no
forbidden line — a `grant.test FAIL send` among them — is printed in the part of the boot it
reaches: the servers' prologues, which is where the race above lives. It does **not** prove that any
*required* line of the common file survives stub pressure, because it is not held to that file: a
prologue change that silences one of PM's four grant lines without printing a `FAIL` passes it. That
is the hand-run boot's to catch.

## MFS

### Crate shape

`fs/mfs` is split unusually hard because `[[bin]] required-features = ["server"]` removes `main.rs`
from every CI job (clippy `--all-targets`, miri, llvm-cov — none passes the feature): **every line
with a decision in it is in the lib** (`proto.rs` wire codec, `walk.rs` traversal and read policy,
the `Vec`-free rewrite of `mkfs-mfs`'s `verify.rs`). See [ci.md](./ci.md) for the extra `cargo
clippy -p minixrs-mfs --features server` step; `kernel/build.rs` threads `--features server` through
the nested build the way it threads PM's `--features boot-stubs`.

`proto.rs` re-derives its own `rd_i32`/`rd_u64` because `server-rt` is an *optional* dependency —
the trade `userland/battery` already makes.

The crate is `no_std`, `#![forbid(unsafe_code)]` and has **one dependency** — keep all three: an
`unsafe`-free filesystem with a single dep is what lets its decisions be host-tested and
geiger-clean while the server half is invisible to CI.

The read path (`superblock`/`inode`/`dirent`/`layout`/`read`) is **I/O-free by construction**: every
reader takes bytes the caller already fetched. That is both what makes it host-testable with no fake
device and the shape the server needs. `zone_for_offset` distinguishes a `Hole` (reads as zeroes)
from `OutOfRange` (past the single-indirect span) — explicit, never silent zeroes (slices 5.7 and
5.8 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Degraded, never fatal

MFS is **degraded, never fatal and never a panic** past `sef_startup`: a failed mount means `EIO` to
`FS_READSUPER` on every retry, so to every client's open, and `ENODEV` to any other request.

**Every device-derived loop bound has a cap** — `walk::dir_size`'s `MAX_DIR_BYTES`, `size < 0 →
EIO`, `zone_ok` before every read. A corrupt `size = i32::MAX` would otherwise spin MFS, blocking
VFS, blocking every user process. VFS's probes cannot reach that class, which is why it needs unit
tests (slice 5.8 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### The root device is chosen by an answer

MFS resolves `vblk` and nothing else, and what selects the disk is **not** the DS hit but the
driver's reply to one zero-length `BDEV_READ` of `BDEV_MINOR_ROOT` (why a hit is not enough is under
[Block drivers](#block-drivers)). Six rules for that prologue:

- **Only `0` selects the disk.** `ENXIO` is the designed refusal, but every other reply is refused
  too, a positive count included: a driver that answers a zero-length read with anything else is not
  one to mount a filesystem through.
- **No root is a failure MFS names, not a fallback** (pre-Phase-7 chunk 9). One line, forbidden in
  every marker set: `bdev.root FAIL vblk=absent` for a DS miss, `bdev.root FAIL vblk rc=<rc>` for a
  refusing driver, the reply verbatim so the log says which it was. MFS then holds a `Blocks` with
  no driver (`endpoint::NONE`) and no grant (`GRANT_INVALID`): the mount fails, each device probe
  prints its own `FAIL`, `FS_READSUPER` answers `EIO` every time VFS retries it and every other FS
  request `ENODEV` — degraded and still replying, never a panic or a spin. Until that chunk a second
  driver stood behind `vblk` (`memory`'s ramdisk) and both states were healthy.
- **The decision is `root::select`, in the library**, with its own host tests — `main.rs` is linted
  by clippy and booted, but no host test, Miri or coverage job sees it (see
  [Crate shape](#crate-shape)), so the prologue only gathers the probe result and prints.
- **Revoke the grant issued to a driver that declined.** The block buffer was granted to `vblk` for
  the probe; on a refusal that grant is revoked, and the token MFS keeps names neither the driver
  nor a grant, so a declined driver holds nothing read/write over the buffer and is sent nothing for
  the rest of the boot.
- **Name the selected device on exactly one line** (`bdev.ds ok name=vblk ep=<ep>`), printed after
  the probe so it never names a device MFS then declined (slice 6.3 — see
  [the design](../superpowers/specs/2026-11-21-virtio-blk-design.md)).
- **One prologue probe opens a minor other than the root** (`bdev.minor`, slice 6.4): a whole-block
  read of block 0 of `BDEV_MINOR_WHOLE_DISK`, after `bdev.partial` and before the denial battery.
  The filesystem mounts minor 0 and nothing else, so without it `virtio-blk`'s minor table would be
  run by host tests alone. `ok minor=1 mbr=1` means a **protective** MBR came back: `55 AA` at
  offset 510 **and** type `0xEE` at offset 450 **and** no image label at offset 0. The signature
  alone is not enough — the ESP's boot sector ends in the same two bytes, and with the `0xEE` check
  removed a mutation that served the ESP as minor 1 printed a false `ok`. A driver with no such
  minor answers `ENXIO`, which prints `absent minor=1 rc=-6` — forbidden in the marker files, and
  healthy on no boot since the ramdisk root retired (it was that root's driver's answer). The
  verdict is `minor::classify`, in the library, for the same reason `root::select` is.

### Two copies, not one

A `FS_READ` is **two copies** — device → MFS's block buffer → the caller's granted buffer — unlike
the write path's single caller-to-driver copy. A MinixFS read is rarely block-aligned at both ends,
and a *hole* has no device block to copy from at all. This is MINIX 3's own shape (slice 5.8 — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Capability tokens: the `Blocks` shape

MFS's single block buffer is reached only through the **`Blocks` capability token**, whose
`read(&mut self) -> Result<&[u8; N], i32>` makes "hold a directory block across the next fetch" a
**borrow-check error** rather than a comment. `Blocks` also carries `buf_mut` and `write`, and its
standing grant to the block driver it was built for is **`CPF_READ | CPF_WRITE`** — one buffer, both
directions, one fixed address, so `ensure_registered` still never re-fires.

Widening those flags does **not** widen what any one call may do (the kernel checks the direction
per call), but it *does* re-arm anything that used the pool's grant id as a
deliberately-insufficient grant: a denial probe leaning on the narrow flags needs its own narrower
grant, aimed at a spare block (`START_BLOCK = 2` leaves block 1 free), in the same change — or the
probe writes the block buffer over the superblock (slices 5.8 and 5.10a — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### What the single block buffer forces

MFS has exactly one 4 KiB block buffer (a `main`-frame local since the stack grew to 64 KiB; `.bss`
before), and that constraint — not taste — fixes `do_write`'s step order: **read the inode, clamp,
compute the grown size, place the zone, read-modify-write the data block, write the inode back.**
Nothing may hold a block across the next fetch, so every intermediate is a `Copy` scalar and
`place_zone` must finish with the buffer free (slice 5.10a — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Allocation ordering

- **A zone's bitmap bit is set before its number is stored**, so a mid-write failure leaks a zone
  rather than letting two files share one — the recoverable failure over the corrupting one.
- **The inode write-back is keyed on "a zone was assigned *or* the size grew", never on the size
  alone.** Filling a hole in the middle of an existing file assigns `zone[i]` without moving `size`
  at all; keying on size would drop that pointer while leaving its bitmap bit set, so the bitmap and
  the inode would disagree about a live zone — corruption rather than a leak.
- `do_trunc` frees before writing the inode back, and `create` writes the inode before inserting the
  dirent. Neither ordering is provable at the boot-log layer; keep them anyway (slice 5.10b — see
  [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).
- `find_free_slot` must let **`Occupied` beat `Free` across *every* block of a directory, not just
  within one**. Scanning block-by-block and returning the first free slot is backwards: a name that
  already exists in a later block gets shadowed by a duplicate insert into an earlier block's free
  slot — silently, no error, no marker. Scan every block for the name first, and only then reuse a
  free slot (slices 5.10a and 5.10b — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

### Stage before you allocate

`do_write`'s create path copies the client's bytes into a second 4 KiB buffer (the `Stage`, a
`main`-frame local like the block buffer) **before anything is allocated**, so no client-controlled
failure can occur after an allocation.

Do **not** "fix" such a path by clearing the bitmap bit on the error arm: for an indirect slot whose
indirect block already existed on disk, the block still names the zone, so freeing the bit hands one
zone to two files — corruption rather than a leak (slice 5.10b — see
[phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)).

## Writing probes and denial batteries

A server's probe battery is how these rules stay proved. The rules for writing one:

- **Write every denial probe so that a growing capability makes it fail loudly, not pass
  vacuously.** A probe asserting `EROFS` from `write()` on a file descriptor stopped being a denial
  the moment the write path became real, and silently became a successful overwrite — with every
  other marker still green. A refusal asserted on a path that can **block** fails the other way:
  init's `read-console` probe (`read()` on fd 1, expecting `ENOSYS`) would have parked init for the
  rest of the boot once TTY could receive, taking every later marker with it. Slice 6.5 deleted it
  in the commit that gave TTY its `CDEV_READ` arm, and `open.deny`'s count went 12 → 11.
- **Spell an unknown-request probe band-relative** (`VFS_RQ_BASE + NR_VFS_MSGS as i32`), never as a
  literal neighbour of an existing request. `VFS_WRITE + 1` became a real `VFS_OPEN` the moment the
  band grew. Spell a flag probe relative to the known set the same way: `fcntl::O_UNKNOWN_BIT` is
  *derived* from `O_KNOWN`, so a flag becoming real makes the probe fail loudly.
- **Spell a "no such device" probe with `BDEV_MINOR_NONE`, never a small literal minor.** MFS's
  `bad-minor` and `wr-minor` named minor 7, which was nobody's on `memory` and became GPT partition
  6 on `virtio-blk` in slice 6.4 — still `ENXIO`, but only because the boot disk has two partitions:
  the probe's premise had become a fact about one disk image instead of about the driver. The
  constant is `i32::MAX`, and each block driver holds it outside its own minors at compile time
  (`virtio-blk`'s `part.rs`, `server-rt`'s `bdev`), so a table that grows to reach it fails the
  build. The CDEV probes still use a literal 7; they are a different namespace with four small fixed
  tables (TTY's, the memory driver's and, with no minor probe aimed at either, `virtio-console`'s
  since 6.6 and `virtio-input`'s since 6.8), and owe the same treatment the day one of them grows.
- **Never aim a "must be refused" probe at a file or block whose accidental write would destroy
  something**, and retire a probe visibly — decrement the `n=` in its marker so the retirement is a
  diff rather than a deletion nobody reviews.
- **A C probe sets `errno = 0` before every errno-checked call.** mallocng's ignored `MAP_FIXED`
  guard `mmap` leaves `ENOSYS` behind after the first `malloc`/`fopen` (chunk 5).
- **A probe that mutates filesystem state must be serialised, or keep its state per pid.** `fileio`
  truncates and rewrites the one `/etc/seekhole`, and two copies side by side flake `seek-hole FAIL`
  — which the endless rotation produced with the boot stubs on. The battery's rotation now forks one
  `fileio` per round and reaps the whole round before the next ([The battery](#the-battery)), so at
  most one is alive by construction; anything else that runs a C program twice at once owes the same
  care.
- **A probe of a device path must first put the device's hidden state where a skipped step would
  show.** Slice 6.3's mutation that removed the read from `virtio-blk`'s partial write moved no
  marker and no host test: the filesystem never issues a partial write, and a probe that only wrote
  the tail block's own bytes back and read them again would have passed too, because the bounce
  buffer still held that block from the read before. `bdev.partial` therefore reads **block 0
  first**, leaving a superblock in the bounce buffer, and only then issues the partial write — so a
  skipped fetch stores block 0's bytes in the tail and the read-back sees them. It also *checks*
  that block 0 is non-zero past its header instead of assuming it (`bdev.partial FAIL vacuous`),
  because a priming step that primes nothing makes the probe pass for the wrong reason. The general
  shape: name the state a wrong implementation would reuse (a bounce buffer, a cached block, a
  staging page), make it differ from the right answer, and prove that it does.
- **When what is being proved is an interleaving, arrange it on every boot; a marker that passes by
  timing has proved nothing.** Slice 6.5's markers all passed, repeatedly, over a kernel that
  delivered a notification as the reply to a `SENDREC`, because the boot only fails when a
  notification happens to be latched at VFS at the moment it next calls TTY. The probe that closed
  it lives in **TTY's production loop**: TTY notifies its *first client* before replying to that
  client's first request — one `ipc_notify`, behind a one-shot flag. The client is VFS,
  mid-`SENDREC` in its prologue, so the notification is latched, and VFS's second prologue request
  meets it on every boot, whenever input arrives. The verdict is two VFS lines, `cdev.short ok
  n=256` and `cons.notify ok`; what they prove, what prints instead, and the one scheduling fact the
  arrangement still leans on — TTY and VFS sharing a priority band — are in
  [`kernel.md`](./kernel.md#a-pending-notification-is-never-the-reply-to-a-sendrec). Three things
  make a probe in a production path tolerable here and are the test for the next one: it uses a
  shape the contract already allows (to VFS it is one spurious "ask again"); it runs once; and it
  could not be placed anywhere else, since only the notifier can choose when to notify. **Do not
  delete it as dead weight** — it is the kernel rule's only boot proof, and the kernel has no host
  tests.

Report through the path under test where that is what is being proved: a client's write proof must
be written **through** the descriptor under test (e.g. `/dev/console`, never fd 1), because the
descriptor is the only thing that proves the table row points where it claims (slices 5.8, 5.10a,
5.10b and 5.11 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md)). The verdict goes the other
way when the path under test is a *second* console: the battery's `/dev/hvc0` child writes its line
through that descriptor — the host reads it off the second chardev — and prints `hvc0 ok` on fd 1,
the serial console, because the marker files are checked against the serial log (slice 6.6).

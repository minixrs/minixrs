# Build and boot

How to build minix.rs, how to boot it under QEMU, and how to inspect what came out. Rules that bind
every build live here; see [`ci.md`](./ci.md) for what CI enforces.

**`cargo kernel-aarch64` is not a kernel-only build.** `kernel/Cargo.toml` build-depends on
`minixrs-mkfs-mfs` → `minixrs-mfs`, and `kernel/build.rs` shells out to build every server ELF — so
it transitively builds most of the workspace, and an error in `servers/*` or `fs/*` from this
command is not necessarily a kernel bug. `build.rs` scrubs `RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS` but
**not** `RUSTC_WORKSPACE_WRAPPER`, so `cargo clippy -p minixrs-kernel -- -D warnings` runs clippy
with `-D warnings` over those nested server builds too. Two consequences: a neighbouring crate's
not-yet-called code fails your build, and work split across agents cannot be isolated by `-p` target
alone.

**The bootloader is a pinned release, and the pin is a hash.** `external/limine/Makefile` names a
Limine version and the SHA-256 of its `limine-binary.tar.gz` release asset, and a `limine-protocol`
commit and the SHA-256 of its `limine.h`; each download is checked before anything is extracted,
because a release asset can be replaced upstream where a commit cannot. `tools/qemu-run.sh` runs
that Makefile before every image build (a no-op at the pin), so a tree that booted an older loader
is brought forward without being asked. **Moving the pin is a kernel change, not a bump:** the
kernel asks for one Limine base revision and panics unless the loader grants it at EL1 (`[limine]
base revision 6 el=1` is a required marker), and what a revision promises at entry — what is mapped,
`CPACR_EL1`, `MAIR_EL1`, the exception level — is what `entry.S`, `kmmio.rs` and `mmu.rs` are
written against. Read upstream's `ChangeLog` between the two versions and the protocol's
base-revision summary, re-hash both downloads, then run the four boots. Limine's `-binary` branches
end at v11; Dependabot does not watch any of this.

```sh
# Build kernel for aarch64 (primary target)
cargo kernel-aarch64

# Boot in QEMU (cargo runner wires tools/qemu-run.sh). The kernel runs
# indefinitely once EL0 starts (slice 2.4+), so `timeout` is mandatory.
# Redirect to a file when you need to grep the output -- live tail loses lines.
# Grep the log with `grep -a` (force text), as every script here does: a boot
# log is not sure to be text (the firmware's escape sequences come before the
# kernel's banner, and a guest program can write any byte), and grep reports a
# match in a file it takes for binary only as "Binary file matches". The
# kernel's own raw byte per tick is no longer in a default boot's log (the
# `tick-trace` feature, under "Feature toggles" below).
# Budget ~8 s of every run for the cargo rebuild, the disk image build (below)
# and UEFI firmware startup before the kernel's first byte: `timeout 8` yields a
# log with NO kernel output at all (check-boot-log.sh then fails all markers).
#
# HOW LONG: **60 s, in the MUSL flavour** (`MINIXRS_SDK=/nonexistent`, as on
# the command below) for anything you mean to verify against the marker files.
# Musl because that is what CI builds and what the marker files and the
# timeouts are sized for: an installed SDK is used even with MINIXRS_SDK unset,
# and its smaller `hello` makes a different boot; if you build in a separate
# command, set the variable there too. The number is NOT a constant, it tracks
# how long the boot takes to reach its LAST required marker. It was 25 s
# through slice 5.8, 120 s through 5.10a, 300 s through 6.3 and 600 s from 6.4
# until pre-Phase-7 chunk 6, and it is stale advice the moment a slice makes
# the boot longer. Chunk 6 brought it down: the demo stubs are off by default
# and the battery's rotation ends, so a fed, typed musl boot prints its last
# required line, `minix.rs init: battery ok`, about 25 s after `cargo run`
# starts (everything pre-built) and is then AT REST, printing nothing more.
# That is this file's one figure. Where those seconds go (most are the host's
# clock, not the guest's), every measurement, which flavour each was taken on,
# CI's own timeouts and the method for re-measuring -- in wall-clock seconds,
# since a boot at rest stops writing and a byte fraction of its log no longer
# tells the time -- are in ./ci.md (the bullet "A slice can break the
# boot-timing budget") and are not restated here. An SDK-flavour boot (drop the
# variable) is fine for ITERATION, but it is neither the budget measurement nor
# a marker-file verification.
#
# A boot WITH the demo stubs (`--features boot-stubs`, below) is the slow one,
# and none of the above describes it: stub C's kernel-call flood shares the CPU
# with every server, so the same markers arrive many times later (a fed, typed
# stubs-on disk boot was hand-run under `timeout 600` on 2026-12-20 and reached
# `minix.rs init: battery ok` 364.6 s in; the same boot on 2026-12-22, with
# pre-Phase-7 chunk 7's fifth rotation program, reached it 421.3 s in; on
# 2026-12-23, with chunk 8's `spawn` run after the rotation, it was given
# `timeout 720` and printed the line, which was not timed -- the screen
# check's first look, which follows the typing at `kbd wait`, passed 495 s
# in; on 2026-12-27, with slice 7.1's descriptor proofs after `spawn`, again
# under `timeout 720`, it reached the line 493.8 s in and the first look
# passed at 493 s; the same day, with slice 7.2's five identity probes after
# those, again under `timeout 720`, 519.0 s in, the first look passing at
# 519 s -- the probes' forty-seven forks take 20 s beside the stubs; on
# 2026-12-28, with the battery waiting for the orphan probe's grandchild,
# 520.2 s in, the first look at 519 s and the probes taking 24 s), and
# what moved a boot's length before chunk 6 moves that one still -- the C
# programs' flavour (`hello` installs at ~34 KB with the SDK and ~129 KB with
# in-tree musl, all of it read through MFS and VFS) and the root backend (a
# disk boot completes every block request by a real interrupt instead of a
# memcpy, and follows every write with a flush).
#
# QEMU under TCG also advances *guest* time slower than wall-clock, so a
# `timeout N` run reaches far fewer than N x 100 ticks. For time-based features
# (alarms, quantum/scheduling) read uptime-stamped traces (e.g. `[alarm ... at=N]`)
# as the real clock, and run long enough to observe several periods.
#
# A boot checked against the marker files is a FED boot (slice 6.5): its stdin
# is tools/feed-console.sh, pointed at the log the same boot is writing, in
# exactly this form -- `< <(tools/feed-console.sh <log>) > <log> 2>&1`. And it is
# a TYPED boot (slice 6.8): tools/screendump.sh runs beside it as a background
# job on the same log, types a line at the virtio keyboard over QMP, and is
# waited for after the boot's timeout. A boot without either script fails the
# marker files by design: which required lines need the feeder and which the
# dumper is the rule "The full boots are fed and typed at" under Markers in
# ./testing-and-markers.md#markers. What each script does and why the feeder is
# a process substitution are under "Fed boots" below.
tools/screendump.sh disk.log disk.ppm & dumper=$!
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  < <(tools/feed-console.sh disk.log) > disk.log 2>&1
wait "$dumper"   # 0 only with a typed=yes and a scrolled=yes verdict

# ONE DISK, ONE ROOT, AND TWO WAYS TO HAVE NONE (slice 6.4; pre-Phase-7 chunk
# 9). The machine boots from ONE disk: a GPT image holding a FAT32 ESP (Limine,
# limine.conf, the kernel) and, on a disk boot, the MinixFS root partition. The
# firmware reads the kernel from it and `vblk` then drives the same device.
# MFS mounts the root through `vblk` or not at all. `MINIXRS_ROOT` selects what
# is on the image and which transport it sits on:
#
#   MINIXRS_ROOT=disk      (the default, i.e. the command above) target/disk.img:
#                          ESP + root partition, on virtio-mmio. `vblk` finds the
#                          root by its GPT type GUID; MFS mounts through `vblk`.
#   MINIXRS_ROOT=rootless  target/disk-rootless.img: the same image WITHOUT the
#                          root partition (same size), on virtio-mmio. `vblk`
#                          brings it up, prints `root FAIL no root partition`, MFS
#                          prints `bdev.root FAIL vblk rc=-6` and mounts nothing.
#                          Hand-run only: CI does not boot it, it has no marker
#                          pair, and its log fails `check-boot-log.sh gpu` by
#                          design.
#   MINIXRS_ROOT=nodisk    the rootless image as virtio-blk-PCI: the firmware
#                          reads it, minix.rs has no PCI, so `vblk` prints `no
#                          device`, MFS finds no `vblk` in DS, prints `bdev.root
#                          FAIL vblk=absent` and mounts nothing. Hand-run only,
#                          as `rootless` is.
#
# Neither boot without a root is a healthy one: both come up, the servers answer,
# every file operation fails, and no program on the root is exec'd (what the
# logs hold is under "A boot without a disk root has no checked boot" in
# ./testing-and-markers.md#markers). `MINIXRS_ROOT=ramdisk` is REFUSED by the
# runner, exit 64: until pre-Phase-7 chunk 9 it was the name of the `rootless`
# boot, on which MFS fell back to a ramdisk root, and that root is retired.
#
# THE OTHER MACHINE (pre-Phase-7 chunk 9). `MINIXRS_FB=ramfb` attaches the
# firmware's framebuffer INSTEAD of the virtio GPU ("The display and the QMP
# socket" below): same build, same disk root, a different screen, and the
# network card mapped instead of reached through SYS_DEVIO. It is the second
# full boot every slice owes, with the reboot below (the Definition of done,
# ./docs-and-workflow.md#slice-workflow step 4, is the rule), and CI's third
# boot. Fed and typed exactly as the default boot is; only the variable
# differs. Keep the logs apart: the checker wants to be told which machine a
# log is from (`gpu` or `ramfb`), and each fails the other's check. It is a
# plain disk boot, so it REBUILDS target/disk.img -- run it after the reboot,
# never between the default boot and its reboot.
tools/screendump.sh ramfb.log ramfb.ppm & dumper=$!
MINIXRS_SDK=/nonexistent MINIXRS_FB=ramfb timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  < <(tools/feed-console.sh ramfb.log) > ramfb.log 2>&1
wait "$dumper"

# The image is BUILT ON EVERY RUN by the host tool tools/mkimage, which the
# runner starts through a nested `cargo run -q --release -p minixrs-mkimage`
# (about a second once built; it does not wait on the outer cargo's lock). Its
# inputs are the kernel ELF cargo handed the runner, Limine's BOOTAA64.EFI,
# tools/limine.conf and -- for `disk` -- `rootfs.img`, the root filesystem image
# kernel/build.rs writes beside the kernel ELF. Rebuilt rather
# than reused because the boot WRITES to its root: a reused image would make the
# second run a different test from the first. The images always land in the
# repository's own target/ (CARGO_TARGET_DIR is not honoured for them).
# `MINIXRS_ROOT` is an environment variable, so like `$MINIXRS_SDK` it does not
# survive into a separate shell invocation: set it on the command that boots.
#
# Two more knobs (a disk boot only; `rootless` and `nodisk` reject them, exit 64):
#   MINIXRS_VBLK_IMAGE=<file>       attach that file AS-IS: no build, no copy, and
#                                   the boot's writes land in it. The machine
#                                   boots ENTIRELY from that file, so it needs
#                                   its own ESP with a kernel on it -- the kernel
#                                   ELF cargo just built is NOT used, and a file
#                                   without an ESP gives no kernel at all, only
#                                   the firmware's boot-failure output.
#   MINIXRS_VBLK_DRIVE_OPTS=<opts>  appended to the -drive argument, e.g.
#                                   `readonly=on`: `vblk` then prints `root FAIL
#                                   readonly` and MFS mounts nothing. Without
#                                   MINIXRS_VBLK_IMAGE the fresh image is still
#                                   built and the options apply to it.
#
# THE REBOOT (the persistence proof): boot the image a disk boot just wrote,
# as-is, and check it against the reboot marker pair. It must print
# `minix.rs battery: persist gen=1`. THE REBOOT-ORDERING RULE: it MUST run
# before anything rebuilds target/disk.img -- every plain disk boot does, the
# ramfb boot above and the stubs boot below included -- so it comes immediately
# after the disk boot whose image it reads. And RUN IT ONCE PER DISK BOOT: each boot of the image stores
# the next digit, so a second reboot of the same image prints gen=2 and fails
# the reboot set by design; take a fresh disk boot first. It needs only that one
# line, which comes early in the boot (the reading, and what CI gives the
# reboot, are in ./ci.md's budget bullet). The reboot is NOT fed and NOT typed
# at: nothing in its marker pair depends on console input, and it is not
# screen-checked.
MINIXRS_VBLK_IMAGE=target/disk.img timeout 60 cargo run -p minixrs-kernel \
  --target aarch64-unknown-none --release > reboot.log 2>&1
tools/check-boot-log.sh reboot reboot.log
#
# The runner's QEMU command line: one `-drive file=<image>,format=raw,if=none,id=vblk0`
# plus `-device virtio-blk-device,drive=vblk0,bus=virtio-mmio-bus.0` (for `nodisk`,
# one `-drive ...,if=virtio` instead), and `-global virtio-mmio.force-legacy=false`.
# The runner attaches FOUR other devices, on every boot whatever the root backend.
# The first is the second console (slice 6.6): `-chardev pipe,id=hvc0,path=<base>`
# with `-device virtio-serial-device,bus=virtio-mmio-bus.8` and
# `-device virtconsole,chardev=hvc0` -- /dev/hvc0, whose host side is the FIFO
# pair <base>.in / <base>.out (target/hvc0 unless MINIXRS_HVC0 is set; see "Fed
# boots" below). The second is the display, with a QMP socket beside it (slice
# 6.7; "The display and the QMP socket" below): since slice 6.10 a GPU,
# `-device virtio-gpu-device,bus=virtio-mmio-bus.25,xres=800,yres=600` --
# transport slot 25, the second slot of the fourth page, PA 0xa003200, beside
# the network card -- or, with MINIXRS_FB=ramfb, `-device ramfb` instead. The third is
# the keyboard (slice 6.8): `-device virtio-keyboard-device,bus=virtio-mmio-bus.16`
# -- transport slot 16, the first slot of the third page, PA 0xa002000 -- which
# takes no option but its bus and is reached from the host through QEMU's input
# layer: the window of a MINIXRS_DISPLAY=window boot, or QMP `send-key` ("The
# keyboard" below). The fourth is the network card (slice 6.9): `-netdev
# user,id=net0,net=10.0.2.0/24,restrict=on,ipv6=off`, `-device
# virtio-net-device,bus=virtio-mmio-bus.24,netdev=net0,mac=52:54:00:12:34:56`
# -- transport slot 24, the first slot of the fourth page, PA 0xa003000 -- and
# `-object filter-dump,...` writing every frame to a pcap capture
# (target/net.pcap unless MINIXRS_NETDUMP is set; "The network card" below).
# Every boot therefore also prints
# `[virtio] slot=8 pa=0xa001000 id=3 ver=2 drv=vcon` and
# `[diag vcon] virtio ok features=0x100000000 rxq=8 txq=8 slot=8`; for the
# display, `[virtio] slot=25 pa=0xa003200 id=16 ver=2 drv=vgpu access=devio`,
# `[fb] gpu ...`, `[devmap] tty fb ...`, `[diag tty] fb ok ...` and `vgpu`'s
# `virtio ok`, `scanout ok` and `flush ok` lines; for
# the keyboard `[virtio] slot=16 pa=0xa002000 id=18 ver=2 drv=vinput` and
# `[diag vinput] virtio ok features=0x100000000 evq=8 slot=16 name=QEMU_Virtio_Keyboard`
# (the name is QEMU's own, read from the device); and for the network card
# `[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet access=devio` (its page is
# the GPU's too, so it is mapped to nobody; no `[devmap] vnet`) and
# `[diag vnet] virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56`.
# Nothing else is attached. `-M virt` still creates its default devices (the
# runner passes no `-nodefaults`) -- all but its default NIC, a virtio-net-pci on
# an unrestricted slirp, which QEMU adds only when the command line names no
# network: every boot before 6.9 carried it, hidden, and the card's `-netdev`
# has removed it (`info network`, 6.9 Task 4). The
# runner prints the exact argv on stderr as one
# `qemu-run: ...` line (and `qemu-run: attaching <file> as-is ...` when it built
# nothing) -- the first thing to read when a boot surprises. Extra arguments are
# appended last, so a later `-global` overrides the default. Both full boots, and
# the reboot, print `[virtio] slot=0 pa=0xa000000 id=2 ver=2 drv=vblk` and the driver's
# `[diag vblk] virtio ok features=0x100000200 capacity=77824 ...` line; 77824 is
# the whole disk in sectors (tools/mkimage's `layout::DISK_SECTORS`), the same on
# both images, and tests/qemu-boot.expected is the other holder of that number.
#
# A SECOND DISK, for a driver verdict the firmware would not let you reach (a disk
# with no ESP, a damaged GPT): boot `nodisk`, so the firmware has the rootless
# image on PCI, and pass the disk under test as the mmio drive after `--`:
#   MINIXRS_ROOT=nodisk timeout 60 cargo run ... -- \
#     -drive file=<img>,format=raw,if=none,id=vblk0 \
#     -device virtio-blk-device,drive=vblk0,bus=virtio-mmio-bus.0
# Caveat: the firmware tries the mmio disk FIRST. If the disk under test has a
# usable ESP it boots from THAT, with that image's own kernel. And on a WRITABLE
# disk edk2 repairs a damaged primary GPT from the backup before the kernel runs
# (see ./testing-and-markers.md#mutation-testing) -- add `readonly=on`.

# THE STUBS BOOT: a boot WITH the demo stubs A-D, which are off by default
# since pre-Phase-7 chunk 6 -- add `--features boot-stubs` to the build AND to
# the boot (the feature rebuilds the kernel and PM; build first, or the rebuild
# comes out of the boot's timeout). Short, NOT fed, NOT typed at, not
# screen-checked, and checked with `check-boot-log.sh stubs`, never `gpu`.
# What that marker pair holds, why neither kind of log passes the other kind's
# check, and what the boot does and does not prove are the rule "The stubs boot
# is checked against its own expected file" under Markers in
# ./testing-and-markers.md#markers; how soon its last line comes and what CI
# gives it are in ./ci.md's budget bullet. It is a disk boot, so it REBUILDS
# target/disk.img: run it after the reboot, never between a disk boot and its
# reboot. (`--no-default-features` is still accepted and now changes nothing:
# the default feature list is empty.) What a stubs-on FULL boot is still owed
# for is under "Prologue ordering" in ./servers-and-drivers.md.
MINIXRS_SDK=/nonexistent cargo kernel-aarch64 --features boot-stubs
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  --features boot-stubs > stubs.log 2>&1
tools/check-boot-log.sh stubs stubs.log
# The default build is stale after that: the next plain `cargo run` rebuilds the
# kernel and PM without the feature, inside its `timeout` unless you build first.

# Inspect a built user ELF's segments (macOS ships no `readelf`; the pinned
# toolchain ships llvm-readobj, and --elf-output-style=GNU matches readelf's
# output). Mandatory whenever a `user.ld` changes -- a segment layout claim
# ("the headers are mapped now") must be checked, not assumed:
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-readobj --program-headers \
  --elf-output-style=GNU target/minixrs-user/aarch64-unknown-minixrs/release/minixrs-worker
# A C program has TWO files under target/<name>/ (pre-Phase-7 chunk 7): the
# linked `<name>`, unstripped, which is the one to hand llvm-nm and
# llvm-objdump, and `<name>.stripped`, the copy that is installed on the root
# filesystem and exec'd. Mandatory whenever userland/c-program.ld changes: read
# the program headers of BOTH, since the strip must leave them as they were --
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-readobj --program-headers \
  --elf-output-style=GNU target/hello/hello target/hello/hello.stripped

# Largest stack frame in a built server -- the stack-budget check. A server gets
# exactly `uspace::USER_STACK_BYTES` (64 KiB, 16 pages); overrunning it lands in
# the unmapped guard page below, which VM turns into a SIGSEGV that prints
# nothing the forbidden list catches. Run it whenever a handler grows a buffer.
#
# Do NOT reduce this to `grep -oE 'sub sp, sp, #0x[0-9a-f]+' | sort -n | tail -1`.
# That pattern is what this file used to carry and it LIES: LLVM encodes a frame
# >= 4 KiB as a *run* of subtractions, and the shifted form
# `sub sp, sp, #0x1, lsl #12` does not match it at all. Against minixrs-mfs the
# naive grep reports 1248 where `main`'s real frame is 9440 (0x1<<12 twice, plus
# 0x4e0) -- it under-reports by 7.5x on exactly the large frames it exists to
# catch. Sum the run per function, and decode both encodings:
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-objdump -d \
  target/minixrs-user/aarch64-unknown-minixrs/release/minixrs-mfs \
  | awk '
      function hx(s,   i, n, d) {
        gsub(/[#,]/, "", s); sub(/^0x/, "", s); n = 0
        for (i = 1; i <= length(s); i++) {
          d = index("0123456789abcdef", substr(tolower(s), i, 1)) - 1
          n = n * 16 + d
        }
        return n
      }
      /^[0-9a-f]+ </       { if (cur > max) { max = cur; who = fn }
                             fn = $2; cur = 0 }
      /sub[ \t]+sp, sp, #/ { cur += hx($6) * (/lsl #12/ ? 4096 : 1) }
      END                  { if (cur > max) { max = cur; who = fn }
                             print max, who }'
# -> 9440 <_RNvCs..._11minixrs_mfs4main>   (the symbol hash varies per build)
#
# Three caveats the one-liner cannot express. It counts `sub sp, sp` only, so the
# callee-save pre-index (`stp x29, x30, [sp, #-0x60]!`) is a further 96 bytes on
# top -- read the prologue directly when a frame is close enough to 64 KiB for
# that to matter. And `hx` decodes hex by hand because `strtonum` is a gawk
# extension that macOS's awk does not have.
#
# The third is a BLIND SPOT, and it is on the largest frames of all. For a frame
# of several pages LLVM stops emitting a run of subtractions and emits a
# STACK-PROBE LOOP instead: it computes the target in a scratch register, then
# steps `sp` down one page at a time, touching each page, until it gets there.
# The one-liner sees the loop's body ONCE -- one page -- and does not see the
# scratch register's subtraction at all, because that is `sub x9, sp`, not
# `sub sp, sp`. minixrs-tty's `main` (the text grid and its shadow, 10 240 bytes
# each, since slice 6.7; the keyboard's grant pool, keymap and pull buffers
# since 6.8) is the case in point:
#
#     stp  x29, x30, [sp, #-0x60]!
#     ...
#     sub  x9, sp, #0x5, lsl #12      <- the real size of the loop: 5 pages
#     sub  sp, sp, #0x1, lsl #12      <- the loop body: one page per turn
#     ldr  xzr, [sp]                  <- the probe
#     cmp  sp, x9
#     b.ne <the `sub sp` above>
#     sub  sp, sp, #0x4c0             <- the remainder
#
# The frame is 0x5000 + 0x4c0 = 21 696 bytes (plus the 96 of the pre-index) as
# read at slice 6.8 -- it was 21 376, a remainder of 0x380, at 6.7; the
# one-liner reports 5312 (0x1000 + 0x4c0) and names the right function with the
# wrong number -- a 4.1x under-report. So after running it, look for probe loops
# and read each one by hand: the frame is N pages from `sub x9, sp, #N, lsl #12`
# plus the `sub sp, sp, #imm` that FOLLOWS the loop's `b.ne`.
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-objdump -d \
  target/minixrs-user/aarch64-unknown-minixrs/release/minixrs-tty \
  | grep -B7 -A6 -E 'sub[[:space:]]+x[0-9]+, sp, #0x[0-9a-f]+, lsl #12'
# No output means no probe loop, and the one-liner's figure stands. The scratch
# register is x9 in every case seen so far; the pattern does not assume it.

# Verify a captured boot log against the standard acceptance markers. The first
# argument names the boot the log came from and is REQUIRED:
#   tools/check-boot-log.sh gpu     <log>   (a default boot; `disk` until
#                                            pre-Phase-7 chunk 9, now refused)
#   tools/check-boot-log.sh ramfb   <log>   (a MINIXRS_FB=ramfb boot)
#   tools/check-boot-log.sh reboot  <log>   (the reboot above)
#   tools/check-boot-log.sh stubs   <log>   (the `--features boot-stubs` boot above)
# `gpu` and `ramfb` each check tests/qemu-boot.expected/.forbidden plus that
# machine's own tests/qemu-boot.<machine>.expected/.forbidden; `reboot` checks
# tests/qemu-boot.reboot.expected/.forbidden and nothing else; `stubs` checks
# tests/qemu-boot.stubs.expected, and tests/qemu-boot.stubs.forbidden with the
# common and the `gpu` forbidden files. (`ramdisk` is refused too: no marker
# set describes a boot without a disk root, and tools/diff-backends.sh,
# which compared a disk-root boot's log with a ramdisk-root boot's, is gone
# with the ramdisk root.)
# Update the marker files in the same PR when trace formats or the boot roster
# change, or the qemu-smoke CI job goes red. For the marker-file contract itself
# (which file a marker belongs in, partial-log behavior, PASS-total counting),
# see ./testing-and-markers.md.

# (There is no `kernel-x86_64` alias: `forced-target` pins the kernel to
# aarch64, so such an alias would silently build aarch64 instead of failing.
# x86_64 is Phase 8 -- there is no kernel/src/arch/x86_64/ yet either.)

# Run host-side unit tests (note the package name, not the dir name)
cargo test -p minixrs-kernel-shared
cargo test -p minixrs-gen-c-headers
cargo test -p minixrs-mkimage   # the disk-image writer, read back by independent readers
cargo test -p minixrs-tty       # TTY's library (font, grid, keymap, paint, reply) and its bin's pure parts
cargo test -p minixrs-virtio-input  # the keyboard driver's pure half: the layout, the kind verdict, events, the ring
cargo test -p minixrs-fbcheck   # the screen check: decode, the refusals, `send-key`, the QMP exchange against a mock

# Regenerate the C ABI headers for the musl fork (slice 5.0). Output is a build
# artifact under target/ and is NEVER committed; `--stdout` dumps it instead.
cargo gen-c-headers

# Build the musl fork into target/musl-sysroot (slice 5.6). Needed for the C
# programs (the rows of kernel/build.rs's `C_PROGRAMS`: hello, fileio, args,
# spawn, fds);
# without it kernel/build.rs warns and packs `worker` under each of their
# names, so boots stay green but the C markers vanish. Cached via a
# .stamp of submodule SHA + toolchain; --force rebuilds. Leaves external/musl
# pristine. Also runs the real D7 errno *value* check against the fork's
# bits/errno.h. MUSL_SRC=<dir> points it at a local fork checkout instead.
git submodule update --init --recursive
tools/build-musl.sh

# The C programs have THREE possible toolchains, in strict preference order
# (P3c), ONE per build for all of them: the minix.rs SDK at $MINIXRS_SDK
# (default $HOME/toolchains/minixrs, a contractual path from tooling's
# docs/sysroot-layout.md) -> the in-tree musl sysroot above -> the `worker` ELF
# packed under every program's name. The middle one
# is NOT a fallback: no CI job installs an SDK, so it is qemu-smoke's real
# dependency. Only the third loses markers. A usable SDK that fails to build
# PANICS rather than demoting -- the boot markers are byte-identical across
# flavors, so a silent demotion would report a regressed toolchain as healthy.
# Report is host-side only: SDK warning => sdk, fallback warning => worker,
# neither => musl (silent on purpose; warning on the norm trains people to ignore
# build-script warnings). Force a flavor:
MINIXRS_SDK=/nonexistent cargo kernel-aarch64     # in-tree musl; deletes nothing
MINIXRS_SDK=~/toolchains/minixrs cargo kernel-aarch64
# NEVER write inside the SDK prefix -- tooling's build-musl.sh does
# `rm -rf $SDK/sysroot`. Everything this repo produces goes to target/<name>/,
# one directory per C program, in either flavour: the objects (musl flavour),
# the linked ELF and its `.stripped` copy.

# Reproduce the blocking `c-headers` CI gate locally (hermetic: -nostdlibinc
# keeps the host libc out, so it cannot validate against wrong errno values):
clang -std=c11 -pedantic-errors -Wall -Wextra -Werror -fsyntax-only \
  -ffreestanding -nostdlibinc --target=aarch64-unknown-linux-musl \
  -Itarget/gen-c-headers/include target/gen-c-headers/abi-selftest.c
```

The kernel crate is **bare-metal only** and pins its own build target via `forced-target` (see the
conventions list), so `cargo check` / `clippy` / `test` — bare or `--workspace`, and from any IDE —
cross-compile it instead of failing. No `--exclude` or per-developer editor setting is needed.
(Separately and pre-existing: bare `cargo build` fails on the *server*/userland crates — they are
`#![no_main]` ELFs that can't link against the host libc. `check`/`clippy`/`test` are the host
gates, not `build`.)

## Fed boots

QEMU's serial is `-serial stdio` (`tools/qemu-run.sh`), so a boot's stdin **is** the PL011's receive
side. Since slice 6.5 the console can be read, and since slice 6.6 there is a second console,
`/dev/hvc0`, whose host side is a pair of FIFOs. A boot that is to be checked against the marker
files has to be given its input on **both** — by `tools/feed-console.sh`, never by hand. Since slice
6.8 it has a third source of input, the virtio keyboard, and that one is typed at by
`tools/screendump.sh`, the screen check's script, running beside the boot
([A checked boot needs the dumper too](#a-checked-boot-needs-the-dumper-too)):

```sh
tools/screendump.sh <log> <out.ppm> &
dumper=$!
MINIXRS_SDK=/nonexistent timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release \
  < <(tools/feed-console.sh <log>) > <log> 2>&1
wait "$dumper"
```

- **The form is exact: `< <(tools/feed-console.sh <log>) > <log> 2>&1`**, with the same log path
  twice. The feeder reads the log the boot is writing. It is a **process substitution**, not a pipe,
  so the shell does not wait on the feeder and the command's exit status is still `timeout`'s (124
  for a healthy boot). Process substitution is bash and zsh, not POSIX `sh`.
- **What the feeder does: four stages, the second console first** (slice 6.6, C12; before it the
  feeder had stages 3 and 4 only, and stage 3 waited for one line).
  1. It reads `<base>.out` until the guest's own line, `minix.rs hvc0 out`, has come out of it — the
     battery's second proof child writes that through `/dev/hvc0`, so seeing it is the guest-to-host
     direction observed on the host.
  2. It waits `SETTLE` (3) seconds, then writes `minix.rs hvc0 in` and a newline — 17 bytes, one
     time only — to `<base>.in`, in two chunks.
  3. It polls the log for **both** `[diag vfs] cons.beside ok` and `minix.rs battery: hvc0 ok`.
  4. It writes the serial probe — `minix.rs stdin` and a newline, 15 bytes, one time only — to its
     stdout, in two chunks, and exits 0. The battery's first proof child is blocked in `read(0)` for
     exactly those bytes and prints `minix.rs battery: stdin ok n=15`.

  The script's `PROBE`, `HVC0_OUT`, `HVC0_IN` and `HVC0_OK` and the battery's `CONSOLE_PROBE`,
  `HVC0_OUT`, `HVC0_IN` and `HVC0_OK_LINE` are copies of each other; a host test in
  `userland/battery` reads the script and fails if any differs, so keep each assignment on one
  single-quoted line. stdout carries the serial probe and nothing else: the second console is
  written through its own descriptor, and every diagnostic goes to stderr, one line per stage.
- **The second console's host side is a FIFO pair, `target/hvc0.in` and `target/hvc0.out`.**
  `tools/qemu-run.sh` attaches `-chardev pipe,id=hvc0,path=<base>` to a `virtio-serial-device` on
  `virtio-mmio-bus.8` with one `virtconsole` port, on every boot, and makes both FIFOs with `mkfifo`
  when they are missing; QEMU appends `.in` and `.out` itself. The host writes guest input to `.in`
  and reads guest output from `.out`. **`MINIXRS_HVC0=<base>`** moves the pair, for the runner and
  the feeder alike (the feeder inherits the boot's environment) — set it when two boots run at once,
  or they share one console. Something that is not a FIFO at either path is refused, by the runner
  (exit 73) and by the feeder (exit 1), never replaced. Nobody has to be on either end: QEMU starts
  with no peer, and a guest write with no reader completes, so an unfed boot is unaffected.
- **No boot starts while another QEMU is alive.** Run `pgrep -fl qemu-system` first. A host that
  sleeps mid-boot leaves QEMU and its `timeout` running for hours (the timer does not count the
  sleep), and that QEMU still holds the FIFO pair and the QMP socket: the next boot's feeder and
  dumper then wait out their ceilings and the boot is never fed (pre-Phase-7 chunk 7). Stop the old
  boot, wait for it to be gone, and only then start the next.
- **One feeder per FIFO pair.** A fed boot whose build fails never starts QEMU, so nothing closes
  the FIFO under its feeder, which then waits out its ceiling. Two readers on one FIFO split the
  guest's line, and the old feeder could take the next boot's. Each feeder therefore writes its pid
  to `<base>.feeder` and kills the feeder it finds named there (checked by command line, so a
  recycled pid is not signalled), saying so on stderr. Found by the slice's review, not by a boot.
- **The feeder empties both FIFOs before it looks at them — the stale-bytes drain.** A pipe is not
  emptied when QEMU exits: on macOS about 826 bytes of an unread boot — the firmware's text and the
  guest's line — were still in `.out` afterwards with no process holding it. Left there, the next
  fed boot's feeder finds that **old** line at once, writes its answer into a machine that is still
  in its firmware, and the answer is lost: no `hvc0 ok`, and by the coupling below no `stdin ok`
  (observed, exactly so). So a FIFO that already exists when the feeder starts is read for `DRAIN`
  (0.5) seconds and the bytes discarded, with one stderr line saying how many. It is the two-polls
  rule's twin, and it is safe only because the feeder starts **with** the boot command — QEMU is a
  build and a firmware away. Started against a boot that is already running it can throw the guest's
  line away and then never feed. Unread boots with no fed boot between them accumulate in the pipe;
  that is a carried debt, not something the runner fixes
  ([`phase-6-virtio.md`](../plans/phase-6-virtio.md#slice-66-virtio-console-as-a-second-cdev-backend)).
- **The guest's line is looked for as a substring, never as the first bytes.** edk2 and Limine use
  the port too and put about 800 bytes of escape-laden boot text on it before the kernel starts. The
  feeder copies `.out` into a temporary file with a background `cat` and greps that, which also
  keeps the port drained for the rest of the boot; the `cat`'s end-of-file after it has read
  something means QEMU is gone, and the feeder then exits 1 instead of polling a dead boot's log.
- **`SETTLE` is there so that the child's read is parked when the bytes arrive.** The host sees the
  guest's line the moment the driver hands it to the device, which is before the child's write has
  returned; written at once, the first chunk beat the child's read on a stubs-on boot, and the read
  was refused directly without ever having parked. The boot passes either way, but only a parked
  read is retried by VFS, and that retry — a raw request with an unmapped buffer, re-granted and
  refused — is what the read is there to exercise. Like `GAP` it is a guess: nothing in the log says
  whether the read was parked.
- **The coupling: a boot whose `vcon` is broken loses `stdin ok` as well as `hvc0 ok`.** Stage 4
  waits for stage 3, deliberately: keeping the serial reader parked for the whole of the `hvc0`
  exchange is what lets VFS be seen passing over it (`[diag vfs] cons.other ok`). Every line the
  dumper causes goes with them, since it types only after the feeder's last line. Read the first
  missing line: which lines those are, and their order, are under
  [Markers](./testing-and-markers.md#markers).
- **Each probe is written in two chunks, and the gap between them is load-bearing.** The feeder
  writes the first `SPLIT` (9) bytes, sleeps `GAP` (3) seconds, and writes the rest — to `.in` in
  stage 2 and to stdout in stage 4. For the second console the second chunk needs a second interrupt
  **and** a re-posted receive buffer: `vcon` has one, and the chunk arrives only if the driver gave
  it back to the device and re-armed after the first was drained. For the serial console: one write
  reaches TTY as one interrupt, and a probe that arrives in one interrupt says nothing about what
  TTY does *after* it: with the probe fed in one piece, a TTY that never re-armed its line after the
  drain still passed the boot (slice 6.5, mutation 5). The second chunk needs a second interrupt,
  which arrives only if `IRQ_ENABLE` followed the first drain, so `stdin ok` now proves the re-arm
  too — and the reading child's loop over short counts runs on every fed boot. **Do not merge the
  two writes or shorten the gap to tidy the script.** `GAP` is a guess, not a measurement: if both
  chunks ever land in one drain the boot still passes and the re-arm simply goes unproved, with
  nothing to say so. The same holds for a hand-rolled feed — a `printf` of the whole string into
  QEMU proves one interrupt.
- **The serial probe waits for a marker, not for a delay, and that is load-bearing twice over.** VFS
  prints `cons.beside ok` the first time it completes a file read while a console read is parked, so
  the child's read cannot return before VFS has been seen serving somebody beside it — the proof is
  causal. And bytes written earlier do not arrive at all (the third serial measurement below).
- **Stage 3's two lines must be seen, together, on two consecutive polls** (0.2 s apart). The log
  path is usually one a previous boot wrote, and the shell starts the feeder an instant before `>
  <log>` truncates it; one look could find the old boot's line and write into the firmware.
- **`FEED_CONSOLE_CEILING=<seconds>`** (default 1800) is how long the feeder polls before it gives
  up and exits 1 — whichever stage it is in, with nothing written anywhere in stage 1 and nothing
  written to stdout in stage 3 — so a boot that never gets that far cannot leave a poller behind for
  good. There is no stall detection — it is a ceiling and nothing else. Set it a little over the
  boot's `timeout`; CI's figure, and the rule that ties it to the timeout, are in
  [`ci.md`](./ci.md).
- **The gate is ordered, not synchronised.** The battery forks the reading child before its first
  file read, and then reads files for the whole of its prologue, with `fileio` reading `/etc/motd`
  again in each of the rotation's three rounds, so a file read after the park is never long in
  coming — but nothing makes the battery wait for the child to park first. A `cons.beside ok` that
  came late would only delay the feeder. (Until pre-Phase-7 chunk 6 the rotation never ended and
  there was always another file read to come; a finite rotation took that away, and an unfed boot
  still prints both lines.)
- **The reboot and the stubs boot are not fed**, and neither is a boot nobody is going to check. An
  unfed boot — stdin at EOF, or a terminal nobody types at, and nobody on the FIFOs — **fails
  `check-boot-log.sh gpu` by design**, on the host-helped lines listed under
  [Markers](./testing-and-markers.md#markers). Both reading children stay parked for the whole boot
  and the battery stays blocked in `wait()` behind them, so `init` never prints its verdict; nothing
  is runnable, which is a boot at rest all the same, and it costs three fork slots — the battery's
  and the two children's. Type at a hand-run boot's serial terminal and the first input lands in the
  first child's read and prints `stdin FAIL`, which is correct there.
- **Keyboard input is echoed; serial input is not** (slice 6.8, K10). TTY writes back each byte that
  came from the virtio keyboard, that its input ring accepted, and that is printable ASCII or a
  newline — to the serial line and the screen, like any console byte. Bytes that arrive on the
  serial line are delivered raw and shown nowhere, so typing into the terminal a hand-run boot's
  `-serial stdio` is attached to still shows nothing. That asymmetry is deliberate: the serial line
  is the CI and debugging path, its input is the feeder's probe, and it is the primary console only
  until x86_64 lands (K17, in
  [the phase file](../plans/phase-6-virtio.md#slice-68-virtio-input-keyboard--sub-milestone-non-headless-boot)).
  There is still no line discipline on either source: no erase, no `^X` notation, nothing shown for
  Backspace.

### A checked boot needs the dumper too

Since slice 6.8 `tools/screendump.sh` is no longer only an observer. QMP serves one client at a
time, so the script that takes the screen dumps is also the one that types — and some required
marker lines exist only because it did.

- **The form is the one above**: the dumper started in the background an instant before the boot,
  pointed at the same log, and `wait`ed for after the boot's `timeout`. It exits 0 only with both
  verdicts, `typed=yes` and `scrolled=yes`; what they prove, the script's stages and its knobs are
  under [The screen check](./testing-and-markers.md#the-screen-check).
- **A fed boot without the dumper fails the marker files too**, on the dumper's lines and nothing
  else — a missing dumper, not a regression. The list, and how to tell it from a missing feeder, are
  under [Markers](./testing-and-markers.md#markers).
- **The dumper needs the feeder, and not the demo stubs.** Beside an unfed boot it waits out its
  ceiling and fails; beside a fed one it passes with the stubs on or off (until pre-Phase-7 chunk 6
  it needed them on). What it waits for before it types, and why, is the gate under
  [The typed look](./testing-and-markers.md#the-typed-look).
- **One dumper per QMP socket**, and nothing else on that socket while it runs. Two boots at once
  each need their own `MINIXRS_QMP`.
- **Do not type at a boot that is being checked.** A key pressed in a window before the dumper has
  typed lands in the proof child's read: `stdin FAIL` if the serial probe has not arrived yet, `kbd
  FAIL` after it.

Three facts about QEMU's serial input were measured before the design was fixed (2026-11-23, QEMU
11, Homebrew's edk2, stub-free boots), and the rules above lean on them:

1. **The firmware leaves the PL011's FIFO enabled, and one byte still interrupts.** `UARTLCR_H`
   reads `0x70` (`FEN` set) and `UARTIFLS` `0x12` (receive trigger at half), yet a single byte
   raised the line at once — one notification, `UARTRIS = 0x30`, the receive-timeout bit clear — so
   QEMU raises RX on the first byte whatever the trigger level says. Three bytes written together
   arrived in one notification; 36 written together were drained in one, more than the 16-deep FIFO
   holds, because QEMU refills it as the driver empties it. TTY's loop does not depend on any of
   this.
2. **EOF on stdin is harmless.** With `< /dev/null` QEMU carries on and the boot is unchanged, which
   is why the feeder may exit once it has written instead of holding its stdout open.
3. **Bytes on stdin before the kernel starts never reach TTY.** Five bytes present from time zero
   were consumed by the firmware or Limine. A feeder that wrote at once, or after a short fixed
   delay, would feed the boot loader — so input for a test is always gated on a line from the log.

And five about the second console's `pipe` chardev (2026-11-24, QEMU 11.0.3, Homebrew's edk2, macOS
on Apple Silicon — one machine; the CI runner's answer is the branch's first run):

1. **QEMU starts with nobody on either FIFO**, and the boot is unchanged.
2. **A guest write with no reader on the host side completes**, with its transmit interrupt; the
   bytes sit in the pipe.
3. **The firmware writes to the port before the kernel starts**: 808 bytes, with the guest's line
   straight after them. And bytes written to `.in` while the firmware is running are lost, as on the
   serial console.
4. **Bytes written while the guest's one receive buffer is held are kept** and delivered when the
   driver posts it again; a 600-byte host write arrived as three used elements of 256, 256 and 88
   bytes.
5. **The pipe keeps an unread boot's bytes after QEMU has exited** — about 826 on macOS — which is
   what the feeder's drain is for.

Slice 6.6's reading, fed and in the musl flavour: the last required marker at 57.51% of a 600 s disk
log and 36.46% of the ramdisk one, against 54.91% for the merge base's disk boot on the same day.
Take the baseline that way — the merge base checked out **in the main checkout**, the same day. A
`git worktree` build silently packed the fallback `worker` in place of the C programs, and a figure
recorded by an earlier slice drifted eight points with no code change.

## The display and the QMP socket

Since slice 6.7 `tools/qemu-run.sh` gives **every** boot a display and a way to look at it — fed or
unfed, whatever the root backend, the reboot included. The runner's header and its display block
hold the detail; the rules:

- **One display device is unconditional, and `MINIXRS_FB=gpu|ramfb` chooses it** (slice 6.10, G12).
  CI and a boot somebody watches run one code path, a TTY with a framebuffer.
  - **`gpu`, the default**: `-device virtio-gpu-device,bus=virtio-mmio-bus.25,xres=800,yres=600`
    (`BUS_VGPU`), transport slot 25, PA `0xa003200`, **in the network card's page**, so both `vnet`
    and `vgpu` are devio. edk2 does not drive it (no GOP), so Limine reports no framebuffer and the
    kernel allocates the GPU surface at a fixed 800×600, pitch 3200, `r=16 g=8 b=0` —
    `GPU_SURFACE_*` in `kernel-shared::framebuffer`, chosen to be `ramfb`'s measured mode. **The
    geometry in the marker files is therefore a constant of this repository now**, not the
    firmware's; `xres`/`yres` only ask the device for a display of the same size. Until `vgpu`'s
    `SET_SCANOUT` a `screendump` is QEMU's 800×600 "display output is not active" placeholder
    (measured, 6.10 Task 0), which the screen check refuses. Three of CI's four boots are this one.
  - **`ramfb`**: `-device ramfb` **instead** — never both, since QMP `screendump` with no device
    named dumps the *first* graphic console on the command line, and the GPU ahead of `ramfb` dumped
    the placeholder (6.10 Task 2). The firmware sets the mode (800×600 at 32 bpp with Homebrew's
    edk2 under QEMU 11.0.3, measured at 6.7 Task 0), Limine reports it, the kernel prints `[fb] ok …
    usable=0`, TTY draws on it with no notify, `vgpu` prints `no device`, and `vnet`'s page holds
    one device again, so it is mapped (`[devmap] vnet` returns). Since pre-Phase-7 chunk 9 it is
    **CI's third boot** and has a marker pair of its own, `tests/qemu-boot.ramfb.*`: its log is
    checked with `check-boot-log.sh ramfb` — fed and typed like any full boot, `MINIXRS_FB=ramfb` on
    the boot command and `tools/screendump.sh` beside it unchanged (QMP `screendump` dumps `ramfb`
    when it is the only display). Its log fails `check-boot-log.sh gpu` by design, and a default
    boot's fails `ramfb`. It is the only way to put TTY on a firmware framebuffer, and so the only
    boot of 6.7's device mapping of the screen. (It does **not** run F5's carve: QEMU's memory map
    reports the framebuffer as its own kind, `usable=0` — see [`kernel.md`](./kernel.md).)
  - Anything else is refused, exit 64.
- **The no-display path is reached only by hand, with no runner switch** — the runner has no
  display-less mode any more: run QEMU from the command line the runner prints, minus the display
  device. The kernel prints `[fb] none`, `GET_FRAMEBUFFER` answers `ENOENT`, and TTY prints `fb none
  rc=-2` and is serial-only. All of those are forbidden markers, so such a boot fails
  `check-boot-log.sh` by design.
- **`MINIXRS_DISPLAY=none|window`** says whether anything *shows* the display. `none`, the default,
  passes `-display none`; the framebuffer is still there and still drawn on. `window` passes
  `-display cocoa,zoom-to-fit=on` (gtk where QEMU has no cocoa; no `-display` at all where it has
  neither), so the window scales the guest's 800×600 screen to the size it is dragged to — the guest
  draws the same pixels, and the serial console is still on stdio. Since slice 6.10 the window shows
  the GPU's scanout (QEMU's placeholder until the first `SET_SCANOUT`), and a `MINIXRS_FB=ramfb`
  window shows `ramfb`. Keys typed into the window go to the virtio keyboard
  ([The keyboard](#the-keyboard)). Any other value is refused, exit 64 — a misspelt `window` would
  otherwise be a healthy headless boot that looks like a broken display.
- **A QMP socket is unconditional too**: `-qmp unix:<socket>,server=on,wait=off`, at
  `target/qmp.sock`. QEMU listens and does not wait for a client, so a boot nobody connects to is
  unchanged. It is the only way in to a display nobody shows — and, with `send-key`, to a keyboard
  nobody sits at — and the screen check
  ([`testing-and-markers.md`](./testing-and-markers.md#the-screen-check)) is built on it. **QMP
  serves one client at a time**: whatever types keys and whatever takes dumps must be one sequence.
- **`MINIXRS_QMP=<socket>`** moves the socket — the `MINIXRS_HVC0` pattern, and for the same reason:
  two boots at once must not share one. `tools/screendump.sh` reads the same variable.
- **The socket path must be shorter than 104 bytes, and the runner refuses a longer one (exit 64)
  rather than leaving it to QEMU.** A unix socket's address holds 104 bytes on macOS including the
  terminator; the default path lives under the checkout, whose depth is nobody's choice; and QEMU's
  own message does not name the variable to change (measured, 6.7 Task 0). The limit is applied on
  Linux as well, where the address is a few bytes longer, so that a path which works in CI works on
  a laptop. A deep checkout or worktree is the usual way to hit it: set `MINIXRS_QMP` to something
  short.
- **A stale socket is removed just before QEMU starts; anything else at the path is refused (exit
  73).** QEMU unlinks its socket on a clean exit but not when it is killed, which is how every
  `timeout` boot ends, and it will not bind over one. The removal is as late as possible so that a
  run refused for another reason leaves an earlier boot's socket alone.
- **All four checks — the display mode, the display device, the path's length, what is at the path —
  run before the image is built**, so a refused boot costs nothing and starts nothing.

## The keyboard

Since slice 6.8 `tools/qemu-run.sh` attaches one `virtio-keyboard-device` to **every** boot — disk,
`rootless`, `nodisk`, the reboot, a hand-run one — so there is no keyboard-less machine to keep
working and CI runs the driver a window boot uses.

- **It is pinned to `virtio-mmio-bus.16`** (`BUS_VINPUT`): transport slot 16, the first slot of the
  third register page, PA `0xa002000`, INTID 64 — measured, not inferred (6.8 Task 0). The disk is
  bus 0 and the second console bus 8; the one-device-per-page rule that spaces them is H2's, in
  [the phase file](../plans/phase-6-virtio.md#h2-the-kernel-probes-the-virtio-mmio-slots-at-boot--amends-i4-and-i9).
- **Nothing has to type.** A boot nobody sends a key to brings the device up, prints its `virtio ok`
  line, and never hears from it.
- **Keys reach it through QEMU's input layer, which has two ways in**: QMP `send-key` on the socket
  above (`minixrs-fbcheck type <qmp-sock> <text>`, which is what `screendump.sh` uses), and the
  window of a `MINIXRS_DISPLAY=window` boot, where it is the machine's only keyboard. `-serial
  stdio` is a different path altogether — the PL011 — and is untouched.
- **Typing in a window boot.** `MINIXRS_DISPLAY=window cargo run -p minixrs-kernel --target
  aarch64-unknown-none --release` opens the console on the GPU's display; click into the window and
  type. Each key is echoed on the screen (and on the serial terminal behind it) and delivered to
  `read(0)`. Three things to expect. The first fourteen bytes typed after the serial probe has been
  fed go to the battery's proof child, which will print `kbd FAIL` unless they are its probe —
  correct on a hand-run boot; on an unfed one that child is still waiting for the serial probe, and
  typing prints `stdin FAIL`. **On a boot whose battery does not finish, echo stops after 256 unread
  bytes**: TTY echoes only what its input ring accepted, the ring holds 256, and once the proof
  child has exited nothing reads the console — `init` reads it (and throws away what it reads) only
  after it has reaped the battery, and an unfed boot's battery never exits, because its `/dev/hvc0`
  child is never answered. On a fed and typed boot the battery finishes, `init` parks in `read(0)`
  once PM answers that no child is left, and echo carries on for as long as the boot runs — without
  the demo stubs; a `boot-stubs` boot's `init` stays in `PM_WAIT` and echo stops at 256 there too
  ([init: PID 1](./servers-and-drivers.md#init-pid-1)). And the layout is US QWERTY with no
  auto-repeat, arrows or function keys. The window boot is proved by hand only — `send-key` enters
  at the same input layer a window's key events do, and that is as far as CI reaches.

## The network card

Since slice 6.9 `tools/qemu-run.sh` attaches one `virtio-net-device` to **every** boot — disk,
`rootless`, `nodisk`, the reboot, a hand-run one — for the keyboard's reason: there is no NIC-less
machine to keep working, and CI runs the driver every other boot does.

- **It is pinned to `virtio-mmio-bus.24`** (`BUS_VNET`): transport slot 24, the first slot of the
  fourth register page, PA `0xa003000`, INTID 72 — measured, not inferred (6.9 Task 0). With it all
  four pages that give a device a page of its own are taken, and since slice 6.10 the GPU shares
  this one, on bus 25: a page holding two present devices is mapped to nobody, so on the default
  machine the card is reached through `SYS_DEVIO` (`[virtio] slot=24 … access=devio`, no `[devmap]
  vnet`; see [`kernel.md`](./kernel.md#virtio-devices-and-the-dma-window)). A `MINIXRS_FB=ramfb`
  boot has no GPU, and the card is mapped again.
- **Its backend is slirp, restricted**: `-netdev user,id=net0,net=10.0.2.0/24,restrict=on,ipv6=off`.
  `restrict=on` keeps the guest off the host's network — slirp's own gateway answers and nothing
  else is reachable, so a boot is as hermetic with the card as without it. `net=` pins slirp's
  defaults, the guest at `10.0.2.15` and the gateway at `10.0.2.2`, which are the two addresses the
  driver's one ARP request carries. `ipv6=off` is there because slirp with IPv6 on sends one
  unsolicited Router Advertisement several minutes into a boot (about 438 s into a 600 s disk boot,
  measured at 6.9 Task 2), which put a timing-dependent second frame in the capture.
- **The MAC is fixed**, `mac=52:54:00:12:34:56`, so the driver's `virtio ok … mac=` line can be a
  required marker.
- **The firmware leaves the card alone**: no DHCP, no PXE or HTTP boot attempt, nothing on the wire,
  and the rest of the boot at the same log positions with the card as without (6.9 Task 0). No
  `bootindex` is needed.
- **It replaces a NIC nobody asked for.** With no network option on its command line QEMU gives `-M
  virt` a default `virtio-net-pci` on an unrestricted slirp; every boot before 6.9 carried one,
  unused and unseen. The card's `-netdev` removes it (`info network`, 6.9 Task 4).
- **Nothing has to drive it.** The driver sends its one frame by itself at boot and slirp answers
  it; there is no feeder or typist for the network.

**The capture.** `-object filter-dump,id=netdump,netdev=net0,file=<capture>` writes every frame
crossing the netdev, either way, to a classic pcap file (link type 1, Ethernet; measured, 6.9
Task 0) as it passes. It is the proof from **outside** the guest that the driver's frame left and
slirp's reply came back; how CI checks it is under [`ci.md`](./ci.md) and what it proves under
[The network capture](./testing-and-markers.md#the-network-capture).

- **`MINIXRS_NETDUMP=<file>`** moves it from its default, `target/net.pcap` — the `MINIXRS_HVC0` /
  `MINIXRS_QMP` pattern, and for their reason: two boots at once must not share one. A relative path
  is resolved in the runner's working directory — the repository root for a `cargo run` started
  there, as CI's are (checked at 6.9 Task 4).
- **An earlier boot's capture is removed just before QEMU starts; anything else at the path is
  refused (exit 73)** — a directory, a FIFO, a symlink even to a regular file — before the image is
  built, so a refused boot costs nothing. The removal is why a capture never holds two boots' frames
  and why every boot of a pair needs its own path.
- **Read it with the checker**, the same one CI runs:

  ```sh
  python3 -I tools/check-netdump.py target/net.pcap   # netdump: ok tx=1 rx=1
  python3 -I tools/check-netdump.py --self-test        # prove it still fails on a bad capture
  ```

  It prints one `netdump: ok tx=<n> rx=<n>` line and exits 0, or one `netdump: FAIL <half>: <why>`
  line — `tx:` no boot frame, `rx:` no reply after it, `capture:` a file it cannot read or that is
  not a classic Ethernet pcap — and exits 1; a bad command line is exit 2. `--mac` checks for
  another card's address.
- **Or read it by eye with `tcpdump -r <capture> -n -e`.** A healthy boot's capture on a dev machine
  with Homebrew's edk2 is exactly two frames, tens of microseconds apart (the disk boot of 6.9 Task
  5):

  ```text
  52:54:00:12:34:56 > ff:ff:ff:ff:ff:ff, ethertype ARP (0x0806), length 42: Request who-has 10.0.2.2 tell 10.0.2.15, length 28
  52:55:0a:00:02:02 > 52:54:00:12:34:56, ethertype ARP (0x0806), length 64: Reply 10.0.2.2 is-at 52:55:0a:00:02:02, length 50
  ```

  The reply is 64 bytes because slirp zero-pads its 42-byte answer; the driver's `rx ok len=64`
  counts the same padding. **On CI a healthy capture is four frames**: Debian's edk2 sends an MLD
  report and a neighbour solicitation (ethertype `0x86dd`) from the card's MAC a few seconds before
  the request, and the checker passes ([`ci.md`](./ci.md)). Any *other* extra frame, or a capture
  whose request does not come from the card's MAC, is the first thing to look at when the checker
  fails.

## Feature toggles and dependency claims

- The demo stubs A–D are gated behind a **`boot-stubs` cargo feature, off by default** since
  pre-Phase-7 chunk 6 (it was default-on until then; why is with the stubs boot's marker pair, under
  [Markers](./testing-and-markers.md#markers)). `--features boot-stubs` turns them on;
  `--no-default-features` is still accepted and changes nothing, both default lists being empty. The
  feature lives on **two** crates — the kernel (gates `arch::aarch64::userland`'s stub code) and PM
  (decides whether `mproc::seed` seeds the stubs' slots) — because those are the only two that
  install/seed stubs. `kernel/build.rs` reads `CARGO_FEATURE_BOOT_STUBS` to add `user_stub.S` to the
  assembly `sources` and to pass `--features boot-stubs` through to the *nested* PM build (the
  nested build has its own feature resolution, so the flag must be threaded through explicitly),
  keeping kernel and PM in lockstep. In PM the feature is read in one place — `seed` calls
  `seed_in(t, cfg!(feature = "boot-stubs"))` — so the seeding itself takes a runtime flag and PM's
  host tests cover both configurations whatever the crate was built with. The feature is
  deliberately **not** on `kernel-shared`: a shared-crate feature is enabled for every dependent
  (`minixrs-ipc`, `server-rt`) once any one asks for it — cargo **feature unification** — so it
  could not be kept off there. `NR_STUB_PROCS` therefore stays a constant `4`, and `FORK_POOL_BASE`
  (= 20 since slice 6.10's `vgpu` slot) is stable: a default boot leaves slots 16–19 **reserved and
  empty**, it does **not** renumber the fork pool, which is 44 slots (20–63) either way.
- The kernel's per-tick trace byte is gated behind a **`tick-trace` cargo feature, off by default**
  (pre-Phase-7 chunk 4). With it `clock::tick` writes the running process's first name byte (or `?`)
  to the UART on every tick that finds a process running — a visible trace of preemption for a
  hand-run debugging boot, and until that chunk an unconditional part of every boot. Add `--features
  tick-trace` to the build or `cargo run` command, or `--features boot-stubs,tick-trace` for a boot
  with the stubs on; the two 45 s stub-free boots that proved the gate held 382 letters inside
  `bigprog`'s runs of dots with the feature and none without. **No marker file, script or CI job
  sets it, and nothing expects its output:** the bytes land inside console lines, so a `tick-trace`
  log can miss `grep -F` console-line markers and **fails the screen check by design** — `fbcheck`
  passes over no byte
  ([`testing-and-markers.md`](./testing-and-markers.md#how-the-screen-is-placed-in-the-log)). Never
  verify anything against the marker files on such a boot.
- When a build without a feature still has it — a `--no-default-features` build that doesn't drop
  one, a shared crate's feature that is on though this crate never asked — suspect cargo **feature
  unification** — diagnose with `cargo tree -p <crate> --no-default-features -e features -i
  <shared-crate>` (the inverted tree shows *who* still activates it) or `cargo tree -p <crate> -f
  "{p} {f}"` (feature set per crate).
- Before accepting any "this adds a dependency/compile cost" claim — a review finding included —
  check it with `cargo tree -p minixrs-kernel -e build`, which prints the build-script graph.
- Adding a workspace crate: append it to `members` in the root `Cargo.toml`, use literal manifest
  fields plus `publish = false` for anything internal (`release.yml` publishes a hardcoded
  five-crate list — `minixrs-kernel-shared`, `minixrs-ipc`, `minixrs-server-rt`,
  `minixrs-driver-rt`, `minixrs` — and only those five inherit `[workspace.package]` and carry
  crates.io metadata), and, if its entry point is pure I/O with the testable logic in sibling
  modules, add its `main.rs` to `sonar.coverage.exclusions`.
- The C programs have three possible toolchains, in strict preference order: the minix.rs SDK at
  `$MINIXRS_SDK` → the in-tree musl sysroot → the `worker` ELF packed under every program's name.
  The choice is made once per build and applies to all of them. Never write inside `$MINIXRS_SDK`;
  all output this repo produces goes to `target/<name>/`. A usable SDK that fails to build **panics
  rather than demoting** to the next flavor.
- **Adding a C program is a directory and a table row** (pre-Phase-7 chunk 7): `userland/<name>/`
  holding its sources, a row in `kernel/build.rs`'s `C_PROGRAMS` (name and install path), and the
  install path as a `kernel_shared::rootfs` constant. Its sources are every `*.c` directly in the
  directory, sorted by file name; the directory is watched, so a new or edited `.c` or `.h` re-runs
  the build, and it is on the include path. Append the row — table order is manifest order, and a
  row put ahead of an older one renumbers that one's inodes and zones. A program the `worker`
  fallback can stand in for also needs its name in `worker`'s `ARGV0_NAMES` — six names since slice
  7.1: `worker`, `hello`, `fileio`, `args`, `spawn`, `fds` ([`kernel.md`](./kernel.md)). **A program
  the battery execs with arguments needs more than its name there**: `worker` refuses an `argc`
  above 1 under every name but the one it is told to expect a block under (`ARGV_NAME`, `fds`), so
  the fallback boot of a second such program prints `stack FAIL` until that is widened. **A row is
  not necessarily a rotation entry**: `spawn` is exec'd by the battery once, after the rotation,
  because it forks, and `fds` twice after it, as the judge of the battery's close-on-exec probe and
  as the descriptor proof ([the battery](./servers-and-drivers.md#the-battery)). How the two
  flavours build a row is in [the book](../../book/src/libc/overview.md#adding-a-c-program).
- **What is installed is the stripped copy.** Each flavour links `target/<name>/<name>` unstripped —
  the file for `llvm-nm` and `llvm-objdump` — and `build.rs` writes `target/<name>/<name>.stripped`
  with the pinned toolchain's `llvm-strip --strip-all`. The stripped bytes are what the brand gate
  reads, what is measured against `callnr::VFS_EXEC_MAX`, and what goes on the root filesystem, so a
  boot log's `len=` is the `.stripped` file's size. A program whose stripped file passes the ceiling
  **fails the build**, naming the constant; one whose memory image (a large `.bss`) passes the
  kernel's `MAX_IMAGE_BYTES` is still refused only at exec.
- The musl flavour links every C program with the one script `userland/c-program.ld`, which ends
  with `PROVIDE(_end = .)` after `.bss`: lld defines `_end` only for a link with no `SECTIONS`
  command, so the musl flavour fails with "undefined symbol: _end" without it. There was a script
  per program, kept identical by hand, until chunk 7.
- The SDK flavour compiles C programs hosted at `-O2`; the in-tree musl flavour is `-ffreestanding`.
  A hosted build may delete a `malloc`/`free` pair whose result is never used, so a probe must make
  the allocation observable (`void *volatile p`).

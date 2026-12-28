# Testing and markers

How to verify a server that cannot print, what the two kernel trace samplers do and do not catch,
the boot-marker-file contract, the screen check, and the mutation-testing discipline. See
[`build-and-boot.md`](./build-and-boot.md) for the boot commands themselves (how to produce and time
a log) — this file covers how to read one.

## Verifying server behaviour

User-space servers run at EL0 with no console access — they cannot print. Verify server behaviour
through kernel-side traces (`[pf]` from `do_page_fault`, `[ksys …]` from `do_vmctl`/`system`, `[ipc
N]` from `ipc::dispatch`), never server-side logging.

Trace sampling is asymmetric between the two: `[ipc N]` head-traces the first ~12 calls *plus* every
100th, but `[ksys N]` samples only every 100th (no head carve-out) — a server's first/rare kernel
call (e.g. a startup `SYS_GETINFO`) shows on `[ipc]`, not `[ksys]`.

Since slice 5.1 a server can also print through `SYS_DIAGCTL` via `server-rt::diag_print`; see
[`kernel.md`](./kernel.md) for the debug channel's kernel half. That is a channel for deliberate
diagnostics, not a replacement for the traces above — nothing routes a server's ordinary execution
through it.

The two `EFAULT` traces — `[efault] proc=… nr=… call=… va=…` and `[efault deliver] proc=… nr=… va=…`
— are **uncounted**, unlike the sampled `[ipc {n}]` form, which is what makes them stable boot
markers instead of ones that can fall out of a fixed-size sample window. The `do_ipc` one keys on
`result == EFAULT`, which is unambiguous because nothing else in the kernel produces that errno.
Keep that invariant in mind before changing `do_ipc`'s tracing — it's the thing that makes the
`[efault]` marker unambiguous.

## Trace forensics

The `[ipc]` modulo sampler almost never catches low-rate callers — a blocking SENDREC client (e.g. a
fork/wait loop) round-trips once per rotation, thousands of times rarer than a synchronous
kernel-call flood from a busier caller — and a server packed late in the MXBI archive boots after
that flood starts, so its SEF handshake never lands in `TRACE_HEAD` either.

**Zero sampled lines for such a caller is NOT evidence it's stuck.** Verify via its downstream
head-carved `[ksys …]` traces instead (e.g. `[ksys SYS_FORK]` is head-carved at 6 and `SYS_EXIT` at
7, so raise the head const temporarily to count real cycles), or add a temporary unconditional
`[DBG]` trace in `ipc::do_ipc` keyed on the caller nr — remove it before committing.

## Exit-status probes

A process that cannot print at all — not even through a driver, e.g. `worker`'s exec-frame validator
running before a console exists — reports its verdict through its own exit status. **Encode the
pass, never the absence of a failure.** `execstack::EXEC_STACK_PROBE_PASS` (`0x5A`) is the positive
sentinel a passing probe returns; status `0` prints `FAIL no-verdict` rather than being read as
success, because `0` is what a program that exits without having checked anything leaves behind.

**A death is not that case, and is named as a death** (pre-Phase-7 chunk 8). PM's one termination
path records the signal: a child a signal ended is reaped with the signal's number in the low seven
bits of its status and no exit code at all, so a frame bad enough to fault the probe — which lands
it in VM's SIGSEGV arm and prints no `!!! EL0 data abort` for the forbidden list to catch — reads
`exec stack FAIL killed sig=11`, not `no-verdict`. Read a status with
`kernel-shared::wstatus::decode` and never with a bare `(status >> 8) & 0xff`: the decode is strict
(`Exited(code)` only when nothing but the exit-code byte is set, `Signaled(sig)` only when nothing
but the low seven bits is, `Other` — printed whole, in hex — for anything else), and the bare shift
is what reads SIGSEGV's status, 11, as "exit code 0". Every parent that is not C uses it: `init`
(`battery FAIL killed sig=<n>`) and the battery (`rotation FAIL … killed sig=<n>`, `exec stack FAIL
killed sig=<n>`, `stdin FAIL killed sig=<n>`, `hvc0 FAIL killed sig=<n>`, `spawn FAIL killed
sig=<n>`). Each is a spelling of a family already forbidden, so none added a line to the forbidden
files. (Until chunk 8 PM's kill path left `0` in a killed child's status and woke no waiting parent,
and the sentinel was the only thing telling a death from a pass.)

Companion rule: key any reap-derived marker on the child's **pid**, not on "the first reap" —
`alloc_pid` never returns `0`, so `0` is the correct "not yet" sentinel, and pid-keying is what
stops an unrelated zombie (reaped first, by the same parent) from being mistaken for the probe's own
child.

## Markers

`tools/check-boot-log.sh <gpu|ramfb|reboot|stubs> <log>` greps a captured boot log against the
marker files (see [`build-and-boot.md`](./build-and-boot.md) for how to produce the log, which
machine a boot ran on, and how long to budget). Update those marker files in the same PR when trace
formats or the boot roster change, or the `qemu-smoke` CI job goes red. A full boot's kind is named
for its **machine** since pre-Phase-7 chunk 9: `gpu` is the boot that was called `disk` until then,
and `disk` and `ramdisk` are each refused by name.

There are five pairs of files — ten files, as from pre-Phase-7 chunk 6 (eight from slice 6.4 until
then), though not the same ten: chunk 9 deleted the ramdisk root's pair, folded the disk root's into
the common one and added a pair per machine — and the checker reads two pairs for a full boot, one
for the reboot, and one pair and two forbidden files for the stubs boot:

| Pair                                      | Checked for                                           | Holds                                                                                                                    |
| ----------------------------------------- | ----------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `tests/qemu-boot.expected` / `.forbidden` | every full boot; the `.forbidden` half, the stubs too | everything that must hold on either machine — the disk root included; forbids `bdev.root FAIL`, a boot with no root      |
| `tests/qemu-boot.gpu.*`                   | a `gpu` boot; the `.forbidden` half, the stubs too    | `[fb] gpu`, `vnet`'s and `vgpu`'s `access=devio`, `vgpu`'s bring-up; forbids `[devmap] vnet` and `[diag vgpu] no device` |
| `tests/qemu-boot.ramfb.*`                 | a `ramfb` boot                                        | `[fb] ok … usable=0`, `[devmap] vnet …`, `[diag vgpu] no device`; forbids `[fb] gpu`, `access=devio`, `vgpu`'s bring-up  |
| `tests/qemu-boot.reboot.*`                | the reboot only                                       | `persist gen=1` and the two lines saying the root is the disk's; forbids `persist gen=0`                                 |
| `tests/qemu-boot.stubs.*`                 | the stubs boot only                                   | the eleven lines only the demo stubs cause; forbids `[idle] wake ok`                                                     |

A **full boot** is the default build — the demo stubs off — fed and typed at. `init` (PID 1) prints
two of its lines, `minix.rs init: hello via VFS write` and `minix.rs init: battery ok`; every other
proof an ordinary user process makes is the battery's (`userland/battery`, which `init` forks and
execs) and begins `minix.rs battery: `.

- **There are two machines, and each full boot is checked as the one it is** (pre-Phase-7 chunk 9).
  The default machine's display is the virtio GPU; `MINIXRS_FB=ramfb` attaches the firmware's
  framebuffer instead, and then nothing shares the network card's register page. So the two differ
  in the display **and** in how `vnet` reaches its registers, and the nine lines that say so — seven
  required, two forbidden — left the common pair for `tests/qemu-boot.gpu.*`. The `ramfb` pair
  requires the two lines the `gpu` pair forbids, in full (`[devmap] vnet va=0x40001000 pa=0xa003000
  intid=72`, `[diag vgpu] no device`), the firmware's `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0
  usable=0` (not its `pa=`, which is the firmware's to choose) and `vnet`'s `[virtio]` line as it
  ends there; and it forbids `[fb] gpu`, `drv=vgpu`, `access=devio` and `vgpu`'s three success
  lines. **Each set fails the other machine's log**, which is the point: measured on 2026-12-25, a
  default-machine log fails `ramfb` on three missing and six forbidden lines, and a ramfb log fails
  `gpu` on seven missing and two forbidden (the same counts on 2026-12-27, with slice 7.1). The
  stubs boot is of the default machine and still reads the two forbidden lines, from the `gpu` file.
- **Every full boot has its root on the boot disk, and the common pair says so** (pre-Phase-7 chunk
  9). The device's bring-up, `[diag vblk] root ok …`, the flush, `bdev.ds ok name=vblk` and
  `bdev.minor ok` are required of every full boot, and the four lines of a boot with no disk root
  are forbidden: `[diag mfs] bdev.root FAIL`, `[diag vblk] no device`, `[diag vblk] root FAIL` and
  `bdev.minor absent`. **No root is a failure MFS names, not a fallback**: it mounts through `vblk`
  or not at all, and prints `bdev.root FAIL vblk=absent` (no `vblk` in DS) or `bdev.root FAIL vblk
  rc=<n>` (the driver's answer to MFS's probe, verbatim). Until chunk 9 these states were a healthy
  fallback to a ramdisk root that passed every filesystem marker — phase decision H5's silent
  fallback, which the forbidden lines `name=memory` and `bdev.root vblk` existed to close — and the
  lines were a per-backend pair, `tests/qemu-boot.disk.*`, beside a second one for a **checked
  ramdisk boot** (the same image without its root partition) that required three of them; that boot
  left CI, its pair was deleted, the disk pair was folded in, and then the fallback itself was
  removed. The stubs boot reads the common forbidden file, so it forbids the four as well.
- **A boot without a disk root has no checked boot and passes no marker set.** The disk with no root
  partition (`MINIXRS_ROOT=rootless`: `[diag vblk] root FAIL no root partition`, `bdev.root FAIL
  vblk rc=-6`) and the no-device state (`MINIXRS_ROOT=nodisk`: `[diag vblk] no device`, `bdev.root
  FAIL vblk=absent`) are reached by hand only. Neither mounts anything, so each log fails
  `check-boot-log.sh gpu` widely and by design — measured on 2026-12-25, fed and not typed: 63
  missing and 21 forbidden lines for `rootless`, 67 and 21 for `nodisk`. After MFS's one line come
  its `mount FAIL rc=-5` and a `FAIL` from each device probe, VFS's `fs.mount FAIL rc=-5`,
  `exec.stage FAIL setup mount` and `fs.deny FAIL setup mount`, and the battery's `FAIL` for every
  proof that opens or execs a file. The boot does not panic and does not spin: `init` and the
  battery are in the boot archive and run, and the battery reaches `kbd wait` as on any boot.
- **The kind argument is required, and there is no way to check the common pair alone.** The common
  files cannot tell one machine from the other, and a log checked as the wrong machine must fail:
  each machine's pair requires a line the other's forbids (the rule above).
- **The reboot is checked against its own pair and nothing else** — not the common pair, not a
  machine's. It is the second boot of the image a `gpu` boot wrote, and the write battery was
  designed against a fresh image: it creates files that must not exist, fills a file that ships
  empty, grows a directory that ships exactly full. What it does on its own leftovers is not
  defined, so a full check of a used image would judge behaviour nobody specified. The persistence
  probe therefore runs *before* the battery and the reboot is stopped soon after its line. Two
  consequences: `persist gen=0` is required of every full boot and forbidden on a reboot, so neither
  log can pass as the other; and the common forbidden list is not applied to a reboot, so a panic
  there is caught only by `persist gen=1` never appearing. ("The battery" in that sentence is the
  handful of write probes; the program that runs them and every other proof is `userland/battery`,
  and making *it* safe to run on its own leftovers was looked at in pre-Phase-7 chunk 6 and not done
  — 6.4's debt 4 in [`phase-6-virtio.md`](../plans/phase-6-virtio.md#open-debts-at-phase-6s-close).)
- **The stubs boot is checked against its own expected file, and against the common forbidden file
  and the `gpu` one with its own** (pre-Phase-7 chunk 6; the `gpu` file since chunk 9, whose two
  lines were common until then). It is the short boot of a kernel built with `--features
  boot-stubs`: disk root, unfed, untyped, not screen-checked (the command and where it goes in the
  order of the boots are in [`build-and-boot.md`](./build-and-boot.md), "THE STUBS BOOT"). **Why it
  exists:** the four demo stubs were in every boot until that chunk turned the feature off by
  default — stubs A, B and C never block, so a boot that has them never empties the run queue, and
  the default boot is required to idle (next rule). They are still the only exercise of the raw IPC
  primitives from a process with no runtime, of the kernel's `EFAULT` answers to a bad message
  pointer, and of a refused page fault ending in SIGSEGV, so one short boot keeps them.
  `tests/qemu-boot.stubs.expected` is the whole of what it must print — eleven lines: the four `[as]
  stub A`–`D` lines, stub D's `[pf]`, `SYS_KILL … sig=11` and `SYS_EXIT`, and stub A's four
  `[efault]` / `[efault deliver]` lines — and **the list was derived, not chosen**: it is exactly
  the lines of the old common expected file that a default boot does not print and a stubs-on boot
  does, moved, so none of them is in the common file any more. All eleven are printed while the
  servers are still in their prologues, which is why the boot can be short and why nothing in that
  file may depend on the battery. The common *expected* file is not applied: a short unfed boot
  never reaches most of it, and a stubs-on boot can never print `[idle] wake ok`, which
  `stubs.forbidden` forbids there — so a default boot's log fails `stubs` on eleven missing lines
  and one forbidden one, and a stubs log fails `disk`. The common *forbidden* file is applied whole:
  no panic and no `FAIL` line is more legitimate with the stubs on. **What it does not prove is
  anything the full boots prove** — a stubs-on boot that printed its eleven lines and then hung in
  `init` would pass; what a stubs-on *full* boot is still owed for is under
  [Prologue ordering](./servers-and-drivers.md#prologue-ordering).
- **`[idle] wake ok` is required of every full boot, and proves the idle path, not that the boot
  comes to rest** (pre-Phase-7 chunk 6; until then it was printed only by a hand-run `idle-probe`
  build, a feature that chunk deleted). The kernel prints it the first time the scheduler finds the
  run queue empty, waits in `wfi`, and picks a process after the interrupt — and that happens
  *early*, at the boot's first wait for a device interrupt with nothing else runnable: in the logs
  read for the marker file, during the servers' prologues on a disk boot and just after the battery
  forked its proof children on a ramdisk one. It needs no host help; an unfed boot and the reboot
  print it too. A boot that spun for ever from some later point would still pass. That the boot
  *ends* at rest is an observation recorded by hand — the IPC counter's rate after `minix.rs init:
  battery ok` — and no gate.
- **The full boots are fed and typed at, and exactly eight required lines need the host's help —
  four the feeder's, four the dumper's.** Slice 6.5 put five console lines in the common expected
  file — `[diag tty] rx on`, `[diag vfs] cons.notify ok`, `[diag vfs] cons.park`, `[diag vfs]
  cons.beside ok` and `minix.rs battery: stdin ok n=15` — and slice 6.6 added two for the second
  console, `[diag vfs] cons.other ok` and `minix.rs battery: hvc0 ok n=17`. The last of 6.5's and
  both of 6.6's print only when `tools/feed-console.sh` fed the boot, and so does pre-Phase-7 chunk
  6's `minix.rs battery: kbd wait`, which the battery prints once its `/dev/hvc0` child has been
  reaped and the `read(0)` child is the only child it has left. Slice 6.8 added three that print
  only when a key was pressed on the virtio keyboard — `[diag vinput] key ok code=42`, `[diag tty]
  kbd ok n=` and `minix.rs battery: kbd ok n=14` — and **those depend on the dumper, not the
  feeder**: `tools/screendump.sh` types the keys, over QMP, in the same sequence in which it takes
  its dumps (the command forms, and what each script waits for, are under
  [Fed boots](./build-and-boot.md#fed-boots)). Chunk 6 made `minix.rs init: battery ok` the dumper's
  fourth: the battery exits only after the `read(0)` child has read the typed line and been reaped.
  The other four of 6.5's and 6.6's depend on no input and every boot prints them: the receive masks
  were set, TTY's notify probe arrived at VFS, a read was parked, a file read was served beside it.
  (The battery's lines began `minix.rs init: ` until chunk 6 renamed them.) So read the missing set
  before anything else:
  - **all eight missing and nothing else** is a missing feeder — an unfed boot loses the dumper's
    four with the feeder's, because the dumper types nothing until it has seen `stdin ok` and `kbd
    wait`;
  - **the dumper's four missing and nothing else** is a missing dumper — the `read(0)` child printed
    `stdin ok` and stayed parked in its second read, and the battery behind it never exited.

  Neither is a regression, and each is the first thing to rule out. The same goes for the forbidden
  `stdin FAIL`, `hvc0 FAIL` and `kbd FAIL`: they describe a fed, typed boot, and a boot somebody
  typed at by hand prints one of them correctly. The **reboot and the stubs boot are neither fed nor
  typed at** and lose nothing by it — each is checked against its own expected file, which holds
  none of the twelve.
- **The eight come in a fixed order but for one pair — `cons.other ok`, `hvc0 ok n=17`, then `kbd
  wait` and `stdin ok n=15` in either order, then `[diag vinput] key ok`, `[diag tty] kbd ok`,
  `minix.rs battery: kbd ok n=14` and `minix.rs init: battery ok`** — and the first missing one
  names the cause. `kbd wait` and `stdin ok` are the feeder's clock against the guest's: where the
  rotation is over before the feeder has fed either console, `kbd wait` follows `hvc0 ok` at once
  and `stdin ok` comes seconds later (the disk boot read for the marker file); where the feeder is
  ahead, `stdin ok` is first. `kbd wait` missing with `hvc0 ok` and `stdin ok` both present is the
  battery still in its rotation, or a rotation that abandoned a round (it then withholds the line
  and has already printed `rotation FAIL … wait`). For the keyboard's three: `key ok` absent with
  the two after it is a key QEMU never delivered (no socket, no event buffer posted) or a broken
  interrupt path in `vinput`; `key ok` present and `[diag tty] kbd ok` absent is the driver's
  `NOTIFY` never sent or dropped by TTY (an unseeded waiter gives exactly this); both present and
  the battery's line absent is a key lost on the way or a TTY that stopped pulling before `EAGAIN`
  or did not wake VFS — the child is parked one byte short and **no `FAIL` line is printed**. `init:
  battery ok` missing with `kbd ok n=14` present and no `battery FAIL` line is a battery that did
  not exit — a `wait()` that never returned — or an `init` that was not woken for it. For the
  feeder's lines: the feeder feeds the second console first. Its first chunk makes `vcon` notify
  VFS, whose walk passes over the parked serial reader and gets an answer for the `/dev/hvc0` reader
  behind it — the `EFAULT` for that child's read into an unmapped buffer — and that is when VFS
  prints `cons.other ok`, a whole feeder gap ahead of the child's verdict. (The 6.6 spec and plan
  had `hvc0 ok` first; three fed stub-free boots and a fed full one all showed this order.) The
  serial console is fed only after `hvc0 ok` is in the log, so **a boot whose `vcon` is broken loses
  `stdin ok` as well** — a coupling the feeder states rather than hides. A missing `stdin ok` with
  `hvc0 ok` present is the serial path; `cons.other ok`, `hvc0 ok` and `stdin ok` all missing (and
  `kbd wait` with them, the feeder's fourth) is an unfed boot or the second console, and `cons.other
  ok` present with `hvc0 ok` missing points past the first chunk's walk — at the bytes the child
  then has to collect.
- **`hvc0 ok` proves the second console in both directions, and the order of a copy and a consume.**
  It cannot print unless the feeder's bytes arrived, and the feeder sends them only after reading
  the guest's own line off the host side of the chardev. The child's first read is into an unmapped
  address and must answer `EFAULT` having consumed nothing — it then has to read all 17 bytes. And
  the probe arrives in two chunks, so the second needs `vcon` to have re-posted its one receive
  buffer and re-armed its line after the first was drained.
- **`stdin ok` proves two interrupts, not one, and only because of how the boot is fed.** The feeder
  sends the probe in two chunks a few seconds apart ([Fed boots](./build-and-boot.md#fed-boots) has
  the why), so the line needs the receive interrupt, the drain, the notification, VFS's retry — and
  then TTY's **re-arm** of its line, without which the second chunk never interrupts. Fed in one
  write, the same line proves everything but the re-arm.
- **`cdev.short ok n=256` has carried a second proof since slice 6.5**, and `cons.notify ok` exists
  for the same one: a kernel rule about notifications and `SENDREC`, stated with its failure line in
  [`kernel.md`](./kernel.md#a-pending-notification-is-never-the-reply-to-a-sendrec). A `cdev.short
  FAIL rc=4096` is that rule broken, not a console-write bug.
- **The framebuffer console has seven lines, six of them common, and their numbers are a constant**
  (slice 6.7; slice 6.10 changed the first; pre-Phase-7 chunk 9 made the first per-machine). Three
  are required of a full boot — the kernel's own line for the screen, then `[devmap] tty fb
  va=0x100000000 pages=469` and `[diag tty] fb ok w=800 h=600 cols=100 rows=37` — and four are
  forbidden: `[fb] none`, `[fb] FAIL`, `[diag tty] fb none` and `[diag tty] fb FAIL`. The kernel's
  line is `[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469` on the default machine
  (`tests/qemu-boot.gpu.expected`) and `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0 usable=0`, the
  kernel accepting `ramfb`'s framebuffer, on a `MINIXRS_FB=ramfb` boot
  (`tests/qemu-boot.ramfb.expected`, which also forbids `[fb] gpu`). Until slice 6.10 the runner
  attached `ramfb` to every boot and the second was the common line; from 6.10 until chunk 9 the
  first was, and no marker file asked for the second. A boot without a screen is a failure whichever
  side reports it; the four are listed as forbidden lines, rather than left to `fb ok` going
  missing, because after any of them the console is serial-only and *every other marker still
  passes*. The geometry is the GPU surface's fixed mode (`GPU_SURFACE_*`, chosen to be `ramfb`'s
  measured one, so the two common lines hold on both machines — see
  [`build-and-boot.md`](./build-and-boot.md#the-display-and-the-qmp-socket)), so all three expected
  lines move only **together**, when that constant does — `w`/`h`/`pitch` in the first, `pages=`
  (`ceil(pitch * h / 4096)`) in both kernel lines, `w`/`h`/`cols`/`rows` in the third. Three moving
  at once is that; one moving alone is a bug. All three are serial evidence that TTY believed it had
  a screen and that its stores did not fault. That the pixels are right is not theirs to say — it is
  [the screen check](#the-screen-check)'s, which since 6.10 dumps the GPU's scanout. The reboot's
  pair holds none of the seven.
- **The GPU's lines are common too** (slice 6.10). Required: `[as] vgpu nr=15`, the probe's
  `[virtio] slot=25 pa=0xa003200 id=16 ver=2 drv=vgpu access=devio`, `[dma] vgpu va=0xc0000000
  pages=16` (required, as every virtio driver's `[dma]` line is — `vnet`'s too, since pre-Phase-7
  chunk 4), and the driver's `deny ok n=2`, `virtio ok features=0x100000000 q0=8 display=800x600`,
  `scanout ok res=1 w=800 h=600 fmt=B8G8R8X8` and `flush ok n=1`. `q0=` and `display=` were pinned
  on the real driver's first boot (QEMU 11.0.3's `QueueNumMax` 1024 clamped to 8; `GET_DISPLAY_INFO`
  800×600 for `xres`/`yres` 800×600); `fmt=` is in the line because the grey console makes a
  red/blue swap invisible to the screen check. Forbidden: `[diag vgpu] no device`, `no surface`,
  `surface FAIL`, `virtio FAIL`, `FAIL`, `deny FAIL`, `skip=no-module for=vgpu`, and `[diag tty] fb
  notify FAIL`. A refused devio access anywhere prints `devio FAIL` (forbidden, unprefixed so it
  catches any driver). `flush ok n=1` says one transfer-and-flush pair completed; that TTY's later
  notifications keep the display current is the screen check's to say, through `scrolled=yes`, which
  needs flushes long after bring-up.
- **The network card's seven lines are common, and need no host's help** (slice 6.9; the seventh
  since pre-Phase-7 chunk 4). The runner attaches the card to every boot, so the common expected
  file requires `[as] vnet nr=14`, the probe's `[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet
  access=devio` (since slice 6.10 the GPU shares the card's page, so the card is reached through
  `SYS_DEVIO`), the kernel's `[dma] vnet va=0xc0000000 pages=16`, and the driver's `virtio ok …
  mac=52:54:00:12:34:56`, `getinfo.deny ok n=2` (`n=1` until 6.10 added `GET_SCANOUT` to the
  battery), `tx ok len=42` and `rx ok len=64 type=0x0806 n=1`; the common forbidden file has `[diag
  vnet] virtio FAIL`, `no device`, `ds FAIL`, `getinfo.deny FAIL` and `tx FAIL`, and since 6.10
  `[devmap] vnet` — a mapping of the shared page — beside `[virtio] refuse`, the probe's refusal
  line that 6.10 deleted and forbids so a stale kernel is caught. `[dma] vnet` was printed from 6.9
  on and required by no file — the one driver's DMA line nothing asked for — until pre-Phase-7 chunk
  4 added it; like the other four drivers' it is asserted as a prefix that stops before the
  firmware-dependent `pa=`, and with the kernel's line suppressed for `vnet` the checker reported it
  `MISSING`. Nothing feeds or types the seven: the driver sends its one frame and slirp answers, on
  an unfed boot as on a full one. `rx ok`'s `len=64` is slirp's 42-byte reply zero-padded to 64
  bytes by slirp — a measurement of the backend, as the framebuffer's geometry is of the firmware.
  In every recorded boot `rx ok` prints **before** `tx ok`; the files test first occurrences, not
  order, so either order passes. The serial lines say what the driver saw; that the frames crossed
  the wire, and whose they were, is [the capture's](#the-network-capture) to say. The reboot's pair
  holds none of the seven.
- **The process lines are common, need no host's help, and all but one come after the rotation**
  (pre-Phase-7 chunk 8). Required, in the order a boot prints them: `minix.rs battery: pm.enosys ok`
  — the last line of the battery's prologue, before the rotation, PM answering a request it does not
  serve; then, after `rotation ok`, `spawn`'s own — the kernel's `[exec] argc=4 envc=1` and `args`'s
  `argc=4 argv[0]=args argv[1]=one argv[2]=two argv[3]=three env[0]=MINIXRS_PROOF=1` (the arguments
  and the environment arrived, seen from both sides), `spawn: ppid ok` and `spawn: exited status=4`
  (a wait by pid, and an exit status that is the child's `argc`), `spawn: wnohang ok` (a live child
  polled, answer 0), `spawn: killed sig=15` (a kill, then a status that names the signal), `spawn:
  denials ok n=5` (five refusals, printed by the image that asked to be replaced twice and was not)
  — and the battery's `spawn ok`. `ppid ok` is inferred, soundly: the child becomes `args` only
  after its `getppid()` check passed. **`spawn: wnohang ok` polls the spinning child, not the exec'd
  one**, because the exec'd one may already be dead and then the right answer is its pid — a race no
  marker can sit on. **`denials ok`'s `E2BIG` proves the C library's bound, not the kernel's**: the
  over-long argument is refused in the shim before `PM_EXEC` is sent. **The kernel's refusals of an
  argument block are `exec.deny`'s**: eleven of that line's nineteen probes are raw `PM_EXEC`s from
  the battery that name `worker` — an image that loads, because the block is judged after the image
  — with a bad block, each answered `EFAULT`, `EINVAL` or `E2BIG` by `do_exec` and `execstack`, and
  the last of them is one refusal sent 256 times, which a kernel that kept a refused exec's fresh
  address space cannot survive (255 ASIDs). The probes, and the one mutation among four that moved
  nothing (the range gate in front of the page walk), are in `tests/qemu-boot.expected` above the
  line. Forbidden: `minix.rs battery: pm.enosys FAIL`, `minix.rs battery: spawn FAIL`, `[diag pm]
  exit FAIL` (PM's line for a `SYS_EXIT` the kernel refused), and one family per step of `spawn` —
  `minix.rs spawn: fork FAIL`, `ppid FAIL`, `exec FAIL`, `exited FAIL`, `wnohang FAIL`, `kill FAIL`,
  `killed FAIL`, `denials FAIL`. `spawn` stops at its first failed step and exits with that step's
  number, which the battery prints, so one cause gives two forbidden lines. **These lines need the
  musl fork's process calls**, which `external/musl` has pinned since chunk 8's submodule bump:
  against a C library without them — the SDK's sysroot, until the tooling hand-off rebuilds it — the
  whole of `spawn` is `spawn: fork FAIL child=a errno=38` and `battery: spawn FAIL status=0xa00`,
  and the boot still reaches `init: battery ok`. In the worker-fallback flavour `battery: spawn ok`
  prints without `spawn` having run ([`ci.md`](./ci.md)).
- **The descriptor lines are common, need no host's help, and come after `spawn ok`** (slice 7.1).
  Required, in the order a boot prints them: the battery's six raw-IPC probes — `minix.rs battery:
  fd.inherit ok off=5` (**the slice's proof**: a forked child wrote through a descriptor its parent
  opened, and the parent's own offset moved), `fd.dup ok`, `fd.mode ok`, `fd.deny ok n=20`,
  `fd.cloexec ok` and `vfs.pm ok` — then `/bin/fds`'s eight (`minix.rs fds: inherit ok off=5`, `dup
  ok`, `dup2 ok`, `dup3 ok`, `dupfd ok`, `setfd ok`, `getfl ok`, `cloexec ok`) and the battery's
  `fds ok`. What each proves, the mutation each was shown to catch and the two that moved no marker
  are in `tests/qemu-boot.expected` above the lines. Rules:
  - **`minix.rs battery: fd.inherit ok off=5` and `minix.rs fds: inherit ok off=5` are two
    markers.** Neither is a substring of the other — the prefixes differ — so each has to be earned
    by its own process.
  - **`n=20` is formatted from the two probe tables' lengths**, three with the row full and
    seventeen with one hole (`n=19` until the review-fix round that took the `-1` target out of
    `VFS_DUP` and added the probe for it); a probe added or removed moves the digit, so recompute it
    from the tables.
  - **`[diag vfs] pm-exit freed=1` replaced `pm-exit reset closed=1`**, and it is a prefix of
    `freed=10` to `freed=16`, which the old line (a row held 8) was not. Left as it is: nothing in a
    boot exits holding ten files (the slice's ruling 8).
  - **Forbidden, nineteen lines:** PM's three — `[diag pm] vfs.exit FAIL`, `[diag pm] vfs.exec
    FAIL`, `[diag pm] exec.release FAIL` (`[diag pm] exec.vm FAIL` was already there) — the
    battery's seven (`fd.inherit FAIL`, `fd.dup FAIL`, `fd.mode FAIL`, `fd.deny FAIL`, `fd.cloexec
    FAIL`, `vfs.pm FAIL`, `fds FAIL`) and `fds`'s nine, one family per step and `minix.rs fds: check
    FAIL` for the judge. `fds` stops at its first failed step and exits with that step's number,
    which the battery prints, so one cause gives two forbidden lines, as with `spawn`.
  - **`fds`'s last seven lines and `battery: fds ok` need the musl fork's `dup`, `dup3` and
    `fcntl`**, which `external/musl` has pinned since the slice's submodule bump (the fork's
    `2fb2a93a`; observed green on 2026-12-27). Against the library before it, the whole of `fds` is
    `minix.rs fds: inherit ok off=5`, `minix.rs fds: dup FAIL dup rc=-1 errno=38` and `minix.rs
    battery: fds FAIL exit status=0x200` — eight `MISSING` and two `FORBIDDEN`, and nothing else
    moves (observed 2026-12-26: 315 of 325 passed). Against one with no `fork` either — the SDK's
    sysroot, until tooling rebuilds it — `fds` stops a step sooner: `minix.rs fds: inherit FAIL fork
    rc=-1 errno=38` and `status=0x100`, all eight of its lines missing (observed 2026-12-27). The
    six battery probes do not use the C library, `fd.cloexec` included: its judge asks with a
    zero-length `write`. In the worker-fallback flavour `fd.cloexec ok` and `fds ok` print having
    proved only an exec and a wait, and `fds`'s eight lines are missing (observed 2026-12-27;
    [`ci.md`](./ci.md#the-sdk-flavor-has-zero-ci-coverage), the bullet "Slice 7.1 moved all three
    rows").
- **A new marker goes in the common pair unless it exists because of one machine.** Everything the
  filesystem proves — mount, read, write, create/truncate, the hole probe, exec from the root — is
  common and therefore required on both. A marker moved into a per-machine file stops being required
  of the other machine, so that is a decision, not a tidy-up — and a line that is healthy on one
  machine and a failure on the other goes in **both** machines' files, required by one and forbidden
  by the other, as `[devmap] vnet` and `[diag vgpu] no device` are.
- **The forbidden `FAIL` lines are derived from source, and a new one carries its speaker's full
  prefix** (pre-Phase-7 chunk 4). `tools/derive-fail-markers.sh` reads every Rust and C source under
  `servers/`, `drivers/`, `fs/`, `userland/` and `kernel/src`, takes each string literal of live
  code in which `FAIL` stands as a word, cuts it at its first format field, and prefixes it the way
  its crate prints it: `[diag <name>] ` for a crate that speaks through `diag_fmt`/`diag_print` —
  the name followed from `kernel/build.rs` through `com.rs` to the boot table, not listed in the
  script — and nothing for `userland/*` and the kernel, whose literals are the line. The text up to
  and including `FAIL` is a *family*, and the script prints every family that no line of any
  `tests/qemu-boot*.forbidden` file is a substring of. Run on the tree before that chunk's marker
  edit it printed 29 (6.4's debt 6: one of `memory`'s, six of MFS's, six of PM's, nine of VFS's, six
  of init's, and `[diag tty] virtio FAIL`); all 29 are in the common forbidden file now, each under
  a comment naming its source. Four rules go with it:
  - **Re-derive after any edit to a forbidden file, and after adding a `FAIL` line to code: run
    `tools/derive-fail-markers.sh`; it must print nothing on stdout and exit 0.** Its one-line count
    goes to stderr. Exit 1 is something uncovered or underivable. `--all` prints every variant at
    every print site with its verdict and the files that cover it; `--self-test` builds a fixture
    tree and pins the exact output; `--root <dir>` reads another tree. It is a tool, not a gate —
    nothing in CI runs it, so a new unforbidden line lands unnoticed until somebody does.
  - **Write the line with its full prefix** — `[diag mfs] mount FAIL`, never `mount FAIL`. The bare
    text is a substring of `[diag vfs] fs.mount FAIL` as well, so it would fire on the other
    server's failure and the file would no longer say which server it forbids. The same collision
    hid a gap: `[diag vfs] grant.test FAIL` was forbidden and PM's line of the same text was not,
    and a sweep that compared the text without its prefix took PM's for covered.
  - **Which file is a reading, not a derivation.** A family goes in the common file unless a healthy
    boot of one machine prints it, and then it goes in the *other* machine's file only. No `FAIL`
    family is in a per-machine file today (`[diag vgpu] no device` is not a `FAIL` line); `[diag
    vblk] root FAIL`, which the checked ramdisk boot required one spelling of until pre-Phase-7
    chunk 9, is common now, and so is that chunk's `[diag mfs] bdev.root FAIL`. The script counts a
    family as covered when *any* forbidden file has it, so it cannot check the placement; the two
    full boots do.
  - **Its stated limits** (the script's header has them in full). It does not know whether a literal
    is ever printed: a `const`, a `Display` arm and a dead function all count, and a library's
    literals are attributed to every crate that links it — which is why `[diag tty] virtio FAIL` is
    forbidden although nothing in TTY calls `driver-rt`'s `adopt`. It does not see a line whose
    `FAIL` comes out of a format field, a line-building helper called from another file, a `mod
    tests;` kept in its own file outside `tests/`, or a library's library. A `.S` file holding
    `FAIL` is not parsed, and a fragment it cannot follow to a whole line is listed under "could not
    derive" rather than dropped. A variant that a marker only *continues* (the marker is longer than
    the variant) is reported as partially covered and does not fail the run.

A few properties of the checker matter when you're reading its output rather than just running it:

- **The marker files test first occurrences only**, never counts — keep expectations timing-robust,
  since CI's host and the local one run the boot at different speeds (the runner reaches the markers
  sooner, with a slower IPC counter — [`ci.md`](./ci.md)) and a marker that only ever appears once
  is the only kind that survives that difference.
- **It works on a partial log.** Once it reports PASS on a still-growing log, the verdict is final
  and the boot can be stopped — the 5.10b review round got all 97 markers well inside the 600 s
  budget. Only `qemu-smoke`'s exit-124 assertion needs the timeout to actually elapse. Copy the log
  aside before checking; the live file grows underneath the script.
- **Its PASS total counts expected AND forbidden lines** (5.11: 86 + 20 = 106), so a slice that adds
  N expected and M forbidden lines moves the total by N + M — don't be surprised when the total
  moves by more than the expected-marker count alone. The total is per boot kind, because each adds
  its own pair to the common one (6.4: 165 for each full boot, 7 for the reboot; 6.5 added six
  expected and three forbidden lines to the common pair, so 174 and still 7; 6.6 added nine expected
  and seven forbidden, so 190 and still 7; 6.7 added three expected and four forbidden, so 197 and
  still 7; 6.8 added nine expected and seven forbidden, so 213 and still 7; 6.9 added six expected
  and five forbidden, so 224 and still 7; 6.10 added seven expected and ten forbidden across three
  commits — 227 after `vnet` moved to devio (one expected, two forbidden), 233 after the `vgpu` slot
  and the surface (three and three), and 241 after the driver (three and five), still 7; pre-Phase-7
  chunk 4 added one expected line, `[dma] vnet`, and the 29 derived forbidden ones, so 271 and still
  7; pre-Phase-7 chunk 6 moved the eleven stub lines out of the common expected file into a pair of
  their own, turned five fork-cycle lines into seven, and added four expected lines — `[idle] wake
  ok`, `rotation ok rounds=3 n=12`, `kbd wait`, `init: battery ok` — and three forbidden ones —
  `minix.rs init: battery FAIL`, `minix.rs battery: rotation FAIL`, `minix.rs battery: end FAIL` —
  and — for a rotation that no longer overlapped its children and moved nothing — three slot lines,
  `child_nr=24`, `child_nr=25` and `SYS_EXEC target=26 name=fileio`, so 272 for each full boot,
  still 7 for the reboot, and **125** for the new stubs kind, which counts the common forbidden
  file; pre-Phase-7 chunk 7 added four expected lines for `args` — its slot line `SYS_EXEC target=27
  name=args`, `name=args src=grant entry=`, and the program's two — so **276** for each full boot,
  still 7 and still 125; pre-Phase-7 chunk 8 added nine expected lines — `pm.enosys ok`, the
  kernel's `[exec] argc=4 envc=1`, `args`'s four-argument line, `spawn`'s five and the battery's
  `spawn ok` — and eleven forbidden ones — `pm.enosys FAIL`, `[diag pm] exit FAIL`, `battery: spawn
  FAIL` and `spawn`'s eight families — so **296** for each full boot, still 7 for the reboot, and
  **136** for the stubs kind, which counts the common forbidden file — counted from the files as
  committed and observed on 2026-12-23: 159 + 124 common, 8 + 5 per backend, 3 + 4 for the reboot,
  11 + 1 for the stubs; pre-Phase-7 chunk 9 moved seven expected and two forbidden lines out of the
  common pair into the `gpu` pair and wrote the `ramfb` pair, four expected and six forbidden, so
  still **296** for a `gpu` boot and **297** for a `ramfb` one, still 7 and still 136; the same
  chunk then deleted the ramdisk pair and folded the disk pair into the common one, which moves no
  full boot's total and adds the disk root's five forbidden lines to the stubs kind, **141** —
  counted from the files and observed on 2026-12-25: 160 + 127 common, 7 + 2 `gpu`, 4 + 6 `ramfb`,
  3 + 4 for the reboot, 11 + 1 for the stubs; and the chunk's last three code tasks took three
  expected lines out of the common pair (`bdev.ds ok name=`, which `name=vblk ep=` subsumes, `[diag
  memory] ramdisk ok` and the kernel's `[ramdisk]` line) and three forbidden ones (`bdev.ds FAIL`,
  `name=memory` and `[diag memory] ramdisk FAIL`, none of which any code can print now), so **290**
  for a `gpu` boot, **291** for a `ramfb` one, still 7, and **138** for the stubs kind — 157 + 124
  common, the other four pairs unchanged; the Limine bump that followed added one common expected
  line, `[limine] base revision 6 el=1`, which this list did not record at the time, so 291, 292 and
  still 138; and slice 7.1 renamed one expected line and added fifteen — the battery's six, `fds`'s
  eight and `battery: fds ok` — and nineteen forbidden ones, so **325** for a `gpu` boot, **326**
  for a `ramfb` one, still 7, and **157** for the stubs kind — counted from the files as committed
  on 2026-12-26: 173 + 143 common, 7 + 2 `gpu`, 4 + 6 `ramfb`, 3 + 4 for the reboot, 11 + 1 for the
  stubs. All four were observed as passes on 2026-12-27, after the musl bump — 325, 326, 7 and 157 —
  the `gpu` total having first been seen as a failure, 315 of 325, the ten that waited for it; and
  slice 7.2 added six expected lines — the battery's five and `init: reaped status=0xa500` — and six
  forbidden ones — the five probes' `FAIL` families and `init: reaped status=0xa600` — so **337**
  for a `gpu` boot, **338** for a `ramfb` one, still 7, and **163** for the stubs kind — counted
  from the files as committed on 2026-12-27: 179 + 149 common, 7 + 2 `gpu`, 4 + 6 `ramfb`, 3 + 4 for
  the reboot, 11 + 1 for the stubs. All four were observed as passes that day, at the slice's
  definition of done — 337, 338, 7 and 163); count the marker files rather than quoting a number
  from a plan.
- **The fork-cycle markers name slots, and a long-lived child ahead of the rotation moves them.**
  PM's fork pool starts at 20 (since slice 6.10's `vgpu` slot). `init` forks once, into **slot 20**,
  and that child execs the battery; the battery's first forks are its two proof children, the
  `read(0)` child into slot 21 and the `/dev/hvc0` child into slot 22; and its rotation's first
  round forks `worker` into **slot 23**, `hello` into 24, `bigprog` into 25, `fileio` into 26 and
  `args` into 27 — all five before any is reaped, which is eight of the pool's 44 slots (20 to 63;
  twelve, 20 to 31, until slice 7.2 raised `NR_SERVED_PROCS`, which moved the pool's top and not its
  base, so no slot named here moved) held at the rotation's widest point. The common expected file
  asserts **eleven** lines of that order: six forks (`SYS_FORK parent=i nr=10 child_nr=20`, then
  `SYS_FORK parent=b nr=20 child_nr=` 21, 22, 23, 24 and 25), four execs (`SYS_EXEC target=20
  name=battery`, `target=23 name=worker`, `target=26 name=fileio` and `target=27 name=args`) and one
  exit (`SYS_EXIT … nr=23`). The last two forks and `fileio`'s exec are there for the round's shape
  — more slots held while the first worker holds 23 — and were added when a rotation that reaped
  each child before forking the next moved no other marker (chunk 6's mutation 4); `args`'s exec
  joined them with the program (pre-Phase-7 chunk 7). The order holds with the stubs and without
  them (their slots, 16–19, lie below the pool), and fed or unfed: an unfed child stays parked in
  its slot, and a fed one that has already exited is still a zombie holding it when the rotation
  first forks, because the battery's first `wait()` comes after the first round's five forks. **Only
  the first round's slots are fixed** — which is all a first-occurrence check needs: PM gives a fork
  the first free slot of the pool, so a later round's children land wherever the reaps before it
  left a hole (slot 22, once the `/dev/hvc0` child has been reaped). **`spawn`'s forks are after all
  of it and name nothing** (pre-Phase-7 chunk 8): the battery forks `/bin/spawn` once the last round
  has been reaped, and `spawn` forks its two children one at a time, so they take whichever slots
  are free — two at a time on top of the battery's three, five of the 44 — far past every trace
  head, and no marker names a slot of theirs. That is the reason `spawn` is a step after the
  rotation and not a `ROTATION` entry. **The descriptor proofs' forks (slice 7.1) come after `spawn`
  and name nothing either**: `fd.inherit`'s child, `fd.cloexec`'s, and `fds` with the one child it
  has alive at a time. **So do the identity proofs' (slice 7.2), which come last** and fork some
  fifty times, `proc.cap`'s chain holding every slot of the pool at once. Past the heads every
  hundredth call is traced, and — counted from the sources, not measured — a boot whose `proc.cap`
  counts **once** makes 73 forks, fewer exits, and 94 `SYS_PRIVCTL` calls (one a fork and one a
  successful exec): under a hundred of each, so no new `SYS_FORK`, `SYS_EXIT` or `SYS_PRIVCTL` line
  appears. **Every second count adds about 41 of each** (the retry is under Markers, below), so a
  boot with `attempt=2` passes the hundredth of all three and prints one sampled line more of each;
  no file asks for such a line or forbids one. **Each of the eleven has to be inside its trace's
  head** (`FORK_TRACE_HEAD` and `EXEC_TRACE_HEAD`, 6 each, and `EXIT_TRACE_HEAD`, 7 since chunk 7,
  in `kernel/src/system/do_{fork,exec,exit}.rs`; past the head only every 100th call is traced), and
  the margins differ:
  - **Forks: none.** Eight forks happen before the first round is reaped and the six asserted are
    the first six — the whole head. `fileio`'s and `args`'s are the seventh and eighth and untraced,
    which is why each one's slot is asserted by its exec. **A fork added before the first round** —
    a third proof child, a second fork in `init` — pushes `child_nr=25` out of the head and the line
    goes `MISSING`; raise `FORK_TRACE_HEAD` in the same change.
  - **Execs: none, since chunk 7.** Only successful execs count (the battery's refused ones never
    reach the counter): the battery's is the first and the first round's five are the next five —
    the whole head — in whatever order the round's children reach PM (worker, `hello`, `bigprog`,
    `fileio`, `args` in every log read). The four asserted are inside it on every boot, because no
    round forks before the one ahead of it is reaped. **A successful exec added before the first
    round's last** — a sixth `ROTATION` entry, a proof child that execs — pushes one of the round's
    out, and which one is the scheduler's choice; raise `EXEC_TRACE_HEAD` in the same change. **One
    exec is traced outside the head**: the first successful exec that carries an argument block, by
    `EXEC_ARGS_TRACE_HEAD` (1, chunk 8), wherever it falls in the count. That is `spawn`'s child
    becoming `/bin/args`, about the eighteenth exec of the boot — past the head and short of the
    hundredth — and its `[exec] argc=4 envc=1` line is the kernel's half of "the arguments arrived".
    The second head is counted only for execs with a block, so the legacy execs do not use it up; an
    exec with a block added *ahead of* `spawn`'s takes the line and changes its numbers. (Slice
    7.1's two execs with a block — the battery's `fds check …` and `fds`'s own — come after it.)
  - **The exit: one call on a default boot, none with the stubs on.** Nothing orders the first
    worker's exit: the round's other four and the `/dev/hvc0` child (on a host slow enough for the
    feeder to beat the rotation) can all exit before it, which makes it the sixth at worst — and the
    seventh on a stubs-on boot, behind stub D's, which is exactly the head. That worst case is an
    argument from construction and has not been seen: the exit is the second of the boot, behind
    `bigprog`'s, in every default-boot log read, and was the fourth of the one stubs-on full boot
    read for chunk 7 (2026-12-22), behind stub D's, the `/dev/hvc0` child's and `bigprog`'s. Chunk 7
    raised the head from 6 to 7 with `args`, a fourth child of the round that can exit ahead of the
    worker, which keeps both margins where chunk 6 left them. **A child that can exit before the
    first worker does** — a rotation entry, or any early-exiting child forked before the rotation —
    needs `EXIT_TRACE_HEAD` raised in the same change.

  **Recompute these lines from the fork order when a slice adds or removes a child that is forked
  before the first round or outlives it, or a boot slot; do not edit the digit, and check the head
  again.** 6.5 moved the worker 19 → 20, 6.6 moved it 20 → 21, 6.10's boot slot moved the pool and
  so the worker 21 → 22 (and the stubs' own lines, `[as] stub A nr=16` … and the `[efault]` and
  `SYS_KILL` lines that name them, by one), and pre-Phase-7 chunk 6 moved it 22 → 23 by putting the
  battery between `init` and everything else.
- **A proof child closes every descriptor it opened before it exits, and so does the battery.** VFS
  prints `[diag vfs] pm-exit freed=1` for any process whose exit drops the last reference to one
  open file (`pm-exit reset closed=1`, counting descriptors, until slice 7.1 — the percentages below
  were read under that name), and that line is `fileio`'s to earn by leaking one on purpose. 6.6's
  `/dev/hvc0` child first exited with its descriptor open: the line printed at 3.6% of a fed disk
  log instead of about 63% (positions in the stubs-on boot of that slice, whose rotation never
  ended), every check still passed, and `fileio`'s proof had become vacuous — satisfied minutes
  early by a different process. The child now closes the node on every path, pass or fail, before it
  prints its verdict, and a failed close is its own `hvc0 FAIL step=close`. Since pre-Phase-7 chunk
  6 the battery itself exits, so the rule binds it too: each of its probes closes what it opens, and
  VFS's emptying of its row frees nothing. Since slice 7.1 the rule has a second half: **a
  descriptor a child inherits is not the child's to count** — its exit drops a reference the parent
  still holds, frees nothing and prints nothing, which is why `fd.inherit`'s child may exit without
  closing. What prints the line is the *last* holder going, so a new proof that forks with a file
  open must make sure the parent outlives the child or closes first. Slice 7.2's `orphan` is the
  case where the parent cannot: its grandchild may still be running when the battery has closed its
  own copy, so the grandchild **closes the inherited descriptor before anything else** — a close
  prints nothing, whoever is last. `fd.cloexec`'s child, on its failure path only, exits with what
  it opened still open and does print a `freed=` line — beside the `FAIL` it has already printed.
  The general form: **a first-occurrence marker is owned by the first process that can print it**,
  so a new process that can print an existing marker's text has to be kept from doing so.
- **Slice 7.2's six lines, and what moves each.** Five from the battery's last five probes and one
  from `init`, all before `kbd wait`, none needing the feeder or the dumper. Each mutation below was
  observed on 2026-12-27, fed and not typed; the full record is above each line in
  `tests/qemu-boot.expected` and `.forbidden`.

  | Line                                   | Proves                                                                  | Mutation, and what moved                                                                                       |
  | -------------------------------------- | ----------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
  | `battery: orphan ok ppid=1`            | PM names a parent by pid and rewrites it at the parent's death          | `terminate` skips `orphan` → `orphan FAIL ppid=42`; `reaped status=0xa500` missing; `proc.cap FAIL slots=42 …` |
  | `init: reaped status=0xa500`           | the orphan's whole path: reparented, a zombie of init's, the wake, reap | init's `Reaped` arm prints nothing → this line missing, nothing else                                           |
  | `battery: orphan.zombie ok`            | only the arrangement: a process died with a zombie child                | none moves it; the two lines below judge what PM did                                                           |
  | `init: reaped status=0xa600` forbidden | PM did not hand the zombie to init                                      | `orphan_in` reparents the zombie → printed **on a typed boot only**; `proc.cap FAIL slots=43 …` on either      |
  | `battery: pid.fresh ok`                | a reaped pid is not the next fork's                                     | highest-plus-one restored → `pid.fresh FAIL reused got=19`                                                     |
  | `battery: vm.brk ok`                   | `brk` over a live mapping is `ENOMEM`, and inert                        | overlap test dropped → `vm.brk FAIL brk rc=0`                                                                  |
  | `battery: proc.cap ok slots=44`        | the pool is 44; no slot leaked; slots come back; every table reaches 63 | VM's `client_idx` bound at 32 → `proc.cap FAIL fork rc=-22 depth=9` and `FAIL link status=0xf100`              |

  Four rules ride on them. **`proc.cap top depth=<d> attempt=<n>` is not a marker and must stay
  unlike one**: `d` is 41 or 42 by the feeder's clock. **`init: reaped` is never asserted or
  forbidden without its status**: the bare prefix would forbid the required orphan and stub D's
  `reaped status=0xb`. **The battery's own exit codes are pinned by a `const` assertion there, and
  no other program's are**: the battery's pairwise distinct; slice 7.2's above every C program's
  (`0xa3`), so each of their statuses prints as exactly four hex digits and none is another's
  prefix; and none of them beginning with `b`, so none contains stub D's line. The C programs' side
  of that is a host test (`no_two_children_exit_alike` reads `fds.c`, `spawn.c`, and `args`'s
  `EXIT_ARGC_MAX` beside `spawn`'s `PROOF_ARGC`; it names every `#define` of the three sources as an
  exit code or not, and one it does not name fails it, so **a new or renamed `#define` there is
  added to the test's lists in the same change**) and, for `hello`, `fileio`, `bigprog` and
  `worker`, and for any code written as a literal, reading. No child of the boot but the two orphan
  probes' grandchildren exits `0xa5` or `0xa6`: `args` could only with an `argc` of 165 or 166, and
  the boot execs it with 1 and with 4 and its forker reaps it. A new child whose status `init` may
  print joins the battery's set; a new exit code in a C program is checked against it by hand.
  **`orphan.zombie FAIL` has never been observed**: no mutation run makes a zombie answer signal 0
  or refuses that probe's forks.
- **`proc.cap` waits for the one holder it can name, and takes a short count again for the window
  that leaves.** The count is `1 + p + depth`, and one process that is not the battery's child holds
  a slot: `orphan`'s grandchild, `init`'s child by then. The `orphan` probe does not end until
  `PM_KILL(its pid, 0)` answers `ESRCH`, so no *live* grandchild is there when the pool is counted,
  on any host and beside any load. `ESRCH` says dead, though, not reaped. PM reaps it in the same
  step as its exit whenever `init` is blocked in `PM_WAIT`, which is where `init` is but for the
  moments it spends printing another stray child's `reaped` line; died in one of those, the
  grandchild is a zombie in its slot until `init` waits again. For that window a count *short* of
  the pool is taken again, the poll included, up to `CAP_ATTEMPTS` (5) times. A slot a zombie of
  `init`'s holds comes back; a leaked slot never does, so a leak is short on every count and is
  reported after the fifth, with ` attempts=5` and the last count's figures. A count over the pool,
  a failed link and a refused step are final at once. Each count is some forty forks, waits and
  exits, every one a `SENDREC` that blocks its sender, so the retry cannot starve `init`. **What
  holds the wait is a pair of edited boots, not a marker** (2026-12-28): with the grandchild made to
  send 300 more `PM_GETPID`s before it exits, the boot counts once (`proc.cap top depth=41
  attempt=1`); with the battery's poll removed as well, three counts come out at `depth=40` before
  `init`'s `reaped` line and the fourth passes. On an unedited local boot the poll's removal moves
  nothing, the grandchild being long gone, and so does a middle process that hands over a pid nobody
  has; one that hands over its own pid is `orphan FAIL pid got=<pid>`. The window the retry is left
  for has not been produced. The general forms: **wait on the thing itself where it can be named — a
  retry is for what is left**; and **retry only the one outcome a not-yet-finished process can
  cause, and only where the defect gives that outcome every time.**
- **The short stubs boot does not require `minix.rs init: reaped status=0xb`**, though that boot
  prints it. It is PID 1's second line and came 21.9 s into a boot whose last required line comes 9
  s in, under CI's 90 s on a runner last read at four times local. It is held by a mutation run on
  that boot once (init's `Reaped` arm silenced: the line went missing), by the hand-run stubs-on
  full boot, and by the default boot's `reaped status=0xa500`. Restoring it means raising the stubs
  boot's timeout in `ci.yml` with it.
- **Never copy a count into a marker from a plan** — recompute it from the constant. 5.8's plan said
  `n=30` for what was actually a 31-byte `ROOTFS_MOTD`.
- **A marker must be able to fail on the thing it proves.** The script matches with `grep -F`, so a
  prefix is a substring: 6.2's planned `[devmap] vblk va=0x4000` also matched TTY's page at
  `0x40000000`, the exact off-by-one-page mapping it existed to catch. Assert the whole line when
  every field is deterministic. When one field varies by run, print the stable fields first — 6.2
  moved `pages=` ahead of the firmware-dependent `pa=` so that `pages=16` could be asserted. 6.7's
  two kernel lines were drafted with `pa=` in the middle and were reordered for the same reason:
  `[fb] ok … usable=0 pa=…` and `[devmap] tty fb va=… pages=469 pa=…` both end in `pa=`, which
  follows the firmware's memory map, and everything before it is asserted as one prefix; 6.10's
  `[fb] gpu … pages=469 pa=…` keeps the shape. The second line's text is `tty fb va=` and not `tty
  va=` so that TTY's UART line cannot satisfy it.
- **A marker's `n=` must not be a quantity that is legitimately zero, or that varies with timing.**
  `[diag tty] kbd ok n=` first counted the bytes its first pull *typed*, and read `n=0` on every
  boot whose first key is a Shift — which the probe `Minix.rs kbd!` makes all of them: a pull that
  holds only a modifier's press types nothing, and a healthy path was printing a count that looks
  like a failure (slice 6.8). It now counts what the pull carried, the bytes of key records, which
  is never zero — and is still 4, 8, 12 or 16 (all four have been seen, the last two on a loaded
  host) depending on how many key edges were queued when TTY got round to asking, so the marker file
  asserts the line **as a prefix, up to `n=`**. That is safe here only because the failure has
  another spelling (`[diag tty] kbd FAIL`, forbidden); the whole-line rule above still holds
  wherever every field is deterministic, as it is for the battery's `kbd ok n=14`.

## The screen check

The marker files read the serial log, and the serial log cannot say what is on the screen. Since
slice 6.7 that is checked separately, from the host: `tools/screendump.sh <qemu-log> <out.ppm>` runs
**beside** a fed full boot, takes QMP `screendump`s of the running guest, and has `minixrs-fbcheck`
(`tools/fbcheck`) decide whether each picture is the boot's console. Since slice 6.10 the picture is
the virtio GPU's scanout — what `vgpu` last flushed from the surface TTY draws on — not `ramfb`'s
memory, so a pass also proves TTY's notifications and `vgpu`'s flushes kept the display current; a
dump taken before the first `SET_SCANOUT` is QEMU's "display output is not active" placeholder,
which step 2 below refuses (one look used up, never a pass). Since slice 6.8 it also **types**: it
sends a line to the virtio keyboard and requires one dump that shows that line as TTY echoed it
([The typed look](#the-typed-look)). A pass is therefore two verdicts, **`typed=yes` and
`scrolled=yes`** — the typed row seen on the screen, and a console that has scrolled — and the
script exits 0 only with both. CI runs it beside both full boots and it blocks ([`ci.md`](./ci.md));
the reboot and the stubs boot are not screen-checked. Run it locally beside both full boots for any
slice that touches what TTY draws or echoes, the keyboard path, the kernel's framebuffer path, or
the runner's display or keyboard arguments — and for any slice at all that wants its full boots to
pass the marker files, since some required lines are the script's doing ([Markers](#markers)). The
command form is in the script's header, and the rule in full is the module documentation of
`tools/fbcheck/src/check.rs`, which this section follows and does not replace.

### What a pass proves

`fbcheck` applies three steps to a dump and the log of the boot it came from; the first that fails
is the verdict.

1. **Geometry.** The dump is exactly the `w=` × `h=` of the log's *last* `[diag tty] fb ok` line,
   and the grid the renderer library derives from that size is exactly that line's `cols=` ×
   `rows=`. The line must be complete and is read **exactly**: the kernel writes a `[diag …]` line
   whole, inside one kernel call, so nothing can land in it.
2. **Every cell is a glyph.** Each 8×16 cell decodes — all 128 pixels one of the two console
   colours, forming one printable character — and every pixel outside the grid is background. The
   decoded text, painted again by the same library, must reproduce the dump pixel for pixel.
3. **The text is the boot's, and it is where the boot put it.** At least 8 rows (`MIN_ROWS`) are
   non-blank, and **the screen, read top to bottom, is one unbroken stretch of the console stream
   after the last `[diag tty] fb ok` line, byte for byte**: every row where the row above it leaves
   off, a line ending where a row stops short of the last column, a line wrapping where it does not,
   and nothing between two rows but the blanks a screen cannot show and the line end.

Step 3 is what makes this more than the renderer agreeing with itself: the log was written by TTY's
UART sink, which shares nothing with the renderer but the bytes it was handed. A golden glyph drawn
by hand in `font`'s host tests covers what is left — a font read wrongly on both sides. Because the
rows are anchored to each other, **row order, a repeated row, a row cut short, a row shifted left
and a row left over from before a scroll are all seen**: each breaks the stretch. And because no
byte of the stream is passed over, so is **a character lost from a row** — inside it, at its start
or at its end, a letter as much as any other.

### How the screen is placed in the log

Not with `grep`. The serial line has two writers and the console is one of them; the other is the
kernel, whose trace lines can begin in the middle of a console line
([What the serial log really is](#what-the-serial-log-really-is)).

- **The console stream.** The log is cut at the `fb ok` line step 1 used — nothing before it was
  drawn by this TTY — and every kernel line is taken out of the rest: from a `[` followed by one or
  more of `a`–`z`, `_`, `.`, `-` and then a space or a `]` (`[ipc `, `[ksys `, `[diag tty]`,
  `[efault `), through the next `\n`. What is left is the console's bytes and nothing else.
- **The walk.** From the top row down to the last non-blank one, the stream must hold, in order and
  with nothing else between: the row's text (trailing blanks removed), byte for byte; then up to the
  row's width in blanks; then a line end — or, only if the row reached the last column, nothing,
  because the line wrapped and the next row carries straight on. A full row may be followed by
  either, since a line of exactly the screen's width followed by a newline takes one row.
- **"Nothing else between" is meant exactly.** A byte the screen does not show — a letter as much as
  a digit — inside a row's text, before its first byte, after its last, among its trailing blanks or
  between a line end's `\r` and `\n` refuses the screen, and so does a byte the screen shows and the
  stream lacks.
- **Two rows are special.** The last non-blank row needs only its text to be there: it may be the
  line still being written, and the log is read after the dump. The top row decides whether the
  screen has scrolled.

**No byte is passed over, and that is a deletion, not a setting.** Until pre-Phase-7 chunk 4 the
kernel wrote one byte per tick into the serial log — the first letter of the running process's name,
or `?` — and the walk allowed for it: up to 120 letters-or-`?` inside a row (`MAX_STRAY`), any
number between rows, and no cap at all for the one row named as typed. The byte is now printed only
by a kernel built with its `tick-trace` feature
([`build-and-boot.md`](./build-and-boot.md#feature-toggles-and-dependency-claims)), which no checked
boot uses, and the allowance was removed with it rather than set to zero: the cap, the typed row's
exemption, the `--was-typed` flag and the verdict's `stray=` and `worst=` fields are gone, so there
is no constant to raise. **A log made by a `tick-trace` kernel is expected to fail this check.**

### Scrolled, or not yet

A screen whose top row begins at the very start of the console stream has **not scrolled**: row 0 is
TTY's banner and everything since is on the screen in order. A screen that begins later in the
stream has **scrolled** — and must then be *full*, its last non-blank row being the last row or the
one above it; one that begins later and is not full is refused, because that is what a scroll that
cleared the screen instead of moving it looks like. The not-scrolled reading is tried first.

**Only a scrolled screen proves the scroll path**, and a pass that does not require one proves less
than it appears to. In the boot slice 6.7 was built on, the script's gate line appeared with 22 of
the screen's 37 rows written. Its first script took the first dump that passed, so CI never looked
at a scrolled screen, and a TTY whose scroll repainted *nothing* passed the check
([mutation 7](../plans/phase-6-virtio.md#slice-67-framebuffer-console)). `fbcheck --scrolled`
therefore reports a right-but-unscrolled screen as `early` — neither pass nor failure — and
`screendump.sh` always asks for it. Since pre-Phase-7 chunk 6 the screen has normally scrolled long
before the script's first look — the battery's prologue and its three rounds write some eight
hundred console rows ahead of the gate (measured on a musl disk boot, 2026-12-20) — and the
requirement stands all the same: a boot that wrote fewer rows than the screen holds before the gate
fails the check ([The script](#the-script-seven-stages-early-tries-and-the-ceiling)).

### What a pass does not prove

These are the checker's own list ("What step 3 does not see"). Know them before citing a passing
screen check as evidence.

- **The end of the last non-blank row.** It is matched as a prefix, so a last row cut short passes.
- **The head of a scrolled screen's top row.** It may begin anywhere in a line, so a top row that
  lost its first characters passes — and so does a **wrapped line that begins there** and lost
  characters anywhere along it, since the whole of it can be read as starting later.
- **Whether a full screen has really scrolled, when something precedes the console's first line.**
  The same freedom, read the other way: a full screen whose stream holds a byte before TTY's banner
  — a stray byte straight after the `fb ok` line, say — no longer begins at the start of the stream,
  so it is read as a later stretch and reported `scrolled=yes` when it has not scrolled. A screen
  that is not full is refused in that case, not passed.
- **A frozen screen.** A screen that stopped being drawn some time ago is still an unbroken stretch
  of the stream; nothing compares the screen's last row with the stream's end.
- **Console text that looks like a kernel line is falsely refused.** A console line holding `[word]`
  or `[word ` is taken out from there to its end, and the screen showing it is refused: a false
  *failure*, never a false pass. Nothing the boot prints to the console does. A program that does —
  a shell saying `[done]`, a harness printing `[ok]` — will fail this check, and the fix belongs in
  the checker's rule or the program's text, not in more tries.
- **Bytes the screen draws differently are falsely refused too.** A tab (a cursor move), an
  unprintable byte (`?`) and a `\r` not followed by `\n` (back to the start of the row) each make a
  screen the log does not hold as drawn. Nothing in the boot writes one to the console.
- **Nothing about colour beyond the two it draws.** Grey has three equal channels, so swapped
  channel shifts put the same pixels on the screen (mutation 5 moved nothing).
- **One instant, one screenful.**

**Lost letters are no longer on this list.** While the walk passed over tick bytes, a letter missing
from inside a row, or any number from its start or its end, could be read as a tick byte in the log
and the row passed; a line that ended in a blank followed by tick bytes was a false failure the rule
accepted. Both entries went with the allowance: a missing character of any kind now breaks the
stretch, wherever in the row it is — except in the two places the first two entries name.

### The typed look

Slice 6.8 gave the machine a keyboard, and a key pressed on it is supposed to become a byte from
`read(0)` **and** a character on the screen, because TTY echoes keyboard input. The serial log shows
the first half (the battery's `kbd ok n=14`) and cannot show the second: the echo reaches the UART a
character at a time, a scheduling round apart, and a kernel line can land between any two of them,
so no `grep` is sure to find the line. The screen is the only place it is sure to exist whole. So
`screendump.sh` types the battery's keyboard probe — `Minix.rs kbd!` and return, fourteen keys, one
QMP `send-key` each through `minixrs-fbcheck type` — and then asks for one dump with `--typed
'Minix.rs kbd!'`.

**What `typed=yes` proves.** Some row of the dump is that text **exactly**: from column 0, character
for character, with only blanks after it — read from the decoded cells alone, never from the log. A
row one letter short, one letter long, or at a column offset is not the row (`FAIL typed row not on
screen`). Since the dump must also pass the three steps above, the row is on the boot's own console,
in order, where its neighbours put it. Together with the battery's `kbd ok` — the same fourteen keys
arrived as the right fourteen bytes — that is the echo, end to end: device, driver, TTY's pull, the
keymap's Shift (the `M` and the `!`), the echo rule and the renderer.

**What it does not prove.** That the row was *echoed* rather than written by somebody else — only
its place in the stream, after the gate at which every process that could write is blocked, and the
fact that no process prints that text, say so. Anything about control keys, Backspace, Caps Lock or
Ctrl: the probe is letters, a period, a space, two shifted characters and Enter, and the rest of the
keymap is held by host tests. That echo *stops* when it should (a byte the full ring dropped is not
echoed) — no checked boot fills the ring. And nothing about a window: `send-key` enters QEMU at the
same input layer a window's key events do, and the window boot itself is a hand check.

**In the log the typed row is placed like any other.** Naming it with `--typed` asks one thing more
of the screen and changes nothing about placement: the row's bytes must be in the console stream
where the rows around it say, byte for byte. They get there differently — TTY echoes a typed line a
character each time it is scheduled after a key arrives, so kernel lines can stand between any two
of its characters — but kernel lines are taken out as they are everywhere, and what is left is the
row. So a look after the typed one needs no flag for it. Two more rows follow it — the child's `kbd
ok` and `init`'s `battery ok` — and then the boot is at rest, so the typed row stays on the screen
for as long as the boot lives. (It was not always so; the last paragraph of this section has what
the row used to need.)

**When it types: at a point the guest stays at until the keys arrive.** The row is clean only if the
cursor is at column 0 when the first key lands and nothing else writes to the console until the
dump. The script waits for two lines, **`minix.rs battery: stdin ok` and `minix.rs battery: kbd
wait`, in either order**, and types when it has seen both:

- `stdin ok` says the `read(0)` child has read the serial probe and is in its second read, the
  keyboard's. Before it, a key would land in the read that is waiting for the serial probe and print
  `stdin FAIL`.
- `kbd wait` says the battery's rotation is over, every child of it reaped, and the `read(0)` child
  is the only child the battery has left. The battery prints it and blocks in `wait()`.

From the later of the two onwards the battery is blocked in `wait()`, the child in `read(0)` and
`init` in its own `wait()` for the battery: **no process can write to the console until the child
has read a whole line from the keyboard** — that is, until the script has typed it. The later line
ended a row, so the cursor is at column 0. Either line alone is not enough: `kbd wait` says who is
left, not what that child is doing, and `stdin ok` says nothing about a rotation that may still be
writing. Which comes first is the feeder's clock against the guest's ([Markers](#markers) has the
two orders). Three consequences:

- **The silence is structural, not a stretch that has to be long enough.** It lasts until the keys
  arrive, on any host, at any speed, with the demo stubs on or off. So `screendump.sh` passes beside
  a default boot, where until pre-Phase-7 chunk 6 it failed.
- **A boot the script is not run beside stays at the gate.** Its keyboard line never completes, the
  battery never exits, and `init` never prints `battery ok`: the same is true of a boot whose `kbd
  wait` is withheld (the `read(0)` child reaped first, or a rotation that abandoned a round), where
  the script waits out its ceiling without typing.
- **There is no prompt**, and there cannot be one: nothing written at `stdin ok` stays adjacent to
  an echo that arrives later (the next rule).

A host test in `userland/battery` holds the script's copies of the two gate lines, the probe and the
verdict text to the battery's, and one in `userland/init` holds its copy of `init`'s `battery ok`.

**A host script's wall clock and the guest's progress are different clocks.** Never gate a host
action on one guest line and expect the guest's *next* line to wait for it. The first design typed
when `stdin ok` appeared, behind a prompt the proof child printed there. But `stdin ok` arrives on
the *feeder's* clock — its settles and gaps are wall-clock seconds — and the prologue runs on the
*guest's*: on the machine it was measured on `stdin ok` came 2.6 s after `persist gen=0` with 40 s
of silence behind it, and slowed tenfold it came *before* `fs.fd ok`, `open.deny ok` and the three
`dev.*` lines, which then printed through the typing (slice 6.8, K15.5). A gate has to be a line the
guest prints itself, at a point the guest then stays at for longer than the host action takes on any
host.

**And a gate that is only long enough on one configuration is a debt.** Slice 6.8's second design
met that rule by measurement: it typed after `fs.hole ok`, the last line before the leak battery,
which began 59 to 76 s of silence — but only under stub C's kernel-call flood. Without the stubs the
prologue was over in a fraction of a second, the rotation's programs wrote straight through the
typing, and the script failed at its typed stage; and a console line added between `fs.hole ok` and
`fs.leak ok` would have broken the row with the stubs on. That was 6.8's debt 7, paid in pre-Phase-7
chunk 6 by the gate above: prefer a point at which the guest is *blocked on the host's action* to
one where it is merely busy for a measured while.

**The pace: 100 ms held, 400 ms apart — a key every half second — with one bound, a lower one.**
`vinput` posts eight event buffers, a key edge takes two (four with Shift), and QEMU drops,
silently, an event that finds none free. With the stubs on the driver is serviced once per 50 ms
scheduling round, so no round may hold more than eight buffers' worth of edges: a key every 49 ms
lost nothing in 90 keys, every 38 ms lost keys — and the floor moves with the host, since the round
is guest time and QEMU delivers keys on the host's clock: on a QEMU throttled tenfold even a key
every 200 ms (100/100) lost some. Half a second is ten times the slowest period that lost nothing
locally. **A pace that is too fast does not print a `FAIL`**: the proof child comes up short and
stays parked, `minix.rs battery: kbd ok` never appears, and the script gives up
`SCREENDUMP_KBD_WAIT` (60) seconds after it typed. A missing `kbd ok` with `key ok` and `[diag tty]
kbd ok` present, on a slow or loaded host, is this before it is a bug. Slower is safe, and since
pre-Phase-7 chunk 6 without a limit from the console: nothing else can write between the first key
and the child's `kbd ok` however long the keys take, so a slower pace is bounded only by the
script's ceiling. (Until then fourteen keys had to fit the quiet stretch; a key every 1.7 s, 24 s in
all, still passed.) Those figures are the stubs-on boot's, where the driver waits a whole scheduling
round; the script's header records no measurement of the floor on a default boot, and the pace was
left where the stubs-on one put it.

**A proof that passes only inside a two-sided timing window measured on one machine is not a CI
gate: remove a bound rather than tune between two.** This is history now, kept for the rule. As
first built the typed row had an upper bound on its pace as well as the lower one: the kernel wrote
a byte per tick into the serial log, the echoed row gathered those bytes between its characters for
as long as the typist took, and the placement step allowed only 120 of them inside a row — so slow
typing failed too. The pace that passed was 35 ms held and 35 ms apart, about 1.6 times from the
wall on each side on one machine, with CI's runner known to be slower. That was refused. The fix was
not a better number but one bound fewer: the typed row was exempted from the cap (slice 6.8, K13;
415 tick bytes were measured inside the thirteen-character row at the script's pace), and a second
flag, `--was-typed`, carried the exemption to the later looks, after which the pace could be set ten
times clear of the bound that was left. Pre-Phase-7 chunk 4 then removed the cause: with the
per-tick byte out of the default boot, the cap, the exemption and `--was-typed` were all deleted,
and the only bound on the pace is the lower one above.

### The script: seven stages, early, tries, and the ceiling

`screendump.sh` is one sequence on the one QMP socket; its header is the authority, and this is the
outline.

1. **Builds the checker** (`MINIXRS_FBCHECK=<binary>` skips it; CI prebuilds).
2. **Waits for `minix.rs battery: stdin ok`** — the last line the feeder causes, so that nothing the
   script does to the guest can disturb the feeder's timed exchanges — seen on two consecutive polls
   for the feeder's stale-log reason.
3. **Waits for `minix.rs battery: kbd wait`**, the line after which the guest waits for the keys
   ([The typed look](#the-typed-look)). One look is enough here and in stage 5: stage 2 has already
   seen this boot's own `stdin ok` twice.
4. **Types the probe, once**, with `minixrs-fbcheck type --hold-ms 100 --gap-ms 400`. A `type` that
   fails is fatal; there is no second attempt, since half a line typed twice is not the probe.
5. **Waits for `minix.rs battery: kbd ok`**, at most `SCREENDUMP_KBD_WAIT` (60) seconds; `kbd FAIL`
   instead is fatal at once.
6. **The typed look, at once**: `dump-and-check --scrolled --typed 'Minix.rs kbd!'`. Normally it
   answers `fbcheck: ok … scrolled=yes typed=yes` — the screen scrolled long before the gate, so one
   dump carries both verdicts and **the script exits 0 here, without a stage 7**. `fbcheck: early …
   (not scrolled yet) typed=yes` is the typed verdict alone, and stage 7 then has to find a scrolled
   screen. Either way the dump is kept as `<out>.typed.ppm`. Anything else uses up one of
   `SCREENDUMP_TYPED_TRIES` (3), a second apart.
7. **Only if stage 6's screen had not scrolled: looks** with `dump-and-check --scrolled` — no
   `--typed` now — until a scrolled screen passes or the boot comes to rest. It waits for `minix.rs
   init: battery ok` (at most one `SCREENDUMP_GAP`, 10 s, before each look); once that line is in
   the log nothing writes to the console again, so **a screen found right but unscrolled on two
   looks a second apart fails at once**: fewer rows were written before the gate than the screen
   holds, and the scroll path went unexercised. Only a boot whose `init` never prints the line keeps
   this stage looking, every `SCREENDUMP_GAP`, until the ceiling.

**Every look pauses the guest**: `stop`, `screendump`, `cont` — `cont` always — and the log is read
only *after* the dump, since TTY writes the UART before it draws. The guest is not stopped while the
script types. In stage 7 three things can come back:

| Line                                         | Exit | What the script does                                               |
| -------------------------------------------- | ---: | ------------------------------------------------------------------ |
| `fbcheck: ok <fields> scrolled=yes`          |    0 | the first one wins: prints it and exits 0                          |
| `fbcheck: early <fields> (not scrolled yet)` |    2 | looks again; **does not use up a try**                             |
| `fbcheck: FAIL <reason>`                     |    1 | uses up one of `SCREENDUMP_TRIES` (10); exits 1 when they are gone |

An `early` line is printed once per change in the number of rows on the screen, not once per look. A
verdict file normally holds one look — `ok … scrolled=yes typed=yes` — and the script's last line,
`screendump: PASS …`, which names both verdicts; a boot whose screen had not scrolled at the gate
holds the typed look's `early … typed=yes` and then stage 7's lines. The tries exist because a dump
can catch a glyph half-painted or a scroll half-repainted — the guest is stopped between two pixel
stores — and the next look is of a different instant. Few are needed in stage 6: after the typed row
only `kbd ok` and `battery ok` are still to be painted. The consequence to keep in mind: **a defect
that shows on only some dumps is forgiven by design**, up to nine times in stage 7 and twice in
stage 6. A screen that is wrong fails every try, each with its reason on stderr, so read all of
them.

`SCREENDUMP_CEILING` (1300 s) covers **the whole script**, from its start: it exits 1 in stage 2 or
3 because the line never came, or in stage 7 because `init` never said `battery ok` and the screen
never scrolled or never stopped failing. It is looked at between looks, so the script can outlast it
by one look and one gap. Because both its gates are fed lines, **the script is for fed boots only**
— stubs on or off. Used by hand, `fbcheck`'s own exit statuses are 0 (passed, dumped, or typed), 1
(failed), 2 (`early`, with `--scrolled` only) and 64 (usage); without `--scrolled` an unscrolled
screen that is right is `ok … scrolled=no`, exit 0.

### Reading the verdict

`<fields>` is `<w>x<h> <cols>x<rows> rows=<n> wraps=<n>`: the geometry, the non-blank rows, and the
rows that reached the last column and whose line carried straight on below. With `--typed` the `ok`
and `early` lines end ` typed=yes`. (Until pre-Phase-7 chunk 4 two more fields followed `wraps=`,
`stray=<n>` and `worst=<n>`, counting the tick bytes the walk had passed over.) The `FAIL` reasons
of step 3 say which way the stretch broke:

- `screen row N is not in the serial log's console text: "<text>"` — the row's text, byte for byte,
  is nowhere in the stream. A row with one character wrong, missing or extra reads this way, and so
  does a row of a `tick-trace` kernel's log that a tick byte landed in;
- `screen row N is in the serial log's console text, but not where the screen has it` — it does not
  follow the row above (shifted, repeated, out of order, or left over from before a scroll);
- `screen row N stops where the serial log's console text goes on` — cut short, or the row below is
  not its continuation;
- `the screen does not begin with the console's first line, yet it is not full` — a later stretch on
  a screen not written down to its last rows;
- `only N non-blank rows on the screen; at least 8 are needed`;
- `typed row not on screen: "<row>" (the screen is otherwise right: <fields> scrolled=yes|no)` —
  with `--typed` only: the console is the boot's and no row of it is the text exactly. Something
  wrote into the row, the echo is off, or the row has already scrolled away. Note that this line
  contains the text `scrolled=yes`, so a `grep` for the pass has to anchor on `fbcheck: ok`.

A typed row that is on the screen and not in the log has no reason of its own any more: it fails as
any row does, with one of the first three.

After the script ends `<out.ppm>` is the last dump taken, and `<out>.typed.ppm` (`<out.ppm>` less
its `.ppm`) is the typed look's.

### What the serial log really is

Measured on fed boots in slice 6.7, when the demo stubs were on in every boot — 54 MB of log for a
600 s disk boot, of which some 60 KB is the console's — and worth knowing for anything that reads
console lines out of a serial log, not only for this check. (A default boot's log is far smaller
since pre-Phase-7 chunk 6 — 917 lines in the disk boot read for the marker file — because nothing
floods the kernel-call trace and the boot comes to rest; the two writers and how they interleave are
unchanged.)

- **The serial line has two writers**: TTY, writing the console's bytes, and the kernel, writing
  whole lines.
- **The kernel's trace lines are written whole, but they begin in the middle of console lines**,
  which carry on after them: `…-----[ksys 1412800] caller=17 call=0 result=0\r\n-----…`. About a
  million kernel lines in that boot. Nothing lands inside a kernel line.
- **There is no third writer in a default boot.** When those figures were taken the kernel also
  wrote one byte per 10 ms of guest time while a process ran — the first byte of its name, or `?` —
  singly inside console lines (`minix.rs initt: dev.null ok`) and thousands at a time between them;
  one landed inside roughly one console line in a thousand (the figures are in
  [the 6.7 spec](../superpowers/specs/2026-11-26-framebuffer-console-design.md#7-corrections-found-in-implementation)).
  Since pre-Phase-7 chunk 4 that byte is compiled only into a kernel built with `tick-trace`
  (`kernel/src/clock.rs`); a default build prints none.

`check-boot-log.sh` matches with `grep -F` and allows for nothing, so a marker that is a *console*
line — the `minix.rs …` family — is still exposed in a way a kernel-printed `[diag …]` line is not:
TTY's EL0 stores can be preempted part-way through a line, and a kernel line written then lands
inside the marker's text and splits it. That exposure is what is left; the tick byte's share of it
is gone. How often a kernel line splits a marker has not been measured — 6.7's rate was the tick
byte's — and it is why the console-line markers are short substrings, which chunk 4 deliberately
left as they were. If one console-line marker is missing with its neighbours present, grep the log
for its two halves before believing it.

## The network capture

Every boot leaves a pcap of what crossed the network card — QEMU's `filter-dump` on the card's
netdev, `target/net.pcap` unless `MINIXRS_NETDUMP` moves it (the command forms and how to read one
are under [The network card](./build-and-boot.md#the-network-card)). `tools/check-netdump.py` checks
it, and CI runs it on both full boots' captures, blocking ([`ci.md`](./ci.md)). It is the half of
the network proof the serial log cannot give, because it is taken outside the guest.

### What a pass proves

`netdump: ok tx=<n> rx=<n>` needs two frames, in this order:

1. **The boot frame, byte for byte**: from `52:54:00:12:34:56` to `ff:ff:ff:ff:ff:ff`, ethertype
   `0x0806`, an ARP request with the card's MAC as sender, "who has `10.0.2.2`, tell `10.0.2.15`".
   Its first 42 bytes must equal a frame the script writes out by hand, and it may be padded to 60
   bytes but no further. So the driver built the right bytes, put them behind a header the device
   understood, and the device sent them — the frame **left**.
2. **After it, slirp's reply**: to the card's MAC, ethertype `0x0806`, opcode 2, sender `10.0.2.2`,
   target `10.0.2.15`. The host **answered the card's address**, and the answer was handed to the
   device.

Beside the driver's `rx ok … type=0x0806 n=1`, that is the round trip: out through the device, back
through the device, and seen by the driver. `tx=` counts boot frames and `rx=` every frame to the
MAC anywhere in the capture, so `rx=` may differ from the driver's `n=`. The pass condition is
exactly one boot frame — the driver sends it once and never again (N5), so a second one fails `tx:`
— and a reply after it; `rx=` is reported, not judged.

### What a pass does not prove, and what only it proves

- **`rx ok` does not say the reply was for this card.** The device delivers every frame — no control
  queue is negotiated, so nothing filters — and `decode_rx` reads the length and the ethertype,
  never the destination. 6.9's mutation 5 zeroed the boot frame's source: slirp answered
  `00:00:00:00:00:00`, the device delivered it, and `rx ok len=64 type=0x0806 n=1` printed as on a
  healthy boot. Only the capture check failed (`netdump: FAIL tx: no boot frame`). **The capture is
  what pins the source.**
- **A frame built right and posted wrong is the capture's alone too.** Mutation 6 left the 12-byte
  header out of the transmit buffer at the call site: `tx ok len=42` still printed, every host test
  passed (the test holds `boot_frame`, not the write in `main.rs`), and the device sent a shifted,
  junk 802.3 frame that drew no reply. The capture check failed and `rx ok` went missing.
- **The capture says nothing about the driver's receive path.** With no receive buffer posted
  (mutation 1) the capture still held the reply and the check passed: the device dropped the frame,
  not slirp. That half is `rx ok`'s.
- **It does not compare its frame with the driver's.** The script's hand-written frame and the one
  `frames.rs`'s host test checks `boot_frame` against are two copies, and no test holds them equal;
  changing one fails nothing on the other's side.
- **The reboot's capture is not checked, and neither is the stubs boot's**: nothing requires the
  driver of a boot that is stopped early to have run — though the reboots' captures recorded in 6.9
  held the same two frames, and CI's hold the same four as its full boots ([`ci.md`](./ci.md)).

### Reading the verdict

One line and an exit status: `netdump: ok …` and 0, or `netdump: FAIL <half>: <why>` and 1, where
`<half>` names what is wrong — `tx:` no boot frame (with how many frames the capture held) or more
than one, `rx:` no reply after it, `capture:` a missing, unreadable, truncated or non-Ethernet file.
A bad command line is exit 2. `--self-test` builds 19 captures in memory, plus one check of the
frame builder against the script's own hand-written bytes, and requires each wrong one to fail **for
its own reason** — it checks the `FAIL` line's half, not just the exit status — so a check that
fails for the wrong reason fails the self-test.

## A starved boot is not a regression

A boot on a loaded host fails markers that are not broken, and the failure mimics a real regression
in an unrelated subsystem. In the user-VA-map slice alone that produced three wrong conclusions —
"the budget must rise to 1800 s", "the filesystem write path hangs", and "the line I just added
broke the boot". Every one of them was host contention.

The discriminator costs one command. The IPC counter is the throughput proxy: QEMU under TCG
advances guest time at whatever share of the host it gets, so a starved run simply does less work in
the same wall-clock budget.

```bash
grep -ao '\[ipc [0-9]*' <log> | tail -1     # final IPC counter, the throughput proxy
uptime; ps -eo pcpu,comm -r | head -5       # what was competing for the machine
```

**The counter is a throughput proxy only for a boot that never rests, which since pre-Phase-7 chunk
6 means a stubs-on boot.** There stub C's kernel-call flood runs for the whole budget, so the final
counter measures how much guest time the host gave: a clean 300 s stubs-on run of the user-VA-map
branch reached **~18.8 M**, a passing 1200 s run **114 M** (slice 6.3's baseline, two 300 s boots of
its merge base, reached 32.3 M and 31.9 M — the floor below is deliberately far under any clean
run), and **under ~10 M at the timeout means the run was starved, not broken.** A default boot does
its work and stops: its counter stands still once `init` has parked, at a figure that says how far
the boot got and nothing about the host, so **none of those thresholds applies to it**. For a
default boot use the clock instead — the feeder's and the dumper's own `after <n>s` lines say when
each stage was reached, against the quiet-machine reading to `minix.rs init: battery ok` in
[`build-and-boot.md`](./build-and-boot.md) ("HOW LONG"; the measurements behind it are in
[`ci.md`](./ci.md)) — and the shape below. Either way, re-run before believing any marker failure,
and never change code on the strength of a starved boot — a "fix" that passes on the re-run has
proved nothing about the code.

**The shape of the missing set is the better tell, and the threshold alone will fool you.** One
stubs-on run reached 10.59 M — over the floor — and was plainly starved. Read the whole `MISSING`
list:

- **Contiguous from some point to the end of the boot** → the run stopped early. Starvation — or,
  when the missing set is exactly the eight or the four host-helped lines of [Markers](#markers), a
  missing feeder or dumper.
- **A specific subsystem's markers gone while later ones still land** → a real regression.

The first shape is unmistakable once seen: a starved run loses `SYS_FORK`, then every exec, then
everything downstream, because it never got there. A regression in the exec path would let fork
through and take out exec alone.

**Never pipe `check-boot-log.sh` through `tail`.** It prints one `MISSING` line per marker and the
verdict last, so `tail -2` shows the final miss and hides the rest — which is exactly how a
contiguous tail-of-boot failure gets mistaken for a single broken marker. Since the last missing
marker is usually the newest feature's, a truncated verdict points straight at whatever you just
changed. Use `grep -c '^MISSING'` and read the full list.

The control that settles it in one step: restore the merge base's copy of the file you changed,
rebuild, and boot again. If HEAD fails identically, the host is the cause and the file is innocent.
Restore via the scratchpad-snapshot discipline below, not `git checkout`.

## Mutation testing

The standard (established slices 5.1–5.3): apply a mutation, observe the named marker move, revert.
This runs against an **uncommitted** working tree, so the restore step has real hazards:

- **Never revert a mutation with `git checkout <file>`.** Copy the files to the scratchpad first and
  restore from there, then `diff -q` each back against the snapshot and `grep -rn MUTATION` to prove
  nothing leaked into the PR.
- **Restore with a plain `cp`, then `touch` the file — never `cp -p`.** `-p` puts back the
  snapshot's older mtime, cargo judges the crate up to date, and the next boot still runs the
  mutated build (slice 6.10 booted mutation 7 under mutation 6's name this way).
- **The scratchpad snapshot must cover files a slice ADDS, not just the ones it edits.** `git
  checkout -- <untracked file>` does not restore — it *errors* — and behind a `|| true` it silently
  leaves the mutation in the tree (slice 5.9 did exactly this to a new file). Snapshot every file
  you will mutate before the first run, and let the final `grep -rn MUTATION` sweep — never the
  restore command's exit status — be what proves the tree clean.
- **Boot a mutation fed but not typed** — no `tools/screendump.sh`. A mutation that hangs the
  battery leaves the dumper waiting long after the boot's `timeout` (pre-Phase-7 chunk 8's first
  mutation outlived a ten-minute command that way). Such a boot misses the three keyboard lines and
  `minix.rs init: battery ok` by construction, so none of the four is evidence of anything: chunk 8
  nearly recorded "`init` was killed" from the last of them. **And a line `init` would print at its
  *next* wait never comes on such a boot.** Slice 7.2's forbidden `init: reaped status=0xa600` is
  one: a PM mutated to hand a zombie orphan to `init` wakes nobody for it — `init` is already
  blocked in `PM_WAIT` — so `init` reaps the zombie only when its next child dies, which is the
  battery, which exits only when typed at. Untyped, that mutation moved `proc.cap FAIL slots=43` and
  not the forbidden line; typed, both. When the predicted marker belongs to a process that is
  blocked, ask what unblocks it before calling the row "nothing moves".
- **A mutation that fails to compile is indistinguishable from one that worked.** `kernel/build.rs`
  panics on the nested server build, the log holds no kernel output at all, and `check-boot-log.sh`
  reports every marker MISSING. Before recording any observation, run `grep -a 'error\[E' <log>` or
  confirm unrelated markers still PASS — slice 5.4 nearly recorded a false result this way.
- **A mutation whose expected result is silence proves nothing until the boot is shown to have
  run.** Check the log for the `qemu-run: qemu-system-aarch64 …` line and boot an unmutated control
  with the same harness. Write the harness as a bash script file, never a command held in a zsh
  variable: zsh does not word-split `$RUN`, `timeout` fails with "No such file or directory", QEMU
  never starts, and the empty log reads as the predicted hang (pre-Phase-7 chunk 11 recorded four
  void results this way before one that should have printed a banner did not).
- **Iterate and mutation-test on the default boot: it is the fast one now, and the checked one.**
  Since pre-Phase-7 chunk 6 the default build has no demo stubs, a fed and typed boot is over well
  inside its local timeout ([`build-and-boot.md`](./build-and-boot.md), "HOW LONG"), and
  `check-boot-log.sh gpu` judges it whole — so a mutation is booted exactly as a verification is
  ([Fed boots](./build-and-boot.md#fed-boots)), and the script's own `MISSING` / `FORBIDDEN` lines
  are the observation. (Until then the default boot had the stubs and took minutes; mutations were
  booted stub-free with `--no-default-features` and judged by grepping one marker, because the
  checker failed the stubs' own lines there.) A mutation whose marker is one of the host-helped
  lines of [Markers](#markers) needs the host's half whatever the code does: the feeder for the
  feeder's lines, and `tools/screendump.sh` beside the fed boot as well for the dumper's. **And a
  default pass is not a verification of anything the stubs can disturb** — a change to a server's
  prologue or to when it first blocks still owes a stubs-on boot (the rule, the boot and the defect
  that paid for it are under [Prologue ordering](./servers-and-drivers.md#prologue-ordering)). A
  stubs-on boot is for that, and for a mutation of what only the stubs exercise — the eleven lines
  of `tests/qemu-boot.stubs.expected`, judged by `check-boot-log.sh stubs` on the short stubs boot.
- **A mutation that makes a child die by a signal shows as a `killed sig=<n>` line.** PM wakes a
  parent blocked in `wait()` for a death as for an exit, and the status names the signal, so a
  rotation child, a proof child, `spawn` or the battery itself killed by a mutation is reaped and
  named by its parent ([Exit-status probes](#exit-status-probes)), and the boot runs on. Both
  hand-runs of pre-Phase-7 chunk 8 saw it: a rotation child made to fault gave `rotation FAIL
  round=1 pid=23 killed sig=11` with the battery running to its end, and the battery made to fault
  gave `init: battery FAIL killed sig=11`. (Until that chunk a kill during the parent's wait woke
  nobody and the line simply went missing.) **What still shows as silence is a server that drops a
  request**: a PM that stops answering unknown requests leaves the battery blocked in its
  `pm.enosys` probe, and everything from `pm.enosys ok` on goes `MISSING` with no `FAIL` line — the
  mutation chunk 8 ran.
- **A mutation of what TTY draws or echoes is judged by the screen check, with every look's message
  read.** No serial marker moves when a pixel is wrong, or when the echo is off: the battery's `kbd
  ok` prints either way. Run `tools/screendump.sh` beside the fed default boot, as for any checked
  boot, and record the checker's reason (the cell that did not decode, the row and how it broke the
  stretch, `typed row not on screen`) rather than "the check failed". (From slice 6.8 until
  pre-Phase-7 chunk 6 the script passed only beside a stubs-on boot, so a screen mutation cost a
  full one or the checker by hand, `minixrs-fbcheck dump-and-check --scrolled <qmp-sock> <out.ppm>
  <log>`; the hand form still exists and says nothing about the typed row.) 6.7's two examples:
  `console_write` skipping the framebuffer moved **only** the screen check (`only 0 non-blank
  rows`), and a store at `x + 1` in the binary's `Surface` moved only the screen check too (a cell
  that is not a glyph) — the same edit made in the library's `paint_cell` instead fails 21 `paint`
  host tests, the call-site and helper forms being two rows as always.
- **A check that accepts the first passing sample has to be shown a sample of the state the mutation
  breaks.** 6.7's mutation 7 — a scroll that repaints nothing — **passed** the screen check as first
  built, on that slice's boot: the script's gate line appeared with 22 of 37 rows drawn, the first
  passing dump won, and so no dump the check ever judged had scrolled. Nothing in the verdict said
  so. The check now requires `scrolled=yes` and anchors each row to the one above, and the same
  mutation fails on a scrolled screen (`screen row 36 is not in the serial log's console text…`).
  The general form is the "a probe proves as many events as it causes" rule below, applied to a
  sampler: ask what state the sample was taken in before believing what it cleared.
- **A device-mapping fault in a boot driver reads like a starved boot.** 6.7's mutation 3 mapped the
  framebuffer one page short. TTY faulted in its start-up clear — `[pf] proc=t far=0x1001d4000
  flags=0x1 -> VM` — and since VM has nothing to map there and TTY never returns, `[diag tty] fb ok`
  and the banner never print and **the whole boot stalls near `[ipc 1700]`, with no forbidden marker
  fired**. The missing set is contiguous to the end of the boot, exactly the
  [starved-boot shape](#a-starved-boot-is-not-a-regression), and the IPC counter is tiny for the
  same reason. The discriminator is the `[pf] proc=t far=0x1001…` line: a fault address in the
  framebuffer window. Grep for `[pf] proc=t` before calling such a log starved.
- **Feed a receive-path mutation with the standard feeder, never with a `printf` of your own.**
  `tools/feed-console.sh` sends the probe in two chunks; a hand-rolled feed that writes it at once
  delivers one interrupt, and every mutation of what TTY does *after* its first drain then passes.
  6.5's feeder itself first wrote the probe in one piece, and "drop the `IRQ_ENABLE` after the
  drain" passed under it, which is why it now has two chunks. If a mutation needs different input,
  keep it in at least two writes with a gap between them.
- **A probe proves as many events as it causes.** One write was one interrupt, so it proved one
  interrupt's worth of the receive path and nothing about the steady state. Before trusting a probe
  for a loop — re-arm, re-queue, retry — count how many times the probe makes the loop go round; if
  the answer is once, the code that sets up the *second* turn is unproved, and the mutation that
  deletes it is the way to find out. 6.9's re-arm is the case where the answer stays once:
  `virtio-net`'s boot causes one interrupt, slirp's reply is in `receiveq1` before the guest takes
  it, and one handler walks both completions — so with the re-arm deleted (mutation 3) nothing
  moved, and the re-arm is held by reading until something receives a second frame.
- **Not every mutation moves its predicted marker.** Reordering the MXBI packing does not reliably
  break a DS lookup, because publish-before-retrieve is scheduler-dependent and often still resolves
  — to exercise a DS *fallback* branch, remove the peer entirely or break the key (slice 5.7 got
  that observation from the drop-the-server mutation instead, and slice 5.8 reconfirmed both halves:
  a driver swap moved nothing, while breaking a DS key gave a clean fallback FAIL).
- **Some correct invariants have no mutation that moves anything, and the honest record says so
  rather than omitting the row.** 5.10b found two orderings whose violation needs a failure
  *between* two steps, where the only available failure is `EIO` from a fixed RAM ramdisk whose
  block numbers are bounds-checked before they leave the filesystem server — no probe can induce
  one. A third case, an off-by-one in a bitmap-clear helper, moved no marker either but **is**
  caught by host unit tests — a different situation worth distinguishing. Before recording a row as
  uncovered, run `cargo test` under the mutation too, not just a boot.
- **A mutation predicted to be caught by "a host test" must name the test.** 6.3's spec predicted
  exactly that for skipping the read in `virtio-blk`'s partial write. The host tests cover the
  *plan* (`write_plan` returns `Partial`), not the step in `main.rs` that acts on it, which no host
  test calls; the mutation moved nothing at all until a boot probe was written for it
  (`bdev.partial`, see
  [`servers-and-drivers.md`](./servers-and-drivers.md#writing-probes-and-denial-batteries)). A
  prediction that cannot name its test is a guess that the coverage exists.
- **A refusal path needs a boot that provokes the refusal.** CI's boots prove a disk with a root and
  nothing else (from 6.4 until pre-Phase-7 chunk 9 they also proved a disk without one, which was
  then a fallback to the ramdisk). Every refusal — a disk with no root partition, a read-only disk,
  a damaged partition table, a disk with no table at all — and the no-device state are boots run by
  hand with `MINIXRS_ROOT=rootless` / `MINIXRS_VBLK_IMAGE` / `MINIXRS_VBLK_DRIVE_OPTS` /
  `MINIXRS_ROOT=nodisk` and recorded in the phase file, because CI runs none of them.
- **The firmware writes to a writable boot disk, so boot a damaged-table image read-only.** edk2
  repairs a damaged primary GPT header or entry array from the backup copy *before the kernel runs*
  (6.4: one bit flipped in either, and the driver printed `root ok` with the full disk set passing).
  A mutation or refusal boot that depends on the damage reaching the driver needs `readonly=on`, and
  where the firmware then refuses to boot the disk at all (a damaged header), the second-drive
  recipe in [`build-and-boot.md`](./build-and-boot.md). The same fact limits "the image is unchanged
  afterwards" as evidence: a byte comparison of a boot disk can differ because of a write no
  minix.rs code made.
- **A mutation booted off the standard path needs a control boot beside it.** 6.4's deleted
  header-CRC check had to be booted on a read-only second drive; there the mutated driver printed
  `root FAIL readonly` — the next gate — and only the unmutated control (`root FAIL gpt crc`) shows
  that the line moved.
- **A mutation at a call site and the same mutation inside the pure helper are two rows.** Skipping
  the flush where `do_write` calls it failed no host test and moved one marker; the same omission
  inside `blk::flush_after` fails a host test. Record where the mutation was applied, and when a
  decision is host-tested but its caller is not, run the call-site form.
- **A guard's mutation moves the marker of the probe that exists for that guard, not a marker on a
  healthy path** — a healthy path never trips it. Slice 5.8's plan predicted that deleting a
  not-a-directory guard would break the filesystem self-check; resolving a real file only ever walks
  real directories, so what actually moved was the deny-probe's FAIL line instead.
- **Mutate a guard only once something exercises it.** 6.2's stub/driver priv-id collision moved no
  marker when its task landed, because no driver ran in the colliding slots yet; with virtio-blk
  live the same mutation hung the stubs-on boot (the default then) with 47 markers missing. A
  "nothing moves" row recorded before the consumer exists is not a result — re-run the mutation when
  the consumer lands.
- **QEMU is more permissive than the specification, so observe which check fires rather than
  predicting it.** 6.2 predicted that a wrong register page would fail the virtio magic check; an
  empty virtio-mmio slot still reads the magic, and the DeviceID check caught it instead. It also
  predicted that the status read-back would refuse a driver omitting `VIRTIO_F_VERSION_1`; QEMU
  keeps `FEATURES_OK`, and only the exact `features=` marker text and the host tests catch that
  (re-observed in 6.4 with optional features requested: `virtio ok features=0x200`, and the device
  kept working fully).
- **A mutation must not silence the process that reports it.** 7.1's spec called for "the exec sweep
  closes every descriptor" and predicted `fd.cloexec FAIL`. The battery is itself an exec'd process:
  with its console descriptors closed at its own exec it goes mute, and the boot shows every battery
  line missing rather than the one predicted — a result that reads as a hang and proves nothing
  about the sweep. The mutation that was run closes every descriptor only of **a row that holds a
  marked one** — which the battery's own row never does — and prints `fd.cloexec FAIL judge
  status=0x6600`, the descriptor that should have survived. When a guard sits on a path every
  process takes, scope the mutation to the process the probe controls.
- **Run the mutation a spec predicts will move nothing.** 7.1's spec expected the kernel's exec
  hold, removed with PM still sending `VFS_PM_EXEC` and the release, to move no marker, "the race
  not being hit in practice", and for that reason it was first left unrun. Run, it failed the first
  exec of the boot: the release is `SYS_PRIVCTL(PRIVCTL_SET_USER)`, whose gate is the freeze bit
  itself, so a target that was never frozen is refused — `[diag pm] exec.release FAIL e=20 rc=-1`,
  PM kills the battery, `minix.rs init: battery FAIL killed sig=9`, 85 lines missing on a fed,
  untyped boot. The guard had a second holder nobody had counted. A "nothing moves" row is a result
  only once it has been observed.
- **A count that no boot can see is held by host tests, and the record says how many.** Deleting
  `dup`'s close of an open target moves no boot marker: the leaked reference is to a file nothing
  later counts. Four host tests in `servers/vfs/src/fd.rs` fail instead. The converse was recorded
  too: removing VFS's two new PM-only gates fails `vfs.pm` at boot and **no host test**, because the
  checks sit in the dispatch arms, above the helpers the host tests call.
- **Raising a capacity can void a proof that leaned on the old one, and nothing fails.** `rotation
  ok rounds=3 n=15` proved that fork slots are recycled only because fifteen forks could not fit a
  pool of twelve. Slice 7.2 raised the pool to 44; the line still prints, every check still passes,
  and it proves nothing about recycling — a PM that never freed a slot would print it. Before
  raising a limit, grep the marker commentary and the book for proofs of the form "N things cannot
  fit M unless …", and either re-aim the proof or name its replacement where the old claim stood
  (`proc.cap ok slots=44` here).
- **A predicted figure is a prediction.** 7.2's spec said a PM that skips reparenting would be one
  slot short; it is two, because the same mutation also stops zombie orphans being freed. And it
  said VM's table left at 32 would show as a slot count; it is a refused fork with VM's own errno,
  nine links deep. Record what the boot printed, and correct the spec's row.

Two mechanical notes from 5.11: rust-analyzer diagnostics (`dead_code`, unused imports) that appear
mid-run are usually residue of a mutated or half-edited file — trust `cargo clippy … -D warnings` on
the committed tree, not the IDE. And the boot-budget measurement's merge-base reading
([`ci.md`](./ci.md) — wall-clock seconds since pre-Phase-7 chunk 6, a byte ratio before) takes a
`git checkout --detach <merge-base>`, which needs a clean tree: commit marker edits first, detach,
boot, then check out the branch again. Stage by explicit path (`git add $(git diff --name-only)`) —
a bare `git add -A` sweeps in unrelated local changes.

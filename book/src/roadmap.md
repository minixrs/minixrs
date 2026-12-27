# Roadmap

> **Phases 5 and 6 are complete; Phase 7 (userland) is next.** This chapter began as design intent
> for the phases beyond Phase 4, and much of it has since landed, so the sections below are no
> longer uniformly future tense: grants and the fault-safe copy engine are live (slices 5.1–5.2),
> and so is the first user-space driver — TTY, which owns the PL011 and serves `CDEV_WRITE` (slice
> 5.3) and, since slice 6.5, `CDEV_READ` from the UART's receive interrupt (see
> [Drivers](drivers/overview.md)). The musl fork and the MFS file-system server have landed too (see
> [The C toolchain and the musl port](libc/overview.md) and [Servers](servers/overview.md)), and so
> has virtio-blk, which serves the root filesystem's blocks from a disk since slice 6.3 — since
> slice 6.4 the one GPT disk the machine also boots from — and virtio-console, a second character
> device behind `/dev/hvc0` since slice 6.6, virtio-input, the keyboard TTY reads its keys from,
> since slice 6.8, and virtio-net, a network card that sends one frame of its own at boot and
> reports what it receives, with no network stack above it, since slice 6.9, and virtio-gpu, the
> display TTY's console is drawn on, since slice 6.10, which closed Phase 6. Still absent: PFS, a
> shell and the rest of userland (Phase 7), any network stack, and any x86_64 port (Phase 8). The
> rest of this book describes what *does* run; this chapter describes where the project is headed.
> For live phase status and slice tracking, see the repository's `docs/plan.md`.

## Grants and safe copy (landed in Phase 5)

Every data path beyond Phase 4 — VFS read/write, FS ↔ VFS, block I/O — moves bytes across address
spaces, and a 96-byte message payload can't carry them. MINIX solves this with **grants**: a process
publishes a grant table (via `SYS_SETGRANT`) describing memory regions and permitted operations
(read / write); it passes a grant ID in a message; the peer copies through `SYS_SAFECOPY`, which the
kernel authorizes against the grant table before moving any bytes. This keeps the kernel from having
to trust a raw pointer from one process on behalf of another.

Both calls are live, as is the fault-safe user copy beneath them, which answers `EFAULT` on a bad
pointer rather than panicking the kernel (slices 5.1–5.2; see
[Safe copy and grants](reference/syscalls.md#safe-copy-and-grants)). Still ahead: indirect grants,
which have no consumer, and a grant table for an ordinary user process — today only servers and
drivers have one.

## musl C library (landed in Phase 5; process calls before Phase 7)

User C programs link against a fork of [musl](https://musl.libc.org/) (MIT-licensed) whose Linux
syscall layer is replaced with MINIX IPC. A POSIX call becomes a message to a server rather than a
Linux `syscall`:

```text
read(fd, buf, n)
  → musl's __syscall(SYS_read, fd, buf, n)
  → __minixrs_syscall switches on the Linux number
  → SENDREC of VFS_READ to VFS, via the IPC trap
  → the reply's result, or a negative errno, goes back up musl's own path
```

The fork is deliberately small — one dispatch file rather than a wrapper per call, so the rest of
musl stays identical to upstream — and the C headers for `Message`, the endpoints, the call numbers
and the errnos are generated from `kernel-shared` by `tools/gen-c-headers`, so the wire protocol has
one source of truth. [The C toolchain and the musl port](libc/overview.md) describes it as built,
including the table of calls it routes.

A C program can start another one. `fork`, `execve` with arguments and an environment, `waitpid` and
`kill` each have a case in the dispatch onto PM, which since the preparation for Phase 7's shell
serves a `wait` for one child, a `kill`, and an `exec` whose arguments the kernel lays out on the
new stack ([Processes](libc/overview.md#processes)). Phase 7's first slice (7.1) gave VFS the
descriptor model a shell redirects with — a forked child shares its parent's open files, `dup` and
close-on-exec exist ([Descriptors](libc/overview.md#descriptors), which also says which of it the
pinned C library reaches yet). What is still missing for a shell is beyond those: signal handlers,
pipes, a working directory, and a terminal's job control.

## File systems

**MFS** — the MINIX File System, MinixFS v3 on disk — is live: it serves lookup, read, write, create
and truncate to VFS over the `FS_*` request band, and VFS stages executables through it for PM (see
[Servers](servers/overview.md)). The root filesystem is a partition of the GPT disk the machine
boots from, served by `virtio-blk`; there is no second root (see [Boot](boot/overview.md)).

Ahead, in Phase 7: the requests a shell and its commands need (`stat`, directory reads, `unlink`,
`mkdir`, `rename`), a working directory, pipes, signal handlers and job control, a line discipline,
a wall clock, and uids with permission checks — under a shell and tools written in Rust (the slices
are in the Phase 7 tracker, `docs/plans/phase-7-userland.md`). **PFS** — the Pipe File System, MINIX
3's in-memory server for pipes and FIFOs — is a placeholder crate with a reserved boot slot; Phase
7's design puts pipes there, with VFS owning the descriptors and the blocking.

## Device drivers

Drivers are user-space processes, like servers — a buggy driver can crash only itself, and RS is
meant to restart it (RS detects a dead peer today and cannot yet restart one). They talk to the
kernel (interrupts, I/O) and to VFS (device protocols) over IPC.

- **Block drivers** answer the `BDEV_*` protocol and **character drivers** `CDEV_*`. Each band has
  `READ` and `WRITE` today; MINIX 3's `OPEN`, `CLOSE`, `IOCTL`, `SELECT` and scatter-gather requests
  are not defined yet (Phase 7's line-discipline slice adds a character-device `IOCTL`). Bulk data
  rides grants + `SYS_SAFECOPY`.
- **Interrupts** arrive as `NOTIFY` messages from the `HARDWARE` endpoint after a driver registers a
  handler with `SYS_IRQCTL`. The kernel masks the line, notifies the driver, and the driver
  re-enables it — no interrupt storms.
- **VirtIO transport** — MMIO on aarch64 (devices memory-mapped in the QEMU `virt` device tree), PCI
  on x86_64. Devices exchange data through **virtqueues**: a descriptor table plus an available ring
  (driver → device) and a used ring (device → driver).
- The hardware-free `memory` driver already shipped in Phase 5 — `/dev/null` and `/dev/zero`, in
  slice 5.11; the ramdisk root it also served from slice 5.7 was retired before Phase 7 — so Phase
  6's new driver processes are all VirtIO: `virtio-blk`, `virtio-console`, `virtio-input` (the
  keyboard, landed in slice 6.8), `virtio-net` (packet I/O only, landed in slice 6.9 — see
  [`virtio-net`](drivers/overview.md#virtio-net)) and `virtio-gpu` (the display, landed in slice
  6.10 — see [`virtio-gpu`](drivers/overview.md#virtio-gpu)). The existing TTY driver also grew in
  Phase 6: PL011 receive (landed in slice 6.5), a text console on the bootloader-provided
  framebuffer (landed in slice 6.7 — see [The screen](drivers/overview.md#the-screen)) and, since
  slice 6.10, on the GPU's surface instead, and a keymap and echo for the keyboard, whose key
  records it pulls from `virtio-input` (landed in slice 6.8 — see
  [The keyboard](drivers/overview.md#the-keyboard)).
- The `driver-rt` crate already provides the interrupt-line helper, the VirtIO transport (a trait
  with the MMIO implementation; since slice 6.10 also a kernel-mediated one, over `SYS_DEVIO`, for a
  device that shares its register page) and the split virtqueue (slice 6.2), typed DMA handles
  (slice 6.3) a GPT parser for block drivers (slice 6.4) and the pure half of the character-driver
  read contract (slice 6.6); the reusable `BlockDriver` / `CharDriver` request traits are still to
  come.

## Copy-on-write fork

`fork` today eagerly gives the child its own frames (the kernel copies page tables via `SYS_FORK`;
VM clones the region set via `VM_FORK` — see [Memory Management](memory/overview.md)). Copy-on-write
fork — sharing pages read-only and duplicating only on the first write fault — is a later
optimization that no phase requires.

## x86_64 port

aarch64 is the primary target. The kernel is structured for a second architecture (the HAL split,
the `x86_64-unknown-none` target scaffolding, and the ABI-neutral `kernel-shared` types), but the
x86_64 path — `SYSCALL`/`SYSRET`, GDT/IDT, APIC, the x86_64 IPC register ABI — is not implemented.
It is a late phase.

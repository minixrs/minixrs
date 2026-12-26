# minix.rs

> **MINIX 3, in Rust, for the 64-bit era**

A 64-bit-only reimplementation of MINIX 3 in Rust, preserving the original ABI.

minix.rs is a learning operating system built around a greenfield Rust microkernel. It keeps MINIX
3's architecture — message-passing IPC, user-space servers, user-space drivers, and a fine-grained
privilege model — while dropping 32-bit legacy and targeting modern 64-bit platforms under QEMU.

## Highlights

- **Microkernel in Rust** (`no_std`, `no_main`) — only IPC, scheduling, interrupt dispatch, and
  memory protection live in the kernel.
- **Message passing** — MINIX 3's six IPC primitives; five are live (SEND, RECEIVE, SENDREC, NOTIFY,
  SENDNB), SENDA is still a stub.
- **User-space servers** — PM, VFS, VM, RS, DS, SCHED run as separate processes.
- **User-space drivers** — TTY, `memory` (`/dev/null` and `/dev/zero`), virtio-blk, virtio-console,
  virtio-input, virtio-net (packet I/O only, with no network stack above it yet) and virtio-gpu run
  as separate processes.
- **aarch64 first** (Apple Silicon / QEMU virt); x86_64 planned.
- **ABI-preserving** — message layout, endpoints, and call numbers track MINIX 3.

## Status

Phases 0–6 are complete. Phases 0–4 (to 2026-07-18) built the aarch64 kernel that boots through
UEFI/Limine, the system servers (PM, VFS, VM, RS, DS, SCHED) that start from a multi-module boot
image and discover each other via DS, and init (PID 1). Phase 5 added grants, the musl libc fork and
MFS, ending in a C "Hello World" exec'd from a MinixFS root. Phase 6 — closed by slice 6.10 — added
the user-space VirtIO drivers: the machine boots from one virtio GPT disk whose MinixFS partition is
the root, draws its console on a virtio GPU's display, reads a virtio keyboard, and passes a
round-trip proof on a virtio console and a virtio network card — all verified in QEMU. **Phase 7,
userland** — a shell, coreutils, `/etc/rc` — is next; the working plan lives in the repository's
`docs/plan.md`.

## About this book

This book is the canonical, source-derived documentation for minix.rs, written from the actual
kernel and server code. Chapters describe the system in the present tense only for what boots today;
forward-looking design is collected in the [Roadmap](roadmap.md).

> **Note:** The repository's `docs/` directory once held hand-written bootstrap notes used to plan
> the project; those have been ported into this book and retired. What remains there is not
> documentation of the system but of the work on it: `docs/plan.md` (the live phase tracker),
> `docs/plans/` (per-phase slice histories), `docs/conventions/` (the working rules contributors and
> agents follow, indexed from `CLAUDE.md`), and `docs/superpowers/` (per-slice design specs and
> implementation plans).

# minixrs-kernel-shared

[![crates.io](https://img.shields.io/crates/v/minixrs-kernel-shared.svg)](https://crates.io/crates/minixrs-kernel-shared)
[![docs.rs](https://docs.rs/minixrs-kernel-shared/badge.svg)](https://docs.rs/minixrs-kernel-shared)

Part of [minix.rs](https://minix.rs) — MINIX 3, in Rust, for the 64-bit era. Most users want the
[`minixrs`](https://crates.io/crates/minixrs) umbrella crate, which re-exports this one as
`minixrs::kernel_shared`.

The ABI of the minix.rs microkernel: the 104-byte IPC `Message`, endpoints, the kernel-call and
server request numbers, errno values, the grant table layout, and the constants the kernel, the
system servers, the drivers and the C library must agree on. It holds types, constants and pure
predicates over them — no behaviour, no I/O.

**A crate version is an ABI version.** Message layout, call numbers, endpoints and errnos are
frozen; a deliberate change to any of them is at least a minor version bump of this crate, and
additive names arrive in minor versions too. Pin the minor version if you build against the ABI.

One module is outside that freeze: `rootfs`, the header of the root image this repository's build
tools write and its drivers check. It is published because the run-time crates read it, not because
it is useful elsewhere.

## Toolchain

`#![no_std]`, no dependencies outside this project, and no unstable features: it builds on stable
Rust 1.88 or newer. The operating system itself is built with a pinned nightly — see the
[repository](https://github.com/minixrs/minixrs).

## License

BSD-3-Clause. See [LICENSE](https://github.com/minixrs/minixrs/blob/main/LICENSE).

# minixrs-ipc

[![crates.io](https://img.shields.io/crates/v/minixrs-ipc.svg)](https://crates.io/crates/minixrs-ipc)
[![docs.rs](https://docs.rs/minixrs-ipc/badge.svg)](https://docs.rs/minixrs-ipc)

Part of [minix.rs](https://minix.rs) — MINIX 3, in Rust, for the 64-bit era. Most users want the
[`minixrs`](https://crates.io/crates/minixrs) umbrella crate, which re-exports this one as
`minixrs::ipc`.

The five MINIX IPC primitives — `SEND`, `RECEIVE`, `SENDREC`, `SENDNB` and `NOTIFY` — as thin
wrappers over the minix.rs kernel's `svc #0` trap.

**aarch64 only.** The trap exists on no other architecture. Elsewhere the crate still compiles, so
that a workspace containing it can be checked on a host, but every wrapper panics if called.

## Toolchain

`#![no_std]`, no dependencies outside this project, and no unstable features: it builds on stable
Rust 1.88 or newer. The operating system itself is built with a pinned nightly — see the
[repository](https://github.com/minixrs/minixrs).

## License

BSD-3-Clause. See [LICENSE](https://github.com/minixrs/minixrs/blob/main/LICENSE).

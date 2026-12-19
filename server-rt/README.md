# minixrs-server-rt

[![crates.io](https://img.shields.io/crates/v/minixrs-server-rt.svg)](https://crates.io/crates/minixrs-server-rt)
[![docs.rs](https://docs.rs/minixrs-server-rt/badge.svg)](https://docs.rs/minixrs-server-rt)

Part of [minix.rs](https://minix.rs) — MINIX 3, in Rust, for the 64-bit era. Most users want the
[`minixrs`](https://crates.io/crates/minixrs) umbrella crate, which re-exports this one as
`minixrs::server_rt`.

The runtime every minix.rs system server and driver is built on: the SEF start-up and receive loop
(after MINIX 3's `libsys`), typed wrappers for the kernel calls a server may make, publish and
lookup against the DS name server, a grant pool, and the request codecs of the two device bands —
the block band's with its validation, the character band's parse only, since what a character driver
refuses is each driver's own rule. The crate is `#![forbid(unsafe_code)]`.

It runs only on minix.rs: everything but its pure, host-tested logic ends in an IPC trap.

## Toolchain

`#![no_std]`, no dependencies outside this project, and no unstable features: it builds on stable
Rust 1.88 or newer. The operating system itself is built with a pinned nightly — see the
[repository](https://github.com/minixrs/minixrs).

## License

BSD-3-Clause. See [LICENSE](https://github.com/minixrs/minixrs/blob/main/LICENSE).

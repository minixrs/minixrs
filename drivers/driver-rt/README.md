# minixrs-driver-rt

[![crates.io](https://img.shields.io/crates/v/minixrs-driver-rt.svg)](https://crates.io/crates/minixrs-driver-rt)
[![docs.rs](https://docs.rs/minixrs-driver-rt/badge.svg)](https://docs.rs/minixrs-driver-rt)

Part of [minix.rs](https://minix.rs) — MINIX 3, in Rust, for the 64-bit era. Most users want the
[`minixrs`](https://crates.io/crates/minixrs) umbrella crate, which re-exports this one as
`minixrs::driver_rt`.

The runtime minix.rs user-space device drivers share: an IRQ line, the virtio transports (MMIO, and
a kernel-mediated one for a device whose registers are mapped to nobody), feature negotiation, a
split virtqueue over typed DMA handles, a GPT parser, and the pure half of the character-driver read
contract.

It runs only on minix.rs. The queue, DMA and parser logic is host-tested, and under Miri.

## Toolchain

`#![no_std]`, no dependencies outside this project, and no unstable features: it builds on stable
Rust 1.88 or newer. The operating system itself is built with a pinned nightly — see the
[repository](https://github.com/minixrs/minixrs).

## License

BSD-3-Clause. See [LICENSE](https://github.com/minixrs/minixrs/blob/main/LICENSE).

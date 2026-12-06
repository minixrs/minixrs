// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `virtio-net` driver — the network card, DS name `vnet`, boot slot
//! 14 (slice 6.9): packet I/O only.
//!
//! The pure, host-tested half is here: [`bringup`] (the feature word, the queue
//! indices, the configuration offsets of the MAC and the layout of the DMA
//! run) and [`frames`] (the boot frame, receive decoding, the report cap and
//! the transmit buffer's one-shot life). The kernel calls and register
//! accesses — `_start`, bring-up, the interrupt path — are slice 6.9's Task 2.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so `bringup`'s and `frames`'s logic get host-runnable unit
// tests. The test harness needs `std` and its own entry point, so
// `no_std`/`no_main` and the panic handler below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

// Nothing outside the tests reaches these until Task 2's `main.rs` does; the
// `not(test)` allow goes with that task.
#[cfg_attr(not(test), allow(dead_code))]
mod bringup;
#[cfg_attr(not(test), allow(dead_code))]
mod frames;

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `virtio-input` driver — the keyboard, DS name `vinput`, boot slot
//! 13 (slice 6.8).
//!
//! **This is the pure half only.** [`bringup`] holds the DMA layout, the
//! configuration-space constants and the is-it-a-keyboard verdict; [`events`]
//! holds the decoding of one used buffer, the record ring, the read plan and
//! the source gate. Both are plain data and arithmetic with no `unsafe`, and
//! both are host-tested.
//!
//! The device half — bring-up, the interrupt handler, the `CDEV_READ` service
//! and the crate documentation that describes them — arrives in the next task
//! of the slice (Task 4), which also packs this binary into the boot archive
//! and attaches the device. Until then `_start` does nothing: the kernel does
//! not load this ELF, and it exists so that the workspace builds and the two
//! modules' tests have a crate to run in.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so `bringup`'s and `events`'s logic get host-runnable unit
// tests. The test harness needs `std` and its own entry point, so
// `no_std`/`no_main` and the `_start` shim below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod bringup;
mod events;

/// ELF entry point. The kernel primes `SP_EL0` before `eret`, so `_start` can dive
/// straight into Rust without setting up a stack itself.
// Gate the whole shim to `not(test)`: under `cargo test` the crate links as a
// normal host executable, and an exported `_start` would collide with the C
// runtime's. `.text._start` is an ELF section name, gated to the minixrs target
// so `cargo check --workspace` on a Mach-O host still type-checks.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    // Placeholder until Task 4 gives the driver its `main`.
    loop {
        core::hint::spin_loop()
    }
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

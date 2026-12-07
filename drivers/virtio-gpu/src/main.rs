// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `virtio-gpu` driver — DS name `vgpu`, boot slot 15 (slice 6.10).
//!
//! **This is Task 3a's placeholder, not the driver.** Slice 6.10 adds the
//! slot (G1) and the kernel's GPU surface (G5) before the driver itself, and
//! the kernel's probe assigns a device only to a slot whose ELF is packed. So
//! that the slot, its `[virtio] … drv=vgpu access=devio` assignment and the
//! surface can be proved before bring-up exists, this binary does three
//! things and no more:
//!
//! 1. SEF start-up; `vgpu_init` publishes the name to DS, unconditionally,
//!    as every virtio driver does;
//! 2. one `GET_SCANOUT`, reported as `surface ok w=… h=… pitch=… pa=…` or `no
//!    surface rc=…` — `ENOENT` (-2) when the firmware's framebuffer won and the
//!    kernel allocated no surface;
//! 3. a receive loop that drops notifications and answers every request
//!    `ENOSYS` (spec G11, 6.9's N7): nothing asks this driver anything, and a
//!    caller inside a `SENDREC` must not be left waiting.
//!
//! It never touches the device. Task 3b replaces this body with the real
//! driver (`bringup.rs`, `cmds.rs`, the flush), keeping [`scanout`].
//!
//! The driver never polls — it blocks in `receive` — and never exits: the
//! kernel halts if a process holding a virtio assignment exits or execs (the
//! DMA-run debt). It has no `unsafe` block.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so `scanout`'s decoding gets host-runnable unit tests. The test
// harness needs `std` and its own entry point, so `no_std`/`no_main` and the
// `_start` shim below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod scanout;

use minixrs_driver_rt::reply;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{GET_SCANOUT, SYS_GETINFO_NAME_LEN};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::{ENOSYS, OK};
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_server_rt::{SefConfig, diag_fmt, sef_publish_to_ds, sef_startup, sys_getinfo};
use scanout::Scanout;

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
    main()
}

// Only `_start` calls `main`; under `cargo test` `_start` is gone, so `main` (and
// the helpers it alone reaches) would read as dead code.
#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    let sef = sef_startup(SefConfig {
        init_fresh: Some(vgpu_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        // No recovery and nothing to print: a failed handshake means this driver
        // never learned its own endpoint, so it cannot even announce the failure.
        loop {
            core::hint::spin_loop()
        }
    });

    report_scanout();

    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        // A notification has no sender waiting in a SENDREC: drop it, never
        // answer it. (Nothing enables this driver's interrupt line yet.)
        if msg.m_type == NOTIFY_MESSAGE {
            continue;
        }
        // Every request (spec G11): this driver has no band. The reply
        // overwrites `msg.m_source`, so the target is taken first.
        let caller_e = msg.m_source;
        reply(caller_e, &mut msg, ENOSYS);
    }
}

/// SEF fresh-init callback: publish to DS, whatever the device turns out to be.
///
/// Always `OK`: a non-`OK` return fails `sef_startup` and leaves the driver
/// spinning with no way to say why. A failed publish is reported instead.
#[cfg_attr(test, allow(dead_code))]
fn vgpu_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    let rc = sef_publish_to_ds(name);
    if rc != OK {
        diag_fmt(format_args!("ds FAIL rc={rc}"));
    }
    OK
}

/// Ask the kernel for the GPU surface once and print what it said (G5).
#[cfg_attr(test, allow(dead_code))]
fn report_scanout() {
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    let rc = sys_getinfo(GET_SCANOUT, &mut m);
    if rc != OK {
        diag_fmt(format_args!("no surface rc={rc}"));
        return;
    }
    let s = Scanout::decode(&m.payload);
    // `pa=` last: it is the one field that depends on the allocator, so the
    // stable fields before it can be asserted as one prefix.
    diag_fmt(format_args!(
        "surface ok w={} h={} pitch={} pa={:#x}",
        s.width, s.height, s.pitch, s.pa
    ));
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

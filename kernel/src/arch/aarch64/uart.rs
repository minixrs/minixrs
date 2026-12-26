// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Minimal PL011 UART driver for early kernel output.
//!
//! Targets the QEMU `virt` machine, where the PL011 MMIO base is fixed at
//! physical `0x0900_0000`. QEMU pre-initializes the controller for
//! 8-N-1 / 115200, so we only need to poll the TX-FIFO-full flag and write
//! the data register.
//!
//! Limine maps no device memory (base revision 3 and later). The kernel maps
//! the PL011's page itself, as Device memory, at its Higher Half Direct Map
//! alias (`kmmio`, the first thing `kmain` does); `set_base(virt)` records
//! that address before any UART use. Calling `Pl011::new()` before `set_base` returns a
//! sink that silently drops writes -- this prevents the panic handler from
//! triple-faulting during very early bootstrap.
//!
//! A proper console abstraction (with locking, per-arch base discovery from
//! the device tree, virtio-console, etc.) arrives in Phase 6.

use core::fmt;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

pub const PL011_PHYS_BASE: usize = 0x0900_0000;

/// The PL011's GIC INTID on QEMU `virt`: SPI 1, so INTID 33 (spec I3/I9). The
/// kernel never enables it itself — it is the one line `load_boot_server` puts
/// on TTY's `SYS_IRQCTL` allow-list (slice 6.1, I4). Duplicated in
/// `drivers/tty/src/pl011.rs` for the same reason as the offsets below.
pub const PL011_INTID: u32 = 33;

// These three offsets are deliberately duplicated in `drivers/tty/src/pl011.rs`,
// the user-space console driver (slice 5.3). They cannot be shared: this crate is
// bare-metal-only and pinned to `aarch64-unknown-none` by `forced-target`, so it
// can never be a dependency of a user-space crate — and a PL011 register layout is
// a hardware fact, not a shared ABI, so `kernel-shared` is the wrong home for it.
// Keep the two in step by hand if the register block is ever extended.
const DR_OFFSET: usize = 0x00;
const FR_OFFSET: usize = 0x18;
const FR_TXFF: u32 = 1 << 5;

static UART_BASE: AtomicUsize = AtomicUsize::new(0);

pub fn set_base(virt: usize) {
    UART_BASE.store(virt, Ordering::Release);
}

pub struct Pl011 {
    base: usize,
}

impl Pl011 {
    pub fn new() -> Self {
        Self {
            base: UART_BASE.load(Ordering::Acquire),
        }
    }

    pub fn putc(&self, c: u8) {
        if self.base == 0 {
            return; // uninitialised; drop the byte
        }
        // SAFETY: `base` was set via `set_base` from a virtual address that
        // points at PL011 MMIO (HHDM_offset + PL011_PHYS_BASE, which `kmmio`
        // mapped as Device memory before `kmain` set it). Polling FR.TXFF before writing DR is the
        // documented send sequence (ARM PL011 TRM r1p5 section 3.3).
        unsafe {
            let fr = (self.base + FR_OFFSET) as *mut u32;
            while read_volatile(fr) & FR_TXFF != 0 {}
            let dr = (self.base + DR_OFFSET) as *mut u32;
            write_volatile(dr, c as u32);
        }
    }
}

impl fmt::Write for Pl011 {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.putc(b'\r');
            }
            self.putc(b);
        }
        Ok(())
    }
}

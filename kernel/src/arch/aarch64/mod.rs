// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
pub mod addrspace;
pub mod asid;
pub mod context;
pub mod exception;
pub mod framebuffer;
pub mod gic;
pub mod irq;
pub mod kmmio;
pub mod limine;
pub mod mmu;
pub mod timer;
pub mod uart;
pub mod userland;
pub mod virtio_mmio;

pub use context::ArchRegisterFrame;
pub use uart::Pl011 as Uart;
pub use uart::{PL011_PHYS_BASE, set_base as set_uart_base};
pub use userland::userland_bootstrap;

pub fn init() {
    exception::install_vectors();
}

pub fn halt() -> ! {
    loop {
        // SAFETY: WFE halts the CPU until an event; no memory access, no flags.
        unsafe {
            core::arch::asm!("wfe", options(nomem, nostack, preserves_flags));
        }
    }
}

pub fn limine_hhdm_offset() -> Option<u64> {
    limine::hhdm_offset()
}

/// The exception level the kernel is running at (`CurrentEL[3:2]`).
pub fn current_el() -> u64 {
    let el: u64;
    // SAFETY: CurrentEL is readable at EL1 and above; no side effects.
    unsafe {
        core::arch::asm!("mrs {0}, CurrentEL", out(reg) el, options(nomem, nostack, preserves_flags));
    }
    (el >> 2) & 0b11
}

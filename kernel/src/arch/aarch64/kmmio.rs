// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The kernel's own device mappings (pre-Phase-7 chunk 11, spec B6).
//!
//! Until this chunk the kernel reached every device through a mapping it did
//! not make: Limine base revision 2 maps the whole of `[0, 4 GiB)` into the
//! Higher Half Direct Map, device registers included, as Normal write-back
//! memory. From revision 3 — and the kernel asks for 6 — the HHDM maps
//! memory-map regions only, and QEMU `virt`'s devices are in none. [`init`]
//! installs the ones the kernel itself touches — the rows of [`WINDOWS`] —
//! into the TTBR1 tree Limine handed over, as 4 KiB pages of **Device**
//! memory, read-write at EL1 only and never executable.
//!
//! Each device stays where its driver module already looks for it, at
//! `hhdm + phys`, so nothing but this module knows who made the mapping. A
//! kernel access to any other physical address below RAM now faults.
//!
//! This is not `userland.rs`'s `[devmap]`, which maps a device page into a
//! *driver's* address space (TTBR0). The two never share a table.
//!
//! ## What it may and may not use
//!
//! [`init`] runs first in `kmain`, before the UART is reachable, so it can
//! print nothing and allocate nothing: intermediate tables come from
//! [`POOL`], a few zeroed pages in `.bss` whose physical addresses come from
//! Limine's kernel-address response. Every table — Limine's and the pool's —
//! is read and written through the HHDM: Limine's are in bootloader-reclaimable
//! memory and the pool is in the kernel image, and the HHDM maps both under
//! every base revision.
//!
//! ## It fills, it never replaces
//!
//! The walk descends through a table Limine already has and installs a pool
//! page only where the slot is invalid. A block where a table is needed, or
//! any valid entry where a device page should go, is a [`Refusal`] — an
//! existing translation is never changed, so no break-before-make sequence
//! and no TLB invalidation is owed: an invalid entry is never cached.

use core::cell::UnsafeCell;

use super::gic::{GICD_PHYS_BASE, GICR_PHYS_BASE};
use super::limine;
use super::mmu::{
    self, PAGE_SIZE, PTE_AF, PTE_PXN, PTE_TABLE, PTE_UXN, PTE_VALID, PTES_PER_LEVEL, pte_attr_idx,
};
use super::uart::PL011_PHYS_BASE;
use super::virtio_mmio::{NR_VIRTIO_MMIO_SLOTS, VIRTIO_MMIO_PHYS_BASE, VIRTIO_MMIO_SLOT_STRIDE};

const PAGE: u64 = PAGE_SIZE as u64;

/// One device range the kernel reaches at `hhdm + phys`.
pub struct Window {
    /// The name [`Refusal`] reports.
    pub name: &'static str,
    /// Physical base; page-aligned (asserted below).
    pub base: u64,
    /// Bytes; a whole number of pages (asserted below).
    pub len: u64,
}

/// A GICv3 register frame: the distributor is one, and each redistributor is
/// two (RD, then SGI) — `gic.rs` reaches the second at `GICR_SGI_OFFSET`.
const GIC_FRAME: u64 = 0x1_0000;

/// Every device the kernel itself touches. **The PL011 is first**, so that a
/// refusal on any later row can be printed.
///
/// A device only a driver touches is not here: its page is mapped into that
/// driver's address space by `load_boot_server`. A row is owed by anything
/// new that kernel code reads or writes at `hhdm + phys`.
pub const WINDOWS: [Window; 4] = [
    Window {
        name: "pl011",
        base: PL011_PHYS_BASE as u64,
        len: PAGE,
    },
    Window {
        name: "gicd",
        base: GICD_PHYS_BASE as u64,
        len: GIC_FRAME,
    },
    // CPU 0's redistributor only: the kernel is single-core.
    Window {
        name: "gicr",
        base: GICR_PHYS_BASE as u64,
        len: 2 * GIC_FRAME,
    },
    // Every slot, not only the assigned ones: the boot probe reads all of
    // them, and `SYS_DEVIO` reaches whichever a driver was given.
    Window {
        name: "virtio-mmio",
        base: VIRTIO_MMIO_PHYS_BASE,
        len: NR_VIRTIO_MMIO_SLOTS as u64 * VIRTIO_MMIO_SLOT_STRIDE,
    },
];

const _: () = {
    let mut i = 0;
    while i < WINDOWS.len() {
        let w = &WINDOWS[i];
        assert!(w.base.is_multiple_of(PAGE));
        assert!(w.len > 0 && w.len.is_multiple_of(PAGE));
        // Below RAM, which starts at 1 GiB on `virt`: a row inside RAM would
        // meet Limine's own mapping of it and be refused at boot; say so at
        // build time instead.
        assert!(w.base + w.len <= 0x4000_0000);
        i += 1;
    }
};

/// Why a device page was not mapped. `kmain` prints it once the UART is up —
/// which it is unless the refused row is the PL011's own.
pub struct Refusal {
    /// [`Window::name`] of the row being mapped.
    pub window: &'static str,
    /// The physical page that was not mapped.
    pub pa: u64,
    pub why: Why,
}

pub enum Why {
    /// Limine gave no HHDM response; there is no address to map at.
    NoHhdm,
    /// Limine gave no kernel-address response; the pool has no physical address.
    NoKernelAddress,
    /// No unused `MAIR_EL1` byte encodes a Device type.
    NoDeviceAttr,
    /// A block descriptor sits at this level (0–2) where a table is needed.
    Block { level: u8, entry: u64 },
    /// The level-3 slot already holds a valid entry.
    Occupied { entry: u64 },
    /// More intermediate tables were needed than [`POOL_PAGES`].
    PoolExhausted,
}

impl core::fmt::Display for Refusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "kmmio: {} page {:#x} not mapped: ", self.window, self.pa)?;
        match self.why {
            Why::NoHhdm => f.write_str("no HHDM response"),
            Why::NoKernelAddress => f.write_str("no kernel-address response"),
            Why::NoDeviceAttr => f.write_str("no MAIR_EL1 byte in 1..8 encodes a Device type"),
            Why::Block { level, entry } => {
                write!(
                    f,
                    "a block at level {level} ({entry:#018x}) where a table is needed"
                )
            }
            Why::Occupied { entry } => write!(f, "the slot already holds {entry:#018x}"),
            Why::PoolExhausted => f.write_str("the table pool is exhausted"),
        }
    }
}

/// Intermediate tables the walk may have to install. The four windows span
/// three 2 MiB regions of one gibibyte, so at most one L1, one L2 and three
/// L3 tables; one spare.
const POOL_PAGES: usize = 6;

#[repr(C, align(4096))]
struct Table([u64; PTES_PER_LEVEL]);

#[repr(transparent)]
struct Pool(UnsafeCell<[Table; POOL_PAGES]>);

// SAFETY: touched only by `init`, once, in single-threaded boot before any
// interrupt is unmasked; afterwards the pages belong to the MMU's walker and
// no Rust reference to them exists.
unsafe impl Sync for Pool {}

static POOL: Pool = Pool(UnsafeCell::new(
    [const { Table([0; PTES_PER_LEVEL]) }; POOL_PAGES],
));

/// Output-address bits of a table or page descriptor, 4 KiB granule, 48-bit PA.
const PTE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;

/// The fixed bits of a device leaf; the MAIR index is added at run time.
///
/// - valid, and bit 1 set: at level 3 that is "page", not "table";
/// - AP\[2:1\] = `0b00`: read-write at EL1, no access from EL0;
/// - PXN and UXN: executable at no level;
/// - AF set: the kernel takes no access-flag faults;
/// - nG clear: a kernel mapping, valid under every ASID;
/// - SH = 0: shareability does not apply to Device memory.
const DEVICE_LEAF: u64 = PTE_VALID | PTE_TABLE | PTE_AF | PTE_PXN | PTE_UXN;

const _: () = assert!(DEVICE_LEAF & (0b11 << 6) == 0); // AP: EL1 read-write only
const _: () = assert!(DEVICE_LEAF & (1 << 11) == 0); // nG clear
const _: () = assert!(DEVICE_LEAF & PTE_ADDR_MASK == 0);
const _: () = assert!(DEVICE_LEAF & 0b11 == 0b11); // valid, and a page at level 3
const _: () = assert!(DEVICE_LEAF & (1 << 10) != 0); // AF
const _: () = assert!(DEVICE_LEAF & (1 << 53) != 0 && DEVICE_LEAF & (1 << 54) != 0); // PXN, UXN
const _: () = assert!(DEVICE_LEAF & (0b11 << 8) == 0); // SH = 0

/// Index into the table at `level` (0–3) for `va`.
const fn index(va: u64, level: u8) -> usize {
    ((va >> (39 - 9 * level as u32)) & (PTES_PER_LEVEL as u64 - 1)) as usize
}

// The walk's arithmetic, worked for the HHDM base Limine uses under 4-level
// paging and the PL011: L0 0, L1 0, L2 72 (0x0900_0000 >> 21), L3 0. Limine
// may slide the HHDM, but only by whole gibibytes, so L2 and L3 never move.
const _: () = {
    let va = 0xFFFF_0000_0000_0000 + PL011_PHYS_BASE as u64;
    assert!(index(va, 0) == 0 && index(va, 1) == 0 && index(va, 2) == 72 && index(va, 3) == 0);
    let va = 0xFFFF_0000_0000_0000 + GICR_PHYS_BASE as u64;
    assert!(index(va, 2) == 64 && index(va, 3) == 160);
};

/// Map every row of [`WINDOWS`]. Stops at the first refusal; rows before it
/// stay mapped — and usable: the barrier that makes new entries visible runs
/// on **every** return, because a refusal after the PL011's row is reported
/// through the page that row just installed.
///
/// # Safety
///
/// Once, first thing in single-threaded boot, at EL1 on the tables Limine
/// handed over, with interrupts masked.
pub unsafe fn init() -> Result<(), Refusal> {
    // SAFETY: the caller's contract is `install`'s.
    let result = unsafe { install() };

    // Make whatever was installed visible to the walker before the next
    // instruction touches a device: the architecture requires a DSB between
    // writing a translation table entry and relying on it, and an ISB after.
    // No TLBI: only invalid entries were filled. Deliberately NOT `nomem` —
    // the stores this orders are memory writes, and that option would tell
    // the compiler they may move across it.
    // SAFETY: barriers only.
    unsafe {
        core::arch::asm!("dsb ishst", "isb", options(nostack, preserves_flags));
    }
    result
}

/// The walk itself. Returns without a barrier; only [`init`] may call it.
///
/// # Safety
///
/// As for [`init`].
unsafe fn install() -> Result<(), Refusal> {
    let first = &WINDOWS[0];
    let fail = |why| Refusal {
        window: first.name,
        pa: first.base,
        why,
    };
    let hhdm = limine::hhdm_offset().ok_or_else(|| fail(Why::NoHhdm))?;
    // The pool is in `.bss`, mapped through TTBR1 at its link address; only
    // the kernel-address response says where that is physically.
    let pool_pa =
        limine::kernel_va_to_pa(POOL.0.get() as u64).ok_or_else(|| fail(Why::NoKernelAddress))?;
    let (attr_idx, _) = mmu::find_device_attr_idx().ok_or_else(|| fail(Why::NoDeviceAttr))?;
    let leaf_bits = DEVICE_LEAF | pte_attr_idx(attr_idx);

    let ttbr1: u64;
    // SAFETY: TTBR1_EL1 is readable at EL1; no side effects.
    unsafe {
        core::arch::asm!("mrs {0}, ttbr1_el1", out(reg) ttbr1, options(nomem, nostack, preserves_flags));
    }
    let root_pa = ttbr1 & PTE_ADDR_MASK;
    let mut pool_used = 0usize;

    for w in &WINDOWS {
        let mut pa = w.base;
        while pa < w.base + w.len {
            let refuse = |why| Refusal {
                window: w.name,
                pa,
                why,
            };
            let va = hhdm + pa;
            let mut table_pa = root_pa;
            for level in 0u8..3 {
                // SAFETY: `table_pa` is the root Limine installed, a table one
                // of its valid table descriptors names, or a pool page — all
                // HHDM-mapped (module doc), 4 KiB and 8-aligned; `index` is
                // below 512. Single-threaded, so nothing else writes the slot.
                let slot = unsafe { ((hhdm + table_pa) as *mut u64).add(index(va, level)) };
                // SAFETY: as above.
                let entry = unsafe { slot.read_volatile() };
                if entry & PTE_VALID == 0 {
                    if pool_used == POOL_PAGES {
                        return Err(refuse(Why::PoolExhausted));
                    }
                    let new_pa = pool_pa + (pool_used * PAGE_SIZE) as u64;
                    pool_used += 1;
                    // The pool page is zeroed (`.bss`): every entry invalid.
                    // SAFETY: as for the read; the slot was invalid, so no
                    // translation is being replaced.
                    unsafe { slot.write_volatile(new_pa | PTE_VALID | PTE_TABLE) };
                    table_pa = new_pa;
                } else if entry & PTE_TABLE == 0 {
                    return Err(refuse(Why::Block { level, entry }));
                } else {
                    table_pa = entry & PTE_ADDR_MASK;
                }
            }
            // SAFETY: `table_pa` is a level-3 table reached as above.
            let slot = unsafe { ((hhdm + table_pa) as *mut u64).add(index(va, 3)) };
            // SAFETY: as above.
            let entry = unsafe { slot.read_volatile() };
            if entry & PTE_VALID != 0 {
                return Err(refuse(Why::Occupied { entry }));
            }
            // SAFETY: as above; the slot was invalid.
            unsafe { slot.write_volatile(pa | leaf_bits) };
            pa += PAGE;
        }
    }

    Ok(())
}

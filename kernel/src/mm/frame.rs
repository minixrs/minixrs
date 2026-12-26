// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Physical frame allocator — 4 KiB granule, intrusive free list + per-region
//! bump pointers seeded from Limine's memmap.
//!
//! The allocator's state is just two pieces:
//!  - a `[Region; MAX_REGIONS]` array of `(base_pa, next_free_pa, end_pa)`
//!    bump pointers, one per `MEMMAP_USABLE` region Limine reported. `base_pa`
//!    is kept after init so `free_frame` can bounds-check freed PAs against
//!    the *original* extent, not the post-bump remainder;
//!  - a single free-list head pointer (kernel virtual address, HHDM-relative)
//!    of recently-freed frames.
//!
//! Allocation prefers the free list; if empty, bumps the first region with
//! room. Freed frames are pushed onto the free list — each frame's first
//! 8 bytes hold a pointer to the next free frame (the classic intrusive
//! free-list trick). This means each frame must be at least 8 bytes — which
//! is trivially true at 4 KiB.
//!
//! A second entry point, [`reserve_contiguous`] (slice 6.2, T7), carves `n`
//! frames in one bump from a single region for a device's DMA run. It never
//! touches the free list and never spans two regions, so contiguity holds by
//! construction rather than by call order. Nothing frees a run: the kernel
//! hands it to a boot driver for the life of the system, and the one path that
//! could free it (an exiting driver's address-space teardown) is unreachable
//! for boot drivers today. The slice that makes a driver restartable owns that
//! debt.
//!
//! Capacity: MAX_REGIONS = 16 is enough for QEMU virt aarch64 (typically
//! 2–3 USABLE regions) and Apple Silicon QEMU (similar). If a board ever
//! reports more, `init_from_limine_memmap` panics with a clear message
//! pointing at this constant.
//!
//! One range is kept out of the allocator even where the memory map calls it
//! usable: the boot framebuffer (slice 6.7, spec F5). Its pages are the
//! display's, mapped into TTY as device memory, so `init_from_limine_memmap`
//! subtracts them from every USABLE entry before the first frame can be handed
//! out, and [`is_usable_pa`] answers `false` for them from then on.
//!
//! Concurrency: single-threaded boot. The allocator is wrapped in an
//! `UnsafeCell` newtype with `unsafe impl Sync`, matching the convention
//! documented on [`crate::proc::table`]. Phase 3.2+'s page-fault flow runs
//! the allocator outside fault context — the handler sets `RTS_PAGEFAULT`
//! and returns to the scheduler, which then runs VM (or the kernel
//! resolver), which calls the allocator. The allocator therefore never
//! re-enters from an IRQ or fault.

use core::cell::UnsafeCell;
use core::ptr;

use minixrs_kernel_shared::memrange::{self, Range};

use crate::arch::aarch64::limine::{MEMMAP_USABLE, memmap_entries};

/// 4 KiB page / frame size, in bytes.
pub const FRAME_SIZE: usize = 4096;

/// Maximum number of `MEMMAP_USABLE` regions the allocator can track.
const MAX_REGIONS: usize = 16;

/// Identifies one 4 KiB physical frame by its page-frame number (PA >> 12).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Frame(u64);

impl Frame {
    /// Construct from a physical address. The address must be 4 KiB-aligned
    /// — non-aligned values are rejected at construction so downstream
    /// callers can rely on `frame.addr()` returning an aligned PA.
    pub const fn from_addr(pa: u64) -> Self {
        assert!(
            pa & (FRAME_SIZE as u64 - 1) == 0,
            "Frame::from_addr: PA not 4 KiB aligned"
        );
        Self(pa >> 12)
    }

    /// Physical address of this frame.
    pub const fn addr(self) -> u64 {
        self.0 << 12
    }
}

#[derive(Copy, Clone)]
struct Region {
    /// First PA in this region, captured at init time. Stays fixed for the
    /// life of the allocator so `free_frame` can check `base_pa <= pa`
    /// against the region's *original* extent — `next_free_pa` advances on
    /// every bump, so it can't double as the lower bound.
    base_pa: u64,
    /// Next PA to hand out from this region; equals `base_pa` until the
    /// first allocation, then advances toward `end_pa`.
    next_free_pa: u64,
    /// One-past-the-last PA in this region.
    end_pa: u64,
}

const EMPTY_REGION: Region = Region {
    base_pa: 0,
    next_free_pa: 0,
    end_pa: 0,
};

struct Allocator {
    regions: [Region; MAX_REGIONS],
    region_count: usize,
    /// Head of the free list, as an HHDM virtual address (so we can deref
    /// it directly without redoing the HHDM math on each `alloc_frame`).
    /// `null` means the free list is empty.
    free_head: *mut FreeNode,
    /// Statistics for diagnostics — incremented on every alloc/free.
    allocs: u64,
    frees: u64,
}

#[repr(C)]
struct FreeNode {
    next: *mut FreeNode,
}

#[repr(transparent)]
struct AllocatorCell(UnsafeCell<Allocator>);
// SAFETY: single-threaded boot invariant; see module-level comment.
unsafe impl Sync for AllocatorCell {}

static ALLOC: AllocatorCell = AllocatorCell(UnsafeCell::new(Allocator {
    regions: [EMPTY_REGION; MAX_REGIONS],
    region_count: 0,
    free_head: ptr::null_mut(),
    allocs: 0,
    frees: 0,
}));

/// Populate the allocator from Limine's memmap. Must be called once during
/// boot, before any [`alloc_frame`] / [`free_frame`] call.
///
/// `hole` is a physical range to keep out of the allocator whatever the memory
/// map says about it — the accepted boot framebuffer's page-rounded range
/// (`kernel-shared::framebuffer::Framebuffer::range`), or `None` when there is
/// no framebuffer. It is subtracted from every `MEMMAP_USABLE` entry with
/// `kernel-shared::memrange::subtract` (host-tested; this crate has no tests),
/// so one entry becomes zero, one or two regions. Returns the number of pages
/// removed that way: 0 when the range overlaps no usable entry, which is the
/// case wherever the firmware reports the framebuffer as its own memory-map
/// kind.
///
/// The Limine HHDM offset is passed separately, to
/// [`crate::mm::set_hhdm_offset`], so the allocator can dereference freed-frame
/// pointers through a kernel VA.
///
/// SAFETY: must be called exactly once, single-threaded, after
/// [`crate::mm::set_hhdm_offset`].
pub unsafe fn init_from_limine_memmap(hole: Option<Range>) -> u64 {
    let entries = memmap_entries().expect("Limine did not populate the memmap response");

    // `subtract` treats an inverted or empty hole as "remove nothing", which
    // would silently hand the framebuffer's frames out. A hole is a real,
    // page-aligned range or it is a bug in the caller.
    if let Some((hole_base, hole_end)) = hole {
        assert!(
            hole_base < hole_end,
            "allocator hole {hole_base:#x}..{hole_end:#x} is empty or inverted"
        );
        assert!(
            hole_base & (FRAME_SIZE as u64 - 1) == 0 && hole_end & (FRAME_SIZE as u64 - 1) == 0,
            "allocator hole {hole_base:#x}..{hole_end:#x} is not 4 KiB-aligned"
        );
    }
    // With no hole, subtract the empty range: every entry comes back whole.
    let hole = hole.unwrap_or((0, 0));

    // SAFETY: single-threaded boot, single writer.
    let a = unsafe { &mut *ALLOC.0.get() };

    let mut carved_bytes: u64 = 0;
    for entry in entries {
        if entry.kind != MEMMAP_USABLE {
            continue;
        }
        // Limine guarantees USABLE entries are 4 KiB-aligned in both base
        // and length — verify rather than silently dropping bytes.
        let base = entry.base;
        let len = entry.length;
        assert!(
            base & (FRAME_SIZE as u64 - 1) == 0,
            "Limine USABLE base {base:#x} is not 4 KiB-aligned"
        );
        assert!(
            len & (FRAME_SIZE as u64 - 1) == 0,
            "Limine USABLE length {len:#x} is not 4 KiB-aligned"
        );
        if len == 0 {
            continue;
        }
        let end = base.checked_add(len).expect("USABLE region overflows u64");

        // What is left of this entry outside the hole: the part below it and
        // the part above it, either of which may be absent. Both slots are
        // visited — which one holds an untouched entry depends on which side
        // of it the hole lies. The entry and the hole are both 4 KiB-aligned,
        // so every piece is too.
        let mut kept_bytes: u64 = 0;
        for (piece_base, piece_end) in memrange::subtract((base, end), hole).into_iter().flatten() {
            assert!(
                a.region_count < MAX_REGIONS,
                "Limine reported more than MAX_REGIONS={MAX_REGIONS} usable regions; \
                 grow the constant in mm::frame"
            );
            a.regions[a.region_count] = Region {
                base_pa: piece_base,
                next_free_pa: piece_base,
                end_pa: piece_end,
            };
            a.region_count += 1;
            // `subtract` returns non-empty pieces inside the entry, so neither
            // the difference nor the sum can leave `0..=len`.
            kept_bytes += piece_end - piece_base;
        }
        carved_bytes += len - kept_bytes;
    }

    assert!(
        a.region_count > 0,
        "Limine memmap contains no MEMMAP_USABLE regions"
    );

    carved_bytes / FRAME_SIZE as u64
}

/// Allocate one 4 KiB frame. Returns `None` if no physical memory remains
/// (both the free list and every bump region are exhausted).
pub fn alloc_frame() -> Option<Frame> {
    // SAFETY: single-threaded boot invariant; see module-level comment.
    let a = unsafe { &mut *ALLOC.0.get() };

    // Free list takes priority — recently freed frames are still cache-hot.
    if !a.free_head.is_null() {
        // SAFETY: free_head is either null or an HHDM-VA pointer we set on a
        // previous `free_frame`. Reading the first 8 bytes of a free frame
        // through HHDM is sound because the frame is unmapped from all
        // address spaces (free means free) and HHDM is the only mapping.
        let node = a.free_head;
        let next = unsafe { (*node).next };
        a.free_head = next;
        a.allocs += 1;
        let pa = hhdm_vaddr_to_pa(node as u64);
        // Zero on the way out, same contract as the bump path below. A
        // free-list frame still holds the previous owner's bytes, and callers
        // depend on a clean frame: `addrspace::ensure_next_table` builds
        // intermediate page tables expecting all-invalid entries, and
        // `VMCTL_PT_MAP` hands the frame straight to EL0. Without this, a
        // reused frame would seed page tables with garbage PTEs and leak one
        // address space's data into another. `next` is already captured above,
        // so wiping the intrusive node here is fine.
        // SAFETY: HHDM covers this PA (a frame of a `MEMMAP_USABLE` region,
        // which every Limine base revision maps), the frame is exclusively
        // ours now, and its HHDM alias is cacheable normal memory — no MMIO
        // side-channel that would require `write_volatile`.
        unsafe {
            ptr::write_bytes(crate::mm::phys_to_hhdm(pa), 0, FRAME_SIZE);
        }
        return Some(Frame::from_addr(pa));
    }

    // Otherwise bump from the first region with room.
    for r in &mut a.regions[..a.region_count] {
        if r.next_free_pa < r.end_pa {
            let pa = r.next_free_pa;
            r.next_free_pa += FRAME_SIZE as u64;
            a.allocs += 1;
            // Zero before hand-out, same as the free-list path above, so every
            // frame `alloc_frame` returns is clean. Page-table walkers expect
            // intermediate tables to start all-invalid, and zero pages are
            // what user-mode brk/mmap expects too. Cost: one 4 KiB memset,
            // amortized over the frame's lifetime.
            // SAFETY: HHDM covers this PA (a frame of a `MEMMAP_USABLE`
            // region, which every Limine base revision maps), the frame is
            // exclusively ours, and its HHDM alias is cacheable normal
            // memory — no MMIO side-channel that would require
            // `write_volatile`.
            unsafe {
                ptr::write_bytes(crate::mm::phys_to_hhdm(pa), 0, FRAME_SIZE);
            }
            return Some(Frame::from_addr(pa));
        }
    }
    None
}

/// Reserve `pages` physically contiguous, zeroed frames and return the first.
///
/// Bumps one region's `next_free_pa`: the first region with at least `pages`
/// frames left. Never draws from the free list and never crosses a region
/// boundary. `pages == 0` (or a size that overflows) returns `None`, as does
/// exhaustion. The run is never returned to the allocator; see the module docs.
pub fn reserve_contiguous(pages: usize) -> Option<Frame> {
    if pages == 0 {
        return None;
    }
    let bytes = (pages as u64).checked_mul(FRAME_SIZE as u64)?;

    // SAFETY: single-threaded boot invariant; see module-level comment.
    let a = unsafe { &mut *ALLOC.0.get() };

    for r in &mut a.regions[..a.region_count] {
        if r.end_pa - r.next_free_pa >= bytes {
            let pa = r.next_free_pa;
            let end = pa.checked_add(bytes).expect("reserve_contiguous overflow");
            // Unconditional (not debug-only): the run must sit inside one region.
            assert!(
                r.base_pa <= pa && end <= r.end_pa,
                "reserve_contiguous: run {pa:#x}..{end:#x} escapes its region"
            );
            r.next_free_pa = end;
            a.allocs += pages as u64; // one per frame, as `frees` counts
            // SAFETY: HHDM covers this PA, the run is exclusively ours, and HHDM
            // is cacheable normal memory, as in `alloc_frame`'s bump path.
            unsafe {
                ptr::write_bytes(crate::mm::phys_to_hhdm(pa), 0, bytes as usize);
            }
            return Some(Frame::from_addr(pa));
        }
    }
    None
}

/// True when `pa` lies inside one of the `MEMMAP_USABLE` regions the allocator
/// tracks — i.e. when `pa` names RAM this allocator owns, as opposed to MMIO, a
/// firmware reservation, the kernel image, or a gap between two regions.
///
/// `base_pa` is captured at init time and never advances, so `[base_pa, end_pa)`
/// is each region's *original* extent — exactly the set of legal frame PAs, not
/// just the not-yet-bumped remainder.
///
/// Extracted from [`free_frame`]'s bounds check in slice 5.3 to make the
/// RAM/device split a *total* invariant. `addrspace::map_page_in` now asserts
/// `prot.device != is_usable_pa(pa)` on every leaf, so every mapped leaf is
/// provably either `(RAM ∧ ¬device)` or `(device ∧ ¬RAM)`. That is the lemma
/// which makes `if !prot.device { free_frame(…) }` sound in each of the five leaf
/// sweeps (enumerated on [`crate::arch::aarch64::addrspace::map_page_in`]), rather
/// than merely plausible.
pub fn is_usable_pa(pa: u64) -> bool {
    // SAFETY: single-threaded boot invariant; read-only.
    let a = unsafe { &*ALLOC.0.get() };
    for r in &a.regions[..a.region_count] {
        if r.base_pa <= pa && pa < r.end_pa {
            return true;
        }
    }
    false
}

/// Return one 4 KiB frame to the allocator. The frame is pushed onto the
/// free list; future `alloc_frame` calls will hand it back out (zeroed —
/// we re-zero on the alloc side, not the free side, so callers can free
/// without thinking about residual state).
///
/// Panics if `frame` lies outside the union of all tracked regions — that
/// would mean a caller forged a frame from a non-USABLE PA (e.g. a kernel-image
/// PA from `EXECUTABLE_AND_MODULES`, or a gap between two USABLE regions).
///
/// **Precondition (not checked):** the same frame must not be freed twice.
/// A double free silently corrupts the free list — the intrusive `next`
/// pointer on the freed frame gets overwritten with the previous head, and
/// the next two `alloc_frame` calls hand out the same PA. Detecting at
/// runtime would require an O(n) free-list walk per free (or extra
/// per-frame state); both are overkill for a single-threaded boot
/// allocator. The bounds check below catches forged-PA cases but cannot
/// distinguish a legitimate frame from one already on the list.
pub fn free_frame(frame: Frame) {
    let pa = frame.addr();

    // Bounds-check against tracked regions. Deliberately still a loud assert
    // rather than a silent early return: a catch-all that quietly skipped
    // non-RAM frames would demote a genuine forged-PA or double-free bug into
    // an untraceable leak. Callers that legitimately hold a non-RAM PA (a
    // device leaf, since slice 5.3) must test [`is_usable_pa`] themselves.
    //
    // This runs **before** the `&mut` borrow below, and must stay there:
    // `is_usable_pa` takes its own shared borrow of the same `UnsafeCell`, so
    // calling it while a `&mut Allocator` is live would put two references to one
    // object in scope with one of them exclusive — aliasing UB, and `noalias` on
    // the `&mut` makes it the kind a compiler may act on. Same borrow-ending
    // discipline as `sched::rts_set`/`rts_unset`.
    assert!(
        is_usable_pa(pa),
        "free_frame: PA {pa:#x} is outside all USABLE regions"
    );

    // SAFETY: single-threaded boot invariant. Sole live reference to the
    // allocator from here to the end of the function.
    let a = unsafe { &mut *ALLOC.0.get() };

    // Push onto the free list via HHDM.
    let vaddr = crate::mm::phys_to_hhdm(pa) as *mut FreeNode;
    // SAFETY: the frame is now owned by the allocator (caller relinquishes
    // it). HHDM mapping guarantees the VA is readable+writable.
    unsafe {
        (*vaddr).next = a.free_head;
    }
    a.free_head = vaddr;
    a.frees += 1;
}

fn hhdm_vaddr_to_pa(vaddr: u64) -> u64 {
    // HHDM is a flat shift; reversing is sub.
    vaddr - crate::mm::hhdm_offset()
}

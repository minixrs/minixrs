// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Userland bootstrap: per-process address spaces with 8-bit ARMv8 ASIDs.
//!
//! Everything the kernel starts at EL0 is built here. Two shapes:
//!
//!   - **Boot servers and init**, loaded from the MXBI archive by
//!     [`load_boot_server`] — an ELF load plus one stack page. Slice 4.7
//!     factored the address-space half out as [`load_exec_image`], which
//!     `system::do_exec` reuses to re-image a live proc.
//!   - **Demo stubs A–D** (`boot-stubs` feature, off by default), built by
//!     [`build_stub`] from raw blobs in `user_stub.S` — one code page, one
//!     stack page. They are the standing regression battery for the IPC
//!     primitives, SCHED delegation, VM page faults, and (as of slice 5.1)
//!     the fault-safe user copy; the battery and its children exercise none
//!     of that.
//!
//! Either way the proc gets its own [`AddrSpace`], frames come from
//! [`crate::mm`], contents are written through the HHDM
//! (`mm::phys_to_hhdm`) rather than the not-yet-active TTBR0, and the
//! resulting `(ttbr0_pa, asid)` is stored on the proc slot. The scheduler
//! ([`crate::proc::sched::schedule_next`]) installs that TTBR0 on every
//! EL1 → EL0 transition.
//!
//! The tree is owned by the proc slot from then on, not by an `AddrSpace`
//! value — hence the `mem::forget` at the end of each builder. Teardown goes
//! through `system::do_exit`, which frees leaf frames before the tables.
//!
//! No page is ever shared between stubs: each maps its own frame at its own
//! VA, so there is no kernel-global user mapping to reason about.

use core::sync::atomic::Ordering;

#[cfg(feature = "boot-stubs")]
use minixrs_kernel_shared::PrivId;
use minixrs_kernel_shared::ProcNr;
#[cfg(feature = "boot-stubs")]
use minixrs_kernel_shared::callnr::{KERNEL_CALL, SYS_GETINFO};
#[cfg(feature = "boot-stubs")]
use minixrs_kernel_shared::com::{
    NR_SYS_PROCS, RS_PROC_NR, SCHED_PROC_NR, STUB_A_PROC_NR, STUB_B_PROC_NR, STUB_C_PROC_NR,
    STUB_D_PROC_NR, SYSTEM, VM_PROC_NR, boot_endpoint,
};

use minixrs_kernel_shared::com::{MEM_PROC_NR, ROOTFS_MODULE_NAME, TTY_PROC_NR, VGPU_PROC_NR};
use minixrs_kernel_shared::framebuffer::FbSource;
// Gated to match its only users: the stub-VA collision asserts below. Every
// other declared VA is a stub VA too, so with `boot-stubs` off there is nothing
// left for the ceiling to be compared against and an ungated import is unused.
#[cfg(feature = "boot-stubs")]
use minixrs_kernel_shared::uspace::USER_REGION_LIMIT;
use minixrs_kernel_shared::uspace::{
    DMA_RUN_PAGES, DMA_VA, FB_VA, FB_WINDOW_SIZE, RAMDISK_VA, RAMDISK_WINDOW_SIZE, TTY_UART_VA,
    USER_STACK_BASE, USER_STACK_BYTES, USER_STACK_TOP, VIRTIO_MMIO_PAGE_VA,
};

use minixrs_kernel_shared::error::{EFAULT, ENOEXEC, ENOMEM};
use minixrs_kernel_shared::virtio::Access;

use crate::arch::aarch64::addrspace::{AddrSpace, MapError, Prot, map_page_in, walk_leaves};
use crate::arch::aarch64::asid::alloc_asid;
#[cfg(feature = "boot-stubs")]
use crate::arch::aarch64::mmu::flush_icache_range;
use crate::arch::aarch64::mmu::{self, PAGE_SIZE};
use crate::arch::aarch64::virtio_mmio::assignment;
use crate::boot_image::elf::{ElfError, ElfSource};
#[cfg(feature = "boot-stubs")]
use crate::mm::phys_to_hhdm;
use crate::mm::{Frame, alloc_frame, free_frame};
#[cfg(feature = "boot-stubs")]
use crate::proc::bitmap::{set_call_bit, set_sys_bit};
#[cfg(feature = "boot-stubs")]
use crate::proc::flags::{BILLABLE, PREEMPTIBLE, RTS_NO_PRIV, SRV_T, SYS_PROC, USR_T};
use crate::proc::sched;
#[cfg(feature = "boot-stubs")]
use crate::proc::table::{USER_PRIV_ID, proc_index, proc_table_ref};
use crate::proc::table::{priv_slot_mut, proc_slot_mut};
#[cfg(feature = "boot-stubs")]
use crate::proc::{HeapWindow, Priv, Proc};

// ----- EL0 virtual addresses (stubs A–D; `boot-stubs` feature) --------------

/// VA at which stub A's code page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_CODE_VA_A: u64 = 0x0040_0000; // 4 MiB
/// VA at which stub A's stack page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_STACK_VA_A: u64 = 0x0080_0000; // 8 MiB

/// VA at which stub B's code page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_CODE_VA_B: u64 = 0x0041_0000;
/// VA at which stub B's stack page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_STACK_VA_B: u64 = 0x0081_0000;

/// VA at which stub C's code page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_CODE_VA_C: u64 = 0x0042_0000;
/// VA at which stub C's stack page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_STACK_VA_C: u64 = 0x0082_0000;

/// VA at which stub D's code page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_CODE_VA_D: u64 = 0x0043_0000;
/// VA at which stub D's stack page is mapped.
#[cfg(feature = "boot-stubs")]
pub const USER_STACK_VA_D: u64 = 0x0083_0000;

// Stub D's heap VA (`0x0100_0000`) lives only in `user_stub.S`'s stub D blob
// and in the VM server's `region::HEAP_BASE` (slice 3.5): D issues `VM_BRK` to
// grow its heap, then touches it. The kernel needs no heap-window constant —
// faults route to VM, which gates them on its per-proc region table.

// Stub proc numbers (slots 16..=19, just past the boot image) live in
// `kernel-shared::com` since slice 4.5 — PM's mproc table seeds them, so the
// kernel and PM must agree on one source.

/// Privilege-table slots for the dedicated-priv stubs A–D. A boot-image row's
/// priv id is its `IMAGE` index, so the image owns `0..=20` (the five virtio
/// driver rows are 16..=20) and the shared USER priv
/// (`proc::table::USER_PRIV_ID` = 21, used by init (PID 1) and every forked
/// child) sits at `N_IMAGE`. The stubs take the four slots above it, 22..=25,
/// so a future image row can never be overwritten by `install_stub_privs`.
#[cfg(feature = "boot-stubs")]
const STUB_A_PRIV_ID: PrivId = PrivId::new(USER_PRIV_ID.get() + 1);
#[cfg(feature = "boot-stubs")]
const STUB_B_PRIV_ID: PrivId = PrivId::new(USER_PRIV_ID.get() + 2);
#[cfg(feature = "boot-stubs")]
const STUB_C_PRIV_ID: PrivId = PrivId::new(USER_PRIV_ID.get() + 3);
#[cfg(feature = "boot-stubs")]
const STUB_D_PRIV_ID: PrivId = PrivId::new(USER_PRIV_ID.get() + 4);

// The stub priv ids sit strictly above the shared USER priv (which is itself at
// or above the image), and all four fit in the priv table.
#[cfg(feature = "boot-stubs")]
const _: () = assert!(STUB_A_PRIV_ID.get() > USER_PRIV_ID.get());
#[cfg(feature = "boot-stubs")]
const _: () = assert!((STUB_D_PRIV_ID.get() as usize) < NR_SYS_PROCS);

// SPSR_EL1 to install on each stub's `eret`. Matches slice 2.4: IRQs
// unmasked at EL0 (bit 7 = 0), debug + SError + FIQ masked. EL0t. Shared with
// `system::do_exec`, which resets an exec'd proc to the same EL0 state.
pub(crate) const STUB_SPSR_EL0: u64 = 0x340;

// ----- EL0 stub blobs (linked into the kernel image by `user_stub.S`) ------
// Assembled only when `boot-stubs` is on — `kernel/build.rs` drops `user_stub.S`
// from the source list otherwise, so these externs must be gated to match.

#[cfg(feature = "boot-stubs")]
unsafe extern "C" {
    static _user_stub_a_start: u8;
    static _user_stub_a_end: u8;
    static _user_stub_b_start: u8;
    static _user_stub_b_end: u8;
    static _user_stub_c_start: u8;
    static _user_stub_c_end: u8;
    static _user_stub_d_start: u8;
    static _user_stub_d_end: u8;
}

/// Pages of stack the kernel maps for every image. Derived from the shared
/// [`USER_STACK_BYTES`] so the count and the size cannot drift.
const USER_STACK_PAGES: usize = (USER_STACK_BYTES / PAGE_SIZE as u64) as usize;

// The stack VA is no longer this file's to choose. It used to be private —
// each server reaches its stack through `SP_EL0`, never through a constant — but
// the tooling repo's image checker has to know where it is in order to refuse an
// image that would collide with it, and it was duplicating the number from a
// comment. `uspace` owns the whole range now; this file only maps it.
const _: () = assert!(USER_STACK_BYTES.is_multiple_of(PAGE_SIZE as u64));
const _: () = assert!(USER_STACK_PAGES > 0);

// ----- Every VA declared here must clear the region ceiling ------------------
//
// `kernel-shared::uspace` documents the whole user VA map and const-asserts the
// stack's and the windows' geometry, but the *stub* VAs are declared here. So
// the collision checks live here, where a slice that adds a stub trips them.
//
// These used to read `USER_DEVICE_WINDOW_BASE > <va>`. The stack moving to the
// top of process VA inverts that: the device window is no longer the first thing
// above these addresses — the region ceiling is, and it is strictly lower. So the
// bound is `USER_REGION_LIMIT`, and each assert is strictly stronger than the one
// it replaces. Do not weaken them back to the window: a stub placed between
// `USER_REGION_LIMIT` and `USER_DEVICE_WINDOW_BASE` would land in the guard page
// or the stack and pass a window-based check.

#[cfg(feature = "boot-stubs")]
const _: () = assert!(USER_STACK_VA_A + PAGE_SIZE as u64 <= USER_REGION_LIMIT);
#[cfg(feature = "boot-stubs")]
const _: () = assert!(USER_STACK_VA_B + PAGE_SIZE as u64 <= USER_REGION_LIMIT);
#[cfg(feature = "boot-stubs")]
const _: () = assert!(USER_STACK_VA_C + PAGE_SIZE as u64 <= USER_REGION_LIMIT);
#[cfg(feature = "boot-stubs")]
const _: () = assert!(USER_STACK_VA_D + PAGE_SIZE as u64 <= USER_REGION_LIMIT);
#[cfg(feature = "boot-stubs")]
const _: () = assert!(USER_CODE_VA_D + PAGE_SIZE as u64 <= USER_REGION_LIMIT);

// ----- Bootstrap ----------------------------------------------------------

/// Build three per-process address spaces (one per EL0 stub), populate
/// their proc + priv slots, and enqueue them on the scheduler.
///
/// Compared to slice 2.5/2.6 this:
///   - Drops the static `L0_TABLE`/.../`L3_STACK_TABLE` + `USER_*_PAGE_*`
///     arrays. Every frame is allocated from `mm::alloc_frame`.
///   - Hands each stub its own `(ttbr0_pa, asid)` via
///     [`build_stub`] + [`AddrSpace`].
///   - No longer installs a single TTBR0 from boot context; the scheduler
///     installs per-proc TTBR0 + ASID on every EL1 → EL0 transition.
///
/// SAFETY: must be called exactly once from `kmain` after `proc::init`,
/// `mm::set_hhdm_offset`, and `mm::init_from_limine_memmap`. Single-
/// threaded boot context; no other reference into the named proc slots
/// or the frame allocator may be live concurrently.
pub unsafe fn userland_bootstrap() {
    // 1. Verify Limine left MAIR_EL1 + TCR_EL1 in the shape our walker
    //    + per-proc TTBR0 install expect. The slice-3.1b TCR_EL1.AS = 0
    //    assert was added inside `assert_tcr_el1_ttbr0_ready`.
    mmu::assert_mair_normal_wb();
    mmu::assert_tcr_el1_ttbr0_ready();

    // 1.5. Pick the MAIR index device (MMIO) mappings will use, by *reading*
    //      MAIR_EL1 for an index that already encodes a Device type — never
    //      writing it, which would retroactively retype Limine's live TTBR1
    //      mappings. Must precede any `Prot::DEVICE_RW` mapping; `prot_attrs`
    //      asserts if one is attempted first.
    mmu::init_device_attr_idx();

    // 2. Clear TCR_EL1.EPD0 once. Per-proc TTBR0 install happens at every
    //    context switch via `proc::sched::schedule_next`.
    // SAFETY: DAIF still masked from Limine handoff; single-threaded boot.
    unsafe { mmu::enable_ttbr0_walks_once() };

    // 2.2. Probe the virtio-mmio transports and reserve each assigned driver's DMA
    //      run (slice 6.2, spec T4/T7). Ordering: this must precede
    //      `device_teardown_selftest` below, the first caller of `free_frame`, so
    //      the runs are bumped before anything is freed (H3 holds as written) and
    //      before the boot servers bump from the same region.
    // SAFETY: single-threaded boot, after `mm::init_from_limine_memmap` and
    // `mm::set_hhdm_offset` (this function's own precondition).
    unsafe { crate::arch::aarch64::virtio_mmio::probe() };

    // 2.21. The GPU surface (slice 6.10, G5): when no firmware
    //       framebuffer was accepted and the probe assigned a GPU, the kernel reserves the
    //       scanout memory itself, and prints the boot's last word on the
    //       framebuffer — `[fb] gpu …` or `[fb] none`. After the probe (the
    //       surface depends on its verdict), before the selftest's first
    //       `free_frame` (a contiguous run, bumped like the DMA runs) and before
    //       the loader maps it into TTY.
    // SAFETY: single-threaded boot, after the allocator, the HHDM and
    // `framebuffer::init`; nothing holds a reference into its state.
    unsafe {
        crate::arch::aarch64::framebuffer::gpu_surface_after_probe(
            &mut crate::arch::aarch64::uart::Pl011::new(),
            assignment(VGPU_PROC_NR).is_some(),
        );
    }

    // 2.25. Prove the device arm of the address-space teardown path works, before
    //        anything depends on it. Unconditional (so a `boot-stubs` boot covers
    //        it too) and cheap: one throwaway address space, four table frames,
    //        once.
    // SAFETY: single-threaded boot; the selftest owns every frame and the ASID it
    // touches, and its address space is never installed in TTBR0.
    unsafe { device_teardown_selftest() };

    // 2.5. Load every boot server from the embedded MXBI archive (slice 4.2).
    //      VM is packed first so it takes ASID 1 and is enqueued first; its
    //      `RECEIVE(ANY)` blocks immediately (no senders yet), leaving the run
    //      queue free for the band-8 stubs. Each server's proc/priv slot was
    //      already populated by `proc::init` → `init_boot_image`; this fills in
    //      the address space + EL0 entry state, clears RTS_NO_PRIV, and enqueues.
    // SAFETY: single-threaded boot; sole writer of each server's proc slot + the
    // frame allocator.
    unsafe {
        let image = crate::boot_image::BootImage::get();
        for (nr, elf) in image.iter() {
            // A negative proc-nr (`com::EXEC_ONLY_PROC_NR`) tags an archive
            // module that is not a boot server — it is packed only so
            // `SYS_EXEC` can resolve it by name (slice 4.7's `worker`), and it
            // has no proc/priv slot to load into. Skip it.
            if nr.get() < 0 {
                continue;
            }
            load_boot_server(nr, elf);
        }
    }

    // 3. Install the demo stubs A–D (`boot-stubs` feature, opt-in): build
    //    each address space, pre-delegate stub C to SCHED, install their priv
    //    slots, enqueue them, and dump a per-proc AS summary. With the feature
    //    off — the default — none of this is compiled: a boot of the servers,
    //    `init` and what it forks.
    // SAFETY: single-threaded boot; sole writer of the stub proc/priv slots and
    // the frame allocator; no other PROC_TABLE / RUNQ borrow is live here.
    #[cfg(feature = "boot-stubs")]
    unsafe {
        install_boot_stubs();
    }
}

/// Build a throwaway address space holding exactly one device leaf, tear it down
/// with the real `do_exit::teardown_addrspace`, and assert the outcome.
///
/// **Why this exists.** The only processes with a device mapping are TTY and the
/// virtio drivers, and none of them exits (a virtio driver's exit halts in
/// `do_exit`) — so without this, `teardown_addrspace`'s `prot.device` arm would
/// be dead code sitting on a live landmine. And the failure mode is not a leak: a
/// missing guard makes `free_frame` panic on the UART's PA, killing the kernel.
/// So the arm is exercised deterministically at boot, where a regression shows up
/// as `!!! KERNEL PANIC: free_frame: PA 0x9000000 is outside all USABLE regions`
/// (which `tests/qemu-boot.forbidden` catches) rather than never.
///
/// Prints `[devmap] selftest ok freed=0 devs=1` — deterministic, hence a boot
/// marker: only the L0/L1/L2/L3 *tables* are reclaimed (by `AddrSpace::destroy`,
/// not counted), and the single leaf is the device page.
///
/// SAFETY: single-threaded boot; the sole caller of the frame allocator and ASID
/// pool for its duration. Must run after `mm::init_from_limine_memmap` and
/// `mmu::init_device_attr_idx`.
unsafe fn device_teardown_selftest() {
    use crate::arch::aarch64::uart::Pl011;
    use core::fmt::Write;

    let aspace = AddrSpace::new().expect("selftest AddrSpace::new");
    let ttbr0_pa = aspace.ttbr0_pa;
    map_page_in(
        ttbr0_pa,
        TTY_UART_VA,
        crate::arch::aarch64::uart::PL011_PHYS_BASE as u64,
        Prot::DEVICE_RW,
    )
    .expect("selftest device map");

    // Take a real ASID so `teardown_addrspace` can flush and recycle it exactly
    // as it would for a dying proc. It lands back on the free list, so the first
    // boot server picks it up — which also exercises the recycle path.
    // SAFETY: single-threaded boot; sole accessor of the ASID pool.
    let asid = unsafe { alloc_asid() };

    // The tree is owned via `ttbr0_pa` from here; `teardown_addrspace`
    // reconstructs its own `AddrSpace` to destroy it, so don't let this value
    // destroy it first.
    #[allow(clippy::forget_non_drop)]
    core::mem::forget(aspace);

    let (freed, devs) = crate::system::do_exit::teardown_addrspace(ttbr0_pa, asid);
    assert!(
        freed == 0 && devs == 1,
        "device teardown selftest: freed={freed} devs={devs}, expected 0/1",
    );
    let _ = writeln!(
        Pl011::new(),
        "[devmap] selftest ok freed={freed} devs={devs}"
    );
}

/// Build the four demo stubs A–D and make them runnable — factored out of
/// [`userland_bootstrap`] so the whole battery drops behind one `#[cfg]`.
///
/// SAFETY: single-threaded boot; the sole writer of the stub proc/priv slots and
/// the frame allocator, with no other PROC_TABLE / RUNQ borrow live.
#[cfg(feature = "boot-stubs")]
unsafe fn install_boot_stubs() {
    // Build each stub. Sequential calls — each build_stub allocates
    // fresh frames + a fresh AddrSpace and writes its proc slot.
    // SAFETY: single-threaded boot; build_stub only touches its own
    // allocated state + the named proc slot.
    unsafe {
        build_stub(
            STUB_A_PROC_NR,
            Some(STUB_A_PRIV_ID),
            b'A',
            &_user_stub_a_start,
            &_user_stub_a_end,
            USER_CODE_VA_A,
            USER_STACK_VA_A,
            HeapWindow::EMPTY,
            false,
        );
        build_stub(
            STUB_B_PROC_NR,
            Some(STUB_B_PRIV_ID),
            b'B',
            &_user_stub_b_start,
            &_user_stub_b_end,
            USER_CODE_VA_B,
            USER_STACK_VA_B,
            HeapWindow::EMPTY,
            false,
        );
        build_stub(
            STUB_C_PROC_NR,
            Some(STUB_C_PRIV_ID),
            b'C',
            &_user_stub_c_start,
            &_user_stub_c_end,
            USER_CODE_VA_C,
            USER_STACK_VA_C,
            HeapWindow::EMPTY,
            false,
        );
        build_stub(
            STUB_D_PROC_NR,
            Some(STUB_D_PRIV_ID),
            b'D',
            &_user_stub_d_start,
            &_user_stub_d_end,
            USER_CODE_VA_D,
            USER_STACK_VA_D,
            // D issues `VM_BRK` to grow its heap and touches it (slice 3.5),
            // then `VM_MMAP`/`VM_MUNMAP` an anonymous region (slice 3.6). Faults
            // route to the VM server, which gates them on its region table. The
            // kernel `heap_window` fast path stays unused, so EMPTY.
            HeapWindow::EMPTY,
            false,
        );
    }

    // 3.5. Pre-delegate stub C to the user-space SCHED server (slice 4.3). C is
    //      a CPU-bound SYS_GETINFO loop, so it regularly exhausts its quantum,
    //      exercising the kernel → SCHED `SCHEDULING_NO_QUANTUM` → `SYS_SCHEDULE`
    //      round-trip. Every other proc stays kernel-scheduled (`scheduler ==
    //      NONE`), including SCHED itself (a scheduler must not schedule itself).
    //      This stands in for the `SCHEDULING_START` a real RS/PM will issue once
    //      they exist (slice 4.5/4.6); until then the kernel claims C directly.
    // SAFETY: single-threaded boot; sole borrow of stub C's slot.
    unsafe {
        let p = proc_slot_mut(STUB_C_PROC_NR).expect("stub C proc slot in range");
        p.scheduler = boot_endpoint(SCHED_PROC_NR);
    }

    // 4. Install priv slots — unchanged from slice 2.6.
    // SAFETY: single-threaded boot; sequential mutable borrows on
    // priv-table slots STUB_A..D_PRIV_ID.
    unsafe { install_stub_privs() };

    // 5. Enqueue the runnable stubs A–D. (The fork-loop stub E was retired in
    //    slice 4.8, when `init` took over fork/exec/wait as a real boot process;
    //    since pre-Phase-7 chunk 6 the battery `init` starts drives them.)
    // SAFETY: single-threaded boot; no other PROC_TABLE / RUNQ borrows
    // live at this point.
    unsafe {
        sched::enqueue(STUB_A_PROC_NR);
        sched::enqueue(STUB_B_PROC_NR);
        sched::enqueue(STUB_C_PROC_NR);
        sched::enqueue(STUB_D_PROC_NR);
    }

    // 6. One-shot diagnostic: dump per-proc (ttbr0_pa, asid) so the
    //    boot log proves each stub has its own distinct AS.
    //    SAFETY: single-threaded boot; read-only.
    unsafe { print_addrspace_summary() };
}

/// Load one boot server's ELF (`elf`) into a fresh address space, prime its
/// entry/stack registers, clear the boot `RTS_NO_PRIV` block, and enqueue it.
/// Generalizes the slice-3.4 `vm_bootstrap` over the MXBI archive (slice 4.2).
///
/// Unlike the hand-coded stubs (which use ad-hoc proc/priv slots), a boot server
/// occupies its *real* boot slot `nr`: `proc::init` → `init_boot_image` already
/// populated its name, priority, endpoint, and privilege slot (`trap_mask =
/// SRV_T` → RECEIVE ANY + SEND to any active slot; full `k_call_mask`). So this
/// fills in only the address space + EL0 entry state. No `install_*_priv` helper
/// is needed.
///
/// A freshly built user address space ready to become a proc's image: its
/// page-table root PA, ASID, program entry VA, and initial stack pointer.
/// Produced by [`load_exec_image`]; consumed by boot-server load and
/// `system::do_exec`.
pub(crate) struct ExecImage {
    pub ttbr0_pa: u64,
    pub asid: u8,
    pub entry: u64,
    /// Top of the image's stack range ([`USER_STACK_TOP`]). `exec` builds the
    /// SysV initial stack frame downward from here and points `sp_el0` at the
    /// frame's base; a boot server has no frame and starts with `sp_el0` here.
    pub sp_top: u64,
    /// VA the program headers are readable at, when a `PT_LOAD` maps them —
    /// `exec`'s `AT_PHDR`. See [`crate::boot_image::elf::LoadedElf::phdr_va`].
    pub phdr_va: Option<u64>,
    /// `e_phnum` / `e_phentsize` — `exec`'s `AT_PHNUM` / `AT_PHENT`.
    pub phnum: u16,
    pub phentsize: u16,
    /// Page-aligned first VA above the loaded image. `do_exec` returns it to PM,
    /// which forwards it to VM as the process's heap origin.
    pub image_end: u64,
}

/// Build a fresh address space from an ELF image: allocate the L0 root, load
/// the `PT_LOAD` segments (BSS satisfied for free — `alloc_frame` zeroes), map
/// [`USER_STACK_PAGES`] zeroed RW stack pages at [`USER_STACK_BASE`], and
/// allocate an ASID. The `AddrSpace` is `mem::forget`-ed — the page-table tree is
/// now owned via the returned `ttbr0_pa` (tear it down with the `do_exit`
/// teardown sequence, never `AddrSpace::destroy`). On failure any partial tree is
/// freed first so nothing leaks (the do_fork `copy_addrspace` contract).
///
/// The image arrives as an [`ElfSource`] rather than a slice as of slice 5.9:
/// boot passes `ElfSource::Bytes` over the MXBI archive, `do_exec` passes either
/// that or a `UserGrant` naming the buffer VFS staged and PM granted.
///
/// ## The errno is the loader's, not a blanket `ENOMEM`
///
/// Until 5.9 every failure here folded into `ENOMEM`, which was defensible while
/// the only images were build products: a malformed one was a build bug, not a
/// user error. exec-from-FS makes "these bytes are not an executable" an ordinary
/// runtime outcome, so the three cases are now told apart —
/// `Map(OutOfMemory)` → `ENOMEM` (the machine is out of frames), `Source` →
/// `EFAULT` (the granted buffer could not be read), everything else → `ENOEXEC`
/// (POSIX's answer, and what makes the battery's "stage `/etc/motd` and refuse it"
/// probe mean something).
///
/// The stack VA is shared by every image because each gets its own TTBR0, so the
/// same VA resolves to a distinct set of frames per proc — the same reasoning
/// that lets every `user.ld` share one load base.
///
/// SAFETY: single-threaded EL1; the sole caller of the frame allocator + ASID
/// pool for its duration. Must run after `mm::init_from_limine_memmap`.
pub(crate) unsafe fn load_exec_image(source: &ElfSource) -> Result<ExecImage, i32> {
    let mut aspace = AddrSpace::new().map_err(|_| ENOMEM)?;

    let loaded = match crate::boot_image::elf::load_into(source, &mut aspace) {
        Ok(l) => l,
        Err(e) => {
            // A brand rejection (M1, `elf::load_into`'s scan) is surfaced
            // before the load unwinds — the boot path panics right after
            // (`load_boot_server`'s "server image load failed"), and the exec
            // path answers `ENOEXEC`. `[brand]` is uncounted — a stable marker,
            // like `[efault]`. Other ElfErrors stay silent as before.
            {
                use crate::arch::aarch64::uart::Pl011;
                use core::fmt::Write;
                match e {
                    ElfError::MissingBrand => {
                        let _ = writeln!(Pl011::new(), "[brand] reject: missing");
                    }
                    ElfError::UnsupportedAbi(v) => {
                        let _ = writeln!(Pl011::new(), "[brand] reject: abi={v}");
                    }
                    _ => {}
                }
            }
            destroy_addrspace_with_leaves(aspace);
            return Err(elf_errno(e));
        }
    };

    // Stack: 16 zeroed RW pages, mapped eagerly; SP starts at the top.
    // `alloc_frame` zeroes, so the stack arrives clean without an explicit memset.
    for page in 0..USER_STACK_PAGES {
        let va = USER_STACK_BASE + (page * PAGE_SIZE) as u64;
        let stack_frame = match alloc_frame() {
            Some(f) => f,
            None => {
                destroy_addrspace_with_leaves(aspace);
                return Err(ENOMEM);
            }
        };
        if let Err(e) = aspace.map_page(va, stack_frame.addr(), Prot::RW_DATA) {
            // `map_page` failed before linking this leaf, so free the orphan
            // frame explicitly; the sweep below sees only the ones that linked.
            free_frame(stack_frame);
            destroy_addrspace_with_leaves(aspace);
            // Since exec-from-FS the image is an *input*, so `AlreadyMapped`
            // here means the file's own segments cover a stack VA — that is
            // `ENOEXEC` ("not an image this kernel will run"), not `ENOMEM`
            // ("out of frames"). Only a genuine allocator failure is the latter.
            return Err(elf_errno(ElfError::Map(e)));
        }
    }

    let ttbr0_pa = aspace.ttbr0_pa;
    // SAFETY: single-threaded EL1 context; sole accessor of the ASID pool.
    let asid = unsafe { alloc_asid() };
    // The page-table tree is durable via `ttbr0_pa`; don't run `destroy`.
    // `forget` (not drop) defends against a future `AddrSpace: Drop` freeing
    // the tree that stays live via `ttbr0_pa`.
    #[allow(clippy::forget_non_drop)]
    core::mem::forget(aspace);
    Ok(ExecImage {
        ttbr0_pa,
        asid,
        entry: loaded.entry,
        sp_top: USER_STACK_TOP,
        phdr_va: loaded.phdr_va,
        phnum: loaded.phnum,
        phentsize: loaded.phentsize,
        image_end: loaded.image_end,
    })
}

/// Map a loader failure onto the errno `SYS_EXEC` reports. See
/// [`load_exec_image`]'s note for why the three cases are kept apart.
fn elf_errno(e: ElfError) -> i32 {
    match e {
        ElfError::Map(MapError::OutOfMemory) => ENOMEM,
        ElfError::Source => EFAULT,
        _ => ENOEXEC,
    }
}

/// Free every mapped leaf frame of a partially-built address space, then the
/// tree itself. Used only on the [`load_exec_image`] error paths, before any
/// ASID is allocated — so unlike `do_exit::teardown_addrspace` there is nothing
/// to flush or recycle.
///
/// The `prot.device` guard is unreachable today — every device mapping in the
/// system (TTY's UART page and framebuffer, a virtio driver's register page) is
/// installed by [`load_boot_server`] *after* `load_exec_image` has
/// already returned successfully, so no error path here can see one. It is here
/// anyway because this is the leaf sweep that gets forgotten, and forgetting it
/// is a kernel panic (`free_frame` rejects a non-RAM PA), not a leak.
fn destroy_addrspace_with_leaves(aspace: AddrSpace) {
    let ttbr0_pa = aspace.ttbr0_pa;
    let _ = walk_leaves(ttbr0_pa, &mut |_va, pa, prot| {
        if !prot.device {
            free_frame(Frame::from_addr(pa));
        }
        Ok(())
    });
    aspace.destroy();
}

/// The page-table tree is durable via `Proc::ttbr0_pa` for the same reason as
/// [`build_stub`]: `load_exec_image` `mem::forget`s the `AddrSpace`.
///
/// SAFETY: single-threaded boot; the only writer of `nr`'s proc slot and the
/// frame allocator here. Must run after `mm::init_from_limine_memmap` and
/// before `sched::run`. `nr` must be a boot server already populated by
/// `init_boot_image` (blocked on `RTS_NO_PRIV`).
unsafe fn load_boot_server(nr: ProcNr, elf: &[u8]) {
    use crate::arch::aarch64::uart::Pl011;
    use core::fmt::Write;

    // SAFETY: single-threaded boot; sole caller of the frame allocator + ASID
    // pool at this point.
    let img = unsafe { load_exec_image(&ElfSource::Bytes(elf)) }.expect("server image load failed");

    // SAFETY: single-threaded boot; sole borrow of this server's slot.
    unsafe {
        let p = proc_slot_mut(nr).expect("server proc slot in range");
        p.regs.elr_el1 = img.entry;
        p.regs.sp_el0 = img.sp_top;
        p.regs.spsr_el1 = STUB_SPSR_EL0;
        p.ttbr0_pa = img.ttbr0_pa;
        p.asid = img.asid;
        p.next_ready = None;
        // Clear the boot RTS_NO_PRIV: the server now has an address space.
        p.rts_flags.store(0, Ordering::Relaxed);

        let name = core::str::from_utf8(&p.name)
            .unwrap_or("?")
            .trim_end_matches('\0');
        let _ = writeln!(
            Pl011::new(),
            "[as] {} nr={} ttbr0_pa={:#x} asid={} entry={:#x}",
            name,
            p.nr.get(),
            p.ttbr0_pa,
            p.asid,
            img.entry,
        );
    }

    // The TTY driver owns the PL011, and there is no way for it to ask for the
    // mapping: D1 deferred a VM-mediated `VMCTL_MAP_PHYS` to Phase 6, so the
    // kernel pre-maps the UART's MMIO page here — a one-off bring-up step exactly
    // like the stack page `load_exec_image` installs.
    //
    // Deliberately *not* inside `load_exec_image`: that helper is shared with
    // `system::do_exec`, so putting it there would hand a device window to every
    // binary any process ever exec'd.
    //
    // **No TLB maintenance is needed**, for two independent reasons: this address
    // space was built moments ago and has never been installed in TTBR0 (and a
    // recycled ASID is always clean — `teardown_addrspace` flushes before
    // `free_asid`), and `mmu::switch_ttbr0_with_asid`, which runs on TTY's first
    // schedule, already issues `isb; tlbi aside1; dsb ish; isb`. This is the same
    // reasoning the stack mapping above already relies on; do not diverge from it
    // here.
    if nr == TTY_PROC_NR {
        map_page_in(
            img.ttbr0_pa,
            TTY_UART_VA,
            crate::arch::aarch64::uart::PL011_PHYS_BASE as u64,
            Prot::DEVICE_RW,
        )
        .expect("TTY UART pre-map");
        // SAFETY: single-threaded boot; console write only.
        let _ = writeln!(
            Pl011::new(),
            "[devmap] tty va={:#x} pa={:#x} attr_idx={}",
            TTY_UART_VA,
            crate::arch::aarch64::uart::PL011_PHYS_BASE,
            mmu::device_attr_idx(),
        );

        // The allow-list follows the mapping (slice 6.1, spec I4): the kernel
        // decides which hardware a boot driver owns, so the one line TTY may
        // claim with `SYS_IRQCTL` is pushed here, beside the page that makes
        // that line's device reachable — the PL011's own SPI, INTID 33. The
        // driver cannot widen it, and `do_irqctl` checks it unconditionally.
        //
        // SAFETY: single-threaded boot. The proc-slot borrow ends inside this
        // statement (only the `priv_id` copy escapes), and `PRIV_TABLE` is a
        // different static, so the `&mut Priv` below overlaps no other borrow.
        let tty_priv_id = unsafe { proc_slot_mut(nr) }
            .and_then(|p| p.priv_id)
            .expect("TTY priv slot populated by init_boot_image");
        // SAFETY: as above — the sole live reference into `PRIV_TABLE`.
        let tty_priv = unsafe { priv_slot_mut(tty_priv_id) }.expect("TTY priv slot in range");
        tty_priv
            .irqs
            .try_push(crate::arch::aarch64::uart::PL011_INTID)
            .expect("TTY IRQ allow-list has room");

        // The framebuffer, when the kernel accepted one at boot (slice 6.7, spec
        // F3) or allocated the GPU surface (slice 6.10, G5): every page of it at
        // `FB_VA`. The UART page above answers the standing questions and they
        // apply unchanged — not in `load_exec_image`, no TLB maintenance. No
        // cache maintenance either: the kernel never reads or writes a firmware
        // framebuffer's pages, and the GPU surface's only kernel write is
        // `reserve_contiguous`'s zeroing through the cacheable HHDM, the same
        // memory type TTY's normal mapping has.
        //
        // **The mapping class follows the source**, because `map_page_in`
        // asserts `device ⇒ ¬RAM` and `¬device ⇒ RAM`:
        //
        // - **Firmware: always device, whatever the memory map calls the
        //   range** (phase decision H9). The device ⇒ ¬RAM assert holds by
        //   construction rather than by luck: the range mapped here is
        //   `Framebuffer::range`, the very range `mm::init_from_limine_memmap`
        //   subtracted from every usable entry before the first frame was
        //   handed out. Being device leaves, the pages are skipped by all five
        //   leaf sweeps (`map_page_in` lists them) and so can never reach
        //   `free_frame` — which is right, since they were never the
        //   allocator's.
        // - **GPU surface: normal `RW_DATA`** (G5). It is RAM from
        //   `reserve_contiguous`, so a device mapping would trip the assert;
        //   the renderer's aligned 32-bit volatile stores are correct on
        //   either. As normal leaves these pages *would* reach `free_frame` in a
        //   sweep — while the GPU may still be scanning them out — but TTY is a
        //   boot driver that never exits, execs or forks, and nothing unmaps
        //   its window. That is the DMA run's debt (T7), here without the
        //   guards: a TTY restart path must exempt the surface first.
        //
        // TTY is a boot driver and is never torn down; the sweeps' device arm
        // is what `device_teardown_selftest` exercises.
        //
        // The page count is `ceil(pitch * height / 4096)`, so the last page may
        // run past the framebuffer's final byte into whatever follows it (on
        // QEMU, firmware-reserved memory, or the rest of the surface's last
        // frame). TTY stores only below `pitch * height`.
        //
        // This gate and `do_getinfo`'s `GET_FRAMEBUFFER` gate must name the
        // same proc: the reply's VA means something only in the address space
        // mapped here.
        //
        // Every step `.expect()`s, for the ramdisk arm's reason: a non-advancing
        // loop must panic on `AlreadyMapped` here, not hand TTY one page of
        // screen.
        if let Some(crate::arch::aarch64::framebuffer::Accepted { fb, source }) =
            crate::arch::aarch64::framebuffer::accepted()
        {
            let window_pages = FB_WINDOW_SIZE / PAGE_SIZE as u64;
            assert!(
                fb.pages > 0 && fb.pages <= window_pages,
                "framebuffer of {} pages does not fit the {window_pages}-page window",
                fb.pages,
            );
            let prot = match source {
                FbSource::Firmware => Prot::DEVICE_RW,
                FbSource::Gpu => Prot::RW_DATA,
            };
            for page in 0..fb.pages {
                let off = page.checked_mul(PAGE_SIZE as u64).expect("fb offset");
                map_page_in(
                    img.ttbr0_pa,
                    FB_VA.checked_add(off).expect("fb VA"),
                    fb.pa.checked_add(off).expect("fb PA"),
                    prot,
                )
                .expect("TTY framebuffer pre-map");
            }
            let _ = writeln!(
                Pl011::new(),
                "[devmap] tty fb va={:#x} pages={} pa={:#x}",
                FB_VA,
                fb.pages,
                fb.pa,
            );
        }
    }

    // The `memory` driver gets the boot ramdisk mapped into its address space, in
    // the same spirit as TTY's UART page above and answering the same four
    // questions:
    //
    // **Why here and not in `load_exec_image`?** That helper is shared with
    // `system::do_exec`, so putting it there would hand a copy of the root
    // filesystem to every binary any process ever exec'd — and, symmetrically,
    // would make a driver that exec'd *lose* its ramdisk.
    //
    // **Why no TLB maintenance?** TTY's two reasons, unchanged: this address space
    // was built moments ago and has never been installed in TTBR0 (a recycled ASID
    // is clean — `teardown_addrspace` flushes before `free_asid`), and
    // `mmu::switch_ttbr0_with_asid` issues `isb; tlbi aside1; dsb ish; isb` on the
    // driver's first schedule.
    //
    // **Why no cache maintenance?** The kernel writes these bytes through the HHDM
    // alias and the driver reads them through its own mapping; both are Normal-WB,
    // so they are coherent by the architecture's own rules (this is the ordinary
    // aliasing every `load_exec_image` segment copy already relies on). And it is
    // *data*, never fetched as instructions, so none of `elf.rs`'s icache concern
    // applies.
    //
    // **Why this is not the TTY device-page problem.** These frames are ordinary
    // RAM mapped `Prot::RW_DATA`, so `prot.device` is false and they take the
    // normal `free_frame` path in all five leaf sweeps. No carve-out is involved
    // and none should be added.
    //
    // Everything here `.expect()`s. That is deliberate and load-bearing: a
    // `let _ = map_page_in(..)` would turn a non-advancing loop into a one-page
    // ramdisk with 255 leaked frames and a filesystem that reads as 255 copies of
    // block 0, whereas `.expect()` makes the second iteration panic on
    // `AlreadyMapped`. Likewise `alloc_frame()` must panic rather than skip a page:
    // this runs before `sched::run`, and a half-copied ramdisk is a corrupt
    // filesystem the driver would then serve for the whole boot.
    if nr == MEM_PROC_NR {
        let blob = crate::boot_image::BootImage::get()
            .module_by_name(ROOTFS_MODULE_NAME)
            .expect("the rootfs blob is packed into the MXBI archive by kernel/build.rs");
        assert!(!blob.is_empty(), "rootfs blob is empty");
        assert!(
            blob.len().is_multiple_of(PAGE_SIZE),
            "rootfs blob is not a whole number of pages"
        );
        assert!(
            blob.len() as u64 <= RAMDISK_WINDOW_SIZE,
            "rootfs blob does not fit the ramdisk VA window"
        );

        let pages = blob.len() / PAGE_SIZE;
        for page in 0..pages {
            let frame = alloc_frame().expect("ramdisk frame alloc failed");
            // SAFETY: the frame was just allocated, so it is exclusively ours and
            // not yet mapped into any address space; `phys_to_hhdm` gives the
            // kernel's linear alias of it, valid for `PAGE_SIZE` bytes.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    blob.as_ptr().add(page * PAGE_SIZE),
                    crate::mm::phys_to_hhdm(frame.addr()),
                    PAGE_SIZE,
                );
            }
            map_page_in(
                img.ttbr0_pa,
                RAMDISK_VA + (page * PAGE_SIZE) as u64,
                frame.addr(),
                Prot::RW_DATA,
            )
            .expect("ramdisk page map");
        }

        // SAFETY: single-threaded boot; console write only.
        let _ = writeln!(
            Pl011::new(),
            "[ramdisk] mem va={:#x} len={} pages={}",
            RAMDISK_VA,
            blob.len(),
            pages,
        );
    }

    // A boot driver the virtio probe assigned a device gets that device's register
    // page, its interrupt line and its DMA run (slice 6.2, spec T5-T7). The TTY and
    // ramdisk arms above answer the four standing questions -- why not in
    // `load_exec_image`, why no TLB maintenance, why no cache maintenance, why the
    // RAM frames are not the device-page problem. The first three apply unchanged
    // here. The fourth applies to the mapping invariant (the run is RAM, so
    // `map_page_in`'s assert passes) but NOT to the run's lifetime: taking the
    // normal `free_frame` path is exactly the hazard, see the DEBT paragraph below.
    // Every step `.expect()`s for the ramdisk arm's reason: a half-built mapping
    // must panic before `sched::run`, not become a driver that faults later.
    //
    // The register page is `Prot::DEVICE_RW` at `VIRTIO_MMIO_PAGE_VA` (the driver
    // adds `in_page_off`, reported by `GET_VIRTIO_MMIO`) -- for an `Access::Mmio`
    // assignment only. A devio assignment (its page holds another present device,
    // slice 6.10 G2) maps no page and prints no `[devmap]` line: the driver
    // reaches its slot only through `SYS_DEVIO`. The allow-list is exactly
    // the assignment's one INTID (T6). The DMA run is the `DMA_RUN_PAGES` frames
    // `probe` reserved, already stamped, mapped `Prot::RW_DATA` at `DMA_VA`.
    //
    // DEBT (T7): `teardown_addrspace` and `VMCTL_PT_UNMAP` free every non-device
    // leaf, so a driver that exits or execs, or whose DMA page VM unmaps, would
    // free a DMA frame while the device may still hold the address. Nothing kills
    // or restarts boot drivers today, and three guards cover the paths anyway, each
    // keyed on `virtio_mmio::assignment`: `do_exit` and `do_exec` `assert!` (a
    // halt), and `do_vmctl::pt_unmap` returns `EPERM` for a vaddr in the DMA window
    // (VM can be told no). Removing them requires a device-reset path (Status
    // register written 0) that runs before the run is freed, or exempting the run
    // from the leaf sweeps.
    if let Some(dev) = assignment(nr) {
        let mapped = dev.access == Access::Mmio;
        if mapped {
            map_page_in(
                img.ttbr0_pa,
                VIRTIO_MMIO_PAGE_VA,
                dev.page_pa,
                Prot::DEVICE_RW,
            )
            .expect("virtio register page pre-map");
        }

        // SAFETY: single-threaded boot. The proc-slot borrow ends inside this
        // statement (only the `priv_id` copy escapes), and `PRIV_TABLE` is a
        // different static, so the `&mut Priv` below overlaps no other borrow.
        let drv_priv_id = unsafe { proc_slot_mut(nr) }
            .and_then(|p| p.priv_id)
            .expect("virtio driver priv slot populated by init_boot_image");
        // SAFETY: as above -- the sole live reference into `PRIV_TABLE`.
        let drv_priv = unsafe { priv_slot_mut(drv_priv_id) }.expect("driver priv slot in range");
        drv_priv
            .irqs
            .try_push(dev.intid)
            .expect("virtio driver IRQ allow-list has room");

        for page in 0..DMA_RUN_PAGES {
            let off = page.checked_mul(PAGE_SIZE as u64).expect("DMA offset");
            map_page_in(
                img.ttbr0_pa,
                DMA_VA.checked_add(off).expect("DMA VA"),
                dev.dma_pa.checked_add(off).expect("DMA PA"),
                Prot::RW_DATA,
            )
            .expect("virtio DMA page map");
        }

        // SAFETY: single-threaded boot; console write only. The name borrow is
        // read-only and ends with the statement.
        unsafe {
            let p = proc_slot_mut(nr).expect("server proc slot in range");
            let name = core::str::from_utf8(&p.name)
                .unwrap_or("?")
                .trim_end_matches('\0');
            let mut uart = Pl011::new();
            if mapped {
                let _ = writeln!(
                    uart,
                    "[devmap] {} va={:#x} pa={:#x} intid={}",
                    name,
                    VIRTIO_MMIO_PAGE_VA
                        .checked_add(dev.in_page_off)
                        .expect("virtio register VA"),
                    dev.page_pa
                        .checked_add(dev.in_page_off)
                        .expect("virtio register PA"),
                    dev.intid,
                );
            }
            let _ = writeln!(
                uart,
                "[dma] {} va={:#x} pages={} pa={:#x}",
                name, DMA_VA, DMA_RUN_PAGES, dev.dma_pa,
            );
        }
    }

    // SAFETY: single-threaded boot; no other PROC_TABLE / RUNQ borrow is live.
    unsafe { sched::enqueue(nr) };
}

/// Build one stub's address space: allocate L0 + code + stack frames,
/// copy the stub blob into the code frame, install RX/RW mappings, and
/// write `(ttbr0_pa, asid)` into the proc slot.
///
/// `aspace` is intentionally `mem::forget`-ed at the end: the page-table
/// tree is now owned by the proc (via its `ttbr0_pa`); the kernel will
/// only reach into it again via HHDM walks. `AddrSpace::destroy` would
/// recursively free every L1/L2/L3 frame plus the L0 root, which is
/// exactly what we don't want.
///
/// SAFETY: single-threaded boot; this is the only writer of `nr`'s proc
/// slot. `stub_start..stub_end` must be a valid contiguous rodata range
/// in the kernel image; the linker guarantees both.
#[cfg(feature = "boot-stubs")]
// Boot-time stub setup fans many independent parameters into one proc slot;
// bundling them into a struct would add ceremony without clarity.
#[allow(clippy::too_many_arguments)]
unsafe fn build_stub(
    nr: ProcNr,
    priv_id: Option<PrivId>,
    id: u8,
    stub_start: *const u8,
    stub_end: *const u8,
    code_va: u64,
    stack_va: u64,
    heap_window: HeapWindow,
    frozen: bool,
) {
    // Per-proc page-table tree. AddrSpace::new allocates and zeroes the
    // L0 root via the frame allocator.
    let mut aspace = AddrSpace::new().expect("AddrSpace::new failed during userland_bootstrap");
    let ttbr0_pa = aspace.ttbr0_pa;

    // Code frame: allocate, copy stub bytes in via HHDM, flush I-cache,
    // map RO + EL0-executable.
    let code_frame = alloc_frame().expect("code frame alloc failed during userland_bootstrap");
    // SAFETY: stub_start/stub_end are rodata symbols inside the kernel
    // image; the new code frame is exclusively ours (just allocated, not
    // yet mapped into any AS) and HHDM-mapped.
    unsafe { copy_stub_into_frame(code_frame, stub_start, stub_end) };
    aspace
        .map_page(code_va, code_frame.addr(), Prot::RO_CODE)
        .expect("map_page(code) during userland_bootstrap");

    // Stack frame: zeroed by `alloc_frame`, mapped RW + EL0-no-execute.
    let stack_frame = alloc_frame().expect("stack frame alloc failed during userland_bootstrap");
    aspace
        .map_page(stack_va, stack_frame.addr(), Prot::RW_DATA)
        .expect("map_page(stack) during userland_bootstrap");

    // Hand the AddrSpace's root over to the proc slot.
    // SAFETY: single-threaded boot; this is the only `&mut Proc` borrow
    // at this nr right now.
    let asid = unsafe { alloc_asid() };
    unsafe {
        let p = proc_slot_mut(nr).expect("stub proc slot in range");
        populate_stub_slot(
            p,
            nr,
            priv_id,
            id,
            code_va,
            stack_va + PAGE_SIZE as u64,
            ttbr0_pa,
            asid,
            heap_window,
            frozen,
        );
    }

    // The page-table tree is durable via `ttbr0_pa`. Drop the AddrSpace
    // value without running its (no-op-today, but defensively forget'd)
    // destructor — leaving `AddrSpace::destroy` reserved for exit/exec
    // paths that actually want to tear an AS down.
    #[allow(clippy::forget_non_drop)]
    core::mem::forget(aspace);
}

/// Copy `[stub_start, stub_end)` into `frame` (resolved via HHDM) and
/// flush the I-cache so the upcoming EL0 fetch sees the new bytes.
///
/// SAFETY: `frame` must be exclusively owned (not yet mapped anywhere)
/// and the HHDM mapping for its PA must be live. `stub_start..stub_end`
/// must be a valid byte range in the kernel image.
#[cfg(feature = "boot-stubs")]
unsafe fn copy_stub_into_frame(frame: Frame, stub_start: *const u8, stub_end: *const u8) {
    // SAFETY: end >= start by linker layout; offset_from is well-defined
    // on a single rodata symbol pair.
    let len = unsafe { stub_end.offset_from(stub_start) } as usize;
    assert!(len > 0 && len <= PAGE_SIZE);
    // SAFETY: caller's invariants hold; we have the sole pointer to this
    // frame, and HHDM is the only mapping.
    unsafe {
        let dst = phys_to_hhdm(frame.addr());
        core::ptr::copy_nonoverlapping(stub_start, dst, len);
        flush_icache_range(dst as u64, len);
    }
}

/// Write all per-stub fields into `p`. Extends slice 2.5's helper with
/// `ttbr0_pa` and `asid` — the rest mirrors slice 2.6.
#[cfg(feature = "boot-stubs")]
// Per-stub slot fields are independent scalars; a struct would not clarify them.
#[allow(clippy::too_many_arguments)]
fn populate_stub_slot(
    p: &mut Proc,
    nr: ProcNr,
    priv_id: Option<PrivId>,
    id: u8,
    entry_va: u64,
    stack_top: u64,
    ttbr0_pa: u64,
    asid: u8,
    heap_window: HeapWindow,
    frozen: bool,
) {
    // Name: `id` followed by "-stub\0..." padding. `name[0]` is what the
    // kernel's traces print for the stub, and what the clock tick handler
    // prints per tick in a `tick-trace` build.
    p.name = [0; 16];
    p.name[0] = id;
    p.name[1] = b'-';
    p.name[2] = b's';
    p.name[3] = b't';
    p.name[4] = b'u';
    p.name[5] = b'b';

    p.nr = nr;
    p.endpoint = boot_endpoint(nr);
    p.priv_id = priv_id;
    p.priority = crate::proc::table::SRV_Q;
    // 5 ticks per quantum = 50 ms at 100 Hz.
    p.quantum_ms = 5;
    p.quantum_left = p.quantum_ms as u64;

    // EL0 entry state.
    p.regs.elr_el1 = entry_va;
    p.regs.sp_el0 = stack_top;
    p.regs.spsr_el1 = STUB_SPSR_EL0;

    // Per-proc address space. Stored on the slot; the scheduler reads
    // both on every EL1 → EL0 transition.
    p.ttbr0_pa = ttbr0_pa;
    p.asid = asid;

    // Kernel-resolved heap window (slice 3.2). Empty for A/B/C.
    p.page_fault_state = crate::proc::PageFaultState::EMPTY;
    p.heap_window = heap_window;

    // Run-queue link starts cleared — `sched::enqueue` sets it.
    p.next_ready = None;

    // Mark runnable — or, for a frozen stub (E), leave it blocked awaiting a
    // privilege: RTS_NO_PRIV is the same "built but not yet privileged" state
    // a forked child will hold in 4.6, cleared by `SYS_PRIVCTL`. The address
    // space above is fully built either way, so `schedule_next`'s
    // ttbr0/asid asserts hold whenever the proc first becomes runnable.
    let rts = if frozen { RTS_NO_PRIV } else { 0 };
    p.rts_flags.store(rts, Ordering::Relaxed);
}

/// Install priv slots for A, B, C. Unchanged from slice 2.6.
///
/// SAFETY: single-threaded boot; touches priv-table slots `STUB_A_PRIV_ID`,
/// `STUB_B_PRIV_ID` and `STUB_C_PRIV_ID` sequentially.
#[cfg(feature = "boot-stubs")]
unsafe fn install_stub_privs() {
    // SAFETY: sequential mutable borrow.
    unsafe {
        install_one_stub_priv(STUB_A_PRIV_ID, STUB_A_PROC_NR, STUB_B_PRIV_ID);
    }
    // SAFETY: A's borrow has been dropped.
    unsafe {
        install_one_stub_priv(STUB_B_PRIV_ID, STUB_B_PROC_NR, STUB_A_PRIV_ID);
    }
    // SAFETY: B's borrow has been dropped.
    unsafe {
        install_stub_c_priv();
    }
    // SAFETY: C's borrow has been dropped.
    unsafe {
        install_stub_d_priv();
    }
}

/// Install stub C's priv slot. Differs from the A/B helper: trap_mask =
/// USR_T (SENDREC only), ipc_to opened just to SYSTEM, k_call_mask
/// opened just to `SYS_GETINFO`.
///
/// SAFETY: single-threaded boot; mutates only priv-table slot
/// `STUB_C_PRIV_ID`.
#[cfg(feature = "boot-stubs")]
unsafe fn install_stub_c_priv() {
    let system_priv_id = {
        // SAFETY: read-only snapshot; no live `&mut Proc` here.
        let table = unsafe { proc_table_ref() };
        let idx = proc_index(SYSTEM).expect("SYSTEM in proc table");
        table[idx]
            .priv_id
            .expect("SYSTEM priv populated by proc::init")
    };

    // SAFETY: priv index in-range; no overlapping reference held.
    let pr: &mut Priv =
        unsafe { priv_slot_mut(STUB_C_PRIV_ID).expect("stub C priv slot in range") };
    pr.id = STUB_C_PRIV_ID;
    pr.proc_nr = Some(STUB_C_PROC_NR);
    pr.flags = SYS_PROC | BILLABLE | PREEMPTIBLE;
    pr.trap_mask = USR_T;
    pr.ipc_to.fill(0);
    set_sys_bit(&mut pr.ipc_to, system_priv_id);
    pr.k_call_mask.fill(0);
    set_call_bit(&mut pr.k_call_mask, (SYS_GETINFO - KERNEL_CALL) as usize);
    pr.notify_pending.fill(0);
    pr.asyn_pending.fill(0);
    pr.sig_mgr = boot_endpoint(RS_PROC_NR);
}

/// Install stub D's priv slot (slice 3.5/3.6). D drives `brk` and, since slice
/// 3.6, `mmap`/`munmap`: it issues `VM_BRK` / `VM_MMAP` / `VM_MUNMAP` SENDRECs to
/// the VM server, then touches the regions it created. All three ride the same
/// D→VM edge, so D gets `trap_mask = USR_T` (SENDREC only, like stub C) with
/// `ipc_to` opened to VM's priv slot and nothing else. `k_call_mask` stays
/// empty — D never calls the kernel directly; it talks to VM, and its page
/// faults reach VM via the kernel (`mini_pf_send`, which performs no permission
/// check).
///
/// VM's own `ipc_to` was filled by `init_boot_image` only for the active boot
/// priv slots `[0, n_active)` (0..21); stub D's slot is `STUB_D_PRIV_ID` (25), so VM cannot
/// reply to D's SENDREC out of the box. This helper also opens that reverse
/// direction (VM → D) as a separate, sequential priv-slot borrow.
///
/// SAFETY: single-threaded boot; mutates priv-table slots `STUB_D_PRIV_ID`
/// and VM's slot, one mutable borrow at a time.
#[cfg(feature = "boot-stubs")]
unsafe fn install_stub_d_priv() {
    // Resolve VM's priv id from a read-only snapshot (mirrors stub C resolving
    // SYSTEM). No live `&mut Proc`/`&mut Priv` is held here.
    let vm_priv_id = {
        let table = unsafe { proc_table_ref() };
        let idx = proc_index(VM_PROC_NR).expect("VM in proc table");
        table[idx].priv_id.expect("VM priv populated by proc::init")
    };

    // Stub D's own priv slot: SENDREC to VM, nothing else.
    // SAFETY: priv index in-range; no overlapping reference held.
    {
        let pr: &mut Priv =
            unsafe { priv_slot_mut(STUB_D_PRIV_ID).expect("stub D priv slot in range") };
        pr.id = STUB_D_PRIV_ID;
        pr.proc_nr = Some(STUB_D_PROC_NR);
        pr.flags = SYS_PROC | BILLABLE | PREEMPTIBLE;
        pr.trap_mask = USR_T;
        pr.ipc_to.fill(0);
        set_sys_bit(&mut pr.ipc_to, vm_priv_id);
        pr.k_call_mask.fill(0);
        pr.notify_pending.fill(0);
        pr.asyn_pending.fill(0);
        pr.sig_mgr = boot_endpoint(RS_PROC_NR);
    }

    // Open VM → D so VM can reply to D's SENDREC. Separate borrow: D's `&mut
    // Priv` above has been dropped.
    // SAFETY: priv index in-range; no overlapping reference held.
    {
        let vm_pr: &mut Priv = unsafe { priv_slot_mut(vm_priv_id).expect("VM priv slot in range") };
        set_sys_bit(&mut vm_pr.ipc_to, STUB_D_PRIV_ID);
    }
}

/// Set the per-stub priv slot. `peer_priv_id` is the only target the
/// stub is permitted to send/notify (encoded as a single bit in
/// `ipc_to`).
///
/// SAFETY: single-threaded boot; mutates only the priv slot at `id`.
#[cfg(feature = "boot-stubs")]
unsafe fn install_one_stub_priv(id: PrivId, owner: ProcNr, peer_priv_id: PrivId) {
    // SAFETY: priv index in-range; no overlapping reference held.
    let pr: &mut Priv = unsafe { priv_slot_mut(id).expect("stub priv slot in range") };
    pr.id = id;
    pr.proc_nr = Some(owner);
    pr.flags = SYS_PROC | BILLABLE | PREEMPTIBLE;
    pr.trap_mask = SRV_T;
    pr.ipc_to.fill(0);
    set_sys_bit(&mut pr.ipc_to, peer_priv_id);
    pr.k_call_mask.fill(0);
    pr.notify_pending.fill(0);
    pr.asyn_pending.fill(0);
    pr.sig_mgr = boot_endpoint(RS_PROC_NR);
}

/// Print one line per stub showing its `(ttbr0_pa, asid)`. Run once at
/// the end of `userland_bootstrap`; proves each stub has a distinct
/// per-proc address space.
///
/// SAFETY: single-threaded boot; read-only borrows on proc slots 16..=19.
#[cfg(feature = "boot-stubs")]
unsafe fn print_addrspace_summary() {
    use crate::arch::aarch64::uart::Pl011;
    use core::fmt::Write;
    let mut uart = Pl011::new();
    let _ = writeln!(uart);
    for &nr in &[
        STUB_A_PROC_NR,
        STUB_B_PROC_NR,
        STUB_C_PROC_NR,
        STUB_D_PROC_NR,
    ] {
        // SAFETY: sequential read-only borrow of the slot; no other
        // reference held while we read.
        let p = unsafe { proc_slot_mut(nr).expect("stub slot in range") };
        let _ = writeln!(
            uart,
            "[as] stub {} nr={} ttbr0_pa={:#x} asid={}",
            p.name[0] as char,
            p.nr.get(),
            p.ttbr0_pa,
            p.asid,
        );
    }
}

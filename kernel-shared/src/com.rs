// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Process counts and well-known endpoints.
//!
//! Kernel tasks (`ASYNCM`, `IDLE`, `CLOCK`, `SYSTEM`, `HARDWARE`) live at
//! negative process numbers; system servers and other user-space processes
//! live at non-negative process numbers in the order they boot. The set of
//! kernel tasks follows MINIX 3 `include/minix/com.h`; the user-space proc
//! numbering does not — see the boot-image section below.

use crate::endpoint::{ENDPOINT_SLOT_TOP, Endpoint, ProcNr, make_endpoint};

/// Number of kernel tasks (slots with negative proc-numbers).
pub const NR_TASKS: usize = 5;
/// Number of user-process slots in the process table.
pub const NR_PROCS: usize = 1024;
/// Number of slots in the privilege table — system (privileged) processes.
pub const NR_SYS_PROCS: usize = 64;

// NR_PROCS must not grow into the sentinel range (ANY/NONE/SELF live at
// ENDPOINT_SLOT_TOP, -1, -2). Raising NR_PROCS past this bound would alias
// a real endpoint with a sentinel.
const _: () = assert!(NR_PROCS < (ENDPOINT_SLOT_TOP.get() as usize) - 2);

// ---------------------------------------------------------------------------
// Kernel tasks — negative proc-numbers.
// ---------------------------------------------------------------------------

/// Asynchronous-message driver (kernel pseudo-task).
pub const ASYNCM: ProcNr = ProcNr::new(-5);
/// Idle task (runs when nothing else is runnable).
pub const IDLE: ProcNr = ProcNr::new(-4);
/// Clock task (kernel pseudo-task for timer-driven work).
pub const CLOCK: ProcNr = ProcNr::new(-3);
/// System task (handles `SYS_*` kernel calls).
pub const SYSTEM: ProcNr = ProcNr::new(-2);
/// Hardware-interrupt pseudo-task (source endpoint for IRQ notifications).
pub const HARDWARE: ProcNr = ProcNr::new(-1);

// ---------------------------------------------------------------------------
// Well-known user-space servers — generation 0 at boot.
//
// minix.rs boot image: renumbered contiguously from 0. Differs from MINIX
// 3, which scatters slots (no slot 7) and places SCHED at 4. LOG is not
// statically slotted in minix.rs — RS spawns it on demand.
// ---------------------------------------------------------------------------

pub const PM_PROC_NR: ProcNr = ProcNr::new(0);
pub const VFS_PROC_NR: ProcNr = ProcNr::new(1);
pub const RS_PROC_NR: ProcNr = ProcNr::new(2);
pub const MEM_PROC_NR: ProcNr = ProcNr::new(3);
pub const TTY_PROC_NR: ProcNr = ProcNr::new(4);
pub const DS_PROC_NR: ProcNr = ProcNr::new(5);
pub const MFS_PROC_NR: ProcNr = ProcNr::new(6);
pub const VM_PROC_NR: ProcNr = ProcNr::new(7);
pub const PFS_PROC_NR: ProcNr = ProcNr::new(8);
pub const SCHED_PROC_NR: ProcNr = ProcNr::new(9);
pub const INIT_PROC_NR: ProcNr = ProcNr::new(10);

// The virtio driver slots, appended after init: four reserved together in slice
// 6.2 and the GPU's added by slice 6.10 (G1). Each is a boot-image row with its
// own proc number so a driver binary only has to be packed under the matching
// name; until it is, the slot stays blocked on `RTS_NO_PRIV` like
// `PFS_PROC_NR`. virtio `DeviceID`s: blk 2, console 3, input 18, net 1, gpu 16.

/// virtio-blk driver (`DeviceID` 2) — `drivers/virtio-blk`, slice 6.2.
pub const VBLK_PROC_NR: ProcNr = ProcNr::new(11);
/// virtio-console driver (`DeviceID` 3) — slice 6.6.
pub const VCON_PROC_NR: ProcNr = ProcNr::new(12);
/// virtio-input driver (`DeviceID` 18) — slice 6.8.
pub const VINPUT_PROC_NR: ProcNr = ProcNr::new(13);
/// virtio-net driver (`DeviceID` 1) — slice 6.9.
pub const VNET_PROC_NR: ProcNr = ProcNr::new(14);
/// virtio-gpu driver (`DeviceID` 16) — slice 6.10, which added the slot (G1)
/// rather than reserving it with the other four.
pub const VGPU_PROC_NR: ProcNr = ProcNr::new(15);

/// One past the highest boot-image proc-number: the last slot allocated from
/// the boot image is `VGPU_PROC_NR`, the final virtio driver (`init` is no
/// longer last — the drivers are appended after it).
pub const NR_BOOT_PROCS: usize = (VGPU_PROC_NR.get() as usize) + 1;

// Compile-time guarantees that the proc tables can hold every boot process.
const _: () = assert!(NR_PROCS >= NR_BOOT_PROCS);
const _: () = assert!(NR_SYS_PROCS >= NR_BOOT_PROCS);

// ---------------------------------------------------------------------------
// Phase-4 demo stubs — hand-installed EL0 programs just past the boot image.
//
// Slices 2.x-4.x install tiny assembly stubs (kernel `arch::aarch64::userland`)
// as live exercises for IPC, kernel calls, VM, and the PM signal path. PM's
// mproc table (slice 4.5) seeds them as user processes, so their proc numbers
// are shared here rather than kept kernel-private. Stub E — the fork/exec/wait
// demo — was retired in slice 4.8 when init (PID 1) took over that exercise as a
// real process; A–D remain as the live regression battery for the IPC
// primitives, SCHED delegation, and the VM page-fault / SIGSEGV paths, none of
// which the battery and its children exercise.
//
// Slots 16..=19 are reserved for the stubs regardless of the kernel/PM
// `boot-stubs` feature: with the feature on they are installed and seeded, off
// (the default) they are simply left empty for a clean boot. `NR_STUB_PROCS` (and
// hence `FORK_POOL_BASE`) is constant either way, so forked-child proc numbers
// don't shift — only whether 16..=19 are occupied does. (A new boot slot does
// shift them: 6.2's four driver slots moved the stubs to 15..=18, and 6.10's
// GPU slot to 16..=19, with the pool base at 20.)
// ---------------------------------------------------------------------------

/// Stub A — SENDREC ping loop to stub B.
pub const STUB_A_PROC_NR: ProcNr = ProcNr::new(16);
/// Stub B — RECEIVE/SEND echo peer of stub A.
pub const STUB_B_PROC_NR: ProcNr = ProcNr::new(17);
/// Stub C — `SYS_GETINFO(GET_WHOAMI)` kernel-call loop (SCHED-delegated).
pub const STUB_C_PROC_NR: ProcNr = ProcNr::new(18);
/// Stub D — brk/mmap/munmap VM client; deliberately faults out-of-region
/// after its munmap (slice 4.5) to exercise the SIGSEGV → PM kill path.
pub const STUB_D_PROC_NR: ProcNr = ProcNr::new(19);

/// Number of stub slots reserved just past the boot image (A–D; the fork-loop
/// stub E was retired in slice 4.8). Constant regardless of the `boot-stubs`
/// feature — the feature controls whether these slots are *occupied*, not the
/// reservation, so `FORK_POOL_BASE` (and forked-child proc numbers) stay stable.
pub const NR_STUB_PROCS: usize = 4;

// Stubs sit contiguously just past the boot image, well inside the proc table.
const _: () = assert!(STUB_A_PROC_NR.get() as usize == NR_BOOT_PROCS);
const _: () = assert!(STUB_D_PROC_NR.get() as usize == NR_BOOT_PROCS + NR_STUB_PROCS - 1);
const _: () = assert!((STUB_D_PROC_NR.get() as usize) < NR_PROCS);

/// Exclusive upper bound on the kernel proc numbers that the user-space servers
/// (PM, VM, SCHED, VFS) keep per-process state for. Every one of their tables
/// covers the same range `[0, NR_SERVED_PROCS)` — the boot procs
/// `[0, NR_BOOT_PROCS)`, the demo-stub slots, and the fork pool
/// `[NR_BOOT_PROCS + NR_STUB_PROCS, NR_SERVED_PROCS)`. Sizing PM's `mproc` table,
/// VM's `ClientRegions` table, SCHED's policy table, and VFS's descriptor rows
/// and park slots from this one constant (rather than independent numbers that
/// merely happen to agree) keeps them from silently skewing. Bounded above by
/// the kernel's user-proc range (`NR_PROCS`); the fork pool must be non-empty
/// above the boot + stub slots.
///
/// 64 since slice 7.2 (it was 32): a fork pool of 44 slots, 20 to 63, where
/// there were twelve. The pool's base did not move — it is the sum of the two
/// constants above, not a function of this one — so no forked child's proc
/// number did either. Nothing in the kernel is sized by it (the kernel's table
/// is `NR_PROCS`), and it is deliberately not in the generated C headers, so
/// raising it is not an ABI change.
pub const NR_SERVED_PROCS: usize = 64;

const _: () = assert!(NR_SERVED_PROCS <= NR_PROCS);
const _: () = assert!(NR_SERVED_PROCS > NR_BOOT_PROCS + NR_STUB_PROCS);

/// Sentinel `proc_nr` for an MXBI archive module that is **not** a boot server:
/// it is packed only so `SYS_EXEC` can resolve it by name (slice 4.7's `worker`
/// binary), and the boot loader skips any module with a negative proc number
/// (it has no proc/priv slot to load into). `kernel/build.rs` tags such records
/// with this value; the kernel-side skip lives in `userland`'s load loop.
pub const EXEC_ONLY_PROC_NR: i32 = -1;

/// Build a boot-time endpoint (generation 0) for a task or server.
pub const fn boot_endpoint(p: ProcNr) -> Endpoint {
    make_endpoint(0, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::{endpoint_gen, endpoint_proc};

    #[test]
    fn task_endpoints_have_negative_procs() {
        for p in [ASYNCM, IDLE, CLOCK, SYSTEM, HARDWARE] {
            assert!(p.is_task(), "task proc {p} should be negative");
        }
    }

    #[test]
    fn server_endpoints_distinct_and_nonnegative() {
        let servers = [
            PM_PROC_NR,
            VFS_PROC_NR,
            RS_PROC_NR,
            MEM_PROC_NR,
            TTY_PROC_NR,
            DS_PROC_NR,
            MFS_PROC_NR,
            VM_PROC_NR,
            PFS_PROC_NR,
            SCHED_PROC_NR,
            INIT_PROC_NR,
            VBLK_PROC_NR,
            VCON_PROC_NR,
            VINPUT_PROC_NR,
            VNET_PROC_NR,
            VGPU_PROC_NR,
        ];
        for &p in &servers {
            assert!(p.get() >= 0, "server proc {p} should be non-negative");
        }
        let mut seen = [false; NR_BOOT_PROCS];
        for &p in &servers {
            let i = p.get() as usize;
            assert!(!seen[i], "duplicate proc_nr {p}");
            seen[i] = true;
        }
    }

    #[test]
    fn boot_endpoint_roundtrips_for_tasks_and_servers() {
        for p in [SYSTEM, IDLE, CLOCK, PM_PROC_NR, VFS_PROC_NR, INIT_PROC_NR] {
            let e = boot_endpoint(p);
            assert_eq!(endpoint_gen(e), 0);
            assert_eq!(endpoint_proc(e), p);
        }
    }

    #[test]
    fn stub_procs_contiguous_past_boot_image() {
        // The demo stubs occupy the four slots just past the boot image, in
        // order and without duplicates; PM's mproc seeding depends on this.
        let stubs = [
            STUB_A_PROC_NR,
            STUB_B_PROC_NR,
            STUB_C_PROC_NR,
            STUB_D_PROC_NR,
        ];
        for (i, s) in stubs.iter().enumerate() {
            assert_eq!(s.get() as usize, NR_BOOT_PROCS + i);
        }
        assert_eq!(stubs.len(), NR_STUB_PROCS);
    }

    #[test]
    fn nr_boot_procs_covers_the_last_driver() {
        // The five virtio driver slots are appended after init, so the last boot
        // slot is `VGPU_PROC_NR` (slice 6.10, G1), not `INIT_PROC_NR`. Checked
        // statically too.
        const { assert!(NR_BOOT_PROCS == VGPU_PROC_NR.get() as usize + 1) };
        const { assert!(NR_BOOT_PROCS == 16) };
        const { assert!(VGPU_PROC_NR.get() == VNET_PROC_NR.get() + 1) };
    }

    #[test]
    fn the_stubs_and_the_fork_pool_moved_up_by_one() {
        // G1: the GPU's slot pushes the stubs to 16..=19 and the pool to 20.
        assert_eq!(STUB_A_PROC_NR.get(), 16);
        assert_eq!(STUB_D_PROC_NR.get(), 19);
        assert_eq!(NR_BOOT_PROCS + NR_STUB_PROCS, 20);
    }

    #[test]
    fn the_fork_pool_is_forty_four_slots_from_twenty() {
        // Slice 7.2 (Y5): the ceiling went from 32 to 64 and the pool from
        // twelve slots to 44. Its base is pinned beside it, because a marker
        // names the slots from 20 up and a base that moved would move them.
        const { assert!(NR_SERVED_PROCS == 64) };
        const { assert!(NR_BOOT_PROCS + NR_STUB_PROCS == 20) };
        const { assert!(NR_SERVED_PROCS - (NR_BOOT_PROCS + NR_STUB_PROCS) == 44) };
    }
}

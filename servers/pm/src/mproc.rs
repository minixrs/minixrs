// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! PM's process table (slice 4.5) — the minix.rs `mproc`.
//!
//! Modeled on MINIX 3 `servers/pm/mproc.h`: a static table indexed by the
//! *same* process number as the kernel's proc table, each entry carrying the
//! POSIX-visible identity (pid, parent) the kernel deliberately knows nothing
//! about. MINIX seeds it from `sys_getimage`; minix.rs seeds it from the
//! shared boot-image constants in `kernel-shared::com` — same information,
//! no kernel call needed while the boot layout is static.
//!
//! Seeding (mirrors MINIX `pm_init`): PM is pid 0 and its own parent; INIT is
//! pid 1; every other boot server takes the next free pid in slot order with
//! RS as parent (RS itself is parented to PM so no server is its own
//! ancestor); the demo stubs, when the opt-in `boot-stubs` feature installs
//! them, are ordinary user processes parented to INIT. Boot servers and INIT
//! carry [`MF_PRIV_PROC`], which both kill paths refuse to terminate —
//! delivering signals *to* system processes (MINIX's sig2mess) waits for a
//! consumer (RS restarts).
//!
//! **An entry names its parent by pid, not by slot** ([`MProc::parent`]). A
//! slot is recycled by the next fork and a pid is the process's identity, so a
//! process forked into a dead parent's slot is a stranger to that parent's
//! children. A death hands the dead process's live children to `init`
//! ([`INIT_PID`]) and frees its zombie ones ([`orphan_in`]), so no entry is
//! left naming a pid that is gone.
//!
//! **A fork's pid comes from a counter that only steps forward**
//! ([`Table::next_pid`], [`alloc_pid_in`]): each fork takes the next pid no
//! entry holds, up to [`PID_MAX`] and then round to 2 again. So the pid of a
//! process that has been reaped is not the next fork's, and names nobody
//! until the counter has gone all the way round.
//!
//! Table shape follows `vm/region.rs` / `ds/registry.rs`: a fixed-capacity
//! `UnsafeCell` static behind a `#[repr(transparent)]` newtype, with all
//! logic in pure `*_in` helpers that carry the host unit tests; the thin
//! wrappers reaching the static are the only `unsafe`. The entries and the
//! pid counter are one value, [`Table`], in that one cell: one borrow reaches
//! both.
//!
//! ## Decide, then do (pre-Phase-7 chunk 8)
//!
//! Everything PM's `PM_WAIT`, `PM_KILL` and kernel-signal paths need to know is
//! decided here, with no IPC: which child a `wait` takes ([`wait_in`]), what a
//! signal does to its target ([`disposition`], [`kill_decide_in`],
//! [`ksig_decide_in`]), what status the parent reads ([`status_exited`],
//! [`status_signaled`]), what becomes of a dead process's own children
//! ([`orphan_in`]), and whether a death wakes a blocked parent
//! ([`wake_parent_in`]). The two *deciders* for a termination take the table by
//! shared reference and change nothing: the slot becomes a zombie
//! ([`set_zombie_in`]) only after the caller's `SYS_EXIT` succeeded, so a
//! refused exit leaves a live `mproc` entry beside the live kernel proc.

use core::cell::UnsafeCell;

use minixrs_kernel_shared::callnr::{PM_WAIT_WCONTINUED, PM_WAIT_WNOHANG, PM_WAIT_WUNTRACED};
use minixrs_kernel_shared::com::{
    INIT_PROC_NR, NR_BOOT_PROCS, NR_SERVED_PROCS, NR_STUB_PROCS, PM_PROC_NR, RS_PROC_NR,
    boot_endpoint,
};
use minixrs_kernel_shared::endpoint::{Endpoint, ProcNr};
use minixrs_kernel_shared::error::{ECHILD, EINVAL, EPERM, ESRCH};
use minixrs_kernel_shared::signal::{
    NSIG, SIGCHLD, SIGCONT, SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU, SIGURG, SIGWINCH,
};

/// Table capacity. Slots `0..FORK_POOL_BASE` (= 20), reserved for boot servers
/// (including the five virtio driver slots 11..=15) plus demo stubs, are seeded
/// at init — though the stub slots 16..=19 are only *occupied* when the
/// `boot-stubs` feature is on, and it is off by default. The pool above that
/// ([`FORK_POOL_BASE`]`..NR_MPROCS`) is where 4.6's fork allocates children.
/// Sized from the shared [`NR_SERVED_PROCS`] ceiling so PM's mproc table, VM's
/// `ClientRegions` table, SCHED's policy table, and VFS's descriptor rows and
/// park slots cannot silently disagree.
pub const NR_MPROCS: usize = NR_SERVED_PROCS;

/// First slot fork may allocate. Boot servers + reserved stub slots own
/// `[0, FORK_POOL_BASE)`; forked children land in `[FORK_POOL_BASE, NR_MPROCS)`.
/// Constant regardless of `boot-stubs` (`NR_STUB_PROCS` is fixed), so child proc
/// numbers don't shift with the stubs — in a default boot slots 16..=19 are
/// just left empty. A child's slot index is also its kernel proc number, so this range
/// must stay within the kernel proc table and VM's `MAX_CLIENTS` cap (both hold).
pub const FORK_POOL_BASE: usize = NR_BOOT_PROCS + NR_STUB_PROCS;

// The fork pool must leave at least one slot above the boot + stub reservations.
const _: () = assert!(FORK_POOL_BASE < NR_MPROCS);

/// Entry holds a live process.
pub const MF_IN_USE: u8 = 1 << 0;
/// Boot system process (every boot server, and `init`) — the kill paths
/// refuse to terminate it: `EPERM` to a `PM_KILL` ([`kill_decide_in`]), an
/// acknowledge to a kernel-raised signal ([`ksig_decide_in`]).
pub const MF_PRIV_PROC: u8 = 1 << 1;
/// Terminated (a zombie): the process is gone at the kernel level (`SYS_EXIT`
/// ran) but its `mproc` slot is retained — holding the encoded status — until
/// its parent `wait()`s and reaps it, or dies without doing so: [`orphan_in`]
/// frees a dead parent's zombie children on the spot. Set by
/// [`set_zombie_in`], which every termination reaches *after* its `SYS_EXIT`
/// succeeded, with the status of an exit ([`status_exited`]) or of a death by
/// signal ([`status_signaled`]).
pub const MF_DEAD: u8 = 1 << 2;
/// This process is a parent blocked in `wait()` with no reapable child yet
/// ([`wait_in`] answered [`WaitAction::Block`]); [`MProc::wait_pid`] says which
/// child it waits for. When a matching child becomes a zombie,
/// [`wake_parent_in`] clears the flag and hands the caller what to reply. A
/// zombie never carries it ([`set_zombie_in`] clears it).
pub const MF_WAITING: u8 = 1 << 3;

/// [`MProc::wait_pid`] of a process that is not blocked in `wait()`. No child
/// can match it: the only pid 0 is PM, which is nobody's waited child.
pub const WAIT_NONE: i32 = 0;
/// [`MProc::wait_pid`] of a parent waiting for *any* child — what both `-1` and
/// `0` mean on the wire, there being no process groups. A specific child is its
/// pid, which is always above 0.
pub const WAIT_ANY: i32 = -1;

/// PM's own pid. PM is seeded as its own parent — the one entry whose
/// [`MProc::parent`] is its own pid.
const PM_PID: i32 = 0;
/// `init`'s pid: what [`seed_in`] gives it, and the parent [`orphan_in`] gives
/// a live process whose own parent died.
pub const INIT_PID: i32 = 1;

/// The highest pid a process can have — MINIX's `NR_PIDS`. PM-local: no
/// message, header or C program names it, and musl's `pid_t` is an `int` with
/// no bound of its own. The pid counter runs up to this and then wraps to
/// [`FIRST_COUNTED_PID`] ([`pid_after`]).
pub const PID_MAX: i32 = 30_000;
/// Where the pid counter wraps to: the lowest pid it can hand out, one past
/// `init`'s (MINIX wraps to `INIT_PID + 1` too). Pids 0 and 1 are PM's and
/// `init`'s for the whole boot and are never candidates. In practice the boot
/// servers hold the pids from here up for the whole boot as well, so a wrapped
/// counter walks past them to the first pid nobody holds.
const FIRST_COUNTED_PID: i32 = INIT_PID + 1;

// The counter's cycle is not empty, and it starts above PM's and `init`'s
// pids.
const _: () = assert!(PM_PID < INIT_PID && FIRST_COUNTED_PID < PID_MAX);

/// The `PM_WAIT` option bits PM accepts; any other bit is `EINVAL`.
const WAIT_OPTIONS: i32 = PM_WAIT_WNOHANG | PM_WAIT_WUNTRACED | PM_WAIT_WCONTINUED;

/// One `mproc` entry. The slot index *is* the kernel proc number, but once slots
/// recycle (4.6 fork/exit bump the endpoint generation) `boot_endpoint(slot)` no
/// longer identifies the occupant, so the generation-aware endpoint is stored
/// explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MProc {
    pub pid: i32,
    /// The parent's **pid** — never its slot, which the next fork may hand to
    /// a stranger. What `getppid` answers, and what [`is_child_of`] compares.
    pub parent: i32,
    /// Generation-aware endpoint of this process (from `SYS_FORK` for children,
    /// `boot_endpoint(slot)` for seeded boot/stub procs).
    pub endpoint: Endpoint,
    /// Encoded exit status stored while the process is a zombie (`MF_DEAD`).
    pub exit_status: i32,
    /// The child a parent blocked in `wait()` is waiting for: [`WAIT_ANY`] or a
    /// pid above 0. Meaningful only beside [`MF_WAITING`]; [`WAIT_NONE`]
    /// otherwise.
    pub wait_pid: i32,
    pub flags: u8,
}

impl MProc {
    pub const EMPTY: Self = Self {
        pid: 0,
        parent: 0,
        endpoint: 0,
        exit_status: 0,
        wait_pid: WAIT_NONE,
        flags: 0,
    };
}

/// PM's process table: the entries and the pid counter, one value so that one
/// `UnsafeCell` holds both and one borrow reaches both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    /// The entries, indexed by kernel proc number.
    procs: [MProc; NR_MPROCS],
    /// The pid the next fork is offered first ([`alloc_pid_in`]). Always in
    /// `FIRST_COUNTED_PID..=PID_MAX`. It only steps forward: a pid is offered
    /// again only after the counter has wrapped at [`PID_MAX`] and come round.
    next_pid: i32,
}

impl Table {
    /// Nothing seeded: every entry empty, the counter at the bottom of its
    /// cycle. [`seed_in`] fills both.
    const EMPTY: Self = Self {
        procs: [MProc::EMPTY; NR_MPROCS],
        next_pid: FIRST_COUNTED_PID,
    };
}

/// What a signal does to a process that has no handler for it — and nothing
/// has one, so this is the only disposition there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// The signal is discarded and the target carries on.
    Ignore,
    /// The target is terminated; its status names the signal.
    Terminate,
}

/// What a `PM_WAIT` does. See [`wait_in`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitAction {
    /// A matching zombie was reaped — its slot `slot` is **already free**.
    /// Reply `m_type = pid` with `status` in the payload.
    Reap { slot: usize, pid: i32, status: i32 },
    /// A matching child is alive and none is a zombie: the caller is now marked
    /// [`MF_WAITING`] for it. Send no reply; [`wake_parent_in`] produces it.
    Block,
    /// As [`WaitAction::Block`], but the caller passed `WNOHANG`: reply 0.
    /// Nothing was recorded.
    NoHang,
    /// Reply this errno (`EINVAL`, `ECHILD`). Nothing was changed.
    Err(i32),
}

/// The reply a death owes a blocked parent. See [`wake_parent_in`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wake {
    /// The woken parent's slot.
    pub parent_slot: usize,
    /// Where to send the reply: the parent's generation-aware endpoint.
    pub parent_endpoint: Endpoint,
    /// The reply's `m_type`: the reaped child's pid.
    pub child_pid: i32,
    /// The reply's status word.
    pub status: i32,
}

/// What a `PM_KILL` does. See [`kill_decide_in`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillDecision {
    /// Signal 0 against a live user process: reply `OK`, deliver nothing.
    Probe,
    /// A live user process and a signal the table ignores: reply `OK`, do
    /// nothing.
    Ignore,
    /// Terminate the process in `slot`, reachable at `endpoint`, and record
    /// `status` once its `SYS_EXIT` has succeeded.
    Terminate {
        slot: usize,
        endpoint: Endpoint,
        status: i32,
    },
    /// Reply this errno (`EINVAL`, `ESRCH`, `EPERM`).
    Err(i32),
}

/// What a kernel-raised signal set does to its target. See [`ksig_decide_in`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KsigDecision {
    /// Terminate the target and record `status` once `SYS_EXIT` has succeeded.
    Terminate { status: i32 },
    /// The target survives: `SYS_ENDKSIG` it and move on.
    Acknowledge,
}

/// Seed the table with the boot image and, when `stubs` is set, the demo
/// stubs. Pure; called once from PM's SEF init via [`seed`], which passes the
/// `boot-stubs` feature's state. `stubs` is a parameter rather than a `cfg` on
/// the loop below so the host tests drive both arms whichever way the crate was
/// built: the feature is off by default, and CI's test jobs build the default.
///
/// The pid counter is left one past the highest pid seeded, so a boot's first
/// fork is given 16, or 20 when the stubs hold 16..=19.
fn seed_in(table: &mut Table, stubs: bool) {
    let t = &mut table.procs;
    let pm = PM_PROC_NR.get() as usize;
    let rs = RS_PROC_NR.get() as usize;
    let init = INIT_PROC_NR.get() as usize;

    // Every seeded proc is at generation 0, so its endpoint is `boot_endpoint`
    // of its slot (= kernel proc number). Forked children later store the
    // generation-aware endpoint `SYS_FORK` hands back.
    let ep = |slot: usize| boot_endpoint(ProcNr::new(slot as i32));

    // The pid of the boot process in `slot`: PM is 0 and INIT is 1, wherever
    // their slots are; every other boot server takes the next free pid in slot
    // order, from 2.
    let boot_pid = |slot: usize| -> i32 {
        if slot == pm {
            PM_PID
        } else if slot == init {
            INIT_PID
        } else {
            2 + (0..slot).filter(|&s| s != pm && s != init).count() as i32
        }
    };
    let rs_pid = boot_pid(rs);

    // The boot image. Parents are pids: PM is its own (MINIX `pm_init` patches
    // itself the same way); RS's is PM, so no process is its own ancestor
    // besides PM; every other boot server's is RS, the root system process —
    // INIT's too.
    //
    // INIT is a real boot process as of slice 4.8 (the kernel loader makes it
    // runnable); it drives fork/exec/wait through PM. `MF_PRIV_PROC` keeps it
    // unkillable (correct for PID 1) — that flag gates only the kill path, not
    // fork/wait/getpid, so PM still serves it as an ordinary client. It
    // parents the demo stubs below, and every process whose parent dies.
    for (slot, e) in t.iter_mut().enumerate().take(NR_BOOT_PROCS) {
        *e = MProc {
            pid: boot_pid(slot),
            parent: if slot == pm || slot == rs {
                PM_PID
            } else {
                rs_pid
            },
            endpoint: ep(slot),
            exit_status: 0,
            wait_pid: WAIT_NONE,
            flags: MF_IN_USE | MF_PRIV_PROC,
        };
    }

    // Demo stubs (`boot-stubs` feature, opt-in): ordinary user processes,
    // parented to INIT, pids continuing past the boot servers and virtio driver
    // slots (slots 16..=19 → pids 16..=19). Skipped entirely when the feature is
    // off — the default — leaving 16..=19 empty to match the stub-free kernel;
    // `FORK_POOL_BASE` (20) is unaffected.
    if stubs {
        for (slot, e) in t
            .iter_mut()
            .enumerate()
            .skip(NR_BOOT_PROCS)
            .take(NR_STUB_PROCS)
        {
            *e = MProc {
                // The boot image took pids `0..NR_BOOT_PROCS`, one each, so
                // the next free pid is the stub's slot number.
                pid: slot as i32,
                parent: INIT_PID,
                endpoint: ep(slot),
                exit_status: 0,
                wait_pid: WAIT_NONE,
                flags: MF_IN_USE,
            };
        }
    }

    // The counter starts one past the highest pid seeded: 15 + 1 for the boot
    // image alone, 19 + 1 with the stubs.
    let highest = t
        .iter()
        .filter(|e| e.flags & MF_IN_USE != 0)
        .map(|e| e.pid)
        .max()
        .unwrap_or(INIT_PID);
    table.next_pid = pid_after(highest);
}

/// Look up `(pid, ppid)` for `slot`. `None` for out-of-range, unused, or dead
/// slots — the caller replies `ESRCH`. The parent's pid is the entry's own
/// field: no second entry is read.
fn getpid_in(t: &[MProc; NR_MPROCS], slot: usize) -> Option<(i32, i32)> {
    let e = t.get(slot)?;
    if e.flags & MF_IN_USE == 0 || e.flags & MF_DEAD != 0 {
        return None;
    }
    Some((e.pid, e.parent))
}

// ---------------------------------------------------------------------------
// Fork / exit / wait table management (slice 4.6b). All pure `*_in` helpers.
// ---------------------------------------------------------------------------

/// First free slot in the fork pool `[FORK_POOL_BASE, NR_MPROCS)`, or `None`
/// when the table is full (PM replies `EAGAIN`). MINIX `do_fork` scans `mproc`
/// the same way; the slot index becomes the child's kernel proc number.
fn alloc_slot_in(t: &[MProc; NR_MPROCS]) -> Option<usize> {
    (FORK_POOL_BASE..NR_MPROCS).find(|&slot| t[slot].flags == 0)
}

/// The pid after `pid` in the counter's cycle `FIRST_COUNTED_PID..=PID_MAX`:
/// `pid + 1`, and [`FIRST_COUNTED_PID`] (2) after [`PID_MAX`]. A `pid` outside
/// the cycle — below 2, or above `PID_MAX` — also answers 2, so the result is
/// always inside it and the addition cannot overflow.
const fn pid_after(pid: i32) -> i32 {
    if pid >= FIRST_COUNTED_PID && pid < PID_MAX {
        pid + 1
    } else {
        FIRST_COUNTED_PID
    }
}

/// True if `pid` may not be given to a new process: an in-use entry — **live
/// or zombie** — holds it. A zombie's pid is still its parent's to `wait` for,
/// so it counts; an empty slot's stored 0 does not.
///
/// **Slice 7.8 owes a second clause.** POSIX also forbids a new pid that is
/// the id of a live process *group* (J2 in `docs/plans/phase-7-userland.md`):
/// a group can outlive the process whose pid named it. `mproc` has no group id
/// yet, so there is nothing to compare; the slice that adds one extends this
/// function, which is the only place [`alloc_pid_in`] asks.
fn pid_in_use_in(t: &[MProc; NR_MPROCS], pid: i32) -> bool {
    t.iter().any(|e| e.flags & MF_IN_USE != 0 && e.pid == pid)
}

/// The first pid at or after `start`, in the counter's cycle, that `in_use`
/// does not claim; `None` when it claims every one.
///
/// Each of the cycle's `PID_MAX - 1` candidates (2..=`PID_MAX`: 29 999) is
/// asked about once, in order from `start` and wrapping at [`PID_MAX`]
/// ([`pid_after`]), so the loop ends whatever `in_use` answers. A `start`
/// outside the cycle is read as [`FIRST_COUNTED_PID`]. The predicate is a
/// parameter so the host tests can fill the cycle, which no table of
/// [`NR_MPROCS`] entries can.
fn first_free_pid(start: i32, in_use: impl Fn(i32) -> bool) -> Option<i32> {
    let mut pid = if (FIRST_COUNTED_PID..=PID_MAX).contains(&start) {
        start
    } else {
        FIRST_COUNTED_PID
    };
    for _ in FIRST_COUNTED_PID..=PID_MAX {
        if !in_use(pid) {
            return Some(pid);
        }
        pid = pid_after(pid);
    }
    None
}

/// The pid for the next fork: [`Table::next_pid`], or the first pid after it
/// that no entry holds ([`pid_in_use_in`]), wrapping past [`PID_MAX`] to 2.
/// The counter is left at the successor of the pid returned — wrapped the same
/// way — so the pid is not offered again until the counter has come all the
/// way round, **whether or not the fork it was taken for goes on to succeed**:
/// a pid taken and never given to a process is skipped, which costs nothing.
///
/// `None` when every pid in the cycle is held, and the counter is left where
/// it was. With [`NR_MPROCS`] entries and 29 999 candidates that cannot
/// happen; `fork` answers `EAGAIN` for it.
fn alloc_pid_in(t: &mut Table) -> Option<i32> {
    let pid = first_free_pid(t.next_pid, |pid| pid_in_use_in(&t.procs, pid))?;
    t.next_pid = pid_after(pid);
    Some(pid)
}

/// Populate a freshly forked child at `slot`. The caller passes the child's
/// `pid`, taken from [`alloc_pid_in`]; the parent's **pid**; and the
/// generation-aware endpoint `SYS_FORK` handed back.
fn set_child_in(
    t: &mut [MProc; NR_MPROCS],
    slot: usize,
    pid: i32,
    parent: i32,
    endpoint: Endpoint,
) {
    t[slot] = MProc {
        pid,
        parent,
        endpoint,
        exit_status: 0,
        wait_pid: WAIT_NONE,
        flags: MF_IN_USE,
    };
}

/// Mark the live process in `slot` a zombie (terminated, awaiting reap),
/// recording the encoded `status` ([`status_exited`] / [`status_signaled`]).
/// Call it only once the kernel proc is really gone — after a successful
/// `SYS_EXIT` — and follow it with [`orphan_in`] and then [`wake_parent_in`].
///
/// Returns whether it did anything. An empty or out-of-range slot is left
/// alone (marking it would strand it: [`alloc_slot_in`] only hands out slots
/// whose flags are 0), and so is a slot that is already a zombie, whose first
/// status stands.
///
/// **A zombie keeps no wait state.** A process blocked in `wait()` — a
/// `SENDREC` to PM that PM has not answered — can be killed; its `MF_WAITING`
/// and awaited pid are dropped here, so no later death tries to reply to it.
fn set_zombie_in(t: &mut [MProc; NR_MPROCS], slot: usize, status: i32) -> bool {
    let Some(e) = t.get_mut(slot) else {
        return false;
    };
    if !is_live(e) {
        return false;
    }
    e.exit_status = status;
    e.flags = (e.flags | MF_DEAD) & !MF_WAITING;
    e.wait_pid = WAIT_NONE;
    true
}

/// Release `slot` back to the free pool (fork rollback, or reaping a zombie).
fn cleanup_in(t: &mut [MProc; NR_MPROCS], slot: usize) {
    if let Some(e) = t.get_mut(slot) {
        *e = MProc::EMPTY;
    }
}

// ---------------------------------------------------------------------------
// Statuses, dispositions, wait by pid, kill (pre-Phase-7 chunk 8).
// ---------------------------------------------------------------------------

/// The status word of a process that called `exit(code)`: the low byte of
/// `code` in bits 8..16 and nothing in the low seven, which is what musl's
/// `WIFEXITED` tests and `WEXITSTATUS` reads (MINIX's `W_EXITCODE(code, 0)`).
pub const fn status_exited(code: i32) -> i32 {
    (code & 0xff) << 8
}

/// The status word of a process terminated by signal `sig`: the signal number
/// in the low seven bits and nothing above them — no exit code, no core-dump
/// bit — which is what musl's `WIFSIGNALED` tests and `WTERMSIG` reads.
pub const fn status_signaled(sig: i32) -> i32 {
    sig & 0x7f
}

/// The default disposition of `sig` — the only one, since nothing can install
/// a handler (spec P5).
///
/// `SIGCHLD`, `SIGURG`, `SIGWINCH` and `SIGCONT` are ignored, as POSIX defaults
/// them. The stop signals `SIGSTOP`, `SIGTSTP`, `SIGTTIN` and `SIGTTOU` are
/// **ignored too**: nothing can stop, and terminating on a stop signal would be
/// wrong. Every other number terminates, named in `kernel-shared::signal` or
/// not. The caller range-checks: this answers for any `i32`, and signal 0 (the
/// probe) is not a signal.
pub const fn disposition(sig: i32) -> Disposition {
    match sig {
        SIGCHLD | SIGURG | SIGWINCH | SIGCONT | SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU => {
            Disposition::Ignore
        }
        _ => Disposition::Terminate,
    }
}

/// The signal a pending-signal `bitmap` kills with: the lowest-numbered pending
/// signal whose disposition is to terminate, or `None` when every pending
/// signal is ignored (or none is pending).
///
/// The bitmap is the kernel's (`SYS_GETKSIG`): bit `n` is signal `n`, for `n`
/// in `1..NSIG`. Bit 0 is not a signal and is never read.
pub fn terminating_signal(bitmap: u32) -> Option<i32> {
    (1..NSIG as i32)
        .find(|&sig| bitmap & (1u32 << sig) != 0 && disposition(sig) == Disposition::Terminate)
}

/// True if `e` holds a live process: in use and not a zombie.
fn is_live(e: &MProc) -> bool {
    e.flags & (MF_IN_USE | MF_DEAD) == MF_IN_USE
}

/// True if the entry `e` is a child — live or zombie — of the process with pid
/// `parent`. A process is never its own child (PM is seeded as its own
/// parent), and an empty entry, whose stored parent reads 0, is nobody's.
fn is_child_of(e: &MProc, parent: i32) -> bool {
    e.flags & MF_IN_USE != 0 && e.parent == parent && e.pid != parent
}

/// The slot of the **live** process with `pid`, or `None` for an unknown pid
/// or a zombie's — so `kill` of a zombie's pid, and of a reaped one, is
/// `ESRCH`. Pids are unique among in-use entries ([`alloc_pid_in`]).
fn slot_of_pid_in(t: &[MProc; NR_MPROCS], pid: i32) -> Option<usize> {
    t.iter().position(|e| is_live(e) && e.pid == pid)
}

/// Serve `PM_WAIT(pid, options)` for the process in `parent_slot` (spec P4).
///
/// Checked in this order, the first that applies winning:
///
/// 1. an option bit other than `WNOHANG | WUNTRACED | WCONTINUED` is `EINVAL`
///    — a malformed request is refused before the table is consulted, so the
///    answer does not depend on what children the caller happens to have;
/// 2. `pid < -1` (a process group; none exists) is `ECHILD`;
/// 3. `pid > 0` selects the child with that pid; `-1` and `0` select every
///    child. With no selected child — live or zombie — it is `ECHILD`: the
///    caller has none, or the pid is a stranger's, its own, or nobody's;
/// 4. a selected zombie is **reaped here**: the lowest such slot is freed and
///    its pid and status returned ([`WaitAction::Reap`]). The caller only
///    replies;
/// 5. otherwise a selected child is alive: with `WNOHANG`,
///    [`WaitAction::NoHang`] and nothing recorded; without, the caller is
///    marked [`MF_WAITING`] for `pid` ([`WaitAction::Block`]).
///
/// The caller is named by its slot, which is how PM learns who is asking; its
/// children are the entries whose [`MProc::parent`] is **its pid**. The caller
/// must itself be live: an empty or zombie slot has no children to wait for.
fn wait_in(t: &mut [MProc; NR_MPROCS], parent_slot: usize, pid: i32, options: i32) -> WaitAction {
    if options & !WAIT_OPTIONS != 0 {
        return WaitAction::Err(EINVAL);
    }
    let want = match pid {
        -1 | 0 => WAIT_ANY,
        p if p > 0 => p,
        _ => return WaitAction::Err(ECHILD),
    };
    let Some(parent_pid) = t.get(parent_slot).filter(|e| is_live(e)).map(|e| e.pid) else {
        return WaitAction::Err(ECHILD);
    };
    let selected = |e: &MProc| is_child_of(e, parent_pid) && (want == WAIT_ANY || e.pid == want);

    let zombie = t
        .iter()
        .enumerate()
        .find(|&(_, e)| selected(e) && e.flags & MF_DEAD != 0)
        .map(|(slot, e)| (slot, e.pid, e.exit_status));
    if let Some((slot, pid, status)) = zombie {
        cleanup_in(t, slot);
        return WaitAction::Reap { slot, pid, status };
    }
    if !t.iter().any(selected) {
        return WaitAction::Err(ECHILD);
    }
    if options & PM_WAIT_WNOHANG != 0 {
        return WaitAction::NoHang;
    }
    let parent = &mut t[parent_slot];
    parent.flags |= MF_WAITING;
    parent.wait_pid = want;
    WaitAction::Block
}

/// Settle the children of the process with `pid`, which has just become a
/// zombie: nobody is left who could wait for them. Returns `(freed, moved)`.
///
/// For every entry whose parent is `pid`:
///
/// * a **zombie** is freed on the spot — its status is wanted by nobody, and
///   `init` is not made to collect it — so its slot is the next fork's;
/// * a **live** process becomes `init`'s child ([`INIT_PID`]). It dies later
///   as any child of `init` does: a zombie, and [`wake_parent_in`] answers an
///   `init` blocked in a `wait()` it satisfies.
///
/// Nothing else is touched: not the dead process's own entry, which still
/// waits for *its* parent, and no wait state — handing `init` a live child
/// satisfies no `wait()`, so this wakes nobody.
///
/// **A `pid` of 0 or below does nothing.** 0 is PM's pid, and PM is the parent
/// of RS and of itself; PM does not die, so no death carries it, and the guard
/// keeps a stray 0 from handing RS to `init`. A positive pid that parents
/// nobody, or that nobody has, finds nothing to do.
fn orphan_in(t: &mut [MProc; NR_MPROCS], pid: i32) -> (usize, usize) {
    let (mut freed, mut moved) = (0, 0);
    if pid <= PM_PID {
        return (freed, moved);
    }
    for slot in 0..NR_MPROCS {
        if !is_child_of(&t[slot], pid) {
            continue;
        }
        if is_live(&t[slot]) {
            t[slot].parent = INIT_PID;
            moved += 1;
        } else {
            cleanup_in(t, slot);
            freed += 1;
        }
    }
    (freed, moved)
}

/// The wake: `child_slot` has just become a zombie — is its parent blocked in
/// a `wait()` this child satisfies?
///
/// The parent is the **live** process whose pid the child's entry names
/// ([`slot_of_pid_in`]); a pid that names a zombie or nobody wakes nobody. It
/// is blocked in such a `wait()` when it carries [`MF_WAITING`] and waits for
/// [`WAIT_ANY`] or for exactly this child's pid. **A parent waiting for child A
/// is not woken by the death of child B**; B stays a zombie for a later
/// `wait`. On a match the bookkeeping is done here — the parent's
/// `MF_WAITING` and awaited pid cleared, the child's slot freed — and the
/// caller is handed the reply to send. On `None` nothing was touched.
///
/// A slot that is not a zombie wakes nobody, so calling this after a refused
/// `SYS_EXIT` (no [`set_zombie_in`]) is harmless.
fn wake_parent_in(t: &mut [MProc; NR_MPROCS], child_slot: usize) -> Option<Wake> {
    let child = *t.get(child_slot)?;
    if child.flags & (MF_IN_USE | MF_DEAD) != MF_IN_USE | MF_DEAD {
        return None;
    }
    // PM is its own parent and nobody's child, itself included.
    if child.parent == child.pid {
        return None;
    }
    let parent_slot = slot_of_pid_in(t, child.parent)?;
    let parent = &mut t[parent_slot];
    if parent.flags & MF_WAITING == 0 {
        return None;
    }
    if parent.wait_pid != WAIT_ANY && parent.wait_pid != child.pid {
        return None;
    }
    parent.flags &= !MF_WAITING;
    parent.wait_pid = WAIT_NONE;
    let wake = Wake {
        parent_slot,
        parent_endpoint: parent.endpoint,
        child_pid: child.pid,
        status: child.exit_status,
    };
    cleanup_in(t, child_slot);
    Some(wake)
}

/// Decide `PM_KILL(pid, sig)` (spec P5). **Changes nothing**: the caller
/// terminates, and only then marks the zombie ([`set_zombie_in`]).
///
/// Checked in this order, the first that applies winning:
///
/// 1. `sig` outside `0..NSIG` is `EINVAL`, before the pid is looked at;
/// 2. `pid <= 0` (a process group, or "everyone") is `ESRCH` — so pid 0 never
///    reaches PM, whose pid it is;
/// 3. a pid no live process has — unknown, or a zombie's — is `ESRCH`;
/// 4. a boot server or `init` ([`MF_PRIV_PROC`]) is `EPERM`, **whatever the
///    signal**: the probe (signal 0) and the ignored signals included. `EPERM`
///    here means "you may not signal this process", and POSIX has signal 0 run
///    the same checks as a real signal;
/// 5. signal 0 is the probe ([`KillDecision::Probe`]);
/// 6. otherwise the signal's [`disposition`] decides.
///
/// There is no permission check between user processes: there are no uids.
fn kill_decide_in(t: &[MProc; NR_MPROCS], pid: i32, sig: i32) -> KillDecision {
    if sig < 0 || sig as usize >= NSIG {
        return KillDecision::Err(EINVAL);
    }
    if pid <= 0 {
        return KillDecision::Err(ESRCH);
    }
    let Some(slot) = slot_of_pid_in(t, pid) else {
        return KillDecision::Err(ESRCH);
    };
    let e = &t[slot];
    if e.flags & MF_PRIV_PROC != 0 {
        return KillDecision::Err(EPERM);
    }
    if sig == 0 {
        return KillDecision::Probe;
    }
    match disposition(sig) {
        Disposition::Ignore => KillDecision::Ignore,
        Disposition::Terminate => KillDecision::Terminate {
            slot,
            endpoint: e.endpoint,
            status: status_signaled(sig),
        },
    }
}

/// Decide what the kernel-raised signals in `bitmap` (from `SYS_GETKSIG`) do
/// to the process in `slot`. **Changes nothing** — see [`kill_decide_in`].
///
/// The same disposition table as `PM_KILL`: an ordinary live process with a
/// pending signal that terminates is terminated, its status naming the lowest
/// such signal ([`terminating_signal`]). Everything else is acknowledged and
/// lives: a boot server or `init`, a slot holding no live process, and a
/// process whose pending signals are all ignored.
fn ksig_decide_in(t: &[MProc; NR_MPROCS], slot: usize, bitmap: u32) -> KsigDecision {
    let Some(e) = t.get(slot) else {
        return KsigDecision::Acknowledge;
    };
    if !is_live(e) || e.flags & MF_PRIV_PROC != 0 {
        return KsigDecision::Acknowledge;
    }
    match terminating_signal(bitmap) {
        Some(sig) => KsigDecision::Terminate {
            status: status_signaled(sig),
        },
        None => KsigDecision::Acknowledge,
    }
}

/// `UnsafeCell`-wrapped static [`Table`] — the entries and the pid counter
/// together. See the module note for the single-mutator invariant that makes
/// the `Sync` impl sound.
#[repr(transparent)]
struct TableCell(UnsafeCell<Table>);

// SAFETY: PM is a single-threaded EL0 process with no interrupt handlers of
// its own; the table is only ever accessed from PM's straight-line SEF
// init + receive loop, so there is never concurrent access.
unsafe impl Sync for TableCell {}

static TABLE: TableCell = TableCell(UnsafeCell::new(Table::EMPTY));

/// Seed the global table from the boot-image constants — with the demo stubs
/// only when this PM was built with `boot-stubs`, which `kernel/build.rs` passes
/// exactly when the kernel that installs them has it.
pub fn seed() {
    // SAFETY: single-mutator invariant (module note); no other reference into
    // the table is live during PM's straight-line init.
    let t = unsafe { &mut *TABLE.0.get() };
    seed_in(t, cfg!(feature = "boot-stubs"));
}

/// Look up `(pid, ppid)` for `slot` in the global table.
pub fn getpid(slot: usize) -> Option<(i32, i32)> {
    // SAFETY: single-mutator invariant (module note); shared read, no live `&mut`.
    let t = unsafe { &*TABLE.0.get() };
    getpid_in(&t.procs, slot)
}

// Fork / exit / wait wrappers over the global table. Each is the only `unsafe`
// touching the static; the logic lives in the host-tested `*_in` helpers above.
// SAFETY (all): single-mutator invariant (module note); PM's straight-line loop
// never holds another live reference into the table across these calls.

/// Allocate a free fork-pool slot, or `None` if the table is full.
pub fn alloc_slot() -> Option<usize> {
    alloc_slot_in(unsafe { &(*TABLE.0.get()).procs })
}

/// Take the next fork's pid from the counter, or `None` if every pid is held.
/// The counter moves on at once. See [`alloc_pid_in`].
pub fn alloc_pid() -> Option<i32> {
    alloc_pid_in(unsafe { &mut *TABLE.0.get() })
}

/// Populate a forked child at `slot` with `pid` (from [`alloc_pid`]), a child
/// of the process with pid `parent`.
pub fn set_child(slot: usize, pid: i32, parent: i32, endpoint: Endpoint) {
    set_child_in(
        unsafe { &mut (*TABLE.0.get()).procs },
        slot,
        pid,
        parent,
        endpoint,
    )
}

/// Mark the live process in `slot` a zombie carrying `status`; false if the
/// slot held no live process. See [`set_zombie_in`].
pub fn set_zombie(slot: usize, status: i32) -> bool {
    set_zombie_in(unsafe { &mut (*TABLE.0.get()).procs }, slot, status)
}

/// Serve `PM_WAIT(pid, options)` for `parent_slot`: reap, block, or refuse.
/// See [`wait_in`].
pub fn wait(parent_slot: usize, pid: i32, options: i32) -> WaitAction {
    wait_in(
        unsafe { &mut (*TABLE.0.get()).procs },
        parent_slot,
        pid,
        options,
    )
}

/// After the process with `pid` became a zombie: its live children become
/// `init`'s and its zombie children are freed. Returns `(freed, moved)`. See
/// [`orphan_in`].
pub fn orphan(pid: i32) -> (usize, usize) {
    orphan_in(unsafe { &mut (*TABLE.0.get()).procs }, pid)
}

/// After `child_slot` became a zombie: the reply owed to a parent blocked in a
/// `wait()` it satisfies, with the reap already done. See [`wake_parent_in`].
pub fn wake_parent(child_slot: usize) -> Option<Wake> {
    wake_parent_in(unsafe { &mut (*TABLE.0.get()).procs }, child_slot)
}

/// Decide `PM_KILL(pid, sig)` without changing the table. See
/// [`kill_decide_in`].
pub fn kill_decide(pid: i32, sig: i32) -> KillDecision {
    kill_decide_in(unsafe { &(*TABLE.0.get()).procs }, pid, sig)
}

/// Decide a kernel-raised signal set against `slot` without changing the
/// table. See [`ksig_decide_in`].
pub fn ksig_decide(slot: usize, bitmap: u32) -> KsigDecision {
    ksig_decide_in(unsafe { &(*TABLE.0.get()).procs }, slot, bitmap)
}

/// Release `slot` back to the free pool.
pub fn cleanup(slot: usize) {
    cleanup_in(unsafe { &mut (*TABLE.0.get()).procs }, slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::com::{
        SCHED_PROC_NR, STUB_A_PROC_NR, STUB_D_PROC_NR, VFS_PROC_NR, VM_PROC_NR,
    };
    use minixrs_kernel_shared::signal::{SIGABRT, SIGKILL, SIGSEGV, SIGTERM};

    /// True if `slot` holds a process, live or zombie.
    fn in_use_in(t: &[MProc; NR_MPROCS], slot: usize) -> bool {
        t.get(slot).is_some_and(|e| e.flags & MF_IN_USE != 0)
    }

    /// A table seeded as a `boot-stubs` PM seeds it, whatever this crate was
    /// built with: the stubs are the only seeded *user* processes, so the kill,
    /// fork and wait tests below borrow them as their ordinary parent or victim.
    fn seeded() -> Table {
        let mut t = Table::EMPTY;
        seed_in(&mut t, true);
        t
    }

    /// A table seeded as the default (stub-free) PM seeds it.
    fn seeded_stub_free() -> Table {
        let mut t = Table::EMPTY;
        seed_in(&mut t, false);
        t
    }

    /// Fill `slot` with a child of the process with pid `parent`, under the
    /// counter's next pid — `handle_fork`'s two table steps, with the slot
    /// chosen by the test. Hands back the pid.
    fn set_child_at(t: &mut Table, slot: usize, parent: i32, endpoint: Endpoint) -> i32 {
        let pid = alloc_pid_in(t).expect("a pid is free");
        set_child_in(&mut t.procs, slot, pid, parent, endpoint);
        pid
    }

    #[test]
    fn seed_assigns_boot_pids() {
        let t = seeded();
        // PM pid 0, INIT pid 1, then slot order: VFS(1)=2, RS(2)=3 … SCHED(9)=10.
        assert_eq!(t.procs[PM_PROC_NR.get() as usize].pid, 0);
        assert_eq!(t.procs[INIT_PROC_NR.get() as usize].pid, 1);
        assert_eq!(t.procs[VFS_PROC_NR.get() as usize].pid, 2);
        assert_eq!(t.procs[RS_PROC_NR.get() as usize].pid, 3);
        assert_eq!(t.procs[VM_PROC_NR.get() as usize].pid, 8);
        assert_eq!(t.procs[SCHED_PROC_NR.get() as usize].pid, 10);
        for (slot, e) in t.procs.iter().enumerate().take(NR_BOOT_PROCS) {
            assert_eq!(e.flags, MF_IN_USE | MF_PRIV_PROC, "slot {slot}");
        }
    }

    #[test]
    fn seed_stub_pids_continue() {
        let t = seeded();
        for (i, slot) in (NR_BOOT_PROCS..NR_BOOT_PROCS + NR_STUB_PROCS).enumerate() {
            assert_eq!(t.procs[slot].pid, NR_BOOT_PROCS as i32 + i as i32);
            assert_eq!(t.procs[slot].flags, MF_IN_USE, "stubs are not PRIV_PROC");
            assert_eq!(t.procs[slot].parent, INIT_PID);
        }
    }

    /// The seeded parents are pids, in both arms: PM is pid 0 and its own
    /// parent, RS's parent is PM, `init` (pid [`INIT_PID`]) and every other
    /// boot server name RS's pid, and the stubs name `init`'s.
    #[test]
    fn seed_names_parents_by_pid() {
        let (pm, rs, init) = (
            PM_PROC_NR.get() as usize,
            RS_PROC_NR.get() as usize,
            INIT_PROC_NR.get() as usize,
        );
        for (stubs, t) in [(false, seeded_stub_free()), (true, seeded())] {
            assert_eq!(
                (t.procs[pm].pid, t.procs[pm].parent),
                (0, 0),
                "stubs={stubs}"
            );
            let rs_pid = t.procs[rs].pid;
            assert_eq!(rs_pid, 3, "stubs={stubs}");
            assert_ne!(rs_pid, rs as i32, "RS's pid is not its slot");
            assert_eq!(t.procs[rs].parent, 0, "stubs={stubs}: RS's parent is PM");
            assert_eq!(INIT_PID, 1);
            assert_eq!(t.procs[init].pid, INIT_PID, "stubs={stubs}");
            for (slot, e) in t.procs.iter().enumerate().take(NR_BOOT_PROCS) {
                if slot != pm && slot != rs {
                    assert_eq!(e.parent, rs_pid, "stubs={stubs} slot {slot}");
                }
            }
            assert_eq!(getpid_in(&t.procs, init), Some((INIT_PID, rs_pid)));
            for e in t.procs.iter().skip(NR_BOOT_PROCS).filter(|e| e.flags != 0) {
                assert_eq!(e.parent, INIT_PID, "stubs={stubs} pid {}", e.pid);
            }
        }
    }

    #[test]
    fn seed_stub_free_leaves_stub_slots_empty() {
        let t = seeded_stub_free();
        let with = seeded();
        // The boot servers are seeded exactly as they are with the stubs on.
        for slot in 0..NR_BOOT_PROCS {
            assert_eq!(t.procs[slot].pid, with.procs[slot].pid, "slot {slot}");
            assert_eq!(t.procs[slot].parent, with.procs[slot].parent, "slot {slot}");
            assert_eq!(
                t.procs[slot].endpoint, with.procs[slot].endpoint,
                "slot {slot}"
            );
            assert_eq!(t.procs[slot].flags, MF_IN_USE | MF_PRIV_PROC, "slot {slot}");
        }
        // 16..=19 are reserved and empty; nothing above the boot image is seeded.
        for slot in NR_BOOT_PROCS..NR_MPROCS {
            assert!(!in_use_in(&t.procs, slot), "slot {slot}");
            assert_eq!(getpid_in(&t.procs, slot), None, "slot {slot}");
        }
        // The pool does not move, and the first child's pid follows the last
        // boot server's (15) instead of stub D's (19).
        assert_eq!(alloc_slot_in(&t.procs), Some(FORK_POOL_BASE));
        let mut t = t;
        assert_eq!(
            set_child_at(&mut t, FORK_POOL_BASE, INIT_PID, 0x1234),
            NR_BOOT_PROCS as i32
        );
    }

    /// The seeded pids are `0..n` with none repeated, in both arms: 16 boot
    /// processes hold 0..=15, and the four stubs 16..=19.
    #[test]
    fn seed_pids_are_unique() {
        for (stubs, n) in [
            (false, NR_BOOT_PROCS),
            (true, NR_BOOT_PROCS + NR_STUB_PROCS),
        ] {
            let mut t = Table::EMPTY;
            seed_in(&mut t, stubs);
            let mut seen = [false; NR_MPROCS];
            for e in t.procs.iter().filter(|e| e.flags & MF_IN_USE != 0) {
                let pid = e.pid as usize;
                assert!(!seen[pid], "stubs={stubs}: duplicate pid {pid}");
                seen[pid] = true;
            }
            for (pid, &held) in seen.iter().enumerate() {
                assert_eq!(held, pid < n, "stubs={stubs} pid {pid}");
                assert_eq!(pid_in_use_in(&t.procs, pid as i32), pid < n);
            }
        }
    }

    /// The counter starts one past the highest seeded pid, so a boot's first
    /// fork gets the pid it always got: 15 + 1 = 16 on the default boot, and
    /// 19 + 1 = 20 when the stubs hold 16..=19.
    #[test]
    fn seed_starts_the_counter_one_past_the_highest_seeded_pid() {
        assert_eq!((NR_BOOT_PROCS, NR_STUB_PROCS), (16, 4));
        for (stubs, first) in [(false, 16), (true, 20)] {
            let mut t = Table::EMPTY;
            assert_eq!(t.next_pid, 2, "unseeded");
            seed_in(&mut t, stubs);
            let highest = t.procs.iter().map(|e| e.pid).max().unwrap();
            assert_eq!(highest, first - 1, "stubs={stubs}");
            assert_eq!(t.next_pid, first, "stubs={stubs}");
            assert!(!pid_in_use_in(&t.procs, first), "stubs={stubs}");
            // The first fork of the boot takes it, and the counter moves on.
            assert_eq!(alloc_pid_in(&mut t), Some(first), "stubs={stubs}");
            assert_eq!(t.next_pid, first + 1, "stubs={stubs}");
        }
    }

    #[test]
    fn getpid_returns_pid_and_ppid() {
        let t = seeded();
        // PM is its own parent: (0, 0).
        assert_eq!(getpid_in(&t.procs, PM_PROC_NR.get() as usize), Some((0, 0)));
        // VM's parent is RS (pid 3).
        assert_eq!(getpid_in(&t.procs, VM_PROC_NR.get() as usize), Some((8, 3)));
        // Stubs are parented to INIT (pid 1).
        assert_eq!(
            getpid_in(&t.procs, STUB_A_PROC_NR.get() as usize),
            Some((16, 1))
        );
        assert_eq!(
            getpid_in(&t.procs, STUB_D_PROC_NR.get() as usize),
            Some((19, 1))
        );
    }

    #[test]
    fn getpid_unknown_slot_is_none() {
        let t = seeded();
        assert_eq!(getpid_in(&t.procs, FORK_POOL_BASE), None, "unseeded slot");
        assert_eq!(getpid_in(&t.procs, NR_MPROCS), None, "out of range");
    }

    #[test]
    fn getpid_dead_slot_is_none() {
        let mut t = seeded();
        let d = STUB_D_PROC_NR.get() as usize;
        assert!(set_zombie_in(&mut t.procs, d, status_signaled(SIGSEGV)));
        assert_eq!(getpid_in(&t.procs, d), None, "terminated proc has no pid");
    }

    // --- Fork / exit / wait helpers (slice 4.6b) ---------------------------

    #[test]
    fn seed_stores_boot_endpoints() {
        let t = seeded();
        // Seeded procs are generation 0, so endpoint == boot_endpoint(slot).
        let e = STUB_D_PROC_NR.get() as usize;
        assert_eq!(t.procs[e].endpoint, boot_endpoint(ProcNr::new(e as i32)));
    }

    #[test]
    fn alloc_slot_returns_first_free_fork_pool_slot() {
        let mut t = seeded();
        // Seeded slots stop at FORK_POOL_BASE (20); the first free slot is it.
        assert_eq!(alloc_slot_in(&t.procs), Some(FORK_POOL_BASE));
        // Occupy it, and the next free slot moves up by one.
        let stub_d = t.procs[STUB_D_PROC_NR.get() as usize].pid;
        set_child_at(&mut t, FORK_POOL_BASE, stub_d, 0x1234);
        assert_eq!(alloc_slot_in(&t.procs), Some(FORK_POOL_BASE + 1));
    }

    #[test]
    fn alloc_slot_none_when_pool_full() {
        let mut t = seeded();
        for slot in FORK_POOL_BASE..NR_MPROCS {
            set_child_at(&mut t, slot, 0, 0x1000 + slot as i32);
        }
        assert_eq!(alloc_slot_in(&t.procs), None);
    }

    #[test]
    fn set_child_records_the_pid_it_is_given_and_the_other_fields() {
        let mut t = seeded();
        let parent = t.procs[STUB_D_PROC_NR.get() as usize].pid; // 19 — a childless seeded proc
        let slot = alloc_slot_in(&t.procs).unwrap();
        // The counter starts past stub D's 19 → the child gets 20.
        let pid = alloc_pid_in(&mut t).unwrap();
        assert_eq!(pid, 20);
        let counter = t.next_pid;
        set_child_in(&mut t.procs, slot, pid, parent, 0xABCD);
        assert_eq!(t.next_pid, counter, "filling the slot takes no pid");
        assert_eq!(t.procs[slot].pid, 20);
        assert_eq!(t.procs[slot].flags, MF_IN_USE);
        assert!(in_use_in(&t.procs, slot));
        assert_eq!(t.procs[slot].parent, 19);
        assert_eq!(t.procs[slot].endpoint, 0xABCD);
        // A live child is getpid-visible: (child pid, parent pid).
        assert_eq!(getpid_in(&t.procs, slot), Some((20, 19)));
    }

    #[test]
    fn out_of_range_slots_are_inert() {
        let mut t = seeded();
        let before = t;
        assert!(!in_use_in(&t.procs, NR_MPROCS));
        // Mutators on an out-of-range slot are no-ops, not panics.
        assert!(!set_zombie_in(&mut t.procs, NR_MPROCS, 0));
        cleanup_in(&mut t.procs, NR_MPROCS);
        assert_eq!(t, before);
    }

    // --- Statuses, dispositions, wait by pid, kill (pre-Phase-7 chunk 8) ----

    // musl's `<sys/wait.h>` macros (`external/musl/include/sys/wait.h`),
    // transcribed: these are what a C parent reads the status through, so they
    // are the specification the two encoders are tested against.
    fn wexitstatus(s: i32) -> i32 {
        (s & 0xff00) >> 8
    }
    fn wtermsig(s: i32) -> i32 {
        s & 0x7f
    }
    fn wcoredump(s: i32) -> bool {
        s & 0x80 != 0
    }
    fn wifexited(s: i32) -> bool {
        wtermsig(s) == 0
    }
    fn wifstopped(s: i32) -> bool {
        // `(short)((((s)&0xffff)*0x10001U)>>8) > 0x7f00`
        ((((s & 0xffff) as u32).wrapping_mul(0x10001) >> 8) as i16) > 0x7f00
    }
    fn wifsignaled(s: i32) -> bool {
        // `((s)&0xffff)-1U < 0xffu`
        ((s & 0xffff) as u32).wrapping_sub(1) < 0xff
    }

    /// Every signal the disposition table ignores.
    const IGNORED: [i32; 8] = [
        SIGCHLD, SIGCONT, SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU, SIGURG, SIGWINCH,
    ];

    fn bit(sig: i32) -> u32 {
        1u32 << sig
    }

    /// Fork a child of the process in slot `parent` into the next free slot,
    /// as `handle_fork` does — the caller's slot in, its pid stored;
    /// `(slot, pid)`.
    fn fork_in(t: &mut Table, parent: usize) -> (usize, i32) {
        let slot = alloc_slot_in(&t.procs).unwrap();
        let parent_pid = t.procs[parent].pid;
        let pid = set_child_at(t, slot, parent_pid, 0x1000 + slot as i32);
        (slot, pid)
    }

    /// Reap the zombie child `pid` of the process in slot `parent`, as its
    /// `wait` does.
    fn reap_in(t: &mut Table, parent: usize, pid: i32) {
        assert!(
            matches!(wait_in(&mut t.procs, parent, pid, 0), WaitAction::Reap { pid: got, .. } if got == pid)
        );
    }

    /// Fork a child of the process in slot `parent`, end it and reap it; its
    /// pid.
    fn fork_and_reap_in(t: &mut Table, parent: usize) -> i32 {
        let (slot, pid) = fork_in(t, parent);
        assert!(set_zombie_in(&mut t.procs, slot, status_exited(0)));
        reap_in(t, parent, pid);
        pid
    }

    /// `init`'s slot.
    fn init() -> usize {
        INIT_PROC_NR.get() as usize
    }

    /// What `terminate` does to the table once `SYS_EXIT` has succeeded, in its
    /// order: the zombie, the orphans, the wake. Hands back what
    /// [`orphan_in`] counted and the wake.
    fn die_in(
        t: &mut [MProc; NR_MPROCS],
        slot: usize,
        status: i32,
    ) -> ((usize, usize), Option<Wake>) {
        let pid = t[slot].pid;
        assert!(set_zombie_in(t, slot, status));
        let counts = orphan_in(t, pid);
        (counts, wake_parent_in(t, slot))
    }

    /// An ordinary user process with no children of its own to borrow.
    fn user() -> usize {
        STUB_D_PROC_NR.get() as usize
    }

    /// True if `slot` is a parent blocked in `wait()`.
    fn is_waiting_in(t: &[MProc; NR_MPROCS], slot: usize) -> bool {
        t.get(slot).is_some_and(|e| e.flags & MF_WAITING != 0)
    }

    #[test]
    fn exit_status_reads_as_an_exit_through_musls_macros() {
        for code in [0, 1, 4, 42, 127, 128, 255] {
            let s = status_exited(code);
            assert!(wifexited(s), "code {code}");
            assert!(!wifsignaled(s), "code {code}");
            assert!(!wifstopped(s), "code {code}");
            assert_eq!(wexitstatus(s), code, "code {code}");
            assert_eq!(wtermsig(s), 0, "code {code}");
        }
        // Only the low byte travels, as `_exit` has it.
        assert_eq!(wexitstatus(status_exited(256)), 0);
        assert_eq!(wexitstatus(status_exited(0x1234)), 0x34);
        assert_eq!(wexitstatus(status_exited(-1)), 255);
        assert!(wifexited(status_exited(-1)));
        assert_eq!(status_exited(5), 0x0500);
    }

    #[test]
    fn signal_status_reads_as_a_death_through_musls_macros() {
        for sig in 1..NSIG as i32 {
            let s = status_signaled(sig);
            assert!(wifsignaled(s), "sig {sig}");
            assert!(!wifexited(s), "sig {sig}");
            assert!(!wifstopped(s), "sig {sig}");
            assert!(!wcoredump(s), "sig {sig}");
            assert_eq!(wtermsig(s), sig, "sig {sig}");
            assert_eq!(s >> 7, 0, "sig {sig}: nothing above the low seven bits");
        }
        assert_eq!(status_signaled(SIGTERM), 15);
        assert_eq!(status_signaled(SIGSEGV), 11);
    }

    #[test]
    fn disposition_of_every_signal() {
        use Disposition::{Ignore as I, Terminate as T};
        // One row per signal number, in order: musl's aarch64 names.
        let table: [(i32, Disposition); 31] = [
            (1, T),  // SIGHUP
            (2, T),  // SIGINT
            (3, T),  // SIGQUIT
            (4, T),  // SIGILL
            (5, T),  // SIGTRAP
            (6, T),  // SIGABRT
            (7, T),  // SIGBUS
            (8, T),  // SIGFPE
            (9, T),  // SIGKILL
            (10, T), // SIGUSR1
            (11, T), // SIGSEGV
            (12, T), // SIGUSR2
            (13, T), // SIGPIPE
            (14, T), // SIGALRM
            (15, T), // SIGTERM
            (16, T), // SIGSTKFLT
            (17, I), // SIGCHLD
            (18, I), // SIGCONT
            (19, I), // SIGSTOP
            (20, I), // SIGTSTP
            (21, I), // SIGTTIN
            (22, I), // SIGTTOU
            (23, I), // SIGURG
            (24, T), // SIGXCPU
            (25, T), // SIGXFSZ
            (26, T), // SIGVTALRM
            (27, T), // SIGPROF
            (28, I), // SIGWINCH
            (29, T), // SIGIO
            (30, T), // SIGPWR
            (31, T), // SIGSYS
        ];
        assert_eq!(table.len(), NSIG - 1, "a signal number has no row");
        for (i, (sig, want)) in table.iter().enumerate() {
            assert_eq!(*sig, i as i32 + 1, "rows are in signal order");
            assert_eq!(disposition(*sig), *want, "sig {sig}");
        }
        // The named constants land on the rows the table gives them.
        for sig in IGNORED {
            assert_eq!(disposition(sig), I, "sig {sig}");
        }
        for sig in [SIGABRT, SIGKILL, SIGSEGV, SIGTERM] {
            assert_eq!(disposition(sig), T, "sig {sig}");
        }
        let ignored = table.iter().filter(|(_, d)| *d == I).count();
        assert_eq!(ignored, IGNORED.len());
    }

    #[test]
    fn bitmap_names_the_lowest_terminating_signal() {
        assert_eq!(terminating_signal(bit(SIGSEGV)), Some(SIGSEGV));
        assert_eq!(terminating_signal(bit(SIGTERM)), Some(SIGTERM));
        // Lowest-numbered wins among several that terminate.
        assert_eq!(
            terminating_signal(bit(SIGTERM) | bit(SIGKILL) | bit(SIGSEGV)),
            Some(SIGKILL)
        );
        assert_eq!(terminating_signal(u32::MAX), Some(1));
        assert_eq!(terminating_signal(bit(31)), Some(31));
    }

    #[test]
    fn bitmap_skips_ignored_signals() {
        // An ignored signal below a terminating one does not name the status.
        assert_eq!(
            terminating_signal(bit(SIGCHLD) | bit(SIGXCPU_NR)),
            Some(SIGXCPU_NR)
        );
        assert_eq!(
            terminating_signal(bit(SIGTERM) | bit(SIGCHLD) | bit(SIGSTOP)),
            Some(SIGTERM)
        );
        // Every ignored signal at once, and each alone: nothing terminates.
        let all = IGNORED.iter().fold(0u32, |m, &s| m | bit(s));
        assert_eq!(terminating_signal(all), None);
        for sig in IGNORED {
            assert_eq!(terminating_signal(bit(sig)), None, "sig {sig}");
        }
        assert_eq!(terminating_signal(all | bit(SIGWINCH + 1)), Some(29));
    }

    /// Signal 24 (musl's `SIGXCPU`): the first terminating number above the
    /// ignored run 17..=23. Not named in `kernel-shared`, so spelled here.
    const SIGXCPU_NR: i32 = 24;

    #[test]
    fn bitmap_without_a_signal_terminates_nothing() {
        assert_eq!(terminating_signal(0), None);
        // Bit 0 is not a signal (valid signals are `1..NSIG`).
        assert_eq!(terminating_signal(1), None);
        assert_eq!(terminating_signal(1 | bit(SIGSEGV)), Some(SIGSEGV));
    }

    // --- PM_WAIT ----------------------------------------------------------

    #[test]
    fn wait_any_reaps_a_zombie_and_frees_its_slot() {
        for any in [-1, 0] {
            let mut t = seeded();
            let p = user();
            let (c, pid) = fork_in(&mut t, p);
            assert!(set_zombie_in(&mut t.procs, c, status_exited(4)));
            assert_eq!(
                wait_in(&mut t.procs, p, any, 0),
                WaitAction::Reap {
                    slot: c,
                    pid,
                    status: 0x0400
                },
                "pid {any}"
            );
            // The reap is part of the decision: the slot is free again and
            // the parent was never marked waiting.
            assert_eq!(t.procs[c], MProc::EMPTY);
            assert_eq!(alloc_slot_in(&t.procs), Some(c));
            assert!(!is_waiting_in(&t.procs, p));
            // Nothing left to wait for.
            assert_eq!(wait_in(&mut t.procs, p, any, 0), WaitAction::Err(ECHILD));
        }
    }

    #[test]
    fn wait_any_blocks_on_a_live_child_and_records_any() {
        for any in [-1, 0] {
            let mut t = seeded();
            let p = user();
            let (c, _) = fork_in(&mut t, p);
            assert_eq!(wait_in(&mut t.procs, p, any, 0), WaitAction::Block);
            assert!(is_waiting_in(&t.procs, p));
            assert_eq!(t.procs[p].wait_pid, WAIT_ANY, "0 and -1 are both 'any'");
            assert!(in_use_in(&t.procs, c), "the live child is untouched");
        }
    }

    #[test]
    fn wait_without_children_is_echild() {
        let mut t = seeded();
        let p = user();
        let before = t;
        for pid in [-1, 0, 1, 20, 999] {
            assert_eq!(wait_in(&mut t.procs, p, pid, 0), WaitAction::Err(ECHILD));
            assert_eq!(
                wait_in(&mut t.procs, p, pid, PM_WAIT_WNOHANG),
                WaitAction::Err(ECHILD)
            );
        }
        assert_eq!(t, before, "a refused wait changes nothing");
    }

    #[test]
    fn wait_for_a_pid_takes_that_child_only() {
        let mut t = seeded();
        let p = user();
        let (a, pid_a) = fork_in(&mut t, p);
        let (b, pid_b) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, b, status_exited(7));

        // B is reapable, but the caller asked for A: it blocks, on A.
        assert_eq!(wait_in(&mut t.procs, p, pid_a, 0), WaitAction::Block);
        assert!(is_waiting_in(&t.procs, p));
        assert_eq!(t.procs[p].wait_pid, pid_a);
        assert_ne!(t.procs[b].flags & MF_DEAD, 0, "B is still a zombie");
        assert!(in_use_in(&t.procs, a));

        // Asking for B gets B and leaves A alone.
        let mut t2 = seeded();
        let (a2, _) = fork_in(&mut t2, p);
        let (b2, pid_b2) = fork_in(&mut t2, p);
        assert_eq!(pid_b2, pid_b);
        set_zombie_in(&mut t2.procs, a2, status_exited(1));
        set_zombie_in(&mut t2.procs, b2, status_exited(7));
        assert_eq!(
            wait_in(&mut t2.procs, p, pid_b2, 0),
            WaitAction::Reap {
                slot: b2,
                pid: pid_b2,
                status: 0x0700
            }
        );
        assert_ne!(
            t2.procs[a2].flags & MF_DEAD,
            0,
            "A was not reaped in B's place"
        );
    }

    #[test]
    fn wait_any_reaps_the_lowest_slot_first() {
        let mut t = seeded();
        let p = user();
        let (a, pid_a) = fork_in(&mut t, p);
        let (b, pid_b) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, b, status_exited(2));
        set_zombie_in(&mut t.procs, a, status_exited(1));
        assert_eq!(
            wait_in(&mut t.procs, p, -1, 0),
            WaitAction::Reap {
                slot: a,
                pid: pid_a,
                status: 0x0100
            }
        );
        assert_eq!(
            wait_in(&mut t.procs, p, -1, 0),
            WaitAction::Reap {
                slot: b,
                pid: pid_b,
                status: 0x0200
            }
        );
    }

    #[test]
    fn wait_for_a_pid_that_is_not_the_callers_child_is_echild() {
        let mut t = seeded();
        let p = user();
        let other = STUB_A_PROC_NR.get() as usize;
        let (_mine, _) = fork_in(&mut t, p);
        let (theirs, their_pid) = fork_in(&mut t, other);
        set_zombie_in(&mut t.procs, theirs, status_exited(3));
        let before = t;

        // A stranger's child — even a reapable one.
        assert_eq!(
            wait_in(&mut t.procs, p, their_pid, 0),
            WaitAction::Err(ECHILD)
        );
        // The caller itself, its own parent (init, pid 1), a pid nobody has.
        let own_pid = t.procs[p].pid;
        assert_eq!(
            wait_in(&mut t.procs, p, own_pid, 0),
            WaitAction::Err(ECHILD)
        );
        assert_eq!(wait_in(&mut t.procs, p, 1, 0), WaitAction::Err(ECHILD));
        assert_eq!(wait_in(&mut t.procs, p, 999, 0), WaitAction::Err(ECHILD));
        assert_eq!(
            wait_in(&mut t.procs, p, i32::MAX, 0),
            WaitAction::Err(ECHILD)
        );
        assert_eq!(t, before, "a refused wait changes nothing");
    }

    #[test]
    fn wait_for_a_process_group_is_echild() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, c, status_exited(0));
        let before = t;
        // Children exist, one reapable — a group still does not.
        for pid in [-2, -20, i32::MIN] {
            assert_eq!(wait_in(&mut t.procs, p, pid, 0), WaitAction::Err(ECHILD));
            assert_eq!(
                wait_in(&mut t.procs, p, pid, PM_WAIT_WNOHANG),
                WaitAction::Err(ECHILD)
            );
        }
        assert_eq!(t, before);
    }

    #[test]
    fn wnohang_with_a_live_child_and_no_zombie_does_not_block() {
        let mut t = seeded();
        let p = user();
        let (a, pid_a) = fork_in(&mut t, p);
        let before = t;
        for pid in [-1, 0, pid_a] {
            assert_eq!(
                wait_in(&mut t.procs, p, pid, PM_WAIT_WNOHANG),
                WaitAction::NoHang,
                "pid {pid}"
            );
        }
        assert_eq!(t, before, "no waiting flag, no awaited pid");

        // A zombie that matches is still reaped under WNOHANG.
        set_zombie_in(&mut t.procs, a, status_signaled(SIGTERM));
        assert_eq!(
            wait_in(&mut t.procs, p, pid_a, PM_WAIT_WNOHANG),
            WaitAction::Reap {
                slot: a,
                pid: pid_a,
                status: 15
            }
        );
    }

    #[test]
    fn wnohang_for_a_live_pid_ignores_another_childs_zombie() {
        let mut t = seeded();
        let p = user();
        let (_a, pid_a) = fork_in(&mut t, p);
        let (b, _) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, b, status_exited(9));
        let before = t;
        assert_eq!(
            wait_in(&mut t.procs, p, pid_a, PM_WAIT_WNOHANG),
            WaitAction::NoHang
        );
        assert_eq!(t, before, "B stays a zombie for a later wait");
    }

    #[test]
    fn wuntraced_and_wcontinued_are_accepted_and_do_nothing() {
        let noops = PM_WAIT_WUNTRACED | PM_WAIT_WCONTINUED;
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(
            wait_in(&mut t.procs, p, pid, noops | PM_WAIT_WNOHANG),
            WaitAction::NoHang
        );
        assert_eq!(wait_in(&mut t.procs, p, pid, noops), WaitAction::Block);
        // A fresh table, so the reaps below start from a parent that is not
        // waiting.
        let mut t = seeded();
        let (c2, pid2) = fork_in(&mut t, p);
        assert_eq!((c2, pid2), (c, pid));
        set_zombie_in(&mut t.procs, c, status_exited(4));
        for opts in [PM_WAIT_WUNTRACED, PM_WAIT_WCONTINUED] {
            let mut t = t;
            assert_eq!(
                wait_in(&mut t.procs, p, pid, opts),
                WaitAction::Reap {
                    slot: c,
                    pid,
                    status: 0x0400
                }
            );
        }
    }

    #[test]
    fn unknown_wait_options_are_einval_before_anything_else() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, c, status_exited(4));
        let before = t;
        // 4 is WEXITED, 0x100_0000 WNOWAIT: waitid's, not waitpid's.
        for bad in [4, 0x10, 0x0100_0000, i32::MIN, -1, 4 | PM_WAIT_WNOHANG] {
            // …with a reapable child,
            assert_eq!(wait_in(&mut t.procs, p, pid, bad), WaitAction::Err(EINVAL));
            assert_eq!(wait_in(&mut t.procs, p, -1, bad), WaitAction::Err(EINVAL));
            // …and ahead of every ECHILD: a group, a stranger, no children.
            assert_eq!(wait_in(&mut t.procs, p, -2, bad), WaitAction::Err(EINVAL));
            assert_eq!(wait_in(&mut t.procs, p, 999, bad), WaitAction::Err(EINVAL));
            let childless = STUB_A_PROC_NR.get() as usize;
            assert_eq!(
                wait_in(&mut t.procs, childless, -1, bad),
                WaitAction::Err(EINVAL)
            );
        }
        assert_eq!(t, before, "the zombie is still there");
    }

    #[test]
    fn wait_from_a_slot_that_holds_no_live_process_is_echild() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        let (g, _) = fork_in(&mut t, c);
        set_zombie_in(&mut t.procs, g, status_exited(1));
        // A zombie has no business waiting, whatever its children are.
        set_zombie_in(&mut t.procs, c, status_exited(0));
        assert_eq!(wait_in(&mut t.procs, c, -1, 0), WaitAction::Err(ECHILD));
        // An empty slot — one whose last occupant's pid a zombie still names —
        // and an out-of-range one.
        cleanup_in(&mut t.procs, c);
        let before = t;
        assert_eq!(wait_in(&mut t.procs, c, -1, 0), WaitAction::Err(ECHILD));
        assert_eq!(
            wait_in(&mut t.procs, NR_MPROCS, -1, 0),
            WaitAction::Err(ECHILD)
        );
        assert_eq!(
            wait_in(&mut t.procs, usize::MAX, -1, 0),
            WaitAction::Err(ECHILD)
        );
        assert_eq!(t, before, "nobody reaped the zombie");
    }

    #[test]
    fn pm_is_not_its_own_child() {
        // PM is seeded as its own parent; that must not make `wait` block on
        // itself for ever.
        let pm = PM_PROC_NR.get() as usize;
        let mut t = [MProc::EMPTY; NR_MPROCS];
        t[pm] = seeded_stub_free().procs[pm];
        assert_eq!(t[pm].parent, t[pm].pid);
        for pid in [-1, 0] {
            assert_eq!(wait_in(&mut t, pm, pid, 0), WaitAction::Err(ECHILD));
        }
        assert!(!is_waiting_in(&t, pm));
        // With the boot image seeded, PM's one real child is RS.
        let mut t = seeded_stub_free();
        assert_eq!(
            wait_in(&mut t.procs, pm, 0, PM_WAIT_WNOHANG),
            WaitAction::NoHang
        );
    }

    // --- The wake ---------------------------------------------------------

    #[test]
    fn a_parent_waiting_for_any_child_is_woken_by_one() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, p, -1, 0), WaitAction::Block);
        assert!(set_zombie_in(&mut t.procs, c, status_signaled(SIGTERM)));
        assert_eq!(
            wake_parent_in(&mut t.procs, c),
            Some(Wake {
                parent_slot: p,
                parent_endpoint: t.procs[p].endpoint,
                child_pid: pid,
                status: 15,
            })
        );
        // The bookkeeping is done: the parent runs again, the child is gone.
        assert!(!is_waiting_in(&t.procs, p));
        assert_eq!(t.procs[p].wait_pid, WAIT_NONE);
        assert_eq!(t.procs[c], MProc::EMPTY);
        // Once only.
        assert_eq!(wake_parent_in(&mut t.procs, c), None);
    }

    #[test]
    fn a_parent_waiting_for_one_pid_is_woken_by_that_child() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, p, pid, 0), WaitAction::Block);
        set_zombie_in(&mut t.procs, c, status_exited(4));
        let w = wake_parent_in(&mut t.procs, c).expect("the awaited child wakes its parent");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (p, pid, 0x0400));
        assert_eq!(w.parent_endpoint, boot_endpoint(ProcNr::new(p as i32)));
        assert!(!is_waiting_in(&t.procs, p));
        assert_eq!(t.procs[c], MProc::EMPTY);
    }

    #[test]
    fn a_parent_waiting_for_a_is_not_woken_by_b() {
        let mut t = seeded();
        let p = user();
        let (a, pid_a) = fork_in(&mut t, p);
        let (b, pid_b) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, p, pid_a, 0), WaitAction::Block);

        // B dies. The parent asked for A.
        set_zombie_in(&mut t.procs, b, status_exited(2));
        let before = t;
        assert_eq!(wake_parent_in(&mut t.procs, b), None);
        assert_eq!(t, before, "no wake: nothing moves");
        assert!(is_waiting_in(&t.procs, p));
        assert_eq!(t.procs[p].wait_pid, pid_a);
        assert_ne!(
            t.procs[b].flags & MF_DEAD,
            0,
            "B waits, a zombie, for a later wait"
        );

        // A dies: that is the wake.
        set_zombie_in(&mut t.procs, a, status_exited(1));
        let w = wake_parent_in(&mut t.procs, a).expect("A wakes the parent waiting for A");
        assert_eq!((w.child_pid, w.status), (pid_a, 0x0100));
        assert!(!is_waiting_in(&t.procs, p));

        // And B is still there for the next wait.
        assert_eq!(
            wait_in(&mut t.procs, p, -1, 0),
            WaitAction::Reap {
                slot: b,
                pid: pid_b,
                status: 0x0200
            }
        );
    }

    #[test]
    fn a_death_before_the_wait_is_collected_by_the_wait() {
        // The kill precedes the wait: nobody to wake, the zombie keeps.
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, c, status_signaled(SIGTERM));
        let before = t;
        assert_eq!(wake_parent_in(&mut t.procs, c), None);
        assert_eq!(t, before);
        assert_eq!(
            wait_in(&mut t.procs, p, pid, 0),
            WaitAction::Reap {
                slot: c,
                pid,
                status: 15
            }
        );
    }

    #[test]
    fn only_a_zombie_wakes_its_parent() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, p, -1, 0), WaitAction::Block);
        let before = t;
        // Still alive (say, its `SYS_EXIT` was refused): no wake, no reap.
        assert_eq!(wake_parent_in(&mut t.procs, c), None);
        // An empty slot and an out-of-range one.
        assert_eq!(wake_parent_in(&mut t.procs, c + 1), None);
        assert_eq!(wake_parent_in(&mut t.procs, NR_MPROCS), None);
        assert_eq!(wake_parent_in(&mut t.procs, usize::MAX), None);
        assert_eq!(t, before);
    }

    #[test]
    fn a_dead_or_absent_parent_is_not_woken() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        let (g, _) = fork_in(&mut t, c);
        // Force the shape a careless zombie-marking would leave: a dead parent
        // still flagged as waiting.
        t.procs[c].flags |= MF_DEAD | MF_WAITING;
        t.procs[c].wait_pid = WAIT_ANY;
        set_zombie_in(&mut t.procs, g, status_exited(0));
        let before = t;
        assert_eq!(
            wake_parent_in(&mut t.procs, g),
            None,
            "a zombie cannot be replied to"
        );
        assert_eq!(t, before);

        // The parent reaped: its pid names nobody.
        cleanup_in(&mut t.procs, c);
        let before = t;
        assert_eq!(wake_parent_in(&mut t.procs, g), None);
        assert_eq!(t, before);
    }

    #[test]
    fn pm_does_not_wake_itself() {
        // PM is its own parent. Were PM ever marked a zombie and waiting, the
        // wake must not hand back PM as its own reaped child.
        let mut t = seeded_stub_free();
        let pm = PM_PROC_NR.get() as usize;
        t.procs[pm].flags |= MF_DEAD | MF_WAITING;
        t.procs[pm].wait_pid = WAIT_ANY;
        assert_eq!(wake_parent_in(&mut t.procs, pm), None);
    }

    // --- Marking the zombie ----------------------------------------------

    #[test]
    fn a_zombie_keeps_no_wait_state() {
        // A parent blocked in `wait` (a SENDREC to PM) is itself killed.
        let mut t = seeded();
        let g = user();
        let (p, pid_p) = fork_in(&mut t, g);
        let (c, pid_c) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, p, pid_c, 0), WaitAction::Block);
        assert_eq!(wait_in(&mut t.procs, g, -1, 0), WaitAction::Block);

        assert!(set_zombie_in(&mut t.procs, p, status_signaled(SIGKILL)));
        assert_eq!(t.procs[p].flags, MF_IN_USE | MF_DEAD, "MF_WAITING is gone");
        assert_eq!(t.procs[p].wait_pid, WAIT_NONE);
        assert!(!is_waiting_in(&t.procs, p));

        // Its own parent, waiting for anyone, hears of the death.
        let w = wake_parent_in(&mut t.procs, p).expect("the grandparent is woken");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (g, pid_p, 9));

        // Its child dies later: there is no one to wake, and no reply is
        // aimed at the dead (now reaped) parent.
        set_zombie_in(&mut t.procs, c, status_exited(0));
        assert_eq!(wake_parent_in(&mut t.procs, c), None);
    }

    #[test]
    fn set_zombie_marks_only_a_live_process() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        assert!(set_zombie_in(&mut t.procs, c, status_exited(1)));
        // A second death does not rewrite the first one's status.
        assert!(!set_zombie_in(&mut t.procs, c, status_signaled(SIGKILL)));
        assert_eq!(t.procs[c].exit_status, 0x0100);
        // An empty slot stays empty — and allocatable.
        let free = c + 1;
        assert!(!set_zombie_in(&mut t.procs, free, status_exited(1)));
        assert_eq!(t.procs[free], MProc::EMPTY);
        assert_eq!(alloc_slot_in(&t.procs), Some(free));
        assert!(!set_zombie_in(&mut t.procs, NR_MPROCS, 0));
    }

    // --- PM_KILL ----------------------------------------------------------

    #[test]
    fn slot_of_pid_finds_live_processes_only() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(slot_of_pid_in(&t.procs, pid), Some(c));
        assert_eq!(
            slot_of_pid_in(&t.procs, 1),
            Some(INIT_PROC_NR.get() as usize)
        );
        assert_eq!(slot_of_pid_in(&t.procs, 0), Some(PM_PROC_NR.get() as usize));
        set_zombie_in(&mut t.procs, c, 0);
        assert_eq!(slot_of_pid_in(&t.procs, pid), None, "a zombie");
        cleanup_in(&mut t.procs, c);
        assert_eq!(slot_of_pid_in(&t.procs, pid), None, "reaped");
        assert_eq!(slot_of_pid_in(&t.procs, 999), None);
        assert_eq!(slot_of_pid_in(&t.procs, -1), None);
        // Empty slots hold pid 0 too; they are not PM.
        assert_eq!(
            slot_of_pid_in(&seeded_stub_free().procs, 0),
            Some(PM_PROC_NR.get() as usize)
        );
    }

    #[test]
    fn kill_terminates_a_user_process_without_touching_the_table() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        let before = t;
        assert_eq!(
            kill_decide_in(&t.procs, pid, SIGTERM),
            KillDecision::Terminate {
                slot: c,
                endpoint: 0x1000 + c as i32,
                status: 15
            }
        );
        assert_eq!(
            kill_decide_in(&t.procs, pid, SIGKILL),
            KillDecision::Terminate {
                slot: c,
                endpoint: 0x1000 + c as i32,
                status: 9
            }
        );
        // Deciding is not doing: a refused `SYS_EXIT` leaves a live process.
        assert_eq!(t, before);
        assert_eq!(getpid_in(&t.procs, c), Some((pid, t.procs[p].pid)));
    }

    #[test]
    fn kill_then_exit_then_zombie_then_wake() {
        // The order PM's `terminate` runs: decide, SYS_EXIT, mark, orphan,
        // wake.
        let mut t = seeded();
        let p = user();
        let (_, pid) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, p, pid, 0), WaitAction::Block);
        let KillDecision::Terminate { slot, status, .. } = kill_decide_in(&t.procs, pid, SIGTERM)
        else {
            panic!("a user process is killable");
        };
        assert!(set_zombie_in(&mut t.procs, slot, status));
        assert_eq!(orphan_in(&mut t.procs, pid), (0, 0), "it had no children");
        let w = wake_parent_in(&mut t.procs, slot).expect("the waiting parent is woken");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (p, pid, 15));
        assert!(wifsignaled(w.status));
        assert_eq!(wtermsig(w.status), SIGTERM);
        // Reaped: the pid is gone.
        assert_eq!(
            kill_decide_in(&t.procs, pid, SIGTERM),
            KillDecision::Err(ESRCH)
        );
    }

    #[test]
    fn signal_zero_probes() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        let before = t;
        assert_eq!(kill_decide_in(&t.procs, pid, 0), KillDecision::Probe);
        assert_eq!(
            kill_decide_in(&t.procs, t.procs[p].pid, 0),
            KillDecision::Probe
        );
        assert_eq!(t, before);
        set_zombie_in(&mut t.procs, c, 0);
        assert_eq!(kill_decide_in(&t.procs, pid, 0), KillDecision::Err(ESRCH));
    }

    #[test]
    fn an_ignored_signal_is_ok_and_does_nothing() {
        let mut t = seeded();
        let (_, pid) = fork_in(&mut t, user());
        let before = t;
        for sig in IGNORED {
            assert_eq!(
                kill_decide_in(&t.procs, pid, sig),
                KillDecision::Ignore,
                "sig {sig}"
            );
        }
        assert_eq!(t, before);
    }

    #[test]
    fn every_signal_number_decides_by_the_table() {
        let mut t = seeded();
        let (c, pid) = fork_in(&mut t, user());
        for sig in 1..NSIG as i32 {
            let want = match disposition(sig) {
                Disposition::Ignore => KillDecision::Ignore,
                Disposition::Terminate => KillDecision::Terminate {
                    slot: c,
                    endpoint: t.procs[c].endpoint,
                    status: sig,
                },
            };
            assert_eq!(kill_decide_in(&t.procs, pid, sig), want, "sig {sig}");
        }
    }

    #[test]
    fn a_bad_signal_is_einval_before_the_pid_is_looked_at() {
        let mut t = seeded();
        let (c, pid) = fork_in(&mut t, user());
        let nsig = NSIG as i32;
        for sig in [-1, nsig, nsig + 1, 64, i32::MAX, i32::MIN] {
            // A live target, a privileged one, and every flavour of ESRCH.
            for target in [pid, 1, 0, -1, 999, i32::MIN] {
                assert_eq!(
                    kill_decide_in(&t.procs, target, sig),
                    KillDecision::Err(EINVAL),
                    "pid {target} sig {sig}"
                );
            }
        }
        set_zombie_in(&mut t.procs, c, 0);
        assert_eq!(
            kill_decide_in(&t.procs, pid, nsig),
            KillDecision::Err(EINVAL)
        );
        // The edges that are valid.
        assert_eq!(kill_decide_in(&t.procs, 999, 0), KillDecision::Err(ESRCH));
        assert_eq!(
            kill_decide_in(&t.procs, 999, nsig - 1),
            KillDecision::Err(ESRCH)
        );
    }

    #[test]
    fn kill_of_no_such_process_is_esrch() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        // Process groups and "everyone": no such group exists. Pid 0 is the
        // caller's group on the wire, never PM (whose pid is 0).
        for target in [0, -1, -pid, i32::MIN] {
            for sig in [0, SIGTERM, SIGCHLD] {
                assert_eq!(
                    kill_decide_in(&t.procs, target, sig),
                    KillDecision::Err(ESRCH),
                    "pid {target} sig {sig}"
                );
            }
        }
        // Unknown.
        assert_eq!(
            kill_decide_in(&t.procs, 999, SIGTERM),
            KillDecision::Err(ESRCH)
        );
        assert_eq!(
            kill_decide_in(&t.procs, i32::MAX, SIGTERM),
            KillDecision::Err(ESRCH)
        );
        // A zombie, then a reaped pid — whatever the signal.
        set_zombie_in(&mut t.procs, c, status_exited(0));
        for sig in [0, SIGTERM, SIGCHLD] {
            assert_eq!(kill_decide_in(&t.procs, pid, sig), KillDecision::Err(ESRCH));
        }
        cleanup_in(&mut t.procs, c);
        assert_eq!(
            kill_decide_in(&t.procs, pid, SIGTERM),
            KillDecision::Err(ESRCH)
        );
    }

    #[test]
    fn kill_of_a_boot_server_or_init_is_eperm() {
        let t = seeded();
        let before = t;
        // Every seeded boot process but PM (pid 0 is unreachable: ESRCH).
        for slot in 0..NR_BOOT_PROCS {
            let pid = t.procs[slot].pid;
            if pid == 0 {
                continue;
            }
            // A terminating signal, an ignored one, and the probe: the
            // refusal does not depend on what the signal would have done.
            for sig in [SIGTERM, SIGKILL, SIGCHLD, SIGSTOP, 0] {
                assert_eq!(
                    kill_decide_in(&t.procs, pid, sig),
                    KillDecision::Err(EPERM),
                    "slot {slot} pid {pid} sig {sig}"
                );
            }
        }
        assert_eq!(
            kill_decide_in(&t.procs, 1, SIGKILL),
            KillDecision::Err(EPERM),
            "init"
        );
        assert_eq!(t, before);
    }

    // --- The kernel-raised path -------------------------------------------

    #[test]
    fn ksig_terminates_a_user_process_with_the_signal_in_its_status() {
        let mut t = seeded();
        let (c, _) = fork_in(&mut t, user());
        let before = t;
        assert_eq!(
            ksig_decide_in(&t.procs, c, bit(SIGSEGV)),
            KsigDecision::Terminate { status: 11 }
        );
        // Mixed with ignored signals, and several terminating ones.
        assert_eq!(
            ksig_decide_in(&t.procs, c, bit(SIGCHLD) | bit(SIGSEGV) | bit(SIGTERM)),
            KsigDecision::Terminate { status: 11 }
        );
        assert_eq!(
            ksig_decide_in(&t.procs, user(), bit(SIGSEGV)),
            KsigDecision::Terminate { status: 11 },
            "stub D's deliberate fault"
        );
        assert_eq!(t, before, "deciding does not mark the slot dead");
    }

    #[test]
    fn ksig_acknowledges_what_it_does_not_terminate() {
        let mut t = seeded();
        let (c, _) = fork_in(&mut t, user());
        let all_ignored = IGNORED.iter().fold(0u32, |m, &s| m | bit(s));
        // Only ignored signals pending: the process lives.
        assert_eq!(
            ksig_decide_in(&t.procs, c, all_ignored),
            KsigDecision::Acknowledge
        );
        assert_eq!(ksig_decide_in(&t.procs, c, 0), KsigDecision::Acknowledge);
        // A boot server is never terminated.
        let vm = VM_PROC_NR.get() as usize;
        assert_eq!(
            ksig_decide_in(&t.procs, vm, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
        let init = INIT_PROC_NR.get() as usize;
        assert_eq!(
            ksig_decide_in(&t.procs, init, bit(SIGKILL)),
            KsigDecision::Acknowledge
        );
        // Empty, out of range, already a zombie.
        assert_eq!(
            ksig_decide_in(&t.procs, c + 1, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
        assert_eq!(
            ksig_decide_in(&t.procs, NR_MPROCS, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
        set_zombie_in(&mut t.procs, c, status_exited(0));
        assert_eq!(
            ksig_decide_in(&t.procs, c, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
    }

    // --- The parent is a pid --------------------------------------------

    /// Five children of `init` on a stub-free table, where no fork-pool slot's
    /// number is its occupant's pid: slots 20..=24 hold pids 16..=20. Handed
    /// back as `(slot, pid)` pairs.
    fn five_under_init(t: &mut Table) -> [(usize, i32); 5] {
        let kids = [(); 5].map(|()| fork_in(t, init()));
        for (i, &(slot, pid)) in kids.iter().enumerate() {
            assert_eq!(slot, FORK_POOL_BASE + i);
            assert_eq!(pid, NR_BOOT_PROCS as i32 + i as i32);
            assert_ne!(slot as i32, pid);
        }
        kids
    }

    /// A child is found by its parent's pid, never by a slot number: the
    /// process whose *pid* is 20 has the child, and the process that sits in
    /// *slot* 20 does not — for `wait`, for `getppid` and for the wake.
    #[test]
    fn children_are_found_by_the_parents_pid() {
        let mut t = seeded_stub_free();
        let kids = five_under_init(&mut t);
        let (in_slot_20, _) = kids[0];
        let (with_pid_20, pid_20) = kids[4];
        assert_eq!((in_slot_20, pid_20), (20, 20));
        let (x, x_pid) = fork_in(&mut t, with_pid_20);
        assert_eq!(t.procs[x].parent, 20);
        assert_eq!(getpid_in(&t.procs, x), Some((x_pid, 20)));

        // The occupant of slot 20 (pid 16) has no children at all.
        for pid in [-1, x_pid] {
            assert_eq!(
                wait_in(&mut t.procs, in_slot_20, pid, 0),
                WaitAction::Err(ECHILD)
            );
            assert_eq!(
                wait_in(&mut t.procs, with_pid_20, pid, PM_WAIT_WNOHANG),
                WaitAction::NoHang
            );
        }
        // `init` waits for one of its own; the child's death wakes its parent
        // by pid and nobody else.
        assert_eq!(wait_in(&mut t.procs, with_pid_20, -1, 0), WaitAction::Block);
        let (counts, wake) = die_in(&mut t.procs, x, status_exited(6));
        assert_eq!(counts, (0, 0));
        let w = wake.expect("the parent, pid 20, is woken");
        assert_eq!(
            (w.parent_slot, w.parent_endpoint, w.child_pid, w.status),
            (with_pid_20, t.procs[with_pid_20].endpoint, x_pid, 0x0600)
        );
        assert!(!is_waiting_in(&t.procs, in_slot_20));
    }

    /// A process forked into a dead parent's slot is a stranger to that
    /// parent's children: it cannot wait for them and their deaths do not wake
    /// it. Run without [`orphan_in`], so the child still names the dead pid —
    /// what a death path that forgot to reparent would leave is an `ECHILD`,
    /// not an adopted child.
    #[test]
    fn a_newcomer_in_a_dead_parents_slot_does_not_inherit_its_children() {
        let mut t = seeded();
        let g = user();
        let (p, pid_p) = fork_in(&mut t, g);
        let (orphan, orphan_pid) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, p, status_exited(0));
        assert!(matches!(
            wait_in(&mut t.procs, g, -1, 0),
            WaitAction::Reap { .. }
        ));

        // A stranger forks into the freed slot, under another pid.
        assert_eq!(alloc_slot_in(&t.procs), Some(p));
        let stranger = p;
        let pid_g = t.procs[g].pid;
        let stranger_pid = set_child_at(&mut t, stranger, pid_g, 0x7777);
        assert_ne!(stranger_pid, pid_p);
        assert_eq!(
            t.procs[orphan].parent, pid_p,
            "the child names the dead pid"
        );

        let before = t;
        for pid in [-1, 0, orphan_pid] {
            assert_eq!(
                wait_in(&mut t.procs, stranger, pid, 0),
                WaitAction::Err(ECHILD)
            );
        }
        assert_eq!(t, before);
        // Even a stranger that is blocked in a wait of its own is not woken.
        let (_own, _) = fork_in(&mut t, stranger);
        assert_eq!(wait_in(&mut t.procs, stranger, -1, 0), WaitAction::Block);
        set_zombie_in(&mut t.procs, orphan, status_exited(3));
        assert_eq!(wake_parent_in(&mut t.procs, orphan), None);
        assert!(is_waiting_in(&t.procs, stranger));
    }

    // --- A death reparents ------------------------------------------------

    /// [`orphan_in`] hands a dead process's live child to `init` and frees its
    /// zombie child on the spot; the freed slot is the next fork's. Nothing
    /// else moves: not the dead process, not a grandchild, not a neighbour's
    /// child.
    #[test]
    fn orphan_moves_a_live_child_and_frees_a_zombie_child() {
        let mut t = seeded_stub_free();
        let (p, pid_p) = fork_in(&mut t, init());
        let (q, pid_q) = fork_in(&mut t, init());
        let (z, _) = fork_in(&mut t, p);
        let (live, live_pid) = fork_in(&mut t, p);
        let (grand, _) = fork_in(&mut t, live);
        let (theirs, _) = fork_in(&mut t, q);
        assert!(set_zombie_in(&mut t.procs, z, status_exited(9)));
        assert!(set_zombie_in(&mut t.procs, p, status_signaled(SIGKILL)));

        let mut want = t;
        want.procs[z] = MProc::EMPTY;
        want.procs[live].parent = INIT_PID;
        assert_eq!(orphan_in(&mut t.procs, pid_p), (1, 1), "(freed, moved)");
        assert_eq!(t, want);

        assert_eq!(
            t.procs[p].flags,
            MF_IN_USE | MF_DEAD,
            "the dead process waits for init"
        );
        assert_eq!(t.procs[grand].parent, live_pid);
        assert_eq!(t.procs[theirs].parent, pid_q);
        assert_eq!(
            alloc_slot_in(&t.procs),
            Some(z),
            "the zombie's slot is free"
        );
        let (again, _) = fork_in(&mut t, q);
        assert_eq!(again, z);
        // A second pass finds nothing left under that pid.
        let before = t;
        assert_eq!(orphan_in(&mut t.procs, pid_p), (0, 0));
        assert_eq!(t, before);
    }

    /// `getppid` of a child whose parent died is `init`'s pid, 1.
    #[test]
    fn getppid_of_a_reparented_child_is_init() {
        let mut t = seeded_stub_free();
        let (p, pid_p) = fork_in(&mut t, init());
        let (c, pid_c) = fork_in(&mut t, p);
        assert_eq!(getpid_in(&t.procs, c), Some((pid_c, pid_p)));
        assert_eq!(die_in(&mut t.procs, p, status_exited(0)), ((0, 1), None));
        assert_eq!(getpid_in(&t.procs, c), Some((pid_c, 1)));
        // And it stays 1 once the dead parent is reaped and its slot refilled.
        assert!(matches!(
            wait_in(&mut t.procs, init(), pid_p, 0),
            WaitAction::Reap { .. }
        ));
        let (newcomer, _) = fork_in(&mut t, init());
        assert_eq!(newcomer, p);
        assert_eq!(getpid_in(&t.procs, c), Some((pid_c, 1)));
        assert_eq!(
            wait_in(&mut t.procs, newcomer, -1, 0),
            WaitAction::Err(ECHILD)
        );
    }

    /// Handing `init` an orphan answers nobody: an `init` blocked in a wait for
    /// another child stays blocked, and the reparenting changes nothing in the
    /// table but the orphan's parent.
    #[test]
    fn a_reparent_wakes_nobody() {
        let mut t = seeded_stub_free();
        let (p, pid_p) = fork_in(&mut t, init());
        let (_q, pid_q) = fork_in(&mut t, init());
        let (c, _) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, init(), pid_q, 0), WaitAction::Block);

        assert!(set_zombie_in(&mut t.procs, p, status_exited(0)));
        let mut want = t;
        want.procs[c].parent = INIT_PID;
        assert_eq!(orphan_in(&mut t.procs, pid_p), (0, 1));
        assert_eq!(t, want, "only the orphan's parent moved");
        // The dead parent is not the child `init` asked for either.
        assert_eq!(wake_parent_in(&mut t.procs, p), None);
        assert!(is_waiting_in(&t.procs, init()));
        assert_eq!(t.procs[init()].wait_pid, pid_q);

        // The same with `init` waiting for any child: the reparent itself is
        // silent, and the one wake is for the dead parent, by its own pid.
        let mut t = seeded_stub_free();
        let (p, pid_p) = fork_in(&mut t, init());
        let (c, _) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t.procs, init(), -1, 0), WaitAction::Block);
        assert!(set_zombie_in(&mut t.procs, p, status_exited(5)));
        assert_eq!(orphan_in(&mut t.procs, pid_p), (0, 1));
        assert!(is_waiting_in(&t.procs, init()), "no wake at the reparent");
        assert!(is_live(&t.procs[c]));
        let w = wake_parent_in(&mut t.procs, p).expect("init hears of its child's death");
        assert_eq!((w.child_pid, w.status), (pid_p, 0x0500));
    }

    /// A reparented child that dies later is an ordinary child of `init`: an
    /// `init` blocked in a wait for any child is sent its pid and status, and
    /// the zombie is reaped.
    #[test]
    fn a_reparented_childs_death_wakes_an_init_waiting_for_any() {
        let mut t = seeded_stub_free();
        let (p, pid_p) = fork_in(&mut t, init());
        let (c, pid_c) = fork_in(&mut t, p);
        // The parent dies before `init` waits: nobody to wake.
        assert_eq!(die_in(&mut t.procs, p, status_exited(0)), ((0, 1), None));
        assert_eq!(
            wait_in(&mut t.procs, init(), -1, 0),
            WaitAction::Reap {
                slot: p,
                pid: pid_p,
                status: 0
            }
        );
        // The orphan is alive and `init`'s, so `init` blocks on it.
        assert_eq!(wait_in(&mut t.procs, init(), -1, 0), WaitAction::Block);
        let (counts, wake) = die_in(&mut t.procs, c, status_exited(0x2a));
        assert_eq!(counts, (0, 0));
        assert_eq!(
            wake,
            Some(Wake {
                parent_slot: init(),
                parent_endpoint: boot_endpoint(INIT_PROC_NR),
                child_pid: pid_c,
                status: 0x2a00,
            })
        );
        assert_eq!(t.procs[c], MProc::EMPTY);
        assert!(!is_waiting_in(&t.procs, init()));
        assert_eq!(
            wait_in(&mut t.procs, init(), -1, 0),
            WaitAction::Err(ECHILD)
        );
    }

    /// A reparented child that dies while `init` is not waiting keeps as a
    /// zombie for `init`'s next wait.
    #[test]
    fn a_reparented_childs_zombie_is_collected_by_inits_wait() {
        let mut t = seeded_stub_free();
        let (p, pid_p) = fork_in(&mut t, init());
        let (c, pid_c) = fork_in(&mut t, p);
        assert_eq!(die_in(&mut t.procs, p, status_exited(0)), ((0, 1), None));
        assert_eq!(
            die_in(&mut t.procs, c, status_signaled(SIGTERM)),
            ((0, 0), None)
        );
        assert!(matches!(
            wait_in(&mut t.procs, init(), pid_p, 0),
            WaitAction::Reap { .. }
        ));
        assert_eq!(
            wait_in(&mut t.procs, init(), pid_c, 0),
            WaitAction::Reap {
                slot: c,
                pid: pid_c,
                status: 15
            }
        );
    }

    /// A process killed while blocked in `wait`, with a live child and a
    /// zombie one: its zombie keeps no wait state, its zombie child's slot is
    /// free, its live child is `init`'s, and that child's later death is
    /// answered to nobody but an `init` that waits for it.
    #[test]
    fn a_process_killed_in_wait_leaves_its_children_settled() {
        let mut t = seeded_stub_free();
        let (g, _) = fork_in(&mut t, init());
        let (p, pid_p) = fork_in(&mut t, g);
        let (a, pid_a) = fork_in(&mut t, p);
        let (b, _) = fork_in(&mut t, p);
        set_zombie_in(&mut t.procs, b, status_exited(2));
        // Blocked on A although B is reapable: it asked for A.
        assert_eq!(wait_in(&mut t.procs, p, pid_a, 0), WaitAction::Block);
        assert_eq!(wait_in(&mut t.procs, g, -1, 0), WaitAction::Block);

        // `die_in`'s three steps, taken apart: the wake below reaps P's entry
        // to `EMPTY`, so what the zombie itself holds can only be read here,
        // between the two.
        assert!(is_waiting_in(&t.procs, p));
        assert!(set_zombie_in(&mut t.procs, p, status_signaled(SIGKILL)));
        assert!(!is_waiting_in(&t.procs, p), "a zombie waits for nobody");
        assert_eq!(t.procs[p].wait_pid, WAIT_NONE);
        let counts = orphan_in(&mut t.procs, pid_p);
        assert_eq!(counts, (1, 1), "B freed, A moved");
        let wake = wake_parent_in(&mut t.procs, p);
        let w = wake.expect("its own parent, waiting for any child, is woken");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (g, pid_p, 9));

        // Nothing of the dead process is left: no entry, no wait state, and no
        // entry naming its pid.
        assert_eq!(t.procs[p], MProc::EMPTY);
        assert_eq!(t.procs[b], MProc::EMPTY);
        assert!(t.procs.iter().all(|e| e.flags & MF_WAITING == 0));
        assert!(t.procs.iter().all(|e| e.flags == 0 || e.parent != pid_p));
        assert_eq!(getpid_in(&t.procs, a), Some((pid_a, 1)));

        // A's death: `init` is not waiting, so no reply is sent anywhere…
        assert_eq!(die_in(&mut t.procs, a, status_exited(1)), ((0, 0), None));
        // …and `init` collects it when it asks.
        assert_eq!(
            wait_in(&mut t.procs, init(), -1, 0),
            WaitAction::Reap {
                slot: a,
                pid: pid_a,
                status: 0x0100
            }
        );
    }

    /// Over the seeded table, in both arms: the only self-parent is PM and it
    /// is nobody's child; PM's one child is RS; and [`orphan_in`] changes
    /// nothing for a pid that parents nobody, for a pid nobody has, or for a
    /// pid at or below 0 — PM's own, which no death carries, so RS is never
    /// reparented and PM never touched.
    #[test]
    fn orphaning_over_the_seeded_table_spares_pm_and_rs() {
        let (pm, rs) = (PM_PROC_NR.get() as usize, RS_PROC_NR.get() as usize);
        for (stubs, seeded) in [(false, seeded_stub_free()), (true, seeded())] {
            let children_of =
                |pid: i32| seeded.procs.iter().filter(|e| is_child_of(e, pid)).count();
            assert_eq!(children_of(0), 1, "stubs={stubs}: PM's one child is RS");
            assert!(is_child_of(&seeded.procs[rs], 0));
            assert!(
                !is_child_of(&seeded.procs[pm], 0),
                "PM is not its own child"
            );
            for e in seeded.procs.iter().filter(|e| e.flags != 0) {
                assert!(!is_child_of(e, e.pid), "stubs={stubs} pid {}", e.pid);
                assert_eq!(e.parent == e.pid, e.pid == 0, "only PM is its own parent");
            }

            let mut t = seeded;
            // Childless in either arm: the last boot server, and pids nobody
            // holds — an empty slot's stored 0 among them.
            let childless = t.procs[NR_BOOT_PROCS - 1].pid;
            assert_eq!(children_of(childless), 0);
            for pid in [childless, 999, i32::MAX, 0, -1, WAIT_ANY, i32::MIN] {
                assert_eq!(
                    orphan_in(&mut t.procs, pid),
                    (0, 0),
                    "stubs={stubs} pid {pid}"
                );
                assert_eq!(t, seeded, "stubs={stubs} pid {pid}");
            }
            assert_eq!(t.procs[rs].parent, 0);
            assert_eq!(getpid_in(&t.procs, pm), Some((0, 0)));
        }
    }

    // --- The pid counter --------------------------------------------------

    /// The successor in the counter's cycle: plus one, and 2 after
    /// [`PID_MAX`]. Anything outside 2..=`PID_MAX` also answers 2.
    #[test]
    fn pid_after_steps_by_one_and_wraps_past_pid_max_to_2() {
        assert_eq!(PID_MAX, 30_000);
        assert_eq!(FIRST_COUNTED_PID, 2);
        assert_eq!(pid_after(2), 3);
        assert_eq!(pid_after(16), 17);
        assert_eq!(pid_after(29_998), 29_999);
        assert_eq!(pid_after(29_999), 30_000);
        assert_eq!(pid_after(30_000), 2, "past PID_MAX: 2, not 0, 1 or 30 001");
        for outside in [1, 0, -1, i32::MIN, 30_001, i32::MAX] {
            assert_eq!(pid_after(outside), 2, "pid {outside}");
        }
    }

    /// A pid is in use while an entry holds it — live or zombie — and free
    /// once that entry is reaped. An empty slot's stored 0 is nobody's pid.
    #[test]
    fn a_pid_is_in_use_while_a_live_or_zombie_entry_holds_it() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(pid, 20);
        assert!(pid_in_use_in(&t.procs, 20), "live");
        assert!(!pid_in_use_in(&t.procs, 21), "nobody's yet");
        assert!(set_zombie_in(&mut t.procs, c, status_exited(0)));
        assert!(pid_in_use_in(&t.procs, 20), "a zombie still holds its pid");
        reap_in(&mut t, p, 20);
        assert!(!pid_in_use_in(&t.procs, 20), "reaped");
        // The seeded pids, PM's 0 included, are held; nothing else is.
        for pid in 0..=19 {
            assert!(pid_in_use_in(&t.procs, pid), "pid {pid}");
        }
        for pid in [-1, 20, 999, PID_MAX, i32::MAX, i32::MIN] {
            assert!(!pid_in_use_in(&t.procs, pid), "pid {pid}");
        }
        // With no entry in use, the 0 every empty slot stores is not a pid.
        assert!(!pid_in_use_in(&Table::EMPTY.procs, 0));
    }

    /// Each fork takes the counter's pid and leaves the counter one further
    /// on: 20, 21, 22 from a counter at 20, which ends at 23.
    #[test]
    fn the_counter_steps_forward_one_fork_at_a_time() {
        let mut t = seeded();
        assert_eq!(t.next_pid, 20);
        for want in [20, 21, 22] {
            let (_, pid) = fork_in(&mut t, user());
            assert_eq!(pid, want);
            assert_eq!(t.next_pid, want + 1);
        }
        assert_eq!(t.next_pid, 23);
    }

    /// A pid taken for a fork that then failed — nothing was put in a slot —
    /// is not offered again: the next fork gets the one after it.
    #[test]
    fn a_pid_taken_for_a_fork_that_failed_is_skipped() {
        let mut t = seeded();
        let before = t.procs;
        assert_eq!(alloc_pid_in(&mut t), Some(20));
        assert_eq!(t.procs, before, "taking a pid fills no slot");
        let (_, pid) = fork_in(&mut t, user());
        assert_eq!(pid, 21);
    }

    /// The pid of a reaped process is not the next fork's. C is forked (20)
    /// and reaped, leaving 19 the highest pid held; D, forked next, is 21 —
    /// not 19 + 1 = 20 again.
    #[test]
    fn a_reaped_pid_is_not_handed_to_the_next_fork() {
        let mut t = seeded();
        let p = user();
        let c = fork_and_reap_in(&mut t, p);
        assert_eq!(c, 20);
        assert!(!pid_in_use_in(&t.procs, c), "C is gone, and its pid free");
        let d = fork_and_reap_in(&mut t, p);
        assert_eq!(d, 21);
        assert_ne!(d, c);
    }

    /// `kill` of a reaped pid stays `ESRCH` while other processes are forked:
    /// the five forks after the reap of pid 20 are 21..=25, none of them 20,
    /// though the first of them sits in the slot the reaped process left.
    #[test]
    fn kill_of_a_reaped_pid_is_esrch_across_later_forks() {
        let mut t = seeded();
        let p = user();
        let reaped = fork_and_reap_in(&mut t, p);
        assert_eq!(reaped, 20);
        assert_eq!(
            kill_decide_in(&t.procs, reaped, 0),
            KillDecision::Err(ESRCH)
        );
        for (i, want) in (21..=25).enumerate() {
            let (slot, pid) = fork_in(&mut t, p);
            assert_eq!((slot, pid), (FORK_POOL_BASE + i, want));
            for sig in [0, SIGTERM] {
                assert_eq!(
                    kill_decide_in(&t.procs, reaped, sig),
                    KillDecision::Err(ESRCH),
                    "after the fork of pid {pid}, sig {sig}"
                );
            }
            assert_eq!(slot_of_pid_in(&t.procs, reaped), None);
        }
    }

    /// The counter's pid is held by a **live** entry: it is stepped over. Pid
    /// 20 is alive and the counter is put back on 20; the fork gets 21 and the
    /// counter ends at 22.
    #[test]
    fn the_counter_skips_a_pid_a_live_process_holds() {
        let mut t = seeded();
        let (a, pid_a) = fork_in(&mut t, user());
        assert_eq!((pid_a, t.next_pid), (20, 21));
        assert!(is_live(&t.procs[a]));
        t.next_pid = 20;
        assert_eq!(alloc_pid_in(&mut t), Some(21));
        assert_eq!(t.next_pid, 22);
    }

    /// The counter's pid is held by a **zombie**: it is stepped over too — its
    /// parent can still `wait` for that pid. Pid 20 is a zombie and the
    /// counter is put back on 20; the fork gets 21 and the counter ends at 22.
    /// Once the zombie is reaped, a counter on 20 hands out 20.
    #[test]
    fn the_counter_skips_a_pid_a_zombie_holds() {
        let mut t = seeded();
        let p = user();
        let (z, pid_z) = fork_in(&mut t, p);
        assert_eq!((pid_z, t.next_pid), (20, 21));
        assert!(set_zombie_in(&mut t.procs, z, status_exited(3)));
        assert!(!is_live(&t.procs[z]));
        t.next_pid = 20;
        assert_eq!(alloc_pid_in(&mut t), Some(21));
        assert_eq!(t.next_pid, 22);

        reap_in(&mut t, p, 20);
        t.next_pid = 20;
        assert_eq!(alloc_pid_in(&mut t), Some(20));
        assert_eq!(t.next_pid, 21);
    }

    /// A run of held pids, live and zombie mixed, is stepped over whole: 20
    /// live, 21 a zombie, 22 live, the counter on 20 — the fork gets 23 and
    /// the counter ends at 24.
    #[test]
    fn the_counter_skips_a_run_of_held_pids() {
        let mut t = seeded();
        let p = user();
        let (_, pid_a) = fork_in(&mut t, p);
        let (z, pid_z) = fork_in(&mut t, p);
        let (_, pid_b) = fork_in(&mut t, p);
        assert_eq!((pid_a, pid_z, pid_b), (20, 21, 22));
        assert!(set_zombie_in(&mut t.procs, z, status_exited(0)));
        t.next_pid = 20;
        assert_eq!(alloc_pid_in(&mut t), Some(23));
        assert_eq!(t.next_pid, 24);
    }

    /// A counter on [`PID_MAX`] hands out `PID_MAX` itself — 30 000 is a pid —
    /// and the successor it stores is 2, not 30 001. One below, 29 999, there
    /// is no wrap yet: the stored successor is 30 000.
    #[test]
    fn at_pid_max_the_stored_successor_wraps_to_2() {
        let mut t = seeded_stub_free();
        t.next_pid = 29_999;
        assert_eq!(alloc_pid_in(&mut t), Some(29_999));
        assert_eq!(t.next_pid, 30_000);
        assert_eq!(alloc_pid_in(&mut t), Some(30_000));
        assert_eq!(t.next_pid, 2);
    }

    /// After the wrap the counter is on 2, and the next fork gets the first
    /// pid nobody holds: the boot servers hold 2..=15, so 16 — and 20 when the
    /// stubs hold 16..=19. The counter ends one past it.
    #[test]
    fn after_the_wrap_the_next_fork_skips_the_seeded_pids() {
        for (stubs, first) in [(false, 16), (true, 20)] {
            let mut t = Table::EMPTY;
            seed_in(&mut t, stubs);
            t.next_pid = PID_MAX;
            let (_, top) = fork_in(&mut t, init());
            assert_eq!((top, t.next_pid), (30_000, 2), "stubs={stubs}");
            let (_, pid) = fork_in(&mut t, init());
            assert_eq!(pid, first, "stubs={stubs}");
            assert_eq!(t.next_pid, first + 1, "stubs={stubs}");
        }
    }

    /// The wrap happens inside the scan too: the counter is on `PID_MAX` and
    /// a live process holds 30 000, so the scan goes 30 000 → 2 → … → 15, all
    /// held, and the fork gets 16. The counter ends at 17.
    #[test]
    fn a_held_pid_max_wraps_the_scan_to_2() {
        let mut t = seeded_stub_free();
        t.next_pid = PID_MAX;
        let (top_slot, top) = fork_in(&mut t, init());
        assert_eq!(top, 30_000);
        assert!(is_live(&t.procs[top_slot]));
        t.next_pid = PID_MAX;
        assert_eq!(alloc_pid_in(&mut t), Some(16));
        assert_eq!(t.next_pid, 17);
    }

    /// [`first_free_pid`] asks about pids in counter order from `start`, wraps
    /// from `PID_MAX` to 2, reads a `start` outside the cycle as 2, and never
    /// asks about a pid outside 2..=`PID_MAX`.
    #[test]
    fn the_scan_goes_in_order_and_wraps_from_pid_max_to_2() {
        assert_eq!(first_free_pid(77, |_| false), Some(77));
        assert_eq!(first_free_pid(77, |p| p == 77), Some(78));
        assert_eq!(first_free_pid(29_999, |p| p >= 29_999), Some(2));
        assert_eq!(first_free_pid(30_000, |p| p == 30_000), Some(2));
        // 30 000 and 2..=15 held: 16.
        assert_eq!(first_free_pid(30_000, |p| p == 30_000 || p <= 15), Some(16));
        for outside in [1, 0, -1, i32::MIN, 30_001, i32::MAX] {
            assert_eq!(first_free_pid(outside, |_| false), Some(2), "{outside}");
        }
        for start in [2, 16, 30_000, 0, i32::MAX] {
            let none = first_free_pid(start, |p| {
                assert!((2..=30_000).contains(&p), "asked about pid {p}");
                true
            });
            assert_eq!(none, None);
        }
    }

    /// Exhaustion. No table of [`NR_MPROCS`] entries can hold the cycle's
    /// 29 999 pids (2..=30 000), so the bound is tested on the scan itself with
    /// a predicate that claims them all: the answer is `None` — what `fork`
    /// turns into `EAGAIN` — after exactly 29 999 questions, one per pid,
    /// wherever the scan started.
    #[test]
    fn a_full_cycle_of_held_pids_ends_the_scan_with_none() {
        use core::cell::Cell;
        for start in [2, 16, 29_999, 30_000, 0, i32::MAX] {
            let asked = Cell::new(0u32);
            let got = first_free_pid(start, |_| {
                asked.set(asked.get() + 1);
                true
            });
            assert_eq!(got, None, "start {start}");
            assert_eq!(asked.get(), 30_000 - 2 + 1, "start {start}");
        }
    }

    /// The bound is not one short: with every pid held but the one just
    /// *behind* the start — the last the scan comes to — that pid is found, on
    /// the 29 999th question.
    #[test]
    fn the_scan_reaches_the_last_pid_of_the_cycle() {
        use core::cell::Cell;
        for (start, free) in [(2, 30_000), (3, 2), (16, 15), (30_000, 29_999)] {
            let asked = Cell::new(0u32);
            let got = first_free_pid(start, |p| {
                asked.set(asked.get() + 1);
                p != free
            });
            assert_eq!(got, Some(free), "start {start}");
            assert_eq!(asked.get(), 29_999, "start {start}");
        }
    }

    /// Pids stay unique through a whole turn of the counter and past its wrap.
    ///
    /// `init` has a child that lives throughout (pid 16) and one that stays a
    /// zombie throughout (pid 17), so the counter starts the loop at 18. Each
    /// round forks one child and, once five are alive, ends and reaps the
    /// oldest. 18..=30 000 is 30 000 − 18 + 1 = 29 983 pids, so round `n`
    /// (from 0) gets `18 + n` up to round 29 982, which gets 30 000; round
    /// 29 983 wraps — 2..=15 seeded, 16 live, 17 a zombie — to 18 again, free
    /// since round 5 reaped it. 50 rounds past the wrap are run.
    #[test]
    fn pids_stay_unique_through_a_wrap_of_the_counter() {
        const TURN: i32 = 30_000 - 18 + 1;
        assert_eq!(TURN, 29_983);
        let mut t = seeded_stub_free();
        let i = init();
        let (_, live_pid) = fork_in(&mut t, i);
        let (z, zombie_pid) = fork_in(&mut t, i);
        assert_eq!((live_pid, zombie_pid, t.next_pid), (16, 17, 18));
        assert!(set_zombie_in(&mut t.procs, z, status_exited(0)));

        let mut alive = std::collections::VecDeque::new();
        for n in 0..TURN + 50 {
            let (slot, pid) = fork_in(&mut t, i);
            assert_eq!(pid, 18 + n % TURN, "round {n}");
            let holders = t
                .procs
                .iter()
                .filter(|e| e.flags & MF_IN_USE != 0 && e.pid == pid)
                .count();
            assert_eq!(holders, 1, "round {n}: pid {pid} is held once");
            alive.push_back((slot, pid));
            if alive.len() > 5 {
                let (old_slot, old_pid) = alive.pop_front().unwrap();
                assert!(set_zombie_in(&mut t.procs, old_slot, status_exited(0)));
                reap_in(&mut t, i, old_pid);
                assert_eq!(
                    kill_decide_in(&t.procs, old_pid, 0),
                    KillDecision::Err(ESRCH)
                );
            }
        }
        // The two that were there throughout still are, under their own pids.
        assert_eq!(
            slot_of_pid_in(&t.procs, 16).map(|s| t.procs[s].parent),
            Some(INIT_PID)
        );
        assert_eq!(
            (t.procs[z].pid, t.procs[z].flags),
            (17, MF_IN_USE | MF_DEAD)
        );
    }
}

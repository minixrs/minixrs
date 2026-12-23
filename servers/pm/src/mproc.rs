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
//! ancestor); the Phase-4 demo stubs, when the opt-in `boot-stubs` feature
//! installs them, are ordinary user processes parented to INIT. Boot servers carry [`MF_PRIV_PROC`], which the kill path refuses to
//! terminate — delivering signals *to* system processes (MINIX's sig2mess)
//! waits for a consumer (RS restarts).
//!
//! Table shape follows `vm/region.rs` / `ds/registry.rs`: a fixed-capacity
//! `UnsafeCell` static behind a `#[repr(transparent)]` newtype, with all
//! logic in pure `*_in` helpers that carry the host unit tests; the thin
//! wrappers reaching the static are the only `unsafe`.
//!
//! ## Decide, then do (pre-Phase-7 chunk 8)
//!
//! Everything PM's `PM_WAIT`, `PM_KILL` and kernel-signal paths need to know is
//! decided here, with no IPC: which child a `wait` takes ([`wait_in`]), what a
//! signal does to its target ([`disposition`], [`kill_decide_in`],
//! [`ksig_decide_in`]), what status the parent reads ([`status_exited`],
//! [`status_signaled`]), and whether a death wakes a blocked parent
//! ([`wake_parent_in`]). The two *deciders* for a termination take the table by
//! shared reference and change nothing: the slot becomes a zombie
//! ([`set_zombie_in`]) only after the caller's `SYS_EXIT` succeeded, so a
//! refused exit leaves a live `mproc` entry beside the live kernel proc.

// Forward declarations for pre-Phase-7 chunk 8, task 4 (PM's `terminate`,
// `PM_WAIT` by pid and `PM_KILL`), which wires the chunk-8 helpers below into
// `main.rs` and retires the pre-chunk-8 ones they replace. Remove this allow
// in that task so whatever is left unused shows up.
#![allow(dead_code)]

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
/// `ClientRegions` table, and SCHED's policy table cannot silently disagree.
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
/// its parent `wait()`s and reaps it. Set by [`set_zombie_in`], which every
/// termination reaches *after* its `SYS_EXIT` succeeded, with the status of an
/// exit ([`status_exited`]) or of a death by signal ([`status_signaled`]).
///
/// The one exception is the pre-chunk-8 [`handle_kill_in`], which sets it ahead
/// of the caller's `SYS_EXIT` and records no status; it stays only until
/// `main.rs` moves to the deciders.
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

/// The `PM_WAIT` option bits PM accepts; any other bit is `EINVAL`.
const WAIT_OPTIONS: i32 = PM_WAIT_WNOHANG | PM_WAIT_WUNTRACED | PM_WAIT_WCONTINUED;

/// One `mproc` entry. The slot index *is* the kernel proc number, but once slots
/// recycle (4.6 fork/exit bump the endpoint generation) `boot_endpoint(slot)` no
/// longer identifies the occupant, so the generation-aware endpoint is stored
/// explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MProc {
    pub pid: i32,
    pub parent_slot: usize,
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
        parent_slot: 0,
        endpoint: 0,
        exit_status: 0,
        wait_pid: WAIT_NONE,
        flags: 0,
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

/// Disposition of a kill request against a slot — the pre-chunk-8 shape, kept
/// while `main.rs`'s `drain_ksigs` still calls [`handle_kill`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillAction {
    /// Ordinary user process: caller should terminate it (`SYS_EXIT`).
    Terminate,
    /// Boot system process: refuse — sig2mess is a later slice.
    SkipPrivileged,
    /// Unknown, unused, or already-dead slot: nothing to do.
    NotFound,
}

/// Seed the table with the boot image and, when `stubs` is set, the demo
/// stubs. Pure; called once from PM's SEF init via [`seed`], which passes the
/// `boot-stubs` feature's state. `stubs` is a parameter rather than a `cfg` on
/// the loop below so the host tests drive both arms whichever way the crate was
/// built: the feature is off by default, and CI's test jobs build the default.
fn seed_in(t: &mut [MProc; NR_MPROCS], stubs: bool) {
    let pm = PM_PROC_NR.get() as usize;
    let rs = RS_PROC_NR.get() as usize;
    let init = INIT_PROC_NR.get() as usize;

    // Every seeded proc is at generation 0, so its endpoint is `boot_endpoint`
    // of its slot (= kernel proc number). Forked children later store the
    // generation-aware endpoint `SYS_FORK` hands back.
    let ep = |slot: usize| boot_endpoint(ProcNr::new(slot as i32));

    // PM: pid 0, its own parent (MINIX `pm_init` patches itself the same way).
    t[pm] = MProc {
        pid: 0,
        parent_slot: pm,
        endpoint: ep(pm),
        exit_status: 0,
        wait_pid: WAIT_NONE,
        flags: MF_IN_USE | MF_PRIV_PROC,
    };
    // INIT: pid 1. A real boot process as of slice 4.8 (the kernel loader makes
    // it runnable); it drives fork/exec/wait through PM. `MF_PRIV_PROC` keeps it
    // unkillable (correct for PID 1) — that flag gates only the kill path, not
    // fork/wait/getpid, so PM still serves it as an ordinary client. It also
    // parents the demo stubs (pids advance from it below).
    t[init] = MProc {
        pid: 1,
        parent_slot: rs,
        endpoint: ep(init),
        exit_status: 0,
        wait_pid: WAIT_NONE,
        flags: MF_IN_USE | MF_PRIV_PROC,
    };

    // Remaining boot servers: next free pids in slot order, parented to RS
    // (the root system process) — except RS itself, parented to PM so no
    // process is its own ancestor besides PM.
    let mut next_pid = 2;
    for (slot, e) in t.iter_mut().enumerate().take(NR_BOOT_PROCS) {
        if slot == pm || slot == init {
            continue;
        }
        *e = MProc {
            pid: next_pid,
            parent_slot: if slot == rs { pm } else { rs },
            endpoint: ep(slot),
            exit_status: 0,
            wait_pid: WAIT_NONE,
            flags: MF_IN_USE | MF_PRIV_PROC,
        };
        next_pid += 1;
    }

    // Demo stubs (`boot-stubs` feature, opt-in): ordinary user processes,
    // parented to INIT, pids continuing past the boot servers and virtio driver
    // slots (slots 16..=19 → pids 16..=19). Skipped entirely when the feature is
    // off — the default — leaving 16..=19 empty to match the stub-free kernel;
    // `FORK_POOL_BASE` (20) is unaffected.
    if !stubs {
        return;
    }
    for (slot, e) in t
        .iter_mut()
        .enumerate()
        .skip(NR_BOOT_PROCS)
        .take(NR_STUB_PROCS)
    {
        *e = MProc {
            pid: next_pid,
            parent_slot: init,
            endpoint: ep(slot),
            exit_status: 0,
            wait_pid: WAIT_NONE,
            flags: MF_IN_USE,
        };
        next_pid += 1;
    }
}

/// Look up `(pid, ppid)` for `slot`. `None` for out-of-range, unused, or dead
/// slots — the caller replies `ESRCH`.
fn getpid_in(t: &[MProc; NR_MPROCS], slot: usize) -> Option<(i32, i32)> {
    let e = t.get(slot)?;
    if e.flags & MF_IN_USE == 0 || e.flags & MF_DEAD != 0 {
        return None;
    }
    Some((e.pid, t[e.parent_slot].pid))
}

/// Decide the kill disposition for `slot` and, when it is an ordinary live
/// user process, mark it dead. The caller performs the actual `SYS_EXIT`.
///
/// **The pre-chunk-8 path, and defective in the way spec P3 names:** it marks
/// the slot dead *before* that `SYS_EXIT`, so a refused exit leaves a dead
/// `mproc` entry over a live kernel proc; it records no status; and it leaves
/// an `MF_WAITING` the victim held in place. [`ksig_decide_in`] followed by
/// [`set_zombie_in`] is the replacement. Kept unchanged so `main.rs` behaves
/// as it did until it is moved over.
fn handle_kill_in(t: &mut [MProc; NR_MPROCS], slot: usize) -> KillAction {
    let Some(e) = t.get_mut(slot) else {
        return KillAction::NotFound;
    };
    if e.flags & MF_IN_USE == 0 || e.flags & MF_DEAD != 0 {
        return KillAction::NotFound;
    }
    if e.flags & MF_PRIV_PROC != 0 {
        return KillAction::SkipPrivileged;
    }
    e.flags |= MF_DEAD;
    KillAction::Terminate
}

// ---------------------------------------------------------------------------
// Fork / exit / wait table management (slice 4.6b). All pure `*_in` helpers.
// ---------------------------------------------------------------------------

/// True if `slot` holds a live (in-use, not-yet-reaped) process.
fn in_use_in(t: &[MProc; NR_MPROCS], slot: usize) -> bool {
    t.get(slot).is_some_and(|e| e.flags & MF_IN_USE != 0)
}

/// The parent slot of `slot`, or `None` if the slot is not in use.
fn parent_of_in(t: &[MProc; NR_MPROCS], slot: usize) -> Option<usize> {
    let e = t.get(slot)?;
    (e.flags & MF_IN_USE != 0).then_some(e.parent_slot)
}

/// The stored endpoint of `slot`, or `None` if the slot is not in use.
fn endpoint_of_in(t: &[MProc; NR_MPROCS], slot: usize) -> Option<Endpoint> {
    let e = t.get(slot)?;
    (e.flags & MF_IN_USE != 0).then_some(e.endpoint)
}

/// First free slot in the fork pool `[FORK_POOL_BASE, NR_MPROCS)`, or `None`
/// when the table is full (PM replies `EAGAIN`). MINIX `do_fork` scans `mproc`
/// the same way; the slot index becomes the child's kernel proc number.
fn alloc_slot_in(t: &[MProc; NR_MPROCS]) -> Option<usize> {
    (FORK_POOL_BASE..NR_MPROCS).find(|&slot| t[slot].flags == 0)
}

/// Next pid to assign: one past the highest pid any current entry holds (live
/// or zombie), so a pid is never reused while its predecessor is still around.
/// Pids climb monotonically as long as the high-water entry persists; after the
/// whole fork pool drains they may repeat — harmless, since the endpoint
/// generation (not the pid) is what guards slot recycling.
fn alloc_pid_in(t: &[MProc; NR_MPROCS]) -> i32 {
    let max = t
        .iter()
        .filter(|e| e.flags != 0)
        .map(|e| e.pid)
        .max()
        .unwrap_or(0);
    max + 1
}

/// Populate a freshly forked child at `slot`, returning its assigned pid. The
/// caller passes the generation-aware endpoint `SYS_FORK` handed back.
fn set_child_in(
    t: &mut [MProc; NR_MPROCS],
    slot: usize,
    parent_slot: usize,
    endpoint: Endpoint,
) -> i32 {
    let pid = alloc_pid_in(t);
    t[slot] = MProc {
        pid,
        parent_slot,
        endpoint,
        exit_status: 0,
        wait_pid: WAIT_NONE,
        flags: MF_IN_USE,
    };
    pid
}

/// Mark the live process in `slot` a zombie (terminated, awaiting reap),
/// recording the encoded `status` ([`status_exited`] / [`status_signaled`]).
/// Call it only once the kernel proc is really gone — after a successful
/// `SYS_EXIT` — and follow it with [`wake_parent_in`].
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

/// Set or clear `slot`'s `MF_WAITING` (parent blocked in `wait()`). Setting it
/// records a wait for [`WAIT_ANY`] — all the pre-chunk-8 `PM_WAIT` could ask
/// for; [`wait_in`] is what records a specific pid.
fn set_waiting_in(t: &mut [MProc; NR_MPROCS], slot: usize, waiting: bool) {
    if let Some(e) = t.get_mut(slot) {
        if waiting {
            e.flags |= MF_WAITING;
            e.wait_pid = WAIT_ANY;
        } else {
            e.flags &= !MF_WAITING;
            e.wait_pid = WAIT_NONE;
        }
    }
}

/// True if `slot` is a parent blocked in `wait()`.
fn is_waiting_in(t: &[MProc; NR_MPROCS], slot: usize) -> bool {
    t.get(slot).is_some_and(|e| e.flags & MF_WAITING != 0)
}

/// First zombie child of `parent_slot`, as `(slot, pid, exit_status)`, or `None`.
fn find_zombie_child_in(t: &[MProc; NR_MPROCS], parent_slot: usize) -> Option<(usize, i32, i32)> {
    t.iter().enumerate().find_map(|(slot, e)| {
        (e.flags & MF_IN_USE != 0 && e.flags & MF_DEAD != 0 && e.parent_slot == parent_slot)
            .then_some((slot, e.pid, e.exit_status))
    })
}

/// True if `parent_slot` has at least one still-live (non-zombie) child.
fn has_live_child_in(t: &[MProc; NR_MPROCS], parent_slot: usize) -> bool {
    t.iter().enumerate().any(|(slot, e)| {
        slot != parent_slot
            && e.flags & MF_IN_USE != 0
            && e.flags & MF_DEAD == 0
            && e.parent_slot == parent_slot
    })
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

/// True if the entry `e` at `slot` is a child — live or zombie — of
/// `parent_slot`. A process is never its own child (PM is seeded as its own
/// parent).
fn is_child_of(e: &MProc, slot: usize, parent_slot: usize) -> bool {
    slot != parent_slot && e.flags & MF_IN_USE != 0 && e.parent_slot == parent_slot
}

/// The slot of the **live** process with `pid`, or `None` for an unknown pid
/// or a zombie's. Pids are unique among current entries ([`alloc_pid_in`]).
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
/// A child is an entry whose `parent_slot` is the caller — and the caller must
/// itself be live: an empty or zombie slot has no children to wait for, even
/// when an orphan's entry still names it.
fn wait_in(t: &mut [MProc; NR_MPROCS], parent_slot: usize, pid: i32, options: i32) -> WaitAction {
    if options & !WAIT_OPTIONS != 0 {
        return WaitAction::Err(EINVAL);
    }
    let want = match pid {
        -1 | 0 => WAIT_ANY,
        p if p > 0 => p,
        _ => return WaitAction::Err(ECHILD),
    };
    if !t.get(parent_slot).is_some_and(is_live) {
        return WaitAction::Err(ECHILD);
    }
    let selected = |slot: usize, e: &MProc| {
        is_child_of(e, slot, parent_slot) && (want == WAIT_ANY || e.pid == want)
    };

    let zombie = t
        .iter()
        .enumerate()
        .find(|&(slot, e)| selected(slot, e) && e.flags & MF_DEAD != 0)
        .map(|(slot, e)| (slot, e.pid, e.exit_status));
    if let Some((slot, pid, status)) = zombie {
        cleanup_in(t, slot);
        return WaitAction::Reap { slot, pid, status };
    }
    if !t.iter().enumerate().any(|(slot, e)| selected(slot, e)) {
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

/// The wake: `child_slot` has just become a zombie — is its parent blocked in
/// a `wait()` this child satisfies?
///
/// It is when the parent is live, carries [`MF_WAITING`], and waits for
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
    let parent_slot = child.parent_slot;
    if parent_slot == child_slot {
        return None;
    }
    let parent = t.get_mut(parent_slot)?;
    if !is_live(parent) || parent.flags & MF_WAITING == 0 {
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

/// `UnsafeCell`-wrapped static table. See the module note for the
/// single-mutator invariant that makes the `Sync` impl sound.
#[repr(transparent)]
struct Table(UnsafeCell<[MProc; NR_MPROCS]>);

// SAFETY: PM is a single-threaded EL0 process with no interrupt handlers of
// its own; the table is only ever accessed from PM's straight-line SEF
// init + receive loop, so there is never concurrent access.
unsafe impl Sync for Table {}

static TABLE: Table = Table(UnsafeCell::new([MProc::EMPTY; NR_MPROCS]));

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
    getpid_in(t, slot)
}

/// Decide (and record) the kill disposition for `slot` in the global table.
pub fn handle_kill(slot: usize) -> KillAction {
    // SAFETY: single-mutator invariant (module note); no other reference into
    // the table is live during PM's straight-line loop.
    let t = unsafe { &mut *TABLE.0.get() };
    handle_kill_in(t, slot)
}

// Fork / exit / wait wrappers over the global table. Each is the only `unsafe`
// touching the static; the logic lives in the host-tested `*_in` helpers above.
// SAFETY (all): single-mutator invariant (module note); PM's straight-line loop
// never holds another live reference into the table across these calls.

/// True if `slot` holds a live process.
pub fn in_use(slot: usize) -> bool {
    in_use_in(unsafe { &*TABLE.0.get() }, slot)
}

/// The parent slot of `slot`, or `None` if not in use.
pub fn parent_of(slot: usize) -> Option<usize> {
    parent_of_in(unsafe { &*TABLE.0.get() }, slot)
}

/// The stored endpoint of `slot`, or `None` if not in use.
pub fn endpoint_of(slot: usize) -> Option<Endpoint> {
    endpoint_of_in(unsafe { &*TABLE.0.get() }, slot)
}

/// Allocate a free fork-pool slot, or `None` if the table is full.
pub fn alloc_slot() -> Option<usize> {
    alloc_slot_in(unsafe { &*TABLE.0.get() })
}

/// Populate a forked child at `slot`; returns its assigned pid.
pub fn set_child(slot: usize, parent_slot: usize, endpoint: Endpoint) -> i32 {
    set_child_in(unsafe { &mut *TABLE.0.get() }, slot, parent_slot, endpoint)
}

/// Mark the live process in `slot` a zombie carrying `status`; false if the
/// slot held no live process. See [`set_zombie_in`].
pub fn set_zombie(slot: usize, status: i32) -> bool {
    set_zombie_in(unsafe { &mut *TABLE.0.get() }, slot, status)
}

/// The slot of the live process with `pid`.
pub fn slot_of_pid(pid: i32) -> Option<usize> {
    slot_of_pid_in(unsafe { &*TABLE.0.get() }, pid)
}

/// Serve `PM_WAIT(pid, options)` for `parent_slot`: reap, block, or refuse.
/// See [`wait_in`].
pub fn wait(parent_slot: usize, pid: i32, options: i32) -> WaitAction {
    wait_in(unsafe { &mut *TABLE.0.get() }, parent_slot, pid, options)
}

/// After `child_slot` became a zombie: the reply owed to a parent blocked in a
/// `wait()` it satisfies, with the reap already done. See [`wake_parent_in`].
pub fn wake_parent(child_slot: usize) -> Option<Wake> {
    wake_parent_in(unsafe { &mut *TABLE.0.get() }, child_slot)
}

/// Decide `PM_KILL(pid, sig)` without changing the table. See
/// [`kill_decide_in`].
pub fn kill_decide(pid: i32, sig: i32) -> KillDecision {
    kill_decide_in(unsafe { &*TABLE.0.get() }, pid, sig)
}

/// Decide a kernel-raised signal set against `slot` without changing the
/// table. See [`ksig_decide_in`].
pub fn ksig_decide(slot: usize, bitmap: u32) -> KsigDecision {
    ksig_decide_in(unsafe { &*TABLE.0.get() }, slot, bitmap)
}

/// Set or clear `slot`'s waiting flag.
pub fn set_waiting(slot: usize, waiting: bool) {
    set_waiting_in(unsafe { &mut *TABLE.0.get() }, slot, waiting)
}

/// True if `slot` is a parent blocked in `wait()`.
pub fn is_waiting(slot: usize) -> bool {
    is_waiting_in(unsafe { &*TABLE.0.get() }, slot)
}

/// First zombie child of `parent_slot`, as `(slot, pid, exit_status)`.
pub fn find_zombie_child(parent_slot: usize) -> Option<(usize, i32, i32)> {
    find_zombie_child_in(unsafe { &*TABLE.0.get() }, parent_slot)
}

/// True if `parent_slot` has at least one still-live child.
pub fn has_live_child(parent_slot: usize) -> bool {
    has_live_child_in(unsafe { &*TABLE.0.get() }, parent_slot)
}

/// Release `slot` back to the free pool.
pub fn cleanup(slot: usize) {
    cleanup_in(unsafe { &mut *TABLE.0.get() }, slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::com::{
        SCHED_PROC_NR, STUB_A_PROC_NR, STUB_D_PROC_NR, VFS_PROC_NR, VM_PROC_NR,
    };
    use minixrs_kernel_shared::signal::{SIGABRT, SIGKILL, SIGSEGV, SIGTERM};

    /// A table seeded as a `boot-stubs` PM seeds it, whatever this crate was
    /// built with: the stubs are the only seeded *user* processes, so the kill,
    /// fork and wait tests below borrow them as their ordinary parent or victim.
    fn seeded() -> [MProc; NR_MPROCS] {
        let mut t = [MProc::EMPTY; NR_MPROCS];
        seed_in(&mut t, true);
        t
    }

    /// A table seeded as the default (stub-free) PM seeds it.
    fn seeded_stub_free() -> [MProc; NR_MPROCS] {
        let mut t = [MProc::EMPTY; NR_MPROCS];
        seed_in(&mut t, false);
        t
    }

    #[test]
    fn seed_assigns_boot_pids() {
        let t = seeded();
        // PM pid 0, INIT pid 1, then slot order: VFS(1)=2, RS(2)=3 … SCHED(9)=10.
        assert_eq!(t[PM_PROC_NR.get() as usize].pid, 0);
        assert_eq!(t[INIT_PROC_NR.get() as usize].pid, 1);
        assert_eq!(t[VFS_PROC_NR.get() as usize].pid, 2);
        assert_eq!(t[RS_PROC_NR.get() as usize].pid, 3);
        assert_eq!(t[VM_PROC_NR.get() as usize].pid, 8);
        assert_eq!(t[SCHED_PROC_NR.get() as usize].pid, 10);
        for (slot, e) in t.iter().enumerate().take(NR_BOOT_PROCS) {
            assert_eq!(e.flags, MF_IN_USE | MF_PRIV_PROC, "slot {slot}");
        }
    }

    #[test]
    fn seed_stub_pids_continue() {
        let t = seeded();
        for (i, slot) in (NR_BOOT_PROCS..NR_BOOT_PROCS + NR_STUB_PROCS).enumerate() {
            assert_eq!(t[slot].pid, NR_BOOT_PROCS as i32 + i as i32);
            assert_eq!(t[slot].flags, MF_IN_USE, "stubs are not PRIV_PROC");
            assert_eq!(t[slot].parent_slot, INIT_PROC_NR.get() as usize);
        }
    }

    #[test]
    fn seed_stub_free_leaves_stub_slots_empty() {
        let t = seeded_stub_free();
        let with = seeded();
        // The boot servers are seeded exactly as they are with the stubs on.
        for slot in 0..NR_BOOT_PROCS {
            assert_eq!(t[slot].pid, with[slot].pid, "slot {slot}");
            assert_eq!(t[slot].parent_slot, with[slot].parent_slot, "slot {slot}");
            assert_eq!(t[slot].endpoint, with[slot].endpoint, "slot {slot}");
            assert_eq!(t[slot].flags, MF_IN_USE | MF_PRIV_PROC, "slot {slot}");
        }
        // 16..=19 are reserved and empty; nothing above the boot image is seeded.
        for slot in NR_BOOT_PROCS..NR_MPROCS {
            assert!(!in_use_in(&t, slot), "slot {slot}");
            assert_eq!(getpid_in(&t, slot), None, "slot {slot}");
        }
        // The pool does not move, and the first child's pid follows the last
        // boot server's (15) instead of stub D's (19).
        assert_eq!(alloc_slot_in(&t), Some(FORK_POOL_BASE));
        let mut t = t;
        let init = INIT_PROC_NR.get() as usize;
        assert_eq!(
            set_child_in(&mut t, FORK_POOL_BASE, init, 0x1234),
            NR_BOOT_PROCS as i32
        );
    }

    #[test]
    fn seed_pids_are_unique() {
        let t = seeded();
        let mut seen = [false; 64];
        for e in t.iter().filter(|e| e.flags & MF_IN_USE != 0) {
            let pid = e.pid as usize;
            assert!(!seen[pid], "duplicate pid {pid}");
            seen[pid] = true;
        }
    }

    #[test]
    fn getpid_returns_pid_and_ppid() {
        let t = seeded();
        // PM is its own parent: (0, 0).
        assert_eq!(getpid_in(&t, PM_PROC_NR.get() as usize), Some((0, 0)));
        // VM's parent is RS (pid 3).
        assert_eq!(getpid_in(&t, VM_PROC_NR.get() as usize), Some((8, 3)));
        // Stubs are parented to INIT (pid 1).
        assert_eq!(getpid_in(&t, STUB_A_PROC_NR.get() as usize), Some((16, 1)));
        assert_eq!(getpid_in(&t, STUB_D_PROC_NR.get() as usize), Some((19, 1)));
    }

    #[test]
    fn getpid_unknown_slot_is_none() {
        let t = seeded();
        assert_eq!(getpid_in(&t, FORK_POOL_BASE), None, "unseeded slot");
        assert_eq!(getpid_in(&t, NR_MPROCS), None, "out of range");
    }

    #[test]
    fn getpid_dead_slot_is_none() {
        let mut t = seeded();
        let d = STUB_D_PROC_NR.get() as usize;
        assert_eq!(handle_kill_in(&mut t, d), KillAction::Terminate);
        assert_eq!(getpid_in(&t, d), None, "terminated proc has no pid");
    }

    #[test]
    fn kill_user_proc_terminates_and_marks_dead() {
        let mut t = seeded();
        let d = STUB_D_PROC_NR.get() as usize;
        assert_eq!(handle_kill_in(&mut t, d), KillAction::Terminate);
        assert_ne!(t[d].flags & MF_DEAD, 0);
    }

    #[test]
    fn kill_priv_proc_is_skipped() {
        let mut t = seeded();
        let vm = VM_PROC_NR.get() as usize;
        assert_eq!(handle_kill_in(&mut t, vm), KillAction::SkipPrivileged);
        assert_eq!(t[vm].flags & MF_DEAD, 0, "server must not be marked dead");
    }

    #[test]
    fn kill_dead_or_unknown_is_notfound() {
        let mut t = seeded();
        let d = STUB_D_PROC_NR.get() as usize;
        assert_eq!(handle_kill_in(&mut t, d), KillAction::Terminate);
        // A second kill on the same (now dead) slot finds nothing to do.
        assert_eq!(handle_kill_in(&mut t, d), KillAction::NotFound);
        assert_eq!(handle_kill_in(&mut t, 20), KillAction::NotFound);
        assert_eq!(handle_kill_in(&mut t, NR_MPROCS), KillAction::NotFound);
    }

    // --- Fork / exit / wait helpers (slice 4.6b) ---------------------------

    #[test]
    fn seed_stores_boot_endpoints() {
        let t = seeded();
        // Seeded procs are generation 0, so endpoint == boot_endpoint(slot).
        let e = STUB_D_PROC_NR.get() as usize;
        assert_eq!(t[e].endpoint, boot_endpoint(ProcNr::new(e as i32)));
        assert_eq!(endpoint_of_in(&t, e), Some(t[e].endpoint));
    }

    #[test]
    fn alloc_slot_returns_first_free_fork_pool_slot() {
        let mut t = seeded();
        // Seeded slots stop at FORK_POOL_BASE (20); the first free slot is it.
        assert_eq!(alloc_slot_in(&t), Some(FORK_POOL_BASE));
        // Occupy it, and the next free slot moves up by one.
        set_child_in(
            &mut t,
            FORK_POOL_BASE,
            STUB_D_PROC_NR.get() as usize,
            0x1234,
        );
        assert_eq!(alloc_slot_in(&t), Some(FORK_POOL_BASE + 1));
    }

    #[test]
    fn alloc_slot_none_when_pool_full() {
        let mut t = seeded();
        for slot in FORK_POOL_BASE..NR_MPROCS {
            set_child_in(&mut t, slot, 0, 0x1000 + slot as i32);
        }
        assert_eq!(alloc_slot_in(&t), None);
    }

    #[test]
    fn set_child_assigns_monotonic_pid_and_records_fields() {
        let mut t = seeded();
        let parent = STUB_D_PROC_NR.get() as usize; // pid 19 — a childless seeded proc
        let slot = alloc_slot_in(&t).unwrap();
        let pid = set_child_in(&mut t, slot, parent, 0xABCD);
        // Highest seeded pid is 19 (stub D) → child gets 20.
        assert_eq!(pid, 20);
        assert!(in_use_in(&t, slot));
        assert_eq!(parent_of_in(&t, slot), Some(parent));
        assert_eq!(endpoint_of_in(&t, slot), Some(0xABCD));
        // A live child is getpid-visible: (child pid, parent pid).
        assert_eq!(getpid_in(&t, slot), Some((20, 19)));
    }

    #[test]
    fn zombie_child_is_found_and_reaped() {
        let mut t = seeded();
        let parent = STUB_D_PROC_NR.get() as usize; // childless seeded proc
        let slot = alloc_slot_in(&t).unwrap();
        let pid = set_child_in(&mut t, slot, parent, 0xABCD);

        // Before exit: a live child, no zombie.
        assert!(has_live_child_in(&t, parent));
        assert_eq!(find_zombie_child_in(&t, parent), None);

        set_zombie_in(&mut t, slot, 0x0500);
        // Now a zombie, no longer counted as a live child.
        assert!(!has_live_child_in(&t, parent));
        assert_eq!(find_zombie_child_in(&t, parent), Some((slot, pid, 0x0500)));

        // Reap frees the slot.
        cleanup_in(&mut t, slot);
        assert_eq!(find_zombie_child_in(&t, parent), None);
        assert!(!in_use_in(&t, slot));
        assert_eq!(alloc_slot_in(&t), Some(slot)); // slot is reusable again
    }

    #[test]
    fn waiting_flag_round_trips() {
        let mut t = seeded();
        let parent = STUB_D_PROC_NR.get() as usize;
        assert!(!is_waiting_in(&t, parent));
        set_waiting_in(&mut t, parent, true);
        assert!(is_waiting_in(&t, parent));
        set_waiting_in(&mut t, parent, false);
        assert!(!is_waiting_in(&t, parent));
    }

    #[test]
    fn has_live_child_is_false_without_children() {
        let t = seeded();
        // Stub A has no children (parents are INIT-parented, none point at A).
        assert!(!has_live_child_in(&t, STUB_A_PROC_NR.get() as usize));
    }

    #[test]
    fn out_of_range_slots_are_inert() {
        let mut t = seeded();
        assert!(!in_use_in(&t, NR_MPROCS));
        assert_eq!(parent_of_in(&t, NR_MPROCS), None);
        assert_eq!(endpoint_of_in(&t, NR_MPROCS), None);
        // Mutators on an out-of-range slot are no-ops, not panics.
        set_zombie_in(&mut t, NR_MPROCS, 0);
        set_waiting_in(&mut t, NR_MPROCS, true);
        cleanup_in(&mut t, NR_MPROCS);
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

    /// Fork a child of `parent` into the next free slot; `(slot, pid)`.
    fn fork_in(t: &mut [MProc; NR_MPROCS], parent: usize) -> (usize, i32) {
        let slot = alloc_slot_in(t).unwrap();
        let pid = set_child_in(t, slot, parent, 0x1000 + slot as i32);
        (slot, pid)
    }

    /// An ordinary user process with no children of its own to borrow.
    fn user() -> usize {
        STUB_D_PROC_NR.get() as usize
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
            assert!(set_zombie_in(&mut t, c, status_exited(4)));
            assert_eq!(
                wait_in(&mut t, p, any, 0),
                WaitAction::Reap {
                    slot: c,
                    pid,
                    status: 0x0400
                },
                "pid {any}"
            );
            // The reap is part of the decision: the slot is free again and
            // the parent was never marked waiting.
            assert_eq!(t[c], MProc::EMPTY);
            assert_eq!(alloc_slot_in(&t), Some(c));
            assert!(!is_waiting_in(&t, p));
            // Nothing left to wait for.
            assert_eq!(wait_in(&mut t, p, any, 0), WaitAction::Err(ECHILD));
        }
    }

    #[test]
    fn wait_any_blocks_on_a_live_child_and_records_any() {
        for any in [-1, 0] {
            let mut t = seeded();
            let p = user();
            let (c, _) = fork_in(&mut t, p);
            assert_eq!(wait_in(&mut t, p, any, 0), WaitAction::Block);
            assert!(is_waiting_in(&t, p));
            assert_eq!(t[p].wait_pid, WAIT_ANY, "0 and -1 are both 'any'");
            assert!(in_use_in(&t, c), "the live child is untouched");
        }
    }

    #[test]
    fn wait_without_children_is_echild() {
        let mut t = seeded();
        let p = user();
        let before = t;
        for pid in [-1, 0, 1, 20, 999] {
            assert_eq!(wait_in(&mut t, p, pid, 0), WaitAction::Err(ECHILD));
            assert_eq!(
                wait_in(&mut t, p, pid, PM_WAIT_WNOHANG),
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
        set_zombie_in(&mut t, b, status_exited(7));

        // B is reapable, but the caller asked for A: it blocks, on A.
        assert_eq!(wait_in(&mut t, p, pid_a, 0), WaitAction::Block);
        assert!(is_waiting_in(&t, p));
        assert_eq!(t[p].wait_pid, pid_a);
        assert_ne!(t[b].flags & MF_DEAD, 0, "B is still a zombie");
        assert!(in_use_in(&t, a));

        // Asking for B gets B and leaves A alone.
        let mut t2 = seeded();
        let (a2, _) = fork_in(&mut t2, p);
        let (b2, pid_b2) = fork_in(&mut t2, p);
        assert_eq!(pid_b2, pid_b);
        set_zombie_in(&mut t2, a2, status_exited(1));
        set_zombie_in(&mut t2, b2, status_exited(7));
        assert_eq!(
            wait_in(&mut t2, p, pid_b2, 0),
            WaitAction::Reap {
                slot: b2,
                pid: pid_b2,
                status: 0x0700
            }
        );
        assert_ne!(t2[a2].flags & MF_DEAD, 0, "A was not reaped in B's place");
    }

    #[test]
    fn wait_any_reaps_the_lowest_slot_first() {
        let mut t = seeded();
        let p = user();
        let (a, pid_a) = fork_in(&mut t, p);
        let (b, pid_b) = fork_in(&mut t, p);
        set_zombie_in(&mut t, b, status_exited(2));
        set_zombie_in(&mut t, a, status_exited(1));
        assert_eq!(
            wait_in(&mut t, p, -1, 0),
            WaitAction::Reap {
                slot: a,
                pid: pid_a,
                status: 0x0100
            }
        );
        assert_eq!(
            wait_in(&mut t, p, -1, 0),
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
        set_zombie_in(&mut t, theirs, status_exited(3));
        let before = t;

        // A stranger's child — even a reapable one.
        assert_eq!(wait_in(&mut t, p, their_pid, 0), WaitAction::Err(ECHILD));
        // The caller itself, its own parent (init, pid 1), a pid nobody has.
        let own_pid = t[p].pid;
        assert_eq!(wait_in(&mut t, p, own_pid, 0), WaitAction::Err(ECHILD));
        assert_eq!(wait_in(&mut t, p, 1, 0), WaitAction::Err(ECHILD));
        assert_eq!(wait_in(&mut t, p, 999, 0), WaitAction::Err(ECHILD));
        assert_eq!(wait_in(&mut t, p, i32::MAX, 0), WaitAction::Err(ECHILD));
        assert_eq!(t, before, "a refused wait changes nothing");
    }

    #[test]
    fn wait_for_a_process_group_is_echild() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        set_zombie_in(&mut t, c, status_exited(0));
        let before = t;
        // Children exist, one reapable — a group still does not.
        for pid in [-2, -20, i32::MIN] {
            assert_eq!(wait_in(&mut t, p, pid, 0), WaitAction::Err(ECHILD));
            assert_eq!(
                wait_in(&mut t, p, pid, PM_WAIT_WNOHANG),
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
                wait_in(&mut t, p, pid, PM_WAIT_WNOHANG),
                WaitAction::NoHang,
                "pid {pid}"
            );
        }
        assert_eq!(t, before, "no waiting flag, no awaited pid");

        // A zombie that matches is still reaped under WNOHANG.
        set_zombie_in(&mut t, a, status_signaled(SIGTERM));
        assert_eq!(
            wait_in(&mut t, p, pid_a, PM_WAIT_WNOHANG),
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
        set_zombie_in(&mut t, b, status_exited(9));
        let before = t;
        assert_eq!(
            wait_in(&mut t, p, pid_a, PM_WAIT_WNOHANG),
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
            wait_in(&mut t, p, pid, noops | PM_WAIT_WNOHANG),
            WaitAction::NoHang
        );
        assert_eq!(wait_in(&mut t, p, pid, noops), WaitAction::Block);
        set_waiting_in(&mut t, p, false);
        set_zombie_in(&mut t, c, status_exited(4));
        for opts in [PM_WAIT_WUNTRACED, PM_WAIT_WCONTINUED] {
            let mut t = t;
            assert_eq!(
                wait_in(&mut t, p, pid, opts),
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
        set_zombie_in(&mut t, c, status_exited(4));
        let before = t;
        // 4 is WEXITED, 0x100_0000 WNOWAIT: waitid's, not waitpid's.
        for bad in [4, 0x10, 0x0100_0000, i32::MIN, -1, 4 | PM_WAIT_WNOHANG] {
            // …with a reapable child,
            assert_eq!(wait_in(&mut t, p, pid, bad), WaitAction::Err(EINVAL));
            assert_eq!(wait_in(&mut t, p, -1, bad), WaitAction::Err(EINVAL));
            // …and ahead of every ECHILD: a group, a stranger, no children.
            assert_eq!(wait_in(&mut t, p, -2, bad), WaitAction::Err(EINVAL));
            assert_eq!(wait_in(&mut t, p, 999, bad), WaitAction::Err(EINVAL));
            let childless = STUB_A_PROC_NR.get() as usize;
            assert_eq!(wait_in(&mut t, childless, -1, bad), WaitAction::Err(EINVAL));
        }
        assert_eq!(t, before, "the zombie is still there");
    }

    #[test]
    fn wait_from_a_slot_that_holds_no_live_process_is_echild() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        let (g, _) = fork_in(&mut t, c);
        set_zombie_in(&mut t, g, status_exited(1));
        // A zombie has no business waiting, whatever its children are.
        set_zombie_in(&mut t, c, status_exited(0));
        assert_eq!(wait_in(&mut t, c, -1, 0), WaitAction::Err(ECHILD));
        // An empty slot named by an orphan zombie, and an out-of-range one.
        cleanup_in(&mut t, c);
        let before = t;
        assert_eq!(wait_in(&mut t, c, -1, 0), WaitAction::Err(ECHILD));
        assert_eq!(wait_in(&mut t, NR_MPROCS, -1, 0), WaitAction::Err(ECHILD));
        assert_eq!(wait_in(&mut t, usize::MAX, -1, 0), WaitAction::Err(ECHILD));
        assert_eq!(t, before, "the orphan zombie is not reaped by nobody");
    }

    #[test]
    fn pm_is_not_its_own_child() {
        // PM is seeded as its own parent; that must not make `wait` block on
        // itself for ever.
        let pm = PM_PROC_NR.get() as usize;
        let mut t = [MProc::EMPTY; NR_MPROCS];
        t[pm] = seeded_stub_free()[pm];
        assert_eq!(t[pm].parent_slot, pm);
        for pid in [-1, 0] {
            assert_eq!(wait_in(&mut t, pm, pid, 0), WaitAction::Err(ECHILD));
        }
        assert!(!is_waiting_in(&t, pm));
        // With the boot image seeded, PM's one real child is RS.
        let mut t = seeded_stub_free();
        assert_eq!(wait_in(&mut t, pm, 0, PM_WAIT_WNOHANG), WaitAction::NoHang);
    }

    // --- The wake ---------------------------------------------------------

    #[test]
    fn a_parent_waiting_for_any_child_is_woken_by_one() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t, p, -1, 0), WaitAction::Block);
        assert!(set_zombie_in(&mut t, c, status_signaled(SIGTERM)));
        assert_eq!(
            wake_parent_in(&mut t, c),
            Some(Wake {
                parent_slot: p,
                parent_endpoint: t[p].endpoint,
                child_pid: pid,
                status: 15,
            })
        );
        // The bookkeeping is done: the parent runs again, the child is gone.
        assert!(!is_waiting_in(&t, p));
        assert_eq!(t[p].wait_pid, WAIT_NONE);
        assert_eq!(t[c], MProc::EMPTY);
        // Once only.
        assert_eq!(wake_parent_in(&mut t, c), None);
    }

    #[test]
    fn a_parent_waiting_for_one_pid_is_woken_by_that_child() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t, p, pid, 0), WaitAction::Block);
        set_zombie_in(&mut t, c, status_exited(4));
        let w = wake_parent_in(&mut t, c).expect("the awaited child wakes its parent");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (p, pid, 0x0400));
        assert_eq!(w.parent_endpoint, boot_endpoint(ProcNr::new(p as i32)));
        assert!(!is_waiting_in(&t, p));
        assert_eq!(t[c], MProc::EMPTY);
    }

    #[test]
    fn a_parent_waiting_for_a_is_not_woken_by_b() {
        let mut t = seeded();
        let p = user();
        let (a, pid_a) = fork_in(&mut t, p);
        let (b, pid_b) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t, p, pid_a, 0), WaitAction::Block);

        // B dies. The parent asked for A.
        set_zombie_in(&mut t, b, status_exited(2));
        let before = t;
        assert_eq!(wake_parent_in(&mut t, b), None);
        assert_eq!(t, before, "no wake: nothing moves");
        assert!(is_waiting_in(&t, p));
        assert_eq!(t[p].wait_pid, pid_a);
        assert_ne!(
            t[b].flags & MF_DEAD,
            0,
            "B waits, a zombie, for a later wait"
        );

        // A dies: that is the wake.
        set_zombie_in(&mut t, a, status_exited(1));
        let w = wake_parent_in(&mut t, a).expect("A wakes the parent waiting for A");
        assert_eq!((w.child_pid, w.status), (pid_a, 0x0100));
        assert!(!is_waiting_in(&t, p));

        // And B is still there for the next wait.
        assert_eq!(
            wait_in(&mut t, p, -1, 0),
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
        set_zombie_in(&mut t, c, status_signaled(SIGTERM));
        let before = t;
        assert_eq!(wake_parent_in(&mut t, c), None);
        assert_eq!(t, before);
        assert_eq!(
            wait_in(&mut t, p, pid, 0),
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
        assert_eq!(wait_in(&mut t, p, -1, 0), WaitAction::Block);
        let before = t;
        // Still alive (say, its `SYS_EXIT` was refused): no wake, no reap.
        assert_eq!(wake_parent_in(&mut t, c), None);
        // An empty slot and an out-of-range one.
        assert_eq!(wake_parent_in(&mut t, c + 1), None);
        assert_eq!(wake_parent_in(&mut t, NR_MPROCS), None);
        assert_eq!(wake_parent_in(&mut t, usize::MAX), None);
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
        t[c].flags |= MF_DEAD | MF_WAITING;
        t[c].wait_pid = WAIT_ANY;
        set_zombie_in(&mut t, g, status_exited(0));
        let before = t;
        assert_eq!(
            wake_parent_in(&mut t, g),
            None,
            "a zombie cannot be replied to"
        );
        assert_eq!(t, before);

        // The parent reaped and its slot empty: nobody there.
        cleanup_in(&mut t, c);
        let before = t;
        assert_eq!(wake_parent_in(&mut t, g), None);
        assert_eq!(t, before);
    }

    #[test]
    fn pm_does_not_wake_itself() {
        // PM is its own parent. Were PM ever marked a zombie and waiting, the
        // wake must not hand back PM as its own reaped child.
        let mut t = seeded_stub_free();
        let pm = PM_PROC_NR.get() as usize;
        t[pm].flags |= MF_DEAD | MF_WAITING;
        t[pm].wait_pid = WAIT_ANY;
        assert_eq!(wake_parent_in(&mut t, pm), None);
    }

    // --- Marking the zombie ----------------------------------------------

    #[test]
    fn a_zombie_keeps_no_wait_state() {
        // A parent blocked in `wait` (a SENDREC to PM) is itself killed.
        let mut t = seeded();
        let g = user();
        let (p, pid_p) = fork_in(&mut t, g);
        let (c, pid_c) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t, p, pid_c, 0), WaitAction::Block);
        assert_eq!(wait_in(&mut t, g, -1, 0), WaitAction::Block);

        assert!(set_zombie_in(&mut t, p, status_signaled(SIGKILL)));
        assert_eq!(t[p].flags, MF_IN_USE | MF_DEAD, "MF_WAITING is gone");
        assert_eq!(t[p].wait_pid, WAIT_NONE);
        assert!(!is_waiting_in(&t, p));

        // Its own parent, waiting for anyone, hears of the death.
        let w = wake_parent_in(&mut t, p).expect("the grandparent is woken");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (g, pid_p, 9));

        // Its child dies later: there is no one to wake, and no reply is
        // aimed at the dead (now reaped) parent.
        set_zombie_in(&mut t, c, status_exited(0));
        assert_eq!(wake_parent_in(&mut t, c), None);
    }

    #[test]
    fn set_zombie_marks_only_a_live_process() {
        let mut t = seeded();
        let p = user();
        let (c, _) = fork_in(&mut t, p);
        assert!(set_zombie_in(&mut t, c, status_exited(1)));
        // A second death does not rewrite the first one's status.
        assert!(!set_zombie_in(&mut t, c, status_signaled(SIGKILL)));
        assert_eq!(t[c].exit_status, 0x0100);
        // An empty slot stays empty — and allocatable.
        let free = c + 1;
        assert!(!set_zombie_in(&mut t, free, status_exited(1)));
        assert_eq!(t[free], MProc::EMPTY);
        assert_eq!(alloc_slot_in(&t), Some(free));
        assert!(!set_zombie_in(&mut t, NR_MPROCS, 0));
    }

    #[test]
    fn set_waiting_keeps_the_awaited_pid_in_step() {
        // The pre-chunk-8 entry point means "any child".
        let mut t = seeded();
        let p = user();
        set_waiting_in(&mut t, p, true);
        assert_eq!(t[p].wait_pid, WAIT_ANY);
        set_waiting_in(&mut t, p, false);
        assert_eq!(t[p].wait_pid, WAIT_NONE);
        assert_eq!(t[p], seeded()[p]);
    }

    // --- PM_KILL ----------------------------------------------------------

    #[test]
    fn slot_of_pid_finds_live_processes_only() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        assert_eq!(slot_of_pid_in(&t, pid), Some(c));
        assert_eq!(slot_of_pid_in(&t, 1), Some(INIT_PROC_NR.get() as usize));
        assert_eq!(slot_of_pid_in(&t, 0), Some(PM_PROC_NR.get() as usize));
        set_zombie_in(&mut t, c, 0);
        assert_eq!(slot_of_pid_in(&t, pid), None, "a zombie");
        cleanup_in(&mut t, c);
        assert_eq!(slot_of_pid_in(&t, pid), None, "reaped");
        assert_eq!(slot_of_pid_in(&t, 999), None);
        assert_eq!(slot_of_pid_in(&t, -1), None);
        // Empty slots hold pid 0 too; they are not PM.
        assert_eq!(
            slot_of_pid_in(&seeded_stub_free(), 0),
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
            kill_decide_in(&t, pid, SIGTERM),
            KillDecision::Terminate {
                slot: c,
                endpoint: 0x1000 + c as i32,
                status: 15
            }
        );
        assert_eq!(
            kill_decide_in(&t, pid, SIGKILL),
            KillDecision::Terminate {
                slot: c,
                endpoint: 0x1000 + c as i32,
                status: 9
            }
        );
        // Deciding is not doing: a refused `SYS_EXIT` leaves a live process.
        assert_eq!(t, before);
        assert_eq!(getpid_in(&t, c), Some((pid, t[p].pid)));
    }

    #[test]
    fn kill_then_exit_then_zombie_then_wake() {
        // The order PM's `terminate` runs: decide, SYS_EXIT, mark, wake.
        let mut t = seeded();
        let p = user();
        let (_, pid) = fork_in(&mut t, p);
        assert_eq!(wait_in(&mut t, p, pid, 0), WaitAction::Block);
        let KillDecision::Terminate { slot, status, .. } = kill_decide_in(&t, pid, SIGTERM) else {
            panic!("a user process is killable");
        };
        assert!(set_zombie_in(&mut t, slot, status));
        let w = wake_parent_in(&mut t, slot).expect("the waiting parent is woken");
        assert_eq!((w.parent_slot, w.child_pid, w.status), (p, pid, 15));
        assert!(wifsignaled(w.status));
        assert_eq!(wtermsig(w.status), SIGTERM);
        // Reaped: the pid is gone.
        assert_eq!(kill_decide_in(&t, pid, SIGTERM), KillDecision::Err(ESRCH));
    }

    #[test]
    fn signal_zero_probes() {
        let mut t = seeded();
        let p = user();
        let (c, pid) = fork_in(&mut t, p);
        let before = t;
        assert_eq!(kill_decide_in(&t, pid, 0), KillDecision::Probe);
        assert_eq!(kill_decide_in(&t, t[p].pid, 0), KillDecision::Probe);
        assert_eq!(t, before);
        set_zombie_in(&mut t, c, 0);
        assert_eq!(kill_decide_in(&t, pid, 0), KillDecision::Err(ESRCH));
    }

    #[test]
    fn an_ignored_signal_is_ok_and_does_nothing() {
        let mut t = seeded();
        let (_, pid) = fork_in(&mut t, user());
        let before = t;
        for sig in IGNORED {
            assert_eq!(
                kill_decide_in(&t, pid, sig),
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
                    endpoint: t[c].endpoint,
                    status: sig,
                },
            };
            assert_eq!(kill_decide_in(&t, pid, sig), want, "sig {sig}");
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
                    kill_decide_in(&t, target, sig),
                    KillDecision::Err(EINVAL),
                    "pid {target} sig {sig}"
                );
            }
        }
        set_zombie_in(&mut t, c, 0);
        assert_eq!(kill_decide_in(&t, pid, nsig), KillDecision::Err(EINVAL));
        // The edges that are valid.
        assert_eq!(kill_decide_in(&t, 999, 0), KillDecision::Err(ESRCH));
        assert_eq!(kill_decide_in(&t, 999, nsig - 1), KillDecision::Err(ESRCH));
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
                    kill_decide_in(&t, target, sig),
                    KillDecision::Err(ESRCH),
                    "pid {target} sig {sig}"
                );
            }
        }
        // Unknown.
        assert_eq!(kill_decide_in(&t, 999, SIGTERM), KillDecision::Err(ESRCH));
        assert_eq!(
            kill_decide_in(&t, i32::MAX, SIGTERM),
            KillDecision::Err(ESRCH)
        );
        // A zombie, then a reaped pid — whatever the signal.
        set_zombie_in(&mut t, c, status_exited(0));
        for sig in [0, SIGTERM, SIGCHLD] {
            assert_eq!(kill_decide_in(&t, pid, sig), KillDecision::Err(ESRCH));
        }
        cleanup_in(&mut t, c);
        assert_eq!(kill_decide_in(&t, pid, SIGTERM), KillDecision::Err(ESRCH));
    }

    #[test]
    fn kill_of_a_boot_server_or_init_is_eperm() {
        let t = seeded();
        let before = t;
        // Every seeded boot process but PM (pid 0 is unreachable: ESRCH).
        for slot in 0..NR_BOOT_PROCS {
            let pid = t[slot].pid;
            if pid == 0 {
                continue;
            }
            // A terminating signal, an ignored one, and the probe: the
            // refusal does not depend on what the signal would have done.
            for sig in [SIGTERM, SIGKILL, SIGCHLD, SIGSTOP, 0] {
                assert_eq!(
                    kill_decide_in(&t, pid, sig),
                    KillDecision::Err(EPERM),
                    "slot {slot} pid {pid} sig {sig}"
                );
            }
        }
        assert_eq!(
            kill_decide_in(&t, 1, SIGKILL),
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
            ksig_decide_in(&t, c, bit(SIGSEGV)),
            KsigDecision::Terminate { status: 11 }
        );
        // Mixed with ignored signals, and several terminating ones.
        assert_eq!(
            ksig_decide_in(&t, c, bit(SIGCHLD) | bit(SIGSEGV) | bit(SIGTERM)),
            KsigDecision::Terminate { status: 11 }
        );
        assert_eq!(
            ksig_decide_in(&t, user(), bit(SIGSEGV)),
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
            ksig_decide_in(&t, c, all_ignored),
            KsigDecision::Acknowledge
        );
        assert_eq!(ksig_decide_in(&t, c, 0), KsigDecision::Acknowledge);
        // A boot server is never terminated.
        let vm = VM_PROC_NR.get() as usize;
        assert_eq!(
            ksig_decide_in(&t, vm, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
        let init = INIT_PROC_NR.get() as usize;
        assert_eq!(
            ksig_decide_in(&t, init, bit(SIGKILL)),
            KsigDecision::Acknowledge
        );
        // Empty, out of range, already a zombie.
        assert_eq!(
            ksig_decide_in(&t, c + 1, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
        assert_eq!(
            ksig_decide_in(&t, NR_MPROCS, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
        set_zombie_in(&mut t, c, status_exited(0));
        assert_eq!(
            ksig_decide_in(&t, c, bit(SIGSEGV)),
            KsigDecision::Acknowledge
        );
    }

    // --- A known limitation, pinned so chunk 10 meets it -------------------

    #[test]
    fn slot_reuse_hands_an_orphan_to_the_new_occupant() {
        // NOT a behaviour to rely on — a characterisation of the no-reparenting
        // gap (`handle_exit`'s note; spec P8 leaves it to chunk 10). Children
        // key on the parent's *slot*, so when a parent is reaped while its
        // child lives and a later fork lands in the freed slot, the newcomer
        // inherits the orphan: it can wait for it, and is woken by its death.
        let mut t = seeded();
        let g = user();
        let (p, _) = fork_in(&mut t, g);
        let (orphan, orphan_pid) = fork_in(&mut t, p);
        set_zombie_in(&mut t, p, status_exited(0));
        assert!(matches!(wait_in(&mut t, g, -1, 0), WaitAction::Reap { .. }));

        // While the slot is empty nobody can collect the orphan.
        assert_eq!(wait_in(&mut t, p, -1, 0), WaitAction::Err(ECHILD));

        // A stranger forks into the freed slot…
        assert_eq!(alloc_slot_in(&t), Some(p));
        let stranger = p;
        set_child_in(&mut t, stranger, g, 0x7777);
        // …and the orphan is now, wrongly, its child.
        assert_eq!(wait_in(&mut t, stranger, orphan_pid, 0), WaitAction::Block);
        set_zombie_in(&mut t, orphan, status_exited(3));
        let w = wake_parent_in(&mut t, orphan).expect("the stranger is woken");
        assert_eq!((w.parent_slot, w.parent_endpoint), (stranger, 0x7777));
    }
}

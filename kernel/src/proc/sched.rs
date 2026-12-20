// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Priority-banded round-robin scheduler.
//!
//! Slice 2.4 grows `proc::sched` from the slice-2.3 stub (one fixed
//! current-proc tracker) into a real run-queue scheduler. Layout mirrors
//! MINIX 3 `kernel/proc.c:1605` (`enqueue`), `:1726` (`dequeue`), and
//! `:1795` (`pick_proc`), with two simplifications:
//!
//! - Queue linkage is a [`ProcNr`] index (`Proc::next_ready`) rather than a
//!   raw `struct proc *` — the project-wide convention from
//!   `docs/conventions/kernel.md`.
//! - No per-CPU run queues. Slice 2.4 is single-CPU.
//!
//! Concurrency model: the kernel runs DAIF-masked, so neither EL1 code nor
//! the IRQ handler can be interrupted by *another* IRQ before it finishes.
//! The IRQ stub itself is the only async writer; it runs to completion
//! before returning to EL0. That gives us the same single-threaded invariant
//! as the rest of the boot path, so we use the same `UnsafeCell` + `Sync`
//! newtype pattern documented on `ProcStorage` / `PrivStorage`.

use core::cell::UnsafeCell;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};

use minixrs_kernel_shared::ProcNr;
use minixrs_kernel_shared::endpoint::{Endpoint, NONE};

use crate::arch::ArchRegisterFrame;
use crate::proc::Proc;
use crate::proc::flags::RTS_NO_QUANTUM;
use crate::proc::table::proc_slot_mut;
use crate::uart::Uart;

/// Leading delegated quantum-exhaust events to trace explicitly, so the boot log
/// shows the kernel handing a SCHED-scheduled proc to its scheduler. Steady
/// state is dwarfed by stub C's SYS_GETINFO flood, so without a head carve-out
/// the modulo-100 `[ksys]` sampler would rarely catch SCHED's re-admit (same
/// reasoning as `ipc::TRACE_HEAD` and `do_vmctl::VMCTL_TRACE_HEAD`).
const NOQ_TRACE_HEAD: u64 = 6;
/// Count of delegated (non-kernel-scheduled) quantum-exhaust events, for the
/// head trace above.
static NOQ_COUNT: AtomicU64 = AtomicU64::new(0);

/// Number of scheduling-priority bands. Matches the constants in
/// `proc::table` (`TASK_Q = 0`, `IDLE_Q = 15`).
pub const NR_SCHED_QUEUES: usize = 16;

/// Currently-running process number. `i32::MIN` is the "no process running"
/// sentinel — chosen because it can never collide with a real `ProcNr`
/// (kernel tasks are `-5..=-1`, user processes are `0..NR_PROCS`).
pub static CURRENT_PROC_NR: AtomicI32 = AtomicI32::new(i32::MIN);

const NO_PROC: i32 = i32::MIN;

/// Set while [`schedule_next`] is parked in its empty-run-queue loop (slice
/// 6.1, spec I11). The idle sentinel is this flag, **not** the `IDLE` slot:
/// `IDLE` is a kernel task with no address space, and parking it in
/// [`CURRENT_PROC_NR`] would make it look like a process to everything that
/// reads current. While this is set, `CURRENT_PROC_NR` still names the last
/// process that ran, and nothing may act on it — see [`idling`].
static IDLING: AtomicBool = AtomicBool::new(false);

/// One-shot latch for the `[idle] wake ok` marker: the first exit from the idle
/// loop in a boot prints it, every later one is silent.
static IDLE_WAKE_REPORTED: AtomicBool = AtomicBool::new(false);

/// True while the kernel is idling — no process is current, whatever
/// [`CURRENT_PROC_NR`] still says. `clock::tick` and [`reschedule`] consult it
/// so a timer interrupt polled from the idle loop does its timekeeping and
/// nothing else.
pub fn idling() -> bool {
    IDLING.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Run-queue storage.
// ---------------------------------------------------------------------------

struct RunQueues {
    head: [Option<ProcNr>; NR_SCHED_QUEUES],
    tail: [Option<ProcNr>; NR_SCHED_QUEUES],
}

#[repr(transparent)]
struct RunQueueStorage(UnsafeCell<RunQueues>);
// SAFETY: single-CPU; the kernel runs DAIF-masked, so the only async writer
// is the IRQ stub, which runs to completion before returning to EL0. No
// concurrent access is possible.
unsafe impl Sync for RunQueueStorage {}

static RUNQ: RunQueueStorage = RunQueueStorage(UnsafeCell::new(RunQueues {
    head: [None; NR_SCHED_QUEUES],
    tail: [None; NR_SCHED_QUEUES],
}));

// ---------------------------------------------------------------------------
// Current-proc accessors.
// ---------------------------------------------------------------------------

/// Borrow the currently-running process's slot.
///
/// SAFETY: caller must respect the single-threaded-boot invariant on
/// `PROC_TABLE`. The returned `&'static mut Proc` must not alias any other
/// reference into the table.
pub unsafe fn current_proc_mut() -> Option<&'static mut Proc> {
    let n = CURRENT_PROC_NR.load(Ordering::Relaxed);
    if n == NO_PROC {
        return None;
    }
    // SAFETY: forwarded — caller holds the no-aliasing invariant.
    unsafe { proc_slot_mut(ProcNr::new(n)) }
}

// ---------------------------------------------------------------------------
// Run-queue operations.
// ---------------------------------------------------------------------------

/// Append `nr` to the tail of its priority band's run queue.
///
/// Mirrors MINIX 3 `kernel/proc.c:1605` `enqueue`. Panics if the process is
/// already linked into a queue.
///
/// SAFETY: caller must hold the single-threaded-boot invariant; no other
/// mutable reference into `PROC_TABLE` or `RUNQ` may be live.
pub unsafe fn enqueue(nr: ProcNr) {
    let prio = unsafe {
        let p = proc_slot_mut(nr).expect("enqueue: nr out of range");
        assert!(p.next_ready.is_none(), "enqueue: process already queued");
        p.priority as usize
    };
    assert!(prio < NR_SCHED_QUEUES, "enqueue: priority out of range");

    // SAFETY: RUNQ is a distinct static from PROC_TABLE; the prior
    // proc_slot_mut borrow has been dropped.
    let runq = unsafe { &mut *RUNQ.0.get() };
    match runq.tail[prio].replace(nr) {
        None => {
            // Queue was empty — set head too.
            runq.head[prio] = Some(nr);
        }
        Some(prev_tail) => {
            // SAFETY: prev_tail was in the queue, so its slot is valid.
            let tail_p =
                unsafe { proc_slot_mut(prev_tail).expect("enqueue: prev tail out of range") };
            tail_p.next_ready = Some(nr);
        }
    }
}

/// Splice `nr` out of its priority band's run queue. No-op if not queued.
///
/// Mirrors MINIX 3 `kernel/proc.c:1726` `dequeue`. Slice 2.4's queues are
/// tiny (at most two entries), so the linear walk is fine.
///
/// SAFETY: caller must hold the single-threaded-boot invariant; no other
/// mutable reference into `PROC_TABLE` or `RUNQ` may be live.
pub unsafe fn dequeue(nr: ProcNr) {
    let prio = unsafe {
        proc_slot_mut(nr)
            .expect("dequeue: nr out of range")
            .priority as usize
    };
    // SAFETY: RUNQ is a distinct static from PROC_TABLE.
    let runq = unsafe { &mut *RUNQ.0.get() };

    let mut prev: Option<ProcNr> = None;
    let mut cur = runq.head[prio];
    while let Some(c) = cur {
        // SAFETY: c was on the queue, so its slot is valid; no other live
        // reference into c's slot exists here.
        let next_after_c = unsafe {
            proc_slot_mut(c)
                .expect("dequeue: c out of range")
                .next_ready
        };
        if c == nr {
            // Clear the dequeued node's link.
            // SAFETY: same — single live reference at a time.
            unsafe {
                proc_slot_mut(c)
                    .expect("dequeue: c out of range")
                    .next_ready = None;
            }
            match prev {
                None => runq.head[prio] = next_after_c,
                Some(pn) => {
                    // SAFETY: pn was traversed already and is in the queue.
                    unsafe {
                        proc_slot_mut(pn)
                            .expect("dequeue: prev out of range")
                            .next_ready = next_after_c;
                    }
                }
            }
            if runq.tail[prio] == Some(c) {
                runq.tail[prio] = prev;
            }
            return;
        }
        prev = Some(c);
        cur = next_after_c;
    }
    // Not found — leave the queue untouched.
}

/// Set bits in `p.rts_flags`; if the process transitions from runnable
/// (all-clear) to blocked, splice it out of the run queue.
///
/// Mirrors MINIX 3 `kernel/proc.h:206` `RTS_SET` — the macro that pairs
/// every `rts_flags |= …` with the corresponding `dequeue` call.
///
/// Caller pattern: hold `&mut Proc` to the affected slot, call this, then
/// let NLL drop the borrow before any subsequent `proc_slot_mut` against
/// the same slot — `dequeue` re-borrows internally.
///
/// SAFETY: caller must hold the single-threaded-boot / IRQ-masked
/// invariant on `PROC_TABLE` and `RUNQ`. The borrow on `p` ends at this
/// function's last use of it (capturing `nr`); the subsequent `dequeue`
/// then re-enters cleanly.
pub unsafe fn rts_set(p: &mut Proc, flag: u32) {
    let was_runnable = p.rts_flags.load(Ordering::Relaxed) == 0;
    p.rts_flags.fetch_or(flag, Ordering::Relaxed);
    let nr = p.nr;
    if was_runnable {
        // SAFETY: caller's invariants; `p`'s borrow has been captured.
        unsafe { dequeue(nr) }
    }
}

/// Clear bits in `p.rts_flags`; if the process transitions from blocked
/// to runnable (all bits cleared), splice it onto the tail of its
/// priority band's run queue.
///
/// Mirrors MINIX 3 `kernel/proc.h:216` `RTS_UNSET` — the converse pairing
/// to `RTS_SET`. Note that unblocking from RTS_SENDING while RTS_RECEIVING
/// is also set (mid-SENDREC) does *not* enqueue, because `prev & !flag`
/// is still non-zero.
///
/// SAFETY: caller must hold the same invariant as [`rts_set`].
pub unsafe fn rts_unset(p: &mut Proc, flag: u32) {
    let prev = p.rts_flags.fetch_and(!flag, Ordering::Relaxed);
    let nr = p.nr;
    let now_runnable = (prev & !flag) == 0;
    if now_runnable && prev != 0 {
        // SAFETY: caller's invariants; `p`'s borrow has been captured.
        unsafe { enqueue(nr) }
    }
}

/// Return the head of the highest-priority non-empty run queue.
///
/// Mirrors MINIX 3 `kernel/proc.c:1795` `pick_proc`. Lower priority value =
/// higher priority, so we scan `0..NR_SCHED_QUEUES` and return the first
/// non-empty head.
pub fn pick_proc() -> Option<ProcNr> {
    // SAFETY: read-only snapshot under the single-threaded invariant.
    let runq = unsafe { &*RUNQ.0.get() };
    runq.head.iter().find_map(|&h| h)
}

// ---------------------------------------------------------------------------
// Dispatch helpers.
// ---------------------------------------------------------------------------

unsafe extern "C" {
    /// Restores `tpidr_el1`-pointed `ArchRegisterFrame` and erets into EL0.
    /// Defined in `kernel/src/arch/aarch64/trap.S`.
    fn el1_return_to_user() -> !;
}

/// Park `&mut p.regs` in `TPIDR_EL1` so the SVC/IRQ entry paths and
/// `el1_return_to_user` can locate the current process's register frame.
///
/// SAFETY: `p` must be the slot whose number is currently parked in
/// `CURRENT_PROC_NR`. Caller must hold the single-threaded invariant.
// The asm stores the pointer *value* into `TPIDR_EL1` and never dereferences
// it, so `options(nomem)` is accurate; the type-based lint is a false positive.
#[allow(clippy::pointers_in_nomem_asm_block)]
unsafe fn set_tpidr_to(p: &mut Proc) {
    let regs_ptr: *mut ArchRegisterFrame = &mut p.regs;
    // SAFETY: TPIDR_EL1 is EL1-only and used only by our own SVC + IRQ stubs
    // and `el1_return_to_user`. No other code reads or writes it.
    unsafe {
        core::arch::asm!(
            "msr tpidr_el1, {0}",
            "isb",
            in(reg) regs_ptr,
            options(nomem, nostack, preserves_flags),
        );
    }
}

/// Pick the highest-priority runnable process, park its register frame in
/// `TPIDR_EL1`, and flush any pending `MF_DELIVERMSG` into its user
/// buffer. Called at every EL1 → EL0 transition (SVC tail, IRQ tail,
/// first-dispatch from `run`).
///
/// Does *not* touch the run queue — `rts_set`/`rts_unset` keep blocked
/// procs off, and `reschedule` handles the quantum-rotation case
/// separately.
///
/// **If `pick_proc` finds nothing runnable, this idles** (slice 6.1, spec
/// I11): it sets [`IDLING`], executes `wfi`, polls the GIC through
/// `irq_dispatch` on the kernel stack, and tries `pick_proc` again — and it
/// does not return towards `eret` until a process is picked. `wfi` wakes on a
/// pending interrupt even with `PSTATE.I` set, and the interrupt is serviced by
/// polling, so IRQs stay masked throughout: `el1h_irq` is still the fatal
/// vector and no nested exception frame ever exists. `CURRENT_PROC_NR` is left
/// alone until a real process is picked. A due alarm, fired from the polled
/// `clock::tick`, is what makes something runnable again.
///
/// **The idle loop must not be entered from inside `irq_dispatch`, and this is
/// enforced:** the loop `assert!`s `!irq::in_dispatch()` before it idles. There
/// the interrupt being serviced is acknowledged but not yet EOI'd (and the
/// timer not yet rearmed), so it masks itself at the GIC and the nested `wfi`
/// would never wake — a silent hang, which the assert turns into a kernel
/// panic naming the invariant. The one such path is `clock::tick` →
/// `reschedule` → here, and it reaches an empty queue only if the
/// quantum-expired process leaves nothing runnable behind it — which today it
/// cannot, since a kernel-scheduled one is re-enqueued and a delegated one
/// wakes or queues on SCHED. The `idling()` gates in `tick` and `reschedule`
/// close the idle-time version of the same path; with both removed, slice 6.1
/// observed first the silent hang and, once the assert landed, the panic.
///
/// Kernel tasks are never enqueued — only `arch::aarch64::userland` calls
/// [`enqueue`] — so `pick_proc` yields only processes with an address space,
/// and there is no `IDLE` process to fall back on. Keep it that way: the
/// `debug_assert!` below, and `switch_ttbr0_with_asid`'s unconditional one,
/// would fire on a kernel task.
///
/// SAFETY: caller must hold the single-threaded / IRQ-masked invariant
/// and must not hold any other reference into `PROC_TABLE` while this
/// runs.
pub unsafe fn schedule_next() {
    let next_nr = loop {
        if let Some(nr) = pick_proc() {
            break nr;
        }
        assert!(
            !crate::arch::aarch64::irq::in_dispatch(),
            "schedule_next: idling inside irq_dispatch — an acked, un-EOI'd interrupt \
             blocks wfi forever",
        );
        IDLING.store(true, Ordering::Relaxed);
        // SAFETY: `wfi` only suspends the core until an interrupt is pending;
        // it touches no memory or register state. With DAIF.I set it returns
        // without taking the exception, which `irq_dispatch` then services.
        unsafe { core::arch::asm!("wfi", options(nostack, preserves_flags)) };
        // SAFETY: the idle poll — EL1 with DAIF.I set, which is one of the two
        // contexts `gic::ack` admits. No PROC_TABLE or RUNQ borrow is live (the
        // `pick_proc` snapshot above has ended). `clock::tick` sees `IDLING`
        // and neither touches current nor calls `reschedule`.
        unsafe { crate::arch::aarch64::irq::irq_dispatch() };
    };
    if IDLING.swap(false, Ordering::Relaxed) && !IDLE_WAKE_REPORTED.swap(true, Ordering::Relaxed) {
        // The idle path's proof (spec I14): the first exit with a process
        // picked after at least one `wfi`. The default boot earns it at its
        // first interrupt wait; a `boot-stubs` boot never does, because stubs
        // A–C never block and the run queue is never empty.
        let _ = writeln!(Uart::new(), "[idle] wake ok");
    }
    CURRENT_PROC_NR.store(next_nr.get(), Ordering::Relaxed);
    // SAFETY: next_nr came from the run queue; single-borrow.
    unsafe {
        let next = proc_slot_mut(next_nr).expect("schedule_next: next out of range");
        set_tpidr_to(next);
        // Per-proc TTBR0 + ASID install. Slice 3.1b: every runnable proc
        // is an EL0 stub with a real address space. This debug_assert gives
        // a richer per-proc message in debug builds; the authoritative
        // guard against a kernel task (asid=0) silently installing
        // TTBR0_EL1 = 0 lives in `switch_ttbr0_with_asid`, which asserts
        // unconditionally (the kernel only builds --release).
        //
        // The TTBR0 swap is still done before `flush_deliver_msg`, but the
        // order is no longer load-bearing: as of slice 5.1 the flush walks
        // `next.ttbr0_pa`'s page tables and copies through the HHDM, so it
        // is address-space-independent. TTBR0 must be installed before
        // `eret` regardless, which is why it stays here.
        debug_assert!(
            next.ttbr0_pa != 0 && next.asid != 0,
            "schedule_next: proc nr={} has no AS (ttbr0_pa={:#x}, asid={})",
            next.nr.get(),
            next.ttbr0_pa,
            next.asid,
        );
        crate::arch::aarch64::mmu::switch_ttbr0_with_asid(next.ttbr0_pa, next.asid);
        crate::ipc::flush_deliver_msg(next);
    }
}

/// First entry into EL0 from `kmain`.
///
/// Pre-condition: the desired-to-run procs have already been [`enqueue`]d.
/// Picks the highest-priority head, parks its frame in `TPIDR_EL1`,
/// flushes any pending `MF_DELIVERMSG`, and jumps to the assembly
/// restore-and-`eret` stub. Never returns.
///
/// SAFETY: at least one process must be enqueued (otherwise we stay on
/// boot context with no `TPIDR_EL1` set). Must be called with DAIF (I)
/// still masked at EL1; the per-proc SPSR carries the EL0 mask state
/// that takes effect on `eret`.
pub unsafe fn run() -> ! {
    // SAFETY: forwarded.
    unsafe { schedule_next() }
    // SAFETY: trap.S contract documented at `el1_return_to_user`.
    unsafe { el1_return_to_user() }
}

/// Quantum-exhaust path: rotate the current proc to the tail of its
/// priority band (refilling its quantum), then pick the next runnable.
///
/// Called from `clock::tick` when the running proc's `quantum_left` hits
/// zero. The IRQ stub's trailing `bl el1_return_to_user` reads the
/// (possibly new) `TPIDR_EL1` and restores that frame, so the context
/// switch happens transparently.
///
/// SAFETY: caller holds the single-threaded invariant; called only from
/// IRQ context with no other PROC_TABLE / RUNQ borrows live.
pub unsafe fn reschedule() {
    // Defence in depth behind `clock::tick`'s own check (spec I11): while
    // idling, `CURRENT_PROC_NR` names a process that is not running, and the
    // `schedule_next` below would re-enter the idle loop from inside itself.
    if idling() {
        return;
    }
    let cur_raw = CURRENT_PROC_NR.load(Ordering::Relaxed);
    if cur_raw != NO_PROC {
        let cur_nr = ProcNr::new(cur_raw);
        // Read the delegation target first, then end the borrow (NLL) so the
        // dequeue/enqueue/send below can re-borrow `PROC_TABLE`.
        // SAFETY: single-threaded; cur_nr came from CURRENT_PROC_NR.
        let scheduler_e: Endpoint = unsafe {
            proc_slot_mut(cur_nr)
                .expect("reschedule: current out of range")
                .scheduler
        };

        if scheduler_e == NONE {
            // Kernel-scheduled (the default): refill the quantum, clear
            // RTS_NO_QUANTUM, and rotate to the tail of the priority band.
            // SAFETY: single-threaded; cur_nr came from CURRENT_PROC_NR.
            let cur_runnable_after_refill = unsafe {
                let cur = proc_slot_mut(cur_nr).expect("reschedule: current out of range");
                cur.quantum_left = cur.quantum_ms as u64;
                cur.rts_flags.fetch_and(!RTS_NO_QUANTUM, Ordering::Relaxed);
                cur.rts_flags.load(Ordering::Relaxed) == 0
            };
            // Only rotate runnable cur. If cur is also blocked on something
            // else (e.g. IPC), `rts_set` already dequeued it — leave it off.
            if cur_runnable_after_refill {
                // SAFETY: cur_nr borrow above has been dropped.
                unsafe {
                    dequeue(cur_nr);
                    enqueue(cur_nr);
                }
            }
        } else {
            // Delegated to a user-space scheduler (slice 4.3). `clock::tick`
            // set RTS_NO_QUANTUM with a bare `fetch_or`, so cur is still on the
            // run queue and `pick_proc` (which ignores rts_flags) would re-pick
            // it. Dequeue it explicitly and leave RTS_NO_QUANTUM set — it stays
            // blocked until the scheduler re-admits it via SYS_SCHEDULE. Do NOT
            // refill the quantum; the scheduler assigns it.
            // SAFETY: cur_nr borrow above has been dropped; single-threaded.
            unsafe { dequeue(cur_nr) };

            let n = NOQ_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= NOQ_TRACE_HEAD {
                // SAFETY: single-threaded; sequential read-only borrow just for
                // the trace's identifying byte.
                let id = unsafe { proc_slot_mut(cur_nr).map(|p| p.name[0]).unwrap_or(b'?') };
                let _ = writeln!(
                    Uart::new(),
                    "[noq {n}] proc={} nr={} -> scheduler={scheduler_e:#x}",
                    id as char,
                    cur_nr.get(),
                );
            }

            // Notify the scheduler. The wrapper materializes the proc-table
            // slice (no PROC_TABLE borrow is live here).
            crate::ipc::send_no_quantum(cur_nr, scheduler_e);
        }
    }

    // SAFETY: same single-threaded invariant.
    unsafe { schedule_next() }
}

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Kernel-call dispatch — the `SYSTEM` task's role.
//!
//! In MINIX 3, `SYSTEM` is a kernel pseudo-task: it has a proc-table slot but
//! no scheduler context. When a server `SENDREC`s the `SYSTEM` endpoint, the
//! IPC fast path in `proc.c::do_ipc` short-circuits into `kernel_call()`
//! (`kernel/system.c`), which runs synchronously in the *caller's* EL1 stack
//! and writes the reply back into the caller's user buffer. The caller never
//! actually blocks on a receiver; SYSTEM's `IMAGE` entry exists only so that
//! the endpoint encodes to a valid `ProcNr`.
//!
//! minix.rs inherits exactly that shape. [`ipc::dispatch`] detects
//! `src_dst_e == boot_endpoint(SYSTEM)` in the SENDREC arm and diverts here
//! instead of calling [`ipc::send::mini_send`]; the rest of the IPC engine is
//! untouched.
//!
//! [`ipc::dispatch`]: crate::ipc
//! [`ipc::send::mini_send`]: crate::ipc

mod do_copy;
mod do_devio;
mod do_diagctl;
mod do_exec;
// `pub(crate)` so `arch::aarch64::userland`'s boot-time device-teardown selftest
// can reach `do_exit::teardown_addrspace`. Every other `do_*` module stays
// private — dispatch is the only way in.
pub(crate) mod do_exit;
mod do_fork;
mod do_getinfo;
mod do_irqctl;
mod do_privctl;
mod do_safecopy;
mod do_schedule;
mod do_setalarm;
mod do_setgrant;
mod do_sig;
mod do_vmctl;
mod stubs;

use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};

use minixrs_kernel_shared::ProcNr;
use minixrs_kernel_shared::callnr::{
    KERNEL_CALL, NR_KERN_CALLS, NR_SYS_CALLS, SYS_COPY, SYS_DEVIO, SYS_DIAGCTL, SYS_ENDKSIG,
    SYS_EXEC, SYS_EXIT, SYS_FORK, SYS_GETINFO, SYS_GETKSIG, SYS_IRQCTL, SYS_KILL, SYS_PRIVCTL,
    SYS_SAFECOPY, SYS_SCHEDCTL, SYS_SCHEDULE, SYS_SETALARM, SYS_SETGRANT, SYS_TIMES, SYS_VMCTL,
};
use minixrs_kernel_shared::com::{NR_SYS_PROCS, SYSTEM, boot_endpoint};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::{EBADREQUEST, ECALLDENIED, OK};
use minixrs_kernel_shared::message::Message;

use crate::ipc::{copy_msg_from_user, copy_msg_to_user};
use crate::proc::bitmap::{get_call_bit, get_sys_bit};
use crate::proc::table::{N_PROC_SLOTS, okendpt, proc_index};
use crate::proc::{Priv, Proc};
use crate::uart::Uart;

/// Boot-time endpoint of the `SYSTEM` kernel task. Generation never bumps for
/// kernel tasks in Phase 2 — they are statically slotted at boot and never
/// exit — so this single constant identifies SYSTEM for the entire kernel
/// lifetime.
#[inline]
pub fn system_endpoint() -> Endpoint {
    boot_endpoint(SYSTEM)
}

/// Resolve a kernel-call target endpoint to a proc-table index. `SELF` maps
/// to the caller; anything else must pass [`okendpt`] — slots recycle as of
/// slice 4.6, so a stale endpoint returns `EDEADSRCDST` rather than resolving
/// to the slot's new occupant. Shared by every target-taking handler.
fn resolve_target(
    proc_table: &[Proc; N_PROC_SLOTS],
    caller_nr: ProcNr,
    target_e: Endpoint,
) -> Result<usize, i32> {
    if target_e == minixrs_kernel_shared::endpoint::SELF {
        proc_index(caller_nr).ok_or(minixrs_kernel_shared::error::EINVAL)
    } else {
        okendpt(proc_table, target_e)
    }
}

/// Cadence of the boot-time kernel-call trace. Mirrors `ipc::TRACE_EVERY`.
const KCALL_TRACE_EVERY: u64 = 100;
/// Running total of kernel calls dispatched, sampled by the trace.
static CALL_COUNT: AtomicU64 = AtomicU64::new(0);

/// `SENDREC`-to-SYSTEM fast path.
///
/// Reads the request out of `user_msg_va`, runs the dispatcher, and writes
/// the reply (m_source = SYSTEM, m_type = result, possibly mutated payload)
/// back to the same buffer. The caller stays runnable and `el1_svc_tail`
/// resumes it on return.
///
/// Returns the IPC-layer result (`OK`, `EFAULT`, `ECALLDENIED`); the
/// kernel-call result code is carried in the reply's `m_type` field.
pub fn kernel_call_sendrec(
    proc_table: &mut [Proc; N_PROC_SLOTS],
    priv_table: &mut [Priv; NR_SYS_PROCS],
    caller_nr: ProcNr,
    user_msg_va: u64,
) -> i32 {
    // Kernel invariants: any proc that reached the SVC handler has a slot
    // and a priv_id installed (proc::init or userland_bootstrap), and
    // SYSTEM is populated by proc::init. A None here is a structural bug
    // in those bootstrap paths, not a user-recoverable error — panic at
    // the call site rather than mask it behind ECALLDENIED.
    let caller_idx = proc_index(caller_nr).expect("caller in proc table");
    let caller_priv_id = proc_table[caller_idx]
        .priv_id
        .expect("caller priv populated");
    let system_idx = proc_index(SYSTEM).expect("SYSTEM in proc table");
    let system_priv_id = proc_table[system_idx]
        .priv_id
        .expect("SYSTEM priv populated by proc::init");

    // Apply the same ipc_to permission check that `mini_send` does
    // (`ipc/send.rs:59`) — the SYSTEM endpoint isn't a special trust
    // boundary, just a routing shortcut, so a caller without SYSTEM in its
    // ipc_to bitmap must still be denied here.
    if !get_sys_bit(
        &priv_table[caller_priv_id.as_usize()].ipc_to,
        system_priv_id,
    ) {
        return ECALLDENIED;
    }

    let caller_ttbr0 = proc_table[caller_idx].ttbr0_pa;
    let mut msg = match copy_msg_from_user(caller_ttbr0, user_msg_va) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let original_m_type = msg.m_type;

    // Stamp m_source so handlers see the verified caller endpoint rather
    // than whatever the user scribbled into the request.
    msg.m_source = proc_table[caller_idx].endpoint;

    // Dispatch. Most handlers want a single caller slot, but `do_vmctl`
    // operates on a *target* proc named in the message, so it needs the whole
    // table — pass the full slices and let the dispatcher hand each handler
    // what it needs.
    let result = kernel_call_dispatch(proc_table, priv_table, caller_nr, &mut msg);

    // Build the reply.
    //
    // An EFAULT here means the kernel call *already ran* and its side effects
    // are committed — the caller just cannot be told what happened, and sees
    // EFAULT in x0 instead of the reply. Its buffer is left untouched
    // (`copy_msg_to_user` is all-or-nothing), so it never observes a partial
    // reply. This is the MINIX shape; before slice 5.1 the case was
    // unreachable because a bad reply buffer panicked instead.
    //
    // The target address space is re-read rather than reused from the request
    // copy: `SYS_EXEC` swaps its target's `(ttbr0_pa, asid)`, and a caller that
    // exec'd *itself* would otherwise get its reply written into the address
    // space that was just torn down. (`do_exec` rejects a self-target today,
    // so this is defence in depth, not a live bug.)
    msg.m_source = system_endpoint();
    msg.m_type = result;
    let reply_ttbr0 = proc_table[caller_idx].ttbr0_pa;
    if let Err(e) = copy_msg_to_user(reply_ttbr0, user_msg_va, &msg) {
        return e;
    }

    let n = CALL_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_multiple_of(KCALL_TRACE_EVERY) {
        let call_idx = original_m_type - KERNEL_CALL;
        let mut uart = Uart::new();
        let _ = writeln!(
            uart,
            "[ksys {n}] caller={caller_nr} call={call_idx} result={result}",
        );
    }

    OK
}

/// Per-call dispatcher.
///
/// Steps: range-check `m_type - KERNEL_CALL`, gate against
/// `Priv::k_call_mask`, then route to the handler. Returns the result code
/// that becomes the reply's `m_type`.
///
/// `SYS_VMCTL` / `SYS_SCHEDULE` / `SYS_SCHEDCTL` and the slice-4.5 signal trio
/// (`SYS_KILL` / `SYS_GETKSIG` / `SYS_ENDKSIG`) act on a *target* proc named in
/// the message, so they take the whole `proc_table` + `caller_nr` (and
/// `do_kill` / `do_exit` additionally write `notify_pending` bitmaps, which is
/// why `priv_table` is `&mut`). Slice 5.2's grant trio joins that arm for
/// related but distinct reasons: `SYS_COPY` / `SYS_SAFECOPY` name other
/// processes' address spaces, and `SYS_SETGRANT` — caller-local in effect —
/// needs `&mut Priv`, which [`dispatch_caller_local`] cannot hand out. Slice
/// 6.1's `SYS_IRQCTL` is caller-local for the same reason as `SYS_SETGRANT`:
/// it refuses a shared slot and writes the caller's `Priv` (spec I5). Every
/// other handler acts only on the caller, so it gets a single caller slot
/// re-borrowed inside its arm (see [`dispatch_caller_local`]).
fn kernel_call_dispatch(
    proc_table: &mut [Proc; N_PROC_SLOTS],
    priv_table: &mut [Priv; NR_SYS_PROCS],
    caller_nr: ProcNr,
    msg: &mut Message,
) -> i32 {
    let caller_idx = proc_index(caller_nr).expect("caller in proc table");
    let caller_priv_id = proc_table[caller_idx]
        .priv_id
        .expect("caller priv populated");

    let call_idx = msg.m_type - KERNEL_CALL;
    if call_idx < 0 || (call_idx as usize) >= NR_SYS_CALLS {
        return EBADREQUEST;
    }
    let call_idx = call_idx as usize;

    if !get_call_bit(&priv_table[caller_priv_id.as_usize()].k_call_mask, call_idx) {
        return ECALLDENIED;
    }

    // Calls that act on a *target* proc named in the message take the whole
    // table + caller_nr; route them before the caller-local dispatch.
    match msg.m_type {
        SYS_VMCTL => return do_vmctl::do_vmctl(proc_table, caller_nr, msg),
        SYS_SCHEDULE => return do_schedule::do_schedule(proc_table, caller_nr, msg),
        SYS_SCHEDCTL => return do_schedule::do_schedctl(proc_table, caller_nr, msg),
        SYS_KILL => return do_sig::do_kill(proc_table, priv_table, caller_nr, msg),
        SYS_GETKSIG => return do_sig::do_getksig(proc_table, caller_nr, msg),
        SYS_ENDKSIG => return do_sig::do_endksig(proc_table, caller_nr, msg),
        SYS_EXIT => return do_exit::do_exit(proc_table, priv_table, caller_nr, msg),
        SYS_FORK => return do_fork::do_fork(proc_table, caller_nr, msg),
        SYS_EXEC => return do_exec::do_exec(proc_table, priv_table, caller_nr, msg),
        SYS_PRIVCTL => return do_privctl::do_privctl(proc_table, caller_nr, msg),
        SYS_COPY => return do_copy::do_copy(proc_table, caller_nr, msg),
        SYS_SAFECOPY => {
            return do_safecopy::do_safecopy(proc_table, priv_table, caller_nr, msg);
        }
        SYS_SETGRANT => {
            return do_setgrant::do_setgrant(
                &mut priv_table[caller_priv_id.as_usize()],
                caller_nr,
                msg,
            );
        }
        SYS_IRQCTL => {
            let caller_e = proc_table[caller_idx].endpoint;
            return do_irqctl::do_irqctl(
                &mut priv_table[caller_priv_id.as_usize()],
                caller_nr,
                caller_e,
                msg,
            );
        }
        _ => {}
    }

    // proc_table and priv_table are disjoint statics, so borrowing one slot
    // in each is permitted.
    let caller = &mut proc_table[caller_idx];
    let caller_priv = &priv_table[caller_priv_id.as_usize()];
    dispatch_caller_local(caller, caller_priv, msg)
}

/// Dispatch the caller-only kernel calls (everything except `SYS_VMCTL`).
///
/// The const assert locks the arm count — adding a new `SYS_*` without a new
/// arm here is a compile error.
fn dispatch_caller_local(caller: &mut Proc, caller_priv: &Priv, msg: &mut Message) -> i32 {
    const _: () = assert!(
        NR_KERN_CALLS == 19,
        "expand kernel_call_dispatch when a new SYS_* lands",
    );
    match msg.m_type {
        SYS_GETINFO => do_getinfo::do_getinfo(caller, caller_priv, msg),
        // SYS_VMCTL / SYS_SCHEDULE / SYS_SCHEDCTL / SYS_KILL / SYS_GETKSIG /
        // SYS_ENDKSIG / SYS_EXIT / SYS_FORK / SYS_EXEC / SYS_PRIVCTL / SYS_COPY /
        // SYS_SAFECOPY / SYS_SETGRANT / SYS_IRQCTL are handled in
        // `kernel_call_dispatch` (they act on a target proc, or need the
        // privilege table, so they need more than a single caller slot).
        SYS_SETALARM => do_setalarm::do_setalarm(caller, caller_priv, msg),
        SYS_TIMES => stubs::do_times(caller, caller_priv, msg),
        SYS_DIAGCTL => do_diagctl::do_diagctl(caller, caller_priv, msg),
        // Slice 6.10: caller-local — the caller's own assignment is the table.
        SYS_DEVIO => do_devio::do_devio(caller, caller_priv, msg),
        _ => EBADREQUEST,
    }
}

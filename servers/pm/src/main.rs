// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs PM (process manager) server (slice 4.5; fork, exec and wait from
//! 4.6; `PM_KILL`, wait by pid and the exec argument block from pre-Phase-7
//! chunk 8).
//!
//! PM owns the POSIX-visible process identity the kernel deliberately knows
//! nothing about: pids, parentage, and signal disposition. It keeps the
//! [`mproc`] table and serves the PM band: `PM_GETPID` (one call for `getpid`
//! and `getppid` — the reply's `m_type` is the pid, payload `0..4` the
//! parent's pid), `PM_FORK`, `PM_EXEC`, `PM_EXIT`, `PM_WAIT` and `PM_KILL`.
//! Every decision those take — which child a `wait` reaps, what a signal does
//! to its target, what status the parent reads — is made in [`mproc`]'s pure,
//! host-tested helpers; this file does the IPC.
//!
//! ## One termination path
//!
//! A process ends in one of three ways, and all three end in [`terminate`]:
//! it calls `exit` ([`handle_exit`]), another process signals it
//! ([`handle_kill`]), or the kernel does ([`drain_ksigs`]). `terminate` hands
//! the process back to the kernel scheduler (`SCHEDULING_STOP`), tears it down
//! (`SYS_EXIT`), and only when that succeeded tells VFS, marks the `mproc`
//! slot a zombie carrying the status, hands the dead process's live children
//! to `init` and frees its zombie ones, and wakes the parent if it is blocked
//! in a `wait` this child satisfies. The status tells an exit from a death: the
//! exit code in bits 8..16, or the signal number in the low seven bits.
//!
//! PM itself is a fourth caller, on a path no healthy boot takes: a process
//! that exec'd and that the kernel then refused to release can never run, so
//! [`handle_exec`] ends it, with the status of a `SIGKILL`.
//!
//! ## What VFS is told (slice 7.1)
//!
//! VFS keeps each process's descriptors, and PM is the only one who knows
//! when a process begins, changes image or ends — so PM tells it, three
//! times, each a `SENDREC` whose answer PM reads:
//!
//! * [`vfs_pm_fork`] — in [`handle_fork`], while the child is still frozen:
//!   the child's descriptors become its parent's. A refusal fails the fork.
//! * [`vfs_pm_exec`] — in [`handle_exec`], after `SYS_EXEC` has succeeded and
//!   before the new image is released: the close-on-exec descriptors go. A
//!   refusal is traced; the process is released all the same.
//! * [`vfs_pm_exit`] — in [`terminate`], after `SYS_EXIT`: the row is emptied.
//!   A refusal is traced.
//!
//! There are no handlers and no masks, so a signal has only its default
//! disposition ([`mproc::disposition`]): most terminate, the POSIX-ignored four
//! and the four stop signals do nothing. Boot servers and `init`
//! (`MF_PRIV_PROC`) are never terminated by a signal — signal-as-message
//! delivery to system processes (MINIX's sig2mess) waits for a consumer (RS
//! restarts).
//!
//! ## The kernel-raised chain (all observable kernel-side; EL0 cannot print)
//!
//! A system process raises a signal with `SYS_KILL` (the one sender is VM,
//! when a page fault lands outside every region — stub D's deliberate SIGSEGV
//! on a `boot-stubs` boot). The kernel queues it (`cause_sig`) and wakes PM
//! with a `NOTIFY` from `SYSTEM`; [`drain_ksigs`] then loops `SYS_GETKSIG` →
//! disposition → `terminate` or `SYS_ENDKSIG` until the kernel reports no more
//! pending procs. Every `SYS_GETKSIG`-returned target is disposed of exactly
//! once — terminated, or `SYS_ENDKSIG`-acknowledged — so no proc is left
//! stranded in signal-pending state; the terminate (`SYS_EXIT`) happens
//! *instead of* the acknowledge, never after one, so the target never becomes
//! runnable in between. `PM_KILL` does not take this road: PM terminates the
//! target directly and the kernel's queue is not involved.
//!
//! ## What PM does not serve
//!
//! A request PM does not know is answered `ENOSYS`, never dropped: PM's
//! clients are all inside a `SENDREC`, and a dropped request blocks the caller
//! for ever. A notification is not a request and is never answered — it is
//! taken off ahead of the dispatch, so it cannot reach the `ENOSYS` arm and
//! start two servers answering each other.
//!
//! ## Live demo
//!
//! init (PID 1), a real boot process the kernel loader makes runnable, forks
//! one child, which execs the proof battery (`userland/battery`), and `wait`s
//! for it. The battery is the live process-lifecycle exercise: it forks its
//! proof children and three rounds of `worker`, `hello`, `bigprog`, `fileio`
//! and `args`, each child execs its program, and the battery `wait`s to reap
//! them — driving `PM_FORK` / `PM_EXEC` / `PM_WAIT` over the PM ↔
//! shared-USER-priv edge opened by `populate_user_priv`, from a parent that is
//! itself in the fork pool. (init did all of this itself from slice 4.8 until
//! pre-Phase-7 chunk 6; before that it was the slice-4.6 frozen stub E, which
//! PM used to release via `SYS_PRIVCTL(PRIVCTL_SET_USER)` at SEF init.)

// Freestanding for the bare-metal build, but a normal host binary under
// `cargo test` so `mproc`'s logic gets host-runnable unit tests. Same gating
// as the RS/SCHED servers.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod mproc;
mod path;

use minixrs_ipc::{ipc_send, ipc_sendrec};
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    EXEC_ARGC_OFF, EXEC_ARGS_ADDR_OFF, EXEC_ARGS_LEN_OFF, EXEC_ENVC_OFF, EXEC_GRANT_OFF,
    EXEC_GRANTER_OFF, EXEC_IMAGE_END_OFF, EXEC_LEN_OFF, EXEC_NAME_LEN, EXEC_SRC_GRANT,
    EXEC_SRC_NAME, EXEC_SRC_OFF, FS_PATH_MAX, PM_EXEC, PM_EXEC_ARGC_OFF, PM_EXEC_ARGS_ADDR_OFF,
    PM_EXEC_ARGS_LEN_OFF, PM_EXEC_ENVC_OFF, PM_EXEC_PATH_MAX, PM_EXEC_PATH_OFF, PM_EXIT,
    PM_EXIT_STATUS_OFF, PM_FORK, PM_GETPID, PM_GETPID_PPID_OFF, PM_GRANT_TEST, PM_KILL,
    PM_KILL_PID_OFF, PM_KILL_SIG_OFF, PM_WAIT, PM_WAIT_OPTIONS_OFF, PM_WAIT_PID_OFF,
    PM_WAIT_STATUS_OFF, PRIVCTL_SET_USER, SAFECOPY_FROM, SAFECOPY_TO, SCHEDULING_START,
    SCHEDULING_STOP, SYS_ENDKSIG, SYS_EXEC, SYS_EXIT, SYS_FORK, SYS_GETINFO_NAME_LEN, SYS_GETKSIG,
    SYS_PRIVCTL, VFS_EXEC_GRANT_OFF, VFS_EXEC_PATH_OFF, VFS_EXEC_STAGE, VFS_PM_EXEC,
    VFS_PM_EXEC_PROC_OFF, VFS_PM_EXIT, VFS_PM_EXIT_PROC_OFF, VFS_PM_FORK, VFS_PM_FORK_CHILD_OFF,
    VFS_PM_FORK_PARENT_OFF, VM_EXEC, VM_EXEC_IMAGE_END_OFF, VM_EXEC_PROC_OFF, VM_FORK,
};
use minixrs_kernel_shared::com::{
    INIT_PROC_NR, SCHED_PROC_NR, SYSTEM, VFS_PROC_NR, VM_PROC_NR, boot_endpoint,
};
use minixrs_kernel_shared::endpoint::{Endpoint, NONE, SELF, endpoint_proc};
use minixrs_kernel_shared::error::{
    EAGAIN, EFAULT, EINVAL, ENAMETOOLONG, ENOSYS, EPERM, ESRCH, OK,
};
use minixrs_kernel_shared::grant::{CPF_READ, grant_id};
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_kernel_shared::signal::SIGKILL;
use minixrs_server_rt::{
    GrantPool, SefConfig, buf_addr, diag_fmt, rd_i32, rd_u64, sef_publish_to_ds,
    sef_retrieve_from_ds, sef_startup, sys_copy, sys_safecopy, wr_i32, wr_u64,
};

/// Priority band and quantum PM assigns a forked child via `SCHEDULING_START`.
/// These match SCHED's own `USER_Q` / `QUANTUM` (`servers/sched/src/policy.rs`)
/// so a child round-robins in the managed band rather than sinking behind the
/// kernel-scheduled stubs.
const CHILD_PRIORITY: i32 = 8;
const CHILD_QUANTUM: i32 = 5;

/// Staging buffer for the slice-5.2 grant demo. Bounds every copy PM makes, so
/// a `PM_GRANT_TEST` naming an over-large length is clamped rather than
/// trusted.
const GRANT_TEST_MAX: usize = 64;

/// Simultaneously outstanding grants PM can hold. The pool is a `main`-frame
/// value on PM's 64 KiB stack (`USER_STACK_BYTES`) and costs `N * 32` bytes;
/// the demo issues one magic grant at a time, and its denial probe holds four.
const GRANT_SLOTS: usize = 8;

/// Bytes the magic-grant probe reads out of init's address space, and the VA it
/// reads them from — the load base every user binary shares (`user.ld`), so
/// init's first text page is mapped there for the whole run. The *values* are
/// deliberately never asserted: they are init's instruction encodings and change
/// whenever init is rebuilt.
const MAGIC_PROBE_VA: u64 = 0x0010_0000;
const MAGIC_PROBE_LEN: usize = 8;

/// A user VA nothing in PM's address space is mapped at — well clear of its
/// image (1 MiB) and its stack. Granting it produces a well-formed grant that
/// only the page-table walk can refuse, which is how the denial probe reaches
/// the copy engine's `EFAULT` path.
const UNMAPPED_PROBE_VA: u64 = 0x4000_0000;

/// ELF entry point. The kernel primes `SP_EL0` before `eret`, so `_start`
/// dives straight into Rust. Gated to `not(test)` (under `cargo test` the
/// crate links as a host binary with the C runtime's `_start`);
/// `.text._start` is gated to the minixrs target so a Mach-O host
/// `cargo check` still type-checks.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    main()
}

#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    // `sef_startup` learns PM's endpoint/name via SYS_GETINFO(GET_WHOAMI) and
    // runs `pm_init` (DS publish, mproc seed). No signal
    // handler: PM *is* the signal manager, not a signal consumer. On failure
    // there is nothing to print from EL0 — park forever.
    let sef = sef_startup(SefConfig {
        init_fresh: Some(pm_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        loop {
            core::hint::spin_loop()
        }
    });

    let system = boot_endpoint(SYSTEM);
    // VM and SCHED are boot servers at generation 0, so `boot_endpoint` is their
    // live endpoint (a boot server never exits: the kill paths spare
    // `MF_PRIV_PROC` and none calls `PM_EXIT`). PM drives the fork tree
    // through them: VM clones the child's regions, SCHED schedules it.
    let vm = boot_endpoint(VM_PROC_NR);
    let sched = boot_endpoint(SCHED_PROC_NR);
    // VFS is resolved through DS rather than by boot endpoint (slice 5.9): it is
    // the one peer PM talks to that is not part of the process machinery, and a
    // lookup per `PM_EXEC` would be a round trip per exec for an endpoint that
    // cannot change. Resolved here rather than in `pm_init` deliberately —
    // `init_fresh` must not SENDREC VFS, because VFS's own prologue `ipc_send`s
    // PM and the two would be a cycle on paper.
    let vfs = vfs_endpoint();

    // PM's own grant pool (slice 5.2), used for the magic-grant probe. A
    // `main`-frame value that outlives the receive loop — `server-rt` keeps the
    // table as a value rather than a static so it can be owned like this.
    let mut grants: GrantPool<GRANT_SLOTS> = GrantPool::new();
    let own_e = sef.endpoint();

    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        // A notification is not a request: its sender is not in a SENDREC, so
        // none is ever answered, whoever sent it. This sits *before* the
        // dispatch so that a `NOTIFY_MESSAGE` can never reach the `ENOSYS` arm
        // below — answering one would SEND an unasked-for message at a server,
        // which would answer that in turn (the exchange "Always reply" in
        // `docs/conventions/servers-and-drivers.md` warns of).
        //
        // One from `SYSTEM` is the kernel's ksig wake-up (`deliver_ksig`). RS's
        // heartbeat is a notification too, but `sef.receive` consumes it
        // (classified `Ping`); one from anybody else means nothing to PM.
        if msg.m_type == NOTIFY_MESSAGE {
            if msg.m_source == system {
                drain_ksigs(system, sched, vfs);
            }
            continue;
        }
        match msg.m_type {
            PM_GETPID => handle_getpid(&mut msg),
            PM_FORK => handle_fork(system, vm, sched, vfs, &mut msg),
            PM_EXIT => handle_exit(system, sched, vfs, &msg),
            PM_WAIT => handle_wait(&mut msg),
            PM_EXEC => handle_exec(system, sched, vfs, vm, &mut msg),
            PM_KILL => handle_kill(system, sched, vfs, &mut msg),
            // Define and refuse: the demo request is VFS's alone, and anyone
            // else asking gets its own errno, not the unknown-request one.
            // VFS's is a plain `ipc_send` and is **not** answered — see
            // [`handle_grant_test`].
            PM_GRANT_TEST if msg.m_source == boot_endpoint(VFS_PROC_NR) => {
                handle_grant_test(own_e, &mut grants, &msg)
            }
            PM_GRANT_TEST => {
                let caller_e = msg.m_source;
                reply(caller_e, &mut msg, EPERM);
            }
            // Unknown request: reply rather than drop (spec P6). Every client
            // reaches PM by SENDREC — a user process can trap nothing else —
            // and a dropped request blocks the caller for ever. Notifications
            // never reach this arm — see above.
            _ => {
                let caller_e = msg.m_source;
                reply(caller_e, &mut msg, ENOSYS);
            }
        }
    }
}

/// SEF fresh-init callback: publish PM's endpoint to DS and seed the mproc
/// table. init (PID 1) — which, with the battery it starts, is the live
/// fork/exec/wait driver that replaced the slice-4.6 stub E demo — is a real
/// boot process made runnable by the kernel
/// boot loader, so PM no longer hand-releases a frozen stub here.
#[cfg_attr(test, allow(dead_code))]
fn pm_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    let rc = sef_publish_to_ds(name);
    if rc != OK {
        return rc;
    }
    mproc::seed();
    OK
}

/// Handle `PM_GETPID`: reply `m_type = pid` (MINIX result-is-pid convention;
/// errors negative) with the parent's pid in payload `0..4`, so `getppid`
/// needs no second call. The caller is identified by the kernel-stamped
/// `m_source` — there is no spoofable request payload.
#[cfg_attr(test, allow(dead_code))]
fn handle_getpid(msg: &mut Message) {
    let caller_e = msg.m_source;
    let result = match usize::try_from(endpoint_proc(caller_e).get())
        .ok()
        .and_then(mproc::getpid)
    {
        Some((pid, ppid)) => {
            wr_i32(msg, PM_GETPID_PPID_OFF, ppid);
            pid
        }
        None => ESRCH,
    };
    reply(caller_e, msg, result);
}

/// Handle `PM_FORK`: create a child of the caller. PM chooses the child's slot
/// ([`mproc::alloc_slot`]) and its pid ([`mproc::alloc_pid`], the forward
/// counter) — a full table or a full pid space answers `EAGAIN` there, before
/// anything is started — then drives the whole tree, in this order:
///
/// 1. `SYS_FORK` — the kernel clones the frozen child and its address space;
/// 2. `VM_FORK` — VM clones the region set;
/// 3. `SCHEDULING_START` — SCHED schedules the still-frozen child;
/// 4. `VFS_PM_FORK` — VFS gives the child its parent's descriptors (slice 7.1,
///    X7);
/// 5. `SYS_PRIVCTL(PRIVCTL_SET_USER)` — release the freeze; the child stays a
///    blocked receiver;
/// 6. the replies to **both** halves of the shared blocked SENDREC: the
///    child's carries `m_type = 0`, the parent's the child pid.
///
/// The ordering is deliberate — release before the replies, and the replies
/// last — so the child cannot run until its identity, memory, scheduling and
/// descriptors are fully set up. VFS is told at step 4 and not later for the
/// same reason: the child is frozen, so it cannot issue a request against a
/// row VFS has not filled yet, and the parent is blocked in this very
/// `PM_FORK`, so the row being copied cannot change under the copy.
///
/// **Every step is checked, and a refusal undoes the ones before it** and
/// answers the parent the errno: `SYS_EXIT` of the child and
/// [`mproc::cleanup`] of its slot, with `SCHEDULING_STOP` first once SCHED has
/// been told (steps 4 and 5). A refused `VFS_PM_FORK` changed nothing in VFS
/// and needs no undoing. **A refused release does**: by then VFS has filled
/// the child's row with references to the parent's open files, so the
/// rollback sends `VFS_PM_EXIT` for the child after its `SYS_EXIT` — the order
/// [`terminate`] keeps — and reads the answer as `terminate` does (`[diag pm]
/// vfs.exit FAIL e=… rc=…`). Without it the dead child's row would hold those
/// files open until some later fork happened to take the slot.
#[cfg_attr(test, allow(dead_code))]
fn handle_fork(system: Endpoint, vm: Endpoint, sched: Endpoint, vfs: Endpoint, msg: &mut Message) {
    let parent_e = msg.m_source;
    let Some(parent_slot) = usize::try_from(endpoint_proc(parent_e).get()).ok() else {
        return reply(parent_e, msg, EINVAL);
    };
    // The caller's slot says who is asking; the child records its parent by
    // pid. A slot PM holds no live process in has none.
    let Some((parent_pid, _)) = mproc::getpid(parent_slot) else {
        return reply(parent_e, msg, EINVAL);
    };

    // Allocate the child's slot (= its kernel proc number). Bail before any
    // kernel work if the table is full — recovery mid-fork is a nuisance.
    let Some(child_slot) = mproc::alloc_slot() else {
        return reply(parent_e, msg, EAGAIN);
    };
    // And its pid, here for the same reason: with nothing started there is
    // nothing to undo if every pid is held (`EAGAIN`; 64 entries cannot hold
    // 29 999 pids, so this is the code path being right, not a case that
    // arises). The counter has moved on already, so a step that fails below
    // leaves this pid unused until the counter comes round — no rollback puts
    // it back, and none needs to.
    let Some(child_pid) = mproc::alloc_pid() else {
        return reply(parent_e, msg, EAGAIN);
    };

    // Kernel fork: clone the parent into the frozen child; get its endpoint.
    let (rc, child_e) = sys_fork(system, parent_e, child_slot as i32);
    if rc != OK {
        mproc::cleanup(child_slot);
        return reply(parent_e, msg, rc);
    }

    // VM: clone the parent's region set into the child. On failure, roll the
    // kernel fork back before returning the error to the parent.
    let vrc = vm_fork(vm, parent_e, child_e);
    if vrc != OK {
        let _ = sys_exit(system, child_e);
        mproc::cleanup(child_slot);
        return reply(parent_e, msg, vrc);
    }

    // SCHED schedules the (still-frozen) child. On failure, roll back like the
    // VM step above so we never record an unschedulable child.
    let src = sched_start(sched, child_e, CHILD_PRIORITY, CHILD_QUANTUM);
    if src != OK {
        let _ = sys_exit(system, child_e);
        mproc::cleanup(child_slot);
        return reply(parent_e, msg, src);
    }

    // VFS: the child's descriptor row becomes a copy of the parent's. Now —
    // after SCHED, before the release — because the child is still frozen and
    // cannot have asked VFS for anything yet. A refusal fails the fork, rolled
    // back exactly as a failed release is below: stop SCHED first (endpoint
    // still valid), then tear the child down. VFS changed nothing when it
    // refused, so there is nothing of its to undo.
    let frc = vfs_pm_fork(vfs, parent_e, child_e);
    if frc != OK {
        let _ = sched_stop(sched, child_e);
        let _ = sys_exit(system, child_e);
        mproc::cleanup(child_slot);
        return reply(parent_e, msg, frc);
    }

    // Release the freeze; the child stays RTS_RECEIVING — a blocked receiver,
    // off the run queue — until its reply below clears the last block bit. On
    // failure roll back in [`terminate`]'s order — stop SCHED first (endpoint still
    // valid), then tear the child down — so a child that never became runnable
    // is never recorded as "live" (which would hang the parent's `wait()`
    // forever). Both calls are boot-server-backed and don't fail with correct
    // wiring; this is defense-in-depth.
    //
    // This rollback has one step the others lack: VFS filled the child's row
    // just above, so it is told the child is gone — after `SYS_EXIT`, as
    // `terminate` tells it, and whatever `SYS_EXIT` answered: the child was
    // never released, so it can issue no request either way and the row is
    // nobody's. The answer is read and traced; the fork has failed already.
    let prc = privctl_set_user(system, child_e);
    if prc != OK {
        let _ = sched_stop(sched, child_e);
        let _ = sys_exit(system, child_e);
        let vrc = vfs_pm_exit(vfs, child_e);
        if vrc != OK {
            diag_fmt(format_args!("vfs.exit FAIL e={child_e} rc={vrc}"));
        }
        mproc::cleanup(child_slot);
        return reply(parent_e, msg, prc);
    }

    mproc::set_child(child_slot, child_pid, parent_pid, child_e);

    // Wake both halves. Child returns 0 (it is the child); parent returns the
    // child pid. Reuse `msg` for both — the kernel snapshots each send.
    reply(child_e, msg, 0);
    reply(parent_e, msg, child_pid);
}

/// Handle `PM_EXIT`: terminate the caller with the exit code at
/// [`PM_EXIT_STATUS_OFF`], through [`terminate`] — the zombie's status is
/// [`mproc::status_exited`] of it. If the parent is already blocked in a
/// `wait()` this child satisfies, PM wakes it at once and reaps the zombie;
/// otherwise the zombie waits for the parent's next `wait()`. PM sends the
/// exiting caller no reply — it is gone.
///
/// A caller PM has no live `mproc` entry for is left unanswered, as it always
/// was: there is no process there to end, and nothing seeded or forked can be
/// in that state. So is one whose `SYS_EXIT` the kernel refused — it stays a
/// live process, blocked in this call, and `terminate` has said so on the
/// debug channel.
#[cfg_attr(test, allow(dead_code))]
fn handle_exit(system: Endpoint, sched: Endpoint, vfs: Endpoint, msg: &Message) {
    let child_e = msg.m_source;
    let code = rd_i32(msg, PM_EXIT_STATUS_OFF);
    let Some(child_slot) = usize::try_from(endpoint_proc(child_e).get()).ok() else {
        return;
    };
    if mproc::getpid(child_slot).is_none() {
        return;
    }
    let _ = terminate(
        system,
        sched,
        vfs,
        child_slot,
        child_e,
        mproc::status_exited(code),
    );
}

/// End the live process in `slot`, reachable at `target_e`, and record
/// `status` for its parent. The one termination path (spec P3): `PM_EXIT`,
/// `PM_KILL` and the kernel-raised signals all end here — and so does a
/// process [`handle_exec`] could not release.
///
/// In order:
///
/// 1. `SCHEDULING_STOP` — hand the process back to the kernel scheduler while
///    its endpoint is still valid, so SCHED forgets it whether it exited or
///    was killed. The answer is not looked at: SCHED says `OK` for a process
///    it never managed (a demo stub), and nothing here depends on it.
/// 2. `SYS_EXIT` — the full teardown. The kernel takes the process off
///    whatever it was blocked on: a `SENDREC` PM never answered (a parent in
///    `wait`), or a request still queued for PM, which is unlinked and never
///    delivered. From here no request can arrive from `target_e`.
/// 3. **Only if that succeeded:** `VFS_PM_EXIT` (before the proc number can be
///    reused), and then, in this order:
///    * [`mproc::set_zombie`] — the slot keeps the status for the parent;
///    * [`mproc::orphan`] — the dead process's own children are settled: a
///      live one becomes `init`'s child, a zombie one is freed at once.
///      Nothing is printed and nobody is woken for either;
///    * [`mproc::wake_parent`] — a parent blocked in a `wait()` this child
///      satisfies is sent the child's pid in `m_type` and the status at
///      [`PM_WAIT_STATUS_OFF`], and the zombie is reaped on the spot. A parent
///      waiting for some *other* child is not woken; no asynchronous
///      `SIGCHLD` is raised either (its default is to be ignored, and nothing
///      can install a handler).
///
/// **VFS's answer is read, and changes nothing** (slice 7.1, X9). Anything
/// but `OK` — VFS's own errno, or the kernel's for a `SENDREC` it would not
/// carry — is `[diag pm] vfs.exit FAIL e=… rc=…`, and the zombie and the wake
/// follow all the same: the process is gone whatever VFS says, and its parent
/// is owed the status. What a refusal leaves behind is the dead process's
/// descriptor row, still holding its references until a fork into that slot
/// closes them. The one refusal with a known cause is a process that dies
/// while VFS, still in its prologue, is blocked sending to PM: the kernel
/// answers PM's `SENDREC` `ELOCKED` rather than deadlock the two (see
/// [`vfs_pm_exit`]). Until 7.1 that happened without a word.
///
/// Returns `SYS_EXIT`'s answer. **A refused exit changes nothing in `mproc`**:
/// the kernel proc is still there, so the slot stays live — no zombie, no
/// child reparented or freed, no wake, VFS not told — and the caller decides
/// what the refusal owes (a reply to a killer, a `SYS_ENDKSIG` to the kernel).
/// Step 1 is not undone: the process, if it runs at all, runs kernel-scheduled
/// from then on. A refusal is a PM/kernel disagreement no healthy boot
/// produces — the endpoint is the kernel's own, and PM is never the target —
/// so it is traced.
#[cfg_attr(test, allow(dead_code))]
fn terminate(
    system: Endpoint,
    sched: Endpoint,
    vfs: Endpoint,
    slot: usize,
    target_e: Endpoint,
    status: i32,
) -> i32 {
    let _ = sched_stop(sched, target_e);
    let rc = sys_exit(system, target_e);
    if rc != OK {
        diag_fmt(format_args!("exit FAIL e={target_e} rc={rc}"));
        return rc;
    }
    // The process can issue no further request now; tell VFS before its proc
    // number can be reused. The answer is read and traced, and nothing below
    // waits on it: the process is gone either way.
    let vrc = vfs_pm_exit(vfs, target_e);
    if vrc != OK {
        diag_fmt(format_args!("vfs.exit FAIL e={target_e} rc={vrc}"));
    }
    // Zombie, orphans, wake. The pid is read first: a zombie answers no
    // `getpid`. A slot with no live process in it has no pid, is not marked,
    // and has no children to settle.
    let pid = mproc::getpid(slot).map(|(pid, _)| pid);
    mproc::set_zombie(slot, status);
    if let Some(pid) = pid {
        let _ = mproc::orphan(pid);
    }
    if let Some(wake) = mproc::wake_parent(slot) {
        // The parent is blocked in the `SENDREC` of its `PM_WAIT`, which PM
        // left unanswered: this is that answer. A message of its own rather
        // than the request being served, which a `PM_KILL` still has to
        // answer.
        let mut m = Message {
            m_source: 0,
            m_type: 0,
            payload: [0u8; 96],
        };
        wr_i32(&mut m, PM_WAIT_STATUS_OFF, wake.status);
        reply(wake.parent_endpoint, &mut m, wake.child_pid);
    }
    OK
}

/// Handle `PM_WAIT`: collect a child of the caller. The request names which
/// ([`PM_WAIT_PID_OFF`]: a pid, or `-1`/`0` for any) and how
/// ([`PM_WAIT_OPTIONS_OFF`]); [`mproc::wait`] decides, and has already done
/// the bookkeeping — this only replies:
///
/// * a matching zombie was reaped — its pid in `m_type`, its status at
///   [`PM_WAIT_STATUS_OFF`];
/// * a matching child is alive and `WNOHANG` was given — `m_type` 0;
/// * a matching child is alive — **no reply**: the caller stays blocked in its
///   SENDREC until [`terminate`] answers on a child's death;
/// * otherwise the errno: `ECHILD` (no such child), `EINVAL` (an option bit PM
///   does not know).
///
/// A zeroed payload — every request before pre-Phase-7 chunk 8 — is "any
/// child, block", which is what `PM_WAIT` always did.
#[cfg_attr(test, allow(dead_code))]
fn handle_wait(msg: &mut Message) {
    let parent_e = msg.m_source;
    let Some(parent_slot) = usize::try_from(endpoint_proc(parent_e).get()).ok() else {
        return reply(parent_e, msg, EINVAL);
    };
    let pid = rd_i32(msg, PM_WAIT_PID_OFF);
    let options = rd_i32(msg, PM_WAIT_OPTIONS_OFF);

    match mproc::wait(parent_slot, pid, options) {
        mproc::WaitAction::Reap { pid, status, .. } => {
            wr_i32(msg, PM_WAIT_STATUS_OFF, status);
            reply(parent_e, msg, pid);
        }
        mproc::WaitAction::NoHang => {
            wr_i32(msg, PM_WAIT_STATUS_OFF, 0);
            reply(parent_e, msg, 0);
        }
        // SUSPEND: no reply. `mproc::wait` recorded what the caller waits for.
        mproc::WaitAction::Block => {}
        mproc::WaitAction::Err(e) => reply(parent_e, msg, e),
    }
}

/// Handle `PM_KILL`: send signal [`PM_KILL_SIG_OFF`] to the process with pid
/// [`PM_KILL_PID_OFF`]. [`mproc::kill_decide`] judges the request and changes
/// nothing; the reply is `OK` for the probe (signal 0) and for a signal the
/// disposition table ignores, the errno for a refusal (`EINVAL`, `ESRCH`,
/// `EPERM`), and for a signal that terminates, `OK` once [`terminate`] has
/// ended the target — PM does it directly, not through `SYS_KILL` and the
/// kernel's queue.
///
/// **A caller that killed itself gets no reply**: its endpoint is gone, as
/// after a `PM_EXIT`. "Itself" is judged on the endpoint — the target's stored
/// one against the kernel-stamped `m_source` — not on a pid from the payload.
///
/// If the kernel refuses the `SYS_EXIT` the target is still alive and so is
/// the caller, even when they are the same process: the kernel's errno is the
/// reply.
///
/// The target may be blocked in a `SENDREC` to PM that PM has not answered (a
/// parent in `wait` — the caller's own parent, even) or have a request queued
/// for PM. Neither leaves PM owing or holding anything: `SYS_EXIT` unlinks a
/// queued sender so its message is never delivered, and
/// [`mproc::set_zombie`] drops the wait a dead parent held, so no later death
/// is replied to it.
#[cfg_attr(test, allow(dead_code))]
fn handle_kill(system: Endpoint, sched: Endpoint, vfs: Endpoint, msg: &mut Message) {
    let killer_e = msg.m_source;
    let pid = rd_i32(msg, PM_KILL_PID_OFF);
    let sig = rd_i32(msg, PM_KILL_SIG_OFF);
    let rc = match mproc::kill_decide(pid, sig) {
        mproc::KillDecision::Probe | mproc::KillDecision::Ignore => OK,
        mproc::KillDecision::Err(e) => e,
        mproc::KillDecision::Terminate {
            slot,
            endpoint,
            status,
        } => {
            let rc = terminate(system, sched, vfs, slot, endpoint, status);
            if rc == OK && endpoint == killer_e {
                return;
            }
            rc
        }
    };
    reply(killer_e, msg, rc);
}

/// Handle `PM_EXEC`: replace the caller's program image with what it names.
///
/// The target comes from the payload ([`PM_EXEC_PATH_OFF`]`..+`[`PM_EXEC_PATH_MAX`],
/// NUL-padded), and **a leading `/` is the discriminator** ([`path::classify`]):
///
/// * **A path** — PM asks VFS to stage the file ([`vfs_exec_stage`]), then issues
///   `SYS_EXEC` naming the grant VFS handed back. The kernel reads the ELF
///   through that grant, so the bytes never pass through PM and the kernel gains
///   no filesystem (slice 5.9, decision D6).
/// * **A module name** — forwarded to `SYS_EXEC` as it has been since slice 4.7.
///
/// The process is *named* for the path's **basename**, not the path, which is
/// what lets the kernel's `EXEC_NAME_LEN` field stay as it is.
///
/// **The arguments.** The request may also name an argument block in the
/// caller's memory ([`ExecArgs`]). PM forwards those four fields to the kernel
/// as they came, on both forms, and never reads, validates or copies the block:
/// the kernel reads it out of the caller's own address space and judges it
/// (spec P1). A request without one — a zero length, every request before
/// pre-Phase-7 chunk 8 — forwards zeros, and the kernel builds the frame it
/// always did: `argc` 1, `argv[0]` the basename, an empty `envp`.
///
/// On success PM sends **no** reply — the caller does not return from this call,
/// it restarts at the new image's `_start`. On failure the caller is untouched on
/// its old image, so PM replies the errno and the caller carries on: `EINVAL` for
/// a malformed target, `ENAMETOOLONG` for a field with no NUL, whatever VFS
/// answered for a path that could not be staged, or whatever the kernel answered
/// (`ENOENT` for an unknown module, `ENOEXEC` for bytes that are not an ELF,
/// `EINVAL` / `E2BIG` / `EFAULT` for an argument block it refused).
///
/// **There is nothing to roll back.** Every failure that produces an errno happens
/// before `SYS_EXEC` reaches its point of no return, which is why the battery's
/// `exec_denials` can fire its failing execs at itself and keep running — the
/// battery *is* the rollback proof. (Seven `PM_EXEC`s refused for their target,
/// ten more refused by the kernel for their argument block, and one of those
/// repeated 256 times; its eighth probe is a `VFS_EXEC_STAGE` that never comes
/// here.)
///
/// **Past that point the caller has its new image and is not running it**
/// (slice 7.1, X8). A successful `SYS_EXEC` leaves its target frozen on
/// `RTS_NO_PRIV`, off the run queue, and PM does three things before the new
/// image executes its first instruction — on both forms, in this order:
///
/// 1. [`vfs_pm_exec`] — VFS closes the descriptors marked close-on-exec. A
///    refusal is `[diag pm] vfs.exec FAIL e=… rc=…`.
/// 2. [`vm_exec`] — VM drops the old image's regions and seeds the heap origin
///    at the loader's image end. A refusal is `[diag pm] exec.vm FAIL e=…
///    rc=…`.
/// 3. [`privctl_set_user`] — the release, the call that releases a forked
///    child. The caller was on the shared USER privilege already, so
///    re-pointing it there changes nothing; lifting the freeze is the effect.
///
/// **Neither refusal stops the release.** The old image is gone, so there is
/// no caller to hand an errno to and nothing to undo; a process left frozen
/// because VFS or VM would not hear of it would be worse off than one running
/// with a stale descriptor row or a stale region set, which is what the trace
/// line is for. Telling either of them *before* `SYS_EXEC` would mean
/// unwinding their state on every one of those denials, and telling them
/// *after* the process was runnable — which is when VM was told, until 7.1 —
/// let the new image run first, in the servers' own priority band, with
/// descriptors it was never meant to have.
///
/// **A refused release ends the process**: `[diag pm] exec.release FAIL e=…
/// rc=…`, then [`terminate`] with the status of a death by `SIGKILL`, so its
/// parent's `wait` returns and its slot and descriptors come back. Frozen and
/// unreleasable, it could never run again and would otherwise hold both for
/// the rest of the boot. No healthy boot refuses one — the target is frozen by
/// the call that just succeeded — and no way to provoke one was found.
#[cfg_attr(test, allow(dead_code))]
fn handle_exec(system: Endpoint, sched: Endpoint, vfs: Endpoint, vm: Endpoint, msg: &mut Message) {
    let caller_e = msg.m_source;
    // Read out by value first, so nothing of them borrows `msg`.
    let args = ExecArgs::read(msg);
    // The target borrows `msg`, and so does the staged path; both marshallers
    // below copy into their own message, so the borrow ends before `reply` needs
    // `&mut msg`.
    //
    // The whole fixed-width field goes to `path::parse`, not `rd_name`'s
    // NUL-trimmed `&str`: that helper cannot tell a field with no terminator
    // from a full-width name, and those are `ENAMETOOLONG` and `EINVAL`.
    let rc = match path::parse(&msg.payload[PM_EXEC_PATH_OFF..PM_EXEC_PATH_OFF + PM_EXEC_PATH_MAX])
    {
        Ok(path::Target::Module(name)) => sys_exec_name(system, caller_e, name, args),
        Ok(path::Target::Path { path, argv0 }) => {
            exec_from_fs(system, vfs, caller_e, path, argv0, args)
        }
        Err(e) => Err(e),
    };
    match rc {
        // Success, and no reply: the caller has its new image and the kernel
        // is holding it frozen until `finish_exec` has told VFS and VM and
        // released it.
        Ok(image_end) => finish_exec(system, sched, vfs, vm, caller_e, image_end),
        Err(e) => reply(caller_e, msg, e),
    }
}

/// What PM owes a process whose `SYS_EXEC` succeeded: tell VFS, tell VM, then
/// release it — [`handle_exec`]'s three steps, for both source forms.
///
/// The process is past the point of no return and **frozen**: the kernel left
/// it on `RTS_NO_PRIV`, so nothing here races its first instruction. The two
/// notifications are traced when refused and never relayed — there is no
/// caller left to relay to — and **neither stops the release**, which is the
/// one step that cannot be skipped: without it the process never runs.
///
/// Doing either notification before `SYS_EXEC` would mean unwinding it on
/// every failed exec, and the battery's exec denials send PM 273 of those per
/// boot.
#[cfg_attr(test, allow(dead_code))]
fn finish_exec(
    system: Endpoint,
    sched: Endpoint,
    vfs: Endpoint,
    vm: Endpoint,
    target_e: Endpoint,
    image_end: u64,
) {
    // VFS first: the descriptors marked close-on-exec are closed before the
    // new image can look at them. A refusal leaves them open, which a silent
    // failure would never show.
    let rc = vfs_pm_exec(vfs, target_e);
    if rc != OK {
        diag_fmt(format_args!("vfs.exec FAIL e={target_e} rc={rc}"));
    }

    // Then VM. A VM that refuses this leaves the proc against a stale region
    // set; spec V7 calls for a trace line, and a trace is the only thing there
    // is left to do with the answer.
    let rc = vm_exec(vm, target_e, image_end);
    if rc != OK {
        diag_fmt(format_args!("exec.vm FAIL e={target_e} rc={rc}"));
    }

    // The release — whatever the two above answered.
    let rc = privctl_set_user(system, target_e);
    if rc == OK {
        return;
    }

    // Refused: the process is frozen and nothing else can thaw it. End it, so
    // its parent hears of a death and its slot and descriptors are not held
    // for the rest of the boot. `SIGKILL` is the status because that is what
    // happened to it: it was ended from outside, and could not have caught it.
    diag_fmt(format_args!("exec.release FAIL e={target_e} rc={rc}"));
    if let Ok(slot) = usize::try_from(endpoint_proc(target_e).get()) {
        let _ = terminate(
            system,
            sched,
            vfs,
            slot,
            target_e,
            mproc::status_signaled(SIGKILL),
        );
    }
}

/// The argument-block fields of a `PM_EXEC`, carried from the request to the
/// `SYS_EXEC` PM issues for it: the block's address in the caller, its length,
/// and the two string counts.
///
/// **PM is a courier here and nothing else.** It does not look at the values:
/// a wild address, a length past `PM_EXEC_ARGS_MAX` and a negative count all
/// travel on unchanged, and the kernel — which reads the block in the address
/// space of the `SYS_EXEC` target, the same kernel-stamped caller — refuses
/// them with the errno PM relays. A check here would be a second judge that
/// can disagree with the first.
#[derive(Clone, Copy)]
struct ExecArgs {
    addr: u64,
    len: u64,
    argc: i32,
    envc: i32,
}

impl ExecArgs {
    /// The four fields as the `PM_EXEC` request `msg` carries them.
    #[cfg_attr(test, allow(dead_code))]
    fn read(msg: &Message) -> Self {
        Self {
            addr: rd_u64(msg, PM_EXEC_ARGS_ADDR_OFF),
            len: rd_u64(msg, PM_EXEC_ARGS_LEN_OFF),
            argc: rd_i32(msg, PM_EXEC_ARGC_OFF),
            envc: rd_i32(msg, PM_EXEC_ENVC_OFF),
        }
    }

    /// Write them into the `SYS_EXEC` request `m`.
    #[cfg_attr(test, allow(dead_code))]
    fn write(self, m: &mut Message) {
        wr_u64(m, EXEC_ARGS_ADDR_OFF, self.addr);
        wr_u64(m, EXEC_ARGS_LEN_OFF, self.len);
        wr_i32(m, EXEC_ARGC_OFF, self.argc);
        wr_i32(m, EXEC_ENVC_OFF, self.envc);
    }
}

/// Stage `path` through VFS and exec the caller from the resulting grant.
///
/// Two round trips, and the split matters: VFS owns the filesystem and the
/// staging buffer, the kernel owns the ELF. PM is the only process that sees both
/// halves, and it sees neither the file's bytes nor the loader's decisions.
///
/// A staging failure is relayed **verbatim** — `ENOENT`, `EISDIR`, `ENOMEM` and
/// `EIO` are four different things to tell a caller, and folding them would make
/// "no such file" and "the file is too big" indistinguishable.
#[cfg_attr(test, allow(dead_code))]
fn exec_from_fs(
    system: Endpoint,
    vfs: Endpoint,
    caller_e: Endpoint,
    path: &str,
    name: &str,
    args: ExecArgs,
) -> Result<u64, i32> {
    let (size, gid) = vfs_exec_stage(vfs, path)?;
    sys_exec_grant(system, caller_e, name, vfs, gid, size, args)
}

/// Handle `PM_GRANT_TEST` (slice 5.2): the live end-to-end exercise of the
/// grant engine. VFS has direct-granted PM a 64-byte read-only buffer and sent
/// the id in-band; PM now reads it three different ways and reports each on the
/// kernel debug channel.
///
/// 1. **Grant** — `SYS_SAFECOPY(SAFECOPY_FROM, …)` pulls the buffer out of VFS's
///    address space through the grant. Reports the checksum.
/// 2. **Raw** — `SYS_COPY` reads the *same* bytes from VFS's raw address with no
///    grant at all (D4's small control-plane read). Reports whether the two
///    checksums agree, which is what proves the grant path copied the right
///    bytes and not merely *some* bytes.
/// 3. **Magic** — PM grants *itself* access to init's text page and safecopies
///    from it: a genuine third-party read out of a process that granted nothing
///    and is not party to the exchange. This is the arm slices 5.5+ depend on,
///    and without a live probe it would sit untested until then.
/// 4. **Denials** — [`grant_denials`], the copies that must *not* happen.
///
/// Each line's prefix is stable and assertable (`tests/qemu-boot.expected`); the
/// run-variable values follow it. The magic line deliberately reports only the
/// length: init's `_start` bytes change whenever init is rebuilt.
///
/// PM sends no reply — VFS used `ipc_send`, not a SENDREC, and a reply would
/// arrive at VFS's receive loop as a request it does not know.
///
/// ## Why the granter is not read from the payload
///
/// PM holds `SYS_COPY` and `SYS_SAFECOPY`; its clients — init, and every forked
/// child on the shared USER privilege — hold neither. A caller-supplied granter
/// endpoint would therefore let any of them aim a privileged cross-address-space
/// copy at a third party *through PM*, and read back a checksum of the result: a
/// textbook confused deputy. The granter is the kernel-stamped `m_source`
/// instead (the anti-spoof property DS relies on for `DS_PUBLISH`), so a client
/// can only ever name its own address space. The request is additionally served
/// only when that source is VFS, since nothing else has business driving a
/// demo-only request number: the dispatch answers anyone else `EPERM` and never
/// calls this. The check below is the same one again, kept so that this
/// function is safe whoever calls it.
#[cfg_attr(test, allow(dead_code))]
fn handle_grant_test(own_e: Endpoint, grants: &mut GrantPool<GRANT_SLOTS>, msg: &Message) {
    // The granter is whoever the kernel says sent this, never a payload field.
    let granter = msg.m_source;
    if granter != boot_endpoint(VFS_PROC_NR) {
        return;
    }
    let gid = rd_i32(msg, 0);
    let rw_gid = rd_i32(msg, 8);
    let raw_addr = rd_u64(msg, 16);
    // Clamp to PM's staging buffer rather than trusting the sender's length.
    let len = match usize::try_from(rd_i32(msg, 4)) {
        Ok(n) if n <= GRANT_TEST_MAX => n,
        _ => GRANT_TEST_MAX,
    };

    // 1. Through the grant.
    let mut buf = [0u8; GRANT_TEST_MAX];
    let rc = sys_safecopy(
        SAFECOPY_FROM,
        granter,
        gid,
        0,
        buf_addr(&mut buf),
        len as u64,
    );
    let grant_sum = checksum(&buf[..len]);
    if rc == OK {
        diag_fmt(format_args!("grant.test ok sum={grant_sum} len={len}"));
    } else {
        diag_fmt(format_args!("grant.test FAIL rc={rc}"));
        return;
    }

    // 2. The same bytes with no grant, straight out of VFS's address space.
    let mut raw = [0u8; GRANT_TEST_MAX];
    let rc = sys_copy(granter, raw_addr, SELF, buf_addr(&mut raw), len as u64);
    if rc == OK {
        let same = u8::from(checksum(&raw[..len]) == grant_sum);
        diag_fmt(format_args!("copy ok match={same}"));
    } else {
        diag_fmt(format_args!("copy FAIL rc={rc}"));
    }

    // 3. Magic: PM grants itself access to init's memory, then reads it.
    let mut probe = [0u8; MAGIC_PROBE_LEN];
    match grants.grant_magic(
        own_e,
        boot_endpoint(INIT_PROC_NR),
        MAGIC_PROBE_VA,
        MAGIC_PROBE_LEN as u64,
        CPF_READ,
    ) {
        Ok(mgid) => {
            let rc = sys_safecopy(
                SAFECOPY_FROM,
                own_e,
                mgid,
                0,
                buf_addr(&mut probe),
                MAGIC_PROBE_LEN as u64,
            );
            if rc == OK {
                diag_fmt(format_args!("magic ok len={MAGIC_PROBE_LEN}"));
            } else {
                diag_fmt(format_args!("magic FAIL rc={rc}"));
            }
            let _ = grants.revoke(mgid);
        }
        Err(e) => diag_fmt(format_args!("magic FAIL grant={e}")),
    }

    // 4. The copies that must be refused.
    grant_denials(own_e, grants, granter, gid, rw_gid, len as u64);
}

/// Probe the checks that no *successful* copy exercises.
///
/// Slice 5.1's lesson, applied to grants: a validator no marker exercises is a
/// validator that can regress silently. Each case is constructed so that every
/// check but the one it targets passes — remove that check from the kernel and
/// the copy succeeds, flipping this line from `ok` to `FAIL <name>`.
///
/// The `rodata` case is the important one and the reason VFS issues a second,
/// deliberately-lying grant: a granter may claim `CPF_WRITE` over memory that is
/// not writable, and the kernel copies through its own HHDM alias where the
/// MMU's EL0 permission bits do not apply. `EFAULT` (not `EPERM`) is the
/// expected answer there — the *grant* is in order; the destination page is not.
/// `unmapped` is the same distinction on the read side: a well-formed grant over
/// a page nothing backs, refused by the walk rather than by any grant check.
///
/// Two arms are not probed. `CPF_INDIRECT` cannot be, because [`GrantPool`] has
/// no API to mint an indirect grant (D4 defers them). The magic path's
/// `SYS_PROC` gate cannot be, because every process able to issue `SYS_SETGRANT`
/// at all is server-grade — the shared USER privilege has an empty kernel-call
/// mask — so no granter exists that the gate would reject. A non-server granter
/// arrives with the musl slices; that probe belongs there.
///
/// `idx` is an end-to-end case rather than an isolated one: an index past the
/// granter's table is refused, but the read of that non-existent entry fails
/// first (unmapped page, or a slot without `CPF_USED`), so the index check
/// itself is defence in depth rather than the observed cause.
#[allow(clippy::too_many_arguments)] // the demo's inputs, threaded straight
// through from the PM_GRANT_TEST payload
#[cfg_attr(test, allow(dead_code))]
fn grant_denials(
    own_e: Endpoint,
    grants: &mut GrantPool<GRANT_SLOTS>,
    vfs_e: Endpoint,
    vfs_gid: i32,
    vfs_rw_gid: i32,
    vfs_len: u64,
) {
    let mut scratch = [0u8; MAGIC_PROBE_LEN];
    let addr = buf_addr(&mut scratch);
    let n = MAGIC_PROBE_LEN as u64;

    // Three grants of PM's own scratch buffer, each valid in every respect but
    // the one its probe violates.
    //   `not_mine`  — names VFS as the only permitted user.
    //   `read_only` — carries CPF_READ but not CPF_WRITE.
    //   `stale`     — revoked, and its slot immediately reissued, so the id's
    //                 index is live but its sequence is a generation behind.
    let (Ok(not_mine), Ok(read_only), Ok(stale)) = (
        grants.grant_direct(vfs_e, addr, n, CPF_READ),
        grants.grant_direct(own_e, addr, n, CPF_READ),
        grants.grant_direct(own_e, addr, n, CPF_READ),
    ) else {
        return diag_fmt(format_args!("grant.deny FAIL setup"));
    };
    if grants.revoke(stale).is_err() || grants.grant_direct(own_e, addr, n, CPF_READ).is_err() {
        return diag_fmt(format_args!("grant.deny FAIL reissue"));
    }
    // A grant over an address PM has nothing mapped at. Perfectly well-formed —
    // only the page-table walk can catch it, which is the point.
    let Ok(unmapped) = grants.grant_direct(own_e, UNMAPPED_PROBE_VA, n, CPF_READ) else {
        return diag_fmt(format_args!("grant.deny FAIL setup"));
    };

    let probes: [(&str, i32, Endpoint, i32, u64, i32); 7] = [
        // The grant permits VFS, and PM is not VFS.
        ("grantee", SAFECOPY_FROM, own_e, not_mine, 0, EPERM),
        // A read-only grant cannot be written through.
        ("access", SAFECOPY_TO, own_e, read_only, 0, EPERM),
        // The slot is live, but under a newer sequence than this id names.
        ("seq", SAFECOPY_FROM, own_e, stale, 0, EPERM),
        // No such slot in VFS's table.
        ("idx", SAFECOPY_FROM, vfs_e, grant_id(9999, 0), 0, EPERM),
        // A live grant, read past the end of the range it covers.
        ("range", SAFECOPY_FROM, vfs_e, vfs_gid, vfs_len, EPERM),
        // A grant that claims CPF_WRITE over VFS's read-only `.rodata`.
        ("rodata", SAFECOPY_TO, vfs_e, vfs_rw_gid, 0, EFAULT),
        // A valid grant over a page nobody has mapped.
        ("unmapped", SAFECOPY_FROM, own_e, unmapped, 0, EFAULT),
    ];

    let mut denied = 0usize;
    for (name, dir, granter, gid, offset, want) in probes {
        let rc = sys_safecopy(dir, granter, gid, offset, addr, n);
        if rc == want {
            denied += 1;
        } else {
            diag_fmt(format_args!("grant.deny FAIL {name} rc={rc}"));
        }
    }
    if denied == probes.len() {
        diag_fmt(format_args!("grant.deny ok n={denied}"));
    }
}

/// Wrapping byte sum. Not a strong checksum — it only has to change when the
/// bytes do, which is all the demo needs to distinguish a real copy from a
/// zeroed buffer or a short one.
#[cfg_attr(test, allow(dead_code))]
fn checksum(b: &[u8]) -> u32 {
    b.iter()
        .fold(0u32, |acc, &x| acc.wrapping_mul(31).wrapping_add(x as u32))
}

/// Drain the kernel's pending-signal queue: `SYS_GETKSIG` until it reports
/// `NONE`, disposing of each signalled proc. [`mproc::ksig_decide`] reads the
/// signal bitmap the kernel hands over (payload `4..8`) against the same
/// disposition table `PM_KILL` uses: an ordinary process with a pending signal
/// that terminates goes through [`terminate`] — its status names the lowest
/// such signal, SCHED is told, and a parent waiting for it is woken — and
/// everything else (a boot server or `init`, a slot PM holds no live process
/// in, a process whose pending signals are all ignored) is acknowledged and
/// lives.
///
/// Contract with the kernel (see `system::do_sig`): every endpoint GETKSIG
/// returns must be either terminated or ENDKSIG-acknowledged, or it stays
/// signal-pending forever. A *successful* terminate gets **no** `SYS_ENDKSIG`:
/// as of slice 4.6 `SYS_EXIT` is a full teardown — signal state zeroed, slot
/// freed, endpoint generation bumped — so a post-exit acknowledge would only
/// bounce off `okendpt` with `EDEADSRCDST`. (MINIX can acknowledge after
/// terminate because its `sys_clear` is deferred behind VFS; minix.rs tears
/// down immediately.) GETKSIG's scan gates on `sig_pending != 0`, which the
/// exit zeroed, so the dead proc is never re-returned. A *rejected* exit,
/// however, leaves the slot live with `sig_pending` already handed off — so
/// it falls back to `SYS_ENDKSIG` to clear the RTS signal state, keeping the
/// dispose-exactly-once invariant even when teardown can't proceed. The
/// `mproc` slot stays live with it: `terminate` marks the zombie only after
/// the exit succeeded.
#[cfg_attr(test, allow(dead_code))]
fn drain_ksigs(system: Endpoint, sched: Endpoint, vfs: Endpoint) {
    loop {
        let mut m = Message {
            m_source: 0,
            m_type: SYS_GETKSIG,
            payload: [0u8; 96],
        };
        if ipc_sendrec(system, &mut m) != OK || m.m_type != OK {
            return;
        }
        let target_e: Endpoint = rd_i32(&m, 0);
        if target_e == NONE {
            return;
        }
        // The pending set, bit `n` for signal `n`; the kernel guarantees it is
        // non-empty.
        let bitmap = rd_i32(&m, 4) as u32;

        let terminated = match usize::try_from(endpoint_proc(target_e).get()) {
            Ok(slot) => match mproc::ksig_decide(slot, bitmap) {
                // Happy path: SYS_EXIT tears the target down (signal state
                // zeroed, slot freed) so no acknowledge follows — a post-exit
                // ENDKSIG would just bounce off `okendpt`.
                mproc::KsigDecision::Terminate { status } => {
                    terminate(system, sched, vfs, slot, target_e, status) == OK
                }
                mproc::KsigDecision::Acknowledge => false,
            },
            Err(_) => false,
        };
        // Not terminated — spared by the table, or its exit *rejected*: the
        // slot is live, and since GETKSIG already handed off `sig_pending` the
        // scan will never re-return it, so ENDKSIG clears the RTS signal
        // state. Every drained endpoint is thus disposed of exactly once.
        if !terminated {
            sys_endksig(system, target_e);
        }
    }
}

/// `SYS_EXIT` — terminate `target_e` (SENDREC to SYSTEM). Returns the
/// kernel-call result so [`terminate`] can tell a real teardown from a
/// rejected one.
#[cfg_attr(test, allow(dead_code))]
fn sys_exit(system: Endpoint, target_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_EXIT,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    let rc = ipc_sendrec(system, &mut m);
    if rc != OK {
        return rc;
    }
    m.m_type
}

/// `SYS_ENDKSIG` — acknowledge `target_e`'s signals as handled.
#[cfg_attr(test, allow(dead_code))]
fn sys_endksig(system: Endpoint, target_e: Endpoint) {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_ENDKSIG,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    let _ = ipc_sendrec(system, &mut m);
}

/// `SYS_PRIVCTL(PRIVCTL_SET_USER)` — point the frozen `target_e` at the
/// shared USER priv slot and release it. Returns the kernel-call result.
///
/// Two callers, and the target is frozen for a different reason in each: a
/// forked child ([`handle_fork`]), which stays a blocked receiver until PM's
/// reply, and a process that has just exec'd ([`finish_exec`]), which this
/// call makes runnable. Both are on the USER slot already.
#[cfg_attr(test, allow(dead_code))]
fn privctl_set_user(system: Endpoint, target_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_PRIVCTL,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    wr_i32(&mut m, 4, PRIVCTL_SET_USER);
    let rc = ipc_sendrec(system, &mut m);
    if rc != OK {
        return rc;
    }
    m.m_type
}

/// `SYS_FORK` — kernel-clone the blocked `parent_e` into free slot `child_nr`.
/// Returns `(kernel_result, child_endpoint)`; the endpoint is meaningful only
/// when the result is `OK` (the kernel writes the child's generation-aware
/// endpoint into payload `0..4`).
#[cfg_attr(test, allow(dead_code))]
fn sys_fork(system: Endpoint, parent_e: Endpoint, child_nr: i32) -> (i32, Endpoint) {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_FORK,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, parent_e);
    wr_i32(&mut m, 4, child_nr);
    let rc = ipc_sendrec(system, &mut m);
    if rc != OK {
        return (rc, NONE);
    }
    (m.m_type, rd_i32(&m, 0))
}

/// `SYS_EXEC` — ask the kernel to replace `target_e`'s image with the
/// boot-embedded module `name` (SENDREC to SYSTEM). Payload: target endpoint in
/// `0..4`, the NUL-padded name in `4..4+EXEC_NAME_LEN`,
/// [`EXEC_SRC_NAME`] in [`EXEC_SRC_OFF`], and the caller's argument-block
/// fields ([`ExecArgs`]), forwarded untouched.
///
/// Returns the loader's page-aligned image end on success — PM forwards it to VM
/// as the new image's heap origin — or the kernel-call / kernel error. On
/// success the target has its new image and is frozen: it starts at the new
/// entry when [`finish_exec`] releases it.
///
/// The selector is written explicitly rather than left zero: a zeroed payload is
/// deliberately *not* a valid form (slice 5.9), so a caller that forgot it gets
/// `EINVAL` instead of whichever source happened to be the default.
#[cfg_attr(test, allow(dead_code))]
fn sys_exec_name(
    system: Endpoint,
    target_e: Endpoint,
    name: &str,
    args: ExecArgs,
) -> Result<u64, i32> {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_EXEC,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    // The name came out of a `PM_EXEC` payload field, so it may be longer than
    // this one — a path's basename is capped at `EXEC_NAME_LEN` by its caller,
    // but a *module* name is written straight through, so it is clamped.
    let bytes = name.as_bytes();
    let n = bytes.len().min(EXEC_NAME_LEN);
    m.payload[4..4 + n].copy_from_slice(&bytes[..n]);
    wr_i32(&mut m, EXEC_SRC_OFF, EXEC_SRC_NAME);
    args.write(&mut m);
    let rc = ipc_sendrec(system, &mut m);
    if rc != OK {
        return Err(rc);
    }
    // `image_end` is meaningful only on the success path: the kernel writes
    // payload `40..48` there and nowhere else, and SYSTEM's reply is the request
    // buffer PM sent, so on a failure those bytes are PM's own zeros. Both
    // protections stay — this early return *and* the zeroed payload above.
    if m.m_type != OK {
        return Err(m.m_type);
    }
    Ok(rd_u64(&m, EXEC_IMAGE_END_OFF))
}

/// `SYS_EXEC` — ask the kernel to replace `target_e`'s image with the bytes of
/// the grant `gid`, issued by `granter` and `len` bytes long (SENDREC to SYSTEM).
///
/// Payload: target endpoint in `0..4`, the process name (the path's basename)
/// NUL-padded in `4..4+EXEC_NAME_LEN`, [`EXEC_SRC_GRANT`] in [`EXEC_SRC_OFF`],
/// the grant triple, and the caller's argument-block fields ([`ExecArgs`]),
/// forwarded untouched. The kernel re-validates the grant with the same `verify_grant` every
/// safecopy uses — `who_to` must be **PM's own** stored endpoint — so this message
/// cannot aim the loader at a grant PM was not given.
///
/// Returns the loader's page-aligned image end on success — PM forwards it to VM
/// as the new image's heap origin — or the kernel-call / kernel error. On
/// success the target has its new image and is frozen: it starts at the new
/// entry when [`finish_exec`] releases it.
#[cfg_attr(test, allow(dead_code))]
fn sys_exec_grant(
    system: Endpoint,
    target_e: Endpoint,
    name: &str,
    granter: Endpoint,
    gid: i32,
    len: usize,
    args: ExecArgs,
) -> Result<u64, i32> {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_EXEC,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    // `path::classify` capped the basename at `EXEC_NAME_LEN` rather than
    // truncating it, so this copy always fits. Clamped anyway, for the reason
    // `sys_exec_name`'s is.
    let bytes = name.as_bytes();
    let n = bytes.len().min(EXEC_NAME_LEN);
    m.payload[4..4 + n].copy_from_slice(&bytes[..n]);
    wr_i32(&mut m, EXEC_SRC_OFF, EXEC_SRC_GRANT);
    wr_i32(&mut m, EXEC_GRANTER_OFF, granter);
    wr_i32(&mut m, EXEC_GRANT_OFF, gid);
    wr_u64(&mut m, EXEC_LEN_OFF, len as u64);
    args.write(&mut m);
    let rc = ipc_sendrec(system, &mut m);
    if rc != OK {
        return Err(rc);
    }
    // `image_end` is meaningful only on the success path: the kernel writes
    // payload `40..48` there and nowhere else, and SYSTEM's reply is the request
    // buffer PM sent, so on a failure those bytes are PM's own zeros. Both
    // protections stay — this early return *and* the zeroed payload above.
    if m.m_type != OK {
        return Err(m.m_type);
    }
    Ok(rd_u64(&m, EXEC_IMAGE_END_OFF))
}

/// `VFS_EXEC_STAGE` — ask VFS to read `path` into its staging buffer and grant it
/// back. Returns `(byte count, grant id)`, or VFS's errno.
///
/// The path travels **inline**, NUL-padded into the request's fixed field, which
/// is why PM needs no `SYS_COPY` here: it already holds the path inline in the
/// `PM_EXEC` payload it is serving. A path too long for the field is refused
/// before the wire.
///
/// Nothing releases the grant afterwards and nothing needs to: VFS re-grants the
/// same buffer per request, which bumps the sequence and kills the previous id,
/// and PM serialises exec so two staged images are never alive at once.
#[cfg_attr(test, allow(dead_code))]
fn vfs_exec_stage(vfs: Endpoint, path: &str) -> Result<(usize, i32), i32> {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes.len() >= FS_PATH_MAX {
        return Err(ENAMETOOLONG);
    }
    let mut m = Message {
        m_source: 0,
        m_type: VFS_EXEC_STAGE,
        payload: [0u8; 96],
    };
    // The payload starts zeroed, so writing the bytes *is* NUL-padding it.
    m.payload[VFS_EXEC_PATH_OFF..VFS_EXEC_PATH_OFF + bytes.len()].copy_from_slice(bytes);
    let trap_rc = ipc_sendrec(vfs, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    // The reply `m_type` *is* the byte count, the band's rule since slice 5.4.
    if m.m_type < 0 {
        return Err(m.m_type);
    }
    Ok((m.m_type as usize, rd_i32(&m, VFS_EXEC_GRANT_OFF)))
}

/// Resolve VFS's endpoint through DS, falling back to its boot endpoint.
///
/// A copy of VFS's own `tty_endpoint` / `mfs_endpoint`, carrying the same
/// contract: the lookup is the point — a client should not hard-code a peer's
/// boot proc number — but DS publish-before-retrieve is **not** guaranteed by
/// construction. It works because `kernel/build.rs` packs `vfs` before `pm`. A
/// failed lookup falls back and emits a *distinguishable* line, so exec-from-FS
/// still works while the required `vfs.ds ok` marker disappears and CI goes red on
/// the ordering regression specifically.
#[cfg_attr(test, allow(dead_code))]
fn vfs_endpoint() -> Endpoint {
    let mut key = [0u8; SYS_GETINFO_NAME_LEN];
    key[0..3].copy_from_slice(b"vfs");
    match sef_retrieve_from_ds(&key) {
        Ok(ep) => {
            diag_fmt(format_args!("vfs.ds ok ep={ep}"));
            ep
        }
        Err(rc) => {
            let ep = boot_endpoint(VFS_PROC_NR);
            diag_fmt(format_args!("vfs.ds FAIL rc={rc} fallback={ep}"));
            ep
        }
    }
}

/// `VM_FORK` — ask VM to clone `parent_e`'s region set into `child_e` (SENDREC
/// to VM). Returns VM's reply `m_type`.
#[cfg_attr(test, allow(dead_code))]
fn vm_fork(vm: Endpoint, parent_e: Endpoint, child_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VM_FORK,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, parent_e);
    wr_i32(&mut m, 4, child_e);
    let rc = ipc_sendrec(vm, &mut m);
    if rc != OK {
        return rc;
    }
    m.m_type
}

/// `VM_EXEC` — tell VM that `target_e` has exec'd an image ending at
/// `image_end`, so it drops the previous image's regions and seeds the heap
/// origin there (SENDREC to VM).
///
/// Returns VM's reply `m_type`. **The caller traces a refusal and acts on
/// nothing**, deliberately: this runs after `SYS_EXEC`'s point of no return, so
/// there is nothing to roll back and nobody to report an error to — the old
/// image is gone and the new one is still frozen. See [`handle_exec`] for why
/// it cannot run earlier, and [`finish_exec`] for where it sits.
#[cfg_attr(test, allow(dead_code))]
fn vm_exec(vm: Endpoint, target_e: Endpoint, image_end: u64) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VM_EXEC,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, VM_EXEC_PROC_OFF, target_e);
    wr_u64(&mut m, VM_EXEC_IMAGE_END_OFF, image_end);
    let rc = ipc_sendrec(vm, &mut m);
    if rc != OK { rc } else { m.m_type }
}

/// `VFS_PM_EXIT` — tell VFS that `target_e` is gone so it empties that
/// process's descriptor row (SENDREC to VFS).
///
/// Returns VFS's reply `m_type`, or the kernel's errno for a `SENDREC` it did
/// not carry. **[`terminate`] reads it** and traces anything but `OK`; this
/// runs after a successful `SYS_EXIT`, so there is nothing to roll back.
/// [`handle_fork`] sends it too, for a child whose release was refused after
/// VFS had already been given its row, and reads it the same way.
///
/// Deadlock check: a PM->VFS SENDREC blocks PM until VFS replies, so it is safe
/// only if VFS can never be blocked sending *to PM* when a user process exits.
/// VFS's only `ipc_send` to PM outside replies is `grant_test` in VFS's
/// prologue; every other VFS send is a SENDREC to MFS or a character driver
/// (none of which call PM) or a reply to a client already blocked in SENDREC.
/// So there is no deadlock: VFS is either in its loop, waiting on a non-PM
/// server, or about to make that one send. The same holds for
/// [`vfs_pm_fork`] and [`vfs_pm_exec`], which are sent on behalf of a process
/// that has already been served by VFS's loop.
///
/// The prologue is **not** before every exit, though — a boot stub can fault
/// while VFS is still blocked on a DS lookup. PM then waits here, and a
/// `grant_test` sent after that is refused by the kernel's cycle check rather
/// than deadlocking. VFS therefore sends it before its lookups (slice 6.6 found
/// the four grant markers missing when a fourth lookup widened the window).
/// The cycle check cuts the other way too: a process that dies while VFS is
/// already blocked in that one send has **this** `SENDREC` refused, and the
/// row is not emptied — which `terminate` now says (`vfs.exit FAIL`).
#[cfg_attr(test, allow(dead_code))]
fn vfs_pm_exit(vfs: Endpoint, target_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_PM_EXIT,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, VFS_PM_EXIT_PROC_OFF, target_e);
    let rc = ipc_sendrec(vfs, &mut m);
    if rc != OK { rc } else { m.m_type }
}

/// `VFS_PM_FORK` — tell VFS that `child_e` is a fork of `parent_e`, so the
/// child's descriptor row becomes a copy of the parent's (SENDREC to VFS).
///
/// Returns VFS's reply `m_type`, or the kernel's errno for a `SENDREC` it did
/// not carry. [`handle_fork`] treats anything but `OK` as a failed fork. VFS
/// changes nothing when it refuses.
#[cfg_attr(test, allow(dead_code))]
fn vfs_pm_fork(vfs: Endpoint, parent_e: Endpoint, child_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_PM_FORK,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, VFS_PM_FORK_PARENT_OFF, parent_e);
    wr_i32(&mut m, VFS_PM_FORK_CHILD_OFF, child_e);
    let rc = ipc_sendrec(vfs, &mut m);
    if rc != OK { rc } else { m.m_type }
}

/// `VFS_PM_EXEC` — tell VFS that `target_e` has a new image, so it closes that
/// process's close-on-exec descriptors (SENDREC to VFS).
///
/// Returns VFS's reply `m_type`, or the kernel's errno for a `SENDREC` it did
/// not carry. [`finish_exec`] traces anything but `OK` and goes on: this runs
/// after `SYS_EXEC`'s point of no return, with the process still frozen.
#[cfg_attr(test, allow(dead_code))]
fn vfs_pm_exec(vfs: Endpoint, target_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_PM_EXEC,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, VFS_PM_EXEC_PROC_OFF, target_e);
    let rc = ipc_sendrec(vfs, &mut m);
    if rc != OK { rc } else { m.m_type }
}

/// `SCHEDULING_START` — ask SCHED to begin scheduling `target_e` at the given
/// priority/quantum (SENDREC to SCHED). Returns SCHED's reply `m_type`.
#[cfg_attr(test, allow(dead_code))]
fn sched_start(sched: Endpoint, target_e: Endpoint, priority: i32, quantum: i32) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: SCHEDULING_START,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    wr_i32(&mut m, 4, priority);
    wr_i32(&mut m, 8, quantum);
    let rc = ipc_sendrec(sched, &mut m);
    if rc != OK {
        return rc;
    }
    m.m_type
}

/// `SCHEDULING_STOP` — hand `target_e` back to the kernel scheduler (SENDREC to
/// SCHED). Called by [`terminate`] *before* `SYS_EXIT`, while the endpoint is
/// still valid, and by a fork that has to be rolled back.
#[cfg_attr(test, allow(dead_code))]
fn sched_stop(sched: Endpoint, target_e: Endpoint) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: SCHEDULING_STOP,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, target_e);
    let rc = ipc_sendrec(sched, &mut m);
    if rc != OK {
        return rc;
    }
    m.m_type
}

/// Reply to a SENDREC caller: stamp `m_type`, zero `m_source` (the kernel
/// overwrites it on delivery), and SEND the message back. Any payload the
/// caller wants returned must be written before this call.
#[cfg_attr(test, allow(dead_code))]
fn reply(target_e: Endpoint, msg: &mut Message, m_type: i32) {
    msg.m_type = m_type;
    msg.m_source = 0;
    let _ = ipc_send(target_e, msg);
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

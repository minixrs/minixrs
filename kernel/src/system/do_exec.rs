// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `SYS_EXEC` — replace a target process's program image in place.
//!
//! PM owns exec (MINIX 3 `pm/exec.c` → `sys_exec`): a user proc `SENDREC`s
//! `PM_EXEC` to PM, PM works out where the image is, and issues `SYS_EXEC`
//! naming that proc as the target. The kernel's half is mechanical:
//!
//! - resolve the image ([`resolve_source`]) — either by name in the MXBI archive
//!   ([`BootImage::module_by_name`]) or through a grant PM names;
//! - build a brand-new address space and load the ELF into it
//!   ([`userland::load_exec_image`] — the same helper that boots the servers);
//! - write the SysV/Linux initial stack frame into it ([`execstack`]) so a C
//!   runtime finds `argc`/`argv`/`envp`/auxv where it expects them — from the
//!   caller's argument block when it sent one ([`frame_from_block`]), which the
//!   kernel reads out of the target's *old* address space, and otherwise the
//!   one-argument legacy frame;
//! - reset the target's register frame to the new entry point with `sp` pointing
//!   at that frame (exec starts clean — no register carries over);
//! - swap in the new `(ttbr0_pa, asid)` and tear down the *old* address space
//!   (reusing [`do_exit`]'s teardown sequence);
//! - leave the target **frozen on `RTS_NO_PRIV`**, off the run queue, with its
//!   wait for PM's reply dropped. It runs — from `_start` — only when the
//!   caller releases it.
//!
//! The target is always a clean blocked receiver: in the live flow it is
//! mid-`SENDREC` to PM (`RTS_RECEIVING`), so its whole frame is parked. Exec
//! discards that continuation — the proc does not return from the `PM_EXEC`
//! call; it restarts at the new image's entry. PM therefore sends **no** reply
//! on success; on failure the target is left untouched on its old image and PM
//! returns the errno to it.
//!
//! ## The hold (slice 7.1, decision X8)
//!
//! A successful `SYS_EXEC` does **not** make its target runnable. The handler
//! sets `RTS_NO_PRIV` — the bit `do_fork` creates a child under — *before* it
//! clears `RTS_RECEIVING`, so the target's block bits are never all clear and
//! `sched::rts_unset` never enqueues it. The caller releases it with the call
//! it already uses for a forked child, `SYS_PRIVCTL(PRIVCTL_SET_USER)`
//! ([`do_privctl`](super::do_privctl)), and that release is the only thing
//! that can: once the boot loader is done, nothing else clears the bit.
//!
//! It is there for what PM has to do *between* "the exec can no longer fail"
//! and "the new image runs": tell VFS, which closes the close-on-exec
//! descriptors, and tell VM, which drops the old image's regions. Every
//! refusal that leaves the target on its old image is made here, and until
//! 7.1 the same call also made the target runnable — in the servers' own
//! priority band, so a PM preempted on its way to its next send let the new
//! image run first, holding descriptors it was never meant to have.
//!
//! The release re-points the target at the shared USER privilege, so the hold
//! assumes what was already true of every process that execs: it is on that
//! privilege to begin with (PM's clients are `init` and what it forked; no
//! server or driver execs), and gets back what it had. A target that is never
//! released stays frozen and keeps its slot — PM ends such a process rather
//! than leave it.
//!
//! `SELF` and the caller's own endpoint are rejected — tearing down the active
//! TTBR0 mid-kernel-call would pull it out from under the running caller (the
//! `do_exit` stance). PM is the sole intended holder; it always names a third
//! party. exec preserves the proc's pid, privilege slot, and scheduler — only
//! the address space, the register frame and, until the release, the right to
//! run change.
//!
//! Target-taking (routed beside `SYS_FORK` in `kernel_call_dispatch`); trust
//! model identical to `do_fork` — the `k_call_mask` gate is the only check.
//! Takes `priv_table` to drop the old image's grant-table registration and, as
//! of slice 6.1, its interrupt state (spec I8).
//!
//! ## The two source forms (slice 5.9, decision D6)
//!
//! `EXEC_SRC_NAME` is slice 4.7's: the name field doubles as an MXBI module name.
//! `EXEC_SRC_GRANT` is exec-from-FS: VFS stages the file into its own memory and
//! direct-grants it to PM, PM names that grant here, and the kernel reads the ELF
//! **through the grant** with slice 5.1's page-walking copy engine. The kernel
//! keeps ELF authority and gains no filesystem, no heap, and no staging buffer —
//! `ElfSource::UserGrant` is read a header at a time onto this call's own stack.
//!
//! The grant is validated by [`do_safecopy::verify_grant`], not by anything
//! written here: `who_to` must be PM's own stored endpoint, the sequence must
//! match, `CPF_READ` must be granted, and the range must fit — the same eleven
//! checks `bdev.deny` and `fs.deny` already exercise on every boot. The read
//! happens **before the point of no return**, so a granted buffer that turns out
//! not to be an ELF leaves the target untouched on its old image and PM relays
//! `ENOEXEC` to it.
//!
//! ## Message payload layout (offsets within `Message::payload`)
//!
//! | offset             | field                                  | direction |
//! |--------------------|----------------------------------------|-----------|
//! |  0..4              | target endpoint (i32)                  | in        |
//! |  4..4+EXEC_NAME_LEN| proc name; `argv[0]` with no block     | in        |
//! | 20..24             | source selector (`EXEC_SRC_*`)         | in        |
//! | 24..28             | granter endpoint (i32, grant form)     | in        |
//! | 28..32             | grant id (i32, grant form)             | in        |
//! | 32..40             | image length (u64, grant form)         | in        |
//! | 40..48             | page-aligned image end (u64)           | out       |
//! | 48..56             | argument block address (u64)           | in        |
//! | 56..64             | argument block length (u64); 0 = none  | in        |
//! | 64..68             | `argc` (i32, read only with a block)   | in        |
//! | 68..72             | `envc` (i32, read only with a block)   | in        |
//!
//! The one `out` field is written on every success and sits between the grant
//! triple and the argument block's fields, so it aliases nothing the caller
//! wrote. PM forwards it to VM as the exec'd process's heap origin.
//!
//! ## The argument block (pre-Phase-7 chunk 8, spec P1)
//!
//! `argc` NUL-terminated strings and then `envc` more, back to back, in the
//! **target's** memory. PM forwards the address and the counts from the
//! `PM_EXEC` it is serving and never holds the bytes; the address is read only
//! in the target's address space, so a caller can only ever point at its own
//! memory. A zero length is the call as it was before blocks: `argc = 1`,
//! `argv[0]` the name field, no environment, and the other three fields unread.
//!
//! The block is copied **once**, from the old address space straight to its
//! final place in the frame buffer, and validated there. Every refusal comes
//! before the point of no return and tears down the fresh image: `EINVAL` for
//! `argc < 1`, a negative `envc`, or a block that is not exactly `argc + envc`
//! NUL-terminated strings; `E2BIG` for a block past `PM_EXEC_ARGS_MAX` (refused
//! unread) or a frame past `INITIAL_STACK_MAX`, one page; `EFAULT` for a block
//! that is not mapped. The process name is the name field either way.

use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};

use minixrs_kernel_shared::ProcNr;
use minixrs_kernel_shared::callnr::{
    EXEC_ARGC_OFF, EXEC_ARGS_ADDR_OFF, EXEC_ARGS_LEN_OFF, EXEC_ENVC_OFF, EXEC_GRANT_OFF,
    EXEC_GRANTER_OFF, EXEC_IMAGE_END_OFF, EXEC_LEN_OFF, EXEC_NAME_LEN, EXEC_SRC_GRANT,
    EXEC_SRC_NAME, EXEC_SRC_OFF,
};
use minixrs_kernel_shared::com::{HARDWARE, NR_SYS_PROCS};
use minixrs_kernel_shared::endpoint::{Endpoint, NONE, SELF};
use minixrs_kernel_shared::error::{EFAULT, EINVAL, ENOENT, OK};
use minixrs_kernel_shared::execimage::MAX_IMAGE_BYTES;
use minixrs_kernel_shared::execstack;
use minixrs_kernel_shared::grant::CPF_READ;
use minixrs_kernel_shared::message::{Message, USER_PAGE_SIZE, user_range_ok};

use crate::arch::aarch64::context::ArchRegisterFrame;
use crate::arch::aarch64::userland;
use crate::boot_image::elf::ElfSource;
use crate::proc::bitmap::clear_sys_bit;
use crate::proc::flags::{MF_DELIVERMSG, MF_REPLY_PEND, RTS_NO_PRIV, RTS_RECEIVING, RTS_SENDING};
use crate::proc::proc_struct::PROC_NAME_LEN;
use crate::proc::table::{N_PROC_SLOTS, proc_index};
use crate::proc::{Priv, Proc, sched};
use crate::uart::Uart;

// The exec name field fits in a proc-name slot, so a successful exec can rename
// the proc to its new program (MINIX parity; sharpens the traces).
const _: () = assert!(EXEC_NAME_LEN <= PROC_NAME_LEN);

/// Leading `SYS_EXEC` calls traced explicitly, plus an every-100th steady
/// sample — the shape `do_fork`'s and `do_exit`'s traces have, with
/// `do_fork`'s head; `do_exit`'s is one longer (7, since pre-Phase-7 chunk 7).
/// Only successful execs are counted. (One more is traced outside this shape:
/// the first that carries an argument block, [`EXEC_ARGS_TRACE_HEAD`].)
///
/// The head is exactly full for the required boot markers: the battery's
/// exec and the five of its first round (`worker`, `hello`, `bigprog`,
/// `fileio`, `args`). A new successful exec before the first round ends
/// pushes a required line out, so it raises this in the same change —
/// `tests/qemu-boot.expected` has the lines, and "Markers" in
/// `docs/conventions/testing-and-markers.md` the margins.
const EXEC_TRACE_HEAD: u64 = 6;
const EXEC_TRACE_EVERY: u64 = 100;
static EXEC_COUNT: AtomicU64 = AtomicU64::new(0);

/// Leading successful `SYS_EXEC` calls **that carry an argument block** traced
/// wherever they fall in the count above (pre-Phase-7 chunk 8).
///
/// The head above is spent on the boot's first six execs, none of which has a
/// block, and the first exec that has one — `spawn`'s of `/bin/args`, after
/// the battery's rotation, about the eighteenth of the boot — is past it and
/// short of the hundredth. Without this its `[exec] argc=4 envc=1` line, the
/// kernel's half of "the arguments arrived", would be a line no boot prints.
/// One, because one is what the marker needs: a shell will exec with a block
/// every time, and this must not turn into a line per command.
const EXEC_ARGS_TRACE_HEAD: u64 = 1;
static EXEC_ARGS_COUNT: AtomicU64 = AtomicU64::new(0);

/// `SYS_EXEC` — load the named image into a fresh address space for the
/// target, discard its old image, and leave it frozen on `RTS_NO_PRIV`, ready
/// to start at the new entry point when the caller releases it.
pub(super) fn do_exec(
    proc_table: &mut [Proc; N_PROC_SLOTS],
    priv_table: &mut [Priv; NR_SYS_PROCS],
    caller_nr: ProcNr,
    msg: &mut Message,
) -> i32 {
    let target_e = read_i32(msg, 0);

    // Reject exec of the running caller's own address space (the active TTBR0
    // hazard) — both spellings, like `do_exit`.
    if target_e == SELF {
        return EINVAL;
    }
    // The source selector is a pure payload check, so it sits with the other
    // payload checks rather than beside the resolution it governs. Selector 0 —
    // a zeroed payload — is invalid, never a default form.
    let src = read_i32(msg, EXEC_SRC_OFF);
    if src != EXEC_SRC_NAME && src != EXEC_SRC_GRANT {
        return EINVAL;
    }
    let target_idx = match super::resolve_target(proc_table, caller_nr, target_e) {
        Ok(idx) => idx,
        Err(e) => return e,
    };
    let caller_idx = proc_index(caller_nr).expect("caller in proc table");
    if target_idx == caller_idx {
        return EINVAL;
    }

    // The new proc name, and `argv[0]` when the caller sent no argument block:
    // payload `4..4+EXEC_NAME_LEN`, NUL-padded. Copied into a proc-name-sized
    // buffer so a successful exec adopts it as the proc name. In the grant form
    // PM sends the path's *basename* here, which is what kept this field
    // unchanged by 5.9; a block changes what the program sees as `argv[0]` and
    // leaves the name alone.
    let mut name_buf = [0u8; PROC_NAME_LEN];
    name_buf[..EXEC_NAME_LEN].copy_from_slice(&msg.payload[4..4 + EXEC_NAME_LEN]);
    let nul = name_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(PROC_NAME_LEN);
    let name = match core::str::from_utf8(&name_buf[..nul]) {
        Ok(s) if !s.is_empty() => s,
        _ => return EINVAL,
    };

    // Resolve where the image's bytes are. Both arms fail before anything is
    // allocated, so the target stays on its old image.
    let (source, granter_e, image_len) =
        match resolve_source(proc_table, priv_table, caller_idx, src, name, msg) {
            Ok(v) => v,
            Err(e) => return e,
        };

    // Gate the target: a clean blocked receiver with its whole frame parked and
    // no half-done delivery (the `do_fork` parent gate). This is the last point
    // a failure leaves the target cleanly on its old image.
    let target = &proc_table[target_idx];
    let rts = target.rts_flags.load(Ordering::Relaxed);
    if rts & RTS_RECEIVING == 0 || rts & RTS_SENDING != 0 || target.misc_flags & MF_DELIVERMSG != 0
    {
        return EINVAL;
    }

    // Fail-stop (slice 6.2, spec T7): exec tears the old address space down, which
    // would free a virtio driver's DMA run while its device may still DMA into it.
    // Halt before anything is allocated rather than corrupt memory.
    assert!(
        crate::arch::aarch64::virtio_mmio::assignment(target.nr).is_none(),
        "proc nr={} ({}) owns a virtio device and DMA run: a virtio driver cannot exec until a \
         device-reset path exists (Status written 0 before the run is freed)",
        target.nr.get(),
        core::str::from_utf8(&target.name)
            .unwrap_or("?")
            .trim_end_matches('\0'),
    );

    // Build the new address space *before* touching the target — a failure here
    // (OOM, malformed ELF) leaves it untouched on its old image.
    // SAFETY: single-threaded EL1; the sole caller of the frame allocator + ASID
    // pool here.
    let img = match unsafe { userland::load_exec_image(&source) } {
        Ok(img) => img,
        // Relayed verbatim rather than folded into `ENOMEM`: since slice 5.9 the
        // bytes can be a file, so `ENOEXEC` ("that is not an executable") is an
        // ordinary answer and is a different thing to tell PM than `ENOMEM` or
        // `EFAULT`.
        Err(e) => return e,
    };

    // Hand the new image a real SysV/Linux initial stack (slice 5.5, D13):
    // `[argc][argv…][NULL][envp…][NULL][auxv][AT_NULL]` with the strings above
    // it, so musl's crt runs unpatched. Still before the point of no return —
    // every failure below tears the *fresh* image down and leaves the target on
    // its old one, exactly like the `load_exec_image` failure above.
    let mut auxv = [(0u64, 0u64); execstack::MAX_AUXV];
    let mut n_auxv = 0;
    // `AT_PHDR` only when a PT_LOAD actually maps the header table — an image
    // linked without the `FILEHDR PHDRS` idiom leaves the ELF header in an
    // unmapped file prefix, and a VA pointing there would fault `__init_tls`.
    if let Some(phdr_va) = img.phdr_va {
        auxv[n_auxv] = (execstack::AT_PHDR, phdr_va);
        auxv[n_auxv + 1] = (execstack::AT_PHNUM, img.phnum as u64);
        auxv[n_auxv + 2] = (execstack::AT_PHENT, img.phentsize as u64);
        n_auxv += 3;
    }
    auxv[n_auxv] = (execstack::AT_PAGESZ, USER_PAGE_SIZE);
    n_auxv += 1;

    // One page, a local on the kernel stack (spec P2): the 64 KiB Limine is
    // asked for in `limine.rs` holds it many times over, and nothing below this
    // call recurses.
    //
    // With no block (`args_len == 0`) this is the frame every exec had before
    // chunk 8, byte for byte, and the three other fields are not read. With
    // one, the block is read out of the target's **old** address space, which
    // is still whole: `target.ttbr0_pa` is not swapped until the point of no
    // return below.
    let mut frame_buf = [0u8; execstack::INITIAL_STACK_MAX];
    let args_len = read_u64(msg, EXEC_ARGS_LEN_OFF);
    let built = if args_len == 0 {
        execstack::build_initial_stack(&mut frame_buf, img.sp_top, name, &auxv[..n_auxv])
            .map_err(execstack::FrameError::errno)
    } else {
        frame_from_block(
            &mut frame_buf,
            img.sp_top,
            &auxv[..n_auxv],
            target.ttbr0_pa,
            read_u64(msg, EXEC_ARGS_ADDR_OFF),
            args_len,
            read_i32(msg, EXEC_ARGC_OFF),
            read_i32(msg, EXEC_ENVC_OFF),
        )
    };
    let frame = match built {
        Ok(frame) => frame,
        Err(e) => {
            super::do_exit::teardown_addrspace(img.ttbr0_pa, img.asid);
            return e;
        }
    };
    // `copy_to_user_as` is address-space-independent by design (slice 5.1): it
    // walks `ttbr0_pa` and copies through each frame's HHDM alias, so it works
    // on an address space that is not installed — no new copy machinery, and the
    // stack page's `Prot::writable` is checked like any other user write.
    //
    // Its errno is relayed **verbatim** rather than folded into `ENOMEM`, the
    // rule TTY already follows for `SYS_SAFECOPY`: every failure here is a
    // kernel bug (the destination is the stack page this call just mapped), and
    // `EFAULT` — the walk found nothing, or found something read-only — points
    // at a different bug from a genuine allocation failure. Flattening them
    // costs the one distinction worth having.
    if let Err(e) =
        crate::mm::uaccess::copy_to_user_as(img.ttbr0_pa, frame.sp, &frame_buf[..frame.len])
    {
        super::do_exit::teardown_addrspace(img.ttbr0_pa, img.asid);
        return e;
    }

    // Point of no return. Drop any grant-table registration the *old* image
    // made (slice 5.2): `grant_table` is a VA in the address space about to be
    // discarded, and exec preserves the privilege slot, so leaving it would aim
    // `verify_grant` at whatever the new image happens to map there. Only a
    // dedicated slot is cleared — a shared one (`USER_PRIV_ID`) belongs to every
    // user process collectively and can hold no table anyway (`do_setgrant`
    // rejects it). Same reasoning, and same guard, as `do_exit`'s slot teardown.
    //
    // Interrupt state goes the same way (slice 6.1, spec I8): the slot
    // survives exec, but the new image holds none of the old image's hook ids,
    // so its lines are masked and its hooks freed (keyed by endpoint, which
    // exec preserves — and only a dedicated slot can own a hook, I5). Its
    // uncollected `int_pending` bits go too, and so does `HARDWARE`'s bit in
    // its `notify_pending`: unlike `do_exit`, exec does not zero that map, so a
    // deferred interrupt notification would otherwise reach the new image's
    // first `RECEIVE` — an empty bitmap for a line it never claimed.
    crate::irq_hooks::release_owner(proc_table[target_idx].endpoint);
    if let Some(pid) = proc_table[target_idx].priv_id {
        let pidx = pid.as_usize();
        if pidx < NR_SYS_PROCS && priv_table[pidx].proc_nr == Some(proc_table[target_idx].nr) {
            priv_table[pidx].grant_table = 0;
            priv_table[pidx].grant_entries = 0;
            priv_table[pidx].int_pending = 0;
            let hardware_idx = proc_index(HARDWARE).expect("HARDWARE in proc table");
            let hardware_priv_id = proc_table[hardware_idx]
                .priv_id
                .expect("HARDWARE priv populated by proc::init");
            clear_sys_bit(&mut priv_table[pidx].notify_pending, hardware_priv_id);
        }
    }

    // Swap the new image onto the target and reset its frame to a clean EL0
    // start. Capture the old AS + trace fields, then end the borrow.
    let (old_ttbr0, old_asid, target_nr) = {
        let t = &mut proc_table[target_idx];
        let old = (t.ttbr0_pa, t.asid);
        t.regs = ArchRegisterFrame::EMPTY;
        t.regs.elr_el1 = img.entry;
        t.regs.sp_el0 = frame.sp;
        t.regs.spsr_el1 = userland::STUB_SPSR_EL0;
        t.ttbr0_pa = img.ttbr0_pa;
        t.asid = img.asid;
        t.name = name_buf;
        // Drop the stale IPC continuation — the proc restarts at `_start`, not
        // in the middle of the SENDREC it used to reach PM. It is a receiver, so
        // it is on no `caller_q`, but clear defensively.
        t.getfrom_e = NONE;
        t.sendto_e = NONE;
        // `MF_REPLY_PEND` goes with it: the SENDREC to PM that set it gets no
        // reply on success, and the new image must not start owed one.
        t.misc_flags &= !(MF_DELIVERMSG | MF_REPLY_PEND);
        t.caller_q = None;
        t.deliver_msg = Message {
            m_source: 0,
            m_type: 0,
            payload: [0; 96],
        };
        (old.0, old.1, t.nr.get())
    };

    // Reclaim the old image. Safe: the target is never the running caller (PM),
    // so its old AS is not the active TTBR0.
    //
    // The device-leaf count is dropped rather than traced: the new image built by
    // `load_exec_image` carries no device mapping (the TTY UART pre-map lives in
    // `load_boot_server`, deliberately outside the image-generic helper), so a
    // proc that exec'd would *lose* its device window — which is why nothing that
    // owns one execs. Only `SYS_EXIT` reports the count, where it is the boot
    // selftest's proof.
    let (freed, _dev_pages) = super::do_exit::teardown_addrspace(old_ttbr0, old_asid);

    // The hold (slice 7.1, X8 — see the module note). The target stops waiting
    // for a reply to its `PM_EXEC`, since none is coming, but it does **not**
    // become runnable: it is frozen on `RTS_NO_PRIV` until the caller releases
    // it with `SYS_PRIVCTL(PRIVCTL_SET_USER)`.
    //
    // **The freeze goes on before the receive block comes off, and the order
    // is the whole mechanism.** `rts_unset` enqueues when the *last* block bit
    // clears; with `RTS_NO_PRIV` already set, clearing `RTS_RECEIVING` leaves
    // one, and the target stays off the run queue. The other way round it
    // would be enqueued and then frozen — on the queue, with a block bit.
    // `rts_set` dequeues nothing here: the gate above established that the
    // target is blocked, so it is on no run queue to be taken off.
    //
    // SAFETY: single-threaded EL1, the invariant `rts_set` and `rts_unset`
    // both ask for. Each call takes its own `&mut` to the one slot, captures
    // `nr`, and ends that borrow before it touches the run queue — and neither
    // touches it here, for the reasons above.
    unsafe {
        sched::rts_set(&mut proc_table[target_idx], RTS_NO_PRIV);
        sched::rts_unset(&mut proc_table[target_idx], RTS_RECEIVING);
    }

    let n = EXEC_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    // Counted only for an exec with a block, so the legacy execs do not use
    // the second head up; see [`EXEC_ARGS_TRACE_HEAD`].
    let first_with_block =
        args_len != 0 && EXEC_ARGS_COUNT.fetch_add(1, Ordering::Relaxed) < EXEC_ARGS_TRACE_HEAD;
    if n <= EXEC_TRACE_HEAD || n.is_multiple_of(EXEC_TRACE_EVERY) || first_with_block {
        // `name=… src=… entry=` keeps the two asserted substrings adjacent, so
        // one marker proves *program and form together* — which is what makes
        // "the C program came out of the filesystem" assertable at all, since
        // `hello`'s own console output is byte-identical either way. The
        // run-variable fields go last, as they have since slice 4.7.
        let src_name = if src == EXEC_SRC_GRANT {
            "grant"
        } else {
            "name"
        };
        let _ = writeln!(
            Uart::new(),
            "[ksys SYS_EXEC] target={target_nr} name={name} src={src_name} entry={:#x} old_asid={old_asid} new_asid={} freed={freed} granter={granter_e} len={image_len} image_end={:#x}",
            img.entry,
            img.asid,
            img.image_end,
        );
        // The initial stack the new image will read: the counts the frame
        // carries (`argc=1 envc=0` for an exec with no argument block). `auxv`
        // counts real pairs, excluding the `AT_NULL` terminator — which is what
        // makes the conditional `AT_PHDR` arm observable rather than quietly
        // dead. `sp` goes last: it is derived from the strings' length and the
        // counts, so the asserted marker substring stops before it.
        let _ = writeln!(
            Uart::new(),
            "[exec] argc={} envc={} auxv={n_auxv} sp={:#x}",
            frame.argc,
            frame.envc,
            frame.sp,
        );
    }

    // The reply's one payload field. PM forwards it to VM as the exec'd
    // process's heap origin (`VM_EXEC`); nothing in the kernel reads it back.
    //
    // Written after the trace rather than before it so the point-of-no-return
    // sequence above stays one uninterrupted block — and it must be written on
    // *every* success, not only on a traced one, which is exactly the kind of
    // thing a sampled trace hides.
    write_u64(msg, EXEC_IMAGE_END_OFF, img.image_end);
    OK
}

/// Build the initial stack frame from the caller's argument block (spec P1).
///
/// `frame_buf` is the whole frame's buffer. [`execstack::plan_initial_stack`]
/// judges the counts and the length — all three straight from the payload,
/// untrusted — and says where in `frame_buf` the strings belong; the block is
/// copied from `old_ttbr0`, the target's still-live old address space, directly
/// to that spot (one copy, no second buffer); and
/// [`execstack::finish_initial_stack`] validates it where it lies and writes the
/// pointer vectors beneath it.
///
/// The plan comes first, so an over-long block is refused **unread** and the
/// copy below is never asked for more than `PM_EXEC_ARGS_MAX` bytes.
///
/// Errors are the errno to answer: `EINVAL` / `E2BIG` from the two `execstack`
/// steps ([`execstack::FrameError::errno`]), and `EFAULT` for a block outside
/// the user range or — `copy_from_user_as`'s own answer, relayed verbatim — not
/// mapped. The copy does not demand-fault, so a block in a page VM has not
/// backed yet is `EFAULT` too; musl builds its block on the stack it is running
/// on. Nothing here allocates or touches the target: the caller owns the fresh
/// image's teardown.
#[allow(clippy::too_many_arguments)]
fn frame_from_block(
    frame_buf: &mut [u8],
    stack_top: u64,
    auxv: &[(u64, u64)],
    old_ttbr0: u64,
    args_addr: u64,
    args_len: u64,
    argc: i32,
    envc: i32,
) -> Result<execstack::InitialStack, i32> {
    let layout =
        execstack::plan_initial_stack(frame_buf.len(), stack_top, args_len, argc, envc, auxv.len())
            .map_err(execstack::FrameError::errno)?;

    // The cheap range gate in front of the page walk (`uaccess`'s convention):
    // a null, wrapping or kernel-half address never reaches it.
    if !user_range_ok(args_addr, args_len) {
        return Err(EFAULT);
    }
    let dst = layout
        .strings()
        .and_then(|r| frame_buf.get_mut(r))
        .ok_or(execstack::FrameError::Caller.errno())?;
    crate::mm::uaccess::copy_from_user_as(old_ttbr0, args_addr, dst)?;

    execstack::finish_initial_stack(frame_buf, &layout, auxv).map_err(execstack::FrameError::errno)
}

/// Work out where the image's bytes are, and hand back what the trace needs to
/// say about it.
///
/// Returns `(source, granter_endpoint, length)`. For the name form the granter is
/// [`NONE`] and the length is the module's, so the trace's two trailing fields
/// stay meaningful in both — a `granter=0 len=0` would read as a broken grant
/// rather than as "there was no grant".
///
/// Both arms are total and allocate nothing: a failure here is a failure with the
/// target still cleanly on its old image, which is the invariant every check
/// before the point of no return exists to preserve.
fn resolve_source<'a>(
    proc_table: &[Proc; N_PROC_SLOTS],
    priv_table: &[Priv; NR_SYS_PROCS],
    caller_idx: usize,
    src: i32,
    name: &str,
    msg: &Message,
) -> Result<(ElfSource<'a>, Endpoint, usize), i32> {
    if src == EXEC_SRC_NAME {
        let elf = crate::boot_image::BootImage::get()
            .module_by_name(name)
            .ok_or(ENOENT)?;
        return Ok((ElfSource::Bytes(elf), NONE, elf.len()));
    }

    // The grant form. `MAX_IMAGE_BYTES` bounds the length *before* the grant is
    // even looked at, so a caller cannot ask the validator to reason about a
    // ~16 EiB range; zero is refused outright, since an empty image can only fail
    // the header read a few lines later with a less useful errno.
    let granter_e: Endpoint = read_i32(msg, EXEC_GRANTER_OFF);
    let gid = read_i32(msg, EXEC_GRANT_OFF);
    let len = read_u64(msg, EXEC_LEN_OFF);
    if len == 0 || len > MAX_IMAGE_BYTES as u64 {
        return Err(EINVAL);
    }

    // The shared validator, with nothing added: offset 0 (the granted buffer
    // holds the image from its start — the BDEV/FS bands' no-grant-offset rule)
    // and `CPF_READ`, because the kernel only ever reads an image. A magic grant
    // resolves to `who_from` here exactly as it would for `SYS_SAFECOPY`, which
    // is why nothing about "the granter is not the owner" needs saying twice.
    let (owner_ttbr0, va) = super::do_safecopy::verify_grant(
        proc_table, priv_table, caller_idx, granter_e, gid, 0, len, CPF_READ,
    )?;

    Ok((
        ElfSource::UserGrant {
            ttbr0_pa: owner_ttbr0,
            va,
            len: len as usize,
        },
        granter_e,
        len as usize,
    ))
}

#[inline]
fn read_i32(msg: &Message, off: usize) -> i32 {
    i32::from_ne_bytes(
        msg.payload[off..off + 4]
            .try_into()
            .expect("payload in range"),
    )
}

#[inline]
fn read_u64(msg: &Message, off: usize) -> u64 {
    u64::from_ne_bytes(
        msg.payload[off..off + 8]
            .try_into()
            .expect("payload in range"),
    )
}

/// Write a native-endian `u64` into the message payload at `off`.
///
/// Mirrors [`read_u64`]'s convention. The caller is responsible for `off + 8 <=
/// 96`; every call site uses a `const` offset that `callnr.rs` const-asserts.
#[inline]
fn write_u64(msg: &mut Message, off: usize, v: u64) {
    msg.payload[off..off + 8].copy_from_slice(&v.to_ne_bytes());
}

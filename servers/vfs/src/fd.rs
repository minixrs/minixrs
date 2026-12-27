// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The per-process descriptor rows (slice 5.4, mutable since 5.8, references to
//! shared open files since 7.1).
//!
//! VFS's whole job is turning a small integer into a thing that can be read from
//! or written to. This module is that mapping and nothing else: pure, total, and
//! host-tested, with the IPC glue in `main.rs` — the `servers/ds` `registry.rs` /
//! `main.rs` split.
//!
//! ## A descriptor is a reference, not an open file
//!
//! Each process has a row of [`NR_FDS`] descriptors, and a descriptor is either
//! empty or a [`Desc`]: **the index of a filp** — an entry of `filp.rs`'s
//! open-file table — and a close-on-exec flag. The object, the offset and the
//! access mode live in the filp, so every descriptor that names one filp shares
//! them, and the filp counts how many do. Closing a descriptor drops one
//! reference; the filp is freed when the last one goes.
//!
//! Until slice 7.1 a descriptor *was* its open file — it carried its own inode
//! and position — so no two could share an offset and nothing counted
//! references. [`dup_in`], [`dup_from_in`] and [`fork_in`] are what the change
//! is for: each hands out another reference to a filp that already exists.
//!
//! ## Every row starts with the same three descriptors
//!
//! Descriptors 0, 1 and 2 of every row reference **one** console filp — TTY's
//! `CDEV_MINOR_CONSOLE`, opened read-write — counted like any other filp, so
//! its count starts at three per row. That is what lets a process the kernel
//! loaded at boot write a banner before a filesystem exists, without asking for
//! anything. Nothing about them is special afterwards: they can be closed,
//! duplicated over and handed out again.
//!
//! ## Allocation is lowest-free, from 0
//!
//! [`open_in`], [`dup_in`] and [`dup_from_in`] take the lowest free descriptor
//! — POSIX's rule, and the one thing about `open` a client can observe without
//! reading the file. The scan starts at 0, not above the standard three: a
//! shell redirects by exactly `close(1); open(…)`, and that only works if the
//! `open` lands on 1.
//!
//! ## The storage is interior-mutable, and that is the hazard
//!
//! Until slice 5.8 nothing mutated, so the table was an ordinary immutable
//! `static` and this crate carried no `unsafe` at all. `open`/`close` changed
//! that. The filps and the rows are **one** [`Table`] in one `UnsafeCell` +
//! `unsafe impl Sync` newtype — the shape `servers/vm/src/region.rs` and
//! `servers/ds/src/registry.rs` use — under the same single-mutator invariant
//! (VFS is one EL0 thread running a straight-line receive loop, with no
//! interrupt handlers of its own). One static rather than one per module,
//! because every operation that changes a row changes a count: two statics
//! would be two borrows to keep from overlapping for nothing gained.
//!
//! **The rule that comes with it: never hold a borrow of the table across a
//! SENDREC.** A handler resolves a descriptor, sends a request to MFS or to a
//! character driver — which blocks, and during which nothing else touches the
//! table, but the borrow would still be live across a call that can reach
//! `open_in`/`close_in` in a later refactor — and then updates the offset.
//! [`Open`] is `Copy` precisely so that is easy to obey: [`resolve`] hands back
//! the filp's index, object, offset and access mode *by value*, the borrow dies
//! inside the call, and the handler writes the new offset back by filp index
//! afterwards ([`advance`]). The filp cannot have been freed and reallocated in
//! between: VFS is one thread and the caller, which holds the reference, is
//! blocked in its SENDREC.
//!
//! This is not a theoretical concern. docs/conventions/kernel.md records
//! aliasing-through-an-`UnsafeCell`-newtype as a class of bug this repo has *shipped* (slice 5.3's
//! `free_frame` / `is_usable_pa`), caught in review rather than by a test. The
//! pure `*_in` helpers below all take the table as a borrow, which is what
//! keeps every decision testable without touching the static at all.
//!
//! **The same rule binds the tests, where it is not even single-threaded.**
//! libtest runs `#[test]` functions on several threads at once, so two tests that
//! both name the static really can hold `&` and `&mut` to it simultaneously —
//! aliasing UB under a `cargo test` that no assertion would notice. Exactly one
//! test below therefore names it ([`tests::the_live_table_round_trips_through_its_wrappers`],
//! which exists to cover the `unsafe` wrappers); everything else runs against
//! a local [`Table`], `servers/vm/src/region.rs`'s arrangement.
//!
//! ## Exit, fork and exec are all served; PM sends only the first
//!
//! **Exit.** Proc numbers are recycled, so a descriptor would outlive the
//! process that opened it. PM therefore sends [`VFS_PM_EXIT`] on every exit path
//! (`PM_EXIT` and the signal/kill path), and [`exit`] **empties** the dead
//! process's row — every descriptor closed, the standard three included — and
//! reports how many filps lost their last reference.
//!
//! **Fork.** [`fork_in`] replaces a child's row with a copy of its parent's,
//! one more reference per descriptor. VFS serves it: [`VFS_PM_FORK`] reaches
//! [`pm_fork`], which also drops a read parked in the child's slot — after
//! the request has been judged, so a refusal changes nothing
//! ([`pm_fork_in`]). **PM does not send the request yet.** Until it does, a
//! forked child has whatever row its proc number starts with, not its
//! parent's descriptors.
//!
//! That gap is why [`restore_default`] exists, and it is **temporary**. With
//! exits emptying rows and no fork filling them, the second process to occupy a
//! proc number would be born with no console at all. So `do_pm_exit` empties
//! the row and then puts the standard three back, which is what a recycled row
//! looked like before slice 7.1. It goes in the commit in which PM starts
//! sending `VFS_PM_FORK`: from then on a forked child's row is its parent's,
//! and an emptied row stays empty until the fork that fills it.
//!
//! **Exec.** [`exec_in`] closes a row's close-on-exec descriptors, and VFS
//! serves it as [`VFS_PM_EXEC`]. **PM does not send that yet either**, so a
//! descriptor marked close-on-exec — by `O_CLOEXEC` at open, by `VFS_DUP`'s
//! flags or by `F_SETFD` — is still open in the new image for now.
//! `VFS_EXEC_STAGE` resolves a binary by path, not through a descriptor.
//!
//! ## A process's own row: `dup` and `fcntl`
//!
//! [`dup_in`] is `VFS_DUP` whole and [`fcntl_in`] is `VFS_FCNTL` whole: each
//! holds every refusal of its request and the order they come in, so the
//! handler in `main.rs` is a parse, one call and a reply, and the precedence
//! is tested here against a borrowed table with two faults at once.
//!
//! [`VFS_PM_EXIT`]: minixrs_kernel_shared::callnr::VFS_PM_EXIT
//! [`VFS_PM_FORK`]: minixrs_kernel_shared::callnr::VFS_PM_FORK
//! [`VFS_PM_EXEC`]: minixrs_kernel_shared::callnr::VFS_PM_EXEC

use minixrs_kernel_shared::callnr::CDEV_MINOR_CONSOLE;
use minixrs_kernel_shared::com::NR_SERVED_PROCS;
use minixrs_kernel_shared::error::{EBADF, EINVAL, EMFILE, ENFILE, OK};
use minixrs_kernel_shared::fcntl::{
    F_DUPFD, F_DUPFD_CLOEXEC, F_GETFD, F_GETFL, F_SETFD, FD_CLOEXEC, O_CLOEXEC, O_RDWR,
};

use core::cell::UnsafeCell;

use crate::filp::{self, CharDriver, Filp, NR_FILPS, Object};
use crate::park::ParkTable;

/// Descriptors per process.
///
/// 16 since slice 7.1 (it was 8): three are pre-opened, and a shell that
/// redirects and pipes needs more than five beside them. A full row is
/// `EMFILE`.
///
/// VFS-local, deliberately **not** part of the ABI: a client learns a descriptor
/// is bad from `EBADF` and that the row is full from `EMFILE`, never from
/// arithmetic on a published constant.
pub const NR_FDS: usize = 16;

/// One open descriptor: a reference to a filp, and the one flag that belongs to
/// the descriptor rather than to the open file.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Desc {
    /// Index of the filp this descriptor references. It holds one of that
    /// filp's `count`.
    pub filp: usize,
    /// Close-on-exec. Per descriptor, as POSIX has it: two descriptors on one
    /// filp may differ.
    pub cloexec: bool,
}

/// One process's descriptors, indexed by descriptor number. `None` is not open.
pub type FdRow = [Option<Desc>; NR_FDS];

/// How many descriptors every row starts with: stdin, stdout, stderr.
const DEFAULT_FDS: usize = 3;

/// The filp those descriptors reference in a table nobody has touched yet.
const CONSOLE_FILP: usize = 0;

/// What the standard descriptors are open on: TTY's console.
const CONSOLE: Object = Object::CharDev {
    dev: CharDriver::Tty,
    minor: CDEV_MINOR_CONSOLE,
};

/// [`dup_in`]'s "no target": take the lowest free descriptor. `VFS_DUP`'s wire
/// value for plain `dup`.
pub const DUP_LOWEST: i32 = -1;

/// Rows in the table — one per process, indexed by **kernel proc number**.
///
/// Sized from [`NR_SERVED_PROCS`], the single shared ceiling PM's `mproc`, VM's
/// `ClientRegions`, and SCHED's policy table all derive from, so a process that
/// exists to one server is addressable in all of them. Never reintroduce an
/// independent capacity literal here: the guard below is what makes an
/// under-sized edit a compile error rather than a runtime `EBADF` that only the
/// highest-numbered processes ever see. Same shape as VM's `MAX_CLIENTS`.
const NR_FD_ROWS: usize = NR_SERVED_PROCS;

const _: () = assert!(NR_FD_ROWS >= NR_SERVED_PROCS);
const _: () = assert!(NR_FDS > DEFAULT_FDS);
// A descriptor number is an `i32` on the wire.
const _: () = assert!(NR_FDS <= i32::MAX as usize);
// The console filp exists, and its starting count fits.
const _: () = assert!(CONSOLE_FILP < NR_FILPS);
const _: () = assert!(DEFAULT_FDS * NR_FD_ROWS <= u32::MAX as usize);

/// The open-file table and every process's row over it.
///
/// One value, so that the two halves of "a descriptor references a filp, and
/// the filp counts it" are never borrowed apart.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Table {
    filps: [Filp; NR_FILPS],
    rows: [FdRow; NR_FD_ROWS],
}

impl Table {
    /// The table at boot: every row's 0, 1 and 2 on one console filp, whose
    /// count is therefore three per row — computed, so it follows
    /// `NR_SERVED_PROCS` — and nothing else open.
    pub const fn new() -> Self {
        let mut filps = [Filp::FREE; NR_FILPS];
        filps[CONSOLE_FILP] = Filp {
            object: CONSOLE,
            pos: 0,
            flags: O_RDWR,
            // Guarded above: it fits.
            count: (DEFAULT_FDS * NR_FD_ROWS) as u32,
        };
        let mut row: FdRow = [None; NR_FDS];
        let mut fd = 0;
        while fd < DEFAULT_FDS {
            row[fd] = Some(Desc {
                filp: CONSOLE_FILP,
                cloexec: false,
            });
            fd += 1;
        }
        Table {
            filps,
            rows: [row; NR_FD_ROWS],
        }
    }
}

/// `UnsafeCell`-wrapped static table. See the module note for the single-mutator
/// invariant and the borrow rule that comes with it.
#[repr(transparent)]
struct Live(UnsafeCell<Table>);

// SAFETY: VFS is a single EL0 thread running a straight-line receive loop with no
// interrupt handlers of its own, so there is never a second accessor. Every path
// to the table goes through the wrappers below, each of which takes its borrow
// and releases it within one call. Under `cargo test` "single thread" is not
// free: libtest is multi-threaded, so the invariant is upheld there by exactly
// one test naming the static — see the module note.
unsafe impl Sync for Live {}

static TABLE: Live = Live(UnsafeCell::new(Table::new()));

/// What a descriptor resolves to: its filp's index and a **copy** of what a
/// handler needs from it, so nothing is borrowed across the SENDREC that
/// follows.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Open {
    /// The filp's index — what [`advance`] takes to write an offset back.
    pub filp: usize,
    /// What is open.
    pub object: Object,
    /// The offset at the moment of the resolve.
    pub pos: u64,
    /// The access mode: `O_RDONLY`, `O_WRONLY` or `O_RDWR`.
    pub flags: i32,
}

/// The row index for a proc number, or `None` if VFS keeps no row for it: one
/// beyond `NR_SERVED_PROCS`, or the negative number of a kernel task.
fn slot_of(proc_nr: i32) -> Option<usize> {
    usize::try_from(proc_nr)
        .ok()
        .filter(|&slot| slot < NR_FD_ROWS)
}

/// The open descriptor at `(proc_nr, fd)` as `(row, index, descriptor)`, or
/// `EBADF` for every way of naming nothing.
fn desc_in(t: &Table, proc_nr: i32, fd: i32) -> Result<(usize, usize, Desc), i32> {
    let slot = slot_of(proc_nr).ok_or(EBADF)?;
    let idx = usize::try_from(fd).map_err(|_| EBADF)?;
    let desc = t
        .rows
        .get(slot)
        .and_then(|row| row.get(idx))
        .copied()
        .flatten()
        .ok_or(EBADF)?;
    Ok((slot, idx, desc))
}

/// The lowest free descriptor of `row` at or above `from`.
fn lowest_free(row: &FdRow, from: usize) -> Option<usize> {
    row.iter()
        .enumerate()
        .skip(from)
        .find(|(_, cell)| cell.is_none())
        .map(|(idx, _)| idx)
}

/// Write `desc` into a row. The caller has already counted the reference it
/// stands for; an out-of-range position (none is reachable) writes nothing.
fn install(t: &mut Table, slot: usize, idx: usize, desc: Desc) {
    if let Some(cell) = t.rows.get_mut(slot).and_then(|row| row.get_mut(idx)) {
        *cell = Some(desc);
    }
}

/// Empty one descriptor and drop the reference it held. `None` if it was not
/// open; otherwise whether that freed the filp.
///
/// **The one place a descriptor stops existing**, so the one place a count
/// goes down: `close`, a `dup` over an open target, the exec sweep, a fork into
/// a row that is not empty, and exit all come through here.
fn take(t: &mut Table, slot: usize, idx: usize) -> Option<bool> {
    let desc = t.rows.get_mut(slot)?.get_mut(idx)?.take()?;
    Some(filp::release_in(&mut t.filps, desc.filp))
}

/// Close every descriptor in row `slot`. Returns how many filps that freed.
fn empty_row(t: &mut Table, slot: usize) -> usize {
    let mut freed = 0usize;
    for idx in 0..NR_FDS {
        if take(t, slot, idx) == Some(true) {
            freed = freed.saturating_add(1);
        }
    }
    freed
}

/// Resolve `(proc_nr, fd)` against a borrowed table.
///
/// `EBADF` for every way of naming nothing: a negative descriptor, one past the
/// end of the row, a descriptor that is not open, and a proc number outside the
/// table. The last of those is the interesting one — it is how a message from a
/// process VFS has no row for (a proc number beyond `NR_SERVED_PROCS`, or the
/// negative number of a kernel task) fails closed rather than indexing wild.
pub fn resolve_in(t: &Table, proc_nr: i32, fd: i32) -> Result<Open, i32> {
    let (_, _, desc) = desc_in(t, proc_nr, fd)?;
    // A descriptor always names a filp in use — that is the invariant the
    // host tests check after every operation — so this cannot miss. If it ever
    // did, the descriptor names nothing, and `EBADF` is what that is called.
    let f = filp::get_in(&t.filps, desc.filp).ok_or(EBADF)?;
    Ok(Open {
        filp: desc.filp,
        object: f.object,
        pos: f.pos,
        flags: f.flags,
    })
}

/// Open `object` for `proc_nr`: a new filp with access mode `flags`, referenced
/// by the **lowest free descriptor** of its row, whose close-on-exec flag is
/// `cloexec`. Returns the descriptor.
///
/// Lowest-free is POSIX's rule, and it is why the search must run *upwards* — a
/// `.rposition()` would hand out `NR_FDS - 1` first, pass every "did I get a
/// descriptor" check, and silently break the contract. It starts at 0: see the
/// module note.
///
/// `EBADF` for a proc number outside the table, `EMFILE` when the row is full,
/// `ENFILE` when the row has room and the filp table has none — in that order,
/// so a process at its own limit hears about its own limit. Nothing changes on
/// a refusal: no descriptor is taken and no filp is left allocated.
pub fn open_in(
    t: &mut Table,
    proc_nr: i32,
    object: Object,
    flags: i32,
    cloexec: bool,
) -> Result<i32, i32> {
    // Both halves are found before either is taken, so a refusal leaves
    // nothing behind: `vacancy_in` only looks.
    let (slot, idx, fd) = vacancy_in(t, proc_nr)?;
    let filp = filp::alloc_in(&mut t.filps, object, flags)?;
    install(t, slot, idx, Desc { filp, cloexec });
    Ok(fd)
}

/// Where an open by `proc_nr` would land, as `(row, index, descriptor)` — or
/// the errno [`open_in`] answers when it has nowhere to: `EBADF` for a proc
/// number outside the table, `EMFILE` for a full row, `ENFILE` for a row with
/// room and a filp table with none, in that order.
///
/// **The one judge of "is there room"**: [`open_in`] takes what this finds and
/// [`room_in`] reports it, so the two cannot disagree.
fn vacancy_in(t: &Table, proc_nr: i32) -> Result<(usize, usize, i32), i32> {
    let slot = slot_of(proc_nr).ok_or(EBADF)?;
    let idx = lowest_free(t.rows.get(slot).ok_or(EBADF)?, 0).ok_or(EMFILE)?;
    let fd = i32::try_from(idx).map_err(|_| EMFILE)?;
    if !t.filps.iter().any(Filp::is_free) {
        return Err(ENFILE);
    }
    Ok((slot, idx, fd))
}

/// Whether an open by `proc_nr` would be given a descriptor and a filp:
/// `Ok(())`, or exactly the errno [`open_in`] would answer. Changes nothing.
///
/// **This is what keeps `open(O_CREAT)` from creating a file it then refuses
/// to open.** `do_open` asks here before it sends `FS_CREATE`, so a full row
/// (`EMFILE`) or a full open-file table (`ENFILE`) is answered with nothing on
/// the disk. An answer of `Ok` still holds when the descriptor is installed a
/// few SENDRECs later, for the reason a filp cannot be freed under a transfer
/// (the module note): VFS is one thread, it serves no other request while it
/// waits on MFS, and the caller — the only process that can change its own
/// row — is blocked in this very `open`. Nothing is reserved, so there is
/// nothing to hand back on the failures in between.
pub fn room_in(t: &Table, proc_nr: i32) -> Result<(), i32> {
    vacancy_in(t, proc_nr).map(|_| ())
}

/// Close `fd` in `proc_nr`'s row: the descriptor becomes free and its filp
/// loses one reference, which frees the filp if it was the last.
///
/// `EBADF` for a descriptor that was not open — closing twice is an error, not a
/// no-op, which is what makes the `fs.fd` boot probe's re-open meaningful.
pub fn close_in(t: &mut Table, proc_nr: i32, fd: i32) -> Result<(), i32> {
    let (slot, idx, _) = desc_in(t, proc_nr, fd)?;
    take(t, slot, idx);
    Ok(())
}

/// Advance the offset of the filp at index `filp` by `n` bytes — the write-back
/// after a transfer. See [`filp::advance_in`], which this is.
pub fn advance_in(t: &mut Table, filp: usize, n: u64) {
    filp::advance_in(&mut t.filps, filp, n)
}

/// Reposition the open file behind `(proc_nr, fd)` (`lseek`), returning the new
/// offset. `EBADF` for a descriptor that is not open; everything else is
/// [`filp::seek_in`]'s answer. The offset is the **filp's**, so every
/// descriptor that references it moves.
pub fn seek_in(t: &mut Table, proc_nr: i32, fd: i32, whence: i32, offset: i64) -> Result<u64, i32> {
    let (_, _, desc) = desc_in(t, proc_nr, fd)?;
    filp::seek_in(&mut t.filps, desc.filp, whence, offset)
}

/// Duplicate `fd` — `dup`, `dup2` and `dup3` (decision X5). Returns the new
/// descriptor, which references **the same filp** as `fd` (one more count) and
/// whose close-on-exec flag is the request's, never the old descriptor's.
///
/// `newfd` is the target, or [`DUP_LOWEST`] for the lowest free descriptor. An
/// open target is closed first, silently. `flags` is `0` or `O_CLOEXEC`.
///
/// The refusals, first fault wins:
///
/// 1. `EINVAL` — a bit of `flags` other than `O_CLOEXEC`;
/// 2. `EBADF` — `fd` is not open (or `proc_nr` has no row);
/// 3. `EBADF` — the target is outside `0..NR_FDS` (and is not [`DUP_LOWEST`]);
/// 4. `EINVAL` — the target is `fd` itself, `dup3`'s rule;
/// 5. `EMFILE` — no target was named and the row is full.
///
/// Nothing changes on a refusal.
pub fn dup_in(t: &mut Table, proc_nr: i32, fd: i32, newfd: i32, flags: i32) -> Result<i32, i32> {
    if flags & !O_CLOEXEC != 0 {
        return Err(EINVAL);
    }
    let (slot, src, desc) = desc_in(t, proc_nr, fd)?;
    let target = if newfd == DUP_LOWEST {
        lowest_free(t.rows.get(slot).ok_or(EBADF)?, 0).ok_or(EMFILE)?
    } else {
        let target = usize::try_from(newfd)
            .ok()
            .filter(|&target| target < NR_FDS)
            .ok_or(EBADF)?;
        if target == src {
            return Err(EINVAL);
        }
        target
    };
    let new = i32::try_from(target).map_err(|_| EBADF)?;
    // Every refusal is behind us. The new reference is counted BEFORE the
    // target's old one is dropped: if both name the same filp, the count never
    // dips on the way.
    filp::hold_in(&mut t.filps, desc.filp)?;
    take(t, slot, target);
    install(
        t,
        slot,
        target,
        Desc {
            filp: desc.filp,
            cloexec: flags & O_CLOEXEC != 0,
        },
    );
    Ok(new)
}

/// Duplicate `fd` onto the lowest free descriptor **at or above** `floor` —
/// `F_DUPFD` and `F_DUPFD_CLOEXEC` (decision X6). `cloexec` is the new
/// descriptor's flag.
///
/// `floor` is the request's 64-bit argument, unnarrowed, so the range check is
/// made here on the value the client sent. The refusals, first fault wins:
/// `EBADF` — `fd` is not open; `EINVAL` — `floor` is outside `0..NR_FDS`;
/// `EMFILE` — nothing at or above `floor` is free, whatever is free below it.
/// Nothing changes on a refusal.
pub fn dup_from_in(
    t: &mut Table,
    proc_nr: i32,
    fd: i32,
    floor: u64,
    cloexec: bool,
) -> Result<i32, i32> {
    let (slot, _, desc) = desc_in(t, proc_nr, fd)?;
    let floor = usize::try_from(floor)
        .ok()
        .filter(|&floor| floor < NR_FDS)
        .ok_or(EINVAL)?;
    let target = lowest_free(t.rows.get(slot).ok_or(EBADF)?, floor).ok_or(EMFILE)?;
    let new = i32::try_from(target).map_err(|_| EMFILE)?;
    filp::hold_in(&mut t.filps, desc.filp)?;
    install(
        t,
        slot,
        target,
        Desc {
            filp: desc.filp,
            cloexec,
        },
    );
    Ok(new)
}

/// The descriptor's flags, as `F_GETFD` reports them: `FD_CLOEXEC` or 0.
/// `EBADF` for a descriptor that is not open.
pub fn get_cloexec_in(t: &Table, proc_nr: i32, fd: i32) -> Result<i32, i32> {
    let (_, _, desc) = desc_in(t, proc_nr, fd)?;
    Ok(if desc.cloexec { FD_CLOEXEC } else { 0 })
}

/// Set the descriptor's flags from `arg`, as `F_SETFD` does: `FD_CLOEXEC` set
/// or clear. `EBADF` for a descriptor that is not open, **then** `EINVAL` for
/// any other bit in `arg` — the descriptor is judged before the argument.
/// Nothing changes on a refusal, and no count moves either way: the flag is the
/// descriptor's, not the filp's.
pub fn set_cloexec_in(t: &mut Table, proc_nr: i32, fd: i32, arg: u64) -> Result<(), i32> {
    let (slot, idx, desc) = desc_in(t, proc_nr, fd)?;
    // `FD_CLOEXEC` is 1, so the widening cast is exact.
    let known = FD_CLOEXEC as u64;
    if arg & !known != 0 {
        return Err(EINVAL);
    }
    install(
        t,
        slot,
        idx,
        Desc {
            filp: desc.filp,
            cloexec: arg & known != 0,
        },
    );
    Ok(())
}

/// The access mode of the open file behind the descriptor, as `F_GETFL`
/// reports it. `EBADF` for a descriptor that is not open.
pub fn get_mode_in(t: &Table, proc_nr: i32, fd: i32) -> Result<i32, i32> {
    resolve_in(t, proc_nr, fd).map(|open| open.flags)
}

/// Serve one `fcntl(fd, cmd, arg)` (`VFS_FCNTL`, decision X6). Returns the
/// command's result, which is never negative:
///
/// * `F_DUPFD`, `F_DUPFD_CLOEXEC` — [`dup_from_in`]: the new descriptor;
/// * `F_GETFD` — [`get_cloexec_in`]: `FD_CLOEXEC` or 0;
/// * `F_SETFD` — [`set_cloexec_in`]: `OK`;
/// * `F_GETFL` — [`get_mode_in`]: the access mode.
///
/// Every other command is `EINVAL`, `F_SETFL` included — there is no status
/// flag yet that it could change. `EINVAL` and not `ENOSYS`: VFS knows the
/// request, and it is the command it declines.
///
/// **The descriptor is judged before the command.** `EBADF` for one that is
/// not open comes first, so an unknown command on a closed descriptor is
/// `EBADF` — which is why the lookup below stands in front of the `match`
/// instead of being left to each arm's helper: the arm for an unknown command
/// has no helper to leave it to. Each helper looks the descriptor up again
/// for itself; that second answer cannot differ from the first, and keeping
/// it is what lets each stay a complete function on its own.
///
/// Nothing changes on a refusal.
pub fn fcntl_in(t: &mut Table, proc_nr: i32, fd: i32, cmd: i32, arg: u64) -> Result<i32, i32> {
    desc_in(t, proc_nr, fd)?;
    match cmd {
        F_DUPFD => dup_from_in(t, proc_nr, fd, arg, false),
        F_DUPFD_CLOEXEC => dup_from_in(t, proc_nr, fd, arg, true),
        F_GETFD => get_cloexec_in(t, proc_nr, fd),
        F_SETFD => set_cloexec_in(t, proc_nr, fd, arg).map(|()| OK),
        F_GETFL => get_mode_in(t, proc_nr, fd),
        _ => Err(EINVAL),
    }
}

/// The rows a fork copies between, as `(parent's, child's)` — or `EINVAL` if
/// either proc number has no row, or if they are the same process.
///
/// **The whole of what can refuse a fork**, and it reads no table: the answer
/// depends on the two numbers alone. [`fork_in`] and [`pm_fork_in`] both ask
/// here, so "is this fork refused" has one answer however it is reached.
fn fork_slots(parent: i32, child: i32) -> Result<(usize, usize), i32> {
    let (Some(from), Some(to)) = (slot_of(parent), slot_of(child)) else {
        return Err(EINVAL);
    };
    if from == to {
        return Err(EINVAL);
    }
    Ok((from, to))
}

/// Give `child` its `parent`'s descriptors (`VFS_PM_FORK`, decision X7).
///
/// Whatever the child's row holds is closed first — the boot default, or a
/// previous occupant's leftovers if an exit never arrived — and then the
/// parent's row is copied into it, descriptor for descriptor with each one's
/// close-on-exec flag, and every filp copied gains one reference. Parent and
/// child then share each open file, offset included.
///
/// Returns how many filps the close of the child's old row freed.
///
/// `EINVAL` if either proc number has no row, or if they are the same —
/// **and nothing changes on a refusal**.
pub fn fork_in(t: &mut Table, parent: i32, child: i32) -> Result<usize, i32> {
    // Both rows are established, and told apart, before anything is touched:
    // a refusal must leave the child's row as it found it.
    let (from, to) = fork_slots(parent, child)?;
    let Some(parent_row) = t.rows.get(from).copied() else {
        return Err(EINVAL);
    };
    let freed = empty_row(t, to);
    for (fd, cell) in parent_row.iter().enumerate() {
        let Some(desc) = cell else { continue };
        // One more reference per descriptor copied. It cannot be refused: the
        // parent holds this filp, and there are far fewer descriptors than a
        // `u32` counts. If it ever were, the child simply does not get that
        // descriptor — never a descriptor without its count.
        if filp::hold_in(&mut t.filps, desc.filp).is_ok() {
            install(t, to, fd, *desc);
        }
    }
    Ok(freed)
}

/// The whole of `VFS_PM_FORK` (decision X7): drop any read parked in the
/// child's slot, then [`fork_in`]. Returns what `fork_in` returns.
///
/// **The parked read goes first**, for `do_pm_exit`'s reason. An entry in the
/// child's slot belongs to a previous occupant whose exit never reached VFS;
/// left there, the next retry walk would resolve its descriptor against the
/// row this fork is about to fill — a dead process's read, served from the new
/// child's descriptors. Freed before the row is replaced, so there is no
/// moment at which a parked entry points at a row that is already somebody
/// else's.
///
/// **But not before the refusal.** "Nothing changes on a refusal" covers the
/// park table as much as the rows, so [`fork_slots`] is asked first: a request
/// `fork_in` would refuse returns its `EINVAL` here with the entry still
/// parked. Nothing can refuse after that — `fork_in` asks the same function
/// the same question — so the free is never followed by a failure.
///
/// The park table is a `main`-frame value, not part of [`Table`], which is why
/// it arrives as a second borrow; see `park.rs` for why it is not a static.
pub fn pm_fork_in(
    t: &mut Table,
    parked: &mut ParkTable,
    parent: i32,
    child: i32,
) -> Result<usize, i32> {
    fork_slots(parent, child)?;
    parked.free(child);
    fork_in(t, parent, child)
}

/// Close every close-on-exec descriptor in `proc_nr`'s row (`VFS_PM_EXEC`,
/// decision X8), and leave every other descriptor exactly as it was. Returns
/// how many descriptors were closed.
///
/// `EINVAL` for a proc number with no row.
pub fn exec_in(t: &mut Table, proc_nr: i32) -> Result<usize, i32> {
    let slot = slot_of(proc_nr).ok_or(EINVAL)?;
    let row = t.rows.get(slot).copied().ok_or(EINVAL)?;
    let mut closed = 0usize;
    for (fd, cell) in row.iter().enumerate() {
        if cell.is_some_and(|desc| desc.cloexec) && take(t, slot, fd).is_some() {
            closed = closed.saturating_add(1);
        }
    }
    Ok(closed)
}

/// Empty `proc_nr`'s row — the process is gone — and return how many **filps**
/// that freed: open files this process held the last reference to.
///
/// Not how many descriptors it closed. Every process closes three inherited
/// descriptors when it exits, and that says nothing; a file whose final holder
/// never closed it is the thing worth a line in the log. An out-of-range
/// `proc_nr` is `0` and touches nothing: a stray `VFS_PM_EXIT` cannot corrupt a
/// neighbour's row.
pub fn exit_in(t: &mut Table, proc_nr: i32) -> usize {
    match slot_of(proc_nr) {
        Some(slot) => empty_row(t, slot),
        None => 0,
    }
}

/// Put the standard three descriptors back into `proc_nr`'s row: each of 0, 1
/// and 2 that is empty references the console filp again.
///
/// **Temporary — see the module note.** It exists only while exits empty rows
/// and no fork fills them, and it goes when PM sends `VFS_PM_FORK`.
///
/// It re-references the filp every row started on, and only that one: if entry
/// [`CONSOLE_FILP`] is no longer the read-write console (it cannot be freed
/// while any boot server's row stands, and none of those exits), the row is
/// left as it is rather than given a console made up on the spot. An
/// out-of-range `proc_nr` touches nothing.
pub fn restore_default_in(t: &mut Table, proc_nr: i32) {
    let Some(slot) = slot_of(proc_nr) else {
        return;
    };
    for fd in 0..DEFAULT_FDS {
        if t.rows
            .get(slot)
            .and_then(|row| row.get(fd))
            .copied()
            .flatten()
            .is_some()
        {
            continue;
        }
        let is_console = filp::get_in(&t.filps, CONSOLE_FILP)
            .is_some_and(|f| f.object == CONSOLE && f.flags == O_RDWR);
        if !is_console || filp::hold_in(&mut t.filps, CONSOLE_FILP).is_err() {
            return;
        }
        install(
            t,
            slot,
            fd,
            Desc {
                filp: CONSOLE_FILP,
                cloexec: false,
            },
        );
    }
}

/// Resolve `(proc_nr, fd)` against the live table.
pub fn resolve(proc_nr: i32, fd: i32) -> Result<Open, i32> {
    // SAFETY: single-mutator invariant (see the module note). The borrow is taken
    // and released entirely within this call, so it cannot be held across a
    // SENDREC — `Open` is `Copy`, so the value the caller keeps borrows nothing.
    resolve_in(unsafe { &*TABLE.0.get() }, proc_nr, fd)
}

/// Open `object` at the lowest free descriptor of the live table.
pub fn open(proc_nr: i32, object: Object, flags: i32, cloexec: bool) -> Result<i32, i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    open_in(
        unsafe { &mut *TABLE.0.get() },
        proc_nr,
        object,
        flags,
        cloexec,
    )
}

/// Whether an open by `proc_nr` would find room in the live table — asked
/// before a file is created for it. See [`room_in`].
pub fn room(proc_nr: i32) -> Result<(), i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    room_in(unsafe { &*TABLE.0.get() }, proc_nr)
}

/// Close `fd` in the live table.
pub fn close(proc_nr: i32, fd: i32) -> Result<(), i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    close_in(unsafe { &mut *TABLE.0.get() }, proc_nr, fd)
}

/// Advance a filp's offset in the live table.
pub fn advance(filp: usize, n: u64) {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    advance_in(unsafe { &mut *TABLE.0.get() }, filp, n)
}

/// Reposition a descriptor's open file in the live table.
pub fn seek(proc_nr: i32, fd: i32, whence: i32, offset: i64) -> Result<u64, i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    seek_in(unsafe { &mut *TABLE.0.get() }, proc_nr, fd, whence, offset)
}

/// Duplicate a descriptor in the live table (`VFS_DUP`).
pub fn dup(proc_nr: i32, fd: i32, newfd: i32, flags: i32) -> Result<i32, i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    dup_in(unsafe { &mut *TABLE.0.get() }, proc_nr, fd, newfd, flags)
}

/// Serve one `fcntl` against the live table (`VFS_FCNTL`).
pub fn fcntl(proc_nr: i32, fd: i32, cmd: i32, arg: u64) -> Result<i32, i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    fcntl_in(unsafe { &mut *TABLE.0.get() }, proc_nr, fd, cmd, arg)
}

/// Fork in the live table, unparking the child's slot first (`VFS_PM_FORK`).
///
/// `parked` is the receive loop's own table, borrowed for this call beside
/// the static: two different objects, so the two borrows cannot alias.
pub fn pm_fork(parked: &mut ParkTable, parent: i32, child: i32) -> Result<usize, i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    pm_fork_in(unsafe { &mut *TABLE.0.get() }, parked, parent, child)
}

/// Close a row's close-on-exec descriptors in the live table (`VFS_PM_EXEC`).
pub fn exec(proc_nr: i32) -> Result<usize, i32> {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    exec_in(unsafe { &mut *TABLE.0.get() }, proc_nr)
}

/// Empty a process's row in the live table.
pub fn exit(proc_nr: i32) -> usize {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    exit_in(unsafe { &mut *TABLE.0.get() }, proc_nr)
}

/// Put the standard descriptors back into a row of the live table. Temporary —
/// see [`restore_default_in`].
pub fn restore_default(proc_nr: i32) {
    // SAFETY: as `resolve` — one mutator, and the borrow does not escape.
    restore_default_in(unsafe { &mut *TABLE.0.get() }, proc_nr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::park::Parked;
    use minixrs_kernel_shared::endpoint::{Endpoint, ProcNr, make_endpoint};
    use minixrs_kernel_shared::error::ESPIPE;
    use minixrs_kernel_shared::fcntl::{O_RDONLY, O_WRONLY, SEEK_CUR, SEEK_END, SEEK_SET};

    /// The console filp's count in an untouched table: three per row.
    const CONSOLE_REFS: u32 = (DEFAULT_FDS * NR_FD_ROWS) as u32;

    /// Proc numbers no row exists for: above the ceiling, and the negative
    /// numbers kernel tasks carry.
    const NO_ROW: [i32; 6] = [
        NR_SERVED_PROCS as i32,
        NR_SERVED_PROCS as i32 + 1,
        -1,
        -2,
        i32::MIN,
        i32::MAX,
    ];

    /// A private table, built by the same `const fn` as the live static, so no
    /// test has to name that static to say something about it. Every test works
    /// on its own — libtest is multi-threaded, so sharing the static between a
    /// reader and a writer would be aliasing UB (see the module note).
    fn table() -> Table {
        Table::new()
    }

    /// **The invariant**, checked after every operation of the sequence tests:
    /// every open descriptor in every row names a filp that is in use, each
    /// filp's count is exactly the number of descriptors naming it, and a free
    /// filp is clean. A count one too high leaks the filp for the boot; one too
    /// low frees it under a holder, and the next `open` then hands that
    /// holder's descriptor somebody else's file.
    fn check(t: &Table) {
        let mut named = [0u32; NR_FILPS];
        for (proc_nr, row) in t.rows.iter().enumerate() {
            for (fd, cell) in row.iter().enumerate() {
                let Some(d) = cell else { continue };
                assert!(d.filp < NR_FILPS, "proc {proc_nr} fd {fd}: wild filp");
                assert!(
                    !t.filps[d.filp].is_free(),
                    "proc {proc_nr} fd {fd} names free filp {}",
                    d.filp
                );
                named[d.filp] += 1;
            }
        }
        for (idx, f) in t.filps.iter().enumerate() {
            assert_eq!(f.count, named[idx], "filp {idx}: count vs. references");
            if f.is_free() {
                assert_eq!(*f, Filp::FREE, "filp {idx}: free but not clean");
            }
        }
    }

    fn file(ino: u32) -> Object {
        Object::File { ino }
    }

    /// Open inode `ino` read-write, not close-on-exec, and check the table.
    fn open_file(t: &mut Table, proc_nr: i32, ino: u32) -> i32 {
        let fd = open_in(t, proc_nr, file(ino), O_RDWR, false).expect("a descriptor");
        check(t);
        fd
    }

    /// The filp index behind an open descriptor.
    fn filp_of(t: &Table, proc_nr: i32, fd: i32) -> usize {
        resolve_in(t, proc_nr, fd).expect("an open descriptor").filp
    }

    /// The reference count of the filp behind an open descriptor.
    fn count_of(t: &Table, proc_nr: i32, fd: i32) -> u32 {
        t.filps[filp_of(t, proc_nr, fd)].count
    }

    fn console_count(t: &Table) -> u32 {
        t.filps[CONSOLE_FILP].count
    }

    fn filps_in_use(t: &Table) -> usize {
        t.filps.iter().filter(|f| !f.is_free()).count()
    }

    // ----- the table at boot --------------------------------------------------

    #[test]
    fn every_row_starts_with_three_references_to_one_console_filp() {
        // The pre-open contract, across the whole proc-number range: init, a
        // boot server and the first process in a fork slot must all find fd 1
        // without anything having opened it — and all on ONE filp, counted.
        let t = table();
        for proc_nr in 0..NR_SERVED_PROCS as i32 {
            for fd in 0..DEFAULT_FDS as i32 {
                assert_eq!(
                    resolve_in(&t, proc_nr, fd),
                    Ok(Open {
                        filp: CONSOLE_FILP,
                        object: CONSOLE,
                        pos: 0,
                        flags: O_RDWR,
                    }),
                    "proc {proc_nr} fd {fd}"
                );
                assert_eq!(get_cloexec_in(&t, proc_nr, fd), Ok(0));
            }
            for fd in DEFAULT_FDS as i32..NR_FDS as i32 {
                assert_eq!(resolve_in(&t, proc_nr, fd), Err(EBADF), "{proc_nr}/{fd}");
            }
        }
        // Three per row, and that is a computed number, not a literal.
        assert_eq!(console_count(&t), CONSOLE_REFS);
        assert_eq!(CONSOLE_REFS as usize, 3 * NR_SERVED_PROCS);
        assert_eq!(filps_in_use(&t), 1, "nothing else is open");
        check(&t);
    }

    #[test]
    fn every_row_starts_identical_and_open_is_what_makes_them_diverge() {
        let mut t = table();
        assert_eq!(t.rows[0], t.rows[1]);
        assert_eq!(open_file(&mut t, 0, 5), 3);
        assert_ne!(
            t.rows[0], t.rows[1],
            "open must affect only the caller's row"
        );
        assert_eq!(t.rows[1], table().rows[1]);
    }

    // ----- resolve -------------------------------------------------------------

    #[test]
    fn a_descriptor_past_the_end_of_the_row_is_ebadf() {
        let t = table();
        for fd in [NR_FDS as i32, NR_FDS as i32 + 1, 64, i32::MAX] {
            assert_eq!(resolve_in(&t, 0, fd), Err(EBADF), "fd {fd}");
        }
    }

    #[test]
    fn a_negative_descriptor_is_ebadf() {
        // A client that passed through an errno by mistake, or a wrapped count.
        let t = table();
        for fd in [-1i32, -3, i32::MIN] {
            assert_eq!(resolve_in(&t, 0, fd), Err(EBADF), "fd {fd}");
        }
    }

    #[test]
    fn resolve_reads_the_callers_row_and_the_filp_behind_it() {
        let mut t = table();
        let fd = open_in(&mut t, 1, file(9), O_WRONLY, true).unwrap();
        assert_eq!(fd, 3);
        let open = resolve_in(&t, 1, fd).unwrap();
        assert_eq!(
            open,
            Open {
                filp: open.filp,
                object: file(9),
                pos: 0,
                flags: O_WRONLY,
            }
        );
        assert_ne!(open.filp, CONSOLE_FILP);
        // The same number in another row is not open.
        assert_eq!(resolve_in(&t, 0, fd), Err(EBADF));
        check(&t);
    }

    #[test]
    fn a_proc_number_outside_the_table_is_refused_by_every_entry_point() {
        // Neither may index the table, and neither may panic — every entry
        // point, not just `resolve`: a bad proc number reaching `open` or
        // `close` would otherwise index wild. Each answers its own errno and
        // nothing moves.
        for proc_nr in NO_ROW {
            let mut t = table();
            assert_eq!(resolve_in(&t, proc_nr, 1), Err(EBADF), "proc {proc_nr}");
            assert_eq!(
                open_in(&mut t, proc_nr, file(5), O_RDWR, false),
                Err(EBADF),
                "{proc_nr}"
            );
            assert_eq!(close_in(&mut t, proc_nr, 1), Err(EBADF), "{proc_nr}");
            assert_eq!(
                seek_in(&mut t, proc_nr, 1, SEEK_SET, 0),
                Err(EBADF),
                "{proc_nr}"
            );
            assert_eq!(
                dup_in(&mut t, proc_nr, 1, DUP_LOWEST, 0),
                Err(EBADF),
                "{proc_nr}"
            );
            assert_eq!(dup_in(&mut t, proc_nr, 1, 5, 0), Err(EBADF), "{proc_nr}");
            assert_eq!(
                dup_from_in(&mut t, proc_nr, 1, 0, false),
                Err(EBADF),
                "{proc_nr}"
            );
            assert_eq!(get_cloexec_in(&t, proc_nr, 1), Err(EBADF), "{proc_nr}");
            assert_eq!(
                set_cloexec_in(&mut t, proc_nr, 1, FD_CLOEXEC as u64),
                Err(EBADF),
                "{proc_nr}"
            );
            assert_eq!(get_mode_in(&t, proc_nr, 1), Err(EBADF), "{proc_nr}");
            assert_eq!(exec_in(&mut t, proc_nr), Err(EINVAL), "{proc_nr}");
            assert_eq!(exit_in(&mut t, proc_nr), 0, "{proc_nr}");
            restore_default_in(&mut t, proc_nr);
            assert_eq!(t, table(), "proc {proc_nr} changed something");
        }
    }

    // ----- open: lowest free, from 0 -------------------------------------------

    #[test]
    fn open_hands_out_the_lowest_free_descriptor() {
        // POSIX's rule, and the only thing about `open` a client can observe
        // without reading the file. A `.rposition()` scan would return 15 here
        // and pass every "did I get a descriptor" check.
        let mut t = table();
        assert_eq!(open_file(&mut t, 0, 5), 3);
        assert_eq!(open_file(&mut t, 0, 5), 4);
        assert_eq!(open_file(&mut t, 0, 5), 5);
    }

    #[test]
    fn a_closed_descriptor_is_reused_by_the_next_open() {
        // The round trip the `fs.fd` boot probe drives: open, open, close both,
        // re-open must land back on 3.
        let mut t = table();
        assert_eq!(open_file(&mut t, 0, 5), 3);
        assert_eq!(open_file(&mut t, 0, 5), 4);
        assert_eq!(close_in(&mut t, 0, 3), Ok(()));
        assert_eq!(close_in(&mut t, 0, 4), Ok(()));
        check(&t);
        assert_eq!(open_file(&mut t, 0, 5), 3);
        // ...and with 3 taken again, the next is 4 — so `close` really freed both
        // rather than leaving a hole the scan skipped.
        assert_eq!(open_file(&mut t, 0, 5), 4);
    }

    #[test]
    fn the_scan_starts_at_zero_so_a_closed_standard_descriptor_is_handed_out() {
        // Decision X6, and a shell's redirection exactly: `close(1); open(…)`
        // must land on 1. Until slice 7.1 the scan started at 3.
        let mut t = table();
        assert_eq!(close_in(&mut t, 0, 1), Ok(()));
        assert_eq!(console_count(&t), CONSOLE_REFS - 1);
        check(&t);
        assert_eq!(open_file(&mut t, 0, 5), 1, "stdout is the lowest free");
        assert_eq!(resolve_in(&t, 0, 1).unwrap().object, file(5));
        // 0 and 2 are still the console, and the next open is back above them.
        assert_eq!(resolve_in(&t, 0, 0).unwrap().object, CONSOLE);
        assert_eq!(resolve_in(&t, 0, 2).unwrap().object, CONSOLE);
        assert_eq!(open_file(&mut t, 0, 6), 3);
        // With all three closed, 0 goes first.
        let mut t = table();
        for fd in 0..3 {
            assert_eq!(close_in(&mut t, 0, fd), Ok(()));
        }
        assert_eq!(console_count(&t), CONSOLE_REFS - 3);
        assert_eq!(open_file(&mut t, 0, 5), 0);
        assert_eq!(open_file(&mut t, 0, 5), 1);
        assert_eq!(open_file(&mut t, 0, 5), 2);
        assert_eq!(open_file(&mut t, 0, 5), 3);
    }

    #[test]
    fn open_records_the_object_the_mode_and_the_close_on_exec_flag() {
        let mut t = table();
        let null = Object::CharDev {
            dev: CharDriver::Memory,
            minor: 3,
        };
        // A device node carries the flag exactly as a file does (decision X4).
        let cases = [
            (file(5), O_RDONLY, false),
            (file(6), O_WRONLY, true),
            (null, O_RDWR, true),
            (null, O_RDONLY, false),
        ];
        for (object, mode, cloexec) in cases {
            let fd = open_in(&mut t, 2, object, mode, cloexec).unwrap();
            check(&t);
            let open = resolve_in(&t, 2, fd).unwrap();
            assert_eq!((open.object, open.pos, open.flags), (object, 0, mode));
            assert_eq!(get_mode_in(&t, 2, fd), Ok(mode));
            assert_eq!(
                get_cloexec_in(&t, 2, fd),
                Ok(if cloexec { FD_CLOEXEC } else { 0 })
            );
            assert_eq!(count_of(&t, 2, fd), 1);
        }
    }

    #[test]
    fn two_opens_of_one_inode_are_two_open_files() {
        // Separate opens do NOT share an offset; only `dup` and `fork` do.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let b = open_file(&mut t, 0, 5);
        assert_ne!(filp_of(&t, 0, a), filp_of(&t, 0, b));
        let fa = filp_of(&t, 0, a);
        advance_in(&mut t, fa, 9);
        assert_eq!(resolve_in(&t, 0, a).unwrap().pos, 9);
        assert_eq!(resolve_in(&t, 0, b).unwrap().pos, 0);
    }

    #[test]
    fn a_full_row_is_emfile_not_a_silent_overwrite() {
        // `EMFILE` rather than `EBADF`: "you have too many files open" is a
        // different thing to tell a caller than "that descriptor is nonsense",
        // and overwriting an open descriptor would lose a file silently.
        let mut t = table();
        for want in DEFAULT_FDS..NR_FDS {
            assert_eq!(open_file(&mut t, 0, 5), want as i32);
        }
        let before = t.clone();
        assert_eq!(open_in(&mut t, 0, file(5), O_RDWR, false), Err(EMFILE));
        assert_eq!(t, before, "a refused open took a filp or a descriptor");
        // The other row is untouched, so "full" is per process.
        assert_eq!(open_file(&mut t, 1, 5), 3);
    }

    /// Open files until the filp table is full, leaving `spare`'s row alone.
    /// Returns nothing; asserts the table really is full.
    fn fill_filps(t: &mut Table, spare: i32) {
        let mut proc_nr = 0;
        while filps_in_use(t) < NR_FILPS {
            if proc_nr == spare {
                proc_nr += 1;
            }
            assert!(proc_nr < NR_SERVED_PROCS as i32, "ran out of rows");
            match open_in(t, proc_nr, file(7), O_RDWR, false) {
                Ok(_) => {}
                Err(e) => {
                    assert_eq!(e, EMFILE, "only a full row may stop this");
                    proc_nr += 1;
                }
            }
        }
        check(t);
    }

    #[test]
    fn a_full_filp_table_is_enfile_and_hands_no_descriptor_out() {
        let mut t = table();
        fill_filps(&mut t, 30);
        assert_eq!(filps_in_use(&t), NR_FILPS);
        let before = t.clone();
        assert_eq!(open_in(&mut t, 30, file(5), O_RDWR, false), Err(ENFILE));
        assert_eq!(t, before, "a refused open left a descriptor behind");
        assert_eq!(resolve_in(&t, 30, 3), Err(EBADF));

        // `dup` allocates no filp, so it cannot hit the limit (decision X1)...
        assert_eq!(dup_in(&mut t, 30, 0, DUP_LOWEST, 0), Ok(3));
        check(&t);
        // ...and one close anywhere makes room for exactly one open.
        assert_eq!(close_in(&mut t, 0, 3), Ok(()));
        assert_eq!(open_in(&mut t, 30, file(5), O_RDWR, false), Ok(4));
        assert_eq!(open_in(&mut t, 30, file(5), O_RDWR, false), Err(ENFILE));
        check(&t);
    }

    #[test]
    fn a_full_row_is_emfile_even_when_the_filp_table_is_full_too() {
        // Two faults at once: the caller's own limit is the one it hears.
        let mut t = table();
        fill_filps(&mut t, 30);
        // Row 0 was filled first, so it is full as well.
        assert_eq!(resolve_in(&t, 0, NR_FDS as i32 - 1).map(|_| ()), Ok(()));
        assert_eq!(open_in(&mut t, 0, file(5), O_RDWR, false), Err(EMFILE));
        assert_eq!(open_in(&mut t, 30, file(5), O_RDWR, false), Err(ENFILE));
    }

    #[test]
    fn room_is_open_s_own_answer_and_changes_nothing() {
        // `do_open` asks `room_in` before it creates a file, and installs the
        // descriptor with `open_in` afterwards. The property that matters is
        // that the two never disagree: an `Ok` here that `open_in` then
        // refused would be a file created for an open that failed.
        let mut t = table();
        fill_filps(&mut t, 30);
        // Row 0 is full and so is the filp table; row 30 has room and no filp.
        let states: [(i32, Result<(), i32>); 4] = [
            (0, Err(EMFILE)),
            (30, Err(ENFILE)),
            (NO_ROW[0], Err(EBADF)),
            (NO_ROW[2], Err(EBADF)),
        ];
        for (proc_nr, want) in states {
            let before = t.clone();
            assert_eq!(room_in(&t, proc_nr), want, "proc {proc_nr}");
            assert_eq!(
                open_in(&mut t, proc_nr, file(5), O_RDWR, false).map(|_| ()),
                want,
                "proc {proc_nr}: open disagrees with room"
            );
            assert_eq!(t, before, "proc {proc_nr}: a refusal changed the table");
        }

        // One filp freed: there is room for row 30, and the open that follows
        // gets exactly the descriptor `room_in` promised existed.
        assert_eq!(close_in(&mut t, 1, 3), Ok(()));
        let before = t.clone();
        assert_eq!(room_in(&t, 30), Ok(()));
        assert_eq!(t, before, "asking took something");
        assert_eq!(room_in(&t, 0), Err(EMFILE), "row 0 is still full");
        assert_eq!(open_in(&mut t, 30, file(5), O_RDWR, false), Ok(3));
        check(&t);
        // And it was the last one.
        assert_eq!(room_in(&t, 30), Err(ENFILE));
    }

    #[test]
    fn room_agrees_with_open_for_every_row_of_a_fresh_table() {
        for proc_nr in (0..NR_SERVED_PROCS as i32).chain(NO_ROW) {
            let mut t = table();
            let asked = room_in(&t, proc_nr);
            let opened = open_in(&mut t, proc_nr, file(5), O_RDWR, false);
            assert_eq!(asked, opened.map(|_| ()), "proc {proc_nr}");
        }
    }

    // ----- close ---------------------------------------------------------------

    #[test]
    fn closing_an_unopened_descriptor_is_ebadf() {
        // Closing twice is an error, not a no-op.
        let mut t = table();
        assert_eq!(close_in(&mut t, 0, 3), Err(EBADF));
        assert_eq!(open_file(&mut t, 0, 5), 3);
        assert_eq!(close_in(&mut t, 0, 3), Ok(()));
        assert_eq!(close_in(&mut t, 0, 3), Err(EBADF));
        for fd in [NR_FDS as i32, -1, i32::MAX, i32::MIN] {
            assert_eq!(close_in(&mut t, 0, fd), Err(EBADF), "fd {fd}");
        }
        assert_eq!(t, table());
    }

    #[test]
    fn close_drops_one_reference_and_frees_the_filp_at_zero() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let filp = filp_of(&t, 0, a);
        let b = dup_in(&mut t, 0, a, DUP_LOWEST, 0).unwrap();
        let c = dup_in(&mut t, 0, a, DUP_LOWEST, 0).unwrap();
        assert_eq!(t.filps[filp].count, 3);
        check(&t);

        assert_eq!(close_in(&mut t, 0, a), Ok(()));
        assert_eq!(t.filps[filp].count, 2);
        check(&t);
        // The file is still open through the other two — the original going
        // away does not take it with it.
        assert_eq!(resolve_in(&t, 0, b).unwrap().object, file(5));
        assert_eq!(resolve_in(&t, 0, a), Err(EBADF));

        assert_eq!(close_in(&mut t, 0, c), Ok(()));
        assert_eq!(t.filps[filp].count, 1);
        check(&t);
        assert_eq!(close_in(&mut t, 0, b), Ok(()));
        assert_eq!(t.filps[filp], Filp::FREE, "the last close frees it");
        check(&t);
        assert_eq!(t, table());
    }

    #[test]
    fn a_freed_filp_is_reused_without_any_row_still_naming_it() {
        // The attack: a filp freed while a row still names it, then reused —
        // one process reads another's file. `check` is what would see a stale
        // reference; this arranges the reuse.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let filp = filp_of(&t, 0, a);
        let b = dup_in(&mut t, 0, a, DUP_LOWEST, 0).unwrap();
        assert_eq!(close_in(&mut t, 0, a), Ok(()));
        // Still held by `b`: another process's open must NOT get this filp.
        let other = open_file(&mut t, 1, 6);
        assert_ne!(filp_of(&t, 1, other), filp);
        assert_eq!(resolve_in(&t, 0, b).unwrap().object, file(5));
        // Now free it, and the next open takes the entry — clean.
        assert_eq!(close_in(&mut t, 0, b), Ok(()));
        let third = open_file(&mut t, 2, 7);
        assert_eq!(filp_of(&t, 2, third), filp);
        assert_eq!(resolve_in(&t, 2, third).unwrap().pos, 0);
        assert_eq!(resolve_in(&t, 0, a), Err(EBADF));
        assert_eq!(resolve_in(&t, 0, b), Err(EBADF));
        check(&t);
    }

    // ----- the offset is the filp's --------------------------------------------

    #[test]
    fn two_descriptors_on_one_filp_share_the_offset() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let b = dup_in(&mut t, 0, a, DUP_LOWEST, 0).unwrap();
        let alone = open_file(&mut t, 0, 5);

        // A transfer through `a` writes back by filp index...
        let through_a = resolve_in(&t, 0, a).unwrap();
        advance_in(&mut t, through_a.filp, 31);
        // ...and `b` sees it.
        assert_eq!(resolve_in(&t, 0, a).unwrap().pos, 31);
        assert_eq!(resolve_in(&t, 0, b).unwrap().pos, 31);
        // A seek through `b` moves `a`.
        assert_eq!(seek_in(&mut t, 0, b, SEEK_CUR, -1), Ok(30));
        assert_eq!(resolve_in(&t, 0, a).unwrap().pos, 30);
        assert_eq!(seek_in(&mut t, 0, a, SEEK_SET, 4), Ok(4));
        assert_eq!(resolve_in(&t, 0, b).unwrap().pos, 4);
        // The separate open of the same inode never moved.
        assert_eq!(resolve_in(&t, 0, alone).unwrap().pos, 0);
        check(&t);
    }

    #[test]
    fn advance_by_a_stale_index_changes_nothing() {
        let mut t = table();
        for idx in [1, NR_FILPS - 1, NR_FILPS, usize::MAX] {
            advance_in(&mut t, idx, 8);
        }
        // The console has no offset.
        advance_in(&mut t, CONSOLE_FILP, 8);
        assert_eq!(t, table());
    }

    #[test]
    fn seek_answers_for_a_file_a_device_and_a_closed_descriptor() {
        let mut t = table();
        let fd = open_file(&mut t, 0, 5);
        assert_eq!(seek_in(&mut t, 0, fd, SEEK_SET, 31), Ok(31));
        assert_eq!(
            seek_in(&mut t, 0, fd, SEEK_CUR, 1 << 40),
            Ok(31 + (1 << 40))
        );
        // The filp's refusals come through unchanged, and move nothing.
        assert_eq!(seek_in(&mut t, 0, fd, SEEK_END, 0), Err(EINVAL));
        assert_eq!(seek_in(&mut t, 0, fd, SEEK_SET, -1), Err(EINVAL));
        assert_eq!(seek_in(&mut t, 0, fd, SEEK_CUR, i64::MAX), Err(EINVAL));
        assert_eq!(resolve_in(&t, 0, fd).unwrap().pos, 31 + (1 << 40));
        // The console, and every device node, is `ESPIPE`.
        assert_eq!(seek_in(&mut t, 0, 1, SEEK_SET, 0), Err(ESPIPE));
        // Not open: `EBADF`, whatever else is wrong with the request.
        assert_eq!(seek_in(&mut t, 0, 9, SEEK_SET, 0), Err(EBADF));
        assert_eq!(seek_in(&mut t, 0, 9, SEEK_END, -1), Err(EBADF));
        assert_eq!(seek_in(&mut t, 0, -1, SEEK_SET, 0), Err(EBADF));
        check(&t);
    }

    // ----- dup (X5) --------------------------------------------------------------

    #[test]
    fn dup_takes_the_lowest_free_descriptor_and_shares_the_filp() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let filp = filp_of(&t, 0, a);
        assert_eq!(dup_in(&mut t, 0, a, DUP_LOWEST, 0), Ok(4));
        assert_eq!(t.filps[filp].count, 2);
        check(&t);
        assert_eq!(filp_of(&t, 0, 4), filp);
        assert_eq!(filps_in_use(&t), 2, "dup allocates no filp");

        // Lowest free is from 0 here too.
        assert_eq!(close_in(&mut t, 0, 0), Ok(()));
        assert_eq!(dup_in(&mut t, 0, a, DUP_LOWEST, 0), Ok(0));
        assert_eq!(t.filps[filp].count, 3);
        assert_eq!(console_count(&t), CONSOLE_REFS - 1);
        check(&t);

        // A standard descriptor duplicates like any other.
        assert_eq!(dup_in(&mut t, 0, 1, DUP_LOWEST, 0), Ok(5));
        assert_eq!(console_count(&t), CONSOLE_REFS);
        check(&t);
    }

    #[test]
    fn the_new_descriptors_close_on_exec_flag_is_the_requests_not_the_sources() {
        let mut t = table();
        let marked = open_in(&mut t, 0, file(5), O_RDWR, true).unwrap();
        let plain = open_in(&mut t, 0, file(6), O_RDWR, false).unwrap();

        let from_marked = dup_in(&mut t, 0, marked, DUP_LOWEST, 0).unwrap();
        assert_eq!(get_cloexec_in(&t, 0, from_marked), Ok(0), "not inherited");
        let from_plain = dup_in(&mut t, 0, plain, DUP_LOWEST, O_CLOEXEC).unwrap();
        assert_eq!(get_cloexec_in(&t, 0, from_plain), Ok(FD_CLOEXEC));
        // The sources keep their own.
        assert_eq!(get_cloexec_in(&t, 0, marked), Ok(FD_CLOEXEC));
        assert_eq!(get_cloexec_in(&t, 0, plain), Ok(0));
        // With a target, the same.
        assert_eq!(dup_in(&mut t, 0, marked, 10, 0), Ok(10));
        assert_eq!(get_cloexec_in(&t, 0, 10), Ok(0));
        assert_eq!(dup_in(&mut t, 0, plain, 11, O_CLOEXEC), Ok(11));
        assert_eq!(get_cloexec_in(&t, 0, 11), Ok(FD_CLOEXEC));
        check(&t);
    }

    #[test]
    fn dup_onto_a_free_target_lands_exactly_there() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let filp = filp_of(&t, 0, a);
        // Not the lowest free (4), and the last descriptor of the row.
        for target in [9, NR_FDS as i32 - 1] {
            assert_eq!(dup_in(&mut t, 0, a, target, 0), Ok(target));
            assert_eq!(filp_of(&t, 0, target), filp);
            check(&t);
        }
        assert_eq!(t.filps[filp].count, 3);
        assert_eq!(resolve_in(&t, 0, 4), Err(EBADF), "4 was passed over");
    }

    #[test]
    fn dup_onto_an_open_target_closes_it_first() {
        // The reference the target held is dropped — the mutation "dup2's close
        // of an open target removed" leaks exactly this filp.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let b = open_file(&mut t, 0, 6);
        let (fa, fb) = (filp_of(&t, 0, a), filp_of(&t, 0, b));
        assert_eq!(set_cloexec_in(&mut t, 0, b, FD_CLOEXEC as u64), Ok(()));

        assert_eq!(dup_in(&mut t, 0, a, b, 0), Ok(b));
        assert_eq!(t.filps[fa].count, 2);
        assert_eq!(t.filps[fb], Filp::FREE, "its last reference was the target");
        assert_eq!(filp_of(&t, 0, b), fa);
        assert_eq!(get_cloexec_in(&t, 0, b), Ok(0), "the old flag went too");
        assert_eq!(filps_in_use(&t), 2);
        check(&t);

        // A target whose filp has another holder: one reference goes, the filp
        // stays. `dup2(fd, 1)` over the console is the shell's redirection.
        assert_eq!(dup_in(&mut t, 0, a, 1, 0), Ok(1));
        assert_eq!(console_count(&t), CONSOLE_REFS - 1);
        assert_eq!(t.filps[fa].count, 3);
        assert_eq!(resolve_in(&t, 0, 1).unwrap().object, file(5));
        assert_eq!(resolve_in(&t, 0, 2).unwrap().object, CONSOLE);
        check(&t);
    }

    #[test]
    fn dup_onto_another_descriptor_of_the_same_filp_leaves_the_count_alone() {
        // Source and target already share the filp: one reference dropped, one
        // added. An implementation that released before it held would free a
        // filp here whenever the count was 2... which it cannot reach, because
        // the source holds one — but the net count is what a client would see.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let b = dup_in(&mut t, 0, a, DUP_LOWEST, O_CLOEXEC).unwrap();
        let filp = filp_of(&t, 0, a);
        assert_eq!(t.filps[filp].count, 2);
        assert_eq!(dup_in(&mut t, 0, a, b, 0), Ok(b));
        assert_eq!(t.filps[filp].count, 2);
        assert_eq!(filp_of(&t, 0, b), filp);
        assert_eq!(get_cloexec_in(&t, 0, b), Ok(0));
        // 0 onto 1: both the console.
        assert_eq!(dup_in(&mut t, 0, 0, 1, 0), Ok(1));
        assert_eq!(console_count(&t), CONSOLE_REFS);
        check(&t);
    }

    #[test]
    fn dup_with_a_target_works_in_a_full_row() {
        // `EMFILE` is for "no target named and nothing free" only.
        let mut t = table();
        for _ in DEFAULT_FDS..NR_FDS {
            open_file(&mut t, 0, 5);
        }
        assert_eq!(dup_in(&mut t, 0, 3, DUP_LOWEST, 0), Err(EMFILE));
        assert_eq!(dup_in(&mut t, 0, 3, 4, 0), Ok(4));
        assert_eq!(count_of(&t, 0, 3), 2);
        check(&t);
    }

    #[test]
    fn each_dup_refusal_has_its_errno_and_changes_nothing() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let before = t.clone();
        let nr = NR_FDS as i32;

        // 1. A flag bit other than `O_CLOEXEC`.
        for flags in [1, O_RDWR, O_CLOEXEC | 1, O_CLOEXEC << 1, -1, i32::MIN] {
            assert_eq!(
                dup_in(&mut t, 0, a, DUP_LOWEST, flags),
                Err(EINVAL),
                "{flags:o}"
            );
            assert_eq!(dup_in(&mut t, 0, a, 9, flags), Err(EINVAL), "{flags:o}");
        }
        // 2. The source is not open.
        for fd in [4, nr - 1, nr, -1, i32::MIN, i32::MAX] {
            assert_eq!(dup_in(&mut t, 0, fd, DUP_LOWEST, 0), Err(EBADF), "fd {fd}");
            assert_eq!(dup_in(&mut t, 0, fd, 9, 0), Err(EBADF), "fd {fd}");
        }
        // 3. The target is outside the row. -1 is "lowest free", so the
        //    negative targets start at -2.
        for target in [nr, nr + 1, i32::MAX, -2, i32::MIN] {
            assert_eq!(
                dup_in(&mut t, 0, a, target, 0),
                Err(EBADF),
                "target {target}"
            );
        }
        // 4. The target is the source: `dup3`'s rule.
        assert_eq!(dup_in(&mut t, 0, a, a, 0), Err(EINVAL));
        assert_eq!(dup_in(&mut t, 0, a, a, O_CLOEXEC), Err(EINVAL));
        assert_eq!(dup_in(&mut t, 0, 1, 1, 0), Err(EINVAL));
        assert_eq!(t, before, "a refused dup changed the table");

        // 5. No target, and the row is full.
        for _ in a as usize + 1..NR_FDS {
            open_file(&mut t, 0, 5);
        }
        let before = t.clone();
        assert_eq!(dup_in(&mut t, 0, a, DUP_LOWEST, 0), Err(EMFILE));
        assert_eq!(dup_in(&mut t, 0, a, DUP_LOWEST, O_CLOEXEC), Err(EMFILE));
        assert_eq!(t, before);
    }

    #[test]
    fn dup_reports_the_first_fault_of_two() {
        // X5's precedence: EINVAL (flags), EBADF (source), EBADF (target
        // range), EINVAL (target == source), EMFILE.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        for _ in a as usize + 1..NR_FDS {
            open_file(&mut t, 0, 5);
        }
        assert_eq!(close_in(&mut t, 0, 9), Ok(()));
        let before = t.clone();
        let (closed, nr, bad) = (9, NR_FDS as i32, 1);

        // Flags beat everything behind them.
        assert_eq!(dup_in(&mut t, 0, closed, DUP_LOWEST, bad), Err(EINVAL));
        assert_eq!(dup_in(&mut t, 0, a, nr, bad), Err(EINVAL));
        assert_eq!(dup_in(&mut t, 0, closed, nr, bad), Err(EINVAL));
        // A closed source beats "target == source" — the only pairing in which
        // the two EBADFs' position relative to the EINVAL behind them shows.
        assert_eq!(dup_in(&mut t, 0, closed, closed, 0), Err(EBADF));
        // A source outside the row beats the same target outside the row; a
        // target-is-source check that ran first would say EINVAL.
        assert_eq!(dup_in(&mut t, 0, nr, nr, 0), Err(EBADF));
        assert_eq!(dup_in(&mut t, 0, -2, -2, 0), Err(EBADF));
        assert_eq!(t, before);

        // Fill the hole: now the row is full as well.
        assert_eq!(open_file(&mut t, 0, 5), closed);
        let before = t.clone();
        // Flags beat EMFILE; a closed source beats EMFILE.
        assert_eq!(dup_in(&mut t, 0, a, DUP_LOWEST, bad), Err(EINVAL));
        assert_eq!(dup_in(&mut t, 0, nr, DUP_LOWEST, 0), Err(EBADF));
        // In a full row "target == source" is still EINVAL, not EMFILE.
        assert_eq!(dup_in(&mut t, 0, a, a, 0), Err(EINVAL));
        assert_eq!(t, before);
    }

    // ----- F_DUPFD (X6) ----------------------------------------------------------

    #[test]
    fn dup_from_takes_the_lowest_free_descriptor_at_or_above_the_floor() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let filp = filp_of(&t, 0, a);
        // Floor 0 is plain `dup`.
        assert_eq!(dup_from_in(&mut t, 0, a, 0, false), Ok(4));
        // A free floor is taken itself — "at", not only "above".
        assert_eq!(dup_from_in(&mut t, 0, a, 8, false), Ok(8));
        // A taken floor moves up to the next free one, past another taken one.
        assert_eq!(dup_from_in(&mut t, 0, a, 9, false), Ok(9));
        assert_eq!(dup_from_in(&mut t, 0, a, 8, false), Ok(10));
        // A floor below open descriptors skips them, and never goes below.
        assert_eq!(dup_from_in(&mut t, 0, a, 2, false), Ok(5));
        assert_eq!(t.filps[filp].count, 6);
        for fd in [4, 5, 8, 9, 10] {
            assert_eq!(filp_of(&t, 0, fd), filp, "fd {fd}");
        }
        check(&t);
        // The last descriptor of the row is a legal floor.
        let last = NR_FDS as u64 - 1;
        assert_eq!(dup_from_in(&mut t, 0, a, last, false), Ok(last as i32));
        check(&t);
    }

    #[test]
    fn dup_from_sets_the_flag_it_is_asked_for() {
        // `F_DUPFD` clear, `F_DUPFD_CLOEXEC` set — whatever the source has.
        let mut t = table();
        let marked = open_in(&mut t, 0, file(5), O_RDWR, true).unwrap();
        let plain = dup_from_in(&mut t, 0, marked, 0, false).unwrap();
        let set = dup_from_in(&mut t, 0, plain, 0, true).unwrap();
        assert_eq!(get_cloexec_in(&t, 0, plain), Ok(0));
        assert_eq!(get_cloexec_in(&t, 0, set), Ok(FD_CLOEXEC));
        assert_eq!(count_of(&t, 0, marked), 3);
        check(&t);
    }

    #[test]
    fn each_dup_from_refusal_has_its_errno_and_changes_nothing() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        // 14 and 15 taken, so nothing at or above 14 is free.
        assert_eq!(dup_in(&mut t, 0, a, 14, 0), Ok(14));
        assert_eq!(dup_in(&mut t, 0, a, 15, 0), Ok(15));
        let before = t.clone();
        let nr = NR_FDS as u64;

        // A floor outside the row: `EINVAL`, not `EMFILE`.
        for floor in [nr, nr + 1, 1 << 31, 1 << 32, (-1i64) as u64, u64::MAX] {
            assert_eq!(
                dup_from_in(&mut t, 0, a, floor, false),
                Err(EINVAL),
                "floor {floor}"
            );
        }
        // Nothing free at or above the floor: `EMFILE`, though 4..14 are free.
        assert_eq!(dup_from_in(&mut t, 0, a, 14, false), Err(EMFILE));
        assert_eq!(dup_from_in(&mut t, 0, a, 15, true), Err(EMFILE));
        // The source is not open.
        for fd in [4, NR_FDS as i32, -1, i32::MIN] {
            assert_eq!(dup_from_in(&mut t, 0, fd, 0, false), Err(EBADF), "fd {fd}");
        }
        assert_eq!(t, before, "a refused F_DUPFD changed the table");
    }

    #[test]
    fn dup_from_judges_the_descriptor_before_the_floor() {
        // X6: `EBADF` for a closed descriptor comes before the command's own
        // argument is judged.
        let mut t = table();
        let nr = NR_FDS as u64;
        assert_eq!(dup_from_in(&mut t, 0, 4, nr, false), Err(EBADF));
        assert_eq!(dup_from_in(&mut t, 0, -1, u64::MAX, true), Err(EBADF));
        // ...and before `EMFILE`.
        let a = open_file(&mut t, 0, 5);
        assert_eq!(dup_in(&mut t, 0, a, 15, 0), Ok(15));
        assert_eq!(dup_from_in(&mut t, 0, 4, 15, false), Err(EBADF));
        // With the descriptor open, the same floors get their own answers.
        assert_eq!(dup_from_in(&mut t, 0, a, nr, false), Err(EINVAL));
        assert_eq!(dup_from_in(&mut t, 0, a, 15, false), Err(EMFILE));
        check(&t);
    }

    // ----- close-on-exec, and the access mode (X3, X6) ---------------------------

    #[test]
    fn close_on_exec_is_set_read_and_cleared_per_descriptor() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let b = dup_in(&mut t, 0, a, DUP_LOWEST, 0).unwrap();
        let before_counts = (count_of(&t, 0, a), console_count(&t));

        assert_eq!(get_cloexec_in(&t, 0, a), Ok(0));
        assert_eq!(set_cloexec_in(&mut t, 0, a, FD_CLOEXEC as u64), Ok(()));
        assert_eq!(get_cloexec_in(&t, 0, a), Ok(FD_CLOEXEC));
        // The other descriptor on the SAME filp is untouched: the flag is the
        // descriptor's.
        assert_eq!(filp_of(&t, 0, a), filp_of(&t, 0, b));
        assert_eq!(get_cloexec_in(&t, 0, b), Ok(0));
        // Setting it twice is still set; clearing clears.
        assert_eq!(set_cloexec_in(&mut t, 0, a, FD_CLOEXEC as u64), Ok(()));
        assert_eq!(get_cloexec_in(&t, 0, a), Ok(FD_CLOEXEC));
        assert_eq!(set_cloexec_in(&mut t, 0, a, 0), Ok(()));
        assert_eq!(get_cloexec_in(&t, 0, a), Ok(0));
        // A standard descriptor takes it like any other.
        assert_eq!(set_cloexec_in(&mut t, 0, 2, FD_CLOEXEC as u64), Ok(()));
        assert_eq!(get_cloexec_in(&t, 0, 2), Ok(FD_CLOEXEC));
        assert_eq!(get_cloexec_in(&t, 1, 2), Ok(0), "another row's 2");
        // No reference count moved.
        assert_eq!((count_of(&t, 0, a), console_count(&t)), before_counts);
        check(&t);
    }

    #[test]
    fn set_close_on_exec_refuses_any_other_bit_and_a_closed_descriptor_first() {
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        assert_eq!(set_cloexec_in(&mut t, 0, a, FD_CLOEXEC as u64), Ok(()));
        let before = t.clone();
        let set = FD_CLOEXEC as u64;
        for arg in [2, set | 2, 1 << 32, (1 << 32) | set, u64::MAX] {
            assert_eq!(
                set_cloexec_in(&mut t, 0, a, arg),
                Err(EINVAL),
                "arg {arg:#x}"
            );
        }
        // A refused set neither set nor cleared.
        assert_eq!(t, before);
        // Two faults at once: the descriptor is judged first.
        for fd in [4, NR_FDS as i32, -1] {
            assert_eq!(set_cloexec_in(&mut t, 0, fd, 2), Err(EBADF), "fd {fd}");
            assert_eq!(set_cloexec_in(&mut t, 0, fd, set), Err(EBADF), "fd {fd}");
            assert_eq!(get_cloexec_in(&t, 0, fd), Err(EBADF), "fd {fd}");
        }
        assert_eq!(t, before);
    }

    #[test]
    fn the_access_mode_is_the_filps_and_every_reference_reports_it() {
        let mut t = table();
        for (mode, ino) in [(O_RDONLY, 5), (O_WRONLY, 6), (O_RDWR, 7)] {
            let fd = open_in(&mut t, 0, file(ino), mode, false).unwrap();
            let copy = dup_in(&mut t, 0, fd, DUP_LOWEST, O_CLOEXEC).unwrap();
            assert_eq!(get_mode_in(&t, 0, fd), Ok(mode));
            assert_eq!(get_mode_in(&t, 0, copy), Ok(mode), "shared with the dup");
            assert_eq!(resolve_in(&t, 0, copy).unwrap().flags, mode);
            // What `do_read` / `do_write` ask of it (decision X3).
            assert_eq!(filp::readable(mode), mode != O_WRONLY);
            assert_eq!(filp::writable(mode), mode != O_RDONLY);
        }
        // The three standard descriptors are read-write.
        for fd in 0..3 {
            assert_eq!(get_mode_in(&t, 0, fd), Ok(O_RDWR));
        }
        for fd in [NR_FDS as i32 - 1, NR_FDS as i32, -1] {
            assert_eq!(get_mode_in(&t, 0, fd), Err(EBADF), "fd {fd}");
        }
        check(&t);
    }

    // ----- fcntl (X6) ------------------------------------------------------------

    /// The five commands `VFS_FCNTL` serves.
    const FCNTL_COMMANDS: [i32; 5] = [F_DUPFD, F_GETFD, F_SETFD, F_GETFL, F_DUPFD_CLOEXEC];

    #[test]
    fn fcntl_answers_each_of_its_five_commands() {
        let mut t = table();
        let a = open_in(&mut t, 0, file(5), O_WRONLY, false).unwrap();
        assert_eq!(a, 3);
        // `F_DUPFD`: at or above the floor, same filp, flag clear.
        assert_eq!(fcntl_in(&mut t, 0, a, F_DUPFD, 6), Ok(6));
        check(&t);
        assert_eq!(filp_of(&t, 0, 6), filp_of(&t, 0, a));
        assert_eq!(count_of(&t, 0, a), 2);
        assert_eq!(fcntl_in(&mut t, 0, 6, F_GETFD, 0), Ok(0));
        // `F_DUPFD_CLOEXEC`: the same, flag set. The floor is taken, so the
        // next one up.
        assert_eq!(fcntl_in(&mut t, 0, a, F_DUPFD_CLOEXEC, 6), Ok(7));
        check(&t);
        assert_eq!(count_of(&t, 0, a), 3);
        assert_eq!(fcntl_in(&mut t, 0, 7, F_GETFD, 0), Ok(FD_CLOEXEC));
        // `F_SETFD` answers `OK`, and `F_GETFD` then reports what was set.
        assert_eq!(fcntl_in(&mut t, 0, a, F_SETFD, FD_CLOEXEC as u64), Ok(OK));
        assert_eq!(fcntl_in(&mut t, 0, a, F_GETFD, 0), Ok(FD_CLOEXEC));
        assert_eq!(fcntl_in(&mut t, 0, 7, F_SETFD, 0), Ok(OK));
        assert_eq!(fcntl_in(&mut t, 0, 7, F_GETFD, 0), Ok(0));
        // The flag is the descriptor's: the others kept theirs.
        assert_eq!(fcntl_in(&mut t, 0, 6, F_GETFD, 0), Ok(0));
        // `F_GETFL`: the access mode, the filp's, through every reference.
        for fd in [a, 6, 7] {
            assert_eq!(fcntl_in(&mut t, 0, fd, F_GETFL, 0), Ok(O_WRONLY));
        }
        assert_eq!(fcntl_in(&mut t, 0, 1, F_GETFL, 0), Ok(O_RDWR));
        // The get commands ignore their argument.
        assert_eq!(fcntl_in(&mut t, 0, a, F_GETFD, u64::MAX), Ok(FD_CLOEXEC));
        assert_eq!(fcntl_in(&mut t, 0, a, F_GETFL, u64::MAX), Ok(O_WRONLY));
        check(&t);
    }

    #[test]
    fn fcntl_refuses_every_command_but_its_five() {
        // `F_SETFL` (4) included: there is no status flag it could change
        // (decision X6). `EINVAL`, never `ENOSYS` — VFS knows the request.
        const F_SETFL: i32 = 4;
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let before = t.clone();
        let mut refused = 0;
        let wide = [i32::MIN, i32::MAX, -1, 1024, 1029, 1031, 1 << 16];
        for cmd in (-8..2048).chain(wide) {
            if FCNTL_COMMANDS.contains(&cmd) {
                continue;
            }
            for arg in [0, 3, FD_CLOEXEC as u64, u64::MAX] {
                assert_eq!(
                    fcntl_in(&mut t, 0, a, cmd, arg),
                    Err(EINVAL),
                    "cmd {cmd} arg {arg:#x}"
                );
            }
            refused += 1;
        }
        assert!(refused > 2000, "the loop skipped what it meant to refuse");
        assert_eq!(fcntl_in(&mut t, 0, a, F_SETFL, 0), Err(EINVAL));
        assert_eq!(t, before, "a refused command changed the table");
    }

    #[test]
    fn fcntl_judges_the_descriptor_before_the_command() {
        // X6's precedence, two faults at once: the descriptor is not open AND
        // the command is unknown, or known with an argument it would refuse.
        // `EBADF` must win every time. A dispatch that matched the command
        // first would answer `EINVAL` for the unknown ones.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        let before = t.clone();
        let closed = [
            a + 1,
            NR_FDS as i32 - 1,
            NR_FDS as i32,
            -1,
            i32::MIN,
            i32::MAX,
        ];
        let unknown = [4, 5, -1, 999, 1031, i32::MIN, i32::MAX];
        for fd in closed {
            for cmd in unknown {
                assert_eq!(
                    fcntl_in(&mut t, 0, fd, cmd, 0),
                    Err(EBADF),
                    "fd {fd} cmd {cmd}"
                );
            }
            for cmd in FCNTL_COMMANDS {
                // A good argument, and one the command would call `EINVAL`.
                for arg in [0, u64::MAX] {
                    assert_eq!(
                        fcntl_in(&mut t, 0, fd, cmd, arg),
                        Err(EBADF),
                        "fd {fd} cmd {cmd} arg {arg:#x}"
                    );
                }
            }
        }
        // A process with no row has no open descriptors at all.
        for proc_nr in NO_ROW {
            for cmd in unknown.into_iter().chain(FCNTL_COMMANDS) {
                assert_eq!(
                    fcntl_in(&mut t, proc_nr, 1, cmd, 0),
                    Err(EBADF),
                    "proc {proc_nr} cmd {cmd}"
                );
            }
        }
        // The same commands on a descriptor that IS open: the command's own
        // answer, so the loop above was not `EBADF` for some other reason.
        for cmd in unknown {
            assert_eq!(fcntl_in(&mut t, 0, a, cmd, 0), Err(EINVAL), "cmd {cmd}");
        }
        assert_eq!(fcntl_in(&mut t, 0, a, F_DUPFD, u64::MAX), Err(EINVAL));
        assert_eq!(fcntl_in(&mut t, 0, a, F_SETFD, u64::MAX), Err(EINVAL));
        assert_eq!(t, before, "a refused fcntl changed the table");
    }

    #[test]
    fn fcntl_dup_refusals_are_dup_froms() {
        // The floor outside the row is `EINVAL`; a row with nothing free at or
        // above the floor is `EMFILE`, whatever is free below it.
        let mut t = table();
        let a = open_file(&mut t, 0, 5);
        for cmd in [F_DUPFD, F_DUPFD_CLOEXEC] {
            for floor in [NR_FDS as u64, NR_FDS as u64 + 1, 1 << 31, 1 << 32, u64::MAX] {
                let before = t.clone();
                assert_eq!(
                    fcntl_in(&mut t, 0, a, cmd, floor),
                    Err(EINVAL),
                    "cmd {cmd} floor {floor:#x}"
                );
                assert_eq!(t, before);
            }
        }
        let last = NR_FDS as u64 - 1;
        assert_eq!(fcntl_in(&mut t, 0, a, F_DUPFD, last), Ok(last as i32));
        let before = t.clone();
        assert_eq!(fcntl_in(&mut t, 0, a, F_DUPFD, last), Err(EMFILE));
        assert_eq!(fcntl_in(&mut t, 0, a, F_DUPFD_CLOEXEC, last), Err(EMFILE));
        assert_eq!(t, before);
        check(&t);
    }

    // ----- fork (X7) -------------------------------------------------------------

    #[test]
    fn fork_copies_the_row_and_counts_one_reference_per_descriptor() {
        let mut t = table();
        let (parent, child) = (20, 21);
        let a = open_file(&mut t, parent, 5);
        let b = open_in(&mut t, parent, file(6), O_WRONLY, true).unwrap();
        let c = dup_in(&mut t, parent, a, DUP_LOWEST, O_CLOEXEC).unwrap();
        let (fa, fb) = (filp_of(&t, parent, a), filp_of(&t, parent, b));
        assert_eq!((t.filps[fa].count, t.filps[fb].count), (2, 1));

        assert_eq!(fork_in(&mut t, parent, child), Ok(0), "nothing was freed");
        check(&t);
        // Descriptor for descriptor: same filp index, same close-on-exec flag.
        assert_eq!(t.rows[child as usize], t.rows[parent as usize]);
        assert_eq!(get_cloexec_in(&t, child, a), Ok(0));
        assert_eq!(get_cloexec_in(&t, child, b), Ok(FD_CLOEXEC));
        assert_eq!(get_cloexec_in(&t, child, c), Ok(FD_CLOEXEC));
        // One more reference for each descriptor copied — two name `fa`.
        assert_eq!((t.filps[fa].count, t.filps[fb].count), (4, 2));
        // The child's three default console references went, and three copies
        // of the parent's came: the console's count is where it started.
        assert_eq!(console_count(&t), CONSOLE_REFS);
        assert_eq!(filps_in_use(&t), 3, "fork allocates no filp");
    }

    #[test]
    fn parent_and_child_share_the_offset_and_close_independently() {
        // The phase file's proof for the slice, on the host: the child writes
        // through the inherited descriptor and the parent's offset has moved.
        let mut t = table();
        let (parent, child) = (20, 21);
        let fd = open_file(&mut t, parent, 5);
        let filp = filp_of(&t, parent, fd);
        fork_in(&mut t, parent, child).unwrap();
        check(&t);

        let through_child = resolve_in(&t, child, fd).unwrap();
        assert_eq!(through_child.filp, filp);
        advance_in(&mut t, through_child.filp, 5);
        assert_eq!(seek_in(&mut t, parent, fd, SEEK_CUR, 0), Ok(5));

        // The child closing its copy takes one reference, not the file.
        assert_eq!(close_in(&mut t, child, fd), Ok(()));
        assert_eq!(t.filps[filp].count, 1);
        assert_eq!(resolve_in(&t, parent, fd).unwrap().pos, 5);
        assert_eq!(resolve_in(&t, child, fd), Err(EBADF));
        check(&t);
    }

    #[test]
    fn a_child_that_exits_leaves_its_parents_files_open() {
        // The mutation "the reference increment in the fork copy removed": the
        // child's exit would free the parent's filp, and `check` would find the
        // parent's descriptor naming a free entry.
        let mut t = table();
        let (parent, child) = (20, 21);
        let fd = open_file(&mut t, parent, 5);
        let filp = filp_of(&t, parent, fd);
        let before = t.clone();
        fork_in(&mut t, parent, child).unwrap();
        assert_eq!(t.filps[filp].count, 2);

        assert_eq!(exit_in(&mut t, child), 0, "the parent still holds it all");
        check(&t);
        assert_eq!(t.filps[filp].count, 1);
        assert_eq!(resolve_in(&t, parent, fd).unwrap().object, file(5));
        assert_eq!(t.rows[parent as usize], before.rows[parent as usize]);
        assert_eq!(t.rows[child as usize], [None; NR_FDS]);
        assert_eq!(console_count(&t), CONSOLE_REFS - 3);

        // The parent then exits: now the file loses its last reference.
        assert_eq!(exit_in(&mut t, parent), 1);
        assert_eq!(t.filps[filp], Filp::FREE);
        check(&t);
    }

    #[test]
    fn fork_copies_a_hole_as_a_hole() {
        // A parent that closed stdin has a child with no stdin — the child's
        // row is the parent's, not the default with the parent's on top.
        let mut t = table();
        let (parent, child) = (20, 21);
        assert_eq!(close_in(&mut t, parent, 0), Ok(()));
        let fd = open_file(&mut t, parent, 5);
        assert_eq!(fd, 0);
        assert_eq!(close_in(&mut t, parent, 2), Ok(()));
        fork_in(&mut t, parent, child).unwrap();
        check(&t);
        assert_eq!(resolve_in(&t, child, 0).unwrap().object, file(5));
        assert_eq!(resolve_in(&t, child, 1).unwrap().object, CONSOLE);
        assert_eq!(resolve_in(&t, child, 2), Err(EBADF));
        // Parent: 1 console. Child: gave up 3, gained 1.
        assert_eq!(console_count(&t), CONSOLE_REFS - 2 - 3 + 1);
    }

    #[test]
    fn fork_into_a_row_that_is_not_empty_drops_what_it_held() {
        // The child's slot held a previous occupant's leftovers — its exit
        // never reached VFS. They are closed, counted, before the copy.
        let mut t = table();
        let (parent, child, third) = (20, 21, 22);
        let stale_own = open_file(&mut t, child, 8);
        let stale_shared = open_file(&mut t, child, 9);
        fork_in(&mut t, child, third).unwrap();
        let (f_own, f_shared) = (
            filp_of(&t, child, stale_own),
            filp_of(&t, child, stale_shared),
        );
        assert_eq!(close_in(&mut t, third, stale_own), Ok(()));
        assert_eq!((t.filps[f_own].count, t.filps[f_shared].count), (1, 2));
        let fd = open_file(&mut t, parent, 5);
        let fp = filp_of(&t, parent, fd);
        check(&t);

        // One filp was the stale row's alone; the other has a holder left.
        assert_eq!(fork_in(&mut t, parent, child), Ok(1));
        check(&t);
        assert_eq!(t.filps[f_own], Filp::FREE);
        assert_eq!(t.filps[f_shared].count, 1);
        assert_eq!(resolve_in(&t, third, stale_shared).unwrap().object, file(9));
        // The child now has the parent's row and nothing of the old one.
        assert_eq!(t.rows[child as usize], t.rows[parent as usize]);
        assert_eq!(t.filps[fp].count, 2);
        assert_eq!(console_count(&t), CONSOLE_REFS);

        // Into an EMPTY row (after an exit), the same copy and nothing freed.
        assert_eq!(exit_in(&mut t, child), 0);
        assert_eq!(fork_in(&mut t, parent, child), Ok(0));
        assert_eq!(t.rows[child as usize], t.rows[parent as usize]);
        assert_eq!(t.filps[fp].count, 2);
        assert_eq!(console_count(&t), CONSOLE_REFS);
        check(&t);
    }

    #[test]
    fn a_refused_fork_changes_nothing() {
        let mut t = table();
        open_file(&mut t, 20, 5);
        open_file(&mut t, 21, 6);
        let before = t.clone();
        // Parent and child the same process.
        assert_eq!(fork_in(&mut t, 20, 20), Err(EINVAL));
        assert_eq!(fork_in(&mut t, 0, 0), Err(EINVAL));
        for bad in NO_ROW {
            // Either side with no row — the other side being a perfectly good
            // one whose row must not have been emptied on the way to refusing.
            assert_eq!(fork_in(&mut t, bad, 21), Err(EINVAL), "parent {bad}");
            assert_eq!(fork_in(&mut t, 20, bad), Err(EINVAL), "child {bad}");
            // Both, and both the same.
            assert_eq!(fork_in(&mut t, bad, bad), Err(EINVAL), "both {bad}");
        }
        assert_eq!(t, before, "a refused fork changed the table");
    }

    // ----- fork with the park table (X7) ----------------------------------------

    /// Every parked read, oldest first — the whole observable state of a
    /// [`ParkTable`], which has no `PartialEq` of its own.
    fn parked_all(p: &ParkTable) -> Vec<Parked> {
        let mut all = Vec::new();
        let mut after = None;
        while let Some(entry) = p.oldest_after(after) {
            after = Some(entry.seq);
            all.push(entry);
        }
        all
    }

    /// `proc_nr`'s endpoint at generation `g`.
    fn ep(g: i32, proc_nr: i32) -> Endpoint {
        make_endpoint(g, ProcNr::new(proc_nr))
    }

    #[test]
    fn a_refused_pm_fork_changes_nothing_the_parked_read_included() {
        // X7: "nothing changes on a refusal" covers the park table too. Every
        // row here is a refusal in which the CHILD named is a perfectly good
        // slot with a read parked in it — the entry a handler that freed
        // first and judged second would have dropped on the way to `EINVAL`.
        let mut t = table();
        open_file(&mut t, 20, 5);
        open_file(&mut t, 21, 6);
        let mut parked = ParkTable::new();
        assert!(parked.park(ep(1, 20), 0, 0x1000, 8));
        assert!(parked.park(ep(1, 21), 0, 0x2000, 8));
        let before = t.clone();
        let parked_before = parked_all(&parked);
        assert_eq!(parked_before.len(), 2);

        // Parent and child the same process: the child's slot IS parked.
        assert_eq!(pm_fork_in(&mut t, &mut parked, 20, 20), Err(EINVAL));
        assert_eq!(pm_fork_in(&mut t, &mut parked, 21, 21), Err(EINVAL));
        for bad in NO_ROW {
            // A parent with no row, and a child with a row and a parked read.
            assert_eq!(
                pm_fork_in(&mut t, &mut parked, bad, 21),
                Err(EINVAL),
                "parent {bad}"
            );
            assert_eq!(
                pm_fork_in(&mut t, &mut parked, 20, bad),
                Err(EINVAL),
                "child {bad}"
            );
            assert_eq!(
                pm_fork_in(&mut t, &mut parked, bad, bad),
                Err(EINVAL),
                "both {bad}"
            );
        }
        assert_eq!(t, before, "a refused fork changed the table");
        assert_eq!(
            parked_all(&parked),
            parked_before,
            "a refused fork dropped or reordered a parked read"
        );
    }

    #[test]
    fn pm_fork_agrees_with_fork_on_every_pair_of_proc_numbers() {
        // The refusal is judged once, by the function both share. If the two
        // ever disagreed, `pm_fork_in` would either drop a parked read for a
        // fork that is then refused, or refuse one `fork_in` would have done.
        let mut procs = NO_ROW.to_vec();
        procs.extend([0, 1, 20, 21, NR_SERVED_PROCS as i32 - 1]);
        for &parent in &procs {
            for &child in &procs {
                let mut plain = table();
                open_file(&mut plain, 20, 5);
                let mut with_park = plain.clone();
                let mut parked = ParkTable::new();
                assert_eq!(
                    pm_fork_in(&mut with_park, &mut parked, parent, child),
                    fork_in(&mut plain, parent, child),
                    "{parent} -> {child}"
                );
                assert_eq!(with_park, plain, "{parent} -> {child}");
                check(&with_park);
            }
        }
    }

    #[test]
    fn pm_fork_drops_the_read_parked_in_the_childs_slot_and_nobody_elses() {
        // The entry is a previous occupant's, whose exit never reached VFS:
        // left in place it would be retried against the row the fork is about
        // to fill — the new child's descriptors, a dead process's request.
        let mut t = table();
        let fd = open_file(&mut t, 20, 5);
        let mut parked = ParkTable::new();
        let stale = ep(1, 21);
        let bystander = ep(1, 22);
        assert!(parked.park(bystander, 0, 0x3000, 4));
        assert!(parked.park(stale, 0, 0x2000, 8));
        assert_eq!(pm_fork_in(&mut t, &mut parked, 20, 21), Ok(0));
        check(&t);
        let left = parked_all(&parked);
        assert_eq!(left.len(), 1, "the child's slot was not unparked");
        assert_eq!(left[0].endpoint, bystander);
        // And the fork happened: the child shares the parent's open file.
        assert_eq!(filp_of(&t, 21, fd), filp_of(&t, 20, fd));
        assert_eq!(count_of(&t, 20, fd), 2);
        // A fork with nothing parked anywhere is just the fork.
        let mut none = ParkTable::new();
        assert_eq!(pm_fork_in(&mut t, &mut none, 20, 23), Ok(0));
        assert_eq!(count_of(&t, 20, fd), 3);
        assert!(!none.any_parked());
        check(&t);
    }

    // ----- exec (X8) -------------------------------------------------------------

    #[test]
    fn exec_closes_exactly_the_close_on_exec_descriptors() {
        let mut t = table();
        let p = 20;
        let kept = open_file(&mut t, p, 5);
        let by_open = open_in(&mut t, p, file(6), O_RDWR, true).unwrap();
        let by_setfd = open_file(&mut t, p, 7);
        assert_eq!(
            set_cloexec_in(&mut t, p, by_setfd, FD_CLOEXEC as u64),
            Ok(())
        );
        let by_dup = dup_in(&mut t, p, kept, DUP_LOWEST, O_CLOEXEC).unwrap();
        // Set and then cleared again: must survive.
        let cleared = open_in(&mut t, p, file(8), O_RDWR, true).unwrap();
        assert_eq!(set_cloexec_in(&mut t, p, cleared, 0), Ok(()));
        let (f_kept, f_open, f_setfd) = (
            filp_of(&t, p, kept),
            filp_of(&t, p, by_open),
            filp_of(&t, p, by_setfd),
        );
        assert_eq!(t.filps[f_kept].count, 2);
        check(&t);

        assert_eq!(exec_in(&mut t, p), Ok(3));
        check(&t);
        for fd in [by_open, by_setfd, by_dup] {
            assert_eq!(resolve_in(&t, p, fd), Err(EBADF), "fd {fd} survived");
        }
        // A sweep that closed everything would take these — and stderr.
        for fd in [0, 1, 2, kept, cleared] {
            assert!(resolve_in(&t, p, fd).is_ok(), "fd {fd} was closed");
        }
        // The filps whose only reference was swept are free; the one shared
        // with a surviving descriptor lost exactly one.
        assert_eq!(t.filps[f_open], Filp::FREE);
        assert_eq!(t.filps[f_setfd], Filp::FREE);
        assert_eq!(t.filps[f_kept].count, 1);
        assert_eq!(console_count(&t), CONSOLE_REFS);

        // A second exec finds nothing left to close.
        let before = t.clone();
        assert_eq!(exec_in(&mut t, p), Ok(0));
        assert_eq!(t, before);
    }

    #[test]
    fn exec_sweeps_one_row_and_a_marked_standard_descriptor_goes_too() {
        let mut t = table();
        let (p, other) = (20, 21);
        let fd = open_in(&mut t, p, file(5), O_RDWR, true).unwrap();
        fork_in(&mut t, p, other).unwrap();
        assert_eq!(set_cloexec_in(&mut t, p, 0, FD_CLOEXEC as u64), Ok(()));
        let filp = filp_of(&t, p, fd);
        assert_eq!(t.filps[filp].count, 2);

        assert_eq!(exec_in(&mut t, p), Ok(2));
        check(&t);
        assert_eq!(resolve_in(&t, p, 0), Err(EBADF));
        assert_eq!(resolve_in(&t, p, fd), Err(EBADF));
        // The other process's copy — close-on-exec too, by inheritance — is
        // not this exec's to close.
        assert_eq!(get_cloexec_in(&t, other, fd), Ok(FD_CLOEXEC));
        assert_eq!(t.filps[filp].count, 1);
        assert_eq!(console_count(&t), CONSOLE_REFS - 1);
    }

    // ----- exit (X2) -------------------------------------------------------------

    #[test]
    fn exit_empties_the_row_and_counts_the_filps_it_freed() {
        let mut t = table();
        let p = 20;
        let a = open_file(&mut t, p, 7);
        open_file(&mut t, p, 8);
        // Two descriptors on one filp: ONE filp freed, not two.
        dup_in(&mut t, p, a, DUP_LOWEST, 0).unwrap();
        dup_in(&mut t, p, a, 12, O_CLOEXEC).unwrap();
        let neighbour = open_file(&mut t, 21, 9);
        check(&t);

        assert_eq!(exit_in(&mut t, p), 2, "filps freed, not descriptors closed");
        check(&t);
        // Emptied — not reset to the default: 0, 1 and 2 are gone too.
        assert_eq!(t.rows[p as usize], [None; NR_FDS]);
        assert_eq!(console_count(&t), CONSOLE_REFS - 3);
        assert_eq!(filps_in_use(&t), 2, "the console and the neighbour's file");
        assert_eq!(resolve_in(&t, 21, neighbour).unwrap().object, file(9));
        assert_eq!(count_of(&t, 21, neighbour), 1);

        // Exiting twice finds an empty row.
        assert_eq!(exit_in(&mut t, p), 0);
        check(&t);
    }

    #[test]
    fn exit_of_a_default_row_frees_nothing() {
        // Every process closes three inherited descriptors when it exits, and
        // that is not worth a line: the console has other holders.
        let mut t = table();
        assert_eq!(exit_in(&mut t, 4), 0);
        assert_eq!(t.rows[4], [None; NR_FDS]);
        assert_eq!(console_count(&t), CONSOLE_REFS - 3);
        check(&t);
    }

    #[test]
    fn exit_frees_nothing_another_process_still_holds() {
        let mut t = table();
        let (a, b) = (20, 21);
        let fd = open_file(&mut t, a, 5);
        let own = open_file(&mut t, a, 6);
        fork_in(&mut t, a, b).unwrap();
        assert_eq!(close_in(&mut t, b, own), Ok(()));
        // `a` holds the last reference to `own`'s filp and one of two to `fd`'s.
        assert_eq!(exit_in(&mut t, a), 1);
        check(&t);
        assert_eq!(resolve_in(&t, b, fd).unwrap().object, file(5));
        assert_eq!(count_of(&t, b, fd), 1);
        assert_eq!(exit_in(&mut t, b), 1);
        check(&t);
        assert_eq!(filps_in_use(&t), 1);
    }

    #[test]
    fn the_last_holder_of_the_console_frees_it_like_any_other_filp() {
        // "Counted exactly like any other": nothing pins the console filp. It
        // cannot happen on a boot — the servers' rows never exit — but the
        // count must be honest all the way down.
        let mut t = table();
        let mut freed = 0;
        for proc_nr in 0..NR_SERVED_PROCS as i32 {
            freed += exit_in(&mut t, proc_nr);
            check(&t);
        }
        assert_eq!(freed, 1, "freed once, by the last row to go");
        assert_eq!(filps_in_use(&t), 0);
    }

    // ----- the temporary bridge --------------------------------------------------

    #[test]
    fn restoring_the_default_after_an_exit_gives_back_a_fresh_row() {
        let mut t = table();
        let p = 20;
        open_file(&mut t, p, 5);
        assert_eq!(close_in(&mut t, p, 1), Ok(()));
        assert_eq!(set_cloexec_in(&mut t, p, 2, FD_CLOEXEC as u64), Ok(()));
        assert_eq!(exit_in(&mut t, p), 1);
        restore_default_in(&mut t, p);
        check(&t);
        assert_eq!(t, table(), "indistinguishable from a row nobody used");
        // Idempotent: a second call adds no reference.
        restore_default_in(&mut t, p);
        assert_eq!(t, table());
    }

    #[test]
    fn restoring_the_default_fills_only_the_empty_standard_descriptors() {
        let mut t = table();
        let p = 20;
        assert_eq!(close_in(&mut t, p, 0), Ok(()));
        assert_eq!(close_in(&mut t, p, 2), Ok(()));
        assert_eq!(open_file(&mut t, p, 5), 0);
        restore_default_in(&mut t, p);
        check(&t);
        assert_eq!(resolve_in(&t, p, 0).unwrap().object, file(5), "left alone");
        assert_eq!(resolve_in(&t, p, 2).unwrap().object, CONSOLE);
        assert_eq!(resolve_in(&t, p, 3), Err(EBADF), "nothing above 2");
        assert_eq!(console_count(&t), CONSOLE_REFS - 1);
    }

    #[test]
    fn restoring_the_default_never_invents_a_console() {
        // With the console filp gone — unreachable on a boot — the entry may
        // have been reused for a file, and a row must not be pointed at it.
        let mut t = table();
        for proc_nr in 0..NR_SERVED_PROCS as i32 {
            exit_in(&mut t, proc_nr);
        }
        let before = t.clone();
        restore_default_in(&mut t, 20);
        assert_eq!(t, before, "free entry");
        let fd = open_file(&mut t, 3, 5);
        assert_eq!(filp_of(&t, 3, fd), CONSOLE_FILP, "the entry was reused");
        let before = t.clone();
        restore_default_in(&mut t, 20);
        assert_eq!(t, before, "somebody's file");
    }

    // ----- everything at once ----------------------------------------------------

    #[test]
    fn the_counts_hold_through_a_life_of_two_generations() {
        // One scripted history touching every operation, with the invariant
        // checked after each step and the counts that matter named as it goes.
        let mut t = table();
        let (shell, kid, grandkid) = (20, 21, 22);
        let step = |t: &Table| check(t);

        // The shell opens a file and redirects stdout onto it.
        let out = open_file(&mut t, shell, 5);
        let f_out = filp_of(&t, shell, out);
        assert_eq!(dup_in(&mut t, shell, out, 1, 0), Ok(1));
        step(&t);
        assert_eq!(close_in(&mut t, shell, out), Ok(()));
        step(&t);
        assert_eq!(
            (t.filps[f_out].count, console_count(&t)),
            (1, CONSOLE_REFS - 1)
        );

        // It forks; the kid inherits the redirection.
        assert_eq!(fork_in(&mut t, shell, kid), Ok(0));
        step(&t);
        assert_eq!(
            (t.filps[f_out].count, console_count(&t)),
            (2, CONSOLE_REFS - 2)
        );

        // The kid opens a private close-on-exec file, saves stdout above 10,
        // marks stdin, and forks a grandkid.
        let private = open_in(&mut t, kid, file(6), O_RDONLY, true).unwrap();
        step(&t);
        let f_private = filp_of(&t, kid, private);
        let saved = dup_from_in(&mut t, kid, 1, 10, true).unwrap();
        step(&t);
        assert_eq!(saved, 10);
        assert_eq!(set_cloexec_in(&mut t, kid, 0, FD_CLOEXEC as u64), Ok(()));
        step(&t);
        assert_eq!(fork_in(&mut t, kid, grandkid), Ok(0));
        step(&t);
        assert_eq!(
            (
                t.filps[f_out].count,
                t.filps[f_private].count,
                console_count(&t)
            ),
            (5, 2, CONSOLE_REFS - 3)
        );

        // The kid execs: `private`, `saved` and stdin go; stdout and stderr stay.
        assert_eq!(exec_in(&mut t, kid), Ok(3));
        step(&t);
        assert_eq!(
            (
                t.filps[f_out].count,
                t.filps[f_private].count,
                console_count(&t)
            ),
            (4, 1, CONSOLE_REFS - 4)
        );
        assert_eq!(get_mode_in(&t, kid, 1), Ok(O_RDWR));
        assert_eq!(resolve_in(&t, kid, 0), Err(EBADF));

        // The new image writes 12 bytes to stdout; everybody's offset moves.
        let stdout = filp_of(&t, kid, 1);
        advance_in(&mut t, stdout, 12);
        step(&t);
        assert_eq!(resolve_in(&t, shell, 1).unwrap().pos, 12);
        assert_eq!(resolve_in(&t, grandkid, saved).unwrap().pos, 12);

        // The grandkid dies holding the last reference to `private`.
        assert_eq!(exit_in(&mut t, grandkid), 1);
        step(&t);
        assert_eq!(t.filps[f_private], Filp::FREE);
        assert_eq!(
            (t.filps[f_out].count, console_count(&t)),
            (2, CONSOLE_REFS - 6)
        );

        // The kid exits; the shell's redirection is intact, at offset 12.
        assert_eq!(exit_in(&mut t, kid), 0);
        step(&t);
        assert_eq!(
            (t.filps[f_out].count, console_count(&t)),
            (1, CONSOLE_REFS - 7)
        );
        assert_eq!(seek_in(&mut t, shell, 1, SEEK_CUR, 0), Ok(12));

        // A new process takes the grandkid's slot by fork and gets the shell's
        // row, not the dead one's.
        assert_eq!(fork_in(&mut t, shell, grandkid), Ok(0));
        step(&t);
        assert_eq!(t.rows[grandkid as usize], t.rows[shell as usize]);
        assert_eq!(
            (t.filps[f_out].count, console_count(&t)),
            (2, CONSOLE_REFS - 5)
        );

        // Everybody goes; the file is freed by whoever is last.
        assert_eq!(exit_in(&mut t, shell), 0);
        step(&t);
        assert_eq!(exit_in(&mut t, grandkid), 1);
        step(&t);
        assert_eq!(filps_in_use(&t), 1);
        assert_eq!(console_count(&t), CONSOLE_REFS - 9);
    }

    // ----- the live static -------------------------------------------------------

    #[test]
    fn the_live_table_round_trips_through_its_wrappers() {
        // The `unsafe` wrappers, exercised once each against the real static
        // — the only thing here that is not covered by the pure helpers, and for
        // that reason **the only test in this module that names `TABLE`**. It
        // holds `&mut` to it; libtest would run any other test touching the
        // static concurrently, and `&`/`&mut` at once is UB no assertion here
        // would see. Uses a high proc number so a future second accessor
        // collides loudly rather than silently sharing proc 0's row.
        let p = NR_SERVED_PROCS as i32 - 1;
        assert_eq!(resolve(p, 1).map(|o| o.object), Ok(CONSOLE));
        assert_eq!(room(p), Ok(()));
        assert_eq!(room(NR_SERVED_PROCS as i32), Err(EBADF));
        let fd = open(p, file(9), O_RDWR, false).expect("a free descriptor");
        assert_eq!(fd, 3);
        let opened = resolve(p, fd).expect("just opened");
        assert_eq!(
            (opened.object, opened.pos, opened.flags),
            (file(9), 0, O_RDWR)
        );
        advance(opened.filp, 7);
        assert_eq!(resolve(p, fd).map(|o| o.pos), Ok(7));
        assert_eq!(seek(p, fd, SEEK_CUR, 1), Ok(8));
        assert_eq!(close(p, fd), Ok(()));
        assert_eq!(resolve(p, fd), Err(EBADF));

        // Slice 7.1's four: `dup`, `fcntl`, `exec`, and `pm_fork` into the
        // row below this one.
        let kept = open(p, file(9), O_RDWR, false).expect("a free descriptor");
        assert_eq!(kept, 3);
        assert_eq!(dup(p, kept, 5, O_CLOEXEC), Ok(5));
        assert_eq!(fcntl(p, 5, F_GETFD, 0), Ok(FD_CLOEXEC));
        assert_eq!(fcntl(p, kept, F_DUPFD, 7), Ok(7));
        assert_eq!(fcntl(p, 9, 999, 0), Err(EBADF), "the descriptor first");
        let child = p - 1;
        let mut parked = ParkTable::new();
        assert!(parked.park(ep(1, child), 0, 0x1000, 8));
        assert_eq!(pm_fork(&mut parked, p, p), Err(EINVAL));
        assert!(parked.any_parked(), "a refused fork unparked the child");
        assert_eq!(pm_fork(&mut parked, p, child), Ok(0));
        assert!(!parked.any_parked());
        assert_eq!(
            resolve(child, 7).map(|o| o.filp),
            resolve(p, kept).map(|o| o.filp),
            "the child shares the parent's open file"
        );
        assert_eq!(fcntl(child, 5, F_GETFD, 0), Ok(FD_CLOEXEC), "flag copied");
        assert_eq!(exec(child), Ok(1), "exactly the close-on-exec one");
        assert_eq!(resolve(child, 5), Err(EBADF));
        assert!(resolve(child, 7).is_ok());
        assert_eq!(exit(child), 0, "the parent still holds the file");
        assert_eq!(exec(p), Ok(1));
        assert_eq!(close(p, 7), Ok(()));
        assert_eq!(close(p, kept), Ok(()));
        assert_eq!(resolve(p, kept), Err(EBADF));

        let leaked = open(p, file(9), O_RDWR, true).expect("a free descriptor");
        assert_eq!(leaked, 3);
        assert_eq!(exit(p), 1, "the one file this row alone held");
        assert_eq!(resolve(p, 1), Err(EBADF), "emptied, not reset");
        restore_default(p);
        assert_eq!(resolve(p, 1).map(|o| o.object), Ok(CONSOLE));
        assert_eq!(resolve(p, leaked), Err(EBADF));
    }
}

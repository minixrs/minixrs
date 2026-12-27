// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs VFS (virtual file system) server — the POSIX write path (slice 5.4)
//! and read path (5.8), plus the grant and console demos slices 5.2 and 5.3 left
//! behind as regression probes.
//!
//! Slice 4.2 stood VFS up as a real boot server: it boots through the SEF
//! framework and publishes its endpoint to DS. Slice 5.2 gave it the granting half
//! of the first cross-address-space copy ([`grant_test`]), and 5.3 made it the
//! first client of the TTY console driver ([`tty_demo`]).
//!
//! Slice 5.4 makes it a *file system* server, in the one sense that matters at
//! this stage: an ordinary user process can now write to a descriptor. See
//! [`do_write`]. Slice 5.8 gives it something to read — a real filesystem behind
//! [`do_open`] / [`do_read`] / [`do_close`], served by MFS.
//!
//! Slice 7.1 makes a descriptor a **reference** to an open file that its
//! holders share (`fd.rs`, `filp.rs`), and adds the four requests that hand
//! references out and take them back: [`do_dup`] and [`do_fcntl`] for a
//! process's own row, [`do_pm_fork`] and [`do_pm_exec`] for PM alone. All four
//! are bookkeeping in VFS's own tables — none sends anything to MFS or to a
//! driver.
//!
//! ## The write path, and its one copy
//!
//! ```text
//! user ──VFS_WRITE{fd,buf,len}──► VFS ──CDEV_WRITE{minor,gid,len,off}──► driver
//!                                  │                                      │
//!                                  └── magic grant: caller's buf ──────────┘
//!                                          (kernel copies, once)
//! ```
//!
//! VFS resolves the descriptor, issues a **magic** (third-party) grant naming the
//! *caller's* buffer with the driver as grantee, and forwards the id. TTY and
//! the virtio console driver safecopy straight out of the caller's address
//! space into their own buffers; the memory driver's `/dev/null` and
//! `/dev/zero` writes issue no `SYS_SAFECOPY` at all — they discard the bytes and reply `len` with no copy,
//! Linux's unmapped-buffer-succeeds behaviour. Either way the bytes never pass
//! through VFS — at most one copy happens, from the process that wrote them to
//! the driver that transmits them, which is the whole point of the D4 grant
//! design.
//!
//! Three properties hold that path together, each of which has its own probe in
//! the boot log:
//!
//! **The grant's owner is the kernel-stamped `m_source`.** VFS holds `SYS_PROC`,
//! which is what makes a magic grant legal for it at all; a caller-supplied owner
//! field would therefore let *any* VFS client aim a privileged cross-address-space
//! copy at a third party's memory. `VFS_WRITE` has no such field. This is slice
//! 5.2/5.3's confused-deputy rule applied to the granting side.
//!
//! **VFS absorbs short writes.** `CDEV_MAX_IO` is a driver staging detail; a
//! `write()` return value is not allowed to expose it. So [`write_all`] re-sends
//! with `offset` advanced until the buffer is out and reports the total.
//!
//! **Every request gets exactly one reply — but not always before the next
//! request is served.** VFS's clients are all inside a SENDREC, so a dropped
//! request blocks the caller forever — TTY's rule, and VFS's. Since slice 6.5
//! there is one request whose reply is *deferred*: a read from a console —
//! the serial one or the virtio one — that finds nothing buffered is
//! **parked** (see "Parking a console read" below) and
//! answered later, from the retry walk. And there is one kind of message that
//! gets no reply at all: a **notification** is not a request, its sender is not
//! in a SENDREC, and answering one would be a stray message to a process that
//! never asked.
//!
//! ## The read path, and its two copies
//!
//! ```text
//! user ──VFS_OPEN{path,len,flags}───► VFS ──SYS_COPY──────────► (the path, into VFS)
//!                                     │
//!                                     └──FS_LOOKUP{path}─────► MFS  → (ino, mode)
//!
//! user ──VFS_READ{fd,buf,len}──► VFS ──FS_READ{ino,gid,len,pos}──► MFS
//!                                 │                                 │
//!                                 └── magic grant: caller's buf ────┘
//! ```
//!
//! **Two copies, not one**, and the difference from the write path above is
//! deliberate: MFS stages a block through its own buffer (device → MFS) before
//! safecopying the requested slice out of it (MFS → caller). A MinixFS read is
//! rarely block-aligned in both the file and the destination, and a *hole* has no
//! device block to copy from at all — so the staging cannot be elided, and this is
//! MINIX 3's own shape. Only the second copy is VFS's grant; the bytes still never
//! pass through VFS.
//!
//! **`SYS_COPY` reads the path, and its source is the kernel-stamped `m_source`.**
//! `SYS_COPY` has no per-target authorization whatsoever, so a payload-supplied
//! source would let any client read any process's memory through VFS. This is the
//! same confused-deputy rule as the granting side, in its sharpest form.
//!
//! **VFS does not loop on read.** It loops on `write` because a driver's staging
//! limit may not reach `write()`'s return value; `read()` is explicitly allowed to
//! return less than asked for, and a file read is short at EOF regardless.
//!
//! A device descriptor reads through `CDEV_READ` against its driver instead of
//! `FS_READ` against MFS, one round, no position (slice 5.11).
//!
//! ## Parking a console read (slice 6.5, decision R2; per driver since 6.6, C10)
//!
//! ```text
//! user ──VFS_READ{fd,buf,len}──► VFS ──CDEV_READ──► drv   → EAGAIN (nothing buffered)
//!   (stays blocked)               └── revoke the grant, park {caller,fd,buf,len}, no reply
//!
//!                                 VFS ◄──NOTIFY──── drv   (input arrived)
//!                                  └──CDEV_READ──► drv    → n, through a fresh grant
//! user ◄────────── n ──────────── VFS                     the reply to the original VFS_READ
//! ```
//!
//! A character driver never withholds a `CDEV_READ` reply: empty is `EAGAIN`,
//! and the driver then owes its caller one `NOTIFY`. VFS neither relays that
//! `EAGAIN` nor waits on it — waiting would stop every file operation in the
//! system behind a keyboard. It records the request in the park table
//! ([`park`]), returns to `RECEIVE` **without replying**, and serves everybody
//! else. The driver's notification runs [`retry_parked`], which asks again on
//! behalf of each reader parked **on that driver**, oldest first, and sends
//! each answer as the reply its reader has been blocked on all along.
//!
//! **Two drivers can say `EAGAIN`** — TTY (the serial console) and `vcon` (the
//! virtio console, `/dev/hvc0`) — and their readers share one park table. A
//! notification speaks for its sender's input only, so the walk it runs
//! **passes over** every read parked on the other driver, leaving it parked,
//! and ends at the first `EAGAIN` its own driver gives ([`retry`] holds the
//! decision). A walk that asked the oldest reader's driver regardless would
//! stop dead whenever that reader belonged to the driver that had *not* just
//! received input.
//!
//! **No grant is held while a read is parked** — the entry is the raw request,
//! and each attempt issues and revokes its own — so a reader nobody types for
//! costs no slot of the grant pool. **VFS parks on the answer, not on the
//! device**: whichever driver says `EAGAIN` has promised a `NOTIFY`.
//!
//! ## Staging an executable (slice 5.9)
//!
//! ```text
//! PM ──VFS_EXEC_STAGE{path}──► VFS ──FS_LOOKUP──► MFS   → (ino, mode, size)
//!                               │
//!                               ├──FS_READ × N──► MFS   → bytes into EXEC_STAGE
//!                               │
//!                               └── direct grant over EXEC_STAGE (CPF_READ) ──► PM
//! ```
//!
//! [`do_exec_stage`] is the one request VFS serves that reads a *whole* file, and
//! the one place a partial transfer is a failure rather than an answer: an ELF
//! cannot be loaded in pieces by a loader with no filesystem. PM hands the
//! resulting grant to `SYS_EXEC`, and the **kernel** reads the ELF through it —
//! so the bytes never pass through PM either, and the kernel gains no filesystem
//! (decision D6).
//!
//! ## What slice 5.8 took away
//!
//! Slice 5.7's `bdev_demo` / `bdev_denials` are **gone**. They existed because
//! there was no other client for the block device and no successful `SAFECOPY_TO`
//! anywhere in the tree; MFS is now the real client, so the whole battery moved
//! there verbatim (`bdev.ds` / `bdev.tail` / `bdev.deny` are `[diag mfs]` lines
//! now). With them went VFS's `rootfs::*` / `BDEV_*` / `SYS_GETINFO` selector imports: VFS is
//! back to knowing nothing about block devices, which is the layering the FS band
//! exists to create.
//!
//! Built as a freestanding aarch64 ELF (see `servers/vfs/user.ld`), packed into
//! the kernel's boot-image archive by `kernel/build.rs`, and loaded into its own
//! per-process AddrSpace at boot by `arch::aarch64::userland::load_boot_server`.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test`: the pure modules (`fd`, `filp`, `desc`, `open`, `rw`, …) carry
// the host tests, and the SEF/IPC glue in this file is QEMU-verified. The
// `_start` shim and panic handler are gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod desc;
mod dev;
mod fd;
mod filp;
mod open;
mod park;
mod retry;
mod rw;
mod stage;

use core::cell::UnsafeCell;

use minixrs_ipc::{ipc_send, ipc_sendrec};
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    BDEV_MINOR_ROOT, CDEV_GRANT_OFF, CDEV_LEN_OFF, CDEV_MAX_IO, CDEV_MINOR_CONSOLE, CDEV_MINOR_KBD,
    CDEV_MINOR_OFF, CDEV_MINOR_ZERO, CDEV_OFFSET_OFF, CDEV_READ, CDEV_WRITE, FS_CREATE,
    FS_GRANT_OFF, FS_INO_OFF, FS_LEN_OFF, FS_LOOKUP, FS_MAX_IO, FS_MODE_OFF, FS_PATH_MAX,
    FS_PATH_OFF, FS_POS_OFF, FS_READ, FS_READSUPER, FS_RQ_BASE, FS_SIZE_OFF,
    FS_SUPER_BLOCK_SIZE_OFF, FS_SUPER_BLOCKS_OFF, FS_SUPER_MINOR_OFF, FS_SUPER_ROOT_OFF, FS_TRUNC,
    FS_WRITE, NR_FS_MSGS, PM_GRANT_TEST, SYS_GETINFO_NAME_LEN, VFS_CLOSE, VFS_DUP,
    VFS_EXEC_GRANT_OFF, VFS_EXEC_MAX, VFS_EXEC_STAGE, VFS_FCNTL, VFS_FD_OFF, VFS_LSEEK,
    VFS_OFFSET_OFF, VFS_OPEN, VFS_PM_EXEC, VFS_PM_EXIT, VFS_PM_EXIT_PROC_OFF, VFS_PM_FORK,
    VFS_POS_OFF, VFS_READ, VFS_WHENCE_OFF, VFS_WRITE,
};
use minixrs_kernel_shared::com::{
    MEM_PROC_NR, MFS_PROC_NR, PM_PROC_NR, TTY_PROC_NR, VCON_PROC_NR, VINPUT_PROC_NR, boot_endpoint,
};
use minixrs_kernel_shared::endpoint::{Endpoint, SELF, endpoint_proc};
use minixrs_kernel_shared::error::{
    EAGAIN, EBADF, EEXIST, EINVAL, EIO, EISDIR, ENAMETOOLONG, ENOENT, ENOSYS, ENOTDIR, ENXIO,
    EPERM, OK,
};
use minixrs_kernel_shared::grant::{CPF_READ, CPF_WRITE, GRANT_INVALID};
use minixrs_kernel_shared::input::KEY_EVENT_SIZE;
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_kernel_shared::rootfs::{
    ROOTFS_DENY_DIR, ROOTFS_DENY_PATH, ROOTFS_MOTD_PATH, ROOTFS_PATTERN_LEN, ROOTFS_PATTERN_PATH,
};
use minixrs_server_rt::{
    GrantPool, SefConfig, buf_addr, diag_fmt, rd_i32, rd_u64, sef_publish_to_ds,
    sef_retrieve_from_ds, sef_startup, sys_copy, wr_i32, wr_u64,
};

use filp::{CharDriver, Object};
use park::ParkTable;
use retry::CharPeers;

// ---------------------------------------------------------------------------
// Slice 6.5: parked console reads (two consoles since 6.6).
// ---------------------------------------------------------------------------

/// What [`do_read`] tells the receive loop to do with the caller.
///
/// A type rather than a reserved errno, because every `i32` is already
/// something a driver or MFS may legitimately answer: a sentinel value would be
/// one relayed reply away from silently dropping a request.
#[cfg_attr(test, allow(dead_code))]
enum ReadOutcome {
    /// Send this `m_type` back now: a byte count (`>= 0`) or a negative errno.
    Reply(i32),
    /// The read is in the park table. **Send nothing** — the caller stays
    /// blocked in its SENDREC until [`retry_parked`] answers it.
    Parked,
}

/// The park table and the four once-per-boot markers that describe it.
///
/// A `main`-frame value handed down by `&mut`, the [`GrantPool`] arrangement —
/// see [`park`]'s module note for why not `fd.rs`'s static. The flags live here
/// rather than in [`ParkTable`] because that module is pure and a marker is not.
#[cfg_attr(test, allow(dead_code))]
struct Parking {
    table: ParkTable,
    /// `[diag vfs] cons.park` has been printed.
    said_park: bool,
    /// `[diag vfs] cons.notify ok` has been printed.
    said_notify: bool,
    /// `[diag vfs] cons.beside ok` has been printed.
    said_beside: bool,
    /// `[diag vfs] cons.other ok` has been printed.
    said_other: bool,
}

#[cfg_attr(test, allow(dead_code))]
impl Parking {
    const fn new() -> Self {
        Self {
            table: ParkTable::new(),
            said_park: false,
            said_notify: false,
            said_beside: false,
            said_other: false,
        }
    }

    /// Park `caller_e`'s read. `false` only if the caller has no slot in the
    /// table, in which case nothing was parked and the caller must be answered.
    ///
    /// The first park of the boot says so: it is the moment a fed boot's input
    /// has somebody waiting for it, which nothing outside VFS can observe.
    fn park(&mut self, caller_e: Endpoint, fd: i32, buf: u64, len: usize) -> bool {
        if !self.table.park(caller_e, fd, buf, len) {
            return false;
        }
        if !self.said_park {
            self.said_park = true;
            diag_fmt(format_args!("cons.park"));
        }
        true
    }

    /// A notification from **TTY** reached the receive loop. The first of a
    /// boot prints `cons.notify ok`.
    ///
    /// Keyed to TTY and to no other notifier: the marker is the proof of the
    /// kernel rule that a pending notification is never the reply to a SENDREC,
    /// and TTY's probe is what arranges the situation it proves. A notification
    /// from the virtio console driver retries its readers and says nothing
    /// here.
    fn console_notified(&mut self) {
        if !self.said_notify {
            self.said_notify = true;
            diag_fmt(format_args!("cons.notify ok"));
        }
    }

    /// A file read just completed. If a read is parked at this moment, that is
    /// the proof VFS did not block on the console — printed once, when it first
    /// becomes true, because VFS is the only process that can know it.
    fn file_read_completed(&mut self) {
        if !self.said_beside && self.table.any_parked() {
            self.said_beside = true;
            diag_fmt(format_args!("cons.beside ok"));
        }
    }

    /// One retry walk passed over a read parked on another driver and then had
    /// an answer for one of its own behind it (slice 6.6, C10). The first time
    /// of a boot prints `cons.other ok`.
    ///
    /// Only VFS can know it happened, and without the line a boot would pass
    /// whenever the two readers happened to park in the other order — or
    /// whenever a walk that stops at the oldest entry happened to find its own
    /// driver's reader there.
    fn answered_behind_another(&mut self) {
        if !self.said_other {
            self.said_other = true;
            diag_fmt(format_args!("cons.other ok"));
        }
    }
}

// ---------------------------------------------------------------------------
// Slice 5.9: the exec staging buffer.
// ---------------------------------------------------------------------------

/// `UnsafeCell`-wrapped static staging buffer for [`do_exec_stage`].
///
/// **It cannot be a `main`-frame local.** A server's stack is 64 KiB
/// (`uspace::USER_STACK_BYTES`), so a 512 KiB frame would still overflow the
/// stack eight times over even at 16 pages. `EXEC_STAGE` stays in `.bss`: the
/// stack grew enough to make a *block* buffer a local again (`fs/mfs`), not
/// enough to make a half-megabyte staging buffer one. The overflow lands in
/// the guard page now rather than walking silently into the mmap arena, but a
/// fault is still a crash — VM turns it into a SIGSEGV, which prints nothing
/// `tests/qemu-boot.forbidden` catches.
///
/// The shape is the usual one for a buffer that cannot be a local:
/// `#[repr(transparent)]` newtype with a hand-written `Sync`.
///
/// `.bss` costs nothing in the image — `elf.rs` allocates `p_memsz` zeroed frames
/// and copies only `p_filesz` — so this buys 512 KiB of address space, not 512 KiB
/// of ELF.
///
/// Unlike MFS's `Blocks`, there is **no capability token and no borrow
/// discipline**, because there is nothing to discipline: VFS never dereferences
/// these bytes. MFS writes into them by safecopy and the kernel reads them
/// through the grant; VFS only ever needs the address — so [`stage_addr`] takes
/// a raw pointer straight to an integer and this crate keeps its `unsafe` block
/// count at zero.
#[repr(transparent)]
struct ExecStage(UnsafeCell<[u8; VFS_EXEC_MAX]>);

// SAFETY: VFS is a single EL0 thread running a straight-line receive loop with
// no interrupt handlers of its own, so there is never a second accessor. Nothing
// in this crate reads or writes the bytes at all — the only use is taking the
// address, which is why there is no `&mut` to serialize.
unsafe impl Sync for ExecStage {}

static EXEC_STAGE: ExecStage = ExecStage(UnsafeCell::new([0u8; VFS_EXEC_MAX]));

/// The staging buffer's address, in the form the grant calls want it.
///
/// Produces no reference: the pointer is cast straight to an integer for
/// `SYS_SETGRANT`, so there is no borrow to alias with anything. Everything that
/// touches the bytes does so through the kernel's own mapping, during a call this
/// server is blocked in.
fn stage_addr() -> u64 {
    EXEC_STAGE.0.get() as *mut u8 as usize as u64
}

/// Bytes VFS grants PM in the slice-5.2 demo.
const GRANT_TEST_LEN: usize = 64;

/// Number of simultaneously outstanding grants VFS can hold. The pool costs
/// `N * 32` bytes of `main`'s frame; 8 covers every path, since a parked
/// console read holds no grant (slice 6.5).
const GRANT_SLOTS: usize = 8;

/// The granted buffer. A `static` (not `static mut`) so it lands in `.rodata`,
/// which the ELF loader maps read-only — exactly right for a `CPF_READ` grant,
/// and it means the kernel's `Prot::writable` check would reject any attempt to
/// safecopy *into* it.
static GRANT_TEST_BUF: [u8; GRANT_TEST_LEN] = grant_test_pattern();

/// A deterministic, non-trivial byte pattern. Deterministic so PM's checksum is
/// a fixed value across runs; non-trivial (not `i`, not a constant) so a copy
/// that lost or duplicated a chunk still changes the sum.
const fn grant_test_pattern() -> [u8; GRANT_TEST_LEN] {
    let mut b = [0u8; GRANT_TEST_LEN];
    let mut i = 0;
    while i < GRANT_TEST_LEN {
        b[i] = (i as u8).wrapping_mul(37).wrapping_add(11);
        i += 1;
    }
    b
}

// ----- Slice 5.3: the CDEV console demo ------------------------------------

/// The line VFS asks TTY to print. In `.rodata` (a `static`, not `static mut`),
/// which the ELF loader maps read-only — exactly right for a `CPF_READ` grant.
static TTY_BANNER: [u8; 35] = *b"minix.rs vfs: hello via CDEV_WRITE\n";

/// Length of the short-write probe: eight bytes past what one `CDEV_WRITE` can
/// carry, so the reply must come back clamped.
const TTY_RULE_LEN: usize = CDEV_MAX_IO + 8;

/// A buffer deliberately longer than [`CDEV_MAX_IO`], whose byte at index
/// `CDEV_MAX_IO - 1` is `\n` — so the *clamped* write renders as exactly one
/// console line. The eight bytes past the clamp spell `TRUNCATE`, which therefore
/// must never appear on the console: if they do, the driver ignored its own limit.
static TTY_RULE: [u8; TTY_RULE_LEN] = tty_rule_pattern();

const fn tty_rule_pattern() -> [u8; TTY_RULE_LEN] {
    let mut b = [b'-'; TTY_RULE_LEN];
    let prefix = b"minix.rs vfs: short-write rule ";
    let mut i = 0;
    while i < prefix.len() {
        b[i] = prefix[i];
        i += 1;
    }
    // Ends the line at the clamp boundary.
    b[CDEV_MAX_IO - 1] = b'\n';
    // Past the clamp: must never reach the console.
    let tail = b"TRUNCATE";
    let mut j = 0;
    while j < tail.len() {
        b[CDEV_MAX_IO + j] = tail[j];
        j += 1;
    }
    b
}

/// ELF entry point. The kernel primes `SP_EL0` before `eret`, so `_start` can
/// dive straight into Rust without setting up a stack itself.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    main()
}

#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    // `sef_startup` learns VFS's endpoint/name and runs `vfs_init`, which
    // publishes VFS's endpoint to DS. The publish SENDREC blocks until DS is in
    // its receive loop — safe at boot (DS's init does no IPC). No signal
    // handling. On startup failure there is no recovery and nothing to print.
    let sef = sef_startup(SefConfig {
        init_fresh: Some(vfs_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        loop {
            core::hint::spin_loop()
        }
    });

    // The grant pool is a `main`-frame value that outlives the receive loop
    // below — it cannot live in `init_fresh`, whose frame is gone by the time a
    // grantee safecopies. (`server-rt` keeps the table as a value rather than a
    // static precisely so it can be owned like this.)
    let mut grants: GrantPool<GRANT_SLOTS> = GrantPool::new();

    // First, before any lookup below — the order is load-bearing (slice 6.6).
    // This is VFS's one `ipc_send` to PM, and it is refused if PM is by then
    // blocked in its `VFS_PM_EXIT` SENDREC to VFS, which happens as soon as a
    // user process dies. Each DS lookup below is a block that lets one run and
    // fault; with four of them the boot stubs' first death won the race every
    // time and PM's four grant markers went missing.
    grant_test(&mut grants);

    // Resolve the four peers once, before serving anyone: every `VFS_WRITE`
    // targets a character driver or MFS, every `VFS_OPEN`/`VFS_READ` targets MFS
    // or a driver, and a DS lookup per request would be a round trip per request
    // for endpoints that cannot change.
    let tty = tty_endpoint();
    let mfs = mfs_endpoint();
    // Slice 5.11: the third peer. `/dev/null` and `/dev/zero` live on the memory
    // driver, so a device read or write needs its endpoint — resolved once, like
    // the other two, for the same reason.
    let mem = mem_endpoint();
    // Slice 6.6: the fourth. `/dev/hvc0` lives on the virtio console driver.
    let vcon = vcon_endpoint();
    // The character drivers travel together from here on; MFS, which is not
    // one, stays its own argument.
    let peers = CharPeers { tty, mem, vcon };

    // The mount, and the one piece of VFS state that outlives a request. `None`
    // until something succeeds; a failure is deliberately **not** cached, so the
    // next `open` retries — see [`ensure_mounted`].
    let mut mount: Option<Mount> = None;

    // The grant over the currently staged executable, revoked when the next
    // `VFS_EXEC_STAGE` replaces it (see [`do_exec_stage`]). A `main`-frame value
    // like the pool itself, because it names a slot in that pool.
    let mut staged: i32 = GRANT_INVALID;

    // Slice 6.5: character-device reads accepted and not yet answered. Empty
    // until a driver first answers `CDEV_READ` with `EAGAIN`.
    let mut parking = Parking::new();

    tty_demo(&mut grants, peers.tty);
    mount_root(&mut mount, mfs);
    exec_stage_selftest(&mut grants, &mut mount, mfs);
    // The FS denial battery runs **last**, and the order is load-bearing: those
    // requests are deliberately malformed, so a peer that wedged on one would
    // take everything after it down. Behind the mount proof, such a wedge
    // localizes to `fs.deny` instead of blacking out 5.2's, 5.3's, and 5.4's
    // markers as well. Do not tidy this prologue into alphabetical order.
    fs_denials(&mut grants, mfs, mount);
    // Slice 5.11: the memory driver's CDEV refusals, last for the same reason.
    mem_denials(&mut grants, peers.mem);
    // Slice 6.8: the keyboard's refusal of anybody but TTY — the newest
    // battery, so the last. It is a blocking call on a fifth peer, which
    // `kernel/build.rs` therefore packs before VFS.
    kbd_denial(&mut grants);

    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        // Capture the caller *first*: it is the reply target, the owner named by
        // a transfer's magic grant, the source of an `open`'s path copy, and the
        // process whose fd table is consulted — and the dispatch below overwrites
        // `msg.m_source` on the way out.
        let caller_e = msg.m_source;

        // A notification is not a request: its sender is not in a SENDREC, so
        // **none is ever replied to**, whoever sent it. This sits before the
        // dispatch precisely so that a `NOTIFY_MESSAGE` can never reach the
        // `_ => ENOSYS` arm and `reply()` below — that would SEND an unasked-for
        // message at a driver. (RS's heartbeat never gets this far:
        // `sef.receive` answers it.)
        //
        // One from a driver that can say `EAGAIN` — TTY or the virtio console
        // — is the R1 "ask again": that driver has input, so the reads parked
        // **on it** are retried (slice 6.6, C10). The source is the
        // kernel-stamped `m_source`, never the payload. Anybody else's — the
        // memory driver's included, which never says `EAGAIN` — is dropped.
        // Acted on or dropped, the `continue` below is reached for every
        // source.
        if msg.m_type == NOTIFY_MESSAGE {
            if let Some(notifier) = peers.notifier(caller_e) {
                if notifier == CharDriver::Tty {
                    // The first one of a boot is TTY's probe (see its main
                    // loop): sent while VFS was inside a SENDREC to TTY, and
                    // required to arrive *here*, through the plain `RECEIVE`,
                    // not as the reply to VFS's next SENDREC to TTY. TTY's
                    // only — see `console_notified`.
                    parking.console_notified();
                }
                retry_parked(&mut parking, &mut grants, peers, notifier);
            }
            continue;
        }

        // A request from `caller_e` proves who holds its proc slot now. A read
        // parked there under another endpoint is a previous occupant's — its
        // exit never reached VFS — and must not be retried against the new
        // occupant's descriptors.
        parking.table.evict_stale(caller_e);

        let rc = match msg.m_type {
            VFS_WRITE => do_write(caller_e, &msg, &mut grants, peers, mfs),
            VFS_OPEN => do_open(caller_e, &msg, &mut mount, mfs),
            VFS_READ => match do_read(caller_e, &msg, &mut grants, &mut parking, peers, mfs) {
                ReadOutcome::Reply(rc) => rc,
                // The one request whose reply is deferred: back to `RECEIVE`
                // with the caller still blocked. `retry_parked` answers it.
                ReadOutcome::Parked => continue,
            },
            VFS_CLOSE => do_close(caller_e, &msg),
            VFS_LSEEK => do_lseek(caller_e, &mut msg),
            VFS_PM_EXIT => do_pm_exit(caller_e, &msg, &mut parking),
            // Slice 7.1: the descriptor requests. The first two act on the
            // caller's own row; the last two are PM's alone.
            VFS_DUP => do_dup(caller_e, &msg),
            VFS_FCNTL => do_fcntl(caller_e, &msg),
            VFS_PM_FORK => do_pm_fork(caller_e, &msg, &mut parking),
            VFS_PM_EXEC => do_pm_exec(caller_e, &msg),
            VFS_EXEC_STAGE => do_exec_stage(
                caller_e,
                &mut msg,
                &mut grants,
                &mut staged,
                &mut mount,
                mfs,
            ),
            // Reply rather than drop (TTY's rule): VFS's clients are all inside a
            // SENDREC, and a dropped request blocks the caller forever. DS can
            // afford to drop one only because nothing SENDRECs it in anger.
            // Notifications never reach this arm — see above.
            _ => ENOSYS,
        };
        reply(caller_e, &mut msg, rc);
    }
}

/// Serve one `VFS_WRITE`. Returns the reply `m_type`: bytes written (`>= 0`), or
/// a negative errno.
///
/// The checks, in order — each is the first thing that can be wrong given the
/// ones before it:
///
/// 1. The descriptor resolves, through the caller's own row of the fd table. The
///    caller is named by the kernel-stamped `m_source`, so a client cannot ask
///    about another process's descriptors.
/// 2. The descriptor is open for writing — else `EBADF` (slice 7.1, X3). Before
///    the length and the buffer are looked at: [`rw::admit`] holds that order.
/// 3. `len < 0` → `EINVAL`. Left unchecked it would widen into a ~16 EiB `u64`
///    byte count for the grant.
/// 4. `len == 0` → `0`, a legal empty write. Deliberately *before* the grant, so
///    a client polling with `len = 0` gets no grant issued at all and cannot use
///    it to probe the granting path. TTY applies the same rule one layer down.
/// 5. The buffer lies in the user address range. This is `user_range_ok`, the
///    no-alignment variant grants use — a `write()` buffer is a byte buffer.
///    Defence in depth rather than the load-bearing gate: the kernel's copy
///    engine walks the caller's page tables and answers `EFAULT` for anything
///    unmapped regardless (D5), which is what makes a bad pointer an errno here
///    instead of a fault in the caller.
///
/// After that shared validation, the resolved descriptor decides where the bytes
/// go: a device descriptor writes to its driver via [`write_all`], one grant
/// covering the whole buffer with a payload `offset` that moves each round; a file
/// descriptor writes to MFS via [`write_file`], a *fresh* grant each round
/// instead, because the FS band has no grant-offset field.
///
/// A file write starts at the **open file's** offset and moves it — the filp's,
/// so every descriptor that references it (a `dup`, a forked child's copy) sees
/// the move. The offset is copied out by the resolve and written back by filp
/// index after the transfer; no borrow of the table is live across the SENDREC.
///
/// Then the grant. `caller_e` is the **kernel-stamped `m_source`** — the one fact
/// in this whole request a client cannot forge. VFS holds `SYS_PROC`, which is
/// what makes a magic grant legal for it; taking the owner from the payload
/// instead would let any VFS client aim a driver's or MFS's privileged
/// `SYS_SAFECOPY` at a third party's address space through VFS. There is no
/// payload field for it, and there must never be one.
#[cfg_attr(test, allow(dead_code))]
fn do_write(
    caller_e: Endpoint,
    msg: &Message,
    grants: &mut GrantPool<GRANT_SLOTS>,
    peers: CharPeers,
    mfs: Endpoint,
) -> i32 {
    let req = rw::parse(msg);

    // The table's borrow ends inside `resolve`: `Open` is a copy of the filp's
    // index, object, offset and access mode, and nothing is held across the
    // SENDRECs below.
    let target = match fd::resolve(endpoint_proc(caller_e).get(), req.fd) {
        Ok(open) => open,
        Err(e) => return e,
    };

    // The access mode first, then the length and the buffer.
    let len = match rw::admit(rw::Direction::Write, target.flags, req.len, req.buf) {
        Ok(len) => len,
        Err(e) => return e,
    };
    if len == 0 {
        // A legal empty write. No grant is issued, so a client polling with
        // `len = 0` cannot use it to probe the granting path.
        return 0;
    }

    // No wildcard arm: a new `Object` variant is a compile error here, to be
    // routed, not a silent fallthrough.
    match target.object {
        Object::CharDev { dev, minor } => {
            // The single-copy hop: the grant names the *caller's* memory, so the
            // kernel moves the bytes from the caller straight into the driver —
            // TTY for the console, the memory driver for `/dev/null`/`/dev/zero`,
            // the virtio console driver for `/dev/hvc0`.
            let driver = peers.endpoint(dev);
            let gid = match grants.grant_magic(driver, caller_e, req.buf, len as u64, CPF_READ) {
                Ok(gid) => gid,
                Err(e) => return e,
            };
            let written = write_all(driver, minor, gid, len);
            let _ = grants.revoke(gid);
            written
        }
        // Slice 5.10a: this arm was `EROFS` from 5.8, defined and refused
        // rather than folded into the closed case precisely so the write path
        // would land in one place. It now writes.
        Object::File { ino } => {
            let written = write_file(mfs, grants, caller_e, ino, req.buf, len, target.pos);
            if written > 0 {
                // Only on real progress: advancing on an error would silently
                // move the offset past bytes nobody wrote. The `do_read`
                // shape. Written back by filp index — the caller is blocked, so
                // the filp it resolved is still the one it holds.
                fd::advance(target.filp, written as u64);
            }
            written
        }
    }
}

/// Drive `CDEV_WRITE` until `len` bytes are out, and report the total.
///
/// This is the IPC half only: every decision about when to stop and what to
/// report lives in [`rw::advance`], which is where its rules are documented and
/// unit-tested. Two of those rules — a driver reporting `0`, and a driver
/// reporting more than it was asked for — are unreachable through a working
/// driver, so keeping them out of this loop is what makes them testable at all.
///
/// `len > 0` on entry (`do_write` returns early on an empty write), so at least
/// one request always goes out and `len - off` is never zero.
#[cfg_attr(test, allow(dead_code))]
fn write_all(driver: Endpoint, minor: i32, gid: i32, len: usize) -> i32 {
    let mut off = 0usize;
    loop {
        let n = cdev_write(driver, minor, gid, (len - off) as i32, off as u64);
        match rw::advance(off, len, n) {
            rw::Step::More(next) => off = next,
            rw::Step::Done(rc) => return rc,
        }
    }
}

// ---------------------------------------------------------------------------
// Slice 5.8: the read path — open, read, close, against MFS.
// ---------------------------------------------------------------------------

/// What `FS_READSUPER` said about the mounted filesystem.
///
/// Deliberately **not** a per-open cache of anything: it holds geometry, not
/// state, and no file's size lives here or anywhere else in VFS. EOF is a read
/// returning `0`, one source of truth — which is exactly what slice 5.10a's
/// writes would have invalidated in a cached size, and did not, because there is
/// none to invalidate.
#[derive(Copy, Clone)]
struct Mount {
    root: i32,
    block_size: i32,
    blocks: i32,
}

/// Resolve MFS's endpoint through DS, falling back to its boot endpoint.
///
/// A copy of [`tty_endpoint`], carrying the same contract: the lookup is the
/// point, but DS publish-before-retrieve is **not** guaranteed by construction —
/// it works because `kernel/build.rs` packs `mfs` before `vfs`. A failed lookup
/// falls back and emits a *distinguishable* line, so the rest of the boot still
/// proves the FS path while the required `fs.ds ok` marker disappears and CI goes
/// red on the ordering regression specifically.
#[cfg_attr(test, allow(dead_code))]
fn mfs_endpoint() -> Endpoint {
    let mut key = [0u8; SYS_GETINFO_NAME_LEN];
    key[0..3].copy_from_slice(b"mfs");
    match sef_retrieve_from_ds(&key) {
        Ok(ep) => {
            diag_fmt(format_args!("fs.ds ok ep={ep}"));
            ep
        }
        Err(rc) => {
            let ep = boot_endpoint(MFS_PROC_NR);
            diag_fmt(format_args!("fs.ds FAIL rc={rc} fallback={ep}"));
            ep
        }
    }
}

/// Resolve the memory driver's endpoint through DS, falling back to its boot
/// endpoint (slice 5.11). [`tty_endpoint`]'s contract, third copy: the DS chain
/// `ds < tty < memory < mfs < vfs` is packing order in `kernel/build.rs`, and a
/// failed lookup keeps every device marker alive while `mem.ds ok` disappears.
#[cfg_attr(test, allow(dead_code))]
fn mem_endpoint() -> Endpoint {
    let mut key = [0u8; SYS_GETINFO_NAME_LEN];
    key[0..6].copy_from_slice(b"memory");
    match sef_retrieve_from_ds(&key) {
        Ok(ep) => {
            diag_fmt(format_args!("mem.ds ok ep={ep}"));
            ep
        }
        Err(rc) => {
            let ep = boot_endpoint(MEM_PROC_NR);
            diag_fmt(format_args!("mem.ds FAIL rc={rc} fallback={ep}"));
            ep
        }
    }
}

/// Resolve the virtio console driver's endpoint through DS, falling back to its
/// boot endpoint (slice 6.6, C4). [`tty_endpoint`]'s contract, fourth copy.
///
/// `vcon` publishes its name unconditionally — with no working device it stays
/// up and answers `ENXIO` — so, unlike `vblk`'s, a miss here carries no meaning
/// and is a failure: the fallback keeps `/dev/hvc0` routed to the process in
/// slot 12, which is always there to answer, while `vcon.ds ok` disappears. The
/// chain is packing order in `kernel/build.rs` again (`vcon` before `vfs`).
#[cfg_attr(test, allow(dead_code))]
fn vcon_endpoint() -> Endpoint {
    let mut key = [0u8; SYS_GETINFO_NAME_LEN];
    key[0..4].copy_from_slice(b"vcon");
    match sef_retrieve_from_ds(&key) {
        Ok(ep) => {
            diag_fmt(format_args!("vcon.ds ok ep={ep}"));
            ep
        }
        Err(rc) => {
            let ep = boot_endpoint(VCON_PROC_NR);
            diag_fmt(format_args!("vcon.ds FAIL rc={rc} fallback={ep}"));
            ep
        }
    }
}

/// Mount the root filesystem if it is not mounted already.
///
/// **A failure is not cached.** `mount` stays `None`, so the next `open` tries
/// again — which is what makes the boot-time attempt below a *report* rather than
/// a commitment, and what lets VFS survive coming up before MFS has finished its
/// own device bring-up. MFS re-reads the superblock on every `FS_READSUPER`, so a
/// retry is a real retry rather than a replay of a cached answer.
#[cfg_attr(test, allow(dead_code))]
fn ensure_mounted(mount: &mut Option<Mount>, mfs: Endpoint) -> Result<Mount, i32> {
    if let Some(m) = *mount {
        return Ok(m);
    }
    let m = fs_readsuper(mfs, BDEV_MINOR_ROOT)?;
    *mount = Some(m);
    Ok(m)
}

/// Mount at boot and announce the geometry.
///
/// The numbers are MFS's, arriving over a real `FS_READSUPER` round trip rather
/// than being read out of MFS's own boot-time decode — so this marker and MFS's
/// `mount ok` are independent statements, and a broken FS band shows up here while
/// MFS's own line stays green.
#[cfg_attr(test, allow(dead_code))]
fn mount_root(mount: &mut Option<Mount>, mfs: Endpoint) {
    match ensure_mounted(mount, mfs) {
        Ok(m) => diag_fmt(format_args!(
            "fs.mount ok root={} bs={} blocks={}",
            m.root, m.block_size, m.blocks
        )),
        Err(rc) => diag_fmt(format_args!("fs.mount FAIL rc={rc}")),
    }
}

/// Serve one `VFS_OPEN`. Returns the reply `m_type`: the new descriptor (`>= 0`),
/// or a negative errno.
///
/// The checks, in order — each is the first thing that can be wrong given the
/// ones before it:
///
/// 1. The path's length and buffer are sane ([`open::validate`]). Length first,
///    so a malformed request never reaches the copy.
/// 2. The flags are sane ([`open::validate_flags`]).
/// 3. The path bytes copy in. **This is the first live consumer of decision D4's
///    "`SYS_COPY` for small control-plane reads" sentence**, and the
///    confused-deputy rule in its sharpest form: `SYS_COPY` has *no per-target
///    authorization at all* — the caller's `k_call_mask` bit is the whole check —
///    so a payload-supplied source process would let any client read any process's
///    memory through VFS. The source is `caller_e`, the kernel-stamped `m_source`,
///    and there is no payload field for it.
/// 4. The device table ([`dev::lookup`]) is checked. A hit opens an
///    [`Object::CharDev`] straight away — **before the mount is consulted** — because
///    a device open must not need a filesystem; `O_CREAT`/`O_TRUNC` are ignored
///    on a hit, Linux's behaviour for a device node (slice 5.11, Z6).
/// 5. Something is mounted (retried here, not cached — see [`ensure_mounted`]).
/// 6. MFS resolves the path — a hit optionally through [`open::classify`], a miss
///    with `O_CREAT` through [`fs_create`] instead — and the mode becomes either
///    an object to open or an errno. **A create is sent only once
///    [`fd::room`] has said the open it is for will be given a descriptor and
///    an open file**: a full row is `EMFILE` and a full open-file table is
///    `ENFILE` *before* `FS_CREATE`, so neither comes back with a new, empty
///    file left on the disk. Nothing is reserved — VFS serves nobody else
///    while it waits on MFS and the caller is blocked here, so the answer
///    still holds at step 7 ([`fd::room_in`] has the argument and the test
///    that the two steps cannot disagree).
/// 7. A new open file lands at the caller's lowest free descriptor — counted
///    from 0 (slice 7.1, X6). `EMFILE` when the row is full, `ENFILE` when the
///    open-file table is; for a file this open created, step 6 has already
///    ruled both out.
/// 8. `O_TRUNC` on an existing hit runs [`fs_trunc`] **last**, with the descriptor
///    already allocated and handed back if it fails. An `EMFILE` or an `ENFILE`
///    must not come back with the file already emptied.
///
/// The path buffer is a **local**, not a static: it is 64 bytes, it is written
/// into by the kernel's copy, and it must not be shared between requests.
///
/// **What the open file and the descriptor remember** (slice 7.1): the access
/// mode goes into the filp, where `read` and `write` enforce it and `F_GETFL`
/// reports it; `O_CLOEXEC` goes onto the descriptor. Both on a device node
/// exactly as on a file. `O_CREAT` and `O_TRUNC` are consumed here at open time
/// by definition, and every other bit is refused by [`open::validate_flags`].
#[cfg_attr(test, allow(dead_code))]
fn do_open(caller_e: Endpoint, msg: &Message, mount: &mut Option<Mount>, mfs: Endpoint) -> i32 {
    let req = open::parse(msg);
    let len = match open::validate(req.len, req.path) {
        Ok(len) => len,
        Err(e) => return e,
    };
    let flags = match open::validate_flags(req.flags) {
        Ok(flags) => flags,
        Err(e) => return e,
    };

    let mut path = [0u8; FS_PATH_MAX];
    let rc = sys_copy(
        caller_e,
        req.path,
        SELF,
        buf_addr(&mut path[..len]),
        len as u64,
    );
    if rc != OK {
        // Verbatim: `EFAULT` (the caller's buffer is not mapped) is the client's
        // bug, and flattening it would hide which of its two pointers was wrong.
        return rc;
    }

    // Slice 5.11 (Z6): device nodes are answered here — after the path is in,
    // **before** the mount is consulted, because a device open must not need a
    // filesystem. `O_CREAT` and `O_TRUNC` are ignored on a hit, Linux's behaviour
    // for a device node: creating an existing name is a plain open, and
    // truncating a device has no meaning. Every other flag rule already ran.
    // The access mode and `O_CLOEXEC` are recorded for a device node exactly as
    // for a file (slice 7.1, X3 and X4).
    if let Some(node) = dev::lookup(&path[..len]) {
        return match fd::open(
            endpoint_proc(caller_e).get(),
            node,
            flags.mode,
            flags.cloexec,
        ) {
            Ok(fd) => fd,
            Err(e) => e,
        };
    }

    if let Err(e) = ensure_mounted(mount, mfs) {
        return e;
    }

    let proc_nr = endpoint_proc(caller_e).get();

    // `O_CREAT` is reached only when the lookup says `ENOENT`, so a create that
    // races nothing still hears `EEXIST` from MFS if the file appeared in
    // between — the strict answer, which is also what `O_EXCL` will need.
    //
    // **Room first, then the create.** A caller whose row or whose system's
    // open-file table is full hears `EMFILE` / `ENFILE` here, with nothing
    // created: asked the other way round, the open would fail and leave a new
    // empty file behind it. Only this arm asks — an open of a file that exists
    // changes nothing before `fd::open` below, which gives the same answer.
    let (ino, mode, created) = match fs_lookup(mfs, &path[..len]) {
        Ok((ino, mode, _size)) => (ino, mode, false),
        Err(e) if e == ENOENT && flags.create => {
            if let Err(e) = fd::room(proc_nr) {
                return e;
            }
            match fs_create(mfs, &path[..len]) {
                Ok((ino, mode, _size)) => (ino, mode, true),
                Err(e) => return e,
            }
        }
        Err(e) => return e,
    };

    // `classify` runs **before** `FS_TRUNC` is sent, which is what keeps
    // `O_TRUNC` on a directory from ever reaching MFS — where MFS's own `EISDIR`
    // guard would be the only thing between a probe and a freed directory.
    let kind = match open::classify(mode) {
        Ok(kind) => kind,
        Err(e) => return e,
    };

    // **The descriptor is allocated before `FS_TRUNC` runs.** A full row is
    // `EMFILE` and a full open-file table is `ENFILE`, and a caller that hears
    // its `open` failed has no reason to believe anything changed — so emptying
    // the file first and *then* refusing the descriptor would destroy its
    // contents behind a failure. Linux orders it this way for the same reason.
    let fd = match kind {
        // `classify` decides the *kind* of object; the inode is filled in
        // here, because this is the layer that knows it.
        Object::File { .. } => {
            match fd::open(proc_nr, Object::File { ino }, flags.mode, flags.cloexec) {
                Ok(fd) => fd,
                Err(e) => return e,
            }
        }
        // Not reachable — `classify` returns only `File` or an error, and the
        // device arm lives above, before the mount — but named rather than
        // wildcarded, so a new `Object` variant is a compile error here and
        // not a silent `EINVAL`.
        Object::CharDev { .. } => return EINVAL,
    };

    // `O_CREAT | O_TRUNC` on a missing file takes the create arm and stops there:
    // a freshly created file is already empty, so truncating it would be a second
    // round trip to reach the state it is in.
    //
    // The converse of the ordering above still holds: a truncate that fails hands
    // the descriptor back before returning, so the caller is never left holding
    // one onto a half-truncated file — and the filp it was the only reference
    // to is freed with it. `close` cannot fail on a descriptor allocated just
    // above, and its errno would say nothing about why the open did.
    if flags.truncate && !created {
        let rc = fs_trunc(mfs, ino as i32);
        if rc != OK {
            let _ = fd::close(proc_nr, fd);
            return rc;
        }
    }

    fd
}

/// Serve one `VFS_READ`. Returns [`ReadOutcome::Reply`] with the reply `m_type`
/// — bytes read (`>= 0`, `0` is EOF), or a negative errno — or
/// [`ReadOutcome::Parked`] when the caller must be left blocked.
///
/// **VFS does not loop here, and that asymmetry with [`do_write`] is the design.**
/// `write()` may not expose a driver's staging limit, so `write_all` re-sends
/// until the buffer is out; `read()` is explicitly allowed to return less than
/// asked for, and a file read is short at EOF regardless. So one round trip, and
/// the count MFS reports is the count the client hears.
///
/// The grant is **fresh, and covers exactly the bytes this round moves** — which
/// is what lets `FS_READ` have no grant-offset field at all. It carries
/// `CPF_WRITE` because the bytes travel *into* the caller's buffer, and it is a
/// **magic** grant naming the caller as owner, so MFS safecopies straight into the
/// caller's address space and VFS never touches the data. Owner is the
/// kernel-stamped `m_source`; there is no payload field for it and there must
/// never be one.
///
/// A device descriptor takes the same shape against its driver, with `CDEV_READ`
/// in place of `FS_READ` and no position to advance — and one more outcome. A
/// driver with nothing buffered — TTY, or the virtio console — answers
/// **`EAGAIN`** at once and owes a `NOTIFY` (slice 6.5, R1). That answer is
/// never relayed: the grant is revoked, the raw request is parked, and the
/// caller hears nothing until [`retry_parked`] has a
/// real answer for it (R2). Every check above the driver call still runs first,
/// so a malformed read is refused and never parked.
///
/// **The access mode is checked first** (slice 7.1, X3): a read through a
/// write-only descriptor is `EBADF`, before the length and the buffer are
/// looked at ([`rw::admit`] holds the order) — and so before anything is
/// parked. A file read starts at the **open file's** offset and moves it, for
/// every descriptor that references that filp.
#[cfg_attr(test, allow(dead_code))]
fn do_read(
    caller_e: Endpoint,
    msg: &Message,
    grants: &mut GrantPool<GRANT_SLOTS>,
    parking: &mut Parking,
    peers: CharPeers,
    mfs: Endpoint,
) -> ReadOutcome {
    let req = rw::parse(msg);
    let proc_nr = endpoint_proc(caller_e).get();

    // The table's borrow ends inside `resolve`: `Open` is `Copy` — the filp's
    // index and a copy of its object, offset and access mode — so nothing is
    // held across the SENDREC below. That is the rule `fd.rs`'s module note
    // states, and this is the call site it is about.
    let target = match fd::resolve(proc_nr, req.fd) {
        Ok(open) => open,
        Err(e) => return ReadOutcome::Reply(e),
    };

    // The access mode first, then the length and the buffer.
    let len = match rw::admit(rw::Direction::Read, target.flags, req.len, req.buf) {
        Ok(len) => len,
        Err(e) => return ReadOutcome::Reply(e),
    };
    if len == 0 {
        // A legal empty read. No grant is issued, so a client polling with
        // `len = 0` cannot use it to probe the granting path.
        return ReadOutcome::Reply(0);
    }

    // No wildcard arm: a new `Object` variant is a compile error here (the
    // `do_write` shape).
    match target.object {
        Object::File { ino } => {
            let gid = match grants.grant_magic(mfs, caller_e, req.buf, len as u64, CPF_WRITE) {
                Ok(gid) => gid,
                Err(e) => return ReadOutcome::Reply(e),
            };
            let n = fs_read(mfs, ino as i32, gid, len as i32, target.pos);
            let _ = grants.revoke(gid);

            if n > 0 {
                // Only on real progress: advancing on an error or on EOF would
                // silently move the offset past bytes nobody read. Written back
                // by filp index: the caller is blocked, so the filp it resolved
                // is still the one it holds.
                fd::advance(target.filp, n as u64);
            }
            if n >= 0 {
                // A file read MFS really served (EOF included), possibly beside
                // a parked console read — which is the thing to say out loud.
                parking.file_read_completed();
            }
            ReadOutcome::Reply(n)
        }
        Object::CharDev { dev, minor } => {
            // One round, no loop (the `FS_READ` stance: a short read is legal),
            // and no `fd::advance` — a character device has no position.
            // Slice 5.11 (Z7): routed to its driver, TTY included — the answer
            // is the driver's, never VFS's guess about it — with one exception
            // since slice 6.5: `EAGAIN`, which is never relayed.
            let driver = peers.endpoint(dev);
            let gid = match grants.grant_magic(driver, caller_e, req.buf, len as u64, CPF_WRITE) {
                Ok(gid) => gid,
                Err(e) => return ReadOutcome::Reply(e),
            };
            let n = cdev_read(driver, minor, gid, len as i32, 0);
            // Revoked whatever the answer was: **no grant is held while a read
            // is parked**. The retry issues its own.
            let _ = grants.revoke(gid);
            if n != EAGAIN {
                return ReadOutcome::Reply(n);
            }
            // Nothing buffered, and the driver now owes VFS a `NOTIFY`. Park on
            // the answer, whoever gave it; VFS does not special-case the
            // console. The park happens before VFS's next `RECEIVE`, so the
            // notification cannot be seen ahead of the entry it is for — and
            // the kernel never hands it over as the reply to a SENDREC VFS
            // makes in between (spec R9).
            if parking.park(caller_e, req.fd, req.buf, len) {
                ReadOutcome::Parked
            } else {
                // Unreachable: `fd::resolve` already refused any caller without
                // a row, and the two tables are sized alike. If it ever is
                // reached, the caller gets the errno `fd.rs` gives a process it
                // has no row for — an unparked read left unanswered would hang.
                ReadOutcome::Reply(EBADF)
            }
        }
    }
}

/// Retry the reads parked on `notifier`, oldest first, on that driver's
/// notification (slice 6.5, R2; per driver since 6.6, C10).
///
/// The parked reads are taken in sequence order, and [`retry::step`] decides
/// each one from what its descriptor resolves to **now**:
///
/// - **Another driver's reader is passed over.** The entry stays parked,
///   untouched — no grant, no request, no reply — and the walk goes on to the
///   next. That driver's own notification will come for it.
/// - **The notifier's reader is asked for**: a **fresh** magic grant naming the
///   parked endpoint as owner, `CDEV_READ`, revoke. Then one of two things.
///   - **Any answer but `EAGAIN`** — a count or an error — is the reply to that
///     reader's original `VFS_READ`. The entry is freed, the reply is sent, and
///     the walk moves on.
///   - **The first `EAGAIN` ends the walk.** The notifier is empty again, and
///     that refusal re-armed its waiter, so its next byte brings its next
///     notification. Asking on behalf of its readers further back would only
///     collect the same answer. A spurious notification therefore costs one
///     round and nothing more, and VFS never spins on `EAGAIN` — per driver.
/// - **A descriptor that is no longer a character device** is answered `EBADF`
///   and freed, whichever driver's walk finds it (it cannot be closed while its
///   owner is blocked, but the check is free).
///
/// One more outcome never reaches the driver: a grant that could not be issued
/// replies its own errno, verbatim, and frees. It cannot be mistaken for the
/// driver's `EAGAIN`, whatever value it carries: only a `CDEV_READ` reply ends
/// the walk.
///
/// The entry is freed **before** the reply goes out, so the table never holds
/// an entry for a process that has been released to send its next request. The
/// reply is addressed to the *stored* endpoint, generation included; if that
/// process is gone the send fails and is ignored, like every other reply.
///
/// **It terminates.** Every pass of the loop does exactly one of three things:
/// frees the entry it looked at; leaves it and moves the cursor `after` to its
/// sequence number, which is strictly greater than the cursor was
/// ([`ParkTable::oldest_after`] returns only entries past it); or returns.
/// Nothing parks during a walk, so the table only shrinks and no sequence
/// number changes under the cursor.
///
/// The first walk of a boot that passes over another driver's reader and then
/// gets a real answer from the notifier for one behind it prints
/// `cons.other ok` — see [`Parking::answered_behind_another`]. An `EBADF` or a
/// grant errno is not such an answer: the marker is about the notifier being
/// *asked*, past an entry that a stop-at-the-oldest walk would have asked
/// instead.
#[cfg_attr(test, allow(dead_code))]
fn retry_parked(
    parking: &mut Parking,
    grants: &mut GrantPool<GRANT_SLOTS>,
    peers: CharPeers,
    notifier: CharDriver,
) {
    let mut walk = retry::Walk::new();
    // The sequence number of the last entry left parked; `None` until one is.
    let mut after: Option<u64> = None;
    // `oldest_after` returns a copy, so no borrow of the table is live across
    // the SENDREC below.
    while let Some(parked) = parking.table.oldest_after(after) {
        let proc_nr = endpoint_proc(parked.endpoint).get();
        // `resolve` returns a copy too: the fd table's borrow ends here. Only
        // the object decides the step; the access mode was judged before the
        // read was parked and cannot have changed under a blocked caller.
        let resolved = fd::resolve(proc_nr, parked.fd).map(|open| open.object);
        let rc = match retry::step(notifier, resolved) {
            retry::Step::Skip => {
                // Another driver's reader. It stays, and the walk never looks
                // at it — or at anything older — again.
                walk.pass_over();
                after = Some(parked.seq);
                continue;
            }
            retry::Step::Reply(rc) => rc,
            retry::Step::Ask { dev, minor } => {
                let driver = peers.endpoint(dev);
                match grants.grant_magic(
                    driver,
                    parked.endpoint,
                    parked.buf,
                    parked.len as u64,
                    CPF_WRITE,
                ) {
                    Ok(gid) => {
                        let n = cdev_read(driver, minor, gid, parked.len as i32, 0);
                        let _ = grants.revoke(gid);
                        if n == EAGAIN {
                            // Still parked, still grant-free; this driver will
                            // notify again.
                            return;
                        }
                        if walk.answered_behind_another() {
                            parking.answered_behind_another();
                        }
                        n
                    }
                    Err(e) => e,
                }
            }
        };

        if !parking.table.free(proc_nr) {
            // Cannot happen — `oldest_after` just returned this slot's entry —
            // but a walk that could not remove an entry it has answered would
            // meet it again for ever.
            return;
        }
        let mut m = Message {
            m_source: 0,
            m_type: 0,
            payload: [0u8; 96],
        };
        reply(parked.endpoint, &mut m, rc);
    }
}

/// Serve one `VFS_EXEC_STAGE`. Returns the reply `m_type`: the staged byte count
/// (`> 0`), or a negative errno. On success the grant id is written to
/// [`VFS_EXEC_GRANT_OFF`] of the *cleared* reply payload.
///
/// This is VFS's half of exec-from-FS (slice 5.9, decision D6). PM asks for a
/// path; VFS reads the whole file into [`EXEC_STAGE`] and direct-grants it back,
/// so PM can name that grant in `SYS_EXEC` and the kernel can read the ELF
/// through it. **The bytes never pass through PM**, and the kernel gains no
/// filesystem — which is the whole point of doing it this way rather than
/// teaching `do_exec` to read a device.
///
/// The checks, in order — each is the first thing that can be wrong given the
/// ones before it:
///
/// 1. **The caller is PM.** Nothing else has any business asking VFS to stage an
///    image, and this is the one guard whose only exercise is a probe (the battery sends
///    the request directly, from `exec_denials`). PM never exits, so its boot
///    endpoint is stable — the same assumption RS already makes about `CLOCK`.
/// 2. The path parses ([`stage::parse_path`]): absolute, terminated, non-empty.
/// 3. Something is mounted (retried here, not cached — see [`ensure_mounted`]).
/// 4. The path resolves, and [`open::classify`] refuses a directory. A `read` on
///    one would answer `EISDIR` a step later; saying so here is the POSIX shape.
/// 5. The size fits ([`stage::stage_len`]).
///
/// Then the read loop, and then the grant. **The grantee is the kernel-stamped
/// `m_source`** — there is no payload field for it and there must never be one,
/// the rule every grant-issuing site in this tree follows.
///
/// `staged` carries the previous request's grant id so it can be revoked first.
/// That does two things at once: it frees the pool slot (or the eighth exec would
/// answer `ENOMEM`), and it kills the old id, so a PM holding a stale one cannot
/// re-read a buffer that now contains a different program.
#[cfg_attr(test, allow(dead_code))]
fn do_exec_stage(
    caller_e: Endpoint,
    msg: &mut Message,
    grants: &mut GrantPool<GRANT_SLOTS>,
    staged: &mut i32,
    mount: &mut Option<Mount>,
    mfs: Endpoint,
) -> i32 {
    if caller_e != boot_endpoint(PM_PROC_NR) {
        return EPERM;
    }
    let path = match stage::parse_path(msg) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if let Err(e) = ensure_mounted(mount, mfs) {
        return e;
    }
    // `path` borrows `msg`; everything below marshals into its own message, and
    // the payload is not rewritten until the reply is built.
    let (ino, mode, size) = match fs_lookup(mfs, path.as_bytes()) {
        Ok(found) => found,
        Err(e) => return e,
    };
    if let Err(e) = open::classify(mode) {
        return e;
    }
    let len = match stage::stage_len(size) {
        Ok(len) => len,
        Err(e) => return e,
    };

    // Retire the previous stage before allocating anything for this one.
    if *staged != GRANT_INVALID {
        let _ = grants.revoke(*staged);
        *staged = GRANT_INVALID;
    }

    if let Err(e) = read_whole(grants, mfs, ino as i32, len) {
        return e;
    }

    let gid = match grants.grant_direct(caller_e, stage_addr(), len as u64, CPF_READ) {
        Ok(gid) => gid,
        // Verbatim: `ENOMEM` (VFS is out of grant slots) and a `SYS_SETGRANT`
        // failure are different problems, and neither is PM's fault.
        Err(e) => return e,
    };
    *staged = gid;

    // The request's payload still holds the path, so the reply is built from a
    // cleared one rather than written over it — a leftover path byte in a reply
    // field is the kind of thing that reads as a valid grant id.
    msg.payload = [0u8; 96];
    wr_i32(msg, VFS_EXEC_GRANT_OFF, gid);
    len as i32
}

/// Fill the first `len` bytes of [`EXEC_STAGE`] from inode `ino`, one `FS_MAX_IO`
/// round at a time.
///
/// **A short stream is `EIO`, not a short stage.** Everywhere else in this file a
/// partial transfer is a legitimate answer — `read()` may return less than asked
/// for, and `write()` loops precisely so it does not have to. Here neither
/// applies: an ELF cannot be loaded in pieces by a loader with no filesystem, so
/// a file that stopped early is a file that cannot be run, and reporting the
/// bytes moved would hand `do_exec` a truncated image to fail on with a worse
/// errno.
///
/// The loop itself is [`rw::advance`], unchanged — its four rules are
/// direction-agnostic, and "a peer reporting 0" is exactly the early end this has
/// to catch. The grant is **fresh per round and covers exactly that round's
/// bytes**, which is what lets `FS_READ` have no grant-offset field: the offset
/// lives in the address VFS grants, not in the request.
#[cfg_attr(test, allow(dead_code))]
fn read_whole(
    grants: &mut GrantPool<GRANT_SLOTS>,
    mfs: Endpoint,
    ino: i32,
    len: usize,
) -> Result<(), i32> {
    let base = stage_addr();
    let mut off = 0usize;
    let moved = loop {
        let want = (len - off).min(FS_MAX_IO);
        // `checked_add` rather than `+`: servers ship with `overflow-checks =
        // false`, so an offset arithmetic bug would wrap silently in the shipped
        // binary while panicking under `cargo test`.
        let addr = base.checked_add(off as u64).ok_or(EINVAL)?;
        let gid = grants.grant_direct(mfs, addr, want as u64, CPF_WRITE)?;
        let n = fs_read(mfs, ino, gid, want as i32, off as u64);
        let _ = grants.revoke(gid);

        match rw::advance(off, len, n) {
            rw::Step::More(next) => off = next,
            rw::Step::Done(rc) => break rc,
        }
    };
    if moved < 0 {
        // An error before any progress: relayed verbatim, so `EPERM` (a bad
        // grant) and `EFAULT` (an unmapped buffer) stay distinguishable.
        return Err(moved);
    }
    if moved as usize != len {
        return Err(EIO);
    }
    Ok(())
}

/// Serve one `VFS_CLOSE`. Returns `OK` or `EBADF`.
///
/// `rw::parse` reads the descriptor from the same offset `read` and `write` use,
/// which is the whole payload; the other two fields are ignored rather than
/// validated, because a `close` that refused a nonzero `len` would be inventing a
/// rule the request does not have.
///
/// The descriptor's reference to its open file is dropped, and the filp is
/// freed if that was the last one (slice 7.1) — a `dup` or a forked child's
/// copy keeps the file open. Nothing is sent to MFS either way: it keeps no
/// per-open state, so there is no node to put back — which is why the FS band
/// has no `PUTNODE`.
#[cfg_attr(test, allow(dead_code))]
fn do_close(caller_e: Endpoint, msg: &Message) -> i32 {
    let req = rw::parse(msg);
    match fd::close(endpoint_proc(caller_e).get(), req.fd) {
        Ok(()) => OK,
        Err(e) => e,
    }
}

/// Serve one `VFS_LSEEK`. Returns `OK` (the new position is in the reply payload
/// at [`VFS_POS_OFF`] as a `u64`), or `EBADF` / `ESPIPE` / `EINVAL`.
///
/// Pure bookkeeping in the open-file table — nothing is sent to MFS, which keeps
/// no per-open state. The offset moved is the **filp's**, so every descriptor
/// that references it moves with it. `reply()` overwrites only `m_type`/`m_source`, so the
/// position written here survives to the caller.
#[cfg_attr(test, allow(dead_code))]
fn do_lseek(caller_e: Endpoint, msg: &mut Message) -> i32 {
    let fd = rd_i32(msg, VFS_FD_OFF);
    let whence = rd_i32(msg, VFS_WHENCE_OFF);
    // The wire carries a signed 64-bit offset; `rd_u64` is the same 8 bytes.
    let offset = rd_u64(msg, VFS_OFFSET_OFF) as i64;
    match fd::seek(endpoint_proc(caller_e).get(), fd, whence, offset) {
        Ok(pos) => {
            wr_u64(msg, VFS_POS_OFF, pos);
            OK
        }
        Err(e) => e,
    }
}

/// Serve one `VFS_PM_EXIT`: PM reports `payload[0..4]` (an endpoint) is gone, so
/// empty its descriptor row — every descriptor closed, the standard three
/// included. `EPERM` unless the kernel-stamped sender is PM (the
/// [`do_exec_stage`] check).
///
/// **`pm-exit freed=N` is printed only when the exit freed N > 0 open files** —
/// filps this process held the *last* reference to, which is a file its final
/// holder never closed. Not descriptors closed: every process closes three
/// inherited ones when it exits, and a file a parent or a child still holds
/// stays open. So a run in which nothing leaks is silent (slice 7.1, X2; the
/// line was `pm-exit reset closed=N` until then, counting descriptors).
///
/// **A parked read goes first** (slice 6.5): the process may have died blocked
/// in a console `read()`, and an entry left behind would have VFS reply to a
/// dead endpoint — or, once the slot is recycled, retry the read against the
/// next occupant's descriptors. Freed before the row is emptied, so there is no
/// moment at which a parked entry points at a row that is already somebody
/// else's.
///
/// **The row is left empty.** Nothing is put back for the next process to
/// take this proc number: it arrives by fork, and PM's `VFS_PM_FORK` gives it
/// its parent's descriptors before it can run ([`do_pm_fork`]).
#[cfg_attr(test, allow(dead_code))]
fn do_pm_exit(caller_e: Endpoint, msg: &Message, parking: &mut Parking) -> i32 {
    if caller_e != boot_endpoint(PM_PROC_NR) {
        return EPERM;
    }
    let target = rd_i32(msg, VFS_PM_EXIT_PROC_OFF);
    let proc_nr = endpoint_proc(target).get();
    parking.table.free(proc_nr);
    let freed = fd::exit(proc_nr);
    if freed > 0 {
        diag_fmt(format_args!("pm-exit freed={freed}"));
    }
    OK
}

/// Serve one `VFS_DUP` — `dup2` and `dup3` (slice 7.1, X5). Returns the reply
/// `m_type`: the new descriptor (`>= 0`), or a negative errno.
///
/// The new descriptor is another reference to **the same open file** — one
/// offset, one access mode — whose close-on-exec flag is the request's. The
/// request always names it: plain `dup` is [`do_fcntl`]'s `F_DUPFD` with
/// argument 0, and a target of `-1` here is `EBADF` like any other number
/// outside the row.
///
/// The row is the caller's own, named by the kernel-stamped `m_source`; the
/// request has no field for it. Every refusal and their order — `EINVAL` for a
/// flag bit other than `O_CLOEXEC`, `EBADF` for a source that is not open,
/// `EBADF` for a target outside the row, `EINVAL` for a target that is the
/// source; never `EMFILE` — is [`fd::dup_in`]'s, where it is tested with two
/// faults at once. This function adds no check of its own in front of it, on purpose:
/// one would be a second place for the order to be wrong.
///
/// Pure bookkeeping: nothing is sent to MFS or to a driver, neither of which
/// knows a descriptor exists.
#[cfg_attr(test, allow(dead_code))]
fn do_dup(caller_e: Endpoint, msg: &Message) -> i32 {
    let req = desc::parse_dup(msg);
    match fd::dup(endpoint_proc(caller_e).get(), req.fd, req.newfd, req.flags) {
        Ok(newfd) => newfd,
        Err(e) => e,
    }
}

/// Serve one `VFS_FCNTL` (slice 7.1, X6). Returns the reply `m_type`: the
/// command's result (`>= 0`), or a negative errno.
///
/// `F_DUPFD` and `F_DUPFD_CLOEXEC` answer the new descriptor, `F_GETFD` the
/// descriptor's `FD_CLOEXEC` or 0, `F_SETFD` `OK`, `F_GETFL` the open file's
/// access mode. **Every other command is `EINVAL`** — `F_SETFL` included —
/// and not `ENOSYS`: that is the answer for a request VFS does not know, and
/// it knows this one.
///
/// **`EBADF` for a descriptor that is not open comes before the command is
/// judged**, so an unknown command on a closed descriptor is `EBADF`.
/// [`fd::fcntl_in`] holds that order and the tests for it; the argument
/// reaches it at its full 64 bits, so a floor of `1 << 32` is out of range
/// rather than zero.
///
/// The row is the caller's own, by `m_source`, as in [`do_dup`].
#[cfg_attr(test, allow(dead_code))]
fn do_fcntl(caller_e: Endpoint, msg: &Message) -> i32 {
    let req = desc::parse_fcntl(msg);
    match fd::fcntl(endpoint_proc(caller_e).get(), req.fd, req.cmd, req.arg) {
        Ok(result) => result,
        Err(e) => e,
    }
}

/// Serve one `VFS_PM_FORK`: PM reports a fork, so the child's row becomes a
/// copy of its parent's — the same open files, one more reference each, the
/// close-on-exec flags as they were (slice 7.1, X7). `OK`, `EINVAL` if either
/// endpoint names a process with no row or the two are one process, and
/// `EPERM` unless the kernel-stamped sender is PM (the [`do_pm_exit`] check,
/// made before the payload is read at all).
///
/// These two endpoints are the one place a descriptor request takes a process
/// from its payload, and the `EPERM` above is what makes that safe: anybody
/// else naming a row would be copying a stranger's open files into it.
///
/// **A read parked in the child's slot is dropped first, and nothing at all
/// changes on a refusal** — neither the rows nor the park table. Both halves
/// are one call, [`fd::pm_fork`], whose pure body judges the request before it
/// frees anything; the order is tested there rather than being the order of
/// two statements here. `parking` is borrowed for that call only.
///
/// What the child's row held before — the boot default, or a previous
/// occupant's leftovers if its exit never arrived — is closed by the copy.
/// The number of open files that freed is not reported: PM has no use for it
/// and no boot marker counts it.
#[cfg_attr(test, allow(dead_code))]
fn do_pm_fork(caller_e: Endpoint, msg: &Message, parking: &mut Parking) -> i32 {
    if caller_e != boot_endpoint(PM_PROC_NR) {
        return EPERM;
    }
    let req = desc::parse_pm_fork(msg);
    let parent = endpoint_proc(req.parent).get();
    let child = endpoint_proc(req.child).get();
    match fd::pm_fork(&mut parking.table, parent, child) {
        Ok(_freed) => OK,
        Err(e) => e,
    }
}

/// Serve one `VFS_PM_EXEC`: PM reports a process has a new image, so every
/// descriptor in its row marked close-on-exec is closed and the rest are left
/// exactly as they were (slice 7.1, X8). `OK`, `EINVAL` for an endpoint that
/// names a process with no row, and `EPERM` unless the kernel-stamped sender
/// is PM.
///
/// PM sends this after the kernel's `SYS_EXEC` has succeeded and **before it
/// releases the process**, which the kernel holds frozen until then — so the
/// new image never runs with a descriptor that was marked to be closed.
///
/// A parked read is **not** touched, unlike in [`do_pm_exit`] and
/// [`do_pm_fork`]: a process that execs got here from its `PM_EXEC`, not from
/// a `read` it is still blocked in, and the slot's occupant does not change.
#[cfg_attr(test, allow(dead_code))]
fn do_pm_exec(caller_e: Endpoint, msg: &Message) -> i32 {
    if caller_e != boot_endpoint(PM_PROC_NR) {
        return EPERM;
    }
    let target = desc::parse_pm_exec(msg);
    match fd::exec(endpoint_proc(target).get()) {
        Ok(_closed) => OK,
        Err(e) => e,
    }
}

/// Issue one `FS_READSUPER` and decode the geometry it reports.
#[cfg_attr(test, allow(dead_code))]
fn fs_readsuper(mfs: Endpoint, minor: i32) -> Result<Mount, i32> {
    let mut m = Message {
        m_source: 0,
        m_type: FS_READSUPER,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, FS_SUPER_MINOR_OFF, minor);
    let trap_rc = ipc_sendrec(mfs, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if m.m_type != OK {
        return Err(m.m_type);
    }
    Ok(Mount {
        root: rd_i32(&m, FS_SUPER_ROOT_OFF),
        block_size: rd_i32(&m, FS_SUPER_BLOCK_SIZE_OFF),
        blocks: rd_i32(&m, FS_SUPER_BLOCKS_OFF),
    })
}

/// Issue one path-shaped FS request — `FS_LOOKUP` or `FS_CREATE` — and return
/// `(inode, mode, size)`.
///
/// **One marshaller for both**, because the payloads and the replies are
/// identical field for field (slice 5.10b, C2). Sharing it is the point rather
/// than a saving: a create's answer is classified through exactly the same
/// `open::classify` a lookup's is, so the two cannot drift apart.
///
/// The path travels **inline**, NUL-padded into the request's fixed field — not
/// through a grant. It is control plane rather than the data path grants were
/// provisioned for, it costs MFS no staging buffer, and it means this request has
/// no granter for anyone to spoof.
///
/// All three reply fields come back, but **nothing caches the size**: `do_open`
/// destructures it away, and only [`do_exec_stage`] — which has to know how many
/// bytes to stage before it starts — looks at it, for the length of one request.
/// The invariant [`Mount`] states is unchanged: no file's size outlives the call
/// that asked for it, so EOF stays "a read returned 0" with one source of truth.
///
/// A path that fills the field with no room for the NUL is refused here rather
/// than sent, so the wire never carries an unterminated one.
#[cfg_attr(test, allow(dead_code))]
fn fs_path_request(mfs: Endpoint, m_type: i32, path: &[u8]) -> Result<(u32, i32, i32), i32> {
    if path.is_empty() || path.len() >= FS_PATH_MAX {
        return Err(ENAMETOOLONG);
    }
    let mut m = Message {
        m_source: 0,
        m_type,
        payload: [0u8; 96],
    };
    // The payload starts zeroed, so writing the bytes *is* NUL-padding it.
    m.payload[FS_PATH_OFF..FS_PATH_OFF + path.len()].copy_from_slice(path);
    let trap_rc = ipc_sendrec(mfs, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if m.m_type != OK {
        return Err(m.m_type);
    }
    let ino = rd_i32(&m, FS_INO_OFF);
    let Ok(ino) = u32::try_from(ino) else {
        // MFS answered `OK` with a nonsense inode. Nothing can be done with it,
        // and `EIO` would claim the device failed when the *server* did.
        return Err(EINVAL);
    };
    Ok((ino, rd_i32(&m, FS_MODE_OFF), rd_i32(&m, FS_SIZE_OFF)))
}

/// Resolve a path to `(inode, mode, size)`.
#[cfg_attr(test, allow(dead_code))]
fn fs_lookup(mfs: Endpoint, path: &[u8]) -> Result<(u32, i32, i32), i32> {
    fs_path_request(mfs, FS_LOOKUP, path)
}

/// Create a regular file and return it exactly as a lookup would.
#[cfg_attr(test, allow(dead_code))]
fn fs_create(mfs: Endpoint, path: &[u8]) -> Result<(u32, i32, i32), i32> {
    fs_path_request(mfs, FS_CREATE, path)
}

/// Issue one `FS_TRUNC` and return the reply `m_type` — `OK`, or a negative
/// errno.
///
/// No grant and no length: `O_TRUNC` is the only client and it always truncates
/// to zero, so there is nothing else to carry.
#[cfg_attr(test, allow(dead_code))]
fn fs_trunc(mfs: Endpoint, ino: i32) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: FS_TRUNC,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, FS_INO_OFF, ino);
    let trap_rc = ipc_sendrec(mfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// Issue one `FS_READ` and return the reply `m_type` — the byte count, or a
/// negative errno.
///
/// No granter goes in the payload: MFS takes it from the kernel-stamped
/// `m_source`, so this message cannot aim MFS's privileged `SYS_SAFECOPY` anywhere
/// but at the grant VFS itself issued. And no grant *offset*: the grant covers
/// exactly this round's bytes.
#[cfg_attr(test, allow(dead_code))]
fn fs_read(mfs: Endpoint, ino: i32, gid: i32, len: i32, pos: u64) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: FS_READ,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, FS_INO_OFF, ino);
    wr_i32(&mut m, FS_GRANT_OFF, gid);
    wr_i32(&mut m, FS_LEN_OFF, len);
    wr_u64(&mut m, FS_POS_OFF, pos);
    let trap_rc = ipc_sendrec(mfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// Issue one `FS_WRITE` and return the reply `m_type` — the byte count written,
/// or a negative errno.
///
/// [`fs_read`]'s twin, field for field, because the payload is the same one (W1).
/// No granter goes in the payload — MFS takes it from the kernel-stamped
/// `m_source` — and no grant *offset*: the grant covers exactly this round's
/// bytes, which is why [`write_file`] re-grants each time round.
#[cfg_attr(test, allow(dead_code))]
fn fs_write(mfs: Endpoint, ino: i32, gid: i32, len: i32, pos: u64) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: FS_WRITE,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, FS_INO_OFF, ino);
    wr_i32(&mut m, FS_GRANT_OFF, gid);
    wr_i32(&mut m, FS_LEN_OFF, len);
    wr_u64(&mut m, FS_POS_OFF, pos);
    let trap_rc = ipc_sendrec(mfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// Drive `FS_WRITE` until `len` bytes are stored, and report the total.
///
/// The file-backed sibling of [`write_all`], and the same division of labour:
/// every decision about when to stop and what to report lives in [`rw::advance`],
/// which is where its four rules are documented and unit-tested. VFS loops for
/// `write` and does not loop for `read` because POSIX allows a short `read()` and
/// forbids an unexplained short `write()`.
///
/// **A fresh grant per round** (W6), unlike [`write_all`], which grants once and
/// advances a payload `offset`. `CDEV_WRITE` has an offset field and `FS_WRITE`
/// deliberately does not, so the grant is what moves. Each grant is revoked
/// before the next is issued, or a long write would exhaust the pool.
///
/// `len > 0` on entry, so at least one request always goes out and `len - off` is
/// never zero.
#[cfg_attr(test, allow(dead_code))]
fn write_file(
    mfs: Endpoint,
    grants: &mut GrantPool<GRANT_SLOTS>,
    caller_e: Endpoint,
    ino: u32,
    buf: u64,
    len: usize,
    pos: u64,
) -> i32 {
    let mut off = 0usize;
    loop {
        let Some(addr) = buf.checked_add(off as u64) else {
            return if off > 0 { off as i32 } else { EINVAL };
        };
        let Some(at) = pos.checked_add(off as u64) else {
            return if off > 0 { off as i32 } else { EINVAL };
        };
        let gid = match grants.grant_magic(mfs, caller_e, addr, (len - off) as u64, CPF_READ) {
            Ok(gid) => gid,
            Err(e) => return if off > 0 { off as i32 } else { e },
        };
        let n = fs_write(mfs, ino as i32, gid, (len - off) as i32, at);
        let _ = grants.revoke(gid);
        match rw::advance(off, len, n) {
            rw::Step::More(next) => off = next,
            rw::Step::Done(rc) => return rc,
        }
    }
}

/// Send a raw `FS_LOOKUP` whose path field is written verbatim, for the probes
/// that need a malformed one.
///
/// Deliberately bypasses [`fs_lookup`]'s own cap: a probe built by a second,
/// hand-written marshaller would prove less, but a probe that its own client
/// refuses before sending proves nothing at all. This is the narrowest possible
/// bypass — the same message, with the length check lifted.
#[cfg_attr(test, allow(dead_code))]
fn fs_lookup_raw(mfs: Endpoint, field: &[u8; FS_PATH_MAX]) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: FS_LOOKUP,
        payload: [0u8; 96],
    };
    m.payload[FS_PATH_OFF..FS_PATH_OFF + FS_PATH_MAX].copy_from_slice(field);
    let trap_rc = ipc_sendrec(mfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// Probe every FS-band refusal the live path does not exercise.
///
/// Slice 5.1's lesson again: a check no marker exercises is a check that can
/// regress silently. Each probe is well-formed in every respect but one, and none
/// of them is reachable from the battery's `open`/`read` — VFS refuses most of these
/// before the wire, which is exactly why they have to be sent from here.
///
///   - `no-such` — a path that does not exist. `ENOENT`, from MFS's directory
///     scan reaching the end of the root without a match.
///   - `not-dir` — `/etc/motd/x`, naming a *file* as an intermediate component.
///     `ENOTDIR`, from the `is_dir` gate in MFS's walk; delete it and MFS would
///     read a file's bytes as directory entries.
///   - `relative` — a path with no leading `/`. `EINVAL`: there is no working
///     directory on minix.rs, so this is malformed rather than missing.
///   - `too-long` — a path field with no NUL anywhere. `ENAMETOOLONG`, never a
///     silently truncated path resolving to some other file. Sent through
///     [`fs_lookup_raw`] because VFS's own cap would refuse it first.
///   - `bad-ino` — `FS_READ` on inode 0, which does not exist. `EINVAL`.
///   - `read-dir` — `FS_READ` on the root inode, a directory. `EISDIR`, and the
///     second line of defence behind `open`'s: a client that obtained a directory
///     inode another way still cannot read it.
///   - `bad-minor` — `FS_READSUPER` on minor 7. `ENXIO`: the *device* does not
///     exist; nothing is wrong with the request.
///   - `unknown` — a request one past the band. `ENOSYS`, and **the reply itself
///     is the assertion**: a server that dropped an unknown request would leave
///     VFS blocked in its SENDREC forever and take every later marker with it.
///   - `not-mine` — a valid read whose grant names **PM** instead of MFS. MFS
///     passes it to `SYS_SAFECOPY` in good faith and the *kernel* refuses it, on
///     `verify_grant`'s `who_to` check.
///   - `read-only` — a `CPF_READ`-only grant used as a copy *destination*: the
///     access mask in the direction a read needs.
///
/// Best-effort throughout: a failure here must not stop VFS from serving.
#[cfg_attr(test, allow(dead_code))]
fn fs_denials(grants: &mut GrantPool<GRANT_SLOTS>, mfs: Endpoint, mount: Option<Mount>) {
    let mut denied = 0usize;

    // The root's inode number comes from the mount [`mount_root`] just took, not
    // from a literal `1`: MFS reports it in `FS_READSUPER` and this battery is the
    // only place VFS would have had to know it independently. Nothing to probe
    // without a mount — every lookup below would answer `ENODEV` — so say which
    // setup step failed rather than reporting eight probe failures.
    let Some(mount) = mount else {
        return diag_fmt(format_args!("fs.deny FAIL setup mount"));
    };

    // Path-shaped refusals. Each is a real `FS_LOOKUP` through the real
    // marshaller, so a probe cannot pass by being built differently.
    for (name, path, want) in [
        ("no-such", "/no-such-file", ENOENT),
        ("not-dir", "/etc/motd/x", ENOTDIR),
        ("relative", "etc/motd", EINVAL),
    ] {
        match fs_lookup(mfs, path.as_bytes()) {
            Err(rc) if rc == want => denied += 1,
            other => diag_fmt(format_args!(
                "fs.deny FAIL {name} rc={}",
                match other {
                    Ok(_) => OK,
                    Err(rc) => rc,
                }
            )),
        }
    }

    // A path field with no terminator, sent past VFS's own cap.
    let rc = fs_lookup_raw(mfs, &[b'a'; FS_PATH_MAX]);
    if rc == ENAMETOOLONG {
        denied += 1;
    } else {
        diag_fmt(format_args!("fs.deny FAIL too-long rc={rc}"));
    }

    // A real inode to aim the grant probes at, and the root's number for the
    // directory probe. A lookup failure here is reported once rather than as four
    // separate probe failures.
    let Ok((motd_ino, _, _)) = fs_lookup(mfs, ROOTFS_MOTD_PATH.as_bytes()) else {
        return diag_fmt(format_args!("fs.deny FAIL setup lookup"));
    };

    let mut buf = [0u8; 32];
    let addr = buf_addr(&mut buf);
    let len = buf.len() as u64;
    let (Ok(good), Ok(not_mine), Ok(read_only)) = (
        grants.grant_direct(mfs, addr, len, CPF_WRITE),
        grants.grant_direct(boot_endpoint(PM_PROC_NR), addr, len, CPF_WRITE),
        grants.grant_direct(mfs, addr, len, CPF_READ),
    ) else {
        return diag_fmt(format_args!("fs.deny FAIL setup grant"));
    };

    let n = len as i32;
    for (name, ino, gid, want) in [
        ("bad-ino", 0, good, EINVAL),
        ("read-dir", mount.root, good, EISDIR),
        ("not-mine", motd_ino as i32, not_mine, EPERM),
        ("read-only", motd_ino as i32, read_only, EPERM),
    ] {
        let rc = fs_read(mfs, ino, gid, n, 0);
        if rc == want {
            denied += 1;
        } else {
            diag_fmt(format_args!("fs.deny FAIL {name} rc={rc}"));
        }
    }

    // A device that does not exist, and a request that does not exist.
    match fs_readsuper(mfs, 7) {
        Err(rc) if rc == ENXIO => denied += 1,
        _ => diag_fmt(format_args!("fs.deny FAIL bad-minor")),
    }
    let mut m = Message {
        m_source: 0,
        m_type: FS_RQ_BASE + NR_FS_MSGS as i32,
        payload: [0u8; 96],
    };
    let rc = if ipc_sendrec(mfs, &mut m) == OK {
        m.m_type
    } else {
        OK
    };
    if rc == ENOSYS {
        denied += 1;
    } else {
        diag_fmt(format_args!("fs.deny FAIL unknown rc={rc}"));
    }

    // Slice 5.10b: `FS_CREATE` on an existing name is `EEXIST` — **and the target
    // is unchanged afterwards**, which is the half that matters. A dropped
    // `EEXIST` would insert a second entry shadowing the first, silently, with
    // every other marker still green; re-resolving the name and comparing the
    // inode number is what makes the refusal mean "nothing changed" rather than
    // merely "an error came back". `ROOTFS_DENY_PATH` exists for this and is read
    // by nothing else.
    match (
        fs_lookup(mfs, ROOTFS_DENY_PATH.as_bytes()),
        fs_create(mfs, ROOTFS_DENY_PATH.as_bytes()),
        fs_lookup(mfs, ROOTFS_DENY_PATH.as_bytes()),
    ) {
        (Ok((before, _, _)), Err(EEXIST), Ok((after, _, _))) if before == after => denied += 1,
        _ => diag_fmt(format_args!("fs.deny FAIL create-exists")),
    }

    // A parent that is a file, not a directory. Delete MFS's `is_dir` gate and
    // this would splice a directory entry into `/etc/motd`'s data block.
    match fs_create(mfs, b"/etc/motd/x") {
        Err(rc) if rc == ENOTDIR => denied += 1,
        other => diag_fmt(format_args!(
            "fs.deny FAIL create-not-dir rc={}",
            match other {
                Ok(_) => OK,
                Err(rc) => rc,
            }
        )),
    }

    // `FS_TRUNC` on a directory, aimed at `ROOTFS_DENY_DIR`. It has to be a real
    // directory — that is the guard under test — but not a load-bearing one: an
    // accidental success frees the zones of a directory whose only occupant is
    // `ROOTFS_DENY_PATH`, the probe above's own target, so the blast radius is
    // this battery and nothing else. Aimed at `/etc` it would take five proofs
    // down at once and the log would not say which guard broke. And `EINVAL` for
    // inode 0, which does not exist.
    let dir = fs_lookup(mfs, ROOTFS_DENY_DIR.as_bytes()).map(|(ino, _, _)| ino as i32);
    // A plain early `return` here (the shape the setup-lookup failure above
    // uses) would skip the revoke loop below and leak `good`/`not_mine`/
    // `read_only` — those three grants already exist by this point, unlike the
    // earlier setup steps that return before any grant is created. So this one
    // falls through instead.
    match dir {
        Ok(dir) => {
            for (name, ino, want) in [("trunc-dir", dir, EISDIR), ("trunc-ino0", 0, EINVAL)] {
                let rc = fs_trunc(mfs, ino);
                if rc == want {
                    denied += 1;
                } else {
                    diag_fmt(format_args!("fs.deny FAIL {name} rc={rc}"));
                }
            }
        }
        Err(_) => diag_fmt(format_args!("fs.deny FAIL setup deny-dir")),
    }

    if denied == FS_DENIAL_PROBES {
        diag_fmt(format_args!("fs.deny ok n={denied}"));
    }
    for gid in [good, not_mine, read_only] {
        let _ = grants.revoke(gid);
    }
}

/// Probes [`fs_denials`] runs. Named rather than counted inline so adding one
/// without counting it is a marker that vanishes rather than one that silently
/// under-reports.
///
///   - `create-exists` — `FS_CREATE` on [`ROOTFS_DENY_PATH`], which already exists.
///     `EEXIST`, and the file's inode is unchanged afterwards.
///   - `create-not-dir` — `FS_CREATE` naming `/etc/motd/x`, a file as an
///     intermediate component. `ENOTDIR`.
///   - `trunc-dir` — `FS_TRUNC` aimed at [`ROOTFS_DENY_DIR`], a directory.
///     `EISDIR`.
///   - `trunc-ino0` — `FS_TRUNC` aimed at inode 0, which does not exist.
///     `EINVAL`.
const FS_DENIAL_PROBES: usize = 14;

/// Stage `/etc/pattern` at boot and report the byte count — the slice-5.9 proof
/// that VFS can read a whole file into [`EXEC_STAGE`] in one go.
///
/// It runs the real [`read_whole`] over a real file, so it drives the
/// multi-round loop (40 KiB is ten `FS_MAX_IO` rounds) and the single-indirect
/// zone arm underneath it. What it deliberately does **not** do is grant
/// anything: the grantee of a real stage is PM, and issuing one here would leave
/// a live grant over a buffer the first real request is about to overwrite.
///
/// **`/etc/pattern`, not `/bin/hello`, and both halves matter.** Its size is a
/// constant in *every* configuration — that is what slice 5.7 made it mandatory
/// for — so `n=40960` is an assertable number rather than a run-variable one
/// (`hello` installs at ~34 KB with the SDK, ~129 KB with in-tree musl, and
/// ~15 KB in the sysroot-absent fallback — stripped since pre-Phase-7 chunk 7,
/// ~46 KB and ~200 KB when this was written — so a marker keyed on it would be
/// vacuous in two configurations out of three: the slice-5.5/5.6 lesson). And
/// it is several times cheaper to read (~5× against that 200 KB `hello`), which
/// is not a micro-optimization — VFS's whole prologue runs before
/// it reaches its receive loop, so every client, init included, waits behind this.
/// Under CI's TCG the 200 KB version cost enough wall clock to put `qemu-smoke`'s
/// 45-second budget at risk.
///
/// Staging `hello` itself is not lost: the live `/bin/hello` exec does exactly
/// that, once in every round of the battery's rotation, and its `src=grant` trace plus the five C
/// markers are the proof.
///
/// Best-effort throughout: a failure here must not stop VFS from serving.
#[cfg_attr(test, allow(dead_code))]
fn exec_stage_selftest(
    grants: &mut GrantPool<GRANT_SLOTS>,
    mount: &mut Option<Mount>,
    mfs: Endpoint,
) {
    if ensure_mounted(mount, mfs).is_err() {
        return diag_fmt(format_args!("exec.stage FAIL setup mount"));
    }
    let Ok((ino, mode, size)) = fs_lookup(mfs, ROOTFS_PATTERN_PATH.as_bytes()) else {
        return diag_fmt(format_args!("exec.stage FAIL lookup"));
    };
    if open::classify(mode).is_err() {
        return diag_fmt(format_args!("exec.stage FAIL not-a-file"));
    }
    let len = match stage::stage_len(size) {
        Ok(len) => len,
        Err(rc) => return diag_fmt(format_args!("exec.stage FAIL size rc={rc}")),
    };
    // The length is checked against the constant the image was built from, so
    // this line is a *check* rather than a transcription — a stage that moved the
    // wrong number of bytes cannot print it.
    if len != ROOTFS_PATTERN_LEN {
        return diag_fmt(format_args!("exec.stage FAIL size n={len}"));
    }
    match read_whole(grants, mfs, ino as i32, len) {
        Ok(()) => diag_fmt(format_args!("exec.stage ok n={len}")),
        Err(rc) => diag_fmt(format_args!("exec.stage FAIL read rc={rc}")),
    }
}

/// Reply to a SENDREC caller: stamp `m_type`, zero `m_source` (the kernel
/// overwrites it on delivery), and SEND the message back. A copy of TTY's, for
/// the reason TTY's exists.
#[cfg_attr(test, allow(dead_code))]
fn reply(target_e: Endpoint, msg: &mut Message, m_type: i32) {
    msg.m_type = m_type;
    msg.m_source = 0;
    let _ = ipc_send(target_e, msg);
}

/// Slice 5.2 demo: direct-grant [`GRANT_TEST_BUF`] to PM and tell PM about it.
///
/// The grant id travels **in-band**, in the `PM_GRANT_TEST` payload, which is
/// how grant ids really travel — `CDEV_WRITE {minor, grant_id, len, offset}` has
/// the same shape, and takes its granter from `m_source` for the same reason. DS
/// could not carry one: `DS_PUBLISH` registers the kernel-stamped `m_source` and
/// ignores the payload, which is exactly its anti-spoof property.
///
/// `ipc_send` blocks until PM's receive loop picks the message up, so the demo
/// needs no assumption about the two servers' SEF init ordering. It does need
/// one about **PM not already waiting on VFS**. Slice 5.9 made PM a client of
/// VFS (`VFS_EXEC_STAGE`, and `VFS_PM_EXIT` on every exit; since slice 7.1
/// `VFS_PM_FORK` on every fork and `VFS_PM_EXEC` on every exec too), and a PM
/// blocked in any of those SENDRECs when this send arrives is a cycle, which
/// the kernel refuses rather than deadlocks. No `PM_EXEC` and no `PM_FORK` can
/// precede the prologue — `init`'s first act is a write through VFS, which
/// waits for the receive loop — but an exit can: a boot stub that faults while
/// VFS is blocked on DS. So `main` calls this
/// **before its DS lookups** (slice 6.6 — a fourth lookup made the stub win
/// every time), and a refused send is printed, never discarded.
///
/// That narrows the window; it does not close it. `sef_startup`'s own publish
/// to DS is a blocking call ahead of this one, and a process that died during
/// it would still win — the boot then fails on the forbidden
/// `grant.test FAIL send` line, which names the cause. The standing rule is
/// unchanged: nothing VFS does *inside its receive loop* may send to PM.
///
/// The buffer's raw address rides along too, so PM can read the same bytes a
/// second time with the ungranted `SYS_COPY` and compare.
///
/// A **second** grant over the same read-only buffer goes out claiming
/// `CPF_WRITE` — a granter lying about what its own memory permits. Nothing
/// stops a granter writing that entry, and the kernel copies through its own
/// HHDM alias where EL0 permission bits do not apply, so the only thing between
/// that lie and a corrupted `.rodata` page is the copy engine's explicit
/// `Prot::writable` check. PM probes it (`grant_denials`); this is the grant-path
/// analogue of slice 5.1's fourth bad-pointer probe.
///
/// Best-effort throughout: a failure here must not stop VFS from serving.
#[cfg_attr(test, allow(dead_code))]
fn grant_test(grants: &mut GrantPool<GRANT_SLOTS>) {
    let pm = boot_endpoint(PM_PROC_NR);
    let addr = (&raw const GRANT_TEST_BUF) as usize as u64;
    let len = GRANT_TEST_LEN as u64;
    let (Ok(gid), Ok(rw_gid)) = (
        grants.grant_direct(pm, addr, len, CPF_READ),
        grants.grant_direct(pm, addr, len, CPF_READ | CPF_WRITE),
    ) else {
        return;
    };

    // No granter field: PM reads that off the kernel-stamped `m_source`, so
    // nothing in this payload can redirect PM's privileged copies at a third
    // party.
    let mut msg = Message {
        m_source: 0,
        m_type: PM_GRANT_TEST,
        payload: [0u8; 96],
    };
    msg.payload[0..4].copy_from_slice(&gid.to_ne_bytes());
    msg.payload[4..8].copy_from_slice(&(GRANT_TEST_LEN as i32).to_ne_bytes());
    msg.payload[8..12].copy_from_slice(&rw_gid.to_ne_bytes());
    msg.payload[16..24].copy_from_slice(&addr.to_ne_bytes());
    // Not discarded: a refusal here is PM's four grant markers going missing
    // with nothing in the log to say why (slice 6.6 found it that way).
    let rc = ipc_send(pm, &mut msg);
    if rc != OK {
        diag_fmt(format_args!("grant.test FAIL send rc={rc}"));
    }
}

/// Slice 5.3 demo: drive the TTY console driver over `CDEV_WRITE` directly.
///
/// Kept as a regression battery now that [`do_write`] is the real path, because
/// it proves three contracts the real path does not reach: the direct-grant form
/// (`do_write` issues magic grants), the *visible* short write (`do_write`
/// deliberately hides it behind [`write_all`]), and the two `CDEV_WRITE` refusals
/// a well-formed `write()` never provokes.
///
/// Four things get proven, in order:
///
/// 1. **DS lookup.** `tty` was resolved through DS by [`tty_endpoint`] rather than
///    hard-coded to `boot_endpoint(TTY_PROC_NR)`, which is what a real client
///    does. On failure that helper falls back to the boot endpoint and says so.
/// 2. **A real write.** Grant the banner read-only to TTY, send `CDEV_WRITE`, and
///    check the reply equals the granted length. `match=1` rather than the length
///    itself: self-checking, and it does not have to be re-derived if the banner
///    text changes.
/// 3. **A short write.** Ask for `CDEV_MAX_IO + 8` bytes and require exactly
///    `CDEV_MAX_IO` back. This is the POSIX contract that lets a driver stage
///    through a small buffer, and it is the difference between "write returns a
///    count" and "write returns success".
/// 4. **Two denials.** Each request is valid in every respect but one, so removing
///    the corresponding check makes it *succeed* and turns the marker into a
///    `FAIL`. See [`cdev_denials`].
///
/// Best-effort throughout: a failure here must not stop VFS from serving.
#[cfg_attr(test, allow(dead_code))]
fn tty_demo(grants: &mut GrantPool<GRANT_SLOTS>, tty: Endpoint) {
    // 2. The banner, through a read-only direct grant.
    let banner_addr = (&raw const TTY_BANNER) as usize as u64;
    let banner_len = TTY_BANNER.len() as u64;
    let Ok(gid) = grants.grant_direct(tty, banner_addr, banner_len, CPF_READ) else {
        return diag_fmt(format_args!("cdev.write FAIL grant"));
    };
    let rc = cdev_write(tty, CDEV_MINOR_CONSOLE, gid, banner_len as i32, 0);
    if rc == banner_len as i32 {
        // The reply *is* the byte count, so equality with the granted length is
        // the whole assertion. A driver replying `OK` (0) fails this.
        diag_fmt(format_args!("cdev.write ok match=1"));
    } else {
        diag_fmt(format_args!("cdev.write FAIL rc={rc}"));
    }
    let _ = grants.revoke(gid);

    // 3. The short write: more than one call can carry.
    let rule_addr = (&raw const TTY_RULE) as usize as u64;
    let Ok(rule_gid) = grants.grant_direct(tty, rule_addr, TTY_RULE_LEN as u64, CPF_READ) else {
        return diag_fmt(format_args!("cdev.short FAIL grant"));
    };
    let rc = cdev_write(tty, CDEV_MINOR_CONSOLE, rule_gid, TTY_RULE_LEN as i32, 0);
    if rc == CDEV_MAX_IO as i32 {
        diag_fmt(format_args!("cdev.short ok n={rc}"));
    } else {
        diag_fmt(format_args!("cdev.short FAIL rc={rc}"));
    }
    let _ = grants.revoke(rule_gid);

    // 4. The requests that must be refused.
    cdev_denials(grants, tty, banner_addr, banner_len);
}

/// Resolve TTY's endpoint through DS, falling back to its boot endpoint.
///
/// The lookup is the point — a client should not hard-code a peer's boot proc
/// number — but DS publish-before-retrieve is **not** guaranteed by construction.
/// It works today because `kernel/build.rs` packs TTY before VFS, so TTY's
/// `DS_PUBLISH` reaches DS's FIFO first and completes before VFS's own
/// `sef_startup` returns. Rather than let that archive ordering become load-bearing,
/// a failed lookup falls back to `boot_endpoint(TTY_PROC_NR)` and emits a
/// *distinguishable* diag line: the rest of the demo still runs and still proves the
/// CDEV path, while the required `cdev.ds ok` marker disappears and CI goes red on
/// the ordering regression specifically.
#[cfg_attr(test, allow(dead_code))]
fn tty_endpoint() -> Endpoint {
    let mut key = [0u8; SYS_GETINFO_NAME_LEN];
    key[0..3].copy_from_slice(b"tty");
    match sef_retrieve_from_ds(&key) {
        Ok(ep) => {
            diag_fmt(format_args!("cdev.ds ok ep={ep}"));
            ep
        }
        Err(rc) => {
            let ep = boot_endpoint(TTY_PROC_NR);
            diag_fmt(format_args!("cdev.ds FAIL rc={rc} fallback={ep}"));
            ep
        }
    }
}

/// Probe the two `CDEV_WRITE` refusals that no successful write exercises.
///
/// Slice 5.1's lesson, again: a check no marker exercises is a check that can
/// regress silently. Each probe is well-formed in every respect but one.
///
///   - `bad-minor` — a perfectly good grant aimed at minor 7. The driver's own
///     minor check is the only thing that stops it, and the answer is `ENXIO`
///     because the *device* does not exist; nothing is wrong with the grant.
///   - `not-mine` — a grant over the same bytes, issued to **PM** instead of TTY.
///     TTY passes it to `SYS_SAFECOPY` in good faith and the *kernel* refuses it,
///     on `verify_grant`'s `who_to == caller's stored endpoint` check. `EPERM`,
///     and it is the check that makes a grant id safe to pass around at all: a
///     leaked id is useless to anyone but its named grantee.
#[cfg_attr(test, allow(dead_code))]
fn cdev_denials(grants: &mut GrantPool<GRANT_SLOTS>, tty: Endpoint, addr: u64, len: u64) {
    let (Ok(good), Ok(not_mine)) = (
        grants.grant_direct(tty, addr, len, CPF_READ),
        grants.grant_direct(boot_endpoint(PM_PROC_NR), addr, len, CPF_READ),
    ) else {
        return diag_fmt(format_args!("cdev.deny FAIL setup"));
    };

    let probes: [(&str, i32, i32, i32); 2] = [
        ("bad-minor", 7, good, ENXIO),
        ("not-mine", CDEV_MINOR_CONSOLE, not_mine, EPERM),
    ];

    let mut denied = 0usize;
    for (name, minor, gid, want) in probes {
        let rc = cdev_write(tty, minor, gid, len as i32, 0);
        if rc == want {
            denied += 1;
        } else {
            diag_fmt(format_args!("cdev.deny FAIL {name} rc={rc}"));
        }
    }
    if denied == probes.len() {
        diag_fmt(format_args!("cdev.deny ok n={denied}"));
    }
    let _ = grants.revoke(good);
    let _ = grants.revoke(not_mine);
}

/// Bytes granted to the memory driver by [`mem_denials`]. A `main`-frame local's
/// worth; nothing here ever succeeds in writing them.
const MEM_DENY_LEN: usize = 32;

/// Probe the memory driver's CDEV refusals (slice 5.11, Z8) — the ones VFS's own
/// device table can never send, because it maps only minors that exist.
///
/// Each probe is well-formed in every respect but one:
///
///   - `bad-minor-w` / `bad-minor-r` — a good grant aimed at minor 7, on each
///     request. `ENXIO` from the driver's `classify`; nothing is wrong with the
///     grant.
///   - `bad-len` — a negative length, which unchecked would widen into a ~16 EiB
///     `u64` on the copy. `EINVAL`.
///   - `bad-gid` — `GRANT_INVALID`. `EINVAL`, the driver's local reject of the one
///     value that can never name a grant.
///   - `read-only-grant` — a `CDEV_READ` through a grant carrying only `CPF_READ`.
///     The driver passes it to `SYS_SAFECOPY(SAFECOPY_TO)` in good faith and the
///     *kernel* refuses the direction on `verify_grant`'s access check. `EPERM`,
///     relayed verbatim — the read-path twin of `cdev.deny`'s `not-mine`, and
///     the first such refusal on the CDEV band (MFS's `bdev.deny` battery already
///     exercises the same `CPF_WRITE` check on `BDEV_READ`).
#[cfg_attr(test, allow(dead_code))]
fn mem_denials(grants: &mut GrantPool<GRANT_SLOTS>, mem: Endpoint) {
    let mut buf = [0u8; MEM_DENY_LEN];
    let addr = buf_addr(&mut buf);
    let glen = MEM_DENY_LEN as u64;
    let (Ok(readable), Ok(writable)) = (
        grants.grant_direct(mem, addr, glen, CPF_READ),
        grants.grant_direct(mem, addr, glen, CPF_WRITE),
    ) else {
        return diag_fmt(format_args!("mem.deny FAIL setup"));
    };

    let n = MEM_DENY_LEN as i32;
    // (name, request, minor, len, grant, expected reply)
    let probes: [(&str, i32, i32, i32, i32, i32); 5] = [
        ("bad-minor-w", CDEV_WRITE, 7, n, readable, ENXIO),
        ("bad-minor-r", CDEV_READ, 7, n, writable, ENXIO),
        ("bad-len", CDEV_READ, CDEV_MINOR_ZERO, -1, writable, EINVAL),
        (
            "bad-gid",
            CDEV_READ,
            CDEV_MINOR_ZERO,
            n,
            GRANT_INVALID,
            EINVAL,
        ),
        (
            "read-only-grant",
            CDEV_READ,
            CDEV_MINOR_ZERO,
            n,
            readable,
            EPERM,
        ),
    ];

    let mut denied = 0usize;
    for (name, m_type, minor, len, gid, want) in probes {
        let rc = cdev_request(mem, m_type, minor, gid, len, 0);
        if rc == want {
            denied += 1;
        } else {
            diag_fmt(format_args!("mem.deny FAIL {name} rc={rc}"));
        }
    }
    if denied == probes.len() {
        diag_fmt(format_args!("mem.deny ok n={denied}"));
    }
    let _ = grants.revoke(readable);
    let _ = grants.revoke(writable);
}

/// Bytes granted to the keyboard driver by [`kbd_denial`]: room for eight key
/// records, so a whole number of them and well inside `CDEV_MAX_IO`.
const KBD_DENY_LEN: usize = 8 * KEY_EVENT_SIZE;

/// Probe that the keyboard answers nobody but TTY (slice 6.8, spec K6).
///
/// One `CDEV_READ` to `virtio-input`, **well-formed in every respect**: the
/// driver's one minor, a writable grant issued to that driver over a real
/// buffer, a length that holds whole key records. Sent by TTY it would be
/// served — `EAGAIN` with no key waiting, records otherwise. Sent by VFS it
/// must be `EPERM`, and nothing but the driver's check of the kernel-stamped
/// `m_source` can make it so: that is what makes this a denial that fails
/// loudly. Drop the gate and the reply becomes `EAGAIN` (`kbd.deny FAIL
/// rc=-11`), or a count with VFS holding keystrokes.
///
/// The target is the driver's **boot endpoint**, with no DS lookup: VFS is not
/// a client of the keyboard and routes no node to it, so there is no peer to
/// resolve and keep — and the driver's only real caller, TTY, names it the same
/// way (spec K7). A `virtio-input` with no device still answers `EPERM`: its
/// gate comes before it looks for one.
///
/// Best-effort, like every battery here: a failure must not stop VFS serving.
#[cfg_attr(test, allow(dead_code))]
fn kbd_denial(grants: &mut GrantPool<GRANT_SLOTS>) {
    let vinput = boot_endpoint(VINPUT_PROC_NR);
    let mut buf = [0u8; KBD_DENY_LEN];
    let addr = buf_addr(&mut buf);
    let Ok(gid) = grants.grant_direct(vinput, addr, KBD_DENY_LEN as u64, CPF_WRITE) else {
        return diag_fmt(format_args!("kbd.deny FAIL setup"));
    };
    let rc = cdev_read(vinput, CDEV_MINOR_KBD, gid, KBD_DENY_LEN as i32, 0);
    if rc == EPERM {
        diag_fmt(format_args!("kbd.deny ok"));
    } else {
        diag_fmt(format_args!("kbd.deny FAIL rc={rc}"));
    }
    let _ = grants.revoke(gid);
}

/// Issue one CDEV request to `driver` and return the reply `m_type` — the byte
/// count moved, or a negative errno.
///
/// No granter goes in the payload: the driver takes it from the kernel-stamped
/// `m_source`, so this message cannot aim a driver's privileged `SYS_SAFECOPY`
/// anywhere but VFS's own address space (or, through a magic grant VFS issued,
/// exactly the client buffer VFS named).
#[cfg_attr(test, allow(dead_code))]
fn cdev_request(driver: Endpoint, m_type: i32, minor: i32, gid: i32, len: i32, offset: u64) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, CDEV_MINOR_OFF, minor);
    wr_i32(&mut m, CDEV_GRANT_OFF, gid);
    wr_i32(&mut m, CDEV_LEN_OFF, len);
    wr_u64(&mut m, CDEV_OFFSET_OFF, offset);
    let trap_rc = ipc_sendrec(driver, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// One `CDEV_WRITE`. See [`cdev_request`].
#[cfg_attr(test, allow(dead_code))]
fn cdev_write(driver: Endpoint, minor: i32, gid: i32, len: i32, offset: u64) -> i32 {
    cdev_request(driver, CDEV_WRITE, minor, gid, len, offset)
}

/// One `CDEV_READ` (slice 5.11). See [`cdev_request`].
#[cfg_attr(test, allow(dead_code))]
fn cdev_read(driver: Endpoint, minor: i32, gid: i32, len: i32, offset: u64) -> i32 {
    cdev_request(driver, CDEV_READ, minor, gid, len, offset)
}

/// SEF fresh-init callback: publish VFS's endpoint to DS under its name. DS
/// registers the caller's kernel-stamped endpoint, so `_endpoint` from
/// `GET_WHOAMI` is not sent.
#[cfg_attr(test, allow(dead_code))]
fn vfs_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    sef_publish_to_ds(name)
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

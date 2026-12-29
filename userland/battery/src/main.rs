// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `battery` — the boot's proof battery (pre-Phase-7 chunk 6).
//!
//! Every proof an ordinary user process makes of the system at boot lives
//! here. Until chunk 6 this file *was* `init`; now `init` (`userland/init`)
//! says hello, forks, execs this program by its boot-module name, reaps it and
//! reports the exit status, and that is all PID 1 does. So the battery is a
//! forked and exec'd process that itself forks, waits and exits — an ordinary
//! user process in every respect: the shared `USER_PRIV_ID` privilege
//! (SENDREC to PM, VFS and VM, and no kernel calls at all), so the whole
//! process lifecycle flows through PM, and every byte of output through VFS,
//! in the POSIX shape (user → server, never user → kernel).
//!
//! It has no debug channel of its own (`SYS_DIAGCTL` is a kernel call, and a
//! user proc holds none), so it reports *through the path under test*: if the
//! path regresses the lines change or vanish, and the boot markers go with
//! them. Every line it prints begins `minix.rs battery: `.
//!
//! What it does, in order ([`main`]):
//!
//! 1. **The write path** (slice 5.4, [`announce`]): a line too long for one
//!    driver transfer, and the requests VFS and VM must refuse.
//! 2. **Two proof children** that wait for console input and are not the
//!    rotation's: one blocks in `read(0)` until `tools/feed-console.sh` types
//!    a fixed line at the serial console, says `stdin ok`, then reads the line
//!    `tools/screendump.sh` types on the virtio keyboard and says `kbd ok`
//!    (slices 6.5 and 6.8, [`fork_stdin_probe`]); the other writes a line out
//!    through `/dev/hvc0` and reads back what the feeder answers (slice 6.6,
//!    [`fork_hvc0_probe`]).
//! 3. **The filesystem, device and persistence proofs** — [`fs_demo`],
//!    [`dev_demo`], [`persist_demo`], [`write_demo`] and the probes after it —
//!    the exec denials ([`exec_denials`]), and the request PM does not serve
//!    ([`pm_enosys_probe`]).
//! 4. **The rotation** ([`rotation`]): [`ROTATION_ROUNDS`] rounds, each forking
//!    one child per entry of [`ROTATION`] and reaping all of them, with every
//!    exit status checked. The first `worker`'s status is slice 5.5's
//!    exec-stack verdict ([`report_exec_stack`]).
//! 5. **Processes from C** (pre-Phase-7 chunk 8, [`spawn_proof`]): `/bin/spawn`
//!    exec'd once and waited for by pid — the C program that forks, `execve`s
//!    with arguments, waits and kills through musl. After the rotation and
//!    not in it, so the rotation's fork slots are where they were.
//! 6. **The descriptor model** (slice 7.1, [`fd_proofs`]): a forked child
//!    writing through a descriptor it inherited, `dup` and `fcntl`, the access
//!    mode, their refusals, close-on-exec across a real exec, the two
//!    requests only PM may send VFS, and `/bin/fds` — the same model from C.
//!    After the rotation too, and for the same reason: three of them fork
//!    (`fd.inherit`, `fd.cloexec` and the exec of `/bin/fds`).
//! 7. **Process identity and capacity** (slice 7.2, [`identity_proofs`]): an
//!    orphan handed to `init` and reaped by it, a zombie orphan freed where
//!    it lies, a pid that is not handed out twice, a `brk` that stops at a
//!    mapping, and a chain of processes that fills the fork pool to its last
//!    slot. After the rotation as well: four of the five fork, and the last
//!    one forks until PM refuses.
//! 8. **The end** ([`finish`]): wait for the two proof children, then exit
//!    with [`BATTERY_PASS`], which `init` reports as `battery ok`.
//!
//! **The battery ends only on a boot that is fed and typed at.** The proof
//! children exit when their consoles have been fed and the keyboard typed at;
//! on any other boot at least one stays parked for good, the battery stays
//! blocked in step 8's `wait()`, and nothing is runnable — which is a boot at
//! rest all the same.
//!
//! Built as a freestanding aarch64 ELF (`userland/battery/user.ld`) and packed
//! into the boot-image archive as an exec-only module named `battery`
//! (`kernel/build.rs`); it is not on the root filesystem. It uses
//! `minixrs-ipc` directly — no `server-rt`/SEF, because it is a plain user
//! program, not a server. The `_start` shim and panic handler are gated to
//! `not(test)`.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

use minixrs_ipc::ipc_sendrec;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    BDEV_BLOCK_SIZE, CDEV_MAX_IO, DEV_CONSOLE_PATH, DEV_NULL_PATH, DEV_ZERO_PATH, FS_PATH_MAX,
    NR_PM_MSGS, NR_VFS_MSGS, PM_EXEC, PM_EXEC_ARGC_OFF, PM_EXEC_ARGS_ADDR_OFF,
    PM_EXEC_ARGS_LEN_OFF, PM_EXEC_ARGS_MAX, PM_EXEC_ENVC_OFF, PM_EXEC_PATH_MAX, PM_EXEC_PATH_OFF,
    PM_FORK, PM_GETPID, PM_GETPID_PPID_OFF, PM_KILL, PM_KILL_PID_OFF, PM_KILL_SIG_OFF, PM_RQ_BASE,
    PM_WAIT, PM_WAIT_OPTIONS_OFF, PM_WAIT_PID_OFF, PM_WAIT_STATUS_OFF, PM_WAIT_WNOHANG,
    VFS_BUF_OFF, VFS_CLOSE, VFS_DUP, VFS_DUP_FLAGS_OFF, VFS_DUP_NEWFD_OFF, VFS_EXEC_PATH_OFF,
    VFS_EXEC_STAGE, VFS_FCNTL, VFS_FCNTL_ARG_OFF, VFS_FCNTL_CMD_OFF, VFS_FD_OFF, VFS_FLAGS_OFF,
    VFS_LEN_OFF, VFS_LSEEK, VFS_OFFSET_OFF, VFS_OPEN, VFS_PATH_LEN_OFF, VFS_PATH_OFF, VFS_PM_EXEC,
    VFS_PM_EXEC_PROC_OFF, VFS_PM_EXIT, VFS_PM_EXIT_PROC_OFF, VFS_PM_FORK, VFS_PM_FORK_CHILD_OFF,
    VFS_PM_FORK_PARENT_OFF, VFS_POS_OFF, VFS_READ, VFS_RQ_BASE, VFS_WHENCE_OFF, VFS_WRITE, VM_BRK,
    VM_EXEC, VM_EXEC_IMAGE_END_OFF, VM_EXEC_PROC_OFF, VM_FORK, VM_MMAP, VM_MUNMAP, VM_RQ_BASE,
};
use minixrs_kernel_shared::com::{
    NR_BOOT_PROCS, NR_SERVED_PROCS, NR_STUB_PROCS, PM_PROC_NR, VFS_PROC_NR, VM_PROC_NR,
    boot_endpoint,
};
use minixrs_kernel_shared::endpoint::{Endpoint, NONE};
use minixrs_kernel_shared::error::{
    E2BIG, EAGAIN, EBADF, ECHILD, EFAULT, EINVAL, EISDIR, EMFILE, ENAMETOOLONG, ENOENT, ENOEXEC,
    ENOMEM, ENOSPC, ENOSYS, EPERM, ESRCH, OK,
};
use minixrs_kernel_shared::execstack::{BATTERY_PASS, EXEC_STACK_PROBE_PASS, INITIAL_STACK_MAX};
use minixrs_kernel_shared::fcntl::{
    F_DUPFD, F_DUPFD_CLOEXEC, F_GETFD, F_GETFL, F_SETFD, FD_CLOEXEC, O_CLOEXEC, O_CREAT, O_RDONLY,
    O_RDWR, O_TRUNC, O_UNKNOWN_BIT, O_WRONLY, SEEK_CUR, SEEK_SET,
};
use minixrs_kernel_shared::message::USER_VA_TOP;
use minixrs_kernel_shared::rootfs::{
    ROOTFS_ARGS_PATH, ROOTFS_BOOTS_INITIAL, ROOTFS_BOOTS_PATH, ROOTFS_CREATE_PATH,
    ROOTFS_CREATE_TEXT, ROOTFS_DIRGROW_TEXT, ROOTFS_FDS_PATH, ROOTFS_FILEIO_PATH,
    ROOTFS_FULL_NEW_PATH, ROOTFS_HELLO_PATH, ROOTFS_HOLEY_LEN, ROOTFS_HOLEY_PATH,
    ROOTFS_HOLEY_TEXT, ROOTFS_LEAK_PATH, ROOTFS_LEAK_PROBES, ROOTFS_LEAK_TEXT, ROOTFS_MOTD,
    ROOTFS_MOTD_PATH, ROOTFS_SCRATCH_LEN, ROOTFS_SCRATCH_PATH, ROOTFS_SCRATCH_PERIOD,
    ROOTFS_SPAWN_PATH, boots_generation, boots_next, rootfs_holey_byte, rootfs_scratch_byte,
};
use minixrs_kernel_shared::uspace::{USER_DEVICE_WINDOW_BASE, USER_REGION_LIMIT};
use minixrs_kernel_shared::wstatus::{WaitStatus, decode};

/// `SYS_EXEC` builds the initial stack and sets `SP_EL0` before it resumes the
/// process here, so `_start` can dive straight into Rust. The battery reads
/// nothing off that stack: it takes no arguments.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    main()
}

/// Standard output, pre-opened by VFS to the console in every process — which
/// is what lets the battery write before it has opened anything.
const STDOUT: i32 = 1;
/// Standard error, also the console. Used for the denial summary specifically so
/// that line proves fd 2 resolves as well as fd 1.
const STDERR: i32 = 2;

/// Some bytes at a mapped address, for the requests that need a perfectly good
/// buffer: the [`deny_probes`] that are refused for something else, and the
/// write [`null_demo`] sends to `/dev/null`. Never printed.
const SAMPLE: &[u8] = b"minix.rs battery: a valid buffer\n";

/// A line long enough that no single `CDEV_WRITE` can carry it, so VFS must loop.
///
/// Sized from [`CDEV_MAX_IO`] — the driver's staging limit — even though a user
/// process has no business knowing that number: reading it here is what keeps the
/// probe *meaningful* if the limit ever moves, instead of silently degrading into
/// a line that fits in one transfer. That the constant is invisible in `write()`'s
/// result is the property under test.
const LOOP_LINE_LEN: usize = CDEV_MAX_IO + 32;

/// The line itself: a rule of dashes ending in a marker that only reaches the
/// console if VFS re-sent with `offset` advanced. Without the loop the console
/// gets the first [`CDEV_MAX_IO`] bytes and `vfs-loop-end` is never printed.
static LOOP_LINE: [u8; LOOP_LINE_LEN] = loop_line_pattern();

const fn loop_line_pattern() -> [u8; LOOP_LINE_LEN] {
    let mut b = [b'-'; LOOP_LINE_LEN];
    let prefix = b"minix.rs battery: vfs long write ";
    let mut i = 0;
    while i < prefix.len() {
        b[i] = prefix[i];
        i += 1;
    }
    // The tail sits at the very end, past the clamp, and ends the line.
    let tail = b"vfs-loop-end\n";
    let base = LOOP_LINE_LEN - tail.len();
    let mut j = 0;
    while j < tail.len() {
        b[base + j] = tail[j];
        j += 1;
    }
    b
}

const _: () = assert!(LOOP_LINE_LEN > CDEV_MAX_IO);

/// A virtual address that is **not** mapped in the battery's address space,
/// for the `EFAULT` probes.
///
/// The image is linked at `0x0010_0000` (`user.ld`) and is a little over a
/// hundred kilobytes; the exec stack is at the top of the user region, just
/// under the device window; and the battery never grows its break, and maps
/// nothing but the one page [`vm_brk_probe`] asks for and gives back — in
/// VM's arena, sixteen megabytes above the image, and never touched. So
/// everything between the image's end and the stack's guard page is a hole,
/// `0x0030_0000` with it. Touching it costs no page fault: the
/// kernel's copy engine *walks* the page tables and answers `EFAULT` (D5)
/// rather than dereferencing, so a probe cannot SIGSEGV the process making it.
///
/// The probe only proves what it claims if the address is well-formed enough to
/// reach the page-table walk — an address VFS's own `user_range_ok` pre-check
/// rejected would answer `EFAULT` one hop earlier and silently test the wrong
/// thing. The guards below pin exactly that: non-NULL and below `USER_VA_TOP`, so
/// every range check on the way down passes, clear of the kernel's device
/// window, which *is* mapped in some address spaces, and below the stack and
/// its guard. The one fact it also depends on — that the image ends below it —
/// stays prose, because the link layout is not a shared constant a user
/// program can see; the `SYS_EXEC` trace prints it (`name=battery …
/// image_end=`), and a battery grown past two megabytes would say so there.
const UNMAPPED_VA: u64 = 0x0030_0000;

const _: () = assert!(UNMAPPED_VA != 0);
const _: () = assert!(UNMAPPED_VA < USER_VA_TOP);
const _: () = assert!(UNMAPPED_VA < USER_DEVICE_WINDOW_BASE);
const _: () = assert!(UNMAPPED_VA < USER_REGION_LIMIT);

/// One program of the rotation: what a child execs, and what it exits with
/// when nothing went wrong.
struct Target {
    /// The `PM_EXEC` target: a boot-module name, or an absolute path.
    path: &'static str,
    /// The exit code the program ends with.
    exit: i32,
    /// Whether `kernel/build.rs` may have packed the `worker` ELF under this
    /// path — what it does for every C program when the build has no C
    /// toolchain. Such a stand-in exits with `worker`'s code, and
    /// [`exit_is_expected`] accepts that too: the battery cannot tell which
    /// was packed, and a boot built without a C toolchain must not fail here.
    /// The C programs' own markers are what say which one ran.
    may_be_worker: bool,
}

/// What a round of the rotation execs, one child each, in this order.
///
/// **`worker` must stay first.** It is slice 5.5's exec-stack probe, and the
/// verdict is keyed on the pid of the first child [`rotation`] forks from
/// slot 0 (the two proof children forked before the rotation are not it), so
/// reordering this array silently retires the `exec stack ok` marker while
/// leaving every other marker in place.
///
/// The entries are *different forms*, not just different programs. `worker` is a
/// boot-image module name — slice 4.7's form. [`ROOTFS_HELLO_PATH`] is an
/// absolute path, so it goes through slice 5.9's whole chain: PM → VFS → MFS →
/// the root device, staged, granted, and read by the kernel through that
/// grant. Since 5.9 dropped `hello` from the boot archive there is no other
/// way to reach it, which is what makes the C markers *proof* of exec-from-FS
/// rather than merely compatible with it.
///
/// `bigprog` is third: the user VA map's regression fixture (pre-Phase-6 chunk
/// 2). It is a module name, like `worker` — a 2 MiB `.bss` image does not need
/// to come off the filesystem to prove the VA ceiling is gone, and keeping it
/// out of the rootfs leaves the image size and the boot budget untouched.
///
/// [`ROOTFS_FILEIO_PATH`] is fourth (pre-Phase-6 chunk 5): the C file-I/O
/// proof, an absolute path like `hello` and through the same chain.
///
/// [`ROOTFS_ARGS_PATH`] is fifth (pre-Phase-7 chunk 7, spec U9): the C program
/// of two source files, which prints its argument vector. A third absolute
/// path, through the same chain. **It is last, and stays after everything that
/// was here before it**: the boot's fork-slot markers name the first round's
/// slots in this order (`tests/qemu-boot.expected`), so an entry put ahead of
/// an older one renumbers them.
///
/// **The exit codes.** `worker` exits with [`EXEC_STACK_PROBE_PASS`] when the
/// frame it was handed checked out. `hello`, `bigprog`, `fileio` and `args`
/// exit 0. A child a signal ended is reaped with neither: its status is the
/// signal's number in the low seven bits and no exit code at all, so the
/// status check catches a death as surely as a wrong exit code, for all five,
/// and names it (`rotation FAIL … killed sig=<n>`, [`rotation_fail_line`]).
/// What the check cannot see is a program that exits 0 having done nothing:
/// for the four that exit 0, their console lines are what prove they ran.
///
/// **Exactly one `fileio` is alive at a time**, by construction: a round forks
/// one and reaps all five of its children before the next round forks
/// another. That matters because `fileio` truncates and rewrites the one
/// `/etc/seekhole`, and two of them side by side flake `seek-hole FAIL` / `FAIL
/// not-truncated`.
const ROTATION: [Target; 5] = [
    Target {
        path: "worker",
        exit: EXEC_STACK_PROBE_PASS,
        may_be_worker: false,
    },
    Target {
        path: ROOTFS_HELLO_PATH,
        exit: 0,
        may_be_worker: true,
    },
    Target {
        path: "bigprog",
        exit: 0,
        may_be_worker: false,
    },
    Target {
        path: ROOTFS_FILEIO_PATH,
        exit: 0,
        may_be_worker: true,
    },
    Target {
        path: ROOTFS_ARGS_PATH,
        exit: 0,
        may_be_worker: true,
    },
];

// Each target has to fit the `PM_EXEC` payload field, which is a whole path's
// worth since slice 5.9 — a module name that fit the old 16-byte field still
// fits. What PM caps at `EXEC_NAME_LEN` is a path's *basename*, not the path.
const _: () = {
    let mut i = 0;
    while i < ROTATION.len() {
        assert!(!ROTATION[i].path.is_empty(), "an empty target is EINVAL");
        assert!(ROTATION[i].path.len() < PM_EXEC_PATH_MAX);
        assert!(ROTATION[i].exit >= 0 && ROTATION[i].exit <= 0xff);
        i += 1;
    }
};

/// Rounds the rotation runs (chunk 6, spec B7). Three, each for a reason: the
/// first is every program's first exec, which the programs' own markers need;
/// the second runs each fork slot a second time under an advanced endpoint
/// generation, the exec-teardown proof one pass cannot give; the third reuses
/// a slot that has already been reused once, so the second round's own
/// teardown is exercised too.
const ROTATION_ROUNDS: usize = 3;

/// Children the whole rotation forks and reaps: the `n=` of `rotation ok`.
const ROTATION_CHILDREN: usize = ROTATION_ROUNDS * ROTATION.len();

const _: () = assert!(ROTATION_ROUNDS > 0);

/// The exit status of a forked child whose `PM_EXEC` was refused: it could
/// not become the program it was forked to run. Positive and unlike every
/// other status here, so the parent's check names it (`status=0x4500`).
const EXEC_REFUSED: i32 = 0x45;

/// The battery's own exit status when it ends without having reaped every
/// child it forked: [`finish`] could not wait for its proof children, or the
/// rotation abandoned a round ([`end_status`]). Not [`BATTERY_PASS`], which is
/// all that matters: `init` prints `battery FAIL status=0x100`.
const ENDED_EARLY: i32 = 1;

const _: () = assert!(EXEC_REFUSED > 0 && EXEC_REFUSED <= 0xff);
const _: () = assert!(EXEC_REFUSED != EXEC_STACK_PROBE_PASS && EXEC_REFUSED != BATTERY_PASS);
const _: () = assert!(ENDED_EARLY != BATTERY_PASS);

/// Build a request message to PM: no payload, `m_source` is stamped by the kernel.
#[cfg_attr(test, allow(dead_code))]
fn pm_msg(m_type: i32) -> Message {
    Message {
        m_source: 0,
        m_type,
        payload: [0u8; 96],
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    let pm = boot_endpoint(PM_PROC_NR);
    // By boot endpoint, not through DS: the user privilege opens `ipc_to` to
    // PM, VFS and VM alone, so the battery could not ask DS even if it wanted
    // to. That is the point of the user grade — a user process talks to
    // servers, not to the registry.
    let vfs = boot_endpoint(VFS_PROC_NR);

    announce(vfs);
    // Slice 6.5: the console-read proof child. Forked **here** — after the
    // console write path it reports over, and before the battery's first file
    // read — so that everything below runs with a `read(0)` parked in
    // VFS, or about to be. Nothing in the prologue waits for it: the child
    // blocks until somebody feeds the console, which on an unfed boot is
    // never. See [`fork_stdin_probe`].
    //
    // Slice 6.6: the second console's proof child, forked **second** and
    // straight after the first. The order is the arrangement `[diag vfs]
    // cons.other ok` proves held: the `read(0)` child parks at once, the other
    // opens and writes `/dev/hvc0` before it parks, so the console reader is
    // the OLDER entry in VFS's park table when the virtio console's
    // notification arrives and the walk has to pass over it. See
    // [`fork_hvc0_probe`].
    let mut proofs = ProofChildren {
        stdin: fork_stdin_probe(pm, vfs),
        hvc0: fork_hvc0_probe(pm, vfs),
    };
    // The read path runs after the console write path, and the order is
    // load-bearing in the usual direction: a hang inside it localizes to the
    // `fs.*` markers instead of taking 5.4's, 5.5's and 5.6's with it. Do not
    // reorder this prologue.
    fs_demo(vfs);
    // Slice 5.11: the device nodes. After the read path (a device open goes
    // through `VFS_OPEN` like any other) and before the write battery, so a hang
    // here localizes to the `dev.*` markers. Cheap — no filesystem traffic.
    dev_demo(vfs);
    // Slice 6.4: the persistence probe. After the read path and the device
    // probes -- it needs `open`, `read` and `close` to work, and a hang inside
    // it then localizes to `persist` instead of taking `fs.read` and `dev.*`
    // with it -- and **before** the write battery, for two reasons. A reboot of
    // a used disk image is judged by this probe's line alone and stopped right
    // after it (spec P9), so nothing the battery does to its own leftovers is
    // in the way; and the generation it prints is then what the *previous*
    // boot left on the device, read before this boot has written a single
    // block. The cost of the placement is that its rewrite is the first
    // filesystem write of the boot, ahead of `fs.write`: a broken write path
    // shows as `persist FAIL` first and `fs.write FAIL` right behind it. See
    // [`persist_demo`].
    persist_demo(vfs);
    // The filesystem write path runs after the read path it depends on — the
    // same rule — so a hang inside it localizes to the `fs.write` marker instead
    // of taking 5.4's, 5.5's, 5.6's and 5.8's with it. See [`write_demo`].
    write_demo(vfs);
    // Slice 5.10b. `trunc_demo` runs **immediately after** `write_demo`: it
    // truncates what that probe wrote, and running it first would truncate an
    // empty file and prove nothing.
    trunc_demo(vfs);
    create_demo(vfs);
    dirgrow_demo(vfs);
    hole_demo(vfs);
    // The leak probe issues 512 deliberately failing writes, so it goes last
    // among the filesystem probes — the standing rule that a battery of
    // malformed requests must not be able to take the proofs before it down with
    // it if a peer wedges on one.
    leak_probe(vfs);
    // The exec battery runs last in the prologue, the standing rule: a hang
    // inside it localizes to `exec.deny` instead of taking 5.4's, 5.5's, 5.6's,
    // 5.8's and 5.10a's markers with it. Every probe execs *the battery itself*
    // and must fail — see [`exec_denials`].
    exec_denials(pm, vfs);
    // Pre-Phase-7 chunk 8: the request PM does not serve. After the exec
    // battery and so the last thing in the prologue, by that same rule: it is
    // the newest probe, and the one way it fails that is not a `FAIL` line is
    // a PM that drops the request — a battery blocked here for good — which
    // then costs `pm.enosys` and what follows it, and none of the proofs
    // above. It forks nothing, so the rotation's fork slots are where they
    // were. See [`pm_enosys_probe`].
    pm_enosys_probe(pm, vfs);

    let abandoned = rotation(pm, vfs, &mut proofs);
    // Pre-Phase-7 chunk 8: the C process proof, once, **after** the rotation
    // has forked and reaped its last round (spec R9). Not a rotation entry:
    // `spawn` forks, and a forking child inside a round would move the fork
    // slots the boot's markers name and spend the pool's headroom at its
    // widest point. Here the rotation's children are gone, so the slots it
    // and its one child take are ones nothing names. See [`spawn_proof`].
    let unreaped = spawn_proof(pm, vfs);
    // Slice 7.1: the descriptor proofs, **after the rotation and beside
    // `spawn`** for `spawn`'s reason (spec X11): three of them fork, one
    // after another, and here each fork takes a slot no marker names. After
    // `spawn`, the standing
    // rule: they are the newest, so a hang in one costs its own line and
    // what follows it, and none of the proofs above. See [`fd_proofs`].
    let fd_unreaped = fd_proofs(pm, vfs);
    // Slice 7.2: the process proofs, **after the rotation** for the same
    // reason (spec Y7) — every fork here takes a slot no marker names — and
    // after the descriptor proofs by the standing rule: the newest last.
    // Its own last probe fills the fork pool, so nothing that forks may
    // follow it but the end. See [`identity_proofs`].
    let id_unreaped = identity_proofs(pm, vfs, &mut proofs);
    finish(
        pm,
        vfs,
        &mut proofs,
        abandoned || unreaped || fd_unreaped || id_unreaped,
    )
}

/// The pids of the two proof children that are still alive, 0 for one that
/// has been reaped or was never forked. `alloc_pid` never hands out 0.
///
/// Both come back whenever they happen to: on a fed boot some time after the
/// feeder wrote to their console — in the middle of the rotation or after it,
/// by the feeder's clock — and on an unfed one never. So every `wait()` in
/// this program can return one of them, and every one asks here first.
struct ProofChildren {
    /// The `read(0)` child ([`stdin_probe_child`]).
    stdin: i32,
    /// The `/dev/hvc0` child ([`hvc0_probe_child`]).
    hvc0: i32,
}

impl ProofChildren {
    /// If `pid` is a live proof child's, forget it and return the word that
    /// names it in a `FAIL` line.
    fn take(&mut self, pid: i32) -> Option<&'static [u8]> {
        if pid == 0 {
            None
        } else if pid == self.stdin {
            self.stdin = 0;
            Some(STDIN_MARKER)
        } else if pid == self.hvc0 {
            self.hvc0 = 0;
            Some(HVC0_MARKER)
        } else {
            None
        }
    }

    /// How many are still on the books: forked and not yet reaped, whether
    /// alive or already a zombie. What [`proc_cap_probe`] counts.
    fn live(&self) -> usize {
        usize::from(self.stdin != 0) + usize::from(self.hvc0 != 0)
    }

    /// Whether neither is alive.
    fn none_left(&self) -> bool {
        self.stdin == 0 && self.hvc0 == 0
    }

    /// Whether the `read(0)` child is alive and the `/dev/hvc0` child is not.
    fn only_stdin_left(&self) -> bool {
        self.stdin != 0 && self.hvc0 == 0
    }
}

/// The children of one round that have been forked and not yet reaped, by
/// their slot in [`ROTATION`]; 0 for a slot whose child was reaped or whose
/// fork was refused.
struct Round {
    pids: [i32; ROTATION.len()],
}

impl Round {
    /// How many of the round's children are still to be reaped.
    fn live(&self) -> usize {
        self.pids.iter().filter(|&&p| p != 0).count()
    }

    /// If `pid` is one of the round's, forget it and return its slot.
    fn take(&mut self, pid: i32) -> Option<usize> {
        if pid == 0 {
            return None;
        }
        let slot = self.pids.iter().position(|&p| p == pid)?;
        self.pids[slot] = 0;
        Some(slot)
    }
}

/// Whose exit status is slice 5.5's exec-stack verdict, by pid, and whether
/// that verdict has been given: the first `worker` the rotation *managed to
/// fork* — round 1's, or a later round's if every `worker` fork before it was
/// refused. (Every marker that names it assumes round 1's; a refused fork has
/// already failed the boot with its own `rotation FAIL … fork` line.)
///
/// By pid because a `wait()` can return any child; 0 is "not forked yet".
struct ExecStackProbe {
    pid: i32,
    reported: bool,
}

impl ExecStackProbe {
    /// Make `pid` the probe if there is none yet. The rotation offers every
    /// `worker` it forks; only the first sticks.
    fn offer(&mut self, pid: i32) {
        if self.pid == 0 {
            self.pid = pid;
        }
    }

    /// Whether `pid`, just reaped, is the probe and its verdict is still to
    /// be given — true once, for that pid alone, and never for pid 0.
    fn take(&mut self, pid: i32) -> bool {
        if pid == 0 || pid != self.pid || self.reported {
            return false;
        }
        self.reported = true;
        true
    }
}

/// Whose a pid that a `wait()` inside a round just returned is — what
/// [`classify`] decides and [`rotation`]'s reap loop acts on.
#[derive(Debug, PartialEq, Eq)]
enum Reaped {
    /// A proof child ([`ProofChildren`]), with the word that names it in a
    /// `FAIL` line. Absorbed: it is not the round's and does not count.
    Proof(&'static [u8]),
    /// One of this round's own, by its slot in [`ROTATION`].
    Own {
        slot: usize,
        /// Whether it is also the exec-stack probe, verdict still owed.
        is_probe: bool,
    },
    /// Neither: a rotation child no longer on any round's books, left over
    /// from a round that was abandoned. The battery has no other children.
    Stray {
        /// Whether it is the exec-stack probe all the same — the first
        /// `worker`, of a round abandoned before it reaped it. Its verdict is
        /// still its own, and still given.
        is_probe: bool,
    },
}

/// Decide whose `pid` is, and take it off whichever books hold it.
///
/// The order of the three questions is the rule. The proof children first: a
/// proof child is never a rotation child. Then the probe, **before** the
/// round is asked and whatever the round answers — a first `worker` whose
/// round was abandoned is on no round's books when a later round's `wait()`
/// returns it, and asking the round first would report it as a stray and
/// lose `exec stack ok` for good. The round last.
fn classify(
    pid: i32,
    proofs: &mut ProofChildren,
    probe: &mut ExecStackProbe,
    round: &mut Round,
) -> Reaped {
    if let Some(marker) = proofs.take(pid) {
        return Reaped::Proof(marker);
    }
    let is_probe = probe.take(pid);
    match round.take(pid) {
        Some(slot) => Reaped::Own { slot, is_probe },
        None => Reaped::Stray { is_probe },
    }
}

/// The status PM encodes for a normal exit with `code`: the code in bits
/// 8..16 and nothing else set — what [`decode`] reads back as
/// `WaitStatus::Exited(code)`.
const fn wexit(code: i32) -> i32 {
    (code & 0xff) << 8
}

/// Whether `status` is what a child that ran `target` is reaped with when
/// nothing went wrong: a normal exit with the program's code — or, where the
/// build may have packed `worker` in its place, with `worker`'s.
fn exit_is_expected(target: &Target, status: i32) -> bool {
    status == wexit(target.exit) || (target.may_be_worker && status == wexit(EXEC_STACK_PROBE_PASS))
}

/// `fork()` through PM. PM replies to both halves of the SENDREC: 0 in the
/// child, the child's pid (`> 0`) in the parent, a negative errno when it
/// refused (`EAGAIN` with the fork pool full). A trap that failed outright
/// comes back as its own negative errno.
#[cfg_attr(test, allow(dead_code))]
fn fork(pm: Endpoint) -> i32 {
    let mut m = pm_msg(PM_FORK);
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// `wait()` through PM: block until a child has ended — exited, or been
/// killed — and return its pid and its status, the word [`decode`] reads; or
/// `Err` with what PM, or the trap, answered instead of a pid (`ECHILD` with
/// no child left). The payload is zeroed, which asks for any child.
#[cfg_attr(test, allow(dead_code))]
fn wait_child(pm: Endpoint) -> Result<(i32, i32), i32> {
    let mut w = pm_msg(PM_WAIT);
    let trap_rc = ipc_sendrec(pm, &mut w);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if w.m_type <= 0 {
        return Err(w.m_type);
    }
    Ok((w.m_type, rd_i32(&w, PM_WAIT_STATUS_OFF)))
}

/// `waitpid(pid, …, 0)` through PM (pre-Phase-7 chunk 8, spec P4): block until
/// the child `pid` has ended, and return what PM answered — the pid it reaped,
/// which is `pid` or PM is wrong, and the status word [`decode`] reads; or
/// `Err` with what PM, or the trap, answered instead of a pid (`ECHILD` when
/// `pid` is not a child of the caller).
///
/// [`wait_child`] with one field set: the pid at [`PM_WAIT_PID_OFF`], and the
/// options beside it left zero, which is a blocking wait. **Only that child's
/// end completes it** — a proof child that exits meanwhile stays a zombie for
/// a later `wait()` to return, so a caller of this has no reaped pid to
/// classify.
#[cfg_attr(test, allow(dead_code))]
fn wait_pid(pm: Endpoint, pid: i32) -> Result<(i32, i32), i32> {
    let mut w = pm_msg(PM_WAIT);
    w.payload[PM_WAIT_PID_OFF..PM_WAIT_PID_OFF + 4].copy_from_slice(&pid.to_ne_bytes());
    let trap_rc = ipc_sendrec(pm, &mut w);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if w.m_type <= 0 {
        return Err(w.m_type);
    }
    Ok((w.m_type, rd_i32(&w, PM_WAIT_STATUS_OFF)))
}

// ----- Pre-Phase-7 chunk 8: processes from C --------------------------------

/// The C process proof, `userland/spawn`: what [`spawn_proof`] execs and what
/// it exits with when every step it makes passed.
///
/// A [`Target`] like the rotation's, and for the one thing the rotation's
/// have: `kernel/build.rs` packs the `worker` ELF under this path too when the
/// build has no C toolchain, that stand-in exits with `worker`'s code, and
/// [`exit_is_expected`] accepts it — a boot built without a C toolchain must
/// not fail here, and `spawn`'s own lines are what say the real one ran.
const SPAWN: Target = Target {
    path: ROOTFS_SPAWN_PATH,
    exit: 0,
    may_be_worker: true,
};

const _: () = assert!(!SPAWN.path.is_empty() && SPAWN.path.len() < PM_EXEC_PATH_MAX);

/// The word that names this step in its `FAIL` lines.
const SPAWN_MARKER: &[u8] = b"spawn";

/// The step's pass line.
const SPAWN_OK_LINE: &[u8] = b"minix.rs battery: spawn ok\n";

/// Run `/bin/spawn` once and report how it ended (pre-Phase-7 chunk 8, spec
/// P10 and R9): fork, exec it in the child with no argument block, wait for
/// that child **by pid** ([`wait_pid`]) and check its status.
///
/// `spawn` is the C program that proves processes from C — `fork`, `execve`
/// with arguments and an environment, `waitpid` and `kill` through musl — and
/// it prints its own lines (`minix.rs spawn: …`); the proofs are those. This
/// step adds the parent's half: that the program was exec'd off the root
/// filesystem, ran, and exited 0, which it does only when every one of its
/// steps passed. It is also the battery's own use of a wait by pid — every
/// other `wait()` here asks for any child.
///
/// **By pid, so the proof children are not in the way.** One of them exiting
/// while `spawn` runs does not complete this wait; it stays a zombie and
/// [`finish`] reaps it. That is why this step, unlike a round of the
/// rotation, asks [`ProofChildren`] nothing.
///
/// **Fork slots.** The rotation's children have all been reaped (or, after an
/// abandoned round, already reported), so `spawn` and the one child it has
/// alive at a time take two slots on top of the battery's and its proof
/// children's three: five of the pool's 44 (`NR_SERVED_PROCS` less the boot
/// and stub slots), under the rotation's eight.
/// The slots are whichever are free, and no marker names them.
///
/// One line:
///
/// - `minix.rs battery: spawn ok` ([`SPAWN_OK_LINE`], fd 1) — it exited 0 (or
///   with `worker`'s code, when `worker` was packed in its place);
/// - `minix.rs battery: spawn FAIL status=0x<hex>` (fd 2) — any other exit,
///   the status printed whole: `spawn` exits with the number of its first
///   failed step (`0xa00` is its first `fork()` failing), and `0x4500` is a
///   child whose exec was refused, which that child has also said itself:
///   `spawn FAIL exec rc=-<N>`;
/// - `minix.rs battery: spawn FAIL killed sig=<n>` (fd 2) — a signal ended it;
/// - `minix.rs battery: spawn FAIL fork rc=-<N>` (fd 2) — the battery's fork
///   was refused, and nothing ran;
/// - `minix.rs battery: spawn FAIL wait rc=-<N>` or `… wait pid=<p>` (fd 2) —
///   the wait failed, or PM handed back a child that was not asked for.
///
/// **A failure here does not change the battery's exit status**, with one
/// exception. The battery's verdict is "ran to its end, every child reaped"
/// ([`BATTERY_PASS`]), not "every proof passed": a `spawn` that failed
/// printed forbidden lines, its own and the one above, and those are what
/// fail the boot — the rule every proof here follows. The exception is the
/// wait: returns whether the child was forked and **not reaped**, which
/// [`finish`] treats as it treats an abandoned round — the child may be alive
/// and still printing, so no `kbd wait` and no [`BATTERY_PASS`].
#[cfg_attr(test, allow(dead_code))]
fn spawn_proof(pm: Endpoint, vfs: Endpoint) -> bool {
    let pid = match fork(pm) {
        0 => {
            // The child, as in the rotation: on success this never returns.
            let rc = exec_request(pm, SPAWN.path.as_bytes());
            report_rc(vfs, SPAWN_MARKER, b"exec", rc);
            exit_request(pm, EXEC_REFUSED)
        }
        pid if pid > 0 => pid,
        rc => {
            report_rc(vfs, SPAWN_MARKER, b"fork", rc);
            return false;
        }
    };
    match wait_pid(pm, pid) {
        Ok((got, status)) if got == pid => {
            if exit_is_expected(&SPAWN, status) {
                let _ = vfs_write(vfs, STDOUT, SPAWN_OK_LINE);
            } else {
                let mut line = [0u8; SPAWN_FAIL_LEN];
                let n = spawn_fail_line(&mut line, status);
                let _ = vfs_write(vfs, STDERR, &line[..n]);
            }
            false
        }
        Ok((got, _)) => {
            let mut line = [0u8; SPAWN_FAIL_LEN];
            let n = spawn_wrong_pid_line(&mut line, got);
            let _ = vfs_write(vfs, STDERR, &line[..n]);
            true
        }
        Err(rc) => {
            report_rc(vfs, SPAWN_MARKER, b"wait", rc);
            true
        }
    }
}

/// Room for the longest line [`spawn_fail_line`] and [`spawn_wrong_pid_line`]
/// write: the 29 bytes up to and including `FAIL `, then `killed sig=` and
/// ten digits at most (51 with the newline; `status=0x` and eight is 47,
/// `wait pid=` and ten is 49).
const SPAWN_FAIL_LEN: usize = 64;

/// Write [`spawn_proof`]'s line for a `spawn` reaped with a status it should
/// not have, with its newline, to the front of `line`, and return the length:
/// `minix.rs battery: spawn FAIL killed sig=<n>` when a signal ended it,
/// `minix.rs battery: spawn FAIL status=0x<hex>` for anything else — the
/// spellings [`rotation_fail_line`] uses.
fn spawn_fail_line(line: &mut [u8], status: i32) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: spawn FAIL ");
    if let WaitStatus::Signaled(sig) = decode(status) {
        n = append_killed(line, n, sig);
    } else {
        n = append(line, n, b"status=0x");
        n = append_hex(line, n, status as u32);
    }
    append(line, n, b"\n")
}

/// Write `minix.rs battery: spawn FAIL wait pid=<got>` and a newline to the
/// front of `line`, and return the length: a wait by pid that PM answered
/// with another child's.
fn spawn_wrong_pid_line(line: &mut [u8], got: i32) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: spawn FAIL wait pid=");
    n = append_dec(line, n, u64::from(got.unsigned_abs()));
    append(line, n, b"\n")
}

// ----- Slice 7.1: the descriptor model ---------------------------------------

/// What [`fd_inherit_probe`]'s child writes through the descriptor it
/// inherited. Its length is the offset the parent then reads back, and the
/// `off=` of the marker: the same constant on both sides of the fork.
const FD_INHERIT_TEXT: &[u8] = b"child";

// `fd.inherit ok off=5` is asserted whole by `tests/qemu-boot.expected`; the
// digit in the line is formatted from what `lseek` answered, which is compared
// with this length, and this is what says the marker file's `5` is that length.
const _: () = assert!(FD_INHERIT_TEXT.len() == 5);

/// The exit code of [`fd_inherit_probe`]'s child when its write moved every
/// byte. Positive and unlike every other status here, so a child that exits
/// without having written cannot read as a pass.
const FD_CHILD_PASS: i32 = 0x49;

/// The exit code of that child when its write did not.
const FD_CHILD_FAIL: i32 = 0x4a;

const _: () = assert!(FD_CHILD_PASS > 0 && FD_CHILD_PASS <= 0xff);
const _: () = assert!(FD_CHILD_FAIL > 0 && FD_CHILD_FAIL <= 0xff);
const _: () = assert!(FD_CHILD_PASS != FD_CHILD_FAIL);
const _: () = assert!(FD_CHILD_PASS != EXEC_REFUSED && FD_CHILD_FAIL != EXEC_REFUSED);

/// What C's `dup2(fd, -1)` puts in `VFS_DUP`'s target field. **Not** a
/// request for the lowest free descriptor — `VFS_DUP` has no such value (spec
/// X5) and plain `dup` is `F_DUPFD` with argument 0 ([`vfs_dup_lowest`]) — so
/// it is `EBADF`, which [`fd_deny_probe`] asks for twice.
const DUP_TARGET_MINUS_ONE: i32 = -1;

/// The floor [`fd_dup_probe`] hands `F_DUPFD`.
///
/// Above everything the probe holds (the battery's 0, 1 and 2, and two or
/// three descriptors from 3 up), so there are free descriptors **below** it
/// and landing on it shows the floor was honoured rather than lowest-free
/// from 0; and small, so it is inside any descriptor row VFS could plausibly
/// keep (`NR_FDS` is VFS's own and is 16; it was 8 before slice 7.1).
const FD_DUP_FLOOR: i32 = 6;

// The probe reads eight bytes of `/etc/motd` in two halves and compares them.
const FD_DUP_HALF: usize = 4;
const _: () = assert!(ROOTFS_MOTD.len() >= 2 * FD_DUP_HALF);

/// The one byte [`fd_mode_probe`] writes through its write-only descriptor
/// and reads back through its read-only one. Not [`SAMPLE`]'s first byte: the
/// refused write through the read-only descriptor carries `SAMPLE`, so a
/// write that was wrongly let through shows in the read-back.
const FD_MODE_BYTE: u8 = b'W';

const _: () = assert!(SAMPLE[0] != FD_MODE_BYTE);

/// `fcntl`'s `F_SETFL`, musl's value. **Not in `kernel_shared::fcntl`**,
/// because VFS serves no such command (spec X6: there is no status flag it
/// could change), which is the refusal [`fd_deny_probe`] asserts. The day VFS
/// honours it the probe fails loudly, and this constant moves there.
const F_SETFL: i32 = 4;

/// An `fcntl` command VFS does not know and never will: the commands are
/// small numbers (and Linux's extensions start at 1024), so the top of `i32`
/// stays nobody's. The `F_*` values are not a contiguous band, so there is no
/// "one past the last" to spell this against.
const FCNTL_UNKNOWN_CMD: i32 = i32::MAX;

/// The most descriptors [`fd_deny_probe`] will take while filling its row
/// before it gives up on ever seeing `EMFILE`. Far past any row VFS could
/// keep; the loop it bounds must not be able to run for ever.
const FD_FILL_LIMIT: usize = 4096;

/// A target descriptor, and an `F_DUPFD` floor, **outside any descriptor row
/// VFS could plausibly keep**. `NR_FDS` is VFS-local and deliberately not
/// imported — a user process has no business knowing it — so the fixed
/// out-of-range probes aim here, at the top of `i32`, and the row's real edge
/// is the one [`fd_deny_probe`] finds by filling the row.
const FD_FAR: i32 = i32::MAX;

/// Refusals [`fd_deny_probe`] asks for while its row is full, and after it
/// has made one hole in it. The `n=` of `fd.deny ok` is their sum — formatted
/// from the two tables' lengths, which these type — and
/// `tests/qemu-boot.expected` asserts the line whole, so adding a probe
/// without moving the marker makes the marker vanish.
const FD_DENY_FULL_PROBES: usize = 3;
const FD_DENY_HOLE_PROBES: usize = 17;

// The `n=20` of the marker file's line.
const _: () = assert!(FD_DENY_FULL_PROBES + FD_DENY_HOLE_PROBES == 20);

// `vfs.pm` puts its endpoints where [`desc_request`] puts its first two
// fields.
const _: () = assert!(VFS_PM_FORK_PARENT_OFF == VFS_FD_OFF);
const _: () = assert!(VFS_PM_FORK_CHILD_OFF == VFS_FCNTL_CMD_OFF);
const _: () = assert!(VFS_PM_EXEC_PROC_OFF == VFS_FD_OFF);

/// What a failed step of a descriptor probe has to say for itself, after the
/// step's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FdWhy {
    /// Nothing: the step's name is the whole story.
    Bare,
    /// What the request answered — a descriptor or a count where an errno
    /// was due, or the wrong errno. Printed signed.
    Rc(i32),
    /// The status a child was reaped with, printed whole in hex.
    Status(i32),
    /// A number that should have been another: an offset, a pid.
    Got(u64),
}

/// A failed step: its name and its detail.
type FdFail = (&'static [u8], FdWhy);

/// Room for the longest line the descriptor probes write, and slice 7.2's
/// process probes, which use the same builders: 18 bytes of prefix, a marker
/// of at most 13 (`orphan.zombie`), ` FAIL `, a step name of at most 20, and
/// ` status=0x` with eight digits or ` got=` with twenty — 83 with the
/// newline.
const FD_LINE_LEN: usize = 96;

/// Write `minix.rs battery: <marker> FAIL <step>` and its detail — ` rc=<n>`
/// (signed), ` status=0x<hex>` or ` got=<n>` — with a newline, to the front of
/// `line`, and return the length.
fn fd_fail_line(line: &mut [u8], marker: &[u8], fail: FdFail) -> usize {
    let (step, why) = fail;
    let mut n = append(line, 0, b"minix.rs battery: ");
    n = append(line, n, marker);
    n = append(line, n, b" FAIL ");
    n = append(line, n, step);
    match why {
        FdWhy::Bare => {}
        FdWhy::Rc(rc) => {
            n = append(line, n, b" rc=");
            if rc < 0 {
                n = append(line, n, b"-");
            }
            n = append_dec(line, n, u64::from(rc.unsigned_abs()));
        }
        FdWhy::Status(status) => {
            n = append(line, n, b" status=0x");
            n = append_hex(line, n, status as u32);
        }
        FdWhy::Got(got) => {
            n = append(line, n, b" got=");
            n = append_dec(line, n, got);
        }
    }
    append(line, n, b"\n")
}

/// Print a descriptor probe's `FAIL` line on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_fd_fail(vfs: Endpoint, marker: &[u8], fail: FdFail) {
    let mut line = [0u8; FD_LINE_LEN];
    let n = fd_fail_line(&mut line, marker, fail);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Write `minix.rs battery: <marker> ok`, then ` <key>=<value>` when there is
/// one, and a newline, to the front of `line`, and return the length.
fn fd_ok_line(line: &mut [u8], marker: &[u8], count: Option<(&[u8], u64)>) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: ");
    n = append(line, n, marker);
    n = append(line, n, b" ok");
    if let Some((key, value)) = count {
        n = append(line, n, b" ");
        n = append(line, n, key);
        n = append(line, n, b"=");
        n = append_dec(line, n, value);
    }
    append(line, n, b"\n")
}

/// Print a descriptor probe's pass line on fd 1.
#[cfg_attr(test, allow(dead_code))]
fn report_fd_ok(vfs: Endpoint, marker: &[u8], count: Option<(&[u8], u64)>) {
    let mut line = [0u8; FD_LINE_LEN];
    let n = fd_ok_line(&mut line, marker, count);
    let _ = vfs_write(vfs, STDOUT, &line[..n]);
}

/// The descriptors a descriptor probe has open, so that it closes every one
/// of them **on every path** — the rule every proof here follows, and the
/// reason is VFS's `pm-exit freed=` line: a descriptor the battery left open
/// would be a file its last holder never closed.
struct Held {
    /// The descriptors, `-1` for an empty place.
    fds: [i32; Held::MAX],
}

impl Held {
    /// More than any one probe holds at a time.
    const MAX: usize = 4;

    const fn new() -> Self {
        Self {
            fds: [-1; Held::MAX],
        }
    }

    /// Record `fd` if it is a descriptor (an errno is not), and hand it back.
    fn keep(&mut self, fd: i32) -> i32 {
        if fd >= 0
            && !self.fds.contains(&fd)
            && let Some(place) = self.fds.iter_mut().find(|place| **place < 0)
        {
            *place = fd;
        }
        fd
    }

    /// Forget `fd`: it has been closed, or replaced by a `dup` onto it and
    /// recorded again.
    fn forget(&mut self, fd: i32) {
        for place in self.fds.iter_mut().filter(|place| **place == fd) {
            *place = -1;
        }
    }

    /// Close `fd` and forget it; returns what VFS answered.
    #[cfg_attr(test, allow(dead_code))]
    fn close(&mut self, vfs: Endpoint, fd: i32) -> i32 {
        self.forget(fd);
        vfs_close(vfs, fd)
    }

    /// Close whatever is still held — the failure paths' cleanup; the answers
    /// are not looked at, the probe having failed already.
    #[cfg_attr(test, allow(dead_code))]
    fn close_all(&mut self, vfs: Endpoint) {
        for fd in self.fds {
            if fd >= 0 {
                let _ = vfs_close(vfs, fd);
            }
        }
        self.fds = [-1; Held::MAX];
    }
}

/// The descriptor proofs (slice 7.1, spec X11), **once, after the rotation
/// and beside [`spawn_proof`]** — so the three forks among them
/// ([`fd_inherit_probe`], [`fd_cloexec_probe`] and [`fds_proof`], each reaped
/// before the next) take slots no marker names, long past every trace head. Raw IPC, like everything here;
/// `/bin/fds` is the same proof through the C library.
///
/// Six probes, in spec X11's order, one line each: `fd.inherit`, `fd.dup`,
/// `fd.mode`, `fd.deny`, `fd.cloexec`, `vfs.pm`; then `/bin/fds` itself
/// ([`fds_proof`]), the C program, which says its own lines and earns the
/// battery's `fds ok`. A failed probe is reported and stepped over.
///
/// Returns whether a child was forked and **not reaped** — the wait of
/// [`fd_inherit_probe`], [`fd_cloexec_probe`] or [`fds_proof`] failed — which
/// [`finish`] treats as it treats an abandoned round.
#[cfg_attr(test, allow(dead_code))]
fn fd_proofs(pm: Endpoint, vfs: Endpoint) -> bool {
    let mut unreaped = fd_inherit_probe(pm, vfs);
    fd_dup_probe(vfs);
    fd_mode_probe(vfs);
    fd_deny_probe(vfs);
    unreaped |= fd_cloexec_probe(pm, vfs);
    vfs_pm_probe(vfs);
    unreaped |= fds_proof(pm, vfs);
    unreaped
}

/// Leave `/etc/scratch` as the image ships it and as [`trunc_demo`] left it:
/// empty. `fd.inherit`, `fd.mode` and `orphan` all write to it — it is the
/// one file here that is the battery's to scribble on — and nothing later may
/// find their bytes: an `O_TRUNC` open and a close.
#[cfg_attr(test, allow(dead_code))]
fn scratch_restore(vfs: Endpoint) -> Result<(), FdFail> {
    let fd = vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR | O_TRUNC);
    if fd < 0 {
        return Err((b"restore", FdWhy::Rc(fd)));
    }
    match vfs_close(vfs, fd) {
        OK => Ok(()),
        rc => Err((b"restore-close", FdWhy::Rc(rc))),
    }
}

/// `fd.inherit` — **the slice's proof** (spec X11, step 1): a forked child
/// has its parent's descriptors, and the two share one open file, offset and
/// all.
///
/// The battery opens `/etc/scratch` (truncating it) and forks. The child
/// opens nothing: it writes [`FD_INHERIT_TEXT`] through the descriptor number
/// it was born with and exits. The battery reaps it **by pid** — for
/// [`spawn_proof`]'s reason, a proof child may exit meanwhile — and asks
/// `lseek(fd, 0, SEEK_CUR)` of its own descriptor, which it has not touched
/// since the open: the answer is the child's write, or the descriptor is not
/// shared. Then it reads the bytes back through that descriptor, so the offset
/// is the offset of a file that holds them.
///
/// - `minix.rs battery: fd.inherit ok off=5` (fd 1) — the number is what
///   `lseek` answered, which was compared with the text's length;
/// - `minix.rs battery: fd.inherit FAIL <step> …` (fd 2) — `open`, `fork`,
///   `wait` (`rc=`, or `got=` another child's pid), `child status=0x<hex>`
///   (the child's write failed, which it has also said itself: `fd.inherit
///   FAIL write rc=`; or a signal ended it), `lseek` (`rc=`, or `got=` the
///   wrong offset — `got=0` is a child that wrote through an open file of its
///   own), `rewind`, `read`, `close`, `restore`.
///
/// The child does not close the descriptor: its exit drops its reference, and
/// the battery's own keeps the file open — which is the count VFS has to keep
/// right. (Remove the count from the fork copy and the child's exit frees the
/// parent's open file: spec §3's first mutation.)
///
/// Returns whether the child was forked and not reaped.
#[cfg_attr(test, allow(dead_code))]
fn fd_inherit_probe(pm: Endpoint, vfs: Endpoint) -> bool {
    let mut held = Held::new();
    let mut unreaped = false;
    let verdict = fd_inherit_steps(pm, vfs, &mut held, &mut unreaped);
    held.close_all(vfs);
    // Restored whichever way the steps ended, as [`fd_mode_probe`] does: a
    // failed `fd.inherit` must not leave its bytes for `fd.mode` to trip on.
    let restored = scratch_restore(vfs);
    match verdict.and_then(|off| restored.map(|()| off)) {
        Ok(off) => report_fd_ok(vfs, b"fd.inherit", Some((b"off", off))),
        Err(fail) => report_fd_fail(vfs, b"fd.inherit", fail),
    }
    unreaped
}

/// [`fd_inherit_probe`]'s steps; `Ok` with the offset `lseek` answered.
#[cfg_attr(test, allow(dead_code))]
fn fd_inherit_steps(
    pm: Endpoint,
    vfs: Endpoint,
    held: &mut Held,
    unreaped: &mut bool,
) -> Result<u64, FdFail> {
    let fd = held.keep(vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR | O_TRUNC));
    if fd < 0 {
        return Err((b"open", FdWhy::Rc(fd)));
    }
    let pid = match fork(pm) {
        0 => {
            // The child. `fd` is a number it never opened: it is in its row
            // because VFS copied the battery's.
            let n = vfs_write(vfs, fd, FD_INHERIT_TEXT);
            if n == FD_INHERIT_TEXT.len() as i32 {
                exit_request(pm, FD_CHILD_PASS)
            }
            report_fd_fail(vfs, b"fd.inherit", (b"write", FdWhy::Rc(n)));
            exit_request(pm, FD_CHILD_FAIL)
        }
        pid if pid > 0 => pid,
        rc => return Err((b"fork", FdWhy::Rc(rc))),
    };
    match wait_pid(pm, pid) {
        Ok((got, status)) if got == pid => {
            if status != wexit(FD_CHILD_PASS) {
                return Err((b"child", FdWhy::Status(status)));
            }
        }
        Ok((got, _)) => {
            *unreaped = true;
            return Err((b"wait", FdWhy::Got(u64::from(got.unsigned_abs()))));
        }
        Err(rc) => {
            *unreaped = true;
            return Err((b"wait", FdWhy::Rc(rc)));
        }
    }
    let want = FD_INHERIT_TEXT.len() as u64;
    let off = match vfs_lseek(vfs, fd, SEEK_CUR, 0) {
        Ok(off) if off == want => off,
        Ok(off) => return Err((b"lseek", FdWhy::Got(off))),
        Err(rc) => return Err((b"lseek", FdWhy::Rc(rc))),
    };
    match vfs_lseek(vfs, fd, SEEK_SET, 0) {
        Ok(0) => {}
        Ok(pos) => return Err((b"rewind", FdWhy::Got(pos))),
        Err(rc) => return Err((b"rewind", FdWhy::Rc(rc))),
    }
    let mut buf = [0u8; FD_INHERIT_TEXT.len()];
    let n = vfs_read(vfs, fd, &mut buf);
    if n != FD_INHERIT_TEXT.len() as i32 || buf != FD_INHERIT_TEXT {
        return Err((b"read", FdWhy::Rc(n)));
    }
    match held.close(vfs, fd) {
        OK => Ok(off),
        rc => Err((b"close", FdWhy::Rc(rc))),
    }
}

/// `fd.dup` (spec X11, step 2): `dup`, `dup2` and `F_DUPFD` each make another
/// reference to **the same open file**.
///
/// On `/etc/motd`, read-only, in this order:
///
/// 1. `dup` — `F_DUPFD` with argument 0, the lowest free descriptor
///    ([`vfs_dup_lowest`]) — answers the next one up;
///    four bytes read through the copy are the file's first four, and `lseek`
///    on the **original** then says 4 — one offset, two descriptors.
/// 2. The original is closed and the copy still reads, the next four bytes:
///    a close drops one reference, not the file.
/// 3. A second open of the file — its own open file, at offset 0, which is
///    checked — is the target of a `VFS_DUP` **onto an open descriptor**
///    (`dup2`): the answer is the target, and `lseek` there now says 8. The
///    descriptor was replaced, and the open file it had held was closed
///    silently in the same request.
/// 4. `F_DUPFD` with [`FD_DUP_FLOOR`] lands on the floor — at or above it,
///    and the lowest such — and shares the offset too.
///
/// - `minix.rs battery: fd.dup ok` (fd 1);
/// - `minix.rs battery: fd.dup FAIL <step> …` (fd 2), the step being `open`,
///   `dup`, `read-copy`, `shared-offset`, `close-original`,
///   `read-after-close`, `open-target`, `target-offset`, `dup2`,
///   `dup2-offset`, `dupfd`, `dupfd-offset` or `close`.
#[cfg_attr(test, allow(dead_code))]
fn fd_dup_probe(vfs: Endpoint) {
    let mut held = Held::new();
    let verdict = fd_dup_steps(vfs, &mut held);
    held.close_all(vfs);
    match verdict {
        Ok(()) => report_fd_ok(vfs, b"fd.dup", None),
        Err(fail) => report_fd_fail(vfs, b"fd.dup", fail),
    }
}

/// Require `lseek(fd, 0, SEEK_CUR)` to answer `want`, or fail `step`.
#[cfg_attr(test, allow(dead_code))]
fn expect_offset(vfs: Endpoint, fd: i32, want: u64, step: &'static [u8]) -> Result<(), FdFail> {
    match vfs_lseek(vfs, fd, SEEK_CUR, 0) {
        Ok(off) if off == want => Ok(()),
        Ok(off) => Err((step, FdWhy::Got(off))),
        Err(rc) => Err((step, FdWhy::Rc(rc))),
    }
}

/// [`fd_dup_probe`]'s steps.
#[cfg_attr(test, allow(dead_code))]
fn fd_dup_steps(vfs: Endpoint, held: &mut Held) -> Result<(), FdFail> {
    let (first, rest) = ROOTFS_MOTD.split_at(FD_DUP_HALF);
    let second = &rest[..FD_DUP_HALF];
    let mut buf = [0u8; FD_DUP_HALF];

    let orig = held.keep(vfs_open_flags(vfs, ROOTFS_MOTD_PATH, O_RDONLY));
    if orig < 0 {
        return Err((b"open", FdWhy::Rc(orig)));
    }
    // `orig` was the lowest free descriptor a moment ago and the battery holds
    // nothing above it, so the lowest free one now is the next.
    let copy = held.keep(vfs_dup_lowest(vfs, orig));
    if copy != orig + 1 {
        return Err((b"dup", FdWhy::Rc(copy)));
    }
    let n = vfs_read(vfs, copy, &mut buf);
    if n != FD_DUP_HALF as i32 || buf != first {
        return Err((b"read-copy", FdWhy::Rc(n)));
    }
    expect_offset(vfs, orig, FD_DUP_HALF as u64, b"shared-offset")?;

    let rc = held.close(vfs, orig);
    if rc != OK {
        return Err((b"close-original", FdWhy::Rc(rc)));
    }
    let n = vfs_read(vfs, copy, &mut buf);
    if n != FD_DUP_HALF as i32 || buf != second {
        return Err((b"read-after-close", FdWhy::Rc(n)));
    }

    // An open descriptor for `dup2` to land on. It takes the number the
    // original just gave up, and it is a different open file: offset 0.
    let target = held.keep(vfs_open_flags(vfs, ROOTFS_MOTD_PATH, O_RDONLY));
    if target < 0 {
        return Err((b"open-target", FdWhy::Rc(target)));
    }
    expect_offset(vfs, target, 0, b"target-offset")?;
    let rc = vfs_dup(vfs, copy, target, 0);
    if rc != target {
        held.keep(rc);
        return Err((b"dup2", FdWhy::Rc(rc)));
    }
    expect_offset(vfs, target, 2 * FD_DUP_HALF as u64, b"dup2-offset")?;

    let floored = held.keep(vfs_fcntl(vfs, copy, F_DUPFD, FD_DUP_FLOOR as u64));
    if floored != FD_DUP_FLOOR {
        return Err((b"dupfd", FdWhy::Rc(floored)));
    }
    expect_offset(vfs, floored, 2 * FD_DUP_HALF as u64, b"dupfd-offset")?;

    for fd in [copy, target, floored] {
        let rc = held.close(vfs, fd);
        if rc != OK {
            return Err((b"close", FdWhy::Rc(rc)));
        }
    }
    Ok(())
}

/// `fd.mode` (spec X3 and X11, step 3): a descriptor honours the access mode
/// it was opened with, and `F_GETFL` reports it.
///
/// On `/etc/scratch`, which is empty when this starts and when it ends
/// ([`scratch_restore`]) — the file the refused write is aimed at has to be
/// one whose accidental write destroys nothing:
///
/// 1. Opened `O_WRONLY`: `F_GETFL` says so; a read is `EBADF`, and so is a
///    **zero-length** read — the mode is judged before the length (plan
///    ruling 7); a one-byte write succeeds, which is the control: the
///    descriptor is not simply dead.
/// 2. Opened `O_RDONLY`: `F_GETFL` says so; a write is `EBADF`, a zero-length
///    one too; a read returns the one byte step 1 wrote and the next is end
///    of file — so the refused write wrote nothing.
/// 3. Opened `O_RDWR`: `F_GETFL` says so.
///
/// - `minix.rs battery: fd.mode ok` (fd 1);
/// - `minix.rs battery: fd.mode FAIL <step> rc=<n>` (fd 2), the step naming
///   the mode and the call: `open-wronly`, `getfl-wronly`, `read-wronly`,
///   `read0-wronly`, `write-wronly`, `close-wronly`, and so on for `rdonly`
///   and `rdwr`, then `restore`.
#[cfg_attr(test, allow(dead_code))]
fn fd_mode_probe(vfs: Endpoint) {
    let mut held = Held::new();
    let verdict = fd_mode_steps(vfs, &mut held);
    held.close_all(vfs);
    match verdict.and(scratch_restore(vfs)) {
        Ok(()) => report_fd_ok(vfs, b"fd.mode", None),
        Err(fail) => report_fd_fail(vfs, b"fd.mode", fail),
    }
}

/// Require `rc == want`, or fail `step` with what came back.
fn expect_rc(rc: i32, want: i32, step: &'static [u8]) -> Result<(), FdFail> {
    if rc == want {
        Ok(())
    } else {
        Err((step, FdWhy::Rc(rc)))
    }
}

/// [`fd_mode_probe`]'s steps.
#[cfg_attr(test, allow(dead_code))]
fn fd_mode_steps(vfs: Endpoint, held: &mut Held) -> Result<(), FdFail> {
    let mut one = [0u8; 1];
    let addr = one.as_mut_ptr() as usize as u64;

    let w = held.keep(vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_WRONLY));
    if w < 0 {
        return Err((b"open-wronly", FdWhy::Rc(w)));
    }
    expect_rc(vfs_fcntl(vfs, w, F_GETFL, 0), O_WRONLY, b"getfl-wronly")?;
    expect_rc(vfs_read(vfs, w, &mut one), EBADF, b"read-wronly")?;
    expect_rc(
        vfs_request(vfs, VFS_READ, w, addr, 0),
        EBADF,
        b"read0-wronly",
    )?;
    expect_rc(vfs_write(vfs, w, &[FD_MODE_BYTE]), 1, b"write-wronly")?;
    expect_rc(held.close(vfs, w), OK, b"close-wronly")?;

    let r = held.keep(vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDONLY));
    if r < 0 {
        return Err((b"open-rdonly", FdWhy::Rc(r)));
    }
    expect_rc(vfs_fcntl(vfs, r, F_GETFL, 0), O_RDONLY, b"getfl-rdonly")?;
    expect_rc(vfs_write(vfs, r, SAMPLE), EBADF, b"write-rdonly")?;
    expect_rc(
        vfs_request(vfs, VFS_WRITE, r, SAMPLE.as_ptr() as usize as u64, 0),
        EBADF,
        b"write0-rdonly",
    )?;
    let n = vfs_read(vfs, r, &mut one);
    if n != 1 || one[0] != FD_MODE_BYTE {
        return Err((b"read-rdonly", FdWhy::Rc(n)));
    }
    expect_rc(vfs_read(vfs, r, &mut one), 0, b"eof-rdonly")?;
    expect_rc(held.close(vfs, r), OK, b"close-rdonly")?;

    let rw = held.keep(vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR));
    if rw < 0 {
        return Err((b"open-rdwr", FdWhy::Rc(rw)));
    }
    expect_rc(vfs_fcntl(vfs, rw, F_GETFL, 0), O_RDWR, b"getfl-rdwr")?;
    expect_rc(held.close(vfs, rw), OK, b"close-rdwr")
}

/// One descriptor request a probe table sends.
#[derive(Clone, Copy)]
enum DescRequest {
    /// `VFS_DUP`: the source, the target, the flags.
    Dup { fd: i32, newfd: i32, flags: i32 },
    /// `VFS_FCNTL`: the descriptor, the command, the argument.
    Fcntl { fd: i32, cmd: i32, arg: u64 },
}

/// One row of [`fd_deny_probe`]'s tables: a name for the `FAIL` line, the
/// request, and the errno it must answer.
type DenyProbe = (&'static str, DescRequest, i32);

/// Send every request of `probes` and return the first that did not answer
/// its errno, with what it answered instead.
#[cfg_attr(test, allow(dead_code))]
fn first_not_refused(vfs: Endpoint, probes: &[DenyProbe]) -> Result<(), FdFail> {
    for &(name, request, want) in probes {
        let rc = match request {
            DescRequest::Dup { fd, newfd, flags } => vfs_dup(vfs, fd, newfd, flags),
            DescRequest::Fcntl { fd, cmd, arg } => vfs_fcntl(vfs, fd, cmd, arg),
        };
        if rc != want {
            return Err((name.as_bytes(), FdWhy::Rc(rc)));
        }
    }
    Ok(())
}

/// `fd.deny` (spec X11, step 4): the refusals of `VFS_DUP` (X5) and
/// `VFS_FCNTL` (X6), as two probe tables, counted.
///
/// **The row's edge is found, not imported.** The probe opens `/etc/motd` and
/// `dup`s it to the lowest free descriptor (`F_DUPFD` with argument 0, which
/// is what `dup` is) until VFS answers `EMFILE` — each
/// answer has to be the next number up — so the first number it could not
/// have is the size of the row, `NR_FDS`, which VFS keeps to itself. That is
/// the only way to ask for the two refusals that sit exactly on the edge, and
/// it makes the row full, which three probes need. The fixed out-of-range
/// probes do not lean on it: they aim at [`FD_FAR`].
///
/// With the row full ([`FD_DENY_FULL_PROBES`]):
///
///   - `dup-minus1-full` — `VFS_DUP` with a target of `-1`, what C's
///     `dup2(fd, -1)` sends. **`EBADF`**, and not the `EMFILE` a VFS that
///     read `-1` as "lowest free" would answer here: `VFS_DUP` always names
///     its target, and never answers `EMFILE` at all.
///   - `dupfd-full`, `dupfd-cloexec-full` — `F_DUPFD` and `F_DUPFD_CLOEXEC`
///     from floor 0, which are `dup` and its close-on-exec twin. `EMFILE`.
///
/// Then the top descriptor is closed — the row has **one hole**, which is the
/// "closed descriptor" below, and which is what a wrongly accepted request
/// would land in ([`FD_DENY_HOLE_PROBES`]):
///
///   - `dup-flags` — a flag bit other than `O_CLOEXEC` (`O_CREAT`, which
///     `open` knows and `dup` must not), onto the hole — a target with
///     nothing wrong with it. `EINVAL`.
///   - `dup-flags-first` — the same flag, from the closed descriptor: `EINVAL`
///     still, the flags being judged before the source (X5's precedence).
///   - `dup-closed` — the closed descriptor as the source. `EBADF`.
///   - `dup-target-edge`, `dup-target-far` — a target of exactly the row's
///     size, and [`FD_FAR`]. `EBADF`.
///   - `dup-target-minus1` — a target of `-1` again, now with the hole there
///     to land in: a VFS that read it as "lowest free" answers the hole's
///     number. `EBADF`.
///   - `dup-target-neg`, `dup-target-min` — `-2` and `i32::MIN`. `EBADF`.
///   - `dup-self` — the target is the source. `EINVAL`, `dup3`'s rule.
///   - `dupfd-floor-edge`, `dupfd-floor-far` — a floor of exactly the row's
///     size, and [`FD_FAR`]. `EINVAL`.
///   - `dupfd-floor-wide` — a floor of `1 << 32`: the argument is 64 bits
///     wide, and one narrowed to 32 would be floor 0 and land in the hole.
///     `EINVAL`.
///   - `dupfd-floor-neg` — a floor of -1, as `fcntl`'s `unsigned long`
///     carries it. `EINVAL`.
///   - `setfd-bits` — `F_SETFD` with `FD_CLOEXEC` and one bit more. `EINVAL`.
///   - `fcntl-unknown` — [`FCNTL_UNKNOWN_CMD`]. `EINVAL`, not `ENOSYS`: VFS
///     knows the request and declines the command.
///   - `fcntl-setfl` — [`F_SETFL`]. `EINVAL`.
///   - `fcntl-closed` — the unknown command on the closed descriptor.
///     **`EBADF`**: the descriptor is judged before the command (X6's
///     precedence).
///
/// - `minix.rs battery: fd.deny ok n=20` (fd 1) — the number formatted from
///   the two tables' lengths;
/// - `minix.rs battery: fd.deny FAIL <probe> rc=<n>` (fd 2) — the first probe
///   that answered something else, or a step of the arrangement: `open`,
///   `fill` (a `dup` that answered neither the next descriptor nor `EMFILE`),
///   `fill-limit`, `hole`, `close got=<n>` (how many closes succeeded).
///
/// Every descriptor taken is closed again whichever way it ends.
#[cfg_attr(test, allow(dead_code))]
fn fd_deny_probe(vfs: Endpoint) {
    let base = vfs_open_flags(vfs, ROOTFS_MOTD_PATH, O_RDONLY);
    if base < 0 {
        return report_fd_fail(vfs, b"fd.deny", (b"open", FdWhy::Rc(base)));
    }
    // One past the highest descriptor that may be open: where the cleanup
    // stops, moved up by the fill as it goes.
    let mut top = base + 1;
    let verdict = fd_deny_steps(vfs, base, &mut top);
    let mut closed = 0usize;
    for fd in base..top {
        if vfs_close(vfs, fd) == OK {
            closed += 1;
        }
    }
    // On the way out of a pass the row was full but for the one hole.
    let held = (top - base) as usize - 1;
    match verdict {
        Ok(n) if closed == held => report_fd_ok(vfs, b"fd.deny", Some((b"n", n as u64))),
        Ok(_) => report_fd_fail(vfs, b"fd.deny", (b"close", FdWhy::Got(closed as u64))),
        Err(fail) => report_fd_fail(vfs, b"fd.deny", fail),
    }
}

/// [`fd_deny_probe`]'s steps; `Ok` with the number of refusals seen. `top` is
/// left one past the highest descriptor taken.
#[cfg_attr(test, allow(dead_code))]
fn fd_deny_steps(vfs: Endpoint, base: i32, top: &mut i32) -> Result<usize, FdFail> {
    // Fill the row. Every answer but the last is the next descriptor up.
    let mut full = false;
    for _ in 0..FD_FILL_LIMIT {
        let rc = vfs_dup_lowest(vfs, base);
        if rc == EMFILE {
            full = true;
            break;
        }
        if rc != *top {
            if rc >= *top {
                *top = rc.saturating_add(1);
            }
            return Err((b"fill", FdWhy::Rc(rc)));
        }
        *top += 1;
    }
    if !full {
        return Err((b"fill-limit", FdWhy::Bare));
    }
    // The battery holds 0, 1 and 2 and everything from `base` up, so the row
    // is as long as the first number it was refused.
    let edge = *top;

    let when_full: [DenyProbe; FD_DENY_FULL_PROBES] = [
        (
            "dup-minus1-full",
            DescRequest::Dup {
                fd: base,
                newfd: DUP_TARGET_MINUS_ONE,
                flags: 0,
            },
            EBADF,
        ),
        (
            "dupfd-full",
            DescRequest::Fcntl {
                fd: base,
                cmd: F_DUPFD,
                arg: 0,
            },
            EMFILE,
        ),
        (
            "dupfd-cloexec-full",
            DescRequest::Fcntl {
                fd: base,
                cmd: F_DUPFD_CLOEXEC,
                arg: 0,
            },
            EMFILE,
        ),
    ];
    first_not_refused(vfs, &when_full)?;

    // One hole, at the top: the closed descriptor, in range and not open.
    let hole = edge - 1;
    if hole <= base {
        return Err((b"hole", FdWhy::Rc(hole)));
    }
    expect_rc(vfs_close(vfs, hole), OK, b"hole")?;

    let dup = |fd, newfd, flags| DescRequest::Dup { fd, newfd, flags };
    let fcntl = |fd, cmd, arg| DescRequest::Fcntl { fd, cmd, arg };
    let with_a_hole: [DenyProbe; FD_DENY_HOLE_PROBES] = [
        ("dup-flags", dup(base, hole, O_CREAT), EINVAL),
        ("dup-flags-first", dup(hole, base, O_CREAT), EINVAL),
        ("dup-closed", dup(hole, base, 0), EBADF),
        ("dup-target-edge", dup(base, edge, 0), EBADF),
        ("dup-target-far", dup(base, FD_FAR, 0), EBADF),
        (
            "dup-target-minus1",
            dup(base, DUP_TARGET_MINUS_ONE, 0),
            EBADF,
        ),
        ("dup-target-neg", dup(base, -2, 0), EBADF),
        ("dup-target-min", dup(base, i32::MIN, 0), EBADF),
        ("dup-self", dup(base, base, 0), EINVAL),
        (
            "dupfd-floor-edge",
            fcntl(base, F_DUPFD, edge as u64),
            EINVAL,
        ),
        (
            "dupfd-floor-far",
            fcntl(base, F_DUPFD, FD_FAR as u64),
            EINVAL,
        ),
        ("dupfd-floor-wide", fcntl(base, F_DUPFD, 1 << 32), EINVAL),
        ("dupfd-floor-neg", fcntl(base, F_DUPFD, u64::MAX), EINVAL),
        (
            "setfd-bits",
            fcntl(
                base,
                F_SETFD,
                (FD_CLOEXEC as u64) | (FD_CLOEXEC as u64) << 1,
            ),
            EINVAL,
        ),
        ("fcntl-unknown", fcntl(base, FCNTL_UNKNOWN_CMD, 0), EINVAL),
        ("fcntl-setfl", fcntl(base, F_SETFL, 0), EINVAL),
        ("fcntl-closed", fcntl(hole, FCNTL_UNKNOWN_CMD, 0), EBADF),
    ];
    first_not_refused(vfs, &with_a_hole)?;

    Ok(when_full.len() + with_a_hole.len())
}

/// `vfs.pm` (spec X7, X8 and X11, step 6): `VFS_PM_FORK` and `VFS_PM_EXEC`
/// are PM's alone, and the battery sending either is `EPERM`.
///
/// [`deny_probes`]' `pm-exit-gate`, for the two requests slice 7.1 added: each
/// rewrites another process's descriptor row from endpoints in its payload,
/// and the check of the kernel-stamped sender is all that keeps a user
/// process from copying a stranger's open files into a row, or closing them.
///
/// **The endpoints are deliberately nobody's** ([`NONE`], whose proc number
/// lies past VFS's rows): with a gate missing VFS answers `EINVAL` — which is
/// not `EPERM` — and touches no row.
///
/// - `minix.rs battery: vfs.pm ok` (fd 1);
/// - `minix.rs battery: vfs.pm FAIL fork rc=<n>` or `… exec rc=<n>` (fd 2).
#[cfg_attr(test, allow(dead_code))]
fn vfs_pm_probe(vfs: Endpoint) {
    // `desc_request` puts its second argument where `VFS_PM_FORK` keeps the
    // child (asserted above); `VFS_PM_EXEC` has the one field.
    let verdict = expect_rc(
        desc_request(vfs, VFS_PM_FORK, NONE, NONE, 0),
        EPERM,
        b"fork",
    )
    .and_then(|()| expect_rc(desc_request(vfs, VFS_PM_EXEC, NONE, 0, 0), EPERM, b"exec"));
    match verdict {
        Ok(()) => report_fd_ok(vfs, b"vfs.pm", None),
        Err(fail) => report_fd_fail(vfs, b"vfs.pm", fail),
    }
}

/// The C descriptor proof, `userland/fds`: what [`fds_proof`] execs bare and
/// [`fd_cloexec_probe`] execs as `fds check …`, and what either exits with
/// when nothing went wrong.
///
/// A [`Target`] like [`SPAWN`], and for the same thing: `kernel/build.rs`
/// packs the `worker` ELF under this path too when the build has no C
/// toolchain, that stand-in exits with `worker`'s code — with arguments as
/// without, `fds` being the one name `worker` accepts an argument block under
/// — and [`exit_is_expected`] accepts it. In that build `fds ok` and
/// `fd.cloexec ok` say only that the exec and the wait worked; `fds`'s own
/// lines are what say the real one ran.
const FDS: Target = Target {
    path: ROOTFS_FDS_PATH,
    exit: 0,
    may_be_worker: true,
};

const _: () = assert!(!FDS.path.is_empty() && FDS.path.len() < PM_EXEC_PATH_MAX);

/// The arguments [`fd_cloexec_probe`] hands `fds` ahead of the descriptors:
/// its `argv[0]` and its mode. Each with its NUL, as the block holds them.
const FDS_CHECK_ARGV: &[u8] = b"fds\0check\0";

/// Descriptors [`fd_cloexec_probe`] names to `fds check`: one that must
/// survive the exec and two that must not (spec X11, step 5).
const FDS_CHECK_FDS: usize = 3;

/// `argc` of that exec: the two strings of [`FDS_CHECK_ARGV`] and one
/// argument per descriptor.
const FDS_CHECK_ARGC: i32 = 2 + FDS_CHECK_FDS as i32;

/// Room for the argument block: [`FDS_CHECK_ARGV`], and per descriptor a
/// sign, ten digits at most and a NUL.
const FDS_BLOCK_LEN: usize = FDS_CHECK_ARGV.len() + FDS_CHECK_FDS * 12;

const _: () = assert!(FDS_BLOCK_LEN <= PM_EXEC_ARGS_MAX);

/// Write the argument block of `fds check +<kept> -<gone> -<gone>` to the
/// front of `block`, and return its length: the strings one after another,
/// each with its NUL, no pointers — what `PM_EXEC` carries.
///
/// **The sign is `fds`'s convention**, not VFS's: `+N` is a descriptor that
/// must be open in the new image, `-N` one that must be closed, so which is
/// which does not hang on the order (`userland/fds/fds.c`).
fn fds_check_block(block: &mut [u8], kept: i32, gone: [i32; 2]) -> usize {
    let mut n = append(block, 0, FDS_CHECK_ARGV);
    for (sign, fd) in [(b"+", kept), (b"-", gone[0]), (b"-", gone[1])] {
        n = append(block, n, sign);
        n = append_dec(block, n, u64::from(fd.unsigned_abs()));
        n = append(block, n, b"\0");
    }
    n
}

/// `fd.cloexec` (spec X4 and X11, step 5): an exec closes the descriptors
/// marked close-on-exec — by `O_CLOEXEC` at the open and by `F_SETFD` after
/// it — and no others.
///
/// The battery forks. The child opens `/etc/scratch` three times: plain; with
/// `O_CLOEXEC`; and plain again, then marked with `VFS_FCNTL` `F_SETFD`
/// `FD_CLOEXEC`. `F_GETFD` is asked of each first, so a mark that did not
/// take is named here rather than inferred from the exec. Then it `PM_EXEC`s
/// `/bin/fds` with the argument block `fds check +<kept> -<gone> -<gone>`
/// ([`fds_check_block`]), built from the three numbers VFS answered.
///
/// **The judge is the new image**, which is the only place the question can
/// be asked: `fds check` asks a write of no bytes of each descriptor, and
/// exits 0 when the `+` one is open and both `-` ones are closed. That is why
/// all three are opened `O_RDWR` — VFS judges the access mode before the
/// length, so a read-only descriptor would answer `EBADF` and read as closed
/// — and why it is the scratch file: opened without `O_TRUNC` and never
/// written, it stays empty. `fds check` closes the survivor before it exits,
/// so the exit frees nothing VFS would report.
///
/// The battery reaps the child **by pid**, for [`spawn_proof`]'s reason.
///
/// - `minix.rs battery: fd.cloexec ok` (fd 1) — the judge exited 0 (or with
///   `worker`'s code, where `worker` was packed in its place: [`FDS`]);
/// - `minix.rs battery: fd.cloexec FAIL <step> …` (fd 2) — from the child:
///   `open`, `open-cloexec`, `open-third`, `getfd-plain`, `getfd-cloexec`,
///   `setfd`, `getfd-set` or `exec`, each with `rc=`; from the battery: `fork
///   rc=`, `wait rc=` or `wait got=<pid>`, and `judge status=0x<hex>` — the
///   status whole. `0x6600` is `fds check`'s argument 2, the descriptor that
///   should have survived (a sweep that closed too much); `0x6700` and
///   `0x6800` are arguments 3 and 4, descriptors that should have been closed
///   (no sweep, or one deaf to one of the two ways of marking); `0x4a00` is a
///   child that never reached its exec, which it has also said itself.
///
/// Returns whether the child was forked and not reaped.
#[cfg_attr(test, allow(dead_code))]
fn fd_cloexec_probe(pm: Endpoint, vfs: Endpoint) -> bool {
    let pid = match fork(pm) {
        0 => {
            // The child. On success this never returns: the exec replaces it.
            let fail = fd_cloexec_child(pm, vfs);
            report_fd_fail(vfs, b"fd.cloexec", fail);
            exit_request(pm, FD_CHILD_FAIL)
        }
        pid if pid > 0 => pid,
        rc => {
            report_fd_fail(vfs, b"fd.cloexec", (b"fork", FdWhy::Rc(rc)));
            return false;
        }
    };
    match wait_pid(pm, pid) {
        Ok((got, status)) if got == pid => {
            if exit_is_expected(&FDS, status) {
                report_fd_ok(vfs, b"fd.cloexec", None);
            } else {
                report_fd_fail(vfs, b"fd.cloexec", (b"judge", FdWhy::Status(status)));
            }
            false
        }
        Ok((got, _)) => {
            let got = u64::from(got.unsigned_abs());
            report_fd_fail(vfs, b"fd.cloexec", (b"wait", FdWhy::Got(got)));
            true
        }
        Err(rc) => {
            report_fd_fail(vfs, b"fd.cloexec", (b"wait", FdWhy::Rc(rc)));
            true
        }
    }
}

/// [`fd_cloexec_probe`]'s child: open the three descriptors, mark two, and
/// exec the judge. **Returns only on failure**, with the step that failed;
/// the descriptors it opened are not closed on that path — the child exits at
/// once, and VFS's `pm-exit freed=` line is then one more thing saying so.
#[cfg_attr(test, allow(dead_code))]
fn fd_cloexec_child(pm: Endpoint, vfs: Endpoint) -> FdFail {
    let kept = vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR);
    if kept < 0 {
        return (b"open", FdWhy::Rc(kept));
    }
    let at_open = vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR | O_CLOEXEC);
    if at_open < 0 {
        return (b"open-cloexec", FdWhy::Rc(at_open));
    }
    let by_fcntl = vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR);
    if by_fcntl < 0 {
        return (b"open-third", FdWhy::Rc(by_fcntl));
    }

    let steps = [
        (vfs_fcntl(vfs, kept, F_GETFD, 0), 0, &b"getfd-plain"[..]),
        (
            vfs_fcntl(vfs, at_open, F_GETFD, 0),
            FD_CLOEXEC,
            b"getfd-cloexec",
        ),
        (
            vfs_fcntl(vfs, by_fcntl, F_SETFD, FD_CLOEXEC as u64),
            OK,
            b"setfd",
        ),
        (
            vfs_fcntl(vfs, by_fcntl, F_GETFD, 0),
            FD_CLOEXEC,
            b"getfd-set",
        ),
    ];
    for (rc, want, step) in steps {
        if rc != want {
            return (step, FdWhy::Rc(rc));
        }
    }

    let mut block = [0u8; FDS_BLOCK_LEN];
    let len = fds_check_block(&mut block, kept, [at_open, by_fcntl]);
    let rc = exec_args_request(
        pm,
        FDS.path.as_bytes(),
        block.as_ptr() as usize as u64,
        len as u64,
        FDS_CHECK_ARGC,
        0,
    );
    (b"exec", FdWhy::Rc(rc))
}

/// Run `/bin/fds` once and report how it ended (spec X11): [`spawn_proof`]
/// for the descriptor proof — fork, exec it in the child with no argument
/// block, wait for that child by pid and check its status.
///
/// `fds` does through musl what [`fd_inherit_probe`], [`fd_dup_probe`] and
/// [`fd_cloexec_probe`] do by raw IPC, and prints its own lines (`minix.rs
/// fds: …`); the proofs are those. This step adds the parent's half: that the
/// program was exec'd off the root filesystem, ran, and exited 0, which it
/// does only when every one of its eight steps passed.
///
/// - `minix.rs battery: fds ok` (fd 1) — it exited 0 (or with `worker`'s
///   code, when `worker` was packed in its place);
/// - `minix.rs battery: fds FAIL exit status=0x<hex>` (fd 2) — any other end,
///   the status printed whole: `fds` exits with the number of its first
///   failed step, so `0x200` is its step 2, the first `dup` — **what a C
///   library with no `dup` gives**, beside `fds`'s own `dup FAIL dup rc=-1
///   errno=38` — and a status with nothing in bits 8..16 is a signal;
/// - `minix.rs battery: fds FAIL fork rc=<n>` (fd 2), `… exec rc=<n>` from
///   the child whose exec was refused, `… wait rc=<n>` or `… wait got=<pid>`.
///
/// A failure does not change the battery's exit status, the wait excepted:
/// [`spawn_proof`] has the rule. Returns whether the child was forked and not
/// reaped.
#[cfg_attr(test, allow(dead_code))]
fn fds_proof(pm: Endpoint, vfs: Endpoint) -> bool {
    let pid = match fork(pm) {
        0 => {
            // The child, as in the rotation: on success this never returns.
            let rc = exec_request(pm, FDS.path.as_bytes());
            report_fd_fail(vfs, b"fds", (b"exec", FdWhy::Rc(rc)));
            exit_request(pm, EXEC_REFUSED)
        }
        pid if pid > 0 => pid,
        rc => {
            report_fd_fail(vfs, b"fds", (b"fork", FdWhy::Rc(rc)));
            return false;
        }
    };
    match wait_pid(pm, pid) {
        Ok((got, status)) if got == pid => {
            if exit_is_expected(&FDS, status) {
                report_fd_ok(vfs, b"fds", None);
            } else {
                report_fd_fail(vfs, b"fds", (b"exit", FdWhy::Status(status)));
            }
            false
        }
        Ok((got, _)) => {
            let got = u64::from(got.unsigned_abs());
            report_fd_fail(vfs, b"fds", (b"wait", FdWhy::Got(got)));
            true
        }
        Err(rc) => {
            report_fd_fail(vfs, b"fds", (b"wait", FdWhy::Rc(rc)));
            true
        }
    }
}

/// `lseek(fd, offset, whence)` through VFS: the new offset, or the errno.
#[cfg_attr(test, allow(dead_code))]
fn vfs_lseek(vfs: Endpoint, fd: i32, whence: i32, offset: i64) -> Result<u64, i32> {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_LSEEK,
        payload: [0u8; 96],
    };
    m.payload[VFS_FD_OFF..VFS_FD_OFF + 4].copy_from_slice(&fd.to_ne_bytes());
    m.payload[VFS_WHENCE_OFF..VFS_WHENCE_OFF + 4].copy_from_slice(&whence.to_ne_bytes());
    m.payload[VFS_OFFSET_OFF..VFS_OFFSET_OFF + 8].copy_from_slice(&offset.to_ne_bytes());
    let trap_rc = ipc_sendrec(vfs, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if m.m_type != OK {
        return Err(m.m_type);
    }
    let mut pos = [0u8; 8];
    pos.copy_from_slice(&m.payload[VFS_POS_OFF..VFS_POS_OFF + 8]);
    Ok(u64::from_ne_bytes(pos))
}

/// `dup(fd)` — `VFS_FCNTL` with `F_DUPFD` and argument 0, which is POSIX's
/// definition of it: the lowest free descriptor, or a negative errno
/// (`EMFILE` for a full row). Not `VFS_DUP`, which always names its target.
#[cfg_attr(test, allow(dead_code))]
fn vfs_dup_lowest(vfs: Endpoint, fd: i32) -> i32 {
    vfs_fcntl(vfs, fd, F_DUPFD, 0)
}

/// `VFS_DUP` — `dup2` and `dup3`, onto the descriptor `newfd`: the new
/// descriptor, or a negative errno.
#[cfg_attr(test, allow(dead_code))]
fn vfs_dup(vfs: Endpoint, fd: i32, newfd: i32, flags: i32) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_DUP,
        payload: [0u8; 96],
    };
    m.payload[VFS_FD_OFF..VFS_FD_OFF + 4].copy_from_slice(&fd.to_ne_bytes());
    m.payload[VFS_DUP_NEWFD_OFF..VFS_DUP_NEWFD_OFF + 4].copy_from_slice(&newfd.to_ne_bytes());
    m.payload[VFS_DUP_FLAGS_OFF..VFS_DUP_FLAGS_OFF + 4].copy_from_slice(&flags.to_ne_bytes());
    let trap_rc = ipc_sendrec(vfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// `VFS_FCNTL` — `fcntl(fd, cmd, arg)`: the command's result, or a negative
/// errno.
#[cfg_attr(test, allow(dead_code))]
fn vfs_fcntl(vfs: Endpoint, fd: i32, cmd: i32, arg: u64) -> i32 {
    desc_request(vfs, VFS_FCNTL, fd, cmd, arg)
}

/// Send one request shaped like `VFS_FCNTL`'s — an `i32`, an `i32` and a
/// `u64` — and return the reply `m_type`. `VFS_PM_FORK`'s two endpoints and
/// `VFS_PM_EXEC`'s one sit in the first two fields (asserted above), which is
/// how [`vfs_pm_probe`] sends them. Verbatim, like [`vfs_request`]: the
/// refusals are VFS's to make.
#[cfg_attr(test, allow(dead_code))]
fn desc_request(vfs: Endpoint, m_type: i32, first: i32, second: i32, third: u64) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type,
        payload: [0u8; 96],
    };
    m.payload[VFS_FD_OFF..VFS_FD_OFF + 4].copy_from_slice(&first.to_ne_bytes());
    m.payload[VFS_FCNTL_CMD_OFF..VFS_FCNTL_CMD_OFF + 4].copy_from_slice(&second.to_ne_bytes());
    m.payload[VFS_FCNTL_ARG_OFF..VFS_FCNTL_ARG_OFF + 8].copy_from_slice(&third.to_ne_bytes());
    let trap_rc = ipc_sendrec(vfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

// ----- Slice 7.2: process identity and capacity ------------------------------

/// `init`'s pid: what an orphan's `getppid` answers once PM has handed it
/// over. PM's own constant (`servers/pm/src/mproc.rs`) is not shared — a user
/// process has no business importing PM's table — and POSIX fixes the number.
const INIT_PID: i32 = 1;

/// The fork pool: the process slots PM hands to `fork`, which is every slot
/// the servers track less the boot processes' and the demo stubs' (the stubs'
/// four are reserved whether or not the stubs are built). The `slots=` of
/// `proc.cap ok`, formatted from this.
const FORK_POOL: usize = NR_SERVED_PROCS - (NR_BOOT_PROCS + NR_STUB_PROCS);

// `proc.cap ok slots=44` is asserted whole by `tests/qemu-boot.expected`; the
// number in the line is this one, and this is what says the marker file's
// `44` is the pool.
const _: () = assert!(FORK_POOL == 44);

/// The exit code of `orphan`'s grandchild once `init` is its parent — the
/// spec's first distinct status. **`init` reaps this process**, and prints
/// the status whole: `minix.rs init: reaped status=0xa500`, a required line.
const ORPHAN_PASS: i32 = 0xa5;

/// The exit code of `orphan.zombie`'s grandchild, which exits at once and is
/// a zombie when its parent dies — the spec's second distinct status. Nobody
/// reaps it: PM frees it at its parent's death, and `minix.rs init: reaped
/// status=0xa600` is a **forbidden** line.
const ORPHAN_ZOMBIE_EXIT: i32 = 0xa6;

/// The exit code of `orphan`'s middle process, which forks and exits.
const ORPHAN_PARENT_EXIT: i32 = 0xa7;

/// The exit code of `orphan.zombie`'s middle process once `PM_KILL` has
/// answered `ESRCH` for its child.
const ORPHAN_ZOMBIE_PARENT_PASS: i32 = 0xa8;

/// The exit codes of `pid.fresh`'s two children, each of which exits at once.
const PID_FRESH_FIRST: i32 = 0xa9;
const PID_FRESH_SECOND: i32 = 0xaa;

/// The exit code of any child of these probes that failed a step and has
/// said so itself ([`FD_CHILD_FAIL`]'s rule: the parent must be able to tell
/// that from a pass, and prints the status).
const IDENTITY_CHILD_FAIL: i32 = 0xab;

/// `proc.cap`: a link of the chain exits with this plus its depth, so the
/// depths 1 to [`FORK_POOL`] are the codes `0xc1` to `0xec` — a band of their
/// own, which no other exit code here is in ([`cap_verdict`] reads a code
/// outside it as a failure, never as a depth).
const CAP_DEPTH_BASE: i32 = 0xc0;

/// `proc.cap`: the exit codes of a link that could not do its part, each
/// handed up the chain unchanged. A fork refused with anything but `EAGAIN`;
/// a wait that failed; the deepest link's write to fd 1 not moving every
/// byte; a child reaped with a status that is no exit; and a chain that grew
/// past the pool without ever being refused.
const CAP_LINK_FORK: i32 = 0xf1;
const CAP_LINK_WAIT: i32 = 0xf2;
const CAP_LINK_WRITE: i32 = 0xf3;
const CAP_LINK_CHILD: i32 = 0xf4;
const CAP_LINK_DEEP: i32 = 0xf5;

/// Every exit code a process forked by this program ends with on purpose, and
/// the battery's own two: the set the plan's review asks to be pinned. The
/// first eight are older than slice 7.2; the rest are its probes'.
const EXIT_CODES: [i32; 20] = [
    BATTERY_PASS,
    ENDED_EARLY,
    EXEC_REFUSED,
    EXEC_STACK_PROBE_PASS,
    FD_CHILD_PASS,
    FD_CHILD_FAIL,
    PROOF_CHILD_PASS,
    PROOF_CHILD_FAIL,
    ORPHAN_PASS,
    ORPHAN_ZOMBIE_EXIT,
    ORPHAN_PARENT_EXIT,
    ORPHAN_ZOMBIE_PARENT_PASS,
    PID_FRESH_FIRST,
    PID_FRESH_SECOND,
    IDENTITY_CHILD_FAIL,
    CAP_LINK_FORK,
    CAP_LINK_WAIT,
    CAP_LINK_WRITE,
    CAP_LINK_CHILD,
    CAP_LINK_DEEP,
];

/// How many of [`EXIT_CODES`] are older than slice 7.2.
const OLD_EXIT_CODES: usize = 8;

/// The highest exit code `/bin/fds` or `/bin/spawn` can end with: `fds
/// check`'s `CHECK_BASE + i` with `i < CHECK_ARGC_MAX` (100 + 63,
/// `userland/fds/fds.c`); `spawn`'s are 1 to 16, 101 and 102. Prose, because a
/// C `#define` is not a constant this file can import; the host test
/// `no_two_children_exit_alike` reads both sources, every `#define` of each
/// by name, and holds it to them.
const C_EXIT_CODE_MAX: i32 = 0xa3;

// What is pinned here, and it is this program's own constants only:
//
// - the codes above are pairwise distinct;
// - each is 1 to 0xff, so it survives PM's one status byte;
// - slice 7.2's lie above `C_EXIT_CODE_MAX` and outside the depth band, so
//   each is at least 0xa4 and its status (`code << 8`) prints as exactly four
//   hex digits. Markers are substring matches, and two different four-digit
//   numbers are never one another's prefix, so `reaped status=0xa500` cannot
//   be satisfied by a line for another of these codes, nor the forbidden
//   `0xa600` fired by one. (The older codes are not all so: `ENDED_EARLY` is
//   1, status `0x100`.)
// - none of slice 7.2's begins with the hex digit `b`: the stubs-on boot's
//   `init` prints `reaped status=0xb` for stub D (SIGSEGV), and `0xb…` would
//   contain it.
//
// What is NOT pinned here is what the other programs of the boot exit with;
// that is held by the host test for `fds.c` and `spawn.c` and by reading for
// the rest. No child of the boot but the two orphan probes' grandchildren can
// exit with 0xa5 or 0xa6:
//
// - `fds` and `spawn` stop at `C_EXIT_CODE_MAX` (the host test);
// - `hello`, `fileio` and `bigprog` exit 0 and nothing else;
// - `worker` exits `EXEC_STACK_PROBE_PASS` (0x5a, in the list above) or the
//   number of a failed check, 1 to 8;
// - `args` is the one program with no such bound: it exits with its `argc`
//   (or 1, when its output failed), up to 255 (`EXIT_ARGC_MAX`,
//   `userland/args/main.c`), so exec'd with 165
//   or 166 arguments it WOULD exit 0xa5 or 0xa6. Nothing does that: the
//   rotation execs it with none (exit 0) and `spawn` with `PROOF_ARGC`, 4,
//   which the host test reads too. And either time it is reaped by the
//   process that forked it, not by `init`;
// - a process a signal ends has the signal's number in the status's low
//   byte and no exit code.
const _: () = {
    let mut i = 0;
    while i < EXIT_CODES.len() {
        let code = EXIT_CODES[i];
        assert!(code > 0 && code <= 0xff);
        let mut j = i + 1;
        while j < EXIT_CODES.len() {
            assert!(code != EXIT_CODES[j], "two exit codes are one");
            j += 1;
        }
        // The depth band holds nothing but depths.
        assert!(code <= CAP_DEPTH_BASE || code > CAP_DEPTH_BASE + FORK_POOL as i32);
        if i >= OLD_EXIT_CODES {
            assert!(code > C_EXIT_CODE_MAX);
            assert!(code >> 4 != 0xb);
        }
        i += 1;
    }
    assert!(CAP_DEPTH_BASE > C_EXIT_CODE_MAX);
    assert!(CAP_DEPTH_BASE >> 4 != 0xb && (CAP_DEPTH_BASE + FORK_POOL as i32) >> 4 != 0xb);
    assert!(CAP_DEPTH_BASE + FORK_POOL as i32 <= 0xff);
};

/// How often `orphan`'s grandchild asks for its parent's pid before it gives
/// up, and how often `orphan.zombie`'s middle process asks about its child.
///
/// Each wait is for one other process to reach PM once — the middle process
/// to exit, the child to exit — and each question is a `SENDREC` that puts
/// the asker at the back of its run queue, so the answer normally comes on
/// the first or second try. The bound exists so that a PM which never
/// reparents, or never ends the child, costs a `FAIL` line and not a process
/// that spins for the rest of the boot.
const IDENTITY_POLL_TRIES: usize = 10_000;

/// One page: what `vm.brk` maps.
const VM_BRK_PAGE: u64 = 4096;

/// `getpid()` and `getppid()` in one request: the caller's pid and its
/// parent's, or what PM, or the trap, answered instead.
#[cfg_attr(test, allow(dead_code))]
fn getpid(pm: Endpoint) -> Result<(i32, i32), i32> {
    let mut m = pm_msg(PM_GETPID);
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if m.m_type < 0 {
        return Err(m.m_type);
    }
    Ok((m.m_type, rd_i32(&m, PM_GETPID_PPID_OFF)))
}

/// `kill(pid, sig)` through PM: what PM, or the trap, answered. Only ever
/// sent here with signal 0, the probe: `OK` for a live process, `ESRCH` for a
/// zombie or a pid that names nobody.
#[cfg_attr(test, allow(dead_code))]
fn kill(pm: Endpoint, pid: i32, sig: i32) -> i32 {
    let mut m = pm_msg(PM_KILL);
    m.payload[PM_KILL_PID_OFF..PM_KILL_PID_OFF + 4].copy_from_slice(&pid.to_ne_bytes());
    m.payload[PM_KILL_SIG_OFF..PM_KILL_SIG_OFF + 4].copy_from_slice(&sig.to_ne_bytes());
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// `waitpid(-1, …, WNOHANG)` through PM: `Ok(Some((pid, status)))` for a
/// zombie reaped, `Ok(None)` when every child is still alive, or `Err` with
/// what PM, or the trap, answered — `ECHILD` with no child at all.
#[cfg_attr(test, allow(dead_code))]
fn wait_nohang(pm: Endpoint) -> Result<Option<(i32, i32)>, i32> {
    let mut w = pm_msg(PM_WAIT);
    w.payload[PM_WAIT_OPTIONS_OFF..PM_WAIT_OPTIONS_OFF + 4]
        .copy_from_slice(&PM_WAIT_WNOHANG.to_ne_bytes());
    let trap_rc = ipc_sendrec(pm, &mut w);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    match w.m_type {
        0 => Ok(None),
        pid if pid > 0 => Ok(Some((pid, rd_i32(&w, PM_WAIT_STATUS_OFF)))),
        rc => Err(rc),
    }
}

/// Reap the child `pid` **by pid** and hand back its status; or the failed
/// step, with `unreaped` set — the child was forked and this process could
/// not collect it, which [`finish`] treats as it treats an abandoned round.
#[cfg_attr(test, allow(dead_code))]
fn reap(pm: Endpoint, pid: i32, unreaped: &mut bool) -> Result<i32, FdFail> {
    match wait_pid(pm, pid) {
        Ok((got, status)) if got == pid => Ok(status),
        Ok((got, _)) => {
            *unreaped = true;
            Err((b"wait", FdWhy::Got(u64::from(got.unsigned_abs()))))
        }
        Err(rc) => {
            *unreaped = true;
            Err((b"wait", FdWhy::Rc(rc)))
        }
    }
}

/// One request to VM with two `u64` arguments, at payload `0..8` and `8..16`
/// (`VM_BRK` and `VM_MMAP` read the first alone): the `u64` VM answered at
/// payload `0..8`, or what VM, or the trap, answered in place of `OK`.
#[cfg_attr(test, allow(dead_code))]
fn vm_request(vm: Endpoint, m_type: i32, first: u64, second: u64) -> Result<u64, i32> {
    let mut m = pm_msg(m_type);
    m.payload[0..8].copy_from_slice(&first.to_ne_bytes());
    m.payload[8..16].copy_from_slice(&second.to_ne_bytes());
    let trap_rc = ipc_sendrec(vm, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    if m.m_type != OK {
        return Err(m.m_type);
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&m.payload[0..8]);
    Ok(u64::from_ne_bytes(b))
}

/// The process proofs of slice 7.2 (spec Y7), **once, after the rotation and
/// after [`fd_proofs`]** — four of the five fork (`vm.brk` does not), and
/// here a fork takes a slot no marker names, long past every trace head. Raw
/// IPC, like everything here.
///
/// Five probes, in the spec's order, one line each: `orphan`,
/// `orphan.zombie`, `pid.fresh`, `vm.brk` and `proc.cap`. **`proc.cap` is
/// last, and the order of the first two before it is load-bearing**: it
/// counts the pool's slots to the last one, so it is also what says the two
/// orphan probes left none behind. A failed probe is reported and stepped
/// over.
///
/// Returns whether a child was forked and **not reaped** — a wait of one of
/// the four forking probes failed — which [`finish`] treats as it treats an
/// abandoned round. As for every proof here, a probe that merely *failed*
/// does not change the battery's exit status: its `FAIL` line is forbidden,
/// and that is what fails the boot ([`spawn_proof`] has the rule).
#[cfg_attr(test, allow(dead_code))]
fn identity_proofs(pm: Endpoint, vfs: Endpoint, proofs: &mut ProofChildren) -> bool {
    let mut unreaped = orphan_probe(pm, vfs);
    unreaped |= orphan_zombie_probe(pm, vfs);
    unreaped |= pid_fresh_probe(pm, vfs);
    vm_brk_probe(vfs);
    unreaped |= proc_cap_probe(pm, vfs, proofs);
    unreaped
}

/// `orphan` (spec Y7, probe 1; Y1 and Y2): a process whose parent dies
/// becomes `init`'s child, and `init` reaps it.
///
/// Three processes. The battery opens `/etc/scratch` and forks a **middle**
/// process; the middle process forks a **grandchild**, writes the
/// grandchild's pid through the descriptor it inherited and exits, with
/// [`ORPHAN_PARENT_EXIT`]; the battery reaps the middle process by pid. The
/// grandchild asks `PM_GETPID` for its parent's pid until the answer is
/// [`INIT_PID`] — it may get to ask before the middle process has reached PM
/// with its exit, hence a loop, bounded by [`IDENTITY_POLL_TRIES`] — then
/// prints the pass line and exits with [`ORPHAN_PASS`].
///
/// **The pass line is the grandchild's, and so is the second proof.** It is
/// no child of the battery's, which cannot wait for it; what collects it is
/// `init`, blocked in `PM_WAIT` for any child since before the battery's
/// first line, which prints `minix.rs init: reaped status=0xa500` — a
/// required line of the boot, and the only place that status can come from.
///
/// **The battery does not go on until the grandchild is no longer live.**
/// It reads the pid back through its own descriptor — one open file, shared
/// with the middle process, as `fd.inherit` proves — and asks
/// `PM_KILL(pid, 0)` until the answer is `ESRCH` ([`orphan_wait_gone`]),
/// because the grandchild holds a fork slot and [`proc_cap_probe`] counts
/// the pool to the last one. `ESRCH` is PM saying no live process has the
/// pid: the grandchild's exit has been served, whole. On a PM that
/// reparents, that same step also reaped it — `init` was blocked in its
/// `wait`, and PM marks the zombie, settles the orphans and answers the
/// waiting parent without serving anything in between — so the slot is free
/// when the battery reads the answer. **One window is left**: an `init` that
/// is between two waits, printing another stray child's line, is not blocked,
/// and the grandchild then stays a zombie, in its slot, until `init` asks
/// again. Nothing here can see that; [`cap_retry`] is what covers it. On a PM
/// that does not reparent the grandchild exits into a zombie nobody can
/// reap: `ESRCH` all the same, and a slot `proc.cap` finds missing on every
/// count.
///
/// **The grandchild closes the descriptor before anything else.** It
/// inherited it, and it can outlive the battery's copy: an exit that drops
/// the last reference to an open file prints `[diag vfs] pm-exit freed=1`,
/// which is `fileio`'s line to earn. A close prints nothing. The middle
/// process exits with its copy open, as `fd.inherit`'s child does — the
/// battery, which is waiting for it, still holds the file.
///
/// - `minix.rs battery: orphan ok ppid=1` (fd 1, from the grandchild) — the
///   number is what PM answered;
/// - `minix.rs battery: orphan FAIL ppid=<n>` (fd 2, from the grandchild) —
///   after [`IDENTITY_POLL_TRIES`] answers its parent was still `<n>`: the
///   dead middle process's pid, on a PM that does not reparent;
/// - `minix.rs battery: orphan FAIL <step> …` (fd 2) — from the grandchild
///   `drop rc=` (the close of the inherited descriptor) and `getpid rc=`;
///   from the middle process `fork2 rc=` and `pid-write rc=`; from the
///   battery `open rc=`, `fork rc=`, `wait` (`rc=`, or `got=` another
///   child's pid), `parent status=0x<hex>` (the middle process reaped with
///   anything but its code: `0xab00` is one whose own step failed, which it
///   has also said), `pid-seek`, `pid-read rc=` (the read did not answer
///   four bytes), `pid got=<n>` (four bytes that are no forked process's pid,
///   or are the middle process's own), `close rc=`, `gone rc=<n>` (`rc=0`:
///   the grandchild was still live after [`ORPHAN_GONE_TRIES`] questions;
///   anything else is PM's answer that was neither `OK` nor `ESRCH`) and
///   `restore`.
///
/// Returns whether the middle process was forked and not reaped.
#[cfg_attr(test, allow(dead_code))]
fn orphan_probe(pm: Endpoint, vfs: Endpoint) -> bool {
    let mut held = Held::new();
    let mut unreaped = false;
    let verdict = orphan_steps(pm, vfs, &mut held, &mut unreaped);
    held.close_all(vfs);
    // Whichever way the steps ended: the pid's four bytes are not left for
    // a later probe to find ([`scratch_restore`]).
    let restored = scratch_restore(vfs);
    if let Err(fail) = verdict.and(restored) {
        report_fd_fail(vfs, b"orphan", fail);
    }
    unreaped
}

/// [`orphan_probe`]'s steps in the battery. `Ok` says that the middle
/// process did its part and that the grandchild is no longer live; the pass
/// line is the grandchild's to print.
#[cfg_attr(test, allow(dead_code))]
fn orphan_steps(
    pm: Endpoint,
    vfs: Endpoint,
    held: &mut Held,
    unreaped: &mut bool,
) -> Result<(), FdFail> {
    let fd = held.keep(vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR | O_TRUNC));
    if fd < 0 {
        return Err((b"open", FdWhy::Rc(fd)));
    }
    let middle = match fork(pm) {
        0 => orphan_parent(pm, vfs, fd),
        pid if pid > 0 => pid,
        rc => return Err((b"fork", FdWhy::Rc(rc))),
    };
    match reap(pm, middle, unreaped)? {
        status if status == wexit(ORPHAN_PARENT_EXIT) => {}
        status => return Err((b"parent", FdWhy::Status(status))),
    }
    // The middle process wrote through the open file this descriptor names,
    // so the offset is past the pid.
    match vfs_lseek(vfs, fd, SEEK_SET, 0) {
        Ok(0) => {}
        Ok(pos) => return Err((b"pid-seek", FdWhy::Got(pos))),
        Err(rc) => return Err((b"pid-seek", FdWhy::Rc(rc))),
    }
    let mut bytes = [0u8; 4];
    let n = vfs_read(vfs, fd, &mut bytes);
    let grandchild = orphan_pid_read(n, bytes, middle)?;
    match held.close(vfs, fd) {
        OK => {}
        rc => return Err((b"close", FdWhy::Rc(rc))),
    }
    orphan_wait_gone(pm, grandchild)
}

/// The grandchild's pid as [`orphan_parent`] writes it to the scratch file.
fn orphan_pid_bytes(pid: i32) -> [u8; 4] {
    pid.to_ne_bytes()
}

/// The grandchild's pid as the battery reads it back: `n` is what the read
/// answered, `bytes` what it filled, `middle` the middle process's pid.
///
/// Refused by name, because `PM_KILL(pid, 0)` would answer each of these
/// without the grandchild having anything to do with it: a pid of 0 or below
/// is `ESRCH` at once, `init`'s is `EPERM`, and the middle process's own is
/// `ESRCH` at once too — it has been reaped.
fn orphan_pid_read(n: i32, bytes: [u8; 4], middle: i32) -> Result<i32, FdFail> {
    if n != bytes.len() as i32 {
        return Err((b"pid-read", FdWhy::Rc(n)));
    }
    let pid = i32::from_ne_bytes(bytes);
    if pid <= INIT_PID || pid == middle {
        return Err((b"pid", FdWhy::Got(u64::from(pid.unsigned_abs()))));
    }
    Ok(pid)
}

/// What one answer to `PM_KILL(grandchild, 0)` says ([`orphan_gone`]).
#[derive(Debug, PartialEq, Eq)]
enum Gone {
    /// `ESRCH`: no live process has the pid.
    Yes,
    /// `OK`: the grandchild is still live. Ask again.
    NotYet,
    /// Anything else, which is no answer to this question.
    Refused(i32),
}

/// Read PM's, or the trap's, answer to `PM_KILL(grandchild, 0)`.
fn orphan_gone(rc: i32) -> Gone {
    match rc {
        ESRCH => Gone::Yes,
        OK => Gone::NotYet,
        rc => Gone::Refused(rc),
    }
}

/// How often the battery asks PM whether `orphan`'s grandchild is still
/// live before it gives up. Above [`IDENTITY_POLL_TRIES`], the grandchild's
/// own bound, several times over: on a PM that never reparents the
/// grandchild asks that many questions before it exits, each of the
/// battery's is a `SENDREC` that lets it ask one, and the battery has to be
/// the one still asking when it goes.
const ORPHAN_GONE_TRIES: usize = 4 * IDENTITY_POLL_TRIES;

/// Ask `PM_KILL(pid, 0)` until no live process has `pid`
/// ([`orphan_probe`] has what that does and does not say about its slot).
/// Every question is a `SENDREC`, which blocks the battery and puts it at
/// the back of its run queue when PM answers, so the process asked about
/// runs between any two.
#[cfg_attr(test, allow(dead_code))]
fn orphan_wait_gone(pm: Endpoint, pid: i32) -> Result<(), FdFail> {
    for _ in 0..ORPHAN_GONE_TRIES {
        match orphan_gone(kill(pm, pid, 0)) {
            Gone::Yes => return Ok(()),
            Gone::NotYet => {}
            Gone::Refused(rc) => return Err((b"gone", FdWhy::Rc(rc))),
        }
    }
    Err((b"gone", FdWhy::Rc(OK)))
}

/// [`orphan_probe`]'s middle process: fork, say who the child is through
/// `fd`, and die with the child alive.
#[cfg_attr(test, allow(dead_code))]
fn orphan_parent(pm: Endpoint, vfs: Endpoint, fd: i32) -> ! {
    match fork(pm) {
        0 => orphan_child(pm, vfs, fd),
        pid if pid > 0 => {
            let bytes = orphan_pid_bytes(pid);
            let n = vfs_write(vfs, fd, &bytes);
            if n != bytes.len() as i32 {
                report_fd_fail(vfs, b"orphan", (b"pid-write", FdWhy::Rc(n)));
                exit_request(pm, IDENTITY_CHILD_FAIL)
            }
            exit_request(pm, ORPHAN_PARENT_EXIT)
        }
        rc => {
            report_fd_fail(vfs, b"orphan", (b"fork2", FdWhy::Rc(rc)));
            exit_request(pm, IDENTITY_CHILD_FAIL)
        }
    }
}

/// [`orphan_probe`]'s grandchild: drop the descriptor it was born with, wait
/// to be `init`'s, say so, and exit with the status `init` prints.
#[cfg_attr(test, allow(dead_code))]
fn orphan_child(pm: Endpoint, vfs: Endpoint, fd: i32) -> ! {
    let rc = vfs_close(vfs, fd);
    if rc != OK {
        report_fd_fail(vfs, b"orphan", (b"drop", FdWhy::Rc(rc)));
        exit_request(pm, IDENTITY_CHILD_FAIL)
    }
    let mut last = 0;
    for _ in 0..IDENTITY_POLL_TRIES {
        match getpid(pm) {
            Ok((_, ppid)) if ppid == INIT_PID => {
                let ppid = u64::from(ppid.unsigned_abs());
                report_fd_ok(vfs, b"orphan", Some((b"ppid", ppid)));
                exit_request(pm, ORPHAN_PASS)
            }
            Ok((_, ppid)) => last = ppid,
            Err(rc) => {
                report_fd_fail(vfs, b"orphan", (b"getpid", FdWhy::Rc(rc)));
                exit_request(pm, IDENTITY_CHILD_FAIL)
            }
        }
    }
    let mut line = [0u8; FD_LINE_LEN];
    let n = orphan_ppid_fail_line(&mut line, last);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
    exit_request(pm, IDENTITY_CHILD_FAIL)
}

/// Write `minix.rs battery: orphan FAIL ppid=<ppid>` and a newline to the
/// front of `line`, and return the length: the parent the grandchild still
/// had when it stopped asking.
fn orphan_ppid_fail_line(line: &mut [u8], ppid: i32) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: orphan FAIL ppid=");
    if ppid < 0 {
        n = append(line, n, b"-");
    }
    n = append_dec(line, n, u64::from(ppid.unsigned_abs()));
    append(line, n, b"\n")
}

/// `orphan.zombie` (spec Y7, probe 2; Y2): a child that is already a zombie
/// when its parent dies is freed on the spot, and handed to nobody.
///
/// The battery forks a middle process; that forks a grandchild, which exits
/// at once with [`ORPHAN_ZOMBIE_EXIT`]. The middle process **does not wait
/// for it**: it asks `PM_KILL(grandchild, 0)` until the answer is `ESRCH` —
/// the grandchild is a zombie, which signal 0 does not find — and then
/// exits, with the zombie still its child. The battery reaps the middle
/// process by pid and prints the line.
///
/// **The line proves the arrangement, not the freeing.** What PM did with
/// the zombie shows in two other places: `minix.rs init: reaped
/// status=0xa600` is forbidden — a PM that handed the zombie to `init` has
/// `init` print it, at its next `wait` — and [`proc_cap_probe`] counts the
/// pool to the last slot, which a zombie that was neither freed nor handed
/// over still holds.
///
/// - `minix.rs battery: orphan.zombie ok` (fd 1);
/// - `minix.rs battery: orphan.zombie FAIL <step> …` (fd 2) — from the
///   middle process `fork2 rc=` and `kill rc=` (the last answer that was not
///   `ESRCH`: `rc=0` after [`IDENTITY_POLL_TRIES`] is a grandchild that
///   never became a zombie; that process then reaps the grandchild, so the
///   failure leaves nothing behind); from the battery `fork rc=`, `wait` and
///   `parent status=0x<hex>`.
///
/// Returns whether the middle process was forked and not reaped.
#[cfg_attr(test, allow(dead_code))]
fn orphan_zombie_probe(pm: Endpoint, vfs: Endpoint) -> bool {
    let mut unreaped = false;
    match orphan_zombie_steps(pm, vfs, &mut unreaped) {
        Ok(()) => report_fd_ok(vfs, b"orphan.zombie", None),
        Err(fail) => report_fd_fail(vfs, b"orphan.zombie", fail),
    }
    unreaped
}

/// [`orphan_zombie_probe`]'s steps in the battery.
#[cfg_attr(test, allow(dead_code))]
fn orphan_zombie_steps(pm: Endpoint, vfs: Endpoint, unreaped: &mut bool) -> Result<(), FdFail> {
    let pid = match fork(pm) {
        0 => orphan_zombie_parent(pm, vfs),
        pid if pid > 0 => pid,
        rc => return Err((b"fork", FdWhy::Rc(rc))),
    };
    match reap(pm, pid, unreaped)? {
        status if status == wexit(ORPHAN_ZOMBIE_PARENT_PASS) => Ok(()),
        status => Err((b"parent", FdWhy::Status(status))),
    }
}

/// [`orphan_zombie_probe`]'s middle process: fork a child that exits at
/// once, see it become a zombie, and die without reaping it.
#[cfg_attr(test, allow(dead_code))]
fn orphan_zombie_parent(pm: Endpoint, vfs: Endpoint) -> ! {
    let child = match fork(pm) {
        0 => exit_request(pm, ORPHAN_ZOMBIE_EXIT),
        pid if pid > 0 => pid,
        rc => {
            report_fd_fail(vfs, b"orphan.zombie", (b"fork2", FdWhy::Rc(rc)));
            exit_request(pm, IDENTITY_CHILD_FAIL)
        }
    };
    let mut last = OK;
    for _ in 0..IDENTITY_POLL_TRIES {
        last = kill(pm, child, 0);
        if last == ESRCH {
            // A zombie, and left one: this exit is what PM has to clear up.
            exit_request(pm, ORPHAN_ZOMBIE_PARENT_PASS)
        }
        if last != OK {
            break;
        }
    }
    report_fd_fail(vfs, b"orphan.zombie", (b"kill", FdWhy::Rc(last)));
    // The probe has failed; do not also leave the child behind. It exits at
    // once, so this wait ends.
    let _ = wait_pid(pm, child);
    exit_request(pm, IDENTITY_CHILD_FAIL)
}

/// `pid.fresh` (spec Y7, probe 3; Y3): a reaped process's pid is not the
/// next fork's.
///
/// Fork a child that exits at once and reap it; its pid must then name
/// nobody (`PM_KILL(pid, 0)` is `ESRCH` — the control, true of any PM). Fork
/// a second child and, **before reaping it**, compare: its pid must not be
/// the first's, and `PM_KILL(first, 0)` must still be `ESRCH`. Then reap the
/// second, whatever the comparison said.
///
/// A PM that hands a fork the highest pid in use plus one gives the second
/// child the first's pid back — the first was the highest, and it is gone —
/// so the pid a parent still holds for a child it has reaped names a
/// stranger: `pid.fresh FAIL reused got=<pid>`.
///
/// - `minix.rs battery: pid.fresh ok` (fd 1);
/// - `minix.rs battery: pid.fresh FAIL <step> …` (fd 2) — `fork rc=`, `wait`,
///   `first status=0x<hex>`, `reaped rc=` (the control), `fork2 rc=`, `reused
///   got=<pid>`, `kill rc=` (`rc=0`: the reaped pid names a live process
///   again), `second status=0x<hex>`.
///
/// Returns whether a child was forked and not reaped.
#[cfg_attr(test, allow(dead_code))]
fn pid_fresh_probe(pm: Endpoint, vfs: Endpoint) -> bool {
    let mut unreaped = false;
    match pid_fresh_steps(pm, &mut unreaped) {
        Ok(()) => report_fd_ok(vfs, b"pid.fresh", None),
        Err(fail) => report_fd_fail(vfs, b"pid.fresh", fail),
    }
    unreaped
}

/// [`pid_fresh_probe`]'s steps.
#[cfg_attr(test, allow(dead_code))]
fn pid_fresh_steps(pm: Endpoint, unreaped: &mut bool) -> Result<(), FdFail> {
    let first = match fork(pm) {
        0 => exit_request(pm, PID_FRESH_FIRST),
        pid if pid > 0 => pid,
        rc => return Err((b"fork", FdWhy::Rc(rc))),
    };
    let status = reap(pm, first, unreaped)?;
    if status != wexit(PID_FRESH_FIRST) {
        return Err((b"first", FdWhy::Status(status)));
    }
    let rc = kill(pm, first, 0);
    if rc != ESRCH {
        return Err((b"reaped", FdWhy::Rc(rc)));
    }

    let second = match fork(pm) {
        0 => exit_request(pm, PID_FRESH_SECOND),
        pid if pid > 0 => pid,
        rc => return Err((b"fork2", FdWhy::Rc(rc))),
    };
    // Asked with the second child forked and not yet reaped — alive or a
    // zombie, its pid is held — and judged only once it has been reaped.
    let rc = kill(pm, first, 0);
    let status = reap(pm, second, unreaped)?;
    pid_fresh_verdict(first, second, rc, status)
}

/// What [`pid_fresh_steps`] makes of its second fork: `second` is the pid it
/// got, `kill_rc` what `PM_KILL(first, 0)` answered after it, and `status`
/// what the second child was reaped with.
fn pid_fresh_verdict(first: i32, second: i32, kill_rc: i32, status: i32) -> Result<(), FdFail> {
    if second == first {
        return Err((b"reused", FdWhy::Got(u64::from(second.unsigned_abs()))));
    }
    if kill_rc != ESRCH {
        return Err((b"kill", FdWhy::Rc(kill_rc)));
    }
    if status != wexit(PID_FRESH_SECOND) {
        return Err((b"second", FdWhy::Status(status)));
    }
    Ok(())
}

/// `vm.brk` (spec Y7, probe 4; Y6): `brk` may not grow the heap over a live
/// mapping.
///
/// `VM_BRK(0)` asks where the break is — the battery never set one, so that
/// is its heap origin. `VM_MMAP` of one page answers an address `a`, **read
/// from the reply and never assumed**. `VM_BRK(a + 1)` asks for a heap whose
/// last page is the mapping's: `ENOMEM`. `VM_BRK(0)` then answers what it
/// answered before — the refusal changed nothing — and `VM_MUNMAP` takes the
/// page away again.
///
/// Regions are lazy and the probe touches no page, so it costs no frame.
/// **It never asks for `VM_BRK(a)`**: a heap that ends exactly where the
/// mapping starts touches nothing and is granted — sixteen megabytes of it.
///
/// What it leaves: no region, and the arena's cursor one page further on —
/// VM never rewinds it. Every process [`proc_cap_probe`] then forks inherits
/// that, and none maps anything.
///
/// - `minix.rs battery: vm.brk ok` (fd 1);
/// - `minix.rs battery: vm.brk FAIL <step> …` (fd 2) — `query rc=`, `mmap
///   rc=`, `brk rc=` (`rc=0`: VM moved the break over the mapping; anything
///   else is the wrong refusal), `requery rc=`, `moved got=<break>` (a
///   refusal that was not inert) and `munmap rc=`. Whatever failed, the
///   mapping is unmapped, and a break VM wrongly moved is asked back.
#[cfg_attr(test, allow(dead_code))]
fn vm_brk_probe(vfs: Endpoint) {
    match vm_brk_steps(boot_endpoint(VM_PROC_NR)) {
        Ok(()) => report_fd_ok(vfs, b"vm.brk", None),
        Err(fail) => report_fd_fail(vfs, b"vm.brk", fail),
    }
}

/// [`vm_brk_probe`]'s steps.
#[cfg_attr(test, allow(dead_code))]
fn vm_brk_steps(vm: Endpoint) -> Result<(), FdFail> {
    let before = vm_request(vm, VM_BRK, 0, 0).map_err(|rc| (&b"query"[..], FdWhy::Rc(rc)))?;
    let at = vm_request(vm, VM_MMAP, VM_BRK_PAGE, 0).map_err(|rc| (&b"mmap"[..], FdWhy::Rc(rc)))?;

    // One byte into the mapping's page: the heap is whole pages, so this
    // break claims all of it.
    let over = vm_request(vm, VM_BRK, at.saturating_add(1), 0);
    let after = vm_request(vm, VM_BRK, 0, 0);
    // Tidy before judging, so that no verdict leaves the mapping behind.
    if over.is_ok() {
        let _ = vm_request(vm, VM_BRK, before, 0);
    }
    let unmapped = vm_request(vm, VM_MUNMAP, at, VM_BRK_PAGE);

    vm_brk_verdict(before, over, after)?;
    unmapped
        .map(|_| ())
        .map_err(|rc| (&b"munmap"[..], FdWhy::Rc(rc)))
}

/// What [`vm_brk_steps`] makes of the two answers that are the proof: `over`
/// is VM's to the break inside the mapping, `after` its to the query that
/// followed, and `before` the break the first query answered.
fn vm_brk_verdict(
    before: u64,
    over: Result<u64, i32>,
    after: Result<u64, i32>,
) -> Result<(), FdFail> {
    match over {
        Err(ENOMEM) => {}
        Err(rc) => return Err((b"brk", FdWhy::Rc(rc))),
        Ok(_) => return Err((b"brk", FdWhy::Rc(OK))),
    }
    match after {
        Ok(brk) if brk == before => Ok(()),
        Ok(brk) => Err((b"moved", FdWhy::Got(brk))),
        Err(rc) => Err((b"requery", FdWhy::Rc(rc))),
    }
}

/// What the battery makes of the status the chain's first link was reaped
/// with ([`cap_verdict`]).
#[derive(Debug, PartialEq, Eq)]
enum CapVerdict {
    /// The chain reached this depth and the slots add up to the pool.
    Full,
    /// The chain reached `depth`, and the battery, its `proofs` live proof
    /// children and the chain are `slots` — not the pool.
    Wrong {
        slots: usize,
        proofs: usize,
        depth: usize,
    },
    /// The status is no depth: a link failed, or died.
    Link(i32),
}

/// The slots the battery can account for with the chain at its deepest:
///
/// - **1**, the battery's own — slot 20, the pool's first;
/// - **`proofs`**, its long-lived proof children that are still unreaped
///   (alive, or a zombie since the poll: a zombie holds its slot too);
/// - **`depth`**, the links of the chain. The links are numbered from 1 —
///   link 1 is the battery's child, link `n + 1` is link `n`'s — and every
///   link forks before it does anything else, so when link `depth`'s fork is
///   refused links 1 to `depth` are all alive, each in a slot of its own, and
///   that refusal is PM saying there is no slot left. `depth` is that last
///   link's number: the count of links, not of forks that succeeded from
///   inside the chain (which is one less).
///
/// A full pool is `1 + proofs + depth == FORK_POOL`; with the 44 slots of
/// today and one proof child parked, a chain 42 deep.
const fn cap_slots(proofs: usize, depth: usize) -> usize {
    1 + proofs + depth
}

/// Read the status the chain's first link was reaped with, given how many
/// proof children are unreaped.
///
/// Only a normal exit with a code in the depth band — [`CAP_DEPTH_BASE`] plus
/// 1 to [`FORK_POOL`] — is a depth. Everything else is [`CapVerdict::Link`]:
/// a link's failure code, a death by signal, an exit with 0, and
/// `CAP_DEPTH_BASE` itself (depth 0 is the battery, which is no link).
fn cap_verdict(proofs: usize, status: i32) -> CapVerdict {
    let WaitStatus::Exited(code) = decode(status) else {
        return CapVerdict::Link(status);
    };
    if code <= CAP_DEPTH_BASE || code > CAP_DEPTH_BASE + FORK_POOL as i32 {
        return CapVerdict::Link(status);
    }
    let depth = (code - CAP_DEPTH_BASE) as usize;
    let slots = cap_slots(proofs, depth);
    if slots == FORK_POOL {
        CapVerdict::Full
    } else {
        CapVerdict::Wrong {
            slots,
            proofs,
            depth,
        }
    }
}

/// `proc.cap` (spec Y7, probe 5; Y5): the fork pool holds exactly as many
/// processes as the servers' tables say, the last slot is as good as the
/// first, and nothing before this probe leaked one.
///
/// **First the proof children.** The battery polls with `WNOHANG` until PM
/// has no zombie for it, taking each proof child it reaps off
/// [`ProofChildren`]'s books — so [`finish`] still knows who is left — and
/// counts the ones still on them. Every other child the battery ever forked
/// has been reaped by pid, so those are all the children it has.
///
/// **Then the chain.** The battery forks a child, which forks a child, and
/// so on: each link forks and then blocks in `PM_WAIT` for the child it
/// made, so every link is alive and none is runnable. The link whose fork PM
/// refuses with `EAGAIN` is the deepest. It writes one line to fd 1
/// ([`cap_top_line`]) — a VFS request from the last slot the pool had, which
/// has to be served like any other — and exits with [`CAP_DEPTH_BASE`] plus
/// its depth; each link above reaps its child and exits with the same code,
/// so the battery reaps the first link with the depth of the last.
/// [`cap_slots`] has the arithmetic.
///
/// **Exact to the slot.** One slot short is a slot something leaked:
/// `orphan.zombie`'s zombie on a PM that does not free it, `orphan`'s
/// grandchild on one that does not reparent, or any child an earlier probe
/// lost. It is also **the boot's only proof that a fork slot comes back**:
/// by now the boot has forked some thirty processes into a pool of 44 and
/// reaped them, and a chain that still finds every slot but the battery's
/// and the proof children's free is each of those slots returned — by PM,
/// and by the kernel, VM, SCHED and VFS, whose rows a link in a recycled
/// slot needs as much as one in a fresh slot. (The rotation's `n=15` said
/// this while the pool was twelve; [`rotation`] has why it no longer does.)
///
/// **A proof child that exits while the chain stands** is not reaped — the
/// battery is waiting for one pid — so it stays a zombie in its slot and the
/// count taken before the chain is still right.
///
/// **A count that comes out short is taken again**, up to [`CAP_ATTEMPTS`]
/// times in all, the poll included; [`cap_retry`] has the rule. It is a
/// backstop for one state. `orphan`'s grandchild is `init`'s to reap, and
/// [`orphan_probe`] goes on only once PM holds no live process for it; its
/// slot is free by then whenever `init` was blocked in its `wait` when it
/// died, which is where `init` is but for the moments it spends printing a
/// stray child's line. Died in one of those, the grandchild is a zombie in
/// its slot until `init` waits again — a slot that comes back. A slot that
/// was *leaked* never does, so a leak is short on every attempt and the last
/// attempt's count is what the `FAIL` line says. No attempt can spin: each
/// is some forty forks, as many waits and as many exits, every one a
/// `SENDREC` that blocks its sender and puts it at the back of its run queue
/// when it is answered, so `init` gets the processor more than a hundred
/// times per attempt. Only a short count is taken again: a count **over**
/// the pool, a link's failure and a refused step are final at once.
///
/// **Every path reaps.** A link always waits for the child it forked before
/// it exits, pass or fail, and the battery always waits for the first link.
/// A link that could not do its part says so itself (`proc.cap FAIL <step>
/// rc=<n> depth=<d>`, fd 2) and exits with a code outside the depth band,
/// which travels up like a depth.
///
/// - `minix.rs battery: proc.cap ok slots=44` (fd 1) — the number is
///   [`FORK_POOL`], formatted;
/// - `minix.rs battery: proc.cap FAIL slots=<n> proofs=<p> depth=<d>
///   attempts=<a>` (fd 2) — the slots accounted for are not the pool: short
///   of it on every one of `a` = [`CAP_ATTEMPTS`] attempts, the figures being
///   the last attempt's, or over it on attempt `a`;
/// - `minix.rs battery: proc.cap FAIL link status=0x<hex>` (fd 2) — the
///   first link was reaped with something that is no depth: `0xf100` a fork
///   refused with another errno than `EAGAIN` (the link's own line has it),
///   `0xf200` a wait, `0xf300` the write, `0xf400` a link whose child died,
///   `0xf500` a chain deeper than the pool;
/// - `minix.rs battery: proc.cap FAIL <step> …` (fd 2) — `poll rc=`, `fork
///   rc=` (the battery's own fork; `rc=-11` is a pool that was full before
///   the chain began) and `wait`.
///
/// Returns whether the first link was forked and not reaped.
#[cfg_attr(test, allow(dead_code))]
fn proc_cap_probe(pm: Endpoint, vfs: Endpoint, proofs: &mut ProofChildren) -> bool {
    let mut unreaped = false;
    match proc_cap_steps(pm, vfs, proofs, &mut unreaped) {
        Ok((CapVerdict::Full, _)) => {
            report_fd_ok(vfs, b"proc.cap", Some((b"slots", FORK_POOL as u64)));
        }
        Ok((
            CapVerdict::Wrong {
                slots,
                proofs,
                depth,
            },
            attempts,
        )) => {
            let mut line = [0u8; FD_LINE_LEN];
            let n = cap_slots_fail_line(&mut line, slots, proofs, depth, attempts);
            let _ = vfs_write(vfs, STDERR, &line[..n]);
        }
        Ok((CapVerdict::Link(status), _)) => {
            report_fd_fail(vfs, b"proc.cap", (b"link", FdWhy::Status(status)));
        }
        Err(fail) => report_fd_fail(vfs, b"proc.cap", fail),
    }
    unreaped
}

/// How many times [`proc_cap_probe`] counts the pool before a count that is
/// short of it is believed. Small: the one slot that can be coming back is a
/// zombie `init` has yet to wait for ([`proc_cap_probe`]), `init` is
/// scheduled over a hundred times per attempt, and a slot that is not coming
/// back costs every attempt — five chains of forty forks, a fraction of a
/// second.
const CAP_ATTEMPTS: usize = 5;

const _: () = assert!(CAP_ATTEMPTS >= 1);

/// Whether [`proc_cap_probe`] counts again after attempt `attempt` (from 1)
/// came to `verdict`.
///
/// **Only a count short of the pool, and only while attempts are left.** A
/// short count is the one answer a process that is dead and not yet reaped
/// can cause, and it stops being the answer once its parent has waited; a
/// leaked slot gives it every time, so the last attempt's stands. Everything
/// else is final where it happens: a full pool is the pass; a count *over* the
/// pool is a table one too big or a miscount, which no waiting mends; and a
/// link that failed has already said why.
fn cap_retry(verdict: &CapVerdict, attempt: usize) -> bool {
    match verdict {
        CapVerdict::Wrong { slots, .. } => *slots < FORK_POOL && attempt < CAP_ATTEMPTS,
        CapVerdict::Full | CapVerdict::Link(_) => false,
    }
}

/// [`proc_cap_probe`]'s steps in the battery: [`proc_cap_attempt`], again
/// while [`cap_retry`] says so. `Ok` with the verdict that stands and the
/// number of the attempt that gave it.
#[cfg_attr(test, allow(dead_code))]
fn proc_cap_steps(
    pm: Endpoint,
    vfs: Endpoint,
    proofs: &mut ProofChildren,
    unreaped: &mut bool,
) -> Result<(CapVerdict, usize), FdFail> {
    let mut attempt = 1;
    loop {
        let verdict = proc_cap_attempt(pm, vfs, proofs, unreaped, attempt)?;
        if !cap_retry(&verdict, attempt) {
            return Ok((verdict, attempt));
        }
        attempt += 1;
    }
}

/// One count of the pool: the poll of the proof children, the chain's first
/// fork, and the reap of the first link. The poll is taken afresh each time
/// — a proof child that exited during the attempt before is reaped here and
/// no longer counted, and its slot is the chain's.
#[cfg_attr(test, allow(dead_code))]
fn proc_cap_attempt(
    pm: Endpoint,
    vfs: Endpoint,
    proofs: &mut ProofChildren,
    unreaped: &mut bool,
    attempt: usize,
) -> Result<CapVerdict, FdFail> {
    loop {
        match wait_nohang(pm) {
            Ok(Some((pid, status))) => {
                // A child that is no proof child is one an earlier step
                // already reported as lost; [`finish`] ignores it too.
                if let Some(marker) = proofs.take(pid) {
                    report_taken_proof(vfs, marker, status);
                }
            }
            // Every child left is alive — or there is none at all.
            Ok(None) | Err(ECHILD) => break,
            Err(rc) => return Err((b"poll", FdWhy::Rc(rc))),
        }
    }
    let live = proofs.live();

    let first = match fork(pm) {
        0 => cap_link(pm, vfs, attempt),
        pid if pid > 0 => pid,
        rc => return Err((b"fork", FdWhy::Rc(rc))),
    };
    let status = reap(pm, first, unreaped)?;
    Ok(cap_verdict(live, status))
}

/// A link of [`proc_cap_probe`]'s chain, from the first: fork the next link
/// and wait for it, or — refused — be the deepest. Never returns; each pass
/// of the loop is one link deeper, in a new process. `attempt` is which count
/// of the battery's this chain is, for the deepest link's line.
#[cfg_attr(test, allow(dead_code))]
fn cap_link(pm: Endpoint, vfs: Endpoint, attempt: usize) -> ! {
    let mut depth = 1usize;
    loop {
        match fork(pm) {
            // The next link: the copy of `depth` it was born with is its
            // parent's.
            0 => {
                depth += 1;
                if depth > FORK_POOL {
                    // More links than the pool has slots: PM is not
                    // refusing, and no code is left to count with.
                    exit_request(pm, CAP_LINK_DEEP)
                }
            }
            pid if pid > 0 => {
                let code = match wait_pid(pm, pid) {
                    Ok((got, status)) if got == pid => match decode(status) {
                        // A depth or a failure, handed up as it came.
                        WaitStatus::Exited(code) => code,
                        WaitStatus::Signaled(_) | WaitStatus::Other => CAP_LINK_CHILD,
                    },
                    Ok((got, _)) => {
                        report_cap_link_fail(vfs, b"wait-pid", got, depth);
                        CAP_LINK_WAIT
                    }
                    Err(rc) => {
                        report_cap_link_fail(vfs, b"wait", rc, depth);
                        CAP_LINK_WAIT
                    }
                };
                exit_request(pm, code)
            }
            // The pool is full: this is the deepest link.
            EAGAIN => {
                let mut line = [0u8; FD_LINE_LEN];
                let n = cap_top_line(&mut line, depth, attempt);
                let wrote = vfs_write(vfs, STDOUT, &line[..n]);
                if wrote != n as i32 {
                    report_cap_link_fail(vfs, b"write", wrote, depth);
                    exit_request(pm, CAP_LINK_WRITE)
                }
                exit_request(pm, CAP_DEPTH_BASE + depth as i32)
            }
            rc => {
                report_cap_link_fail(vfs, b"fork", rc, depth);
                exit_request(pm, CAP_LINK_FORK)
            }
        }
    }
}

/// Write the deepest link's line, `minix.rs battery: proc.cap top
/// depth=<depth> attempt=<attempt>` and a newline, to the front of `line`,
/// and return the length. One per attempt, so a boot that counted twice
/// shows two, and the last one's `attempt=` is how many it took.
///
/// **Not a marker, and it must stay unlike one.** The depth is the pool less
/// the battery and however many proof children are parked at that moment —
/// 42 on a boot whose `/dev/hvc0` child has been reaped, 41 on one where it
/// has not — so no file may assert it; it is there so that a log says how
/// deep the chain went. It is a whole line because it is written while every
/// other process of the pool is blocked, between two lines of the battery's:
/// a lone byte would be glued to the front of the next one.
fn cap_top_line(line: &mut [u8], depth: usize, attempt: usize) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: proc.cap top depth=");
    n = append_dec(line, n, depth as u64);
    n = append(line, n, b" attempt=");
    n = append_dec(line, n, attempt as u64);
    append(line, n, b"\n")
}

/// Write `minix.rs battery: proc.cap FAIL slots=<slots> proofs=<proofs>
/// depth=<depth> attempts=<attempts>` and a newline to the front of `line`,
/// and return the length: the count that was not the pool, its two variable
/// terms, and how many times the pool was counted before this was believed.
fn cap_slots_fail_line(
    line: &mut [u8],
    slots: usize,
    proofs: usize,
    depth: usize,
    attempts: usize,
) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: proc.cap FAIL slots=");
    n = append_dec(line, n, slots as u64);
    n = append(line, n, b" proofs=");
    n = append_dec(line, n, proofs as u64);
    n = append(line, n, b" depth=");
    n = append_dec(line, n, depth as u64);
    n = append(line, n, b" attempts=");
    n = append_dec(line, n, attempts as u64);
    append(line, n, b"\n")
}

/// Write a chain link's own failure, `minix.rs battery: proc.cap FAIL <step>
/// rc=<rc> depth=<depth>` and a newline, to the front of `line`, and return
/// the length. `rc` is signed: an errno, or for `wait-pid` and `write` the
/// pid or the count that came back in place of the right one.
fn cap_link_fail_line(line: &mut [u8], step: &[u8], rc: i32, depth: usize) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: proc.cap FAIL ");
    n = append(line, n, step);
    n = append(line, n, b" rc=");
    if rc < 0 {
        n = append(line, n, b"-");
    }
    n = append_dec(line, n, u64::from(rc.unsigned_abs()));
    n = append(line, n, b" depth=");
    n = append_dec(line, n, depth as u64);
    append(line, n, b"\n")
}

/// Print [`cap_link_fail_line`]'s line on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_cap_link_fail(vfs: Endpoint, step: &[u8], rc: i32, depth: usize) {
    let mut line = [0u8; FD_LINE_LEN];
    let n = cap_link_fail_line(&mut line, step, rc, depth);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// The fork rotation (chunk 6, spec B7): [`ROTATION_ROUNDS`] rounds of
/// [`ROTATION`], and one line to say how it went.
///
/// **A round forks all five, then reaps all five.** So the five run side by
/// side by construction — `hello`, `fileio` and `args` above all, the three
/// musl programs, whose overlap is what proves per-process `TPIDR_EL0` (a
/// shared thread pointer faults one of them) — and each round's children are
/// gone before the next round's are forked, which recycles the same fork
/// slots with an advancing endpoint generation. The boot trace does not show
/// that: its fork and exec heads are full by the end of the first round.
/// **Neither does the `ok` line, since slice 7.2.** Until then it did: fifteen
/// forks could not succeed in a pool of twelve slots, one of them the
/// battery's own, unless slots came back. The pool is 44 now
/// (`NR_SERVED_PROCS` less the boot and stub slots), and the battery, its two
/// proof children and fifteen children that were never reaped are eighteen —
/// so a PM that freed no slot at all would still print it. What the line
/// still proves is that every one of the fifteen was forked, ran and was
/// reaped with the right status. That a reaped child's slot is allocatable
/// again is, for PM's table, a host test's claim (`servers/pm/src/mproc.rs`);
/// for the kernel's slot, and VM's, SCHED's and VFS's rows, the boot's claim
/// is [`proc_cap_probe`]'s, which fills the pool to its last slot after all
/// of this has been forked and reaped.
///
/// **The reaps are counted by pid.** A `wait()` returns whichever child
/// exited, and that can be a proof child ([`ProofChildren`]): it is absorbed —
/// [`report_proof_reap`] — and does not count, so the round goes on waiting
/// for its own. A fork that was refused leaves its slot empty, so the round
/// waits for the children that exist and never for one that was not made.
/// A child whose exec was refused exits with [`EXEC_REFUSED`] instead of
/// lingering, and is reaped like any other.
///
/// **Every status is checked** against what the program exits with
/// ([`exit_is_expected`]). The first `worker`'s also gives slice 5.5's
/// exec-stack verdict, keyed on that child's pid ([`ExecStackProbe`],
/// [`report_exec_stack`]). [`classify`] decides whose each reaped pid is, and
/// asks about the probe before it asks the round, so that worker gets its
/// verdict even when it comes back after its round was abandoned.
///
/// On fd 1, once, after the last round, if every fork worked and every status
/// was right:
///
/// - `minix.rs battery: rotation ok rounds=3 n=15` — the numbers are
///   [`ROTATION_ROUNDS`] and the children actually reaped, which is
///   [`ROTATION_CHILDREN`] or the line is not printed.
///
/// Otherwise no `ok` line, and on fd 2 one line per thing that went wrong, as
/// it happens:
///
/// - `minix.rs battery: rotation FAIL round=<r> pid=<p> status=0x<hex>` — a
///   child that exited with the wrong status (`0x0` is a child that exited 0
///   where a sentinel was due; `0x4500` one whose exec was refused, which that
///   child has also said itself: `rotation FAIL round=<r> exec rc=-<N>`), or
///   a child that was not the round's — one left over from an abandoned
///   round, reaped during a later one and reported under the later round's
///   number;
/// - `minix.rs battery: rotation FAIL round=<r> pid=<p> killed sig=<n>` — a
///   child a signal ended, in place of the `status=` line: the number is the
///   signal's, in decimal (`sig=11` is `SIGSEGV`, what VM raises for a fault
///   it will not map);
/// - `minix.rs battery: rotation FAIL round=<r> fork rc=-<N>` — a refused
///   fork;
/// - `minix.rs battery: rotation FAIL round=<r> wait rc=-<N>` — a `wait()`
///   that failed with children of the round outstanding; the round is
///   abandoned, its children left to whichever later `wait()` returns them.
///
/// **A child killed is reaped like one that exited**, whether the kill lands
/// before the battery's `wait()` or while the battery is blocked in it: PM
/// wakes a waiting parent for a death as for an exit, and the status it hands
/// back names the signal. So a death is the `killed sig=` line above and a
/// round that still ends — never a round that stays where it is. (Until
/// pre-Phase-7 chunk 8 it was the other thing: a kill during the wait woke
/// nobody, the round hung, and `rotation ok` went missing with no `FAIL` line
/// to say why; a kill before the wait was reaped with status 0, which for
/// four of the five programs read as a clean exit.)
///
/// A failure does not stop the rotation: the remaining rounds run. Returns
/// whether any round was abandoned — whether a rotation child may still be
/// alive, and able to write to the console, after this returns.
#[cfg_attr(test, allow(dead_code))]
fn rotation(pm: Endpoint, vfs: Endpoint, proofs: &mut ProofChildren) -> bool {
    let mut probe = ExecStackProbe {
        pid: 0,
        reported: false,
    };
    let mut reaped = 0usize;
    let mut failed = false;
    let mut abandoned = false;

    let mut round_nr = 1usize;
    while round_nr <= ROTATION_ROUNDS {
        let mut round = Round {
            pids: [0; ROTATION.len()],
        };
        for (slot, target) in ROTATION.iter().enumerate() {
            match fork(pm) {
                0 => {
                    // The child: a copy of this address space taken during
                    // `SYS_FORK`, so `target` and `round_nr` are what the
                    // parent had. Replace this image; PM issues `SYS_EXEC` and
                    // the kernel resumes the process at the new image's
                    // `_start`, so on success this never returns.
                    let rc = exec_request(pm, target.path.as_bytes());
                    report_round_rc(vfs, round_nr, b"exec", rc);
                    exit_request(pm, EXEC_REFUSED)
                }
                pid if pid > 0 => {
                    round.pids[slot] = pid;
                    if slot == 0 {
                        probe.offer(pid);
                    }
                }
                rc => {
                    failed = true;
                    report_round_rc(vfs, round_nr, b"fork", rc);
                }
            }
        }

        while round.live() > 0 {
            let (pid, status) = match wait_child(pm) {
                Ok(child) => child,
                Err(rc) => {
                    failed = true;
                    abandoned = true;
                    report_round_rc(vfs, round_nr, b"wait", rc);
                    break;
                }
            };
            match classify(pid, proofs, &mut probe, &mut round) {
                // Not the round's: it has not reaped one of its own yet.
                Reaped::Proof(marker) => report_taken_proof(vfs, marker, status),
                Reaped::Own { slot, is_probe } => {
                    if is_probe {
                        report_exec_stack(vfs, status);
                    }
                    reaped = reaped.saturating_add(1);
                    if !exit_is_expected(&ROTATION[slot], status) {
                        failed = true;
                        report_rotation_fail(vfs, round_nr, pid, status);
                    }
                }
                // Left over from an abandoned round: the probe's verdict is
                // given all the same, and the stray is reported under this
                // round's number.
                Reaped::Stray { is_probe } => {
                    if is_probe {
                        report_exec_stack(vfs, status);
                    }
                    failed = true;
                    report_rotation_fail(vfs, round_nr, pid, status);
                }
            }
        }
        round_nr += 1;
    }

    if !failed && reaped == ROTATION_CHILDREN {
        let mut line = [0u8; ROTATION_OK_LEN];
        let n = rotation_ok_line(&mut line, ROTATION_ROUNDS, reaped);
        let _ = vfs_write(vfs, STDOUT, &line[..n]);
    }
    abandoned
}

/// Room for [`rotation_ok_line`]'s longest line: 37 bytes of text before the
/// rounds, 20 digits at most for them, ` n=` and 20 more, and the newline —
/// 81. (The line the boot prints is 44.)
const ROTATION_OK_LEN: usize = 37 + 20 + 3 + 20 + 1;

/// Write `minix.rs battery: rotation ok rounds=<rounds> n=<n>` and a newline
/// to the front of `line`, and return the length.
fn rotation_ok_line(line: &mut [u8], rounds: usize, n: usize) -> usize {
    let mut len = append(line, 0, b"minix.rs battery: rotation ok rounds=");
    len = append_dec(line, len, rounds as u64);
    len = append(line, len, b" n=");
    len = append_dec(line, len, n as u64);
    append(line, len, b"\n")
}

/// Write the rotation's line for a child reaped with a status it should not
/// have, with its newline, to the front of `line`, and return the length:
///
/// - `minix.rs battery: rotation FAIL round=<round> pid=<pid> killed
///   sig=<n>` when `status` says a signal ended the child — the death named
///   as a death, the number in decimal;
/// - `minix.rs battery: rotation FAIL round=<round> pid=<pid>
///   status=0x<hex>` for anything else, the status printed whole and not as
///   its exit-code byte.
fn rotation_fail_line(line: &mut [u8], round: usize, pid: i32, status: i32) -> usize {
    let mut len = append(line, 0, b"minix.rs battery: rotation FAIL round=");
    len = append_dec(line, len, round as u64);
    len = append(line, len, b" pid=");
    len = append_dec(line, len, u64::from(pid.unsigned_abs()));
    if let WaitStatus::Signaled(sig) = decode(status) {
        len = append(line, len, b" ");
        len = append_killed(line, len, sig);
    } else {
        len = append(line, len, b" status=0x");
        len = append_hex(line, len, status as u32);
    }
    append(line, len, b"\n")
}

/// Append `killed sig=<sig>` to `line[..n]`, and return the new length: the
/// words every line here uses for a child whose status names a signal
/// ([`rotation_fail_line`], [`exec_stack_line`], [`proof_killed_line`]).
fn append_killed(line: &mut [u8], n: usize, sig: i32) -> usize {
    let n = append(line, n, b"killed sig=");
    append_dec(line, n, u64::from(sig.unsigned_abs()))
}

/// Room for [`rotation_fail_line`]'s longest line: 38 bytes of text before the
/// round, 20 digits at most for it, ` pid=` and ten digits, ` status=0x` and
/// eight (the `killed sig=` spelling is no longer), and the newline.
const ROTATION_FAIL_LEN: usize = 96;

/// Print [`rotation_fail_line`]'s line on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_rotation_fail(vfs: Endpoint, round: usize, pid: i32, status: i32) {
    let mut line = [0u8; ROTATION_FAIL_LEN];
    let n = rotation_fail_line(&mut line, round, pid, status);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Print `minix.rs battery: rotation FAIL round=<round> <what> rc=-<N>` on
/// fd 2: a `fork`, `exec` or `wait` of the rotation that answered an errno.
#[cfg_attr(test, allow(dead_code))]
fn report_round_rc(vfs: Endpoint, round: usize, what: &[u8], rc: i32) {
    let mut line = [0u8; ROTATION_FAIL_LEN];
    let mut n = append(&mut line, 0, b"minix.rs battery: rotation FAIL round=");
    n = append_dec(&mut line, n, round as u64);
    n = append(&mut line, n, b" ");
    n = append(&mut line, n, what);
    n = append(&mut line, n, b" rc=-");
    n = append_dec(&mut line, n, u64::from(rc.unsigned_abs()));
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// What the battery prints when the `read(0)` child is the only child it has
/// left: from here on the battery is blocked in `wait()`, that child in
/// `read(0)`, and `init` in its own `wait()` for the battery — nothing writes
/// to the console but TTY's echo of what is typed, until that child has read
/// a whole line. `tools/screendump.sh` waits for this line, and for
/// [`STDIN_OK_LINE`], before it types;
/// [`tests::the_dumper_and_the_battery_agree_on_the_keyboard`] holds the
/// script's copy of the text to this one.
const KBD_WAIT_LINE: &[u8] = b"minix.rs battery: kbd wait\n";

/// The battery's end (chunk 6, spec B8): reap the proof children that are
/// still alive, then exit — with [`BATTERY_PASS`] if every child the battery
/// forked has been reaped, and with [`ENDED_EARLY`] if not ([`end_status`]).
///
/// When the `read(0)` child is the only one left — the `/dev/hvc0` child
/// reaped here or during the rotation, or never forked — it prints
/// [`KBD_WAIT_LINE`], once, and waits again. **The line says who is left, not
/// what that child is doing**: the child may still be in its first read, for
/// the serial probe, with `stdin ok` yet to come, so a reader that wants "the
/// next thing read is the keyboard's line" needs both lines. If the `read(0)`
/// child is reaped first, or neither proof child is alive when the rotation
/// ends, the line is not printed.
///
/// **After an abandoned round** (`abandoned`: a `wait()` of the rotation
/// failed with children outstanding, and `rotation FAIL … wait` has already
/// failed the boot — or [`spawn_proof`]'s wait for `spawn` failed, and `spawn
/// FAIL wait` has) a round's children were never reaped and may be alive and
/// still printing; nothing here can tell when the last of them is gone, since
/// a `wait()` that failed once cannot be trusted to count them. Two things
/// follow, and between them **the battery never exits with [`BATTERY_PASS`]
/// then**:
///
/// - [`KBD_WAIT_LINE`] is not printed ([`may_say_kbd_wait`]): it promises a
///   silent console. Without it the dumper never types, so while the
///   `read(0)` child is alive it stays parked and the battery stays blocked
///   in `wait()` behind it — no exit and no verdict from `init`.
/// - When no proof child is left to wait for — both were reaped during the
///   rotation or here, or neither was ever forked — the battery exits with
///   [`ENDED_EARLY`], and `init` prints `battery FAIL status=0x100`. The
///   abandoned round's children may outlive it: since slice 7.2 PM hands
///   the live ones to `init`, which reaps each as it ends and prints its
///   status (`minix.rs init: reaped status=0x<hex>`), and frees the ones
///   that are already zombies.
///
/// **On a boot that is not fed and typed at this never returns and never
/// exits**: the battery stays blocked in `wait()` behind a child that is
/// parked for good. Nothing is runnable then, so the boot is at rest; `init`
/// prints no verdict.
///
/// The exit is with every descriptor it opened closed: each probe above
/// closes what it opens, so when VFS empties the battery's row no open file
/// loses its last reference — the console's is `init`'s too — and `[diag vfs]
/// pm-exit freed=1` stays `fileio`'s line to earn.
///
/// A `wait()` that fails while a proof child is still on the books prints
/// `minix.rs battery: end FAIL wait rc=-<N>` and exits with [`ENDED_EARLY`]
/// too. A child that is neither proof child is reaped and ignored: it can
/// only be left over from a round the rotation abandoned, which has already
/// said so.
///
/// A proof child killed while the battery is blocked here is reaped like any
/// other — PM wakes a waiting parent for a death (see [`rotation`]) — and
/// named: `stdin FAIL killed sig=<n>` or `hvc0 FAIL killed sig=<n>`
/// ([`report_proof_reap`]). The battery then goes on to its exit; the line
/// is what fails the boot.
#[cfg_attr(test, allow(dead_code))]
fn finish(pm: Endpoint, vfs: Endpoint, proofs: &mut ProofChildren, abandoned: bool) -> ! {
    let mut said = false;
    loop {
        if proofs.none_left() {
            exit_request(pm, end_status(abandoned))
        }
        if may_say_kbd_wait(proofs, abandoned) && !said {
            said = true;
            let _ = vfs_write(vfs, STDOUT, KBD_WAIT_LINE);
        }
        match wait_child(pm) {
            Ok((pid, status)) => {
                if let Some(marker) = proofs.take(pid) {
                    report_taken_proof(vfs, marker, status);
                }
            }
            Err(rc) => {
                report_rc(vfs, b"end", b"wait", rc);
                exit_request(pm, ENDED_EARLY)
            }
        }
    }
}

/// What the battery exits with once no proof child is left to wait for:
/// [`BATTERY_PASS`] — "ran to its end, every child reaped" — unless the
/// rotation abandoned a round, whose children were never reaped and may still
/// be alive; then [`ENDED_EARLY`], which `init` reports as `battery FAIL`.
fn end_status(abandoned: bool) -> i32 {
    if abandoned { ENDED_EARLY } else { BATTERY_PASS }
}

/// Whether [`KBD_WAIT_LINE`] is true to print: the `read(0)` child is the only
/// proof child left **and** no rotation child can still be alive, which is
/// known only when no round was abandoned.
fn may_say_kbd_wait(proofs: &ProofChildren, abandoned: bool) -> bool {
    !abandoned && proofs.only_stdin_left()
}

// ----- Slice 6.5: the console read proof ------------------------------------

/// Standard input: the console, like fds 1 and 2. `init`'s row is one of the
/// defaults VFS builds at boot (`servers/vfs/src/fd.rs`, `Table::new`), and
/// since slice 7.1 a forked child has its parent's descriptors, so fd 0 is
/// the console in the battery and in its proof child by inheritance from
/// `init` — one open file, shared all the way down. (Until then a child was
/// born with a fresh default row, and the answer was the same for another
/// reason.)
#[cfg_attr(test, allow(dead_code))]
const STDIN: i32 = 0;

/// The bytes `tools/feed-console.sh` writes to QEMU's stdin, which is the
/// PL011's receive side (`-serial stdio`), and so the bytes the proof child
/// must read back from fd 0: raw, unechoed, exactly as sent (spec R6).
///
/// The script holds its own copy, as shell. [`tests::the_feeder_sends_the_probe`]
/// reads the script and compares the two, so neither can move alone.
const CONSOLE_PROBE: &[u8] = b"minix.rs stdin\n";

// The `n=15` in the `stdin ok` marker is a literal — the line is a `grep -aF`
// marker and is written whole — so this is what pins it to the probe's length.
const _: () = assert!(CONSOLE_PROBE.len() == 15);

/// The child's verdict on the serial probe. `tools/screendump.sh` waits for
/// this line (up to the count), and for [`KBD_WAIT_LINE`], before it does
/// anything to the boot;
/// [`tests::the_dumper_and_the_battery_agree_on_the_keyboard`] holds the
/// script's copies to these.
const STDIN_OK_LINE: &[u8] = b"minix.rs battery: stdin ok n=15\n";

/// The bytes `tools/screendump.sh` types on the virtio keyboard — one QMP
/// `send-key` per character, through `minixrs-fbcheck type` — and so the
/// bytes the proof child must read from fd 0 after the serial probe (slice
/// 6.8, spec K12): what TTY's keymap made of the key codes the `vinput`
/// driver handed it. `M` and `!` need Shift, so the modifier is exercised;
/// the rest are letters, a period, a space, and Enter, which the keymap turns
/// into `\n`.
///
/// The script holds its own copy, as shell.
/// [`tests::the_dumper_and_the_battery_agree_on_the_keyboard`] reads the
/// script and compares the two, so neither can move alone.
const KBD_PROBE: &[u8] = b"Minix.rs kbd!\n";

/// The child's verdict on the keyboard's line. The script waits for it (up to
/// the count) before it looks at the screen for what was typed; the same test
/// holds the two together.
const KBD_OK_LINE: &[u8] = b"minix.rs battery: kbd ok n=14\n";

// The `n=14` in that line is a literal, like `stdin ok n=15`'s.
const _: () = assert!(KBD_PROBE.len() == 14);
// One newline, and it is the last byte: everything before it is what TTY
// echoes onto ONE console row, which is the row the screen check asks for.
const _: () = assert!(KBD_PROBE[KBD_PROBE.len() - 1] == b'\n');
// The two probes come in on one descriptor, one after the other. Different
// lengths, so that neither can be taken for the other by a count alone.
const _: () = assert!(KBD_PROBE.len() != CONSOLE_PROBE.len());

/// Bytes the proof child asks for. **More than either probe holds**, the
/// [`BOOTS_BUF_LEN`] reasoning: input that runs past the probe in the same
/// batch comes back as a longer count and is refused, instead of being left
/// unread behind a verdict that says `ok`.
#[cfg_attr(test, allow(dead_code))]
const STDIN_BUF_LEN: usize = 64;

const _: () = assert!(STDIN_BUF_LEN > CONSOLE_PROBE.len());
const _: () = assert!(STDIN_BUF_LEN > KBD_PROBE.len());

/// A proof child's exit status when what it read was its probe. Both proof
/// children — this slice's and slice 6.6's [`hvc0_probe_child`] — use the pair.
///
/// A **positive sentinel**, not 0, for [`report_exec_stack`]'s reason: 0 is
/// what a child that exits without having given a verdict leaves behind. The
/// child prints its own verdict, so the status carries only *that it gave
/// one*.
#[cfg_attr(test, allow(dead_code))]
const PROOF_CHILD_PASS: i32 = 0x53;
/// ...and when it was not. Also positive: the child printed its `FAIL` line
/// itself, and the parent must not print a second line for the same failure.
#[cfg_attr(test, allow(dead_code))]
const PROOF_CHILD_FAIL: i32 = 0x46;

const _: () = assert!(PROOF_CHILD_PASS > 0 && PROOF_CHILD_PASS <= 0xff);
const _: () = assert!(PROOF_CHILD_FAIL > 0 && PROOF_CHILD_FAIL <= 0xff);
const _: () = assert!(PROOF_CHILD_PASS != PROOF_CHILD_FAIL);

/// Fork the console-read proof child (slice 6.5, spec R7) and return its pid,
/// or 0 if the fork was refused (reported as `stdin FAIL fork rc=-N`).
///
/// The child never returns from here: it runs [`stdin_probe_child`] and exits.
/// The parent returns at once and waits for nothing — the child's `read(0)`
/// is parked inside VFS until the console is fed, and the whole point of the
/// slice is that this costs nobody else anything. Whichever `wait()` the
/// child's exit completes — one of [`rotation`]'s or one of [`finish`]'s —
/// reaps it, keyed on the pid returned here ([`ProofChildren`]).
///
/// What the fork costs: one fork-pool slot for as long as the child lives —
/// the whole boot when unfed, or when fed and never typed at. Slice 6.6's
/// [`fork_hvc0_probe`] costs a second, on the same terms; the battery itself
/// holds a third, and a round of the rotation five more while it runs — eight
/// of the fork pool's 44 at the rotation's widest point. ([`spawn_proof`],
/// after the rotation, takes two — `spawn` and its one live child — where the
/// round's five were: five of the 44. [`proc_cap_probe`], last of all, takes
/// every slot there is, on purpose, and counts this child among them.)
#[cfg_attr(test, allow(dead_code))]
fn fork_stdin_probe(pm: Endpoint, vfs: Endpoint) -> i32 {
    fork_proof_child(pm, vfs, STDIN_MARKER, stdin_probe_child)
}

/// Fork one proof child running `body`, and return its pid — or 0 if the fork
/// was refused, which is reported as `<marker> FAIL fork rc=-N`.
///
/// The one fork both proof children go through ([`fork_stdin_probe`],
/// [`fork_hvc0_probe`]). `body` never returns: it prints its verdict and
/// exits with [`PROOF_CHILD_PASS`] or [`PROOF_CHILD_FAIL`].
#[cfg_attr(test, allow(dead_code))]
fn fork_proof_child(
    pm: Endpoint,
    vfs: Endpoint,
    marker: &[u8],
    body: fn(Endpoint, Endpoint) -> !,
) -> i32 {
    match fork(pm) {
        0 => body(pm, vfs),
        n if n > 0 => n,
        e => {
            report_rc(vfs, marker, b"fork", e);
            0
        }
    }
}

/// The proof child: read the serial probe from fd 0 and say what came back;
/// then read the keyboard's line from the same descriptor, say what came
/// back, and exit.
///
/// **The serial line** (slice 6.5). The first `read` finds the console empty,
/// so VFS parks it (`[diag vfs] cons.park`) and this process stays blocked in
/// its `SENDREC` while VFS goes on serving everyone else (`[diag vfs]
/// cons.beside ok`). Only then does the feeder write, TTY's receive interrupt
/// fill the ring, and TTY's `NOTIFY` make VFS retry the read — so the `ok`
/// line cannot print unless every one of those happened.
///
/// **It loops**, because the bytes arrive across several interrupts — on a
/// fed boot always at least two, since the feeder sends the probe in two
/// chunks so that the second needs TTY's re-arm — and a `read` returns
/// whatever is buffered: until it holds the
/// probe's length, or an answer that is not a positive count that fits.
///
/// One line, on fd 1:
///
/// - `minix.rs battery: stdin ok n=15` ([`STDIN_OK_LINE`]) — the bytes read are
///   [`CONSOLE_PROBE`], no more and no fewer;
/// - `minix.rs battery: stdin FAIL n=<count> first=<hex|none>`, then `rc=-N` if a
///   read answered an errno (`rc=-11` is VFS relaying `EAGAIN` instead of
///   parking), `eof` if one answered 0 (a console has no EOF), `over` if one
///   reported more than it was asked for, and nothing more if the count or
///   the bytes were simply wrong. `first` is the first byte received.
///
/// On a hand-run boot the first thing typed lands here and almost certainly
/// prints `stdin FAIL`. That is correct: the marker files describe fed boots.
/// After `stdin FAIL` the child exits; there is no keyboard line.
///
/// **The keyboard's line** (slice 6.8, spec K12), only after `stdin ok`. The
/// same loop on the same descriptor, for [`KBD_PROBE`]: fd 0 is TTY's one
/// input ring, which the serial line and the keyboard both fill. Nothing is
/// in it, so the read parks exactly as the first did, and it stays parked
/// until somebody types — `tools/screendump.sh`, over QMP, a key at a time.
/// Each key is an interrupt in the `vinput` driver, a `NOTIFY` to TTY, TTY's
/// pull of the key records, its keymap, a byte in the ring, an echo on the
/// console, and TTY's `NOTIFY` to VFS; so the reads here return a byte or two
/// at a time and the loop goes round about as often as the probe is long.
/// A second line, on fd 1:
///
/// - `minix.rs battery: kbd ok n=14` ([`KBD_OK_LINE`]) — the bytes read are
///   [`KBD_PROBE`];
/// - `minix.rs battery: kbd FAIL n=<count> first=<hex|none>` and the same tail
///   as `stdin FAIL`. A keymap that ignores Shift gives the right count of
///   the wrong bytes, `kbd FAIL n=14 first=6d` (`m`), and nothing after
///   `first=` (booted: mutation 6 of the slice's table, 2026-11-28).
///
/// A key that was LOST prints neither: the child comes up one byte short and
/// stays parked, and the failure is the missing `kbd ok`.
///
/// **There is no prompt, and the echo is not this process's.** TTY echoes
/// each keyboard byte as it accepts it (spec K10), so what was typed appears
/// on the console at the cursor, a character at a time, before this child has
/// read it; the echoed `\n` ends that row, and `kbd ok` therefore starts on a
/// fresh one. The screen check asks for the row `Minix.rs kbd!` **exactly**,
/// from column 0, so the cursor has to be at the start of a row when the
/// typing begins and nothing else may write to the console until it ends.
/// A prompt written here cannot provide that: this child does not know when
/// the typing will come, and whatever another process printed in between
/// would carry on along the prompt's row (measured in slice 6.8, whose first
/// design had a prompt). The script picks the moment instead: it types once
/// it has seen both this child's `stdin ok` ([`STDIN_OK_LINE`]) and the
/// battery's `kbd wait` ([`KBD_WAIT_LINE`]). Whichever came second ended a
/// row, and from then on the battery is blocked in `wait()`, this child in
/// the read below and `init` in its `wait()` for the battery — no process
/// writes to the console until this child has read the whole typed line,
/// however long the typing takes to come.
///
/// **The exit status is the last verdict given.** [`PROOF_CHILD_PASS`] after
/// `kbd ok`; [`PROOF_CHILD_FAIL`] after `stdin FAIL` or after `stdin ok` and
/// `kbd FAIL` — either way the child printed the failing line itself, so the
/// parent's reap ([`report_proof_reap`]) prints nothing. A child that dies in
/// between is reaped with neither sentinel and the parent prints `stdin FAIL
/// killed sig=<n>` for a signal, `stdin FAIL no-verdict` for an exit: either
/// line names the CHILD, not the phase, and `stdin ok` above it in the log
/// says the keyboard read is where it died.
///
/// Three boots, then. **Unfed:** the child never gets past its first read —
/// no line, no exit, one fork slot held for the whole boot; nothing about
/// that changed in 6.8. **Fed but not typed at** (the feeder without the
/// screen check beside it): `stdin ok`, and then the same, parked on the
/// second read instead of the first. **Fed and typed at:** both lines, and
/// the exit [`finish`] is waiting for — the battery's own exit follows it.
#[cfg_attr(test, allow(dead_code))]
fn stdin_probe_child(pm: Endpoint, vfs: Endpoint) -> ! {
    let serial = read_probe(vfs, CONSOLE_PROBE.len());
    if !serial.is(CONSOLE_PROBE) {
        probe_fail(pm, vfs, STDIN_MARKER, &serial)
    }
    let _ = vfs_write(vfs, STDOUT, STDIN_OK_LINE);

    let typed = read_probe(vfs, KBD_PROBE.len());
    if !typed.is(KBD_PROBE) {
        probe_fail(pm, vfs, KBD_MARKER, &typed)
    }
    let _ = vfs_write(vfs, STDOUT, KBD_OK_LINE);
    exit_request(pm, PROOF_CHILD_PASS)
}

/// The word that names the serial read in its `FAIL` line
/// ([`probe_fail_line`]), and the `read(0)` child in the parent's
/// ([`report_proof_reap`]).
const STDIN_MARKER: &[u8] = b"stdin";

/// The word that names the `/dev/hvc0` child in its `FAIL` lines, its own
/// ([`hvc0_fail`] spells it out in the line's text) and the parent's.
const HVC0_MARKER: &[u8] = b"hvc0";

/// The same for the keyboard's read. A constant, and not a literal where
/// [`stdin_probe_child`] calls [`probe_fail`], so that the host test which
/// holds the line to `tools/screendump.sh`'s copy builds it from the word the
/// child passes.
const KBD_MARKER: &[u8] = b"kbd";

/// What one of [`stdin_probe_child`]'s read loops came back with.
struct ProbeRead {
    buf: [u8; STDIN_BUF_LEN],
    /// Bytes read into `buf`.
    got: usize,
    /// The answer that ended the loop early, if one did.
    stop: Option<i32>,
}

impl ProbeRead {
    /// Whether every read was answered properly and the bytes are `probe`,
    /// no more and no fewer.
    fn is(&self, probe: &[u8]) -> bool {
        self.stop.is_none() && &self.buf[..self.got] == probe
    }
}

/// `read(0)` until `want` bytes are held, or an answer that is not a positive
/// count that fits. Each read asks for all the room left in a buffer larger
/// than `want`, so input that runs past the probe comes back and is counted.
#[cfg_attr(test, allow(dead_code))]
fn read_probe(vfs: Endpoint, want: usize) -> ProbeRead {
    let mut r = ProbeRead {
        buf: [0u8; STDIN_BUF_LEN],
        got: 0,
        stop: None,
    };
    while r.got < want {
        let room = &mut r.buf[r.got..];
        let n = vfs_read(vfs, STDIN, room);
        if n <= 0 || n as usize > room.len() {
            r.stop = Some(n);
            break;
        }
        // Cannot overflow: `n` fits the room left, so the sum fits the buffer.
        r.got = r.got.saturating_add(n as usize);
    }
    r
}

/// Write `minix.rs battery: <marker> FAIL n=<count> first=<hex|none>`, its
/// tail and a newline to the front of `line`, and return the length —
/// [`stdin_probe_child`] lists the spellings. `marker` is [`STDIN_MARKER`] or
/// [`KBD_MARKER`].
///
/// Apart from [`probe_fail`], which prints what this writes, so that a host
/// test can read the line itself: `tools/screendump.sh` gives up at once on
/// the keyboard's, and `tests/qemu-boot.forbidden` forbids `kbd FAIL` and
/// `stdin FAIL`, and none of the three sees a rewording here.
fn probe_fail_line(line: &mut [u8], marker: &[u8], r: &ProbeRead) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: ");
    n = append(line, n, marker);
    n = append(line, n, b" FAIL n=");
    n = append_dec(line, n, r.got as u64);
    n = append(line, n, b" first=");
    n = match r.buf[..r.got].first() {
        Some(&b) => append_hex2(line, n, b),
        None => append(line, n, b"none"),
    };
    match r.stop {
        Some(rc) if rc < 0 => {
            n = append(line, n, b" rc=-");
            n = append_dec(line, n, u64::from(rc.unsigned_abs()));
        }
        Some(0) => n = append(line, n, b" eof"),
        Some(_) => n = append(line, n, b" over"),
        None => {}
    }
    append(line, n, b"\n")
}

/// Print [`probe_fail_line`]'s line on fd 1, and exit with
/// [`PROOF_CHILD_FAIL`].
#[cfg_attr(test, allow(dead_code))]
fn probe_fail(pm: Endpoint, vfs: Endpoint, marker: &[u8], r: &ProbeRead) -> ! {
    let mut line = [0u8; 64];
    let n = probe_fail_line(&mut line, marker, r);
    let _ = vfs_write(vfs, STDOUT, &line[..n]);
    exit_request(pm, PROOF_CHILD_FAIL)
}

/// The parent's half of a proof child's verdict: say something only when the
/// child said nothing. `marker` is [`STDIN_MARKER`] or [`HVC0_MARKER`], as
/// [`ProofChildren::take`] returned it.
///
/// `status` is the word PM hands back, as in [`report_exec_stack`]. An exit
/// with either sentinel means the child printed its own line. Anything else
/// means it ended before it could, and gets a spelling of the forbidden
/// marker rather than silence — a missing `ok` line alone would not say
/// whether the child was never fed or never survived ([`proof_reap`]):
///
/// - `minix.rs battery: <marker> FAIL killed sig=<n>` — a signal ended it;
/// - `minix.rs battery: <marker> FAIL no-verdict` — it exited, with a code
///   that is neither sentinel (0 above all), or its status is no exit at all.
///
/// The `stdin` child gives two verdicts since slice 6.8 and exits after the
/// second; either line below a `stdin ok` is that child dying in its keyboard
/// read ([`stdin_probe_child`]).
#[cfg_attr(test, allow(dead_code))]
fn report_proof_reap(vfs: Endpoint, marker: &[u8], status: i32) {
    match proof_reap(status) {
        ProofReap::Reported => {}
        ProofReap::Killed(sig) => report_proof_killed(vfs, marker, sig),
        ProofReap::NoVerdict => report_step(vfs, marker, b"no-verdict"),
    }
}

/// What a reaped proof child's status leaves the parent to say
/// ([`report_proof_reap`]).
#[derive(Debug, PartialEq, Eq)]
enum ProofReap {
    /// The child exited with [`PROOF_CHILD_PASS`] or [`PROOF_CHILD_FAIL`]: it
    /// printed its own line, and the parent adds nothing.
    Reported,
    /// A signal ended the child before it gave a verdict; the signal.
    Killed(i32),
    /// It exited with neither sentinel, or its status is no exit and no death.
    NoVerdict,
}

/// Read a reaped proof child's `status`.
fn proof_reap(status: i32) -> ProofReap {
    match decode(status) {
        WaitStatus::Exited(code) if code == PROOF_CHILD_PASS || code == PROOF_CHILD_FAIL => {
            ProofReap::Reported
        }
        WaitStatus::Signaled(sig) => ProofReap::Killed(sig),
        WaitStatus::Exited(_) | WaitStatus::Other => ProofReap::NoVerdict,
    }
}

/// Write `minix.rs battery: <marker> FAIL killed sig=<sig>` and a newline to
/// the front of `line`, and return the length.
fn proof_killed_line(line: &mut [u8], marker: &[u8], sig: i32) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: ");
    n = append(line, n, marker);
    n = append(line, n, b" FAIL ");
    n = append_killed(line, n, sig);
    append(line, n, b"\n")
}

/// Print [`proof_killed_line`]'s line on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_proof_killed(vfs: Endpoint, marker: &[u8], sig: i32) {
    let mut line = [0u8; 64];
    let n = proof_killed_line(&mut line, marker, sig);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// [`report_proof_reap`] for a marker [`ProofChildren::take`] handed back.
///
/// Each arm names its constant, where passing `marker` straight through would
/// do the same thing, because `tools/derive-fail-markers.sh` derives the
/// forbidden `FAIL` lines from the call sites of the line builders and follows
/// a literal, a `const` or a parameter — not a local. With the local it
/// reported both callers as "could not derive", and the two `no-verdict`
/// spellings were no longer held to `tests/qemu-boot.forbidden`.
#[cfg_attr(test, allow(dead_code))]
fn report_taken_proof(vfs: Endpoint, marker: &'static [u8], status: i32) {
    if marker == STDIN_MARKER {
        report_proof_reap(vfs, STDIN_MARKER, status);
    } else {
        report_proof_reap(vfs, HVC0_MARKER, status);
    }
}

// ----- Slice 6.6: the second console's proof -------------------------------

/// The line the second proof child writes **to** `/dev/hvc0`: the guest's half
/// of the proof, which leaves the machine on QEMU's second chardev and is what
/// `tools/feed-console.sh` waits to see on the host before it sends anything
/// back (spec C11, C12).
///
/// The script holds its own copy, as shell.
/// [`tests::the_feeder_and_the_battery_agree_on_hvc0`] reads the script and compares,
/// so neither can move alone.
const HVC0_OUT: &[u8] = b"minix.rs hvc0 out\n";

/// The bytes the feeder then writes to the host side of that chardev, and so
/// the bytes the child must read back from the node: raw, exactly as sent.
/// Held to the script's copy by the same test.
const HVC0_IN: &[u8] = b"minix.rs hvc0 in\n";

/// The child's verdict when every step did what it should. `tools/feed-console.sh`
/// waits for this line (up to the count) in the serial log before it feeds the
/// serial console; the same test holds the two together.
const HVC0_OK_LINE: &[u8] = b"minix.rs battery: hvc0 ok n=17\n";

// The `n=17` in that line is a literal — it is a `grep -aF` marker and is
// written whole, like `stdin ok n=15` — so this is what pins it to the probe's
// length.
const _: () = assert!(HVC0_IN.len() == 17);
// The two directions must not be mistakable for each other: a host side that
// looped the guest's output back would otherwise be one compare from passing.
const _: () = assert!(HVC0_OUT.len() != HVC0_IN.len());

/// Bytes the child asks for on each read of `/dev/hvc0` — the unmapped one
/// included. **More than the probe holds**, [`STDIN_BUF_LEN`]'s reasoning:
/// input that runs past the probe comes back as a longer count and is refused.
#[cfg_attr(test, allow(dead_code))]
const HVC0_BUF_LEN: usize = 64;

const _: () = assert!(HVC0_BUF_LEN > HVC0_IN.len());

/// Fork the second console's proof child (slice 6.6, spec C11) and return its
/// pid, or 0 if the fork was refused (reported as `hvc0 FAIL fork rc=-N`).
///
/// [`fork_stdin_probe`]'s twin, and everything said there holds here: the
/// child never returns, the parent waits for nothing in its prologue, the
/// child is reaped by pid if and when it exits, and it holds one fork-pool
/// slot for as long as it lives.
///
/// It is the **second** of the two forks, and that is load-bearing — see the
/// call site.
#[cfg_attr(test, allow(dead_code))]
fn fork_hvc0_probe(pm: Endpoint, vfs: Endpoint) -> i32 {
    fork_proof_child(pm, vfs, HVC0_MARKER, hvc0_probe_child)
}

/// The second proof child: write a line out through `/dev/hvc0`, have a read
/// refused without losing a byte, read the feeder's answer, exit.
///
/// Six steps, each with its own `step=` name in the failure line, all through
/// one descriptor (spec C11 lists five; **close** was added when a child that
/// exited with the node open made `pm-exit reset closed=1` — `pm-exit freed=1`
/// since slice 7.1 — vacuous):
///
/// 1. **open** [`DEV_HVC0_PATH`](minixrs_kernel_shared::callnr::DEV_HVC0_PATH),
///    read-write.
/// 2. **write** [`HVC0_OUT`] — the virtio console driver chains it to the
///    device and it appears on the host side of QEMU's second chardev. The
///    feeder sends nothing until it has seen that line there, so everything
///    below also says the guest's output reached the host. (VFS loops a
///    `write` to completion; the loop here is for a short count all the same.)
/// 3. **bad-read**: one `read` into [`UNMAPPED_VA`]. Nothing has been fed, so
///    the driver answers `EAGAIN` and VFS parks the raw request — address and
///    all, no grant held. When the feeder's first chunk arrives, VFS's retry
///    reaches the driver with bytes held, the kernel refuses the driver's copy
///    into the unmapped page, and the child hears `EFAULT`. **Nothing else is a
///    pass** — and the bytes are still owed: a driver that consumed before its
///    copy returned has just thrown the first chunk away. This is the boot's
///    proof of the consume-after-copy order (slice 6.5's debt 11, paid for this
///    driver).
/// 4. **read** into a real buffer until it holds [`HVC0_IN`]'s length. The
///    first read finds the chunk the refused copy left behind; the feeder's
///    second chunk comes a few seconds later, so a read in between parks again
///    and is completed only if the driver re-posted its receive buffer and
///    re-armed after draining the first.
/// 5. **compare** what was read with [`HVC0_IN`].
/// 6. **close** the descriptor, on every path, before the verdict is printed.
///
/// Exactly one line, on fd 1 — the serial console, not the node under test:
///
/// - `minix.rs battery: hvc0 ok n=17` ([`HVC0_OK_LINE`]) — every step did what it
///   should;
/// - `minix.rs battery: hvc0 FAIL step=<step> …` otherwise, naming the first step
///   that did not: `step=open rc=-N`; `step=write n=<sent so far>` and the
///   answer that stopped it; `step=bad-read` and the answer that was not
///   `EFAULT`; `step=read n=<got so far>` and the answer that stopped it;
///   `step=compare n=<got> first=<hex>`; `step=close rc=-N`. An answer is
///   spelled `rc=-N` for an errno, `eof` for 0, and `count=<n>` for a positive
///   count where none was acceptable (`over` for one larger than was asked
///   for).
///
/// A driver that loses bytes prints **neither**: the child comes up short and
/// stays parked in step 4, so the failure is the missing `ok` line.
///
/// While this child is parked the `read(0)` child is too, on the other
/// console, and it parked first — which is what makes VFS's retry walk pass
/// over one reader to answer another (`[diag vfs] cons.other ok`).
#[cfg_attr(test, allow(dead_code))]
fn hvc0_probe_child(pm: Endpoint, vfs: Endpoint) -> ! {
    use minixrs_kernel_shared::callnr::DEV_HVC0_PATH;

    let fd = vfs_open(vfs, DEV_HVC0_PATH);
    if fd < 0 {
        let why = Hvc0Why::Answer { rc: fd, asked: 0 };
        hvc0_fail(pm, vfs, b"open", None, why)
    }
    let verdict = hvc0_steps(vfs, fd);
    // Closed on every path, pass or fail, and before the verdict is printed.
    // A process that exits holding the last reference to an open file makes
    // VFS print `[diag vfs] pm-exit freed=1` (`pm-exit reset closed=1` until
    // slice 7.1) — the line `fileio` earns by leaking one on purpose, during
    // the rotation. This child exiting with its descriptor open would print
    // that line first and leave fileio's proof vacuous
    // (seen in slice 6.6, when the rotation ran for the whole boot: the
    // marker moved from ~63% of a fed disk log to 3.6%, minutes early).
    let closed = vfs_close(vfs, fd);
    if let Err((step, n, why)) = verdict {
        hvc0_fail(pm, vfs, step, n, why)
    }
    if closed != OK {
        let why = Hvc0Why::Answer {
            rc: closed,
            asked: 0,
        };
        hvc0_fail(pm, vfs, b"close", None, why)
    }
    let _ = vfs_write(vfs, STDOUT, HVC0_OK_LINE);
    exit_request(pm, PROOF_CHILD_PASS)
}

/// A failed step of [`hvc0_steps`]: its name, the byte count so far if the
/// step has one, and what stopped it.
type Hvc0Fail = (&'static [u8], Option<usize>, Hvc0Why);

/// Steps 2 to 4 of [`hvc0_probe_child`], on the open descriptor `fd`: the
/// write, the refused read, the real reads and the compare. `Err` names the
/// first step that did not do what it should. Returns rather than exits so
/// that the caller closes `fd` whatever happened.
#[cfg_attr(test, allow(dead_code))]
fn hvc0_steps(vfs: Endpoint, fd: i32) -> Result<(), Hvc0Fail> {
    let mut sent = 0usize;
    while sent < HVC0_OUT.len() {
        let rest = &HVC0_OUT[sent..];
        let asked = rest.len();
        let rc = vfs_write(vfs, fd, rest);
        if rc <= 0 || rc as usize > asked {
            return Err((b"write", Some(sent), Hvc0Why::Answer { rc, asked }));
        }
        // Cannot overflow: `rc` fits what was left of the line.
        sent = sent.saturating_add(rc as usize);
    }

    // One read, into a hole. Parked until the feeder's first bytes arrive, and
    // then refused by the copy — with those bytes left where they were.
    let asked = HVC0_BUF_LEN;
    let rc = vfs_request(vfs, VFS_READ, fd, UNMAPPED_VA, asked as i32);
    if rc != EFAULT {
        return Err((b"bad-read", None, Hvc0Why::Answer { rc, asked }));
    }

    let mut buf = [0u8; HVC0_BUF_LEN];
    let mut got = 0usize;
    while got < HVC0_IN.len() {
        let room = &mut buf[got..];
        let asked = room.len();
        let rc = vfs_read(vfs, fd, room);
        if rc <= 0 || rc as usize > asked {
            return Err((b"read", Some(got), Hvc0Why::Answer { rc, asked }));
        }
        // Cannot overflow: `rc` fits the room left, so the sum fits the buffer.
        got = got.saturating_add(rc as usize);
    }

    if &buf[..got] != HVC0_IN {
        return Err((b"compare", Some(got), Hvc0Why::Bytes { first: buf[0] }));
    }
    Ok(())
}

/// What stopped a step of [`hvc0_probe_child`], for its `FAIL` line.
#[cfg_attr(test, allow(dead_code))]
#[derive(Copy, Clone)]
enum Hvc0Why {
    /// A reply that was not acceptable, and the byte count that request
    /// asked for — which is what tells `over` from a merely unwelcome count.
    Answer { rc: i32, asked: usize },
    /// Every reply was acceptable and the bytes were wrong; the first of them.
    Bytes { first: u8 },
}

/// Print the second proof child's one `hvc0 FAIL step=<step> …` line on fd 1
/// and exit with [`PROOF_CHILD_FAIL`].
///
/// `n` is a byte count so far, printed as ` n=<n>` when the step has one;
/// `why` is spelled as [`hvc0_probe_child`] lists.
#[cfg_attr(test, allow(dead_code))]
fn hvc0_fail(pm: Endpoint, vfs: Endpoint, step: &[u8], n: Option<usize>, why: Hvc0Why) -> ! {
    let mut line = [0u8; 80];
    let mut len = append(&mut line, 0, b"minix.rs battery: hvc0 FAIL step=");
    len = append(&mut line, len, step);
    if let Some(n) = n {
        len = append(&mut line, len, b" n=");
        len = append_dec(&mut line, len, n as u64);
    }
    match why {
        Hvc0Why::Answer { rc, .. } if rc < 0 => {
            len = append(&mut line, len, b" rc=-");
            len = append_dec(&mut line, len, u64::from(rc.unsigned_abs()));
        }
        Hvc0Why::Answer { rc: 0, .. } => len = append(&mut line, len, b" eof"),
        Hvc0Why::Answer { rc, asked } if rc as usize > asked => {
            len = append(&mut line, len, b" over");
        }
        Hvc0Why::Answer { rc, .. } => {
            len = append(&mut line, len, b" count=");
            len = append_dec(&mut line, len, u64::from(rc.unsigned_abs()));
        }
        Hvc0Why::Bytes { first } => {
            len = append(&mut line, len, b" first=");
            len = append_hex2(&mut line, len, first);
        }
    }
    len = append(&mut line, len, b"\n");
    let _ = vfs_write(vfs, STDOUT, &line[..len]);
    exit_request(pm, PROOF_CHILD_FAIL)
}

/// `exit(status)` through PM. Never returns: PM tears the caller down and
/// sends no reply, so the `SENDREC` stays blocked until the process is gone.
/// The loop is a defensive park, for a `SENDREC` that failed outright.
#[cfg_attr(test, allow(dead_code))]
fn exit_request(pm: Endpoint, status: i32) -> ! {
    use minixrs_kernel_shared::callnr::PM_EXIT;

    let mut m = pm_msg(PM_EXIT);
    m.payload[0..4].copy_from_slice(&status.to_ne_bytes());
    let _ = ipc_sendrec(pm, &mut m);
    loop {
        core::hint::spin_loop()
    }
}

/// Exercise the slice-5.4 write path, and report the result over it.
///
/// The milestone line itself — `hello via VFS write`, the first bytes a user
/// process put on the console under its own POSIX call — is `init`'s, printed
/// before the battery exists. Two things go to the console from here, in
/// order:
///
/// 1. **A line longer than one `CDEV_WRITE`** ([`LOOP_LINE`], fd 1), and the
///    *count* it returned. Two independent halves of the same contract: the tail
///    marker appears only if VFS re-sent with `offset` advanced, and `match=1`
///    says VFS reported the whole buffer rather than the driver's clamp. Neither
///    subsumes the other — a `write()` that moved every byte but returned `OK`
///    would print the tail and still be broken, which is exactly the bug a caller
///    looping on a short write would then hit forever.
/// 2. **The [`deny_probes`] refusals and a summary** (fd 2, so that descriptor
///    is proven too). Each probe is well-formed in every respect but one — the
///    slice-5.1 lesson that a check no marker exercises is a check that can
///    regress silently.
///
/// `match=1` rather than the length itself, the slice-5.3 convention: it is
/// self-checking and does not have to be re-derived when the line's length
/// changes.
///
/// Best-effort, like every proof here: a failure is reported and stepped
/// over, never fatal, so that one broken path costs its own markers and not
/// everybody's.
#[cfg_attr(test, allow(dead_code))]
fn announce(vfs: Endpoint) {
    let rc = vfs_write(vfs, STDOUT, &LOOP_LINE);
    let verdict = if rc == LOOP_LINE_LEN as i32 {
        "minix.rs battery: vfs.long ok match=1\n"
    } else {
        "minix.rs battery: vfs.long FAIL\n"
    };
    let _ = vfs_write(vfs, STDOUT, verdict.as_bytes());

    deny_probes(vfs);
    vm_deny_probes(vfs);
}

/// The `VFS_WRITE` requests that must be refused, each valid but for one field.
///
///   - `bad-fd` — a perfectly good buffer written to descriptor 3, which is in
///     range of the fd row but not open. `EBADF`, from VFS's fd table; make the
///     table accept any descriptor and this write *succeeds*.
///   - `no-such` — a request number one past `VFS_WRITE`. `ENOSYS`, from VFS's
///     dispatch — and the reply itself is the assertion: a server that dropped an
///     unknown request instead of replying would leave the battery blocked here
///     for ever, and every proof after this one with it.
///   - `bad-buf` — an unmapped buffer ([`UNMAPPED_VA`]). `EFAULT`, from the
///     kernel's page-table walk in the middle of TTY's safecopy, relayed back out
///     through the driver and VFS unchanged. It proves the errno survives two
///     hops without being flattened into a generic failure.
///   - `bad-len` — a negative byte count. `EINVAL`, and the check matters more
///     than it looks: left unchecked the length widens into a ~16 EiB `u64` on the
///     grant VFS is about to issue over the caller's buffer.
///   - `pm-exit-gate` — `VFS_PM_EXIT` (chunk 5, M16) sent by the battery,
///     naming [`NONE`]. `EPERM`: the request resets a process's whole descriptor row, so
///     only PM may send it. With the gate gone VFS answers `OK` — `NONE`'s proc
///     number lies past the descriptor table, so the reset touches no row and
///     the probe costs nothing even then — and only this reply tells the two
///     apart. It rides the `VFS_WRITE` wire
///     format: the endpoint field is the descriptor field (asserted below), and
///     the buffer and length are ignored.
///
/// The one arm with no probe here is a **zero**-length write, which is a legal
/// no-op rather than a denial and would need a distinct positive marker to say
/// anything. `write::validate` covers it — and the fact that it is checked before
/// the buffer, so a zero-length write never issues a grant — in host tests.
#[cfg_attr(test, allow(dead_code))]
fn deny_probes(vfs: Endpoint) {
    let addr = SAMPLE.as_ptr() as usize as u64;
    let len = SAMPLE.len() as i32;

    // (name, request, fd, buffer, length, expected reply)
    //
    // `no-such` is **band-relative**, not `VFS_WRITE + 1`. It was the latter until
    // slice 5.8, at which point `VFS_WRITE + 1` became `VFS_OPEN` — a real request
    // that would have answered `EINVAL` for this payload and quietly retired the
    // marker below while every other line stayed green. One past the *band* is the
    // only spelling that stays an unknown request as the band grows, and it is the
    // form `bdev_denials` already used.
    let probes: [(&str, i32, i32, u64, i32, i32); 5] = [
        ("bad-fd", VFS_WRITE, 3, addr, len, EBADF),
        (
            "no-such",
            VFS_RQ_BASE + NR_VFS_MSGS as i32,
            STDOUT,
            addr,
            len,
            ENOSYS,
        ),
        ("bad-buf", VFS_WRITE, STDOUT, UNMAPPED_VA, len, EFAULT),
        ("bad-len", VFS_WRITE, STDOUT, addr, -1, EINVAL),
        ("pm-exit-gate", VFS_PM_EXIT, NONE, addr, len, EPERM),
    ];

    for (name, m_type, fd, buf, len, want) in probes {
        if vfs_request(vfs, m_type, fd, buf, len) != want {
            return report_fail(vfs, name);
        }
    }
    let _ = vfs_write(
        vfs,
        STDERR,
        "minix.rs battery: vfs.deny ok n=5\n".as_bytes(),
    );
}

// `pm-exit-gate` puts its endpoint where `vfs_request` puts a descriptor.
const _: () = assert!(VFS_PM_EXIT_PROC_OFF == VFS_FD_OFF);

/// The requests VM must refuse an ordinary user process (chunk 5, M7 and M8).
///
/// The shared USER privilege reaches VM since this chunk (`USER_IPC_TO`), which
/// is what lets `brk` and `mmap` work — and what makes VM's own gates load-bearing:
/// `VM_FORK` and `VM_EXEC` rewrite another process's bookkeeping and are PM-only.
///
///   - `fork-gate` — `VM_FORK` from the battery. `EPERM`.
///   - `exec-gate` — `VM_EXEC` from the battery. `EPERM`.
///   - `no-such` — the top of VM's request band. `ENOSYS`; VM has no
///     `NR_VM_MSGS` to be band-relative against, so the last slot is the closest
///     spelling. As in [`deny_probes`] the reply itself is an assertion: a VM that
///     dropped an unknown request would leave the battery blocked here for ever.
///
/// The gate targets are **deliberately invalid** (`NONE`, a zero-ish image end):
/// with a gate missing VM answers `EINVAL` — distinguishable from `EPERM` — and
/// touches no real process's bookkeeping.
///
/// These live here rather than in `fileio`: the musl fork's IPC trap
/// `__minixrs_ipc` is `hidden` libc-internal API a user program should not
/// declare. The battery holds the same USER privilege, so the sender is still
/// an ordinary user process.
#[cfg_attr(test, allow(dead_code))]
fn vm_deny_probes(vfs: Endpoint) {
    let vm = boot_endpoint(VM_PROC_NR);

    let mut fork = pm_msg(VM_FORK);
    fork.payload[0..4].copy_from_slice(&NONE.to_ne_bytes());
    fork.payload[4..8].copy_from_slice(&NONE.to_ne_bytes());

    let mut exec = pm_msg(VM_EXEC);
    exec.payload[VM_EXEC_PROC_OFF..VM_EXEC_PROC_OFF + 4].copy_from_slice(&NONE.to_ne_bytes());
    exec.payload[VM_EXEC_IMAGE_END_OFF..VM_EXEC_IMAGE_END_OFF + 8]
        .copy_from_slice(&0x10_0000u64.to_ne_bytes());

    let probes = [
        ("fork-gate", fork, EPERM),
        ("exec-gate", exec, EPERM),
        ("no-such", pm_msg(VM_RQ_BASE + 0xFF), ENOSYS),
    ];

    for (name, mut m, want) in probes {
        if ipc_sendrec(vm, &mut m) != OK || m.m_type != want {
            return report_vm_fail(vfs, name);
        }
    }
    let _ = vfs_write(vfs, STDERR, "minix.rs battery: vm.deny ok n=3\n".as_bytes());
}

/// Report a failed [`vm_deny_probes`] probe, the way [`report_fail`] does for VFS.
#[cfg_attr(test, allow(dead_code))]
fn report_vm_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: vm.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

// ----- Slice 5.8: the read path ---------------------------------------------

/// Bytes the battery reads `/etc/motd` into.
///
/// A **local** in [`fs_demo`]'s frame, sized to hold the whole file with room to
/// spare so one `read()` empties it and the second is a clean EOF. It is what
/// VFS grants on to MFS, which is legal because the battery stays blocked in
/// the SENDREC for the whole copy, so the frame outlives every use of it.
const MOTD_BUF_LEN: usize = 64;

// The buffer must be able to hold the whole file, or the "second read is EOF"
// half of the proof would be measuring the buffer rather than the file.
const _: () = assert!(MOTD_BUF_LEN > ROOTFS_MOTD.len());

/// Read a file out of the root filesystem and print it — the slice-5.8 milestone.
///
/// Three things get proven, in order, and none subsumes another:
///
/// 1. **The milestone.** `/etc/motd`'s bytes reach the console: `mkfs` → the
///    root device → BDEV → MFS → magic grant → the battery → VFS → TTY → serial. The
///    line is the file's own contents, so it cannot be printed by anything that
///    did not read the file.
/// 2. **`fs.read`.** Emitted only when the first read moved bytes *and the second
///    returned `0`* — which says the descriptor's position advanced (proved
///    nowhere else) and that EOF is `0` rather than an error. Self-checking: no
///    build-time constant appears in the condition, so it cannot go stale when the
///    file's contents change.
/// 3. **`fs.fd`.** open → 3, open → 4, close both, re-open → 3. The lowest-free
///    contract, and the only exercise of `VFS_CLOSE` anywhere.
///
/// Best-effort: a failure here is reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn fs_demo(vfs: Endpoint) {
    let mut buf = [0u8; MOTD_BUF_LEN];

    let fd = vfs_open(vfs, ROOTFS_MOTD_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs battery: fs.read FAIL open");
    }

    let n1 = vfs_read(vfs, fd, &mut buf);
    if n1 > 0 {
        // The milestone. Written from the buffer the filesystem filled, so this
        // line is the file rather than a copy of it kept somewhere else.
        let _ = vfs_write(vfs, STDOUT, &buf[..n1 as usize]);
    }
    // The same descriptor again: `pos` advanced past the end, so this must be a
    // clean EOF rather than the same bytes a second time.
    let n2 = vfs_read(vfs, fd, &mut buf);
    let verdict: &[u8] = if n1 > 0 && n2 == 0 {
        b"minix.rs battery: fs.read ok match=1\n"
    } else {
        b"minix.rs battery: fs.read FAIL\n"
    };
    let _ = vfs_write(vfs, STDOUT, verdict);
    let _ = vfs_close(vfs, fd);

    fd_demo(vfs);
    open_denials(vfs);
}

/// Prove the descriptor allocator: lowest free, and freed by `close`.
///
/// The numbers are absolute rather than relative because they are a *contract*:
/// the battery holds 0, 1 and 2 — the console, inherited from `init` — and
/// nothing else when this runs, so the first `open` must be 3. An allocator
/// scanning from the wrong end would return the top of the row here and pass
/// any "did I get a descriptor" check.
///
/// The re-open is what makes `close` observable at all — without it a `close` that
/// did nothing would look identical.
#[cfg_attr(test, allow(dead_code))]
fn fd_demo(vfs: Endpoint) {
    let a = vfs_open(vfs, ROOTFS_MOTD_PATH);
    let b = vfs_open(vfs, ROOTFS_MOTD_PATH);
    let closed_a = vfs_close(vfs, a);
    let closed_b = vfs_close(vfs, b);
    let again = vfs_open(vfs, ROOTFS_MOTD_PATH);

    let ok = a == 3 && b == 4 && closed_a == OK && closed_b == OK && again == 3;
    let _ = vfs_close(vfs, again);
    let _ = vfs_write(
        vfs,
        STDOUT,
        if ok {
            &b"minix.rs battery: fs.fd ok match=1\n"[..]
        } else {
            &b"minix.rs battery: fs.fd FAIL\n"[..]
        },
    );
}

/// The `open`/`read`/`close` requests that must be refused, each valid but for
/// one thing.
///
///   - `no-such` — a path with no such file. `ENOENT`, from MFS's directory scan.
///   - `is-dir` — `/etc`, a directory. `EISDIR`, from VFS's `open::classify`;
///     delete that arm and this *succeeds*, handing back a descriptor every later
///     `read` would have to refuse.
///   - `too-long` — a path filling the FS band's inline field. `ENAMETOOLONG`,
///     refused by VFS before the wire, so a truncated path can never resolve to a
///     different file.
///   - `bad-len` — a negative path length, which unchecked would widen into a
///     ~16 EiB `u64` on the `SYS_COPY`.
///   - `bad-buf` — an unmapped path buffer ([`UNMAPPED_VA`]). `EFAULT` from the
///     kernel's page-table walk in the middle of VFS's `SYS_COPY`, relayed back
///     unflattened — the read-path twin of the write path's `bad-buf`.
///   - `dev-no-such` — `/dev/nope`. `ENOENT` from MFS's walk: the device table
///     does not claim the `/dev` prefix, only three exact paths.
///   - `close-twice` — closing an already-closed descriptor. `EBADF`, which is
///     what makes the `fs.fd` re-open above mean something.
///   - `create-no-dir` — `O_CREAT` naming a parent directory that does not exist.
///     `ENOENT`, from MFS's own walk of the *directory*, relayed unflattened.
///   - `create-is-dir` — `O_CREAT` naming `/etc`, an existing directory. The
///     lookup succeeds, so the create arm is never taken and `classify` answers
///     `EISDIR`.
///   - `trunc-is-dir` — `O_TRUNC` naming `/etc`, the same reason: it keeps
///     `FS_TRUNC` from ever being aimed at a directory.
///   - `bad-flag` — a flag bit this build does not honour, spelled relative to
///     [`O_UNKNOWN_BIT`] rather than as a literal so a flag becoming real makes
///     this fail loudly instead of passing vacuously. `EINVAL`.
///
/// There used to be a `write-file` probe here, expecting `EROFS` from a `write()`
/// on a file descriptor. Slice 5.10a made that write succeed, so the probe went
/// from asserting a refusal to silently corrupting `/etc/motd` — see the comment
/// at its old site. [`write_demo`] replaces it with a positive proof.
///
/// There used to be a console-read probe too: `read()` on fd 1, expecting
/// `ENOSYS` because TTY had no receive side. Slice 6.5 gave it one, and that read
/// would now park the battery until somebody typed — the same growing-capability
/// lesson, with a hang instead of a corruption. It is deleted rather than
/// re-aimed at another errno: the console is not write-only any more, so there
/// is no refusal left to assert, and the count moved with it.
///
/// Reported as a count on fd 2, so that descriptor stays exercised on the path
/// that matters.
#[cfg_attr(test, allow(dead_code))]
fn open_denials(vfs: Endpoint) {
    let mut denied = 0usize;

    for (name, path, want) in [
        ("no-such", "/no-such-file", ENOENT),
        ("is-dir", "/etc", EISDIR),
        // Slice 5.11: a `/dev` path the device table does not know. It must fall
        // through to MFS — where there is no `/dev` at all — and answer `ENOENT`
        // from the walk. A table that claimed the whole prefix would answer
        // something else, and a table that matched by prefix would open null.
        ("dev-no-such", "/dev/nope", ENOENT),
    ] {
        let rc = vfs_open(vfs, path);
        if rc == want {
            denied += 1;
        } else {
            return report_open_fail(vfs, name);
        }
    }

    // Malformed `VFS_OPEN` payloads, built directly so VFS's own checks are what
    // refuse them. The path address is valid in every case but `bad-buf`.
    let addr = ROOTFS_MOTD_PATH.as_ptr() as usize as u64;
    for (name, path, len, want) in [
        ("too-long", addr, FS_PATH_MAX as i32, ENAMETOOLONG),
        ("bad-len", addr, -1, EINVAL),
        ("bad-buf", UNMAPPED_VA, 9, EFAULT),
    ] {
        if open_request(vfs, path, len, O_RDWR) == want {
            denied += 1;
        } else {
            return report_open_fail(vfs, name);
        }
    }

    // Slice 6.5 retired the probe that used to sit here: `read()` on fd 1,
    // expecting `ENOSYS`. TTY serves `CDEV_READ` now, so that read would be
    // parked by VFS until input arrived and the battery would never get past
    // this line. The count moved with it, as it did for `write-file` below.

    // Slice 5.10b: the flag-shaped refusals.
    for (name, path, flags, want) in [
        // `O_CREAT` cannot conjure a parent: `/no-such-dir` does not exist, so
        // MFS's own walk answers `ENOENT` for the *directory*, relayed unflattened.
        ("create-no-dir", "/no-such-dir/f", O_RDWR | O_CREAT, ENOENT),
        // ...nor replace a directory. The lookup *succeeds*, so the create arm is
        // never taken and `classify` answers `EISDIR`.
        ("create-is-dir", "/etc", O_RDWR | O_CREAT, EISDIR),
        // `O_TRUNC` on a directory is the same answer for the same reason, and it
        // is what keeps `FS_TRUNC` from ever being aimed at one. Delete
        // `classify`'s directory arm and this frees `/etc`'s zones.
        ("trunc-is-dir", "/etc", O_RDWR | O_TRUNC, EISDIR),
    ] {
        let rc = vfs_open_flags(vfs, path, flags);
        if rc == want {
            denied += 1;
        } else {
            return report_open_fail(vfs, name);
        }
    }

    // A flag bit this build does not honour. **Spelled relative to what it does
    // honour** ([`O_UNKNOWN_BIT`]), never as a literal, so that a flag becoming
    // real makes this probe fail loudly rather than pass vacuously — slice 5.8's
    // `VFS_WRITE + 1` probe and slice 5.10a's `write-file` probe are what that
    // rule is made of.
    if vfs_open_flags(vfs, ROOTFS_MOTD_PATH, O_RDWR | O_UNKNOWN_BIT) == EINVAL {
        denied += 1;
    } else {
        return report_open_fail(vfs, "bad-flag");
    }

    // Slice 5.10a retired the probe that used to sit here: it wrote to a
    // descriptor on `/etc/motd` expecting `EROFS`, and once the write path became
    // real that call *succeeded*, overwriting the first bytes of the very file
    // `fs.selfcheck` exists to verify. A probe whose expectation silently inverts
    // is worse than no probe — so it is gone and the count moved, which is what
    // makes the retirement a visible diff in `qemu-boot.expected` rather than a
    // marker that quietly means something else. Writing to a file is now proved
    // positively, by [`write_demo`].
    //
    // The open stays: `close-twice` below needs a live descriptor.
    let fd = vfs_open(vfs, ROOTFS_MOTD_PATH);
    if fd < 0 {
        return report_open_fail(vfs, "setup");
    }
    if vfs_close(vfs, fd) == OK && vfs_close(vfs, fd) == EBADF {
        denied += 1;
    } else {
        return report_open_fail(vfs, "close-twice");
    }

    if denied == OPEN_DENIAL_PROBES {
        let _ = vfs_write(vfs, STDERR, b"minix.rs battery: open.deny ok n=11\n");
    }
}

// ----- Slice 5.11: the device nodes ------------------------------------------

/// Bytes each device probe reads. A local in the probe's frame, and the whole
/// buffer is checked, not sampled.
const DEV_BUF_LEN: usize = 64;

/// What the buffer holds *before* a read: every byte must change on `/dev/zero`
/// and no byte may change on `/dev/null`. Chosen so neither `0x00` nor `0xFF`
/// could pass by accident.
const DEV_POISON: u8 = 0xA5;

// The literals in the `ok` lines below are pinned to the constants they report:
// each line is a `grep -aF` marker written whole, so a count that drifted
// would print a stale number and the marker would go stale with it.
const _: () = assert!(DEV_BUF_LEN == 64);
const _: () = assert!(SAMPLE.len() == 33);

/// Prove `/dev/zero`, `/dev/null`, and `/dev/console` through the POSIX path.
///
/// Three probes, three markers, each reporting its first failing step by name so
/// a `FAIL` line says *which* device and *what* went wrong. Every probe closes
/// what it opened, so the descriptor table later prologue steps ([`write_demo`]
/// and friends) see afterwards is the one they expect.
#[cfg_attr(test, allow(dead_code))]
fn dev_demo(vfs: Endpoint) {
    zero_demo(vfs);
    null_demo(vfs);
    console_demo(vfs);
}

/// `/dev/zero`: a read fills the whole request, and a second read is **not** EOF.
///
/// That second read is what separates zero from null — swap the two minors in
/// VFS's table and this prints `dev.zero FAIL short` (null answers `0`) while
/// [`null_demo`] fails on its write count or its EOF.
#[cfg_attr(test, allow(dead_code))]
fn zero_demo(vfs: Endpoint) {
    let mut buf = [DEV_POISON; DEV_BUF_LEN];
    let fd = vfs_open(vfs, DEV_ZERO_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs battery: dev.zero FAIL open");
    }
    let n1 = vfs_read(vfs, fd, &mut buf);
    if n1 != DEV_BUF_LEN as i32 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: dev.zero FAIL short");
    }
    if buf.iter().any(|&b| b != 0) {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: dev.zero FAIL dirty");
    }
    let n2 = vfs_read(vfs, fd, &mut buf);
    if n2 != DEV_BUF_LEN as i32 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: dev.zero FAIL eof");
    }
    if vfs_close(vfs, fd) != OK {
        return report_line(vfs, b"minix.rs battery: dev.zero FAIL close");
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: dev.zero ok n=64\n");
}

/// `/dev/null`: a write reports its whole count, a read is EOF and touches
/// nothing.
#[cfg_attr(test, allow(dead_code))]
fn null_demo(vfs: Endpoint) {
    let mut buf = [DEV_POISON; DEV_BUF_LEN];
    let fd = vfs_open(vfs, DEV_NULL_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs battery: dev.null FAIL open");
    }
    if vfs_write(vfs, fd, SAMPLE) != SAMPLE.len() as i32 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: dev.null FAIL write");
    }
    if vfs_read(vfs, fd, &mut buf) != 0 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: dev.null FAIL read");
    }
    if buf.iter().any(|&b| b != DEV_POISON) {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: dev.null FAIL touched");
    }
    if vfs_close(vfs, fd) != OK {
        return report_line(vfs, b"minix.rs battery: dev.null FAIL close");
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: dev.null ok n=33\n");
}

/// `/dev/console`: the marker is written **through the new descriptor**, not fd 1
/// (Z10). Printing it on fd 1 after a successful open would prove only that a
/// number came back; routing the table's console row to the memory driver makes
/// this line vanish, which is the proof that the row points at TTY.
#[cfg_attr(test, allow(dead_code))]
fn console_demo(vfs: Endpoint) {
    let fd = vfs_open(vfs, DEV_CONSOLE_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs battery: dev.console FAIL open");
    }
    let line = b"minix.rs battery: dev.console ok\n";
    let n = vfs_write(vfs, fd, line);
    let closed = vfs_close(vfs, fd);
    if n != line.len() as i32 {
        return report_line(vfs, b"minix.rs battery: dev.console FAIL write");
    }
    if closed != OK {
        report_line(vfs, b"minix.rs battery: dev.console FAIL close");
    }
}

// ----- Slice 6.4: the persistence probe -------------------------------------

/// Bytes [`persist_demo`] asks for when it reads the boot counter.
///
/// **More than the file holds**, deliberately: the counter is one byte, and
/// asking for four is what lets a file that is longer than it should be come
/// back as more than one byte and be refused by `boots_generation`, instead of
/// being read as its first digit.
const BOOTS_BUF_LEN: usize = 4;

const _: () = assert!(BOOTS_BUF_LEN > ROOTFS_BOOTS_INITIAL.len());

/// Read the boot counter, print it, and store the next one — the persistence
/// proof (slice 6.4, spec P9).
///
/// [`ROOTFS_BOOTS_PATH`] ships holding `0`. Each boot prints what it read as
/// `minix.rs battery: persist gen=<n>` and rewrites the file with `n + 1`, so:
///
/// - a boot of a freshly built image prints `gen=0`;
/// - a second boot of **the same disk image** prints `gen=1`, which cannot be
///   printed unless the first boot's truncate and write reached the device and
///   were still there after the machine was gone.
///
/// **The line is printed after the read and before the rewrite**, and that order
/// is the proof's shape. `gen=<n>` is a statement about what was on the device
/// when this boot started — the previous boot's rewrite, or the image's own
/// byte — so it must not wait on, or be coloured by, anything this boot writes.
/// A failing rewrite then reads `persist gen=<n>` followed by `persist FAIL
/// <step>`: what was there, and that it was not replaced. `<n>` is formatted
/// from the value read, never a literal.
///
/// The rewrite is `open(O_RDWR | O_TRUNC)`, one `write`, `close` — the requests
/// [`trunc_demo`] and [`write_demo`] already issue, so the probe adds no request
/// to any server. **No `O_CREAT`**: the file must already exist, and a counter
/// that could be created here would turn a lost directory entry into a silent
/// restart at whatever the write stored. The counter saturates at 9 (see
/// `ROOTFS_BOOTS_MAX`): the tenth boot of one image stops counting.
///
/// It proves that a write reaches the device and survives the machine. It says
/// nothing about *when* — the flush is `virtio-blk`'s own marker.
///
/// The failing steps, each `minix.rs battery: persist FAIL <step>` on fd 2:
///
/// | step           | what failed                                                  |
/// | -------------- | ------------------------------------------------------------ |
/// | `open rc=-N`   | the first open; `rc=-2` is the file missing from the image   |
/// | `read rc=-N`   | the read answered an errno                                   |
/// | `value`        | the read did not return exactly one decimal digit            |
/// | `close rc=-N`  | closing the read descriptor (printed *after* `gen=`)         |
/// | `reopen rc=-N` | the `O_TRUNC` open                                           |
/// | `write rc=-N`  | the write answered an errno                                  |
/// | `short`        | the write moved a byte count other than one                  |
/// | `close2 rc=-N` | closing the written descriptor                               |
///
/// Best-effort like every probe here: a failure is reported and stepped over,
/// and the first failing step ends the probe — a counter that could not be read
/// is never rewritten, since there is no generation to add one to.
#[cfg_attr(test, allow(dead_code))]
fn persist_demo(vfs: Endpoint) {
    let fd = vfs_open(vfs, ROOTFS_BOOTS_PATH);
    if fd < 0 {
        return report_rc(vfs, b"persist", b"open", fd);
    }
    let mut buf = [0u8; BOOTS_BUF_LEN];
    let n = vfs_read(vfs, fd, &mut buf);
    if n < 0 {
        let _ = vfs_close(vfs, fd);
        return report_rc(vfs, b"persist", b"read", n);
    }
    // `get` rather than an index: a peer reporting more than it was asked for
    // is a `value` failure, not a panic in the battery.
    let Some(generation) = buf.get(..n as usize).and_then(boots_generation) else {
        let _ = vfs_close(vfs, fd);
        return report_step(vfs, b"persist", b"value");
    };

    // The marker: what the device held when this boot started. Before the
    // close and before any write, so nothing below can change what it says.
    let mut line = [0u8; 64];
    let mut len = append(&mut line, 0, b"minix.rs battery: persist gen=");
    len = append_dec(&mut line, len, u64::from(generation));
    len = append(&mut line, len, b"\n");
    let _ = vfs_write(vfs, STDOUT, &line[..len]);

    let rc = vfs_close(vfs, fd);
    if rc != OK {
        return report_rc(vfs, b"persist", b"close", rc);
    }

    // The rewrite: truncate, then one byte. No `O_CREAT`.
    let fd = vfs_open_flags(vfs, ROOTFS_BOOTS_PATH, O_RDWR | O_TRUNC);
    if fd < 0 {
        return report_rc(vfs, b"persist", b"reopen", fd);
    }
    let next = [boots_next(generation)];
    // VFS absorbs short writes (slice 5.4), so anything but the full count is a
    // failure here rather than something to retry.
    let n = vfs_write(vfs, fd, &next);
    if n != next.len() as i32 {
        let _ = vfs_close(vfs, fd);
        if n < 0 {
            return report_rc(vfs, b"persist", b"write", n);
        }
        return report_step(vfs, b"persist", b"short");
    }
    let rc = vfs_close(vfs, fd);
    if rc != OK {
        report_rc(vfs, b"persist", b"close2", rc);
    }
}

// ----- Slice 5.10a: the write path ------------------------------------------

/// Bytes written per `write()` call.
///
/// A whole multiple of [`ROOTFS_SCRATCH_PERIOD`], which is what lets [`SCRATCH`]
/// be a single buffer: every chunk starts at an offset congruent to 0, so the
/// same bytes are correct for all of them.
///
/// Deliberately **not** a multiple of the 4096-byte block. Every chunk after the
/// first therefore starts mid-block and crosses a block boundary, so partial-block
/// splicing and MFS's clamp-to-the-block-end short write are exercised on the boot
/// marker rather than only in unit tests.
const SCRATCH_CHUNK: usize = 16 * ROOTFS_SCRATCH_PERIOD;

const _: () = assert!(SCRATCH_CHUNK.is_multiple_of(ROOTFS_SCRATCH_PERIOD));
// ...and deliberately NOT a whole block, so every chunk after the first starts
// mid-block. `BDEV_BLOCK_SIZE`, not `CDEV_MAX_IO`: the block is what MFS clamps
// to, and the two constants differ by 16x.
const _: () = assert!(!SCRATCH_CHUNK.is_multiple_of(BDEV_BLOCK_SIZE));

/// One chunk's worth of the scratch pattern, generated at compile time.
///
/// `.rodata`, not a mutable static: the battery writes these bytes and never
/// modifies them, so the crate keeps zero `unsafe`. Not a stack buffer either:
/// the exec stack is 64 KiB, an overrun of it lands in the guard page and VM's
/// SIGSEGV arm, which prints nothing `tests/qemu-boot.forbidden` catches, and
/// a constant costs the frame nothing.
static SCRATCH: [u8; SCRATCH_CHUNK] = scratch_chunk();

const fn scratch_chunk() -> [u8; SCRATCH_CHUNK] {
    let mut b = [0u8; SCRATCH_CHUNK];
    let mut i = 0;
    while i < SCRATCH_CHUNK {
        b[i] = rootfs_scratch_byte(i);
        i += 1;
    }
    b
}

/// Bytes read back per verification read.
///
/// A divisor of the block, so every read lands inside one block and MFS's
/// clamp-to-the-block-end never splits one — which is what makes the read count
/// exactly [`ROOTFS_SCRATCH_LEN`] / this. The loop tolerates a short read anyway;
/// this only keeps the message count predictable.
const VERIFY_CHUNK: usize = 512;

const _: () = assert!(VERIFY_CHUNK > 0);
const _: () = assert!(BDEV_BLOCK_SIZE.is_multiple_of(VERIFY_CHUNK));
// The marker's `n=` and `v=` are literals — the line is written whole —
// so this is what makes the constant moving underneath them loud at compile time
// rather than a line that quietly means something else. The `OPEN_DENIAL_PROBES`
// reasoning, applied to a marker that carries the same number twice.
const _: () = assert!(ROOTFS_SCRATCH_LEN == 32768);

/// Why [`verify_file`] stopped short of [`ROOTFS_SCRATCH_LEN`] verified bytes.
///
/// Three distinct defects, kept distinct in the log: a transfer that failed or hit
/// EOF early, bytes that came back wrong, and a file that is *longer* than it
/// should be. Folding them into one spelling would make the marker's absence say
/// only "something about the write path", which is the thing this whole demo
/// exists not to do.
#[cfg_attr(test, allow(dead_code))]
enum VerifyFail {
    /// A read returned `<= 0`, or more than it was asked for, at this offset.
    Read(usize),
    /// The byte at this offset did not match the generator.
    Mismatch(usize),
    /// The read past the last byte returned something other than a clean EOF.
    NotEof,
}

/// Exercise the slice-5.10a write path, and report the result over the console.
///
/// Writes [`ROOTFS_SCRATCH_LEN`] bytes to [`ROOTFS_SCRATCH_PATH`], which ships
/// empty, so every zone the file ends up with was allocated at runtime. 32 KiB is
/// eight blocks: seven direct zones and one indirect, so the file crosses the seam
/// at 28672 and the allocation of the *indirect block itself* is on this marker.
/// That is the same reason `/etc/pattern` has the length it does, one layer up.
///
/// Then it closes, re-opens, and verifies **every byte**. The re-open matters: it
/// forces a fresh `FS_LOOKUP`, so a size that never reached the inode shows up as a
/// short read rather than being papered over by a descriptor that remembered it.
/// Nothing caches a file size anywhere along this path, which is exactly what makes
/// that test meaningful.
///
/// Verifying the whole file costs nothing over verifying samples of it: the reads
/// are sequential and there is no `lseek`, so reaching *any* offset means reading
/// every byte before it. Sampling would issue the same 64 messages and then throw
/// most of the bytes away, leaving a defect confined to the middle blocks able to
/// print `ok`. The seam is still crossed and still compared — it is simply one of
/// 64 compared chunks now rather than a special case.
///
/// The `ok` line goes to fd 1 and every `FAIL` to fd 2, both through VFS — the path
/// under test, which is the standing rule here: the battery has no `SYS_DIAGCTL`
/// (it is user-grade), so its proof and its report ride the same machinery, and a broken
/// write cannot print a clean line about itself.
///
/// Best-effort: a failure here is reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn write_demo(vfs: Endpoint) {
    let fd = vfs_open(vfs, ROOTFS_SCRATCH_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs battery: fs.write FAIL open");
    }

    let mut off = 0usize;
    while off < ROOTFS_SCRATCH_LEN {
        let want = SCRATCH_CHUNK.min(ROOTFS_SCRATCH_LEN - off);
        // VFS absorbs short writes (slice 5.4), so anything but the full count is
        // a failure here rather than something to retry.
        let n = vfs_write(vfs, fd, &SCRATCH[..want]);
        if n != want as i32 {
            let _ = vfs_close(vfs, fd);
            return report_line(vfs, b"minix.rs battery: fs.write FAIL short");
        }
        let Some(next) = off.checked_add(want) else {
            let _ = vfs_close(vfs, fd);
            return report_line(vfs, b"minix.rs battery: fs.write FAIL short");
        };
        off = next;
    }
    // The total, checked rather than merely accumulated: the loop's own invariant
    // already implies it, and stating it anyway is what keeps `n=32768` in the
    // marker a claim about bytes on the filesystem instead of about this loop.
    if off != ROOTFS_SCRATCH_LEN {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs battery: fs.write FAIL total");
    }
    if vfs_close(vfs, fd) != OK {
        return report_line(vfs, b"minix.rs battery: fs.write FAIL close");
    }

    // Re-open: a fresh descriptor and a fresh lookup, so the size has to have
    // reached the inode for these reads to return anything.
    let fd = vfs_open(vfs, ROOTFS_SCRATCH_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs battery: fs.write FAIL reopen");
    }
    let verdict = verify_file(vfs, fd);
    let _ = vfs_close(vfs, fd);

    match verdict {
        Ok(verified) if verified == ROOTFS_SCRATCH_LEN => {
            let _ = vfs_write(
                vfs,
                STDOUT,
                b"minix.rs battery: fs.write ok n=32768 v=32768\n",
            );
        }
        // `verify_file` cannot return a short `Ok` — its loop runs until the count
        // is reached — but saying so with an arm rather than a comment means a
        // future edit that makes it possible is reported instead of ignored.
        Ok(verified) => report_at(vfs, b"fs.write", b"verify-short", verified),
        Err(VerifyFail::Read(at)) => report_at(vfs, b"fs.write", b"read", at),
        Err(VerifyFail::Mismatch(at)) => report_at(vfs, b"fs.write", b"verify", at),
        Err(VerifyFail::NotEof) => report_line(vfs, b"minix.rs battery: fs.write FAIL eof"),
    }
}

/// Read the whole file back and compare every byte against the generator.
///
/// Returns the number of verified bytes, which on success is exactly
/// [`ROOTFS_SCRATCH_LEN`]. There is no `lseek`, so this walks forward from 0 — the
/// same traversal a sampling check would have had to perform anyway, with the
/// comparison kept instead of discarded.
///
/// A short read is tolerated, because MFS clamps every transfer to the end of a
/// block and a read spanning a boundary legitimately returns less than it was asked
/// for. `n <= 0` is a failure, not a retry: `0` is EOF, and short of
/// [`ROOTFS_SCRATCH_LEN`] that means the file is smaller than it should be — which
/// is precisely what a size that never reached the inode looks like. A peer
/// reporting *more* than it was asked for is a failure too, which is also what
/// keeps the arithmetic below unable to run off the buffer.
///
/// The trailing read is what turns `size >= 32768` into `size == 32768`: an inode
/// size set too large would otherwise pass unnoticed. `fs_demo`'s second read is
/// the same idiom.
#[cfg_attr(test, allow(dead_code))]
fn verify_file(vfs: Endpoint, fd: i32) -> Result<usize, VerifyFail> {
    let mut buf = [0u8; VERIFY_CHUNK];
    let mut pos = 0usize;

    while pos < ROOTFS_SCRATCH_LEN {
        let want = VERIFY_CHUNK.min(ROOTFS_SCRATCH_LEN - pos);
        let n = vfs_read(vfs, fd, &mut buf[..want]);
        if n <= 0 || n as usize > want {
            return Err(VerifyFail::Read(pos));
        }
        let got = n as usize;

        let mut i = 0usize;
        while i < got {
            let Some(at) = pos.checked_add(i) else {
                return Err(VerifyFail::Read(pos));
            };
            if buf[i] != rootfs_scratch_byte(at) {
                return Err(VerifyFail::Mismatch(at));
            }
            i += 1;
        }

        let Some(next) = pos.checked_add(got) else {
            return Err(VerifyFail::Read(pos));
        };
        pos = next;
    }

    // One more read, which must be a clean EOF: the file is exactly this long, not
    // merely at least this long.
    if vfs_read(vfs, fd, &mut buf[..1]) != 0 {
        return Err(VerifyFail::NotEof);
    }
    Ok(pos)
}

/// Report a failing step by marker, name and byte offset, on fd 2.
///
/// The offset is what makes the line worth more than its absence: `read` at 28672
/// is the indirect arm, `verify` at a multiple of 4096 is a whole lost block, and
/// a mismatch anywhere else is a splice bug. Hand-assembled like every other line
/// here — the battery has no formatting runtime but [`append`] and its kin.
#[cfg_attr(test, allow(dead_code))]
fn report_at(vfs: Endpoint, marker: &[u8], what: &[u8], at: usize) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: ");
    n = append(&mut line, n, marker);
    n = append(&mut line, n, b" FAIL ");
    n = append(&mut line, n, what);
    n = append(&mut line, n, b" off=");
    n = append_dec(&mut line, n, at as u64);
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

// ----- Slice 5.10b: create, truncate, holes, and the leak fix ---------------

/// Create `path`, write `text` to it, close, re-open **without** `O_CREAT`, and
/// compare every byte back.
///
/// The re-open is the load-bearing half: it forces a fresh `FS_LOOKUP`, so the
/// file has to be findable by an ordinary path walk — which is what proves the
/// *directory entry* reached the device, rather than only the inode having been
/// allocated. Nothing on this path caches a size or an inode, which is exactly
/// what makes that test meaningful.
///
/// Returns `true` when every byte matched and the file is exactly `text.len()`
/// long. The trailing read is what turns `size >= len` into `size == len`.
///
/// `buf` is the caller's, because each caller already has a `.rodata`
/// constant to size it from.
#[cfg_attr(test, allow(dead_code))]
fn create_write_verify(
    vfs: Endpoint,
    path: &str,
    text: &[u8],
    buf: &mut [u8],
) -> Result<(), &'static [u8]> {
    let fd = vfs_open_flags(vfs, path, O_RDWR | O_CREAT);
    if fd < 0 {
        return Err(b"open");
    }
    // VFS absorbs short writes (slice 5.4), so anything but the full count is a
    // failure here rather than something to retry.
    let n = vfs_write(vfs, fd, text);
    if n != text.len() as i32 {
        let _ = vfs_close(vfs, fd);
        return Err(b"write");
    }
    if vfs_close(vfs, fd) != OK {
        return Err(b"close");
    }

    let fd = vfs_open(vfs, path);
    if fd < 0 {
        return Err(b"reopen");
    }
    let want = match buf.get_mut(..text.len()) {
        Some(w) => w,
        None => {
            let _ = vfs_close(vfs, fd);
            return Err(b"buf");
        }
    };
    let n = vfs_read(vfs, fd, want);
    if n != text.len() as i32 {
        let _ = vfs_close(vfs, fd);
        return Err(b"read");
    }
    if want != text {
        let _ = vfs_close(vfs, fd);
        return Err(b"verify");
    }
    // One more read, which must be a clean EOF: the file is exactly this long,
    // not merely at least this long.
    let mut tail = [0u8; 1];
    let eof = vfs_read(vfs, fd, &mut tail);
    let _ = vfs_close(vfs, fd);
    if eof != 0 {
        return Err(b"eof");
    }
    Ok(())
}

/// [`report_at`]'s sibling for a step that failed with an errno rather than at an
/// offset.
///
/// The two must stay distinguishable in the log. Folding a negative result into
/// `report_at` with `n.max(0)` prints `off=0` for `EIO`, `EBADF` and `EINVAL`
/// alike — one line for three different bugs, in the same shape a report of a
/// real byte offset takes. The magnitude is printed after a literal `-` because
/// [`append_dec`] formats unsigned integers only.
#[cfg_attr(test, allow(dead_code))]
fn report_rc(vfs: Endpoint, marker: &[u8], what: &[u8], rc: i32) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: ");
    n = append(&mut line, n, marker);
    n = append(&mut line, n, b" FAIL ");
    n = append(&mut line, n, what);
    n = append(&mut line, n, b" rc=-");
    n = append_dec(&mut line, n, u64::from(rc.unsigned_abs()));
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Report a failing step of a create-shaped probe by marker and step name, fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_step(vfs: Endpoint, marker: &[u8], what: &[u8]) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: ");
    n = append(&mut line, n, marker);
    n = append(&mut line, n, b" FAIL ");
    n = append(&mut line, n, what);
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Longest text either create-shaped probe compares, and the size of their
/// read-back buffer. `.rodata`-sized, not a guess.
const CREATE_BUF_LEN: usize = 64;

const _: () = assert!(CREATE_BUF_LEN >= ROOTFS_CREATE_TEXT.len());
const _: () = assert!(CREATE_BUF_LEN >= ROOTFS_DIRGROW_TEXT.len());
// The markers' `n=` are literals -- each line is written whole -- so these are
// what make the constants moving underneath them loud at compile time rather than
// a line that quietly means something else.
const _: () = assert!(ROOTFS_CREATE_TEXT.len() == 25);
const _: () = assert!(ROOTFS_DIRGROW_TEXT.len() == 25);

/// Create a file that is **not** in the image, write to it, and read it back.
///
/// `/etc/new` does not exist until this runs, so every part of it — the inode
/// bitmap bit, the inode itself, and the directory entry naming it — was produced
/// at run time. The re-open is without `O_CREAT`, so the file has to be findable
/// by an ordinary lookup.
///
/// Best-effort: a failure here is reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn create_demo(vfs: Endpoint) {
    let mut buf = [0u8; CREATE_BUF_LEN];
    match create_write_verify(vfs, ROOTFS_CREATE_PATH, ROOTFS_CREATE_TEXT, &mut buf) {
        Ok(()) => {
            let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: fs.create ok n=25\n");
        }
        Err(what) => report_step(vfs, b"fs.create", what),
    }
}

/// Create a file in a directory whose single block is **exactly full**.
///
/// `/full` ships 62 empty files, so with `.` and `..` its block holds 64 used
/// slots and this create *must* allocate a second directory zone. That arm is
/// otherwise unreachable in both boot configurations — `/` and `/etc` each hold
/// a handful of entries against 64 slots — and an arm no QEMU boot executes is what the
/// `/etc/pattern` mandate and the device-teardown selftest exist to prevent.
///
/// The proof that growth *worked* is the read-back: the entry lands in the new
/// block, so a lookup finding it at all means the parent's new zone pointer and
/// its new size both reached the inode.
#[cfg_attr(test, allow(dead_code))]
fn dirgrow_demo(vfs: Endpoint) {
    let mut buf = [0u8; CREATE_BUF_LEN];
    match create_write_verify(vfs, ROOTFS_FULL_NEW_PATH, ROOTFS_DIRGROW_TEXT, &mut buf) {
        Ok(()) => {
            let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: fs.dirgrow ok n=25\n");
        }
        Err(what) => report_step(vfs, b"fs.dirgrow", what),
    }
}

/// Bytes read back per verification read in [`hole_demo`]. A divisor of the
/// block, so no read straddles one and MFS's clamp never splits one.
const HOLE_CHUNK: usize = 512;

const _: () = assert!(HOLE_CHUNK > 0);
const _: () = assert!(BDEV_BLOCK_SIZE.is_multiple_of(HOLE_CHUNK));

/// Fill the hole at the front of a sparse file, and verify **the whole file**.
///
/// This is the only probe that reaches the second half of MFS's inode write-back
/// condition — "a zone was assigned **or** the size grew". `/etc/holey` ships two
/// blocks with the first a hole, so writing at position 0 assigns `zone[0]` while
/// `size` stays 8192: keying the write-back on the size alone would drop that
/// pointer while leaving its bitmap bit set, which is the bitmap and the inode
/// disagreeing about a live zone — corruption rather than a leak.
///
/// Slice 5.10a left that half unproven and predicted `FS_TRUNC` would reach it.
/// It does not: with no `lseek` every write runs forward from a descriptor's
/// position, so a write that assigns a zone always extends the file. The case
/// needs a hole *below* EOF, and only the image can supply one.
///
/// **Both windows are load-bearing and both are covered by verifying every
/// byte.** The text at 0 proves the assigned zone's pointer reached the inode
/// (drop `dirty` from the condition and the read returns zeroes); the pattern
/// from 4096 proves the write did not disturb the zone that was already there;
/// and the zeroes between them prove the rest of the hole still reads as a hole.
/// Verifying the whole file costs nothing over sampling it — there is no `lseek`,
/// so reaching any offset already read every byte before it.
///
/// Best-effort: a failure here is reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn hole_demo(vfs: Endpoint) {
    let fd = vfs_open(vfs, ROOTFS_HOLEY_PATH);
    if fd < 0 {
        return report_step(vfs, b"fs.hole", b"open");
    }
    let n = vfs_write(vfs, fd, ROOTFS_HOLEY_TEXT);
    if n != ROOTFS_HOLEY_TEXT.len() as i32 {
        let _ = vfs_close(vfs, fd);
        return report_step(vfs, b"fs.hole", b"write");
    }
    if vfs_close(vfs, fd) != OK {
        return report_step(vfs, b"fs.hole", b"close");
    }

    // Re-open: a fresh lookup, so the inode has to carry the new zone pointer for
    // these reads to return anything but zeroes.
    let fd = vfs_open(vfs, ROOTFS_HOLEY_PATH);
    if fd < 0 {
        return report_step(vfs, b"fs.hole", b"reopen");
    }

    let mut buf = [0u8; HOLE_CHUNK];
    let mut pos = 0usize;
    while pos < ROOTFS_HOLEY_LEN {
        let want = HOLE_CHUNK.min(ROOTFS_HOLEY_LEN - pos);
        let n = vfs_read(vfs, fd, &mut buf[..want]);
        if n <= 0 || n as usize > want {
            let _ = vfs_close(vfs, fd);
            return report_at(vfs, b"fs.hole", b"read", pos);
        }
        let got = n as usize;

        let mut i = 0usize;
        while i < got {
            let Some(at) = pos.checked_add(i) else {
                let _ = vfs_close(vfs, fd);
                return report_at(vfs, b"fs.hole", b"read", pos);
            };
            if buf[i] != holey_expected(at) {
                let _ = vfs_close(vfs, fd);
                return report_at(vfs, b"fs.hole", b"verify", at);
            }
            i += 1;
        }

        let Some(next) = pos.checked_add(got) else {
            let _ = vfs_close(vfs, fd);
            return report_at(vfs, b"fs.hole", b"read", pos);
        };
        pos = next;
    }

    // The file is exactly this long, not merely at least this long: a filled hole
    // must not have moved the size.
    let eof = vfs_read(vfs, fd, &mut buf[..1]);
    let _ = vfs_close(vfs, fd);
    if eof != 0 {
        return report_step(vfs, b"fs.hole", b"eof");
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: fs.hole ok\n");
}

/// Byte `i` of `/etc/holey` **after** the hole has been filled: the battery's
/// text where it wrote, and the shipped contents everywhere else.
#[cfg_attr(test, allow(dead_code))]
fn holey_expected(i: usize) -> u8 {
    match ROOTFS_HOLEY_TEXT.get(i) {
        Some(&b) => b,
        None => rootfs_holey_byte(i),
    }
}

/// Truncate the file [`write_demo`] just filled, and prove it is empty.
///
/// **It must run after [`write_demo`]** — it truncates what that probe wrote, and
/// running it first would truncate an already-empty file and prove nothing. The
/// re-open forces a fresh lookup, so a size that never reached the inode shows up
/// here as a non-empty read rather than being papered over by a descriptor that
/// remembered something.
///
/// The `n=0` in the marker is the byte count the first read returned — a clean
/// EOF at position 0, which is what an empty file is.
///
/// Best-effort: a failure here is reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn trunc_demo(vfs: Endpoint) {
    let fd = vfs_open_flags(vfs, ROOTFS_SCRATCH_PATH, O_RDWR | O_TRUNC);
    if fd < 0 {
        return report_step(vfs, b"fs.trunc", b"open");
    }
    if vfs_close(vfs, fd) != OK {
        return report_step(vfs, b"fs.trunc", b"close");
    }

    let fd = vfs_open(vfs, ROOTFS_SCRATCH_PATH);
    if fd < 0 {
        return report_step(vfs, b"fs.trunc", b"reopen");
    }
    let mut buf = [0u8; 8];
    let n = vfs_read(vfs, fd, &mut buf);
    let _ = vfs_close(vfs, fd);
    if n < 0 {
        // The errno, not `off=0`: what the read refused with is the whole content
        // of this line.
        return report_rc(vfs, b"fs.trunc", b"read", n);
    }
    if n != 0 {
        return report_at(vfs, b"fs.trunc", b"read", n as usize);
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: fs.trunc ok n=0\n");
}

// The marker's `n=` is a literal, so this is what pins it to the constant.
const _: () = assert!(ROOTFS_LEAK_PROBES == 512);

/// Bytes each failing write asks for. Small: the copy never happens, so this only
/// has to be non-zero — a zero-length write is a legal no-op that VFS answers
/// before the grant is touched, which would probe nothing.
const LEAK_WRITE_LEN: usize = 64;

const _: () = assert!(LEAK_WRITE_LEN > 0);

/// Prove that a **failing** write allocates nothing — slice 5.10b's leak fix.
///
/// Creates `/etc/leak`, then issues [`ROOTFS_LEAK_PROBES`] writes whose buffer is
/// [`UNMAPPED_VA`]. Every one must answer `EFAULT`: VFS's own range check passes
/// (the address is inside the user range), VFS issues a magic grant naming it,
/// and the **kernel's page-table walk** is what refuses the copy — which is
/// precisely the client-controlled failure that used to leak a zone per attempt.
/// The descriptor's position does not advance on a failure, so every attempt aims
/// at the same hole at offset 0 and would allocate again.
///
/// Then one real write, which must succeed. Before the fix, 512 failures leaked
/// more zones than the image has free and this final write answered `ENOSPC`.
///
/// **The count is `ROOTFS_IMAGE_BLOCKS`**, which exceeds any possible free-zone
/// count in the image, so the probe is config-independent *by construction*
/// rather than by measurement: no number here differs between the musl, SDK and
/// sysroot-absent `hello` flavours. That is the slice-5.5/5.6 trap, avoided
/// rather than measured around.
///
/// Best-effort: a failure here is reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn leak_probe(vfs: Endpoint) {
    let fd = vfs_open_flags(vfs, ROOTFS_LEAK_PATH, O_RDWR | O_CREAT);
    if fd < 0 {
        return report_step(vfs, b"fs.leak", b"open");
    }

    let mut i = 0usize;
    while i < ROOTFS_LEAK_PROBES {
        // Built directly rather than through `vfs_write`, which takes a slice:
        // the whole point is a buffer address no reference can be formed to.
        let rc = vfs_request(vfs, VFS_WRITE, fd, UNMAPPED_VA, LEAK_WRITE_LEN as i32);
        if rc != EFAULT {
            let _ = vfs_close(vfs, fd);
            return report_at(vfs, b"fs.leak", b"probe", i);
        }
        i += 1;
    }

    let n = vfs_write(vfs, fd, ROOTFS_LEAK_TEXT);
    let _ = vfs_close(vfs, fd);
    if n != ROOTFS_LEAK_TEXT.len() as i32 {
        // `ENOSPC` here is the un-fixed failure mode, and it is worth naming
        // separately from a short write.
        return report_step(
            vfs,
            b"fs.leak",
            if n == ENOSPC { b"enospc" } else { b"write" },
        );
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: fs.leak ok n=512\n");
}

// ----- Pre-Phase-7 chunk 8: the request PM does not serve -------------------

/// A request number in PM's band that PM does not serve, and will not: the
/// **last number of the band**, one below VFS's base.
///
/// Not `PM_RQ_BASE + NR_PM_MSGS`, the first number past the ones assigned. That
/// spelling is unassigned only until the next request is added — chunk 8
/// itself took it for `PM_KILL` — and from then on the probe would quietly be
/// sending a real request with a zeroed payload and reporting whatever *that*
/// answers. The top of the band is the spelling [`vm_deny_probes`] uses for
/// VM. It stays unassigned until PM has 256 requests, and it cannot be another
/// server's number, because the next band starts above it; the two asserts
/// below fail the build the day either stops being true.
const PM_UNASSIGNED: i32 = PM_RQ_BASE + 0xFF;

const _: () = assert!(PM_UNASSIGNED == VFS_RQ_BASE - 1);
const _: () = assert!(PM_UNASSIGNED > PM_RQ_BASE + (NR_PM_MSGS as i32 - 1));

/// The probe's pass line.
const PM_ENOSYS_OK_LINE: &[u8] = b"minix.rs battery: pm.enosys ok\n";

/// Send PM a request it does not serve ([`PM_UNASSIGNED`], a zeroed payload)
/// and require the answer `ENOSYS` (pre-Phase-7 chunk 8, spec P6).
///
/// **The reply itself is the assertion.** A user process reaches PM by
/// `SENDREC` and nothing else, so a PM that drops what it does not know leaves
/// the sender blocked for ever. That is what PM did until chunk 8 — its
/// dispatch ended `_ => {}` — and **before that chunk this probe would have
/// hung the battery here for good**: no `FAIL` line, no rotation, no verdict
/// from `init`. So the failure this guards against shows as this line and
/// everything after it going missing, not as the `FAIL` line below.
///
/// One line:
///
/// - `minix.rs battery: pm.enosys ok` ([`PM_ENOSYS_OK_LINE`], fd 1) — PM
///   answered, and the answer was `ENOSYS`;
/// - `minix.rs battery: pm.enosys FAIL rc=<N>` (fd 2) — PM answered something
///   else: `<N>` is the reply's `m_type`, signed (`rc=0` is a PM that took the
///   number for a request it serves and said `OK`; a positive one is a pid);
/// - `minix.rs battery: pm.enosys FAIL trap rc=<N>` (fd 2) — the `SENDREC`
///   itself was refused, and `<N>` is the trap's answer.
///
/// It forks nothing and changes nothing in PM: an unknown request touches no
/// `mproc` slot.
#[cfg_attr(test, allow(dead_code))]
fn pm_enosys_probe(pm: Endpoint, vfs: Endpoint) {
    let mut m = pm_msg(PM_UNASSIGNED);
    let trap_rc = ipc_sendrec(pm, &mut m);
    let answer = if trap_rc != OK {
        Err(trap_rc)
    } else {
        Ok(m.m_type)
    };
    if answer == Ok(ENOSYS) {
        let _ = vfs_write(vfs, STDOUT, PM_ENOSYS_OK_LINE);
        return;
    }
    let mut line = [0u8; 64];
    let n = pm_enosys_fail_line(&mut line, answer);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Write [`pm_enosys_probe`]'s `FAIL` line for `answer` — `Ok` with PM's reply,
/// `Err` with the trap's result — and a newline to the front of `line`, and
/// return the length. The number is signed: a reply that is not an errno at
/// all (0, a pid) is one of the things this line exists to show.
fn pm_enosys_fail_line(line: &mut [u8], answer: Result<i32, i32>) -> usize {
    let mut n = append(line, 0, b"minix.rs battery: pm.enosys FAIL ");
    let rc = match answer {
        Ok(rc) => rc,
        Err(rc) => {
            n = append(line, n, b"trap ");
            rc
        }
    };
    n = append(line, n, b"rc=");
    if rc < 0 {
        n = append(line, n, b"-");
    }
    n = append_dec(line, n, u64::from(rc.unsigned_abs()));
    append(line, n, b"\n")
}

// ----- Slice 5.9: the exec-from-FS denial battery ---------------------------

/// The `PM_EXEC` requests that must be refused, each valid but for one thing —
/// **and every one of them is the battery exec'ing *itself***.
///
/// That is safe precisely because of the invariant the whole design rests on: a
/// failed exec leaves the caller on its old image, untouched, because nothing is
/// committed until `SYS_EXEC` reaches its point of no return. So this battery is
/// not merely a set of probes, it **is** the rollback proof — if any one of them
/// half-succeeded, the battery would be replaced mid-prologue and every marker
/// after this point would vanish with it.
///
///   - `no-such` — an absolute path with no such file. `ENOENT`, from MFS's
///     directory scan, relayed by VFS and PM unflattened.
///   - `is-dir` — `/etc`, a directory. `EISDIR` from VFS's `open::classify`,
///     which the stager reuses; delete that arm and VFS would stage a directory's
///     raw blocks and hand them to the loader as an ELF.
///   - `relative` — `etc/motd`, no leading `/`. **`ENOENT`, not `EINVAL`**: PM
///     reads it as a *module* name (that is what the discriminator means), and no
///     such module exists, so the kernel answers `ENOENT`. Expecting that rather
///     than a validator's `EINVAL` is the assertion — the distinction is the
///     discriminator working, not failing.
///   - `too-long` — a payload field with no NUL anywhere. `ENAMETOOLONG`, never a
///     truncated path resolving to some other program.
///   - `empty` — an all-NUL field. `EINVAL`; it names nothing.
///   - `no-module` — a bare name that is not in the boot archive. `ENOENT`, from
///     `module_by_name`, and the arm that proves the name form still exists.
///   - **`not-elf`** — `/etc/motd`. It stages perfectly: the path resolves, VFS
///     reads all 31 bytes, PM grants them to the kernel, and the *loader* refuses
///     them. `ENOEXEC`. The strongest probe here by some distance — it drives the
///     entire staging chain, the loader's rejection, and the rollback in one
///     message, and it is the only thing that distinguishes `ENOEXEC` from the
///     `ENOMEM` every loader failure used to fold into.
///   - `stage-not-pm` — `VFS_EXEC_STAGE` sent by the battery *directly*. `EPERM`,
///     from VFS's not-PM guard, and the only exercise of it anywhere.
///
/// Those are seven `PM_EXEC`s and one `VFS_EXEC_STAGE`, and none of the seven
/// carries an argument block. **The block's refusals are the eleven after
/// them** (pre-Phase-7 chunk 8, review 2), and they are a different path in the
/// kernel: each names [`EXEC_BLOCK_IMAGE`], a program that loads, because
/// `SYS_EXEC` judges the block *after* `load_exec_image` — a bad image's errno
/// would win and the block would never be looked at. So for each of these the
/// kernel has built a whole fresh address space, refuses the frame, and has to
/// tear that address space down again and leave the battery on its own. PM
/// only carries the four fields; every answer below is the kernel's
/// (`do_exec`'s `frame_from_block` and `execstack`), relayed.
///
///   - `block-null`, `block-past-top`, `block-wrap` — a block at address 0, one
///     whose second byte is at `USER_VA_TOP`, and one at `u64::MAX`. `EFAULT`
///     from the range gate in front of the page walk (`user_range_ok`).
///   - `block-unmapped` — [`UNMAPPED_VA`], which passes that gate. `EFAULT`
///     from the walk of the battery's **old** address space.
///   - `argc-zero` — one good string, counted as no argument and one
///     environment string. `EINVAL`, from the `argc < 1` rule and from nothing
///     else: the block is exactly `argc + envc` strings, so with that rule
///     gone this exec **succeeds** and the battery is replaced.
///   - `envc-negative` — `EINVAL`.
///   - `no-nul` — two bytes, neither a NUL. `EINVAL`, and judged only after the
///     block was copied, so this and the next are also the control for the
///     four above: the kernel *can* read a block off this stack.
///   - `nul-count` — two strings sent as one. `EINVAL`.
///   - `block-long` — a length one past `PM_EXEC_ARGS_MAX`. `E2BIG`, refused
///     unread.
///   - `frame-big` — [`EXEC_FRAME_BIG_STRINGS`] empty strings: a block well
///     inside the bound whose pointer vector alone fills the one-page frame.
///     `E2BIG` from the frame ceiling, the one the C library's own check never
///     lets `spawn` reach.
///   - **`block-leak`** — the `block-unmapped` request [`EXEC_LEAK_ROUNDS`]
///     more times, every one `EFAULT`. Each refusal must give back the address
///     space it built; a kernel that kept them would run out of the 255
///     address-space ids part-way through — its `ASID space exhausted` panic —
///     or out of memory, and either stops this loop. `fs.leak`'s shape: the
///     leak is made visible by exhausting what leaks.
///
/// The valid blocks are locals, on the stack the battery is running on: the
/// kernel's copy does not demand-fault, so a block in a page VM has not backed
/// yet would be `EFAULT` for the wrong reason. (An exec'd image's stack is
/// mapped whole by the loader, and these are written before they are sent.)
///
/// Reported as a count on fd 1, through the write path under test, since the
/// battery has no debug channel of its own.
#[cfg_attr(test, allow(dead_code))]
fn exec_denials(pm: Endpoint, vfs: Endpoint) {
    let mut denied = 0usize;

    for (name, target, want) in [
        ("no-such", "/no-such-file", ENOENT),
        ("is-dir", "/etc", EISDIR),
        // A relative path is a *module* name by the leading-`/` rule, and no such
        // module is packed — so the honest answer is `ENOENT` from the archive
        // lookup, not `EINVAL`. Expecting the right one is the assertion.
        ("relative", "etc/motd", ENOENT),
        ("no-module", "nosuchmod", ENOENT),
        ("not-elf", ROOTFS_MOTD_PATH, ENOEXEC),
    ] {
        if exec_request(pm, target.as_bytes()) == want {
            denied += 1;
        } else {
            return report_exec_fail(vfs, name);
        }
    }

    // A field with no NUL anywhere, and one that is entirely NUL. Built as raw
    // byte fields so PM's own checks are what refuse them.
    if exec_request(pm, &[b'a'; PM_EXEC_PATH_MAX]) == ENAMETOOLONG {
        denied += 1;
    } else {
        return report_exec_fail(vfs, "too-long");
    }
    if exec_request(pm, b"") == EINVAL {
        denied += 1;
    } else {
        return report_exec_fail(vfs, "empty");
    }

    // VFS's not-PM guard: the battery asking VFS to stage an image on its own
    // account. Reaches VFS at all only because the battery's `ipc_to` includes
    // it (the shared USER privilege), which is exactly the situation the guard
    // exists for.
    let mut m = Message {
        m_source: 0,
        m_type: VFS_EXEC_STAGE,
        payload: [0u8; 96],
    };
    let p = ROOTFS_HELLO_PATH.as_bytes();
    m.payload[VFS_EXEC_PATH_OFF..VFS_EXEC_PATH_OFF + p.len()].copy_from_slice(p);
    let rc = if ipc_sendrec(vfs, &mut m) == OK {
        m.m_type
    } else {
        OK
    };
    if rc == EPERM {
        denied += 1;
    } else {
        return report_exec_fail(vfs, "stage-not-pm");
    }

    // The argument block's refusals. After the eight above, the standing rule:
    // they are the newest, and a wrongly *accepted* one replaces the battery.
    let one = *b"a\0";
    let unterminated = *b"ab";
    let two = *b"a\0b\0";
    let empties = [0u8; EXEC_FRAME_BIG_STRINGS];
    let at = |block: &[u8]| block.as_ptr() as u64;
    for (name, addr, len, argc, envc, want) in [
        ("block-null", 0, 2, 1, 0, EFAULT),
        ("block-past-top", USER_VA_TOP - 1, 2, 1, 0, EFAULT),
        ("block-wrap", u64::MAX, 2, 1, 0, EFAULT),
        ("block-unmapped", UNMAPPED_VA, 2, 1, 0, EFAULT),
        // No argument and ONE environment string, so the counts add up to
        // the one string the block holds and only the `argc < 1` rule
        // refuses it. With no strings at all (`envc` 0 too) the NUL count
        // would be a second `EINVAL` and hide the first one's removal.
        ("argc-zero", at(&one), one.len() as u64, 0, 1, EINVAL),
        ("envc-negative", at(&one), one.len() as u64, 1, -1, EINVAL),
        (
            "no-nul",
            at(&unterminated),
            unterminated.len() as u64,
            1,
            0,
            EINVAL,
        ),
        ("nul-count", at(&two), two.len() as u64, 1, 0, EINVAL),
        // The address is a good one and is never read: the length is refused
        // first.
        (
            "block-long",
            at(&one),
            PM_EXEC_ARGS_MAX as u64 + 1,
            1,
            0,
            E2BIG,
        ),
        (
            "frame-big",
            at(&empties),
            empties.len() as u64,
            EXEC_FRAME_BIG_STRINGS as i32,
            0,
            E2BIG,
        ),
    ] {
        if exec_block_request(pm, addr, len, argc, envc) == want {
            denied += 1;
        } else {
            return report_exec_fail(vfs, name);
        }
    }

    // One probe, however many rounds: the count says how many kinds of
    // refusal were seen, and this is one kind seen until a leak would show.
    for _ in 0..EXEC_LEAK_ROUNDS {
        if exec_block_request(pm, UNMAPPED_VA, 2, 1, 0) != EFAULT {
            return report_exec_fail(vfs, "block-leak");
        }
    }
    denied += 1;

    if denied == EXEC_DENIAL_PROBES {
        let _ = vfs_write(vfs, STDOUT, b"minix.rs battery: exec.deny ok n=19\n");
    }
}

/// The program the argument-block probes of [`exec_denials`] name: a module
/// of the boot archive that loads — the rotation execs it first in every
/// round — so that the block is the one thing wrong with the request. A
/// module and not a path, so no probe costs VFS a staging read.
const EXEC_BLOCK_IMAGE: &str = ROTATION[0].path;

/// Empty strings in [`exec_denials`]' `frame-big` block. One byte each, so the
/// block is this long and far inside `PM_EXEC_ARGS_MAX`; one pointer each, so
/// the `argv` vector alone fills the whole frame, and `argc` and the two NULL
/// words put it past.
const EXEC_FRAME_BIG_STRINGS: usize = 512;

const _: () = assert!(EXEC_FRAME_BIG_STRINGS <= PM_EXEC_ARGS_MAX);
const _: () = assert!((EXEC_FRAME_BIG_STRINGS + 3) * 8 > INITIAL_STACK_MAX);

/// Refused execs [`exec_denials`]' `block-leak` probe sends. More than the
/// kernel has address-space ids (255: an 8-bit ASID, 0 reserved), so a kernel
/// that leaked one per refusal cannot get through them whatever else is
/// running.
const EXEC_LEAK_ROUNDS: usize = 256;

const _: () = assert!(EXEC_LEAK_ROUNDS > u8::MAX as usize);

/// Probes [`exec_denials`] runs, named rather than counted inline — the
/// `OPEN_DENIAL_PROBES` reason: adding one without counting it must make the
/// marker *vanish*, which CI catches, rather than silently under-report, which it
/// cannot. The `n=` in the marker is this number spelled out, because the line
/// is a `grep -aF` marker and is written whole; the assert below pins the two.
const EXEC_DENIAL_PROBES: usize = 19;
const _: () = assert!(EXEC_DENIAL_PROBES == 19);

/// Send one `PM_EXEC` with `target` written verbatim into the payload field, and
/// return the reply `m_type`.
///
/// Verbatim rather than through a checked marshaller, because two of the probes
/// are field-level malformations (no NUL, all NUL) that a marshaller would refuse
/// before the wire — and a probe its own client rejects proves nothing about PM.
/// The `min` is the only guard, and it cannot fire for anything this file sends.
///
/// **On success this never returns**, since the kernel resumes the caller at the
/// new image. [`exec_denials`]' calls are all expected to fail, which is their
/// point; a [`rotation`] child's is expected not to come back.
#[cfg_attr(test, allow(dead_code))]
fn exec_request(pm: Endpoint, target: &[u8]) -> i32 {
    let mut m = pm_msg(PM_EXEC);
    let n = target.len().min(PM_EXEC_PATH_MAX);
    m.payload[PM_EXEC_PATH_OFF..PM_EXEC_PATH_OFF + n].copy_from_slice(&target[..n]);
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// Send one `PM_EXEC` naming [`EXEC_BLOCK_IMAGE`] with the four argument-block
/// fields written verbatim, and return the reply `m_type`.
///
/// Verbatim for [`exec_request`]'s reason: every one of these blocks is one a
/// marshaller — musl's `execve` — would refuse or could not express, and what
/// is under test is the kernel's answer. **On success this never returns.**
#[cfg_attr(test, allow(dead_code))]
fn exec_block_request(pm: Endpoint, addr: u64, len: u64, argc: i32, envc: i32) -> i32 {
    exec_args_request(pm, EXEC_BLOCK_IMAGE.as_bytes(), addr, len, argc, envc)
}

/// Send one `PM_EXEC` naming `target` — a module name or an absolute path —
/// with the four argument-block fields written verbatim, and return the reply
/// `m_type`. [`exec_request`] with a block: `addr` and `len` name it in this
/// process's own memory, `argc` and `envc` count its strings.
///
/// **On success this never returns.**
#[cfg_attr(test, allow(dead_code))]
fn exec_args_request(
    pm: Endpoint,
    target: &[u8],
    addr: u64,
    len: u64,
    argc: i32,
    envc: i32,
) -> i32 {
    let mut m = pm_msg(PM_EXEC);
    let n = target.len().min(PM_EXEC_PATH_MAX);
    m.payload[PM_EXEC_PATH_OFF..PM_EXEC_PATH_OFF + n].copy_from_slice(&target[..n]);
    m.payload[PM_EXEC_ARGS_ADDR_OFF..PM_EXEC_ARGS_ADDR_OFF + 8]
        .copy_from_slice(&addr.to_ne_bytes());
    m.payload[PM_EXEC_ARGS_LEN_OFF..PM_EXEC_ARGS_LEN_OFF + 8].copy_from_slice(&len.to_ne_bytes());
    m.payload[PM_EXEC_ARGC_OFF..PM_EXEC_ARGC_OFF + 4].copy_from_slice(&argc.to_ne_bytes());
    m.payload[PM_EXEC_ENVC_OFF..PM_EXEC_ENVC_OFF + 4].copy_from_slice(&envc.to_ne_bytes());
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// Report a failing `exec` probe by name, on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_exec_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: exec.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Probes [`open_denials`] runs, named rather than counted inline — VFS's
/// `FS_DENIAL_PROBES` reason: adding one without counting it must make the marker
/// *vanish*, which CI catches, rather than silently under-report, which it cannot.
///
/// The `n=` in the marker line is this number spelled out as a literal, because
/// the line is a `grep -aF` marker and is written whole. The two move
/// together; the const below is what makes forgetting the second half loud.
const OPEN_DENIAL_PROBES: usize = 11;
// The `n=11` literal in `open_denials`' marker line, pinned the same way
// `fs.create`'s `n=25` is pinned against `ROOTFS_CREATE_TEXT.len()`: nothing
// else ties the printed digits to this constant.
const _: () = assert!(OPEN_DENIAL_PROBES == 11);

/// Report a failing `open` probe by name, on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_open_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: open.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Print one fixed line on fd 2, with a trailing newline.
#[cfg_attr(test, allow(dead_code))]
fn report_line(vfs: Endpoint, text: &[u8]) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, text);
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// `open(path, flags)` through VFS. Returns the new descriptor, or a negative
/// errno.
#[cfg_attr(test, allow(dead_code))]
fn vfs_open_flags(vfs: Endpoint, path: &str, flags: i32) -> i32 {
    open_request(vfs, path.as_ptr() as usize as u64, path.len() as i32, flags)
}

/// `open(path, O_RDWR)` through VFS — every existing caller's intent.
///
/// `O_RDWR` rather than 0 (`O_RDONLY`): since slice 7.1 VFS enforces the
/// access mode, so a caller that writes through what this returns needs it —
/// a read-only open would have the write answered `EBADF`. (Until then the
/// mode was accepted and ignored and either worked.)
#[cfg_attr(test, allow(dead_code))]
fn vfs_open(vfs: Endpoint, path: &str) -> i32 {
    vfs_open_flags(vfs, path, O_RDWR)
}

/// Send one `VFS_OPEN` and return the reply `m_type`.
///
/// The path travels as a **raw address in the battery's own address space**: the
/// battery is an ordinary user process with no grant table, so VFS is what reads the bytes out —
/// with `SYS_COPY`, taking the source from the kernel-stamped `m_source` and never
/// from this payload, which is why there is no field here for it.
///
/// The address and length are parameters rather than a `&str` so the malformed
/// probes can vary each independently.
#[cfg_attr(test, allow(dead_code))]
fn open_request(vfs: Endpoint, path: u64, len: i32, flags: i32) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_OPEN,
        payload: [0u8; 96],
    };
    m.payload[VFS_PATH_OFF..VFS_PATH_OFF + 8].copy_from_slice(&path.to_ne_bytes());
    m.payload[VFS_PATH_LEN_OFF..VFS_PATH_LEN_OFF + 4].copy_from_slice(&len.to_ne_bytes());
    m.payload[VFS_FLAGS_OFF..VFS_FLAGS_OFF + 4].copy_from_slice(&flags.to_ne_bytes());

    let trap_rc = ipc_sendrec(vfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// `read(fd, buf, buf.len())` through VFS. Returns the byte count (`0` is EOF), or
/// a negative errno.
#[cfg_attr(test, allow(dead_code))]
fn vfs_read(vfs: Endpoint, fd: i32, buf: &mut [u8]) -> i32 {
    vfs_request(
        vfs,
        VFS_READ,
        fd,
        buf.as_mut_ptr() as usize as u64,
        buf.len() as i32,
    )
}

/// `close(fd)` through VFS. Returns `OK` or `EBADF`.
#[cfg_attr(test, allow(dead_code))]
fn vfs_close(vfs: Endpoint, fd: i32) -> i32 {
    vfs_request(vfs, VFS_CLOSE, fd, 0, 0)
}

/// Report the first failing probe by name, on fd 2.
///
/// Hand-assembled into a stack buffer: the battery has no formatting runtime (no
/// `server-rt`, so no `diag_fmt`), and the buffer's address is what VFS grants on
/// to the driver — legal because the battery stays blocked in the SENDREC for
/// the whole copy, so the frame outlives every use of it.
#[cfg_attr(test, allow(dead_code))]
fn report_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs battery: vfs.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Report the exec-ABI verdict the rotation's first `worker` carried out
/// (slice 5.5).
///
/// `worker` reads its own `sp` and checks the SysV initial stack `SYS_EXEC` built
/// — `argc`/`argv`/`envp`/auxv — then exits with [`EXEC_STACK_PROBE_PASS`] or
/// the number of the first failing check. That verdict leaves the process as
/// its exit status, and the battery prints it — for the first `worker` only.
/// [`rotation`] checks every `worker`'s status, the first one's too, and
/// reports a wrong one as `rotation FAIL`; so a first `worker` that failed
/// its check is named twice, here by what it found and there by its round.
/// The kernel's own `[exec]` trace says only that the kernel *thinks* it
/// wrote a frame; this line is the EL0 half of the proof.
///
/// `status` is the word PM hands back ([`decode`]): for an exit, the code in
/// bits 8..16; for a death, the signal in the low seven.
///
/// Success is a **positive sentinel**, not 0, so that a worker which exits
/// without having checked anything cannot read as a pass: exit 0 is `exec
/// stack FAIL no-verdict`. A worker that *faulted* on a malformed frame —
/// which VM turns into a SIGSEGV, not the unhandled EL0 abort the forbidden
/// list watches for — is reaped with the signal in its status and gets its
/// own spelling, `exec stack FAIL killed sig=11`. (Until pre-Phase-7 chunk 8
/// PM left 0 in a killed child's status, and `no-verdict` covered both.)
///
/// A first `worker` that never ran — its `PM_EXEC` was refused, so the forked
/// copy of the battery exited with [`EXEC_REFUSED`] — is `no-exec`, not a
/// `code=69` that would read as `worker`'s 69th check failing. That one
/// failure prints **three** forbidden lines: the child's own `rotation FAIL
/// round=<r> exec rc=-<N>`, this `exec stack FAIL no-exec`, and the parent's
/// `rotation FAIL round=<r> pid=<p> status=0x4500` (a refused exec of any
/// other rotation child prints the first and the last). The lines here:
/// `exec stack ok`, or `exec stack FAIL no-verdict` / `no-exec` / `code=<N>` /
/// `killed sig=<n>` / `status=0x<hex>` ([`exec_stack_line`]).
#[cfg_attr(test, allow(dead_code))]
fn report_exec_stack(vfs: Endpoint, status: i32) {
    let mut line = [0u8; 64];
    let n = exec_stack_line(&mut line, status);
    // The pass on fd 1; a failure on fd 2, like the battery's other failure
    // reports and worker's own — it keeps that descriptor exercised on the
    // path that matters.
    let fd = if exec_stack_passed(status) {
        STDOUT
    } else {
        STDERR
    };
    let _ = vfs_write(vfs, fd, &line[..n]);
}

/// Whether `status` is exactly a normal exit with `worker`'s pass sentinel.
fn exec_stack_passed(status: i32) -> bool {
    matches!(decode(status), WaitStatus::Exited(EXEC_STACK_PROBE_PASS))
}

/// Write [`report_exec_stack`]'s line for `status`, with its newline, to the
/// front of `line`, and return the length. After `exec stack FAIL `:
/// `no-verdict` for exit 0, `no-exec` for [`EXEC_REFUSED`], `code=<N>` for
/// any other exit code, `killed sig=<n>` for a death by signal, and
/// `status=0x<hex>` for a status that is neither an exit nor a death.
fn exec_stack_line(line: &mut [u8], status: i32) -> usize {
    if exec_stack_passed(status) {
        return append(line, 0, b"minix.rs battery: exec stack ok\n");
    }
    let mut n = append(line, 0, b"minix.rs battery: exec stack FAIL ");
    match decode(status) {
        WaitStatus::Exited(0) => n = append(line, n, b"no-verdict"),
        WaitStatus::Exited(EXEC_REFUSED) => n = append(line, n, b"no-exec"),
        WaitStatus::Exited(code) => {
            n = append(line, n, b"code=");
            n = append_dec(line, n, u64::from(code.unsigned_abs()));
        }
        WaitStatus::Signaled(sig) => n = append_killed(line, n, sig),
        WaitStatus::Other => {
            n = append(line, n, b"status=0x");
            n = append_hex(line, n, status as u32);
        }
    }
    append(line, n, b"\n")
}

/// Append `src` to `line[..n]`, dropping any overflow, and return the new length.
///
/// The base of the battery's string formatting: no allocator, no `core::fmt`,
/// and a truncating append rather than a fallible one, because a report that
/// does not quite fit is still worth printing.
#[cfg_attr(test, allow(dead_code))]
fn append(line: &mut [u8], mut n: usize, src: &[u8]) -> usize {
    for &b in src {
        if n < line.len() {
            line[n] = b;
            n += 1;
        }
    }
    n
}

/// Append `v` in decimal to `line[..n]`, and return the new length.
///
/// The reason a `FAIL` line can name an offset at all. 20 digits covers every `u64`, so nothing here can
/// truncate a number into a different one — [`append`] drops the overflow if the
/// destination is full, which is the same trade every report line already makes.
#[cfg_attr(test, allow(dead_code))]
fn append_dec(line: &mut [u8], n: usize, mut v: u64) -> usize {
    let mut digits = [0u8; 20];
    let mut d = 0;
    loop {
        digits[d] = b'0' + (v % 10) as u8;
        v /= 10;
        d += 1;
        if v == 0 || d == digits.len() {
            break;
        }
    }
    digits[..d].reverse();
    append(line, n, &digits[..d])
}

/// Append `b` as two lowercase hex digits to `line[..n]`, and return the new
/// length. For a byte that may not be printable — what arrived on the console.
#[cfg_attr(test, allow(dead_code))]
fn append_hex2(line: &mut [u8], n: usize, b: u8) -> usize {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let pair = [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 0xf)]];
    append(line, n, &pair)
}

/// Append `v` in lowercase hex, without leading zeros, to `line[..n]`, and
/// return the new length. For an exit status, printed whole.
fn append_hex(line: &mut [u8], n: usize, mut v: u32) -> usize {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut digits = [0u8; 8];
    let mut d = 0;
    loop {
        digits[d] = DIGITS[(v & 0xf) as usize];
        v >>= 4;
        d += 1;
        if v == 0 || d == digits.len() {
            break;
        }
    }
    digits[..d].reverse();
    append(line, n, &digits[..d])
}

/// Read a native-endian `i32` out of a reply payload.
#[cfg_attr(test, allow(dead_code))]
fn rd_i32(m: &Message, off: usize) -> i32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&m.payload[off..off + 4]);
    i32::from_ne_bytes(b)
}

/// `write(fd, buf, buf.len())` through VFS. Returns the byte count written, or a
/// negative errno.
#[cfg_attr(test, allow(dead_code))]
fn vfs_write(vfs: Endpoint, fd: i32, buf: &[u8]) -> i32 {
    vfs_request(
        vfs,
        VFS_WRITE,
        fd,
        buf.as_ptr() as usize as u64,
        buf.len() as i32,
    )
}

/// Send one request to VFS and return the reply `m_type`.
///
/// The buffer travels as a **raw address in the battery's own address space**, not
/// as a grant: the battery is an ordinary user process with no grant table and no
/// privilege to issue one. VFS is what turns this address into a magic grant naming
/// the battery as the owner — and it takes that owner from the kernel-stamped `m_source`, never from
/// anything in this payload, which is why there is no field here for it.
///
/// `m_type` is a parameter rather than a constant so the unknown-request probe can
/// reuse the exact same wire format and vary only the number.
#[cfg_attr(test, allow(dead_code))]
fn vfs_request(vfs: Endpoint, m_type: i32, fd: i32, buf: u64, len: i32) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type,
        payload: [0u8; 96],
    };
    m.payload[VFS_FD_OFF..VFS_FD_OFF + 4].copy_from_slice(&fd.to_ne_bytes());
    m.payload[VFS_LEN_OFF..VFS_LEN_OFF + 4].copy_from_slice(&len.to_ne_bytes());
    m.payload[VFS_BUF_OFF..VFS_BUF_OFF + 8].copy_from_slice(&buf.to_ne_bytes());

    let trap_rc = ipc_sendrec(vfs, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::signal::{SIGKILL, SIGSEGV};

    /// The feeder's source, read at compile time. A host test can do this; the
    /// bare-metal build never sees the line.
    const FEEDER: &str = include_str!("../../../tools/feed-console.sh");

    /// The dumper's source, likewise: `tools/screendump.sh` types at the
    /// keyboard (slice 6.8) and holds its own copies of what it types and of
    /// the lines it waits for.
    const DUMPER: &str = include_str!("../../../tools/screendump.sh");

    /// The common forbidden markers, for the two lines a proof child prints
    /// when its read is wrong.
    const FORBIDDEN: &str = include_str!("../../../tests/qemu-boot.forbidden");

    /// The value of the feeder's one `<name>='...'` assignment — e.g.
    /// `PROBE='minix.rs stdin\n'` — as the feeder's `printf '%b'` reads it.
    fn feeder_bytes(name: &str) -> Vec<u8> {
        script_bytes(FEEDER, "feed-console.sh", name)
    }

    /// The same for the dumper, which reads its typed text through `%b` too.
    fn dumper_bytes(name: &str) -> Vec<u8> {
        script_bytes(DUMPER, "screendump.sh", name)
    }

    /// The value of `script`'s one `<name>='...'` assignment, as `printf
    /// '%b'` reads it: `\n` is a newline and any other backslash is refused,
    /// so an escape this decoder does not know cannot pass as a match.
    fn script_bytes(script: &str, file: &str, name: &str) -> Vec<u8> {
        let prefix = format!("{name}='");
        let mut lines = script.lines().filter(|l| l.starts_with(&prefix));
        let line = lines
            .next()
            .unwrap_or_else(|| panic!("{file} has no {name}='...' line"));
        assert!(
            lines.next().is_none(),
            "{file} assigns {name} more than once"
        );
        let value = line[prefix.len()..]
            .strip_suffix('\'')
            .unwrap_or_else(|| panic!("the {name} line does not end at its closing quote"));

        let mut out = Vec::new();
        let mut bytes = value.bytes();
        while let Some(b) = bytes.next() {
            if b != b'\\' {
                out.push(b);
                continue;
            }
            assert_eq!(bytes.next(), Some(b'n'), "an escape other than \\n");
            out.push(b'\n');
        }
        out
    }

    #[test]
    fn the_feeder_sends_the_probe() {
        assert_eq!(feeder_bytes("PROBE"), CONSOLE_PROBE);
        // And it sends them through `%b`, the reading the decoder above models.
        // Sent in two chunks, both through `printf '%b'`, which between them
        // write the whole value.
        assert!(FEEDER.contains("printf '%b' \"${PROBE:0:SPLIT}\""));
        assert!(FEEDER.contains("printf '%b' \"${PROBE:SPLIT}\""));
    }

    #[test]
    fn the_feeder_and_the_battery_agree_on_hvc0() {
        // The line the feeder waits for on the host side of the second
        // console is the line the child writes there. (The script drops the
        // final newline to make its `grep -F` pattern; that it is final, and
        // the only one, is what makes the pattern the whole line.)
        assert_eq!(feeder_bytes("HVC0_OUT"), HVC0_OUT);
        assert_eq!(
            HVC0_OUT.iter().position(|&b| b == b'\n'),
            Some(HVC0_OUT.len() - 1)
        );
        assert!(FEEDER.contains("HVC0_LINE=${HVC0_OUT%\\\\n}\n"));

        // What it then writes there is what the child compares against, sent
        // in two chunks through `%b` on descriptor 4 — the FIFO, never stdout,
        // which is the serial console's.
        assert_eq!(feeder_bytes("HVC0_IN"), HVC0_IN);
        assert!(FEEDER.contains("printf '%b' \"${HVC0_IN:0:SPLIT}\" >&4"));
        assert!(FEEDER.contains("printf '%b' \"${HVC0_IN:SPLIT}\" >&4"));

        // And the serial-log line it waits for before feeding the serial
        // console is the child's verdict up to the count, so the count can
        // move with `HVC0_IN` and the script need not.
        let ok = feeder_bytes("HVC0_OK");
        assert!(HVC0_OK_LINE.starts_with(&ok));
        assert_eq!(&HVC0_OK_LINE[ok.len()..], b" n=17\n");
    }

    #[test]
    fn the_dumper_and_the_battery_agree_on_the_keyboard() {
        // What the dumper types is what the child compares against, and it
        // reaches `minixrs-fbcheck type` through `printf -v … '%b'` — the
        // reading the decoder models, and the one form that keeps the final
        // newline (a `$(…)` would strip it, and with it the Enter key).
        assert_eq!(dumper_bytes("KBD_PROBE"), KBD_PROBE);
        assert!(DUMPER.contains("printf -v KBD_TEXT '%b' \"$KBD_PROBE\"\n"));
        assert!(DUMPER.contains("\"$SOCK\" \"$KBD_TEXT\""));

        // The row it then asks the screen for is that text less the `\\n`
        // escape: one row, which the probe's only newline — its last byte —
        // ends.
        assert!(DUMPER.contains("KBD_ROW=${KBD_PROBE%\\\\n}\n"));
        assert_eq!(
            KBD_PROBE.iter().position(|&b| b == b'\n'),
            Some(KBD_PROBE.len() - 1)
        );

        // The three log lines it waits for are the battery's, each up to
        // where the script's copy stops: the serial verdict and the
        // keyboard's less their counts, and the line that says only the
        // `read(0)` child is left, whole.
        let gate = dumper_bytes("GATE");
        assert!(STDIN_OK_LINE.starts_with(&gate));
        assert_eq!(&STDIN_OK_LINE[gate.len()..], b" n=15\n");

        let ok = dumper_bytes("KBD_OK");
        assert!(KBD_OK_LINE.starts_with(&ok));
        assert_eq!(&KBD_OK_LINE[ok.len()..], b" n=14\n");

        let parked = dumper_bytes("PARKED");
        assert!(KBD_WAIT_LINE.starts_with(&parked));
        assert_eq!(&KBD_WAIT_LINE[parked.len()..], b"\n");
        // Neither gate line can be taken for the other, nor for the verdict
        // that follows the typing.
        assert!(!parked.starts_with(&ok) && !ok.starts_with(&parked));

        // And the failure it gives up on at once is the keyboard's `FAIL`
        // line as far as its count — the line itself, as the child would
        // print it, not a copy of its text kept here. The read is the one a
        // keymap blind to Shift gives: the right count, `m` for `M`, `1` for
        // `!`, and nothing after `first=`.
        let mut blind = ProbeRead {
            buf: [0u8; STDIN_BUF_LEN],
            got: KBD_PROBE.len(),
            stop: None,
        };
        blind.buf[..KBD_PROBE.len()].copy_from_slice(b"minix.rs kbd1\n");
        assert!(!blind.is(KBD_PROBE));
        let mut line = [0u8; 64];
        let n = probe_fail_line(&mut line, KBD_MARKER, &blind);
        let fail = dumper_bytes("KBD_FAIL");
        assert!(line[..n].starts_with(&fail));
        assert_eq!(&line[fail.len()..n], b" n=14 first=6d\n");

        // `tests/qemu-boot.forbidden` forbids that line by an unprefixed
        // `kbd FAIL`, which is in the script's copy and so in the line.
        assert!(FORBIDDEN.lines().any(|l| l == "kbd FAIL"));
        assert!(fail.ends_with(b"kbd FAIL"));
    }

    /// The tails of a proof child's `FAIL` line, as [`stdin_probe_child`]
    /// lists them, and the serial read's word.
    #[test]
    fn a_probe_fail_line_has_its_tail() {
        let line_for = |got: usize, stop: Option<i32>| {
            let mut r = ProbeRead {
                buf: [0u8; STDIN_BUF_LEN],
                got,
                stop,
            };
            r.buf[0] = b'x';
            let mut line = [0u8; 64];
            let n = probe_fail_line(&mut line, STDIN_MARKER, &r);
            line[..n].to_vec()
        };
        assert_eq!(
            line_for(15, None),
            b"minix.rs battery: stdin FAIL n=15 first=78\n"
        );
        assert_eq!(
            line_for(0, Some(-5)),
            b"minix.rs battery: stdin FAIL n=0 first=none rc=-5\n"
        );
        assert_eq!(
            line_for(3, Some(0)),
            b"minix.rs battery: stdin FAIL n=3 first=78 eof\n"
        );
        assert_eq!(
            line_for(3, Some(40)),
            b"minix.rs battery: stdin FAIL n=3 first=78 over\n"
        );
        assert!(FORBIDDEN.lines().any(|l| l == "stdin FAIL"));
    }

    #[test]
    fn a_round_counts_its_own_children_and_no_others() {
        let mut proofs = ProofChildren { stdin: 7, hvc0: 8 };
        let mut round = Round {
            pids: [11, 12, 0, 14, 15],
        };
        // Slot 2's fork was refused: four to reap, not five.
        assert_eq!(round.live(), 4);
        // A proof child reaped in between is the proofs', not the round's.
        assert_eq!(round.take(8), None);
        assert_eq!(proofs.take(8), Some(HVC0_MARKER));
        assert_eq!(round.live(), 4);
        // Reaped once, and only once.
        assert_eq!(proofs.take(8), None);
        assert_eq!(round.take(12), Some(1));
        assert_eq!(round.take(12), None);
        assert_eq!(round.live(), 3);
        // Pid 0 is "no child", in a slot or on the books: never a match.
        assert_eq!(round.take(0), None);
        assert_eq!(proofs.take(0), None);
        assert_eq!(round.take(11), Some(0));
        assert_eq!(round.take(14), Some(3));
        assert_eq!(round.take(15), Some(4));
        assert_eq!(round.live(), 0);
    }

    #[test]
    fn the_first_worker_gets_its_verdict_once_whoever_reaps_it() {
        let mut probe = ExecStackProbe {
            pid: 0,
            reported: false,
        };
        // Nothing forked yet: no pid is the probe's, pid 0 least of all.
        assert!(!probe.take(0));
        assert!(!probe.take(23));
        // The first worker sticks; a later round's does not replace it.
        probe.offer(23);
        probe.offer(28);
        assert!(!probe.take(28));
        // The verdict is given once.
        assert!(probe.take(23));
        assert!(!probe.take(23));
    }

    /// The reap loop's decision ([`classify`]): the case review found unpinned
    /// is the first `worker` coming back to a round that is not its own.
    #[test]
    fn a_reaped_pid_is_a_proof_child_the_rounds_own_or_a_stray() {
        let mut proofs = ProofChildren {
            stdin: 21,
            hvc0: 22,
        };
        let mut probe = ExecStackProbe {
            pid: 0,
            reported: false,
        };
        // Round 1 forked the first worker, pid 23, and was abandoned before
        // it reaped it. Round 2's books do not hold 23.
        probe.offer(23);
        let mut round2 = Round {
            pids: [28, 29, 30, 31, 32],
        };

        // A proof child is the proofs', and leaves the round alone.
        assert_eq!(
            classify(22, &mut proofs, &mut probe, &mut round2),
            Reaped::Proof(HVC0_MARKER)
        );
        assert_eq!(round2.live(), 5);

        // One of the round's own that is not the probe: round 2's worker is
        // a `worker` too, and the verdict is not its to give.
        assert_eq!(
            classify(28, &mut proofs, &mut probe, &mut round2),
            Reaped::Own {
                slot: 0,
                is_probe: false
            }
        );
        assert_eq!(round2.live(), 4);

        // The probe's pid, on no books of this round: a stray, **and the
        // verdict is still given** — asking the round first loses it.
        assert_eq!(
            classify(23, &mut proofs, &mut probe, &mut round2),
            Reaped::Stray { is_probe: true }
        );
        // Given once: the same pid again is a plain stray.
        assert_eq!(
            classify(23, &mut proofs, &mut probe, &mut round2),
            Reaped::Stray { is_probe: false }
        );
        // A stray that was never the probe, and a proof child reaped twice.
        assert_eq!(
            classify(24, &mut proofs, &mut probe, &mut round2),
            Reaped::Stray { is_probe: false }
        );
        assert_eq!(
            classify(22, &mut proofs, &mut probe, &mut round2),
            Reaped::Stray { is_probe: false }
        );
        // None of that touched the round's remaining four.
        assert_eq!(round2.live(), 4);

        // The ordinary boot: the probe is the round's own slot 0.
        let mut probe = ExecStackProbe {
            pid: 0,
            reported: false,
        };
        probe.offer(23);
        let mut round1 = Round {
            pids: [23, 24, 25, 26, 27],
        };
        assert_eq!(
            classify(23, &mut proofs, &mut probe, &mut round1),
            Reaped::Own {
                slot: 0,
                is_probe: true
            }
        );
        assert_eq!(
            classify(26, &mut proofs, &mut probe, &mut round1),
            Reaped::Own {
                slot: 3,
                is_probe: false
            }
        );
        assert_eq!(
            classify(27, &mut proofs, &mut probe, &mut round1),
            Reaped::Own {
                slot: 4,
                is_probe: false
            }
        );
    }

    /// [`end_status`]: `BATTERY_PASS` says every child was reaped, which an
    /// abandoned round makes untrue.
    #[test]
    fn an_abandoned_round_is_never_a_battery_pass() {
        assert_eq!(end_status(false), BATTERY_PASS);
        assert_eq!(end_status(true), ENDED_EARLY);
        assert_ne!(end_status(true), BATTERY_PASS);
    }

    #[test]
    fn an_abandoned_round_silences_kbd_wait() {
        let proofs = ProofChildren { stdin: 7, hvc0: 0 };
        assert!(proofs.only_stdin_left());
        assert!(may_say_kbd_wait(&proofs, false));
        // A rotation child may still be alive and printing.
        assert!(!may_say_kbd_wait(&proofs, true));
        // And never with the hvc0 child still out, abandoned or not.
        let proofs = ProofChildren { stdin: 7, hvc0: 8 };
        assert!(!may_say_kbd_wait(&proofs, false));
        assert!(!may_say_kbd_wait(&proofs, true));
    }

    #[test]
    fn the_exec_stack_lines() {
        let line_for = |status: i32| {
            let mut line = [0u8; 64];
            let n = exec_stack_line(&mut line, status);
            line[..n].to_vec()
        };
        let pass = wexit(EXEC_STACK_PROBE_PASS);
        assert!(exec_stack_passed(pass));
        assert_eq!(line_for(pass), b"minix.rs battery: exec stack ok\n");
        // 0: exited without a verdict.
        assert!(!exec_stack_passed(0));
        assert_eq!(
            line_for(0),
            b"minix.rs battery: exec stack FAIL no-verdict\n"
        );
        // Killed before it could give one: the signal, not `no-verdict`.
        assert!(!exec_stack_passed(SIGSEGV));
        assert_eq!(
            line_for(SIGSEGV),
            b"minix.rs battery: exec stack FAIL killed sig=11\n"
        );
        // The sentinel beside anything else is not a pass, and is no exit.
        assert!(!exec_stack_passed(pass | 1));
        assert_eq!(
            line_for(pass | 1),
            b"minix.rs battery: exec stack FAIL status=0x5a01\n"
        );
        // The worker never ran: not `code=69`.
        assert_eq!(
            line_for(wexit(EXEC_REFUSED)),
            b"minix.rs battery: exec stack FAIL no-exec\n"
        );
        // A check that failed, by its number.
        assert_eq!(
            line_for(wexit(7)),
            b"minix.rs battery: exec stack FAIL code=7\n"
        );
    }

    #[test]
    fn kbd_wait_is_for_the_stdin_child_alone() {
        let mut proofs = ProofChildren { stdin: 7, hvc0: 8 };
        assert!(!proofs.only_stdin_left() && !proofs.none_left());
        assert_eq!(proofs.take(8), Some(HVC0_MARKER));
        assert!(proofs.only_stdin_left() && !proofs.none_left());
        assert_eq!(proofs.take(7), Some(STDIN_MARKER));
        assert!(!proofs.only_stdin_left() && proofs.none_left());

        // The other order: the hvc0 child left last is not a keyboard wait.
        let mut proofs = ProofChildren { stdin: 7, hvc0: 8 };
        assert_eq!(proofs.take(7), Some(STDIN_MARKER));
        assert!(!proofs.only_stdin_left() && !proofs.none_left());
    }

    #[test]
    fn each_program_has_its_own_exit_status() {
        let pass = wexit(EXEC_STACK_PROBE_PASS);
        let [worker, hello, bigprog, fileio, args] = &ROTATION;
        assert_eq!(worker.path, "worker");
        assert_eq!(hello.path, ROOTFS_HELLO_PATH);
        assert_eq!(bigprog.path, "bigprog");
        assert_eq!(fileio.path, ROOTFS_FILEIO_PATH);
        assert_eq!(args.path, ROOTFS_ARGS_PATH);

        // `worker`: its sentinel, and never 0.
        assert!(exit_is_expected(worker, pass));
        assert!(!exit_is_expected(worker, 0));
        // The C programs: 0, or `worker`'s when `worker` was packed for them.
        for c in [hello, fileio, args] {
            assert!(exit_is_expected(c, 0));
            assert!(exit_is_expected(c, pass));
            assert!(!exit_is_expected(c, wexit(1)));
        }
        // `bigprog` is never a stand-in.
        assert!(exit_is_expected(bigprog, 0));
        assert!(!exit_is_expected(bigprog, pass));
        // Nobody is expected to be refused its exec, and a status with
        // anything in its low byte is not a normal exit — a death by signal
        // above all, for the four that exit 0 as much as for `worker`.
        for t in &ROTATION {
            assert!(!exit_is_expected(t, wexit(EXEC_REFUSED)));
            assert!(!exit_is_expected(t, wexit(t.exit) | 1));
            assert!(!exit_is_expected(t, EXEC_STACK_PROBE_PASS));
            assert!(!exit_is_expected(t, SIGSEGV));
            assert!(!exit_is_expected(t, SIGKILL));
        }
    }

    #[test]
    fn the_rotation_lines() {
        let mut ok = [0u8; ROTATION_OK_LEN];
        let n = rotation_ok_line(&mut ok, ROTATION_ROUNDS, ROTATION_CHILDREN);
        assert_eq!(&ok[..n], b"minix.rs battery: rotation ok rounds=3 n=15\n");
        // The longest it can be fills the buffer exactly and is whole.
        let n = rotation_ok_line(&mut ok, usize::MAX, usize::MAX);
        assert_eq!(n, ROTATION_OK_LEN);
        assert_eq!(
            &ok[..n],
            format!(
                "minix.rs battery: rotation ok rounds={} n={}\n",
                usize::MAX,
                usize::MAX
            )
            .as_bytes()
        );

        let mut line = [0u8; ROTATION_FAIL_LEN];

        let n = rotation_fail_line(&mut line, 2, 9, 0);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: rotation FAIL round=2 pid=9 status=0x0\n"
        );
        let n = rotation_fail_line(&mut line, 3, 41, wexit(EXEC_REFUSED));
        assert_eq!(
            &line[..n],
            b"minix.rs battery: rotation FAIL round=3 pid=41 status=0x4500\n"
        );
        // The longest it can be still ends in its newline.
        let n = rotation_fail_line(&mut line, usize::MAX, i32::MIN, -1);
        assert_eq!(line[n - 1], b'\n');
        assert!(line[..n].ends_with(b" status=0xffffffff\n"));

        // A death is named as one, by its signal, and not as `status=0xb`.
        let n = rotation_fail_line(&mut line, 1, 24, SIGSEGV);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: rotation FAIL round=1 pid=24 killed sig=11\n"
        );
        let n = rotation_fail_line(&mut line, usize::MAX, i32::MIN, 0x7f);
        assert_eq!(line[n - 1], b'\n');
        assert!(line[..n].ends_with(b" killed sig=127\n"));
        // Both spellings are the one forbidden family.
        assert!(
            FORBIDDEN
                .lines()
                .any(|l| l == "minix.rs battery: rotation FAIL")
        );
    }

    /// [`spawn_proof`]'s target, the statuses it accepts and its lines.
    #[test]
    fn the_spawn_step_and_its_lines() {
        use minixrs_kernel_shared::signal::SIGTERM;
        // An absolute path off the root filesystem, and not a rotation entry:
        // the rotation's fork slots are named by boot markers (spec R9).
        assert_eq!(SPAWN.path, ROOTFS_SPAWN_PATH);
        assert!(SPAWN.path.starts_with('/'));
        assert!(ROTATION.iter().all(|t| t.path != SPAWN.path));
        // 0, or `worker`'s code when `worker` was packed in its place.
        assert!(exit_is_expected(&SPAWN, 0));
        assert!(exit_is_expected(&SPAWN, wexit(EXEC_STACK_PROBE_PASS)));
        // Not the code of any of its failed steps, not a refused exec, and
        // not a death -- a status of 0 in the exit byte with a signal under it.
        for code in [1, 10, 11, 12, 13, 14, 15, 16, EXEC_REFUSED] {
            assert!(!exit_is_expected(&SPAWN, wexit(code)), "exit {code}");
        }
        assert!(!exit_is_expected(&SPAWN, SIGTERM));
        assert!(!exit_is_expected(&SPAWN, SIGSEGV));

        assert_eq!(SPAWN_OK_LINE, b"minix.rs battery: spawn ok\n");
        let mut line = [0u8; SPAWN_FAIL_LEN];
        // `spawn`'s first fork failing: its EXIT_FORK_A.
        let n = spawn_fail_line(&mut line, wexit(10));
        assert_eq!(&line[..n], b"minix.rs battery: spawn FAIL status=0xa00\n");
        let n = spawn_fail_line(&mut line, wexit(EXEC_REFUSED));
        assert_eq!(&line[..n], b"minix.rs battery: spawn FAIL status=0x4500\n");
        let n = spawn_fail_line(&mut line, SIGSEGV);
        assert_eq!(&line[..n], b"minix.rs battery: spawn FAIL killed sig=11\n");
        // The longest of each spelling fits and ends in its newline.
        let n = spawn_fail_line(&mut line, -1);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: spawn FAIL status=0xffffffff\n"
        );
        let n = spawn_fail_line(&mut line, 0x7f);
        assert_eq!(&line[..n], b"minix.rs battery: spawn FAIL killed sig=127\n");
        let n = spawn_wrong_pid_line(&mut line, i32::MIN);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: spawn FAIL wait pid=2147483648\n"
        );
        // One forbidden family covers every spelling, `report_rc`'s too.
        assert!(
            FORBIDDEN
                .lines()
                .any(|l| l == "minix.rs battery: spawn FAIL")
        );
    }

    /// The common expected markers, for the lines whose numbers are formatted
    /// here and asserted whole there.
    const EXPECTED: &str = include_str!("../../../tests/qemu-boot.expected");

    /// `fd.cloexec`'s argument block is `fds check +<kept> -<gone> -<gone>`:
    /// five strings, each with its NUL, in `fds`'s order, and it fits.
    #[test]
    fn the_cloexec_block_is_what_fds_check_reads() {
        let mut block = [0xffu8; FDS_BLOCK_LEN];
        let n = fds_check_block(&mut block, 3, [4, 5]);
        assert_eq!(&block[..n], b"fds\0check\0+3\0-4\0-5\0");
        let nuls = block[..n].iter().filter(|b| **b == 0).count();
        assert_eq!(nuls, FDS_CHECK_ARGC as usize);

        // The widest descriptors there could be still fit the block.
        let n = fds_check_block(&mut block, i32::MAX, [i32::MAX, i32::MAX]);
        assert!(n <= FDS_BLOCK_LEN);
        assert_eq!(block[n - 1], 0);
        assert_eq!(FDS.path, ROOTFS_FDS_PATH);
    }

    /// The descriptor probes' lines (slice 7.1): each pass line is the marker
    /// file's, character for character, with its number formatted from the
    /// constant it counts; each `FAIL` spelling is covered by a forbidden
    /// family; and the longest line fits.
    #[test]
    fn the_descriptor_probes_lines_are_the_marker_files() {
        let mut line = [0u8; FD_LINE_LEN];
        let expected = |text: &[u8]| {
            let text = core::str::from_utf8(text).unwrap();
            let text = text.strip_suffix('\n').expect("a line ends in a newline");
            EXPECTED.lines().any(|l| l == text)
        };

        let off = FD_INHERIT_TEXT.len() as u64;
        let n = fd_ok_line(&mut line, b"fd.inherit", Some((b"off", off)));
        assert_eq!(&line[..n], b"minix.rs battery: fd.inherit ok off=5\n");
        assert!(expected(&line[..n]));

        let probes = (FD_DENY_FULL_PROBES + FD_DENY_HOLE_PROBES) as u64;
        let n = fd_ok_line(&mut line, b"fd.deny", Some((b"n", probes)));
        assert_eq!(&line[..n], b"minix.rs battery: fd.deny ok n=20\n");
        assert!(expected(&line[..n]));

        for marker in [&b"fd.dup"[..], b"fd.mode", b"fd.cloexec", b"vfs.pm", b"fds"] {
            let n = fd_ok_line(&mut line, marker, None);
            assert!(expected(&line[..n]), "{:?}", core::str::from_utf8(marker));
        }

        // What a C library with no `dup` earns `fds`, and the judge's three
        // verdicts as `fd.cloexec` prints them.
        let n = fd_fail_line(&mut line, b"fds", (b"exit", FdWhy::Status(wexit(2))));
        assert_eq!(
            &line[..n],
            b"minix.rs battery: fds FAIL exit status=0x200\n"
        );
        let n = fd_fail_line(
            &mut line,
            b"fd.cloexec",
            (b"judge", FdWhy::Status(wexit(102))),
        );
        assert_eq!(
            &line[..n],
            b"minix.rs battery: fd.cloexec FAIL judge status=0x6600\n"
        );

        let n = fd_fail_line(&mut line, b"fd.inherit", (b"lseek", FdWhy::Got(0)));
        assert_eq!(
            &line[..n],
            b"minix.rs battery: fd.inherit FAIL lseek got=0\n"
        );
        let n = fd_fail_line(&mut line, b"fd.inherit", (b"lseek", FdWhy::Rc(EBADF)));
        assert_eq!(
            &line[..n],
            b"minix.rs battery: fd.inherit FAIL lseek rc=-9\n"
        );
        let n = fd_fail_line(
            &mut line,
            b"fd.inherit",
            (b"child", FdWhy::Status(wexit(FD_CHILD_FAIL))),
        );
        assert_eq!(
            &line[..n],
            b"minix.rs battery: fd.inherit FAIL child status=0x4a00\n"
        );
        let n = fd_fail_line(&mut line, b"fd.dup", (b"dup", FdWhy::Rc(7)));
        assert_eq!(&line[..n], b"minix.rs battery: fd.dup FAIL dup rc=7\n");
        let n = fd_fail_line(&mut line, b"fd.deny", (b"fill-limit", FdWhy::Bare));
        assert_eq!(&line[..n], b"minix.rs battery: fd.deny FAIL fill-limit\n");
        // The longest: the longest marker and step name, and twenty digits.
        let n = fd_fail_line(
            &mut line,
            b"fd.inherit",
            (b"dupfd-cloexec-full", FdWhy::Got(u64::MAX)),
        );
        assert!(n < FD_LINE_LEN);
        assert_eq!(line[n - 1], b'\n');

        for family in [
            "minix.rs battery: fd.inherit FAIL",
            "minix.rs battery: fd.dup FAIL",
            "minix.rs battery: fd.mode FAIL",
            "minix.rs battery: fd.deny FAIL",
            "minix.rs battery: vfs.pm FAIL",
            "minix.rs battery: fd.cloexec FAIL",
            "minix.rs battery: fds FAIL",
        ] {
            assert!(FORBIDDEN.lines().any(|l| l == family), "{family}");
        }
    }

    /// `minix.rs init: reaped status=0x<hex>` for a child that exited with
    /// `code`, as `userland/init` builds it (its own tests hold the bytes).
    fn init_reaped(code: i32) -> String {
        let mut hex = [0u8; 8];
        let n = append_hex(&mut hex, 0, wexit(code) as u32);
        format!(
            "minix.rs init: reaped status=0x{}",
            core::str::from_utf8(&hex[..n]).unwrap()
        )
    }

    /// The process probes' lines (slice 7.2): each pass line is the marker
    /// file's, character for character, with its number formatted from the
    /// constant it counts; `init`'s two lines for the two orphans are where
    /// the spec puts them, one required and one forbidden; each `FAIL`
    /// spelling is covered by a forbidden family; and the deepest link's
    /// line is nobody's marker.
    #[test]
    fn the_process_probes_lines_are_the_marker_files() {
        let mut line = [0u8; FD_LINE_LEN];
        let expected = |text: &[u8]| {
            let text = core::str::from_utf8(text).unwrap();
            let text = text.strip_suffix('\n').expect("a line ends in a newline");
            EXPECTED.lines().any(|l| l == text)
        };
        let markers = || {
            EXPECTED
                .lines()
                .chain(FORBIDDEN.lines())
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
        };

        let ppid = u64::from(INIT_PID.unsigned_abs());
        let n = fd_ok_line(&mut line, b"orphan", Some((b"ppid", ppid)));
        assert_eq!(&line[..n], b"minix.rs battery: orphan ok ppid=1\n");
        assert!(expected(&line[..n]));

        let n = fd_ok_line(&mut line, b"proc.cap", Some((b"slots", FORK_POOL as u64)));
        assert_eq!(&line[..n], b"minix.rs battery: proc.cap ok slots=44\n");
        assert!(expected(&line[..n]));

        for marker in [&b"orphan.zombie"[..], b"pid.fresh", b"vm.brk"] {
            let n = fd_ok_line(&mut line, marker, None);
            assert!(expected(&line[..n]), "{:?}", core::str::from_utf8(marker));
        }

        // `init`'s half. The orphan's status is required; the zombie's is
        // forbidden, by its own status and not as a family — the stubs-on
        // boot's `init` legitimately prints `reaped status=0xb`, and that
        // boot reads this forbidden file.
        let orphan = init_reaped(ORPHAN_PASS);
        let zombie = init_reaped(ORPHAN_ZOMBIE_EXIT);
        assert_eq!(orphan, "minix.rs init: reaped status=0xa500");
        assert_eq!(zombie, "minix.rs init: reaped status=0xa600");
        assert!(EXPECTED.lines().any(|l| l == orphan));
        assert!(FORBIDDEN.lines().any(|l| l == zombie));
        assert!(!EXPECTED.lines().any(|l| l == zombie));
        let stub_d = "minix.rs init: reaped status=0xb";
        for forbidden in FORBIDDEN.lines().filter(|l| !l.is_empty()) {
            if forbidden.starts_with('#') {
                continue;
            }
            assert!(!orphan.contains(forbidden), "{forbidden}");
            assert!(!stub_d.contains(forbidden), "{forbidden}");
        }

        // The deepest link's line: whole, and no marker's text — it varies
        // with how many proof children are parked.
        for depth in [1, 41, 42, FORK_POOL] {
            for attempt in 1..=CAP_ATTEMPTS {
                let n = cap_top_line(&mut line, depth, attempt);
                let text = core::str::from_utf8(&line[..n]).unwrap();
                assert!(text.starts_with("minix.rs battery: proc.cap top depth="));
                assert!(text.ends_with('\n'));
                for marker in markers() {
                    assert!(!text.contains(marker), "{marker}");
                }
            }
        }
        let n = cap_top_line(&mut line, 42, 1);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: proc.cap top depth=42 attempt=1\n"
        );

        // The `FAIL` spellings that have builders of their own.
        let n = orphan_ppid_fail_line(&mut line, 37);
        assert_eq!(&line[..n], b"minix.rs battery: orphan FAIL ppid=37\n");
        let n = orphan_ppid_fail_line(&mut line, i32::MIN);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: orphan FAIL ppid=-2147483648\n"
        );
        let n = cap_slots_fail_line(&mut line, 43, 1, 41, CAP_ATTEMPTS);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: proc.cap FAIL slots=43 proofs=1 depth=41 attempts=5\n"
        );
        // The widest the figures can be: no depth is past the pool.
        let n = cap_slots_fail_line(&mut line, 1 + 2 + FORK_POOL, 2, FORK_POOL, CAP_ATTEMPTS);
        assert!(n < FD_LINE_LEN);
        assert_eq!(line[n - 1], b'\n');
        let n = cap_link_fail_line(&mut line, b"fork", EINVAL, 12);
        assert_eq!(
            &line[..n],
            b"minix.rs battery: proc.cap FAIL fork rc=-22 depth=12\n"
        );
        let n = cap_link_fail_line(&mut line, b"wait-pid", i32::MAX, usize::MAX);
        assert!(n < FD_LINE_LEN);
        assert_eq!(line[n - 1], b'\n');
        // And the ones that go through the descriptor probes' builder.
        let n = fd_fail_line(
            &mut line,
            b"proc.cap",
            (b"link", FdWhy::Status(wexit(CAP_LINK_FORK))),
        );
        assert_eq!(
            &line[..n],
            b"minix.rs battery: proc.cap FAIL link status=0xf100\n"
        );
        let n = fd_fail_line(&mut line, b"pid.fresh", (b"reused", FdWhy::Got(31)));
        assert_eq!(
            &line[..n],
            b"minix.rs battery: pid.fresh FAIL reused got=31\n"
        );
        let n = fd_fail_line(&mut line, b"vm.brk", (b"brk", FdWhy::Rc(OK)));
        assert_eq!(&line[..n], b"minix.rs battery: vm.brk FAIL brk rc=0\n");
        let n = fd_fail_line(
            &mut line,
            b"orphan.zombie",
            (b"parent", FdWhy::Status(wexit(IDENTITY_CHILD_FAIL))),
        );
        assert_eq!(
            &line[..n],
            b"minix.rs battery: orphan.zombie FAIL parent status=0xab00\n"
        );
        // The longest marker, with the longest step name and twenty digits.
        let n = fd_fail_line(
            &mut line,
            b"orphan.zombie",
            (b"dupfd-cloexec-full", FdWhy::Got(u64::MAX)),
        );
        assert!(n < FD_LINE_LEN);
        assert_eq!(line[n - 1], b'\n');

        for family in [
            "minix.rs battery: orphan FAIL",
            "minix.rs battery: orphan.zombie FAIL",
            "minix.rs battery: pid.fresh FAIL",
            "minix.rs battery: vm.brk FAIL",
            "minix.rs battery: proc.cap FAIL",
        ] {
            assert!(FORBIDDEN.lines().any(|l| l == family), "{family}");
        }
        // Two families, not one: neither orphan line can fire the other's.
        assert!(
            !"minix.rs battery: orphan.zombie FAIL parent"
                .contains("minix.rs battery: orphan FAIL")
        );
    }

    /// The exit codes (slice 7.2's review row): what the `const` assertion
    /// pins, seen from the lines the codes end up in — and the one number it
    /// takes on trust, the highest code of `fds.c` and `spawn.c`, read out of
    /// their sources, with the `argc` the boot gives `args`, which exits with
    /// it. **Every `#define` of those three sources is named here, as an exit
    /// code or as something else** ([`CSource`]); a define that is not named
    /// fails the test, so a renamed or a new one cannot go unread. A code
    /// written as a literal where it is used is not a define and is not
    /// seen. `worker`'s, `hello`'s, `fileio`'s and `bigprog`'s codes are not
    /// read here.
    #[test]
    fn no_two_children_exit_alike() {
        // `init` prints a stray child's status whole. No such line for one
        // code contains another's, in either direction — and none contains
        // the stubs-on boot's `reaped status=0xb`.
        let mut codes: Vec<i32> = EXIT_CODES.to_vec();
        codes.extend((1..=FORK_POOL as i32).map(|depth| CAP_DEPTH_BASE + depth));
        for (i, a) in codes.iter().enumerate() {
            for b in &codes[i + 1..] {
                assert_ne!(a, b);
                let (la, lb) = (init_reaped(*a), init_reaped(*b));
                assert!(!la.contains(&lb) && !lb.contains(&la), "{la} / {lb}");
            }
        }
        for code in &codes[OLD_EXIT_CODES..] {
            let line = init_reaped(*code);
            assert_eq!(line.len(), "minix.rs init: reaped status=0x".len() + 4);
            assert!(!line.contains("minix.rs init: reaped status=0xb"), "{line}");
        }
        // The depth band is `0xc1..=0xec`, and no listed code is in it.
        assert_eq!(CAP_DEPTH_BASE + 1, 0xc1);
        assert_eq!(CAP_DEPTH_BASE + FORK_POOL as i32, 0xec);

        // The C programs' exit codes. **Every `#define` of the three sources
        // is listed below by name, as an exit code or as something else**, so
        // none can drop out of the check: a define the lists do not name
        // fails the test, as does a listed name the source no longer has —
        // which is what a rename is, twice — and an exit code whose value is
        // not a decimal literal.
        let fds = CSource {
            name: "fds.c",
            text: include_str!("../../fds/fds.c"),
            exit_codes: &[
                "STEP_INHERIT",
                "STEP_DUP",
                "STEP_DUP2",
                "STEP_DUP3",
                "STEP_DUPFD",
                "STEP_SETFD",
                "STEP_GETFL",
                "STEP_CLOEXEC",
                "EXIT_OUTPUT",
                "CHECK_USAGE",
                // The base of a computed code, `CHECK_BASE + i`; its top
                // is judged apart, below.
                "CHECK_BASE",
                "CHILD_WRITE_FAILED",
                "CHILD_EXEC_RETURNED",
            ],
            others: &[
                "INHERIT_LEN",
                "HALF",
                "DUPFD_FLOOR",
                "CHECK_ARGC_MAX",
                "LINE_LEN",
            ],
        };
        let spawn = CSource {
            name: "spawn.c",
            text: include_str!("../../spawn/spawn.c"),
            exit_codes: &[
                "CHILD_BAD_PPID",
                "CHILD_EXEC_RETURNED",
                "EXIT_OUTPUT",
                "EXIT_FORK_A",
                "EXIT_WAIT_A",
                "EXIT_FORK_B",
                "EXIT_WNOHANG",
                "EXIT_KILL",
                "EXIT_WAIT_B",
                "EXIT_DENIALS",
            ],
            others: &[
                "PROOF_ARGC",
                "EXEC_ARGS_MAX",
                "BIG_ARG_LEN",
                "DENIAL_PROBES",
                "LINE_LEN",
            ],
        };
        // `args` exits with its `argc`, whatever it is up to
        // `EXIT_ARGC_MAX`: a bound, and no code of its own.
        let args = CSource {
            name: "args/main.c",
            text: include_str!("../../args/main.c"),
            exit_codes: &[],
            others: &["MULTIPLIER", "EXIT_ARGC_MAX"],
        };
        for src in [&fds, &spawn, &args] {
            for code in src.checked_exit_codes() {
                assert!(code <= C_EXIT_CODE_MAX, "{}: {code}", src.name);
            }
        }
        let highest_check = fds.decimal("CHECK_BASE") + fds.decimal("CHECK_ARGC_MAX") - 1;
        assert_eq!(highest_check, C_EXIT_CODE_MAX);

        // `args` is the one program that could end with one of slice 7.2's
        // codes. The boot execs it with no argument (the rotation) and with
        // `spawn`'s `PROOF_ARGC`.
        assert_eq!(args.decimal("EXIT_ARGC_MAX"), 0xff);
        let proof_argc = spawn.decimal("PROOF_ARGC");
        assert!(proof_argc > 1 && proof_argc <= C_EXIT_CODE_MAX);
        assert!(EXIT_CODES[OLD_EXIT_CODES..].iter().all(|c| *c > proof_argc));
    }

    /// A C source `no_two_children_exit_alike` reads, with every `#define`
    /// it holds sorted by hand into the ones that are exit codes and the
    /// ones that are not.
    struct CSource {
        name: &'static str,
        text: &'static str,
        exit_codes: &'static [&'static str],
        others: &'static [&'static str],
    }

    impl CSource {
        /// Every `#define` of the source as `(name, rest of the line)`: the
        /// name ends at a blank or at a macro's `(`.
        fn defines(&self) -> Vec<(&'static str, &'static str)> {
            self.text
                .lines()
                .filter_map(|l| l.trim_start().strip_prefix('#'))
                .filter_map(|l| l.trim_start().strip_prefix("define"))
                .filter(|l| l.starts_with([' ', '\t']))
                .map(|l| {
                    let l = l.trim_start();
                    let end = l
                        .find(|c: char| c.is_whitespace() || c == '(')
                        .unwrap_or(l.len());
                    (&l[..end], l[end..].trim())
                })
                .collect()
        }

        /// The value of the define `name`, which must be a decimal literal.
        fn decimal(&self, name: &str) -> i32 {
            let found: Vec<_> = self
                .defines()
                .into_iter()
                .filter(|(n, _)| *n == name)
                .collect();
            assert_eq!(found.len(), 1, "{}: #define {name}", self.name);
            found[0]
                .1
                .parse()
                .unwrap_or_else(|_| panic!("{}: {name} is not a decimal literal", self.name))
        }

        /// The values of the listed exit codes — once every define of the
        /// source has been found in exactly one of the two lists, and every
        /// listed name in the source.
        fn checked_exit_codes(&self) -> Vec<i32> {
            let defines = self.defines();
            for (name, _) in &defines {
                let listed = self
                    .exit_codes
                    .iter()
                    .chain(self.others)
                    .filter(|l| *l == name)
                    .count();
                assert_eq!(
                    listed, 1,
                    "{}: #define {name} is in {listed} of the test's lists; say whether it is an exit code",
                    self.name
                );
            }
            for listed in self.exit_codes.iter().chain(self.others) {
                assert!(
                    defines.iter().any(|(name, _)| name == listed),
                    "{}: the test lists {listed}, which the source does not define",
                    self.name
                );
            }
            self.exit_codes.iter().map(|n| self.decimal(n)).collect()
        }
    }

    /// `proc.cap`'s arithmetic: the battery, its unreaped proof children and
    /// the chain are the pool, exactly — with two, one or no proof child
    /// parked — and one link more or fewer is named, not passed.
    #[test]
    fn the_pool_is_counted_to_the_slot() {
        assert_eq!(FORK_POOL, 44);
        assert_eq!(
            FORK_POOL,
            NR_SERVED_PROCS - NR_BOOT_PROCS - NR_STUB_PROCS,
            "slots 20..=63"
        );
        // The battery alone and a chain of one is two slots.
        assert_eq!(cap_slots(0, 1), 2);

        for proofs in 0..=2usize {
            // The battery's slot, the proof children's, and the rest.
            let depth = FORK_POOL - 1 - proofs;
            assert_eq!(cap_slots(proofs, depth), FORK_POOL);
            let at = |depth: usize| wexit(CAP_DEPTH_BASE + depth as i32);
            assert_eq!(cap_verdict(proofs, at(depth)), CapVerdict::Full);
            // One short: a leaked slot.
            assert_eq!(
                cap_verdict(proofs, at(depth - 1)),
                CapVerdict::Wrong {
                    slots: FORK_POOL - 1,
                    proofs,
                    depth: depth - 1
                }
            );
            // One over: a count the battery got wrong, or a table one too
            // big. Only reachable inside the band.
            if depth < FORK_POOL {
                assert_eq!(
                    cap_verdict(proofs, at(depth + 1)),
                    CapVerdict::Wrong {
                        slots: FORK_POOL + 1,
                        proofs,
                        depth: depth + 1
                    }
                );
            }
        }
        // The figures a boot prints: 42 deep with the `read(0)` child parked,
        // 41 with the `/dev/hvc0` child parked beside it.
        assert_eq!(cap_verdict(1, wexit(0xc0 + 42)), CapVerdict::Full);
        assert_eq!(cap_verdict(2, wexit(0xc0 + 41)), CapVerdict::Full);
        assert_eq!(
            cap_verdict(1, wexit(0xc0 + 41)),
            CapVerdict::Wrong {
                slots: 43,
                proofs: 1,
                depth: 41
            }
        );

        // What is no depth: the band's two edges, every failure code, an
        // exit with 0, a death, and a status that is neither.
        for code in [
            CAP_DEPTH_BASE,
            CAP_DEPTH_BASE + FORK_POOL as i32 + 1,
            CAP_LINK_FORK,
            CAP_LINK_WAIT,
            CAP_LINK_WRITE,
            CAP_LINK_CHILD,
            CAP_LINK_DEEP,
            IDENTITY_CHILD_FAIL,
            BATTERY_PASS,
            0,
        ] {
            let status = wexit(code);
            assert_eq!(
                cap_verdict(1, status),
                CapVerdict::Link(status),
                "{code:#x}"
            );
        }
        for status in [SIGSEGV, SIGKILL, wexit(CAP_DEPTH_BASE + 42) | SIGKILL] {
            assert_eq!(cap_verdict(1, status), CapVerdict::Link(status));
        }

        // The proof children still on the books are the ones counted.
        let mut proofs = ProofChildren {
            stdin: 21,
            hvc0: 22,
        };
        assert_eq!(proofs.live(), 2);
        assert_eq!(proofs.take(22), Some(HVC0_MARKER));
        assert_eq!(proofs.live(), 1);
        assert_eq!(proofs.take(21), Some(STDIN_MARKER));
        assert_eq!(proofs.live(), 0);
        // One whose fork was refused was never on them.
        assert_eq!(ProofChildren { stdin: 0, hvc0: 9 }.live(), 1);
    }

    /// `proc.cap` counts again only when the count was short of the pool and
    /// attempts are left: a short count on the last attempt, a full pool, a
    /// count over it and a link's failure all stand where they are.
    #[test]
    fn only_a_short_count_is_taken_again() {
        let wrong = |slots: usize| CapVerdict::Wrong {
            slots,
            proofs: 2,
            depth: slots - 3,
        };
        assert_eq!(CAP_ATTEMPTS, 5);
        // Short: again, on every attempt but the last.
        for short in [FORK_POOL - 1, FORK_POOL - 2, 4] {
            for attempt in 1..CAP_ATTEMPTS {
                assert!(cap_retry(&wrong(short), attempt), "{short} at {attempt}");
            }
            assert!(!cap_retry(&wrong(short), CAP_ATTEMPTS));
            // And never past the bound, whatever the caller counts to.
            assert!(!cap_retry(&wrong(short), CAP_ATTEMPTS + 1));
            assert!(!cap_retry(&wrong(short), usize::MAX));
        }
        // The pass, a count over the pool, and a link's failure: at once.
        for attempt in 1..=CAP_ATTEMPTS {
            assert!(!cap_retry(&CapVerdict::Full, attempt));
            assert!(!cap_retry(&wrong(FORK_POOL + 1), attempt));
            assert!(!cap_retry(&wrong(usize::MAX), attempt));
            for code in [CAP_LINK_FORK, CAP_LINK_WAIT, CAP_LINK_DEEP, 0] {
                assert!(!cap_retry(&CapVerdict::Link(wexit(code)), attempt));
            }
            assert!(!cap_retry(&CapVerdict::Link(SIGKILL), attempt));
        }
        // The verdicts a boot gives, end to end: one short with two proof
        // children parked is taken again, and the same chain one deeper is
        // the pass.
        let short = cap_verdict(2, wexit(CAP_DEPTH_BASE + 40));
        assert!(cap_retry(&short, 1));
        let full = cap_verdict(2, wexit(CAP_DEPTH_BASE + 41));
        assert_eq!(full, CapVerdict::Full);
        assert!(!cap_retry(&full, 2));
    }

    /// `pid.fresh` and `vm.brk` judge two answers each; the judging is pure.
    #[test]
    fn the_pid_and_brk_verdicts() {
        let second = wexit(PID_FRESH_SECOND);
        assert_eq!(pid_fresh_verdict(30, 31, ESRCH, second), Ok(()));
        // The pid came back: said first, whatever else is also wrong.
        assert_eq!(
            pid_fresh_verdict(30, 30, OK, second),
            Err((&b"reused"[..], FdWhy::Got(30)))
        );
        assert_eq!(
            pid_fresh_verdict(30, 30, ESRCH, second),
            Err((&b"reused"[..], FdWhy::Got(30)))
        );
        assert_eq!(
            pid_fresh_verdict(30, 31, OK, second),
            Err((&b"kill"[..], FdWhy::Rc(OK)))
        );
        assert_eq!(
            pid_fresh_verdict(30, 31, ESRCH, wexit(PID_FRESH_FIRST)),
            Err((&b"second"[..], FdWhy::Status(wexit(PID_FRESH_FIRST))))
        );

        let brk = 0x10_e000u64;
        assert_eq!(vm_brk_verdict(brk, Err(ENOMEM), Ok(brk)), Ok(()));
        // VM moved the break over the mapping.
        assert_eq!(
            vm_brk_verdict(brk, Ok(0x110_e001), Ok(0x110_e001)),
            Err((&b"brk"[..], FdWhy::Rc(OK)))
        );
        // The wrong refusal.
        assert_eq!(
            vm_brk_verdict(brk, Err(EINVAL), Ok(brk)),
            Err((&b"brk"[..], FdWhy::Rc(EINVAL)))
        );
        // A refusal that was not inert.
        assert_eq!(
            vm_brk_verdict(brk, Err(ENOMEM), Ok(brk + 4096)),
            Err((&b"moved"[..], FdWhy::Got(brk + 4096)))
        );
        assert_eq!(
            vm_brk_verdict(brk, Err(ENOMEM), Err(EINVAL)),
            Err((&b"requery"[..], FdWhy::Rc(EINVAL)))
        );
    }

    /// `orphan`'s hand-over of the grandchild's pid, and the battery's wait
    /// for that process to be gone: four bytes there and back; a short read,
    /// a pid that cannot be a forked process's and the middle process's own
    /// are each refused by name; and of PM's answers to signal 0 only
    /// `ESRCH` is "gone" and only `OK` is "ask again".
    #[test]
    fn the_orphans_pid_is_handed_over_and_its_going_is_seen() {
        let middle = 40;
        for pid in [2, 41, 30_000, i32::MAX] {
            assert_eq!(orphan_pid_read(4, orphan_pid_bytes(pid), middle), Ok(pid));
        }
        // A read that did not move four bytes: what it answered.
        for n in [0, 3, 5, EINVAL] {
            assert_eq!(
                orphan_pid_read(n, orphan_pid_bytes(41), middle),
                Err((&b"pid-read"[..], FdWhy::Rc(n)))
            );
        }
        // Nobody's pid, PM's, `init`'s — `PM_KILL` would answer `ESRCH` or
        // `EPERM` for these whatever the grandchild is doing.
        for pid in [0, INIT_PID, -1, i32::MIN] {
            assert_eq!(
                orphan_pid_read(4, orphan_pid_bytes(pid), middle),
                Err((&b"pid"[..], FdWhy::Got(u64::from(pid.unsigned_abs()))))
            );
        }
        // The middle process's own: reaped by now, so `ESRCH` at once.
        assert_eq!(
            orphan_pid_read(4, orphan_pid_bytes(middle), middle),
            Err((&b"pid"[..], FdWhy::Got(40)))
        );

        assert_eq!(orphan_gone(ESRCH), Gone::Yes);
        assert_eq!(orphan_gone(OK), Gone::NotYet);
        for rc in [EPERM, EINVAL, ECHILD, 1, i32::MIN] {
            assert_eq!(orphan_gone(rc), Gone::Refused(rc));
        }
        // A grandchild still live at the bound.
        let mut line = [0u8; FD_LINE_LEN];
        let n = fd_fail_line(&mut line, b"orphan", (b"gone", FdWhy::Rc(OK)));
        assert_eq!(&line[..n], b"minix.rs battery: orphan FAIL gone rc=0\n");
    }

    /// [`Held`]: an errno is not a descriptor, a descriptor is recorded once,
    /// and forgetting one frees its place.
    #[test]
    fn held_records_descriptors_and_not_errnos() {
        let mut held = Held::new();
        assert_eq!(held.keep(EBADF), EBADF);
        assert_eq!(held.fds, [-1; Held::MAX]);
        assert_eq!(held.keep(3), 3);
        assert_eq!(held.keep(3), 3);
        assert_eq!(held.keep(4), 4);
        assert_eq!(held.fds.iter().filter(|&&fd| fd >= 0).count(), 2);
        held.forget(3);
        assert_eq!(held.fds.iter().filter(|&&fd| fd == 3).count(), 0);
        assert_eq!(held.keep(0), 0, "descriptor 0 is a descriptor");
        assert!(held.fds.contains(&0) && held.fds.contains(&4));
        // More than it has room for: the extra one is handed back all the same.
        for fd in 10..10 + Held::MAX as i32 {
            assert_eq!(held.keep(fd), fd);
        }
        assert_eq!(held.fds.iter().filter(|&&fd| fd >= 0).count(), Held::MAX);
    }

    /// The exit codes of `fd.inherit`'s child are unlike every status the
    /// battery otherwise reads, and the probes' fixed numbers are what their
    /// comments say.
    #[test]
    fn the_descriptor_probes_constants_hold() {
        for other in [0, EXEC_REFUSED, EXEC_STACK_PROBE_PASS, BATTERY_PASS] {
            assert_ne!(FD_CHILD_PASS, other);
            assert_ne!(FD_CHILD_FAIL, other);
        }
        assert_ne!(PROOF_CHILD_PASS, FD_CHILD_PASS);
        assert_eq!(DUP_TARGET_MINUS_ONE, -1, "what dup2(fd, -1) sends");
        // Above the standard three and the probe's own, below the old row's 8.
        assert!((5..8).contains(&FD_DUP_FLOOR));
        // Not a command VFS serves.
        for cmd in [F_DUPFD, F_DUPFD_CLOEXEC, F_GETFL, F_SETFD] {
            assert_ne!(F_SETFL, cmd);
            assert_ne!(FCNTL_UNKNOWN_CMD, cmd);
        }
        assert_eq!(expect_rc(EBADF, EBADF, b"x"), Ok(()));
        assert_eq!(expect_rc(0, EBADF, b"x"), Err((&b"x"[..], FdWhy::Rc(0))));
    }

    /// [`proof_reap`] and the line a killed proof child gets.
    #[test]
    fn a_proof_child_is_reported_killed_or_without_a_verdict() {
        assert_eq!(proof_reap(wexit(PROOF_CHILD_PASS)), ProofReap::Reported);
        assert_eq!(proof_reap(wexit(PROOF_CHILD_FAIL)), ProofReap::Reported);
        assert_eq!(proof_reap(0), ProofReap::NoVerdict);
        assert_eq!(proof_reap(wexit(1)), ProofReap::NoVerdict);
        assert_eq!(proof_reap(SIGSEGV), ProofReap::Killed(SIGSEGV));
        assert_eq!(proof_reap(SIGKILL), ProofReap::Killed(SIGKILL));
        // A sentinel is one only as an exit code: in the low seven bits it is
        // a signal's number, and beside a signal it is nothing.
        assert_eq!(
            proof_reap(PROOF_CHILD_PASS),
            ProofReap::Killed(PROOF_CHILD_PASS)
        );
        assert_eq!(
            proof_reap(wexit(PROOF_CHILD_PASS) | SIGSEGV),
            ProofReap::NoVerdict
        );

        let mut line = [0u8; 64];
        let n = proof_killed_line(&mut line, STDIN_MARKER, SIGSEGV);
        assert_eq!(&line[..n], b"minix.rs battery: stdin FAIL killed sig=11\n");
        let n = proof_killed_line(&mut line, HVC0_MARKER, 0x7f);
        assert_eq!(&line[..n], b"minix.rs battery: hvc0 FAIL killed sig=127\n");
        // Covered by the unprefixed forbidden lines, like `no-verdict`.
        assert!(FORBIDDEN.lines().any(|l| l == "hvc0 FAIL"));
    }

    /// The `ENOSYS` probe's number and its two lines.
    #[test]
    fn the_unassigned_pm_request_and_its_lines() {
        use minixrs_kernel_shared::callnr::{PM_GETPID, PM_KILL};
        // Past every request PM serves, and still inside PM's band.
        assert_eq!(PM_UNASSIGNED, 0x7ff);
        assert_eq!(PM_KILL.max(PM_UNASSIGNED), PM_UNASSIGNED);
        assert_ne!(PM_UNASSIGNED, PM_KILL);
        assert_eq!(PM_GETPID.min(PM_UNASSIGNED), PM_GETPID);
        assert_eq!(PM_UNASSIGNED.min(VFS_RQ_BASE), PM_UNASSIGNED);
        assert_ne!(PM_UNASSIGNED, VFS_RQ_BASE);

        assert_eq!(PM_ENOSYS_OK_LINE, b"minix.rs battery: pm.enosys ok\n");
        let line_for = |answer: Result<i32, i32>| {
            let mut line = [0u8; 64];
            let n = pm_enosys_fail_line(&mut line, answer);
            line[..n].to_vec()
        };
        // PM took the number for a request it serves.
        assert_eq!(line_for(Ok(OK)), b"minix.rs battery: pm.enosys FAIL rc=0\n");
        assert_eq!(
            line_for(Ok(EINVAL)),
            b"minix.rs battery: pm.enosys FAIL rc=-22\n"
        );
        assert_eq!(line_for(Ok(7)), b"minix.rs battery: pm.enosys FAIL rc=7\n");
        // The trap refused the SENDREC.
        assert_eq!(
            line_for(Err(EPERM)),
            b"minix.rs battery: pm.enosys FAIL trap rc=-1\n"
        );
        // The longest it can be fits and ends in its newline.
        let longest = line_for(Err(i32::MIN));
        assert_eq!(
            longest,
            b"minix.rs battery: pm.enosys FAIL trap rc=-2147483648\n"
        );
        assert!(
            FORBIDDEN
                .lines()
                .any(|l| l == "minix.rs battery: pm.enosys FAIL")
        );
    }

    #[test]
    fn hex_has_no_leading_zeros() {
        let mut line = [0u8; 16];
        let n = append_hex(&mut line, 0, 0);
        assert_eq!(&line[..n], b"0");
        let n = append_hex(&mut line, 0, 0x5a00);
        assert_eq!(&line[..n], b"5a00");
        let n = append_hex(&mut line, 0, u32::MAX);
        assert_eq!(&line[..n], b"ffffffff");
    }

    #[test]
    fn hex2_is_two_lowercase_digits() {
        let mut line = [0u8; 8];
        let n = append_hex2(&mut line, 0, 0x0a);
        let n = append_hex2(&mut line, n, 0xf5);
        assert_eq!(&line[..n], b"0af5");
    }

    #[test]
    fn hex2_drops_what_does_not_fit() {
        let mut line = [0u8; 1];
        assert_eq!(append_hex2(&mut line, 0, 0xab), 1);
        assert_eq!(&line, b"a");
    }
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

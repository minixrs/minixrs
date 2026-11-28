// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `init` — PID 1, the first user process (slice 4.8).
//!
//! Unlike the demo stubs it replaces, `init` is a real boot module: it is packed
//! into the boot-image archive with its true proc number (`INIT_PROC_NR = 10`)
//! and loaded + made runnable by the ordinary boot loop
//! (`kernel/src/arch/aarch64/userland.rs`), not hand-released by PM. It runs as
//! an ordinary user process — the shared `USER_PRIV_ID` privilege (SENDREC to PM,
//! VFS and VM, and no kernel calls at all) — so the whole process lifecycle flows
//! through PM, and every byte of output through VFS, in the POSIX shape
//! (user → server, never user → kernel).
//!
//! `init` is the live exercise for the Phase-4 process machinery that the
//! slice-4.6/4.7 stub E demonstrated: it forks a child, the child execs a
//! boot-image binary, and the parent `wait`s to reap the zombie before looping
//! to fork again. Each cycle recycles the same fork-pool slot with an advancing
//! endpoint generation — observable in the boot trace as `SYS_FORK` /
//! `SYS_EXEC` / `SYS_EXIT` triples.
//!
//! Slice 5.6 makes the exec target the *caller's* choice — `PM_EXEC` carries a
//! name now, instead of PM hardcoding one — and init alternates between
//! [`EXEC_TARGETS`]: `worker` (5.5's exec-stack probe) and `hello` (the first C
//! program on minix.rs). Alternating keeps both proofs live; switching outright
//! would have retired the exec-ABI markers to make room for the C ones.
//!
//! Slice 5.4 gives it a voice. Before the fork loop it writes to **fd 1 and fd
//! 2** through VFS, which grants the buffer on to the TTY driver — the POSIX
//! write path, end to end, from an ordinary user process. init has no debug
//! channel of its own (`SYS_DIAGCTL` is a kernel call, and a user proc holds
//! none), so it reports *through the path under test*: if the path regresses the
//! lines change or vanish, and the boot markers go with them. See [`announce`].
//!
//! Slice 5.5 gives it one more thing to say. `SYS_EXEC` now hands a new image a
//! SysV initial stack, and `worker` checks that frame against its own `sp` and
//! encodes the verdict as its exit status — so init, which reaps it anyway,
//! prints the **first** such status and nothing thereafter. See
//! [`report_exec_stack`].
//!
//! Chunk 5 opens VM to the shared USER privilege, and `init` proves VM's side of
//! that edge: [`vm_deny_probes`] sends `VM_FORK` / `VM_EXEC` (PM-only) and an
//! unknown request, and expects `EPERM` / `EPERM` / `ENOSYS`.
//!
//! Slice 6.5 gives the console a receive side, and init the proof of it: early
//! in the prologue it forks one child that blocks in `read(0)` until
//! `tools/feed-console.sh` types a fixed line at the boot, and says what it
//! read. See [`fork_stdin_probe`].
//!
//! Slice 6.8 gives the machine a keyboard, and that same child a second line
//! to read: once it has said `stdin ok` it reads fd 0 again, this time for the
//! line `tools/screendump.sh` types on the virtio keyboard over QMP, and says
//! `kbd ok`. Same descriptor, same input ring in TTY, another source — and
//! what was typed is echoed on the console by TTY on its way here. See
//! [`stdin_probe_child`] and [`KBD_PROBE`].
//!
//! Slice 6.6 adds a second console, `/dev/hvc0`, and a second such child
//! straight after the first: it writes a line out through the node, parks a
//! read on it, and reads back what the same feeder sends in answer. See
//! [`fork_hvc0_probe`]. So two of init's children are not the rotation's, and
//! both can outlive the whole boot: each until its console is fed, and the
//! first, since slice 6.8, until the keyboard has been typed at as well.
//!
//! Built as a freestanding aarch64 ELF (`userland/init/user.ld`). It uses
//! `minixrs-ipc` directly — no `server-rt`/SEF, because it is a plain user program,
//! not a server. The `_start` shim and panic handler are gated to `not(test)`.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

use minixrs_ipc::ipc_sendrec;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    BDEV_BLOCK_SIZE, CDEV_MAX_IO, DEV_CONSOLE_PATH, DEV_NULL_PATH, DEV_ZERO_PATH, FS_PATH_MAX,
    NR_VFS_MSGS, PM_EXEC, PM_EXEC_PATH_MAX, PM_EXEC_PATH_OFF, PM_FORK, PM_WAIT, VFS_BUF_OFF,
    VFS_CLOSE, VFS_EXEC_PATH_OFF, VFS_EXEC_STAGE, VFS_FD_OFF, VFS_FLAGS_OFF, VFS_LEN_OFF, VFS_OPEN,
    VFS_PATH_LEN_OFF, VFS_PATH_OFF, VFS_PM_EXIT, VFS_PM_EXIT_PROC_OFF, VFS_READ, VFS_RQ_BASE,
    VFS_WRITE, VM_EXEC, VM_EXEC_IMAGE_END_OFF, VM_EXEC_PROC_OFF, VM_FORK, VM_RQ_BASE,
};
use minixrs_kernel_shared::com::{PM_PROC_NR, VFS_PROC_NR, VM_PROC_NR, boot_endpoint};
use minixrs_kernel_shared::endpoint::{Endpoint, NONE};
use minixrs_kernel_shared::error::{
    EBADF, EFAULT, EINVAL, EISDIR, ENAMETOOLONG, ENOENT, ENOEXEC, ENOSPC, ENOSYS, EPERM, OK,
};
use minixrs_kernel_shared::execstack::EXEC_STACK_PROBE_PASS;
use minixrs_kernel_shared::fcntl::{O_CREAT, O_RDWR, O_TRUNC, O_UNKNOWN_BIT};
use minixrs_kernel_shared::message::USER_VA_TOP;
use minixrs_kernel_shared::rootfs::{
    ROOTFS_BOOTS_INITIAL, ROOTFS_BOOTS_PATH, ROOTFS_CREATE_PATH, ROOTFS_CREATE_TEXT,
    ROOTFS_DIRGROW_TEXT, ROOTFS_FILEIO_PATH, ROOTFS_FULL_NEW_PATH, ROOTFS_HELLO_PATH,
    ROOTFS_HOLEY_LEN, ROOTFS_HOLEY_PATH, ROOTFS_HOLEY_TEXT, ROOTFS_LEAK_PATH, ROOTFS_LEAK_PROBES,
    ROOTFS_LEAK_TEXT, ROOTFS_MOTD, ROOTFS_MOTD_PATH, ROOTFS_SCRATCH_LEN, ROOTFS_SCRATCH_PATH,
    ROOTFS_SCRATCH_PERIOD, boots_generation, boots_next, rootfs_holey_byte, rootfs_scratch_byte,
};
use minixrs_kernel_shared::uspace::USER_DEVICE_WINDOW_BASE;

/// The boot loader primes `SP_EL0` before `eret`, so `_start` can dive straight
/// into Rust without setting up a stack itself.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    main()
}

/// Standard output, pre-opened by VFS to the console — POSIX's inheritance
/// convention, which is what lets init write before any filesystem exists.
const STDOUT: i32 = 1;
/// Standard error, also the console. Used for the denial summary specifically so
/// that line proves fd 2 resolves as well as fd 1.
const STDERR: i32 = 2;

/// The milestone line: the first bytes an ordinary user process ever put on the
/// console under its own POSIX call.
const HELLO: &str = "minix.rs init: hello via VFS write\n";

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
    let prefix = b"minix.rs init: vfs long write ";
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

/// A virtual address that is **not** mapped in init's address space, for the
/// `EFAULT` probe.
///
/// init's image is linked at `0x0010_0000` (`user.ld`) and the kernel maps it a
/// single stack page at `0x0020_0000`, so `0x0030_0000` is a hole. It costs init
/// no page fault: the kernel's copy engine *walks* the page tables and answers
/// `EFAULT` (D5) rather than dereferencing, so this probe cannot SIGSEGV the
/// process making it.
///
/// The probe only proves what it claims if the address is well-formed enough to
/// reach the page-table walk — an address VFS's own `user_range_ok` pre-check
/// rejected would answer `EFAULT` one hop earlier and silently test the wrong
/// thing. The guards below pin exactly that: non-NULL and below `USER_VA_TOP`, so
/// every range check on the way down passes, and clear of the kernel's device
/// window, which *is* mapped in some address spaces. The two layout facts it also
/// depends on — the link base and the stack VA — stay prose, because neither is a
/// shared constant a user program can see.
const UNMAPPED_VA: u64 = 0x0030_0000;

const _: () = assert!(UNMAPPED_VA != 0);
const _: () = assert!(UNMAPPED_VA < USER_VA_TOP);
const _: () = assert!(UNMAPPED_VA < USER_DEVICE_WINDOW_BASE);

/// What `init` execs, in rotation — one per fork cycle.
///
/// **`worker` must stay first.** It is slice 5.5's exec-stack probe, and the
/// verdict is keyed on the rotation's *first* child's pid ([`main`]'s
/// `probe_pid`; the two proof children forked before the rotation are not it), so
/// reordering this array silently retires the `exec stack ok` marker while
/// leaving every other marker in place.
///
/// The entries are *different forms*, not just different programs. `worker` is a
/// boot-image module name — slice 4.7's form, and the only thing keeping it
/// live. [`ROOTFS_HELLO_PATH`] is an absolute path, so it goes through
/// slice 5.9's whole chain: PM → VFS → MFS → the ramdisk, staged, granted, and
/// read by the kernel through that grant. Since 5.9 dropped `hello` from the boot
/// archive there is no other way to reach it, which is what makes the C markers
/// *proof* of exec-from-FS rather than merely compatible with it.
///
/// `bigprog` is third: the user VA map's regression fixture (pre-Phase-6 chunk
/// 2). It is a module name, like `worker` — a 2 MiB `.bss` image does not need
/// to come off the filesystem to prove the VA ceiling is gone, and keeping it
/// out of the rootfs leaves the image size and the boot budget untouched.
///
/// [`ROOTFS_FILEIO_PATH`] is fourth (pre-Phase-6 chunk 5): the C file-I/O
/// proof, an absolute path like `hello` and through the same chain. Appended
/// rather than inserted, so the three before it keep their positions — `worker`
/// first above all.
///
/// Rotating rather than switching outright is still the point: retiring
/// `worker` would take the exec-ABI proof down with it. All four traces land
/// inside the `[ksys SYS_EXEC]` head carve-out (6 calls), so all are observable.
///
/// **At most one `fileio` is alive at a time** — [`main`]'s `fileio_pid` guard.
/// The rotation is not one-child-at-a-time: each cycle forks one child and
/// reaps *one*, and PM seeds the four boot stubs as init's children, so the
/// first four reaps take stub zombies and ~5 of init's children run at once.
/// With four targets that puts two `fileio`s side by side, and both truncate
/// and rewrite the one `/etc/seekhole`: a `B` `open(O_TRUNC)` inside `A`'s
/// seek-hole window flakes `seek-hole FAIL` / `FAIL not-truncated`. So while a
/// `fileio` is alive its slot is *skipped* — the rotation moves on to the next
/// target rather than stalling — and the slot reopens when `wait()` reaps that
/// pid. Only `fileio` is serialized: `hello` and `fileio` must still overlap,
/// because that scheduling overlap is what proves per-process TPIDR_EL0 (spec
/// M18) — a shared thread pointer faults one of them.
const EXEC_TARGETS: [&str; 4] = ["worker", ROOTFS_HELLO_PATH, "bigprog", ROOTFS_FILEIO_PATH];

// Each target has to fit the `PM_EXEC` payload field, which is a whole path's
// worth since slice 5.9 — a module name that fit the old 16-byte field still
// fits. What PM caps at `EXEC_NAME_LEN` is a path's *basename*, not the path.
const _: () = {
    let mut i = 0;
    while i < EXEC_TARGETS.len() {
        assert!(!EXEC_TARGETS[i].is_empty(), "an empty target is EINVAL");
        assert!(EXEC_TARGETS[i].len() < PM_EXEC_PATH_MAX);
        i += 1;
    }
};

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
    // By boot endpoint, not through DS: init's privilege opens `ipc_to` to PM and
    // VFS alone, so it could not ask DS even if it wanted to. That is the point of
    // the user grade — a user process talks to servers, not to the registry.
    let vfs = boot_endpoint(VFS_PROC_NR);

    announce(vfs);
    // Slice 6.5: the console-read proof child. Forked **here** — after the
    // console write path it reports over, and before init's first file
    // read — so that everything below runs with a `read(0)` parked in
    // VFS, or about to be. Nothing below waits for it: the child blocks until
    // somebody feeds the console, which on an unfed boot is never. See
    // [`fork_stdin_probe`].
    #[cfg(not(feature = "idle-probe"))]
    let mut stdin_pid = fork_stdin_probe(pm, vfs);
    // Slice 6.6: the second console's proof child, forked **second** and
    // straight after the first. The order is the arrangement `[diag vfs]
    // cons.other ok` proves held: the `read(0)` child above parks at once,
    // this one opens and writes `/dev/hvc0` before it parks, so the console
    // reader is the OLDER entry in VFS's park table when the virtio
    // console's notification arrives and the walk has to pass over it. Like
    // the first, nothing below waits for it. See [`fork_hvc0_probe`].
    #[cfg(not(feature = "idle-probe"))]
    let mut hvc0_pid = fork_hvc0_probe(pm, vfs);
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
    // The leak probe issues 256 deliberately failing writes, so it goes last
    // among the filesystem probes — the standing rule that a battery of
    // malformed requests must not be able to take the proofs before it down with
    // it if a peer wedges on one.
    leak_probe(vfs);
    // The exec battery runs last in the prologue, the standing rule: a hang
    // inside it localizes to `exec.deny` instead of taking 5.4's, 5.5's, 5.6's,
    // 5.8's and 5.10a's markers with it. Every probe execs *init itself* and
    // must fail — see [`exec_denials`].
    exec_denials(pm, vfs);

    // One-shot: the exec-ABI verdict of the first child the rotation forks
    // (slice 5.5) — init's third fork, after the two proof children above.
    //
    // Keyed on that child's **pid**, not on "the first reap", because the two are
    // not the same reap. PM seeds the demo stubs as init's children, and stub D
    // is SIGSEGV'd on purpose early in boot — so init's first `wait()` returns
    // that zombie, whose status has nothing to do with exec and happens to be 0.
    // Reporting it would print `exec stack ok` no matter what the frame looked
    // like. `alloc_pid` never hands out 0, so it doubles as the "not yet" value.
    let mut probe_pid = 0;
    let mut reported = false;
    let mut cycle = 0usize;
    // The live `fileio`'s pid, or 0 when none is alive — the [`EXEC_TARGETS`]
    // serialization guard (`/etc/seekhole` is shared mutable state). Set from
    // the fork that launched it, cleared by the `wait()` that reaps it; 0 is
    // "none" for the same reason as `probe_pid`.
    let mut fileio_pid = 0;
    // `idle-probe` only: successful forks so far. One pass over
    // [`EXEC_TARGETS`] execs each target once, then [`idle_park`] takes over.
    #[cfg(feature = "idle-probe")]
    let mut forks = 0usize;

    loop {
        // Chosen *before* the fork, so both halves of the SENDREC agree on it:
        // the child is a copy of this address space taken during `SYS_FORK`, so
        // it inherits this value and needs no way to ask which turn it is. The
        // parent advances `cycle` only after a successful fork — or here, past
        // a `fileio` slot while one is still running, so the rotation goes on
        // to the next target instead of stalling on it.
        let target = EXEC_TARGETS[cycle % EXEC_TARGETS.len()];
        if target == ROOTFS_FILEIO_PATH && fileio_pid != 0 {
            cycle = cycle.wrapping_add(1);
            continue;
        }

        // fork(): PM replies to both halves of this SENDREC — the child sees
        // `m_type == 0`, the parent sees the child pid (`> 0`); a negative value
        // is an errno (e.g. `EAGAIN` when the fork table is full).
        let mut m = pm_msg(PM_FORK);
        let _ = ipc_sendrec(pm, &mut m);

        match m.m_type {
            0 => {
                // Child: replace this image with `target`. PM issues `SYS_EXEC`
                // and the kernel resumes us at the new image's `_start`, so this
                // SENDREC never returns on success.
                let _ = exec_request(pm, target.as_bytes());
                // Unreachable on success; park defensively if exec ever failed.
                loop {
                    core::hint::spin_loop()
                }
            }
            n if n > 0 => {
                cycle = cycle.wrapping_add(1);
                // Parent: `n` is the new child's pid. Remember the rotation's
                // first — that is the process whose exec-ABI verdict gets
                // reported.
                if probe_pid == 0 {
                    probe_pid = n;
                }
                if target == ROOTFS_FILEIO_PATH {
                    fileio_pid = n;
                }
                // Reap a child (blocks until one exits), then loop to fork the
                // next. `wait()` replies the reaped child's pid, so the verdict
                // is reported only when the child that ran `worker` comes back —
                // and only once, since the loop runs forever and a line per
                // cycle would bury the console.
                #[cfg_attr(feature = "idle-probe", allow(unused_mut))]
                let mut w = pm_msg(PM_WAIT);
                #[cfg_attr(feature = "idle-probe", allow(unused_mut))]
                let mut rc = ipc_sendrec(pm, &mut w);
                // The two proof children — the console-read one (slice 6.5)
                // and the `/dev/hvc0` one (slice 6.6) — are not the
                // rotation's, and each comes back whenever it happens to: on a
                // fed boot some cycle after the feeder wrote to its console,
                // on an unfed one never. Keyed on their pids like the two
                // below. If this `wait()` reaped one of them, the turn has not
                // reaped a child of its own yet, so wait once more: without
                // that the rotation runs one child deeper for the rest of the
                // boot and every later exit lands a whole turn later —
                // measured in slice 6.5, with one such child, as `pm-exit
                // reset closed=1` moving from 64.7% to 76.6% of a 600 s disk
                // log. Two children would make it two deeper.
                //
                // A loop, not an `if` per child: the second wait can return
                // the *other* proof child (the feeder writes to the two
                // consoles seconds apart), and that turn is still owed a reap
                // of its own. It ends: each pass that goes round again has
                // zeroed one of the two pids, so there are at most two.
                #[cfg(not(feature = "idle-probe"))]
                while rc == OK {
                    if stdin_pid != 0 && w.m_type == stdin_pid {
                        stdin_pid = 0;
                        report_proof_reap(vfs, b"stdin", rd_i32(&w, 0));
                    } else if hvc0_pid != 0 && w.m_type == hvc0_pid {
                        hvc0_pid = 0;
                        report_proof_reap(vfs, b"hvc0", rd_i32(&w, 0));
                    } else {
                        break;
                    }
                    w = pm_msg(PM_WAIT);
                    rc = ipc_sendrec(pm, &mut w);
                }
                // Reaping the live `fileio` — however it ended, since a killed
                // child is reaped like an exited one — reopens its slot.
                if rc == OK && fileio_pid != 0 && w.m_type == fileio_pid {
                    fileio_pid = 0;
                }
                if !reported && rc == OK && w.m_type == probe_pid {
                    reported = true;
                    report_exec_stack(vfs, rd_i32(&w, 0));
                }
                #[cfg(feature = "idle-probe")]
                {
                    forks += 1;
                    if forks == EXEC_TARGETS.len() {
                        break;
                    }
                }
            }
            _ => {
                // Transient fork failure (table full): back off briefly, retry.
                for _ in 0..1024 {
                    core::hint::spin_loop()
                }
            }
        }
    }

    #[cfg(feature = "idle-probe")]
    idle_park(pm, vfs)
}

/// The `idle-probe` ending (slice 6.1, spec I14): make the run queue empty.
///
/// The stock rotation never ends, so something user-side is always runnable
/// and the kernel's idle loop is never entered. Under the feature, [`main`]
/// stops forking after one pass over [`EXEC_TARGETS`] and lands here, which
/// reaps every remaining child — `wait()` until PM answers an error, `ECHILD`
/// once none is left — announces the park, and blocks in a call that never
/// completes. From then on only a wake-up (RS's periodic alarm) makes anything
/// runnable, which is what the kernel's `[idle] wake ok` marker proves.
///
/// **The blocking call is a `SENDREC` to PM that PM never answers.** It cannot
/// be a `RECEIVE`: init holds the shared user privilege, whose trap mask admits
/// `SENDREC` alone, so `RECEIVE(ANY)` fails at once with `ETRAPDENIED` and the
/// park would spin. Nor is there a user call that legitimately suspends with
/// nothing to wait on: `wait()` with no children answers `ECHILD`, and a
/// console `read` — which does suspend since slice 6.5 — completes as soon as
/// anyone types, so it is not a park. So the message is
/// `NOTIFY_MESSAGE`-typed, which PM's receive loop drops without a reply when
/// it does not come from SYSTEM — a notification is never answered — leaving
/// init blocked in the `SENDREC`'s receive half for good. It stays in a loop
/// only so the park cannot fall through should that ever change; a spin here
/// shows up as a missing `[idle] wake ok`.
#[cfg(feature = "idle-probe")]
fn idle_park(pm: Endpoint, vfs: Endpoint) -> ! {
    use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;

    loop {
        let mut w = pm_msg(PM_WAIT);
        let rc = ipc_sendrec(pm, &mut w);
        if rc != OK || w.m_type < 0 {
            break;
        }
    }
    report_line(vfs, b"minix.rs init: idle.park");
    loop {
        let mut m = pm_msg(NOTIFY_MESSAGE);
        let _ = ipc_sendrec(pm, &mut m);
    }
}

// ----- Slice 6.5: the console read proof ------------------------------------

/// Standard input, pre-opened by VFS to the console like fds 1 and 2
/// (`servers/vfs/src/fd.rs`'s `DEFAULT_ROW`). A forked child does not inherit
/// its parent's descriptors — it is born with the same default row — so fd 0
/// is the console in the proof child for the same reason it is in init.
#[cfg_attr(any(test, feature = "idle-probe"), allow(dead_code))]
const STDIN: i32 = 0;

/// The bytes `tools/feed-console.sh` writes to QEMU's stdin, which is the
/// PL011's receive side (`-serial stdio`), and so the bytes the proof child
/// must read back from fd 0: raw, unechoed, exactly as sent (spec R6).
///
/// The script holds its own copy, as shell. [`tests::the_feeder_sends_the_probe`]
/// reads the script and compares the two, so neither can move alone.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const CONSOLE_PROBE: &[u8] = b"minix.rs stdin\n";

// The `n=15` in the `stdin ok` marker is a literal — the line is a `grep -aF`
// marker and is written whole — so this is what pins it to the probe's length.
const _: () = assert!(CONSOLE_PROBE.len() == 15);

/// The child's verdict on the serial probe. `tools/screendump.sh` waits for
/// this line (up to the count) before it does anything to the boot;
/// [`tests::the_dumper_and_init_agree_on_the_keyboard`] holds the two together.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const STDIN_OK_LINE: &[u8] = b"minix.rs init: stdin ok n=15\n";

/// The bytes `tools/screendump.sh` types on the virtio keyboard — one QMP
/// `send-key` per character, through `minixrs-fbcheck type` — and so the
/// bytes the proof child must read from fd 0 after the serial probe (slice
/// 6.8, spec K12): what TTY's keymap made of the key codes the `vinput`
/// driver handed it. `M` and `!` need Shift, so the modifier is exercised;
/// the rest are letters, a period, a space, and Enter, which the keymap turns
/// into `\n`.
///
/// The script holds its own copy, as shell.
/// [`tests::the_dumper_and_init_agree_on_the_keyboard`] reads the script and
/// compares the two, so neither can move alone.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const KBD_PROBE: &[u8] = b"Minix.rs kbd!\n";

/// The child's verdict on the keyboard's line. The script waits for it (up to
/// the count) before it looks at the screen for what was typed; the same test
/// holds the two together.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const KBD_OK_LINE: &[u8] = b"minix.rs init: kbd ok n=14\n";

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
#[cfg_attr(any(test, feature = "idle-probe"), allow(dead_code))]
const STDIN_BUF_LEN: usize = 64;

const _: () = assert!(STDIN_BUF_LEN > CONSOLE_PROBE.len());
const _: () = assert!(STDIN_BUF_LEN > KBD_PROBE.len());

/// A proof child's exit status when what it read was its probe. Both proof
/// children — this slice's and slice 6.6's [`hvc0_probe_child`] — use the pair.
///
/// A **positive sentinel**, not 0, for [`report_exec_stack`]'s reason: 0 is
/// what a child that never got as far as a verdict leaves behind. The child
/// prints its own verdict, so the status carries only *that it gave one*.
#[cfg_attr(any(test, feature = "idle-probe"), allow(dead_code))]
const PROOF_CHILD_PASS: i32 = 0x53;
/// ...and when it was not. Also positive: the child printed its `FAIL` line
/// itself, and init must not print a second line for the same failure.
#[cfg_attr(any(test, feature = "idle-probe"), allow(dead_code))]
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
/// slice is that this costs nobody else anything. [`main`]'s rotation reaps
/// the child, keyed on the pid returned here, if and when it exits.
///
/// **Not under `idle-probe`.** That build ends by `wait()`ing until no child
/// is left, and a child parked on an unfed console never exits, so the wait
/// would never come back and `idle.park` would never print.
///
/// What the fork costs the rotation: one fork-pool slot for as long as the
/// child lives (the whole boot when unfed, or when fed and never typed at),
/// out of the pool's thirteen, of
/// which the rotation uses about five with the boot stubs on and one without.
/// Slice 6.6's [`fork_hvc0_probe`] costs a second, on the same terms.
#[cfg(not(feature = "idle-probe"))]
#[cfg_attr(test, allow(dead_code))]
fn fork_stdin_probe(pm: Endpoint, vfs: Endpoint) -> i32 {
    fork_proof_child(pm, vfs, b"stdin", stdin_probe_child)
}

/// Fork one proof child running `body`, and return its pid — or 0 if the fork
/// was refused, which is reported as `<marker> FAIL fork rc=-N`.
///
/// The one fork both proof children go through ([`fork_stdin_probe`],
/// [`fork_hvc0_probe`]). `body` never returns: it prints its verdict and
/// exits with [`PROOF_CHILD_PASS`] or [`PROOF_CHILD_FAIL`].
#[cfg(not(feature = "idle-probe"))]
#[cfg_attr(test, allow(dead_code))]
fn fork_proof_child(
    pm: Endpoint,
    vfs: Endpoint,
    marker: &[u8],
    body: fn(Endpoint, Endpoint) -> !,
) -> i32 {
    let mut m = pm_msg(PM_FORK);
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        report_rc(vfs, marker, b"fork", trap_rc);
        return 0;
    }
    match m.m_type {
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
/// - `minix.rs init: stdin ok n=15` ([`STDIN_OK_LINE`]) — the bytes read are
///   [`CONSOLE_PROBE`], no more and no fewer;
/// - `minix.rs init: stdin FAIL n=<count> first=<hex|none>`, then `rc=-N` if a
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
/// - `minix.rs init: kbd ok n=14` ([`KBD_OK_LINE`]) — the bytes read are
///   [`KBD_PROBE`];
/// - `minix.rs init: kbd FAIL n=<count> first=<hex|none>` and the same tail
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
/// would carry on along the prompt's row (measured — the spec's first design
/// had a prompt, `minix.rs init: kbd> `; with the stubs on, init's own
/// prologue prints between `stdin ok` and the typing on any host slower than
/// the one that was measured). The script picks the moment instead: it types
/// when init's `fs.hole ok` line ([`FS_HOLE_OK_LINE`]) has just ended a row
/// and the leak battery behind it keeps init silent for a minute.
///
/// **The exit status is the last verdict given.** [`PROOF_CHILD_PASS`] after
/// `kbd ok`; [`PROOF_CHILD_FAIL`] after `stdin FAIL` or after `stdin ok` and
/// `kbd FAIL` — either way the child printed the failing line itself, so the
/// parent's reap ([`report_proof_reap`]) prints nothing. A child that dies in
/// between is reaped with neither sentinel and the parent prints `stdin FAIL
/// no-verdict`, as before: that line names the CHILD, not the phase, and
/// `stdin ok` above it in the log says the keyboard read is where it died.
///
/// Three boots, then. **Unfed:** the child never gets past its first read —
/// no line, no exit, one fork slot held for the whole boot; nothing about
/// that changed in 6.8. **Fed but not typed at** (the feeder without the
/// screen check beside it): `stdin ok`, and then the same, parked on the
/// second read instead of the first. **Fed and typed at:** both lines, and
/// the exit the rotation reaps.
#[cfg(not(feature = "idle-probe"))]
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
/// ([`probe_fail_line`]).
#[cfg(not(feature = "idle-probe"))]
const STDIN_MARKER: &[u8] = b"stdin";

/// The same for the keyboard's read. A constant, and not a literal where
/// [`stdin_probe_child`] calls [`probe_fail`], so that the host test which
/// holds the line to `tools/screendump.sh`'s copy builds it from the word the
/// child passes.
#[cfg(not(feature = "idle-probe"))]
const KBD_MARKER: &[u8] = b"kbd";

/// What one of [`stdin_probe_child`]'s read loops came back with.
#[cfg(not(feature = "idle-probe"))]
struct ProbeRead {
    buf: [u8; STDIN_BUF_LEN],
    /// Bytes read into `buf`.
    got: usize,
    /// The answer that ended the loop early, if one did.
    stop: Option<i32>,
}

#[cfg(not(feature = "idle-probe"))]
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
#[cfg(not(feature = "idle-probe"))]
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

/// Write `minix.rs init: <marker> FAIL n=<count> first=<hex|none>`, its
/// tail and a newline to the front of `line`, and return the length —
/// [`stdin_probe_child`] lists the spellings. `marker` is [`STDIN_MARKER`] or
/// [`KBD_MARKER`].
///
/// Apart from [`probe_fail`], which prints what this writes, so that a host
/// test can read the line itself: `tools/screendump.sh` gives up at once on
/// the keyboard's, and `tests/qemu-boot.forbidden` forbids `kbd FAIL` and
/// `stdin FAIL`, and none of the three sees a rewording here.
#[cfg(not(feature = "idle-probe"))]
fn probe_fail_line(line: &mut [u8], marker: &[u8], r: &ProbeRead) -> usize {
    let mut n = append(line, 0, b"minix.rs init: ");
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
#[cfg(not(feature = "idle-probe"))]
#[cfg_attr(test, allow(dead_code))]
fn probe_fail(pm: Endpoint, vfs: Endpoint, marker: &[u8], r: &ProbeRead) -> ! {
    let mut line = [0u8; 64];
    let n = probe_fail_line(&mut line, marker, r);
    let _ = vfs_write(vfs, STDOUT, &line[..n]);
    exit_request(pm, PROOF_CHILD_FAIL)
}

/// The parent's half of a proof child's verdict: say something only when the
/// child said nothing. `marker` is `stdin` or `hvc0`.
///
/// `status` is the `W_EXITCODE` PM encodes, as in [`report_exec_stack`]. Either
/// sentinel means the child printed its own line. Anything else — 0 above
/// all, which is what PM's kill path leaves — means it died before it could,
/// and that gets a `no-verdict` spelling of the forbidden marker (`stdin FAIL
/// no-verdict`, `hvc0 FAIL no-verdict`) rather than silence: a missing `ok`
/// line alone would not say whether the child was never fed or never
/// survived. The `stdin` child gives two verdicts since slice 6.8 and exits
/// after the second; `stdin FAIL no-verdict` below a `stdin ok` is that child
/// dying in its keyboard read ([`stdin_probe_child`]).
#[cfg(not(feature = "idle-probe"))]
#[cfg_attr(test, allow(dead_code))]
fn report_proof_reap(vfs: Endpoint, marker: &[u8], status: i32) {
    let code = (status >> 8) & 0xff;
    if code != PROOF_CHILD_PASS && code != PROOF_CHILD_FAIL {
        report_step(vfs, marker, b"no-verdict");
    }
}

// ----- Slice 6.6: the second console's proof -------------------------------

/// The line the second proof child writes **to** `/dev/hvc0`: the guest's half
/// of the proof, which leaves the machine on QEMU's second chardev and is what
/// `tools/feed-console.sh` waits to see on the host before it sends anything
/// back (spec C11, C12).
///
/// The script holds its own copy, as shell.
/// [`tests::the_feeder_and_init_agree_on_hvc0`] reads the script and compares,
/// so neither can move alone.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const HVC0_OUT: &[u8] = b"minix.rs hvc0 out\n";

/// The bytes the feeder then writes to the host side of that chardev, and so
/// the bytes the child must read back from the node: raw, exactly as sent.
/// Held to the script's copy by the same test.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const HVC0_IN: &[u8] = b"minix.rs hvc0 in\n";

/// The child's verdict when every step did what it should. `tools/feed-console.sh`
/// waits for this line (up to the count) in the serial log before it feeds the
/// serial console; the same test holds the two together.
#[cfg_attr(feature = "idle-probe", allow(dead_code))]
const HVC0_OK_LINE: &[u8] = b"minix.rs init: hvc0 ok n=17\n";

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
#[cfg_attr(any(test, feature = "idle-probe"), allow(dead_code))]
const HVC0_BUF_LEN: usize = 64;

const _: () = assert!(HVC0_BUF_LEN > HVC0_IN.len());

/// Fork the second console's proof child (slice 6.6, spec C11) and return its
/// pid, or 0 if the fork was refused (reported as `hvc0 FAIL fork rc=-N`).
///
/// [`fork_stdin_probe`]'s twin, and everything said there holds here: the
/// child never returns, the parent waits for nothing, [`main`]'s rotation
/// reaps the child by pid if and when it exits, it holds one fork-pool slot
/// for as long as it lives, and it is **not forked under `idle-probe`** — on
/// an unfed boot its read never completes, and that build ends by waiting
/// until no child is left.
///
/// It is the **second** of the two forks, and that is load-bearing — see the
/// call site.
#[cfg(not(feature = "idle-probe"))]
#[cfg_attr(test, allow(dead_code))]
fn fork_hvc0_probe(pm: Endpoint, vfs: Endpoint) -> i32 {
    fork_proof_child(pm, vfs, b"hvc0", hvc0_probe_child)
}

/// The second proof child: write a line out through `/dev/hvc0`, have a read
/// refused without losing a byte, read the feeder's answer, exit.
///
/// Six steps, each with its own `step=` name in the failure line, all through
/// one descriptor (spec C11 lists five; **close** was added when a child that
/// exited with the node open made `pm-exit reset closed=1` vacuous):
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
/// - `minix.rs init: hvc0 ok n=17` ([`HVC0_OK_LINE`]) — every step did what it
///   should;
/// - `minix.rs init: hvc0 FAIL step=<step> …` otherwise, naming the first step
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
#[cfg(not(feature = "idle-probe"))]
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
    // A process that exits with a descriptor open makes VFS print `[diag vfs]
    // pm-exit reset closed=1` — the line `fileio` earns by leaking one on
    // purpose, late in the boot. This child exiting with its descriptor open
    // would print that line minutes early and leave fileio's proof vacuous
    // (seen: the marker moved from ~63% of a fed disk log to 3.6%).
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
#[cfg(not(feature = "idle-probe"))]
type Hvc0Fail = (&'static [u8], Option<usize>, Hvc0Why);

/// Steps 2 to 4 of [`hvc0_probe_child`], on the open descriptor `fd`: the
/// write, the refused read, the real reads and the compare. `Err` names the
/// first step that did not do what it should. Returns rather than exits so
/// that the caller closes `fd` whatever happened.
#[cfg(not(feature = "idle-probe"))]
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
#[cfg(not(feature = "idle-probe"))]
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
#[cfg(not(feature = "idle-probe"))]
#[cfg_attr(test, allow(dead_code))]
fn hvc0_fail(pm: Endpoint, vfs: Endpoint, step: &[u8], n: Option<usize>, why: Hvc0Why) -> ! {
    let mut line = [0u8; 80];
    let mut len = append(&mut line, 0, b"minix.rs init: hvc0 FAIL step=");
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
/// The loop is the defensive park [`main`]'s child arm uses, for a `SENDREC`
/// that failed outright.
#[cfg(not(feature = "idle-probe"))]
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
/// Three things go to the console, in order:
///
/// 1. **The banner** ([`HELLO`], fd 1) — the milestone. A user process, holding no
///    kernel calls and no grant table of its own, put bytes on the console by
///    calling `write`.
/// 2. **A line longer than one `CDEV_WRITE`** ([`LOOP_LINE`], fd 1), and the
///    *count* it returned. Two independent halves of the same contract: the tail
///    marker appears only if VFS re-sent with `offset` advanced, and `match=1`
///    says VFS reported the whole buffer rather than the driver's clamp. Neither
///    subsumes the other — a `write()` that moved every byte but returned `OK`
///    would print the tail and still be broken, which is exactly the bug a caller
///    looping on a short write would then hit forever.
/// 3. **The [`deny_probes`] refusals and a summary** (fd 2, so that descriptor
///    is proven too). Each probe is well-formed in every respect but one — the
///    slice-5.1 lesson that a check no marker exercises is a check that can
///    regress silently.
///
/// `match=1` rather than the length itself, the slice-5.3 convention: it is
/// self-checking, needs no formatting machinery (init has none), and does not have
/// to be re-derived when the line's length changes.
///
/// Best-effort: init's job is to keep the system running, so a failure here is
/// reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn announce(vfs: Endpoint) {
    let _ = vfs_write(vfs, STDOUT, HELLO.as_bytes());

    let rc = vfs_write(vfs, STDOUT, &LOOP_LINE);
    let verdict = if rc == LOOP_LINE_LEN as i32 {
        "minix.rs init: vfs.long ok match=1\n"
    } else {
        "minix.rs init: vfs.long FAIL\n"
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
///     unknown request instead of replying would leave init blocked here forever,
///     taking the whole boot with it.
///   - `bad-buf` — an unmapped buffer ([`UNMAPPED_VA`]). `EFAULT`, from the
///     kernel's page-table walk in the middle of TTY's safecopy, relayed back out
///     through the driver and VFS unchanged. It proves the errno survives two
///     hops without being flattened into a generic failure.
///   - `bad-len` — a negative byte count. `EINVAL`, and the check matters more
///     than it looks: left unchecked the length widens into a ~16 EiB `u64` on the
///     grant VFS is about to issue over the caller's buffer.
///   - `pm-exit-gate` — `VFS_PM_EXIT` (chunk 5, M16) sent by init, naming
///     [`NONE`]. `EPERM`: the request resets a process's whole descriptor row, so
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
    let addr = HELLO.as_ptr() as usize as u64;
    let len = HELLO.len() as i32;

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
    let _ = vfs_write(vfs, STDERR, "minix.rs init: vfs.deny ok n=5\n".as_bytes());
}

// `pm-exit-gate` puts its endpoint where `vfs_request` puts a descriptor.
const _: () = assert!(VFS_PM_EXIT_PROC_OFF == VFS_FD_OFF);

/// The requests VM must refuse an ordinary user process (chunk 5, M7 and M8).
///
/// The shared USER privilege reaches VM since this chunk (`USER_IPC_TO`), which
/// is what lets `brk` and `mmap` work — and what makes VM's own gates load-bearing:
/// `VM_FORK` and `VM_EXEC` rewrite another process's bookkeeping and are PM-only.
///
///   - `fork-gate` — `VM_FORK` from init. `EPERM`.
///   - `exec-gate` — `VM_EXEC` from init. `EPERM`.
///   - `no-such` — the top of VM's request band. `ENOSYS`; VM has no
///     `NR_VM_MSGS` to be band-relative against, so the last slot is the closest
///     spelling. As in [`deny_probes`] the reply itself is an assertion: a VM that
///     dropped an unknown request would leave init blocked here forever.
///
/// The gate targets are **deliberately invalid** (`NONE`, a zero-ish image end):
/// with a gate missing VM answers `EINVAL` — distinguishable from `EPERM` — and
/// touches no real process's bookkeeping.
///
/// These live in init rather than `fileio`: the fork's IPC trap `__minixrs_ipc`
/// is `hidden` libc-internal API a user program should not declare. init holds
/// the same USER privilege, so the sender is still an ordinary user process.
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
    let _ = vfs_write(vfs, STDERR, "minix.rs init: vm.deny ok n=3\n".as_bytes());
}

/// Report a failed [`vm_deny_probes`] probe, the way [`report_fail`] does for VFS.
#[cfg_attr(test, allow(dead_code))]
fn report_vm_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: vm.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

// ----- Slice 5.8: the read path ---------------------------------------------

/// Bytes init reads `/etc/motd` into.
///
/// A **local** in [`fs_demo`]'s frame, sized to hold the whole file with room to
/// spare so one `read()` empties it and the second is a clean EOF. init's stack is
/// one page, so this stays small deliberately — and it is what VFS grants on to
/// MFS, which is legal because init stays blocked in the SENDREC for the whole
/// copy, so the frame outlives every use of it.
const MOTD_BUF_LEN: usize = 64;

// The buffer must be able to hold the whole file, or the "second read is EOF"
// half of the proof would be measuring the buffer rather than the file.
const _: () = assert!(MOTD_BUF_LEN > ROOTFS_MOTD.len());

/// Read a file out of the root filesystem and print it — the slice-5.8 milestone.
///
/// Three things get proven, in order, and none subsumes another:
///
/// 1. **The milestone.** `/etc/motd`'s bytes reach the console: `mkfs` → MXBI blob
///    → RAM frames → BDEV → MFS → magic grant → init → VFS → TTY → serial. The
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
/// Best-effort: init's job is to keep the system running, so a failure here is
/// reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn fs_demo(vfs: Endpoint) {
    let mut buf = [0u8; MOTD_BUF_LEN];

    let fd = vfs_open(vfs, ROOTFS_MOTD_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs init: fs.read FAIL open");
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
        b"minix.rs init: fs.read ok match=1\n"
    } else {
        b"minix.rs init: fs.read FAIL\n"
    };
    let _ = vfs_write(vfs, STDOUT, verdict);
    let _ = vfs_close(vfs, fd);

    fd_demo(vfs);
    open_denials(vfs);
}

/// Prove the descriptor allocator: lowest free, and freed by `close`.
///
/// The numbers are absolute rather than relative because they are a *contract*:
/// fds 0/1/2 are pre-opened in every process, so the first `open` must be 3. An
/// allocator scanning from the wrong end would return 7 here and pass any
/// "did I get a descriptor" check.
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
            &b"minix.rs init: fs.fd ok match=1\n"[..]
        } else {
            &b"minix.rs init: fs.fd FAIL\n"[..]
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
/// would now park init until somebody typed — the same growing-capability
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
    // parked by VFS until input arrived and init would never get past this
    // line. The count moved with it, as it did for `write-file` below.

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
        let _ = vfs_write(vfs, STDERR, b"minix.rs init: open.deny ok n=11\n");
    }
}

// ----- Slice 5.11: the device nodes ------------------------------------------

/// Bytes each device probe reads. A local in the probe's frame — init's stack is
/// one page — and the whole buffer is checked, not sampled.
const DEV_BUF_LEN: usize = 64;

/// What the buffer holds *before* a read: every byte must change on `/dev/zero`
/// and no byte may change on `/dev/null`. Chosen so neither `0x00` nor `0xFF`
/// could pass by accident.
const DEV_POISON: u8 = 0xA5;

// The literals in the `ok` lines below are pinned to the constants they report:
// init cannot format an integer, so a count that drifted would print a stale
// number and the marker would go stale with it.
const _: () = assert!(DEV_BUF_LEN == 64);
const _: () = assert!(HELLO.len() == 35);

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
        return report_line(vfs, b"minix.rs init: dev.zero FAIL open");
    }
    let n1 = vfs_read(vfs, fd, &mut buf);
    if n1 != DEV_BUF_LEN as i32 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: dev.zero FAIL short");
    }
    if buf.iter().any(|&b| b != 0) {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: dev.zero FAIL dirty");
    }
    let n2 = vfs_read(vfs, fd, &mut buf);
    if n2 != DEV_BUF_LEN as i32 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: dev.zero FAIL eof");
    }
    if vfs_close(vfs, fd) != OK {
        return report_line(vfs, b"minix.rs init: dev.zero FAIL close");
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs init: dev.zero ok n=64\n");
}

/// `/dev/null`: a write reports its whole count, a read is EOF and touches
/// nothing.
#[cfg_attr(test, allow(dead_code))]
fn null_demo(vfs: Endpoint) {
    let mut buf = [DEV_POISON; DEV_BUF_LEN];
    let fd = vfs_open(vfs, DEV_NULL_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs init: dev.null FAIL open");
    }
    if vfs_write(vfs, fd, HELLO.as_bytes()) != HELLO.len() as i32 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: dev.null FAIL write");
    }
    if vfs_read(vfs, fd, &mut buf) != 0 {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: dev.null FAIL read");
    }
    if buf.iter().any(|&b| b != DEV_POISON) {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: dev.null FAIL touched");
    }
    if vfs_close(vfs, fd) != OK {
        return report_line(vfs, b"minix.rs init: dev.null FAIL close");
    }
    let _ = vfs_write(vfs, STDOUT, b"minix.rs init: dev.null ok n=35\n");
}

/// `/dev/console`: the marker is written **through the new descriptor**, not fd 1
/// (Z10). Printing it on fd 1 after a successful open would prove only that a
/// number came back; routing the table's console row to the memory driver makes
/// this line vanish, which is the proof that the row points at TTY.
#[cfg_attr(test, allow(dead_code))]
fn console_demo(vfs: Endpoint) {
    let fd = vfs_open(vfs, DEV_CONSOLE_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs init: dev.console FAIL open");
    }
    let line = b"minix.rs init: dev.console ok\n";
    let n = vfs_write(vfs, fd, line);
    let closed = vfs_close(vfs, fd);
    if n != line.len() as i32 {
        return report_line(vfs, b"minix.rs init: dev.console FAIL write");
    }
    if closed != OK {
        report_line(vfs, b"minix.rs init: dev.console FAIL close");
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
/// `minix.rs init: persist gen=<n>` and rewrites the file with `n + 1`, so:
///
/// - a boot of a freshly built image, and every boot from the ramdisk (which is
///   rebuilt from the boot archive each time), prints `gen=0`;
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
/// The failing steps, each `minix.rs init: persist FAIL <step>` on fd 2:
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
    // is a `value` failure, not a panic in PID 1.
    let Some(generation) = buf.get(..n as usize).and_then(boots_generation) else {
        let _ = vfs_close(vfs, fd);
        return report_step(vfs, b"persist", b"value");
    };

    // The marker: what the device held when this boot started. Before the
    // close and before any write, so nothing below can change what it says.
    let mut line = [0u8; 64];
    let mut len = append(&mut line, 0, b"minix.rs init: persist gen=");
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
/// `.rodata`, not a mutable static: init writes these bytes and never modifies
/// them, so the crate keeps zero `unsafe`. A stack buffer is out of the question —
/// init's stack is one page, and a 4 KiB local would fault into VM's SIGSEGV arm,
/// which prints nothing `tests/qemu-boot.forbidden` catches.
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
// The marker's `n=` and `v=` are literals — init has no way to format an integer —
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
/// under test, which is the standing rule here: init has no `SYS_DIAGCTL` (it is
/// user-grade), so its proof and its report ride the same machinery, and a broken
/// write cannot print a clean line about itself.
///
/// Best-effort: init's job is to keep the system running, so a failure here is
/// reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn write_demo(vfs: Endpoint) {
    let fd = vfs_open(vfs, ROOTFS_SCRATCH_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs init: fs.write FAIL open");
    }

    let mut off = 0usize;
    while off < ROOTFS_SCRATCH_LEN {
        let want = SCRATCH_CHUNK.min(ROOTFS_SCRATCH_LEN - off);
        // VFS absorbs short writes (slice 5.4), so anything but the full count is
        // a failure here rather than something to retry.
        let n = vfs_write(vfs, fd, &SCRATCH[..want]);
        if n != want as i32 {
            let _ = vfs_close(vfs, fd);
            return report_line(vfs, b"minix.rs init: fs.write FAIL short");
        }
        let Some(next) = off.checked_add(want) else {
            let _ = vfs_close(vfs, fd);
            return report_line(vfs, b"minix.rs init: fs.write FAIL short");
        };
        off = next;
    }
    // The total, checked rather than merely accumulated: the loop's own invariant
    // already implies it, and stating it anyway is what keeps `n=32768` in the
    // marker a claim about bytes on the filesystem instead of about this loop.
    if off != ROOTFS_SCRATCH_LEN {
        let _ = vfs_close(vfs, fd);
        return report_line(vfs, b"minix.rs init: fs.write FAIL total");
    }
    if vfs_close(vfs, fd) != OK {
        return report_line(vfs, b"minix.rs init: fs.write FAIL close");
    }

    // Re-open: a fresh descriptor and a fresh lookup, so the size has to have
    // reached the inode for these reads to return anything.
    let fd = vfs_open(vfs, ROOTFS_SCRATCH_PATH);
    if fd < 0 {
        return report_line(vfs, b"minix.rs init: fs.write FAIL reopen");
    }
    let verdict = verify_file(vfs, fd);
    let _ = vfs_close(vfs, fd);

    match verdict {
        Ok(verified) if verified == ROOTFS_SCRATCH_LEN => {
            let _ = vfs_write(vfs, STDOUT, b"minix.rs init: fs.write ok n=32768 v=32768\n");
        }
        // `verify_file` cannot return a short `Ok` — its loop runs until the count
        // is reached — but saying so with an arm rather than a comment means a
        // future edit that makes it possible is reported instead of ignored.
        Ok(verified) => report_at(vfs, b"fs.write", b"verify-short", verified),
        Err(VerifyFail::Read(at)) => report_at(vfs, b"fs.write", b"read", at),
        Err(VerifyFail::Mismatch(at)) => report_at(vfs, b"fs.write", b"verify", at),
        Err(VerifyFail::NotEof) => report_line(vfs, b"minix.rs init: fs.write FAIL eof"),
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
/// here — init has no formatting runtime.
#[cfg_attr(test, allow(dead_code))]
fn report_at(vfs: Endpoint, marker: &[u8], what: &[u8], at: usize) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: ");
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
/// `buf` is the caller's, because init's stack is one page and each caller
/// already has a `.rodata` constant to size it from.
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
/// init cannot format a signed integer.
#[cfg_attr(test, allow(dead_code))]
fn report_rc(vfs: Endpoint, marker: &[u8], what: &[u8], rc: i32) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: ");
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
    let mut n = append(&mut line, 0, b"minix.rs init: ");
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
// The markers' `n=` are literals -- init cannot format an integer -- so these are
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
/// Best-effort: init's job is to keep the system running, so a failure here is
/// reported and stepped over, never fatal.
#[cfg_attr(test, allow(dead_code))]
fn create_demo(vfs: Endpoint) {
    let mut buf = [0u8; CREATE_BUF_LEN];
    match create_write_verify(vfs, ROOTFS_CREATE_PATH, ROOTFS_CREATE_TEXT, &mut buf) {
        Ok(()) => {
            let _ = vfs_write(vfs, STDOUT, b"minix.rs init: fs.create ok n=25\n");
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
            let _ = vfs_write(vfs, STDOUT, b"minix.rs init: fs.dirgrow ok n=25\n");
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
    let _ = vfs_write(vfs, STDOUT, FS_HOLE_OK_LINE);
}

/// [`hole_demo`]'s verdict when every byte was right — and, since slice 6.8,
/// the line `tools/screendump.sh` waits for before it types at the keyboard.
/// It is the last thing init prints before [`leak_probe`], whose 256 doomed
/// writes keep init silent for about a minute of a default boot: the stretch
/// in which a typed line can be echoed onto one console row with nothing
/// else landing in it. **Moving a console line to between this one and
/// `fs.leak ok`, or reordering the prologue around them, breaks the screen
/// check's typed row** — [`stdin_probe_child`] has the reasoning, and
/// [`tests::the_dumper_and_init_agree_on_the_keyboard`] holds the script's
/// copy of the text to this one.
const FS_HOLE_OK_LINE: &[u8] = b"minix.rs init: fs.hole ok\n";

/// Byte `i` of `/etc/holey` **after** the hole has been filled: init's text where
/// it wrote, and the shipped contents everywhere else.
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
    let _ = vfs_write(vfs, STDOUT, b"minix.rs init: fs.trunc ok n=0\n");
}

// The marker's `n=` is a literal, so this is what pins it to the constant.
const _: () = assert!(ROOTFS_LEAK_PROBES == 256);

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
/// Then one real write, which must succeed. Before the fix, 256 failures leaked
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
        // the whole point is a buffer address init cannot form a reference to.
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
    let _ = vfs_write(vfs, STDOUT, b"minix.rs init: fs.leak ok n=256\n");
}

// ----- Slice 5.9: the exec-from-FS denial battery ---------------------------

/// The `PM_EXEC` requests that must be refused, each valid but for one thing —
/// **and every one of them is init exec'ing *itself***.
///
/// That is safe precisely because of the invariant the whole design rests on: a
/// failed exec leaves the caller on its old image, untouched, because nothing is
/// committed until `SYS_EXEC` reaches its point of no return. So this battery is
/// not merely a set of probes, it **is** the rollback proof — if any one of them
/// half-succeeded, init would be replaced mid-loop and every marker after this
/// point would vanish along with the system.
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
///   - `stage-not-pm` — `VFS_EXEC_STAGE` sent by init *directly*. `EPERM`, from
///     VFS's not-PM guard, and the only exercise of it anywhere.
///
/// Reported as a count on fd 1, through the write path under test, since init has
/// no debug channel of its own.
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

    // VFS's not-PM guard: init asking VFS to stage an image on its own account.
    // Reaches VFS at all only because init's `ipc_to` includes it (the shared
    // USER privilege), which is exactly the situation the guard exists for.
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

    if denied == EXEC_DENIAL_PROBES {
        let _ = vfs_write(vfs, STDOUT, b"minix.rs init: exec.deny ok n=8\n");
    }
}

/// Probes [`exec_denials`] runs, named rather than counted inline — the
/// `OPEN_DENIAL_PROBES` reason: adding one without counting it must make the
/// marker *vanish*, which CI catches, rather than silently under-report, which it
/// cannot. The `n=` in the marker is this number spelled out, because init has no
/// way to format an integer.
const EXEC_DENIAL_PROBES: usize = 8;

/// Send one `PM_EXEC` with `target` written verbatim into the payload field, and
/// return the reply `m_type`.
///
/// Verbatim rather than through a checked marshaller, because two of the probes
/// are field-level malformations (no NUL, all NUL) that a marshaller would refuse
/// before the wire — and a probe its own client rejects proves nothing about PM.
/// The `min` is the only guard, and it cannot fire for anything this file sends.
///
/// **On success this never returns**, since the kernel resumes the caller at the
/// new image. Every call here is expected to fail; that is the point.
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

/// Report a failing `exec` probe by name, on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_exec_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: exec.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Probes [`open_denials`] runs, named rather than counted inline — VFS's
/// `FS_DENIAL_PROBES` reason: adding one without counting it must make the marker
/// *vanish*, which CI catches, rather than silently under-report, which it cannot.
///
/// The `n=` in the marker line is this number spelled out as a literal, because
/// init has no formatting machinery and the line is a `grep -aF` marker. The two
/// move together; the const below is what makes forgetting the second half loud.
const OPEN_DENIAL_PROBES: usize = 11;
// The `n=11` literal in `open_denials`' marker line, pinned the same way
// `fs.create`'s `n=25` is pinned against `ROOTFS_CREATE_TEXT.len()`: init cannot
// format an integer, so nothing else ties the printed digit to this constant.
const _: () = assert!(OPEN_DENIAL_PROBES == 11);

/// Report a failing `open` probe by name, on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_open_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: open.deny FAIL ");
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
/// `O_RDWR` rather than 0: the access mode is accepted and ignored by VFS, so
/// either works, and naming the one that matches what init then does with the
/// descriptor keeps a non-zero access mode on the live path.
#[cfg_attr(test, allow(dead_code))]
fn vfs_open(vfs: Endpoint, path: &str) -> i32 {
    vfs_open_flags(vfs, path, O_RDWR)
}

/// Send one `VFS_OPEN` and return the reply `m_type`.
///
/// The path travels as a **raw address in init's own address space**: init is an
/// ordinary user process with no grant table, so VFS is what reads the bytes out —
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
/// Hand-assembled into a stack buffer: init has no formatting runtime (no
/// `server-rt`, so no `diag_fmt`), and the buffer's address is what VFS grants on
/// to the driver — legal because init stays blocked in the SENDREC for the whole
/// copy, so the frame outlives every use of it.
#[cfg_attr(test, allow(dead_code))]
fn report_fail(vfs: Endpoint, name: &str) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: vfs.deny FAIL ");
    n = append(&mut line, n, name.as_bytes());
    n = append(&mut line, n, b"\n");
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Report the exec-ABI verdict the rotation's first child carried out (slice 5.5).
///
/// `worker` reads its own `sp` and checks the SysV initial stack `SYS_EXEC` built
/// — `argc`/`argv`/`envp`/auxv — then exits with `0` or the number of the first
/// failing check. That verdict has to leave the process somehow, and a console
/// line per fork cycle would flood the log, so it rides out as the exit status
/// and init prints it once. The kernel's own `[exec]` trace says only that the
/// kernel *thinks* it wrote a frame; this line is the EL0 half of the proof.
///
/// `status` is the `W_EXITCODE` PM encodes: the exit code sits in bits 8..16.
///
/// Success is a **positive sentinel**, not 0, because 0 is what a child that
/// never got as far as reporting leaves behind: PM's kill path marks a signalled
/// process a zombie without setting `exit_status`, so a worker that faulted on a
/// malformed frame — which VM turns into a SIGSEGV, not the unhandled EL0 abort
/// the forbidden list watches for — would otherwise be reaped as a pass. That
/// case gets its own `no-verdict` spelling so the log names it.
#[cfg_attr(test, allow(dead_code))]
fn report_exec_stack(vfs: Endpoint, status: i32) {
    let code = (status >> 8) & 0xff;
    if code == EXEC_STACK_PROBE_PASS {
        let _ = vfs_write(vfs, STDOUT, b"minix.rs init: exec stack ok\n");
        return;
    }

    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"minix.rs init: exec stack FAIL ");
    if code == 0 {
        n = append(&mut line, n, b"no-verdict\n");
    } else {
        n = append(&mut line, n, b"code=");
        n = append_dec(&mut line, n, code as u64);
        n = append(&mut line, n, b"\n");
    }
    // fd 2, like init's other failure report and worker's own — failures go to
    // stderr, and it keeps that descriptor exercised on the path that matters.
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Append `src` to `line[..n]`, dropping any overflow, and return the new length.
///
/// The whole of init's string formatting: no allocator, no `core::fmt`, and a
/// truncating append rather than a fallible one, because a report that does not
/// quite fit is still worth printing.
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
/// The other half of init's string formatting, and the reason a `FAIL` line can
/// name an offset at all. 20 digits covers every `u64`, so nothing here can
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
#[cfg_attr(any(test, feature = "idle-probe"), allow(dead_code))]
fn append_hex2(line: &mut [u8], n: usize, b: u8) -> usize {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let pair = [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 0xf)]];
    append(line, n, &pair)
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
/// The buffer travels as a **raw address in init's own address space**, not as a
/// grant: init is an ordinary user process with no grant table and no privilege to
/// issue one. VFS is what turns this address into a magic grant naming init as the
/// owner — and it takes that owner from the kernel-stamped `m_source`, never from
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
    fn the_feeder_and_init_agree_on_hvc0() {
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
    fn the_dumper_and_init_agree_on_the_keyboard() {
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

        // The three log lines it waits for are init's, each up to where the
        // script's copy stops: the serial verdict and the keyboard's less
        // their counts, and the line that says init has gone quiet, whole.
        let gate = dumper_bytes("GATE");
        assert!(STDIN_OK_LINE.starts_with(&gate));
        assert_eq!(&STDIN_OK_LINE[gate.len()..], b" n=15\n");

        let ok = dumper_bytes("KBD_OK");
        assert!(KBD_OK_LINE.starts_with(&ok));
        assert_eq!(&KBD_OK_LINE[ok.len()..], b" n=14\n");

        let quiet = dumper_bytes("QUIET");
        assert!(FS_HOLE_OK_LINE.starts_with(&quiet));
        assert_eq!(&FS_HOLE_OK_LINE[quiet.len()..], b"\n");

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
            b"minix.rs init: stdin FAIL n=15 first=78\n"
        );
        assert_eq!(
            line_for(0, Some(-5)),
            b"minix.rs init: stdin FAIL n=0 first=none rc=-5\n"
        );
        assert_eq!(
            line_for(3, Some(0)),
            b"minix.rs init: stdin FAIL n=3 first=78 eof\n"
        );
        assert_eq!(
            line_for(3, Some(40)),
            b"minix.rs init: stdin FAIL n=3 first=78 over\n"
        );
        assert!(FORBIDDEN.lines().any(|l| l == "stdin FAIL"));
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

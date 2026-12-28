// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `init` — PID 1, the first user process.
//!
//! A real boot module: packed into the boot-image archive with its true proc
//! number (`INIT_PROC_NR = 10`) and made runnable by the ordinary boot loop.
//! It runs as an ordinary user process — the shared `USER_PRIV_ID` privilege:
//! `SENDREC` to PM, VFS and VM, and no kernel calls — so everything it does
//! goes through a server.
//!
//! It does four things, in this order, and nothing else:
//!
//! 1. **Says hello** on fd 1, through VFS and the TTY driver: PID 1's own
//!    first write ([`HELLO`]).
//! 2. **Starts the proof battery**: forks, and the child `PM_EXEC`s the boot
//!    module [`BATTERY`]. Every proof of the boot lives in that program
//!    (`userland/battery`), not here.
//! 3. **Reaps every child it has, until it has none**: one loop on `PM_WAIT`
//!    for any child ([`step`]). The battery is one of them, and its status is
//!    the boot's verdict, printed once ([`verdict_line`]) — `minix.rs init:
//!    battery ok` when it exited with [`BATTERY_PASS`], `minix.rs init:
//!    battery FAIL …` otherwise: `killed sig=<n>` for a battery a signal
//!    ended, `status=0x<hex>` for any other exit. Every other child is a
//!    process whose own parent died before it did — PM hands such an orphan
//!    to pid 1 — or, with the kernel's `boot-stubs` feature, a demo stub; each
//!    gets one line, `minix.rs init: reaped status=0x<hex>`
//!    ([`reaped_line`]).
//! 4. **Parks** in `read(0)` for the rest of the boot ([`park`]), once PM
//!    answers that there is no child left.
//!
//! `init` is blocked in step 3's `PM_WAIT`, and not runnable, for as long as
//! any child lives:
//!
//! - The battery finishes only on a boot that is fed and typed at
//!   (`tools/feed-console.sh`, `tools/screendump.sh`): two of its children
//!   wait for console input. On any other boot it never exits and no verdict
//!   line is printed.
//! - With `boot-stubs`, stubs A, B and C are `init`'s children and never exit.
//!   That boot's `init` prints its verdict and stays in step 3: it never
//!   reaches step 4, and nothing reads what is typed after the battery ends.
//!
//! Built as a freestanding aarch64 ELF (`userland/init/user.ld`). It uses
//! `minixrs-ipc` directly — no `server-rt`/SEF, because it is a plain user
//! program, not a server. The `_start` shim and panic handler are gated to
//! `not(test)`.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

use minixrs_ipc::ipc_sendrec;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    PM_EXEC, PM_EXEC_PATH_MAX, PM_EXEC_PATH_OFF, PM_EXIT, PM_FORK, PM_WAIT, VFS_BUF_OFF,
    VFS_FD_OFF, VFS_LEN_OFF, VFS_READ, VFS_WRITE,
};
use minixrs_kernel_shared::com::{PM_PROC_NR, VFS_PROC_NR, boot_endpoint};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::OK;
use minixrs_kernel_shared::execstack::BATTERY_PASS;
use minixrs_kernel_shared::wstatus::{WaitStatus, decode};

/// The boot loader primes `SP_EL0` before `eret`, so `_start` can dive straight
/// into Rust without setting up a stack itself.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    main()
}

/// Standard input, output and error: pre-opened by VFS to the console in every
/// process — which is what lets `init` write before any filesystem exists.
#[cfg_attr(test, allow(dead_code))]
const STDIN: i32 = 0;
#[cfg_attr(test, allow(dead_code))]
const STDOUT: i32 = 1;
#[cfg_attr(test, allow(dead_code))]
const STDERR: i32 = 2;

/// PID 1's first write: an ordinary user process, holding no kernel calls and
/// no grant table, putting bytes on the console by calling `write`.
#[cfg_attr(test, allow(dead_code))]
const HELLO: &[u8] = b"minix.rs init: hello via VFS write\n";

/// The boot module `init` execs: `userland/battery`, packed by
/// `kernel/build.rs` under this name (the package name less its `minixrs-`
/// prefix). A module name, not a path — the battery is not on the root
/// filesystem.
#[cfg_attr(test, allow(dead_code))]
const BATTERY: &[u8] = b"battery";

const _: () = assert!(!BATTERY.is_empty() && BATTERY.len() < PM_EXEC_PATH_MAX);

/// The exit status of the forked child when its `PM_EXEC` of [`BATTERY`] was
/// refused. The child has already printed `battery FAIL exec rc=-N` itself,
/// and the parent then prints `battery FAIL status=0x4500` under it
/// ([`verdict_line`]): two lines for the one failure, the errno in the first
/// and the reap in the second.
///
/// Positive, like every status here that means something: 0 is what any
/// program that says nothing in particular exits with.
const EXEC_REFUSED: i32 = 0x45;

const _: () = assert!(EXEC_REFUSED > 0 && EXEC_REFUSED <= 0xff);
const _: () = assert!(EXEC_REFUSED != BATTERY_PASS);

/// Room for the longest line here: the verdict's `status=` spelling with
/// eight hex digits is 46 bytes; its `killed sig=` one and a stray child's
/// line (40 at most) are shorter.
const LINE_LEN: usize = 64;

/// Bytes [`park`] asks for on each read. What comes back is thrown away.
#[cfg_attr(test, allow(dead_code))]
const PARK_BUF_LEN: usize = 64;

/// Build a request message with an empty payload; `m_source` is stamped by the
/// kernel.
#[cfg_attr(test, allow(dead_code))]
fn request(m_type: i32) -> Message {
    Message {
        m_source: 0,
        m_type,
        payload: [0u8; 96],
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    // By boot endpoint, not through DS: the user privilege opens `ipc_to` to
    // PM, VFS and VM, so `init` could not ask DS even if it wanted to.
    let pm = boot_endpoint(PM_PROC_NR);
    let vfs = boot_endpoint(VFS_PROC_NR);

    let _ = vfs_write(vfs, STDOUT, HELLO);

    // fork(): PM replies to both halves of this SENDREC — the child sees
    // `m_type == 0`, the parent the child's pid (`> 0`); a negative value is
    // an errno.
    let mut m = request(PM_FORK);
    let trap_rc = ipc_sendrec(pm, &mut m);
    let forked = if trap_rc != OK { trap_rc } else { m.m_type };

    // The battery's pid, for as long as it is unreaped.
    let mut battery = match forked {
        0 => {
            // The child. On success this never returns: the kernel resumes
            // the process at the battery's `_start`.
            let rc = exec_request(pm, BATTERY);
            report_rc(vfs, b"exec", rc);
            exit_request(pm, EXEC_REFUSED)
        }
        pid if pid > 0 => Some(pid),
        rc => {
            report_rc(vfs, b"fork", rc);
            None
        }
    };

    // A zeroed payload asks PM for any child. Each turn blocks until one has
    // died, or returns at once when there is none.
    loop {
        let mut w = request(PM_WAIT);
        let trap_rc = ipc_sendrec(pm, &mut w);
        let next = step(&mut battery, trap_rc, &w);
        let mut line = [0u8; LINE_LEN];
        match next {
            Step::Verdict(status) => {
                let n = verdict_line(&mut line, status);
                // The pass on fd 1, a failure on fd 2 — as the battery
                // reports its own.
                let fd = if passed(status) { STDOUT } else { STDERR };
                let _ = vfs_write(vfs, fd, &line[..n]);
            }
            Step::Reaped(status) => {
                let n = reaped_line(&mut line, status);
                let _ = vfs_write(vfs, STDOUT, &line[..n]);
            }
            Step::WaitFailed(rc) => report_rc(vfs, b"wait", rc),
            Step::Park => {}
        }
        // Tested here, after the match, so that no arm can leave the loop
        // running by forgetting to: see `Step::ends_the_waiting`.
        if next.ends_the_waiting() {
            break;
        }
    }

    park(vfs)
}

/// What one answer to `PM_WAIT` means to `init`: what to print, and whether
/// to ask again. [`step`] decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The battery was reaped, with this status: print [`verdict_line`], and
    /// wait again.
    Verdict(i32),
    /// Some other child was reaped, with this status: print [`reaped_line`],
    /// and wait again.
    Reaped(i32),
    /// No child came back and the battery is still out: print `battery FAIL
    /// wait rc=-N` for this answer ([`rc_line`]), and park.
    WaitFailed(i32),
    /// No child came back and the battery has been judged, or was never
    /// started: park, printing nothing.
    Park,
}

impl Step {
    /// Whether `init` stops waiting after this step and goes to [`park`].
    ///
    /// True for every step that is not a reaped child. **`PM_WAIT` is never
    /// asked again after an answer that was not a pid**: with no child left
    /// PM answers `ECHILD` at once, every time, and a loop that asked again
    /// would never block — PID 1 runnable for the rest of the boot, taking
    /// PM with it.
    fn ends_the_waiting(self) -> bool {
        match self {
            Step::Verdict(_) | Step::Reaped(_) => false,
            Step::WaitFailed(_) | Step::Park => true,
        }
    }
}

/// Decide what one `PM_WAIT` came to. `trap_rc` is what the `SENDREC`
/// returned and `w` the message it left: on a reply, `m_type` is the reaped
/// child's pid (`> 0`) with its status — the word [`decode`] reads: an exit
/// code, or the signal that ended it — in the payload's first four bytes, or
/// an errno. `battery` is the battery's pid while it is unreaped, and is
/// cleared here when it comes back.
///
/// - **The battery's pid** is [`Step::Verdict`], and `battery` becomes
///   `None`: there is one verdict. PM does not hand a pid to a second process
///   while the first is unreaped, so until then the pid is the battery's and
///   nobody else's; after it, any pid is a stray child's, that one included.
/// - **Any other pid** is [`Step::Reaped`], whatever its status says and
///   whether the battery has come back yet or not. A stray child ahead of the
///   battery is the ordinary case on a `boot-stubs` boot: PM seeds the demo
///   stubs as `init`'s children, stub D is killed by its own fault early in
///   the boot, and its zombie — status 11, `SIGSEGV`'s — is what the first
///   `PM_WAIT` returns.
/// - **Anything else** — a trap that failed, `ECHILD`, another errno, or 0,
///   a pid PM never allocates — ends the waiting. `ECHILD` with the battery
///   judged is how every healthy boot's loop ends: every forked process
///   descends from `init` and PM keeps every orphan under it, so a childless
///   `init` means no forked process exists and none can appear. That is
///   [`Step::Park`]. With the battery still out the answer is
///   [`Step::WaitFailed`] instead, `ECHILD` included: PM has lost a child
///   `init` holds the pid of, and the boot says so rather than ending in
///   silence. A 0 is printed as `battery FAIL wait rc=-0`.
///
/// A battery that is **killed** comes back like one that exited, whether the
/// kill lands before the `PM_WAIT` or while `init` is blocked in it: PM wakes
/// a waiting parent for a death as for an exit, and the status names the
/// signal.
fn step(battery: &mut Option<i32>, trap_rc: i32, w: &Message) -> Step {
    let answer = if trap_rc != OK { trap_rc } else { w.m_type };
    if answer <= 0 {
        return match battery {
            Some(_) => Step::WaitFailed(answer),
            None => Step::Park,
        };
    }
    let mut b = [0u8; 4];
    b.copy_from_slice(&w.payload[0..4]);
    let status = i32::from_ne_bytes(b);
    if *battery == Some(answer) {
        *battery = None;
        Step::Verdict(status)
    } else {
        Step::Reaped(status)
    }
}

/// The end of `init`, reached when it has no child left to wait for: read
/// fd 0 for ever and throw away what arrives.
///
/// A console read with nothing typed is parked inside VFS, so `init` is not
/// runnable and costs the boot nothing — which a further `PM_WAIT` would not
/// give ([`Step::ends_the_waiting`]). Whatever is typed from here on ends up
/// here, discarded. A read that fails is simply issued again; nothing here
/// expects one to.
#[cfg_attr(test, allow(dead_code))]
fn park(vfs: Endpoint) -> ! {
    let mut buf = [0u8; PARK_BUF_LEN];
    loop {
        let _ = vfs_request(
            vfs,
            VFS_READ,
            STDIN,
            buf.as_mut_ptr() as usize as u64,
            buf.len() as i32,
        );
    }
}

/// Whether `status` is exactly a normal exit with [`BATTERY_PASS`]: the
/// sentinel in the exit-code byte and nothing else set anywhere.
fn passed(status: i32) -> bool {
    matches!(decode(status), WaitStatus::Exited(BATTERY_PASS))
}

/// Write `init`'s verdict on the reaped battery's `status` to the front of
/// `line`, and return its length:
///
/// - `minix.rs init: battery ok` — the battery exited with [`BATTERY_PASS`];
/// - `minix.rs init: battery FAIL killed sig=<n>` — a signal ended it, and
///   this is its number in decimal (`sig=11` is `SIGSEGV`, VM's answer to a
///   fault it will not map). The battery did not run to its end, and whatever
///   children it had are nobody's now;
/// - `minix.rs init: battery FAIL status=0x<hex>` — any other exit, with the
///   whole status in hex. `status=0x4500` is [`EXEC_REFUSED`]: the battery
///   never started, and the line stands under the child's own `battery FAIL
///   exec rc=-N`. `status=0x100` is a battery that ended without reaping
///   every child it forked: a `wait()` of its own failed, or its rotation
///   abandoned a round. `status=0x0` is a battery that exited 0. A status
///   that is neither an exit nor a death — PM writes none — is printed this
///   way too.
fn verdict_line(line: &mut [u8], status: i32) -> usize {
    if passed(status) {
        return append(line, 0, b"minix.rs init: battery ok\n");
    }
    if let WaitStatus::Signaled(sig) = decode(status) {
        let mut n = append(line, 0, b"minix.rs init: battery FAIL killed sig=");
        n = append_dec(line, n, sig.unsigned_abs());
        return append(line, n, b"\n");
    }
    let mut n = append(line, 0, b"minix.rs init: battery FAIL status=0x");
    n = append_hex(line, n, status as u32);
    append(line, n, b"\n")
}

/// Write `init`'s line for a reaped child that is not the battery to the
/// front of `line`, and return its length: `minix.rs init: reaped
/// status=0x<hex>`, the whole status word in hex as [`verdict_line`] spells
/// one — `0xb` is a child `SIGSEGV` ended, `0x4f00` one that exited with
/// `0x4f`.
///
/// **No pid**, and no judgement: the line is a boot marker, a pid is a number
/// any later fork moves, and `init` knows nothing of a stray child but that
/// it was handed it. The status is the only thing that tells two of these
/// lines apart, so a program that means its orphan to be recognised exits
/// with a status nothing else uses. The line holds neither `battery` nor
/// `FAIL`, so nothing that reads the log for a verdict can take it for one.
fn reaped_line(line: &mut [u8], status: i32) -> usize {
    let mut n = append(line, 0, b"minix.rs init: reaped status=0x");
    n = append_hex(line, n, status as u32);
    append(line, n, b"\n")
}

/// Write `minix.rs init: battery FAIL <what> rc=-<N>` to the front of `line`
/// and return its length: the battery was never started (`fork`, `exec`) or
/// could not be reaped (`wait`). The magnitude follows a literal `-`; every
/// `rc` that reaches here is an errno, which is negative, or the 0 of a
/// `PM_WAIT` answered with no pid and no error.
fn rc_line(line: &mut [u8], what: &[u8], rc: i32) -> usize {
    let mut n = append(line, 0, b"minix.rs init: battery FAIL ");
    n = append(line, n, what);
    n = append(line, n, b" rc=-");
    n = append_dec(line, n, rc.unsigned_abs());
    append(line, n, b"\n")
}

/// Print [`rc_line`]'s line on fd 2.
#[cfg_attr(test, allow(dead_code))]
fn report_rc(vfs: Endpoint, what: &[u8], rc: i32) {
    let mut line = [0u8; LINE_LEN];
    let n = rc_line(&mut line, what, rc);
    let _ = vfs_write(vfs, STDERR, &line[..n]);
}

/// Append `src` to `line[..n]`, dropping any overflow, and return the new
/// length.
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
fn append_dec(line: &mut [u8], n: usize, mut v: u32) -> usize {
    let mut digits = [0u8; 10];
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

/// Append `v` in lowercase hex, without leading zeros, to `line[..n]`, and
/// return the new length.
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

/// Send one `PM_EXEC` naming `target` and return what came back: the trap's
/// result if the `SENDREC` itself failed, else PM's reply. **On success this
/// never returns.**
#[cfg_attr(test, allow(dead_code))]
fn exec_request(pm: Endpoint, target: &[u8]) -> i32 {
    let mut m = request(PM_EXEC);
    let n = target.len().min(PM_EXEC_PATH_MAX);
    m.payload[PM_EXEC_PATH_OFF..PM_EXEC_PATH_OFF + n].copy_from_slice(&target[..n]);
    let trap_rc = ipc_sendrec(pm, &mut m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

/// `exit(status)` through PM. Never returns: PM tears the caller down and
/// sends no reply. The loop is a defensive park for a `SENDREC` that failed
/// outright.
#[cfg_attr(test, allow(dead_code))]
fn exit_request(pm: Endpoint, status: i32) -> ! {
    let mut m = request(PM_EXIT);
    m.payload[0..4].copy_from_slice(&status.to_ne_bytes());
    let _ = ipc_sendrec(pm, &mut m);
    loop {
        core::hint::spin_loop()
    }
}

/// `write(fd, buf, buf.len())` through VFS. Returns the byte count written, or
/// a negative errno.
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

/// Send one read or write request to VFS and return the reply `m_type`.
///
/// The buffer travels as a raw address in `init`'s own address space: a user
/// process has no grant table. VFS turns the address into a grant naming the
/// caller, which it takes from the kernel-stamped `m_source`.
#[cfg_attr(test, allow(dead_code))]
fn vfs_request(vfs: Endpoint, m_type: i32, fd: i32, buf: u64, len: i32) -> i32 {
    let mut m = request(m_type);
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
    use minixrs_kernel_shared::error::ECHILD;

    fn verdict(status: i32) -> Vec<u8> {
        let mut line = [0u8; LINE_LEN];
        let n = verdict_line(&mut line, status);
        line[..n].to_vec()
    }

    /// `tools/screendump.sh` holds a copy of the pass line: once it is in the
    /// log the boot is at rest, and the script stops waiting for a scroll.
    const DUMPER: &str = include_str!("../../../tools/screendump.sh");

    #[test]
    fn the_dumper_knows_the_line_the_boot_rests_at() {
        let mut lines = DUMPER.lines().filter(|l| l.starts_with("RESTED='"));
        let line = lines
            .next()
            .expect("screendump.sh has no RESTED='...' line");
        assert!(lines.next().is_none(), "RESTED is assigned more than once");
        let copy = line["RESTED='".len()..]
            .strip_suffix('\'')
            .expect("the RESTED line does not end at its closing quote");
        assert!(!copy.contains('\\'), "the copy holds no escapes");
        // The whole line but its newline, so `battery FAIL` cannot match it.
        let mut pass = verdict(BATTERY_PASS << 8);
        assert_eq!(pass.pop(), Some(b'\n'));
        assert_eq!(copy.as_bytes(), pass);
    }

    fn reaped(status: i32) -> Vec<u8> {
        let mut line = [0u8; LINE_LEN];
        let n = reaped_line(&mut line, status);
        line[..n].to_vec()
    }

    /// PM's reply to a `PM_WAIT`: `m_type`, and the status where PM puts it.
    fn reply(m_type: i32, status: i32) -> Message {
        let mut w = request(m_type);
        w.payload[0..4].copy_from_slice(&status.to_ne_bytes());
        w
    }

    /// The battery's pid in these tests, and two that are not it.
    const B: i32 = 16;
    const STRAY: i32 = 21;
    const OTHER: i32 = 22;

    #[test]
    fn a_stray_child_is_reported_by_its_status_alone() {
        use minixrs_kernel_shared::signal::SIGSEGV;
        // A death: the signal's number, as PM stores it.
        assert_eq!(reaped(SIGSEGV), b"minix.rs init: reaped status=0xb\n");
        // An exit: the code in the second byte.
        assert_eq!(reaped(0x4f00), b"minix.rs init: reaped status=0x4f00\n");
        assert_eq!(reaped(0), b"minix.rs init: reaped status=0x0\n");
        assert_eq!(reaped(-1), b"minix.rs init: reaped status=0xffffffff\n");
        // The battery's own two statuses read no differently on a stray.
        assert_eq!(
            reaped(BATTERY_PASS << 8),
            b"minix.rs init: reaped status=0x4200\n"
        );
        assert_eq!(
            reaped(EXEC_REFUSED << 8),
            b"minix.rs init: reaped status=0x4500\n"
        );
    }

    #[test]
    fn a_stray_childs_line_is_no_verdict() {
        // What reads the log for a verdict looks for these: the dumper for
        // its rest line, the marker files for `battery ok` and `battery
        // FAIL`. No status makes the stray's line hold any of them.
        let rested = DUMPER
            .lines()
            .find_map(|l| l.strip_prefix("RESTED='"))
            .and_then(|l| l.strip_suffix('\''))
            .expect("screendump.sh has no RESTED='...' line");
        for status in [0, 0xb, 0x100, 0x4200, 0x4500, 0x4f00, -1, i32::MIN] {
            let line = String::from_utf8(reaped(status)).expect("the line is ASCII");
            assert!(!line.contains(rested), "{line:?} holds the rest line");
            assert!(!line.contains("battery"), "{line:?} names the battery");
            assert!(!line.contains("FAIL"), "{line:?} reads as a failure");
            assert!(!line.contains(" ok"), "{line:?} reads as a pass");
            assert!(line.starts_with("minix.rs init: reaped status=0x"));
            assert!(line.ends_with('\n'));
        }
    }

    #[test]
    fn the_batterys_pid_is_the_verdict() {
        let mut battery = Some(B);
        assert_eq!(
            step(&mut battery, OK, &reply(B, BATTERY_PASS << 8)),
            Step::Verdict(BATTERY_PASS << 8)
        );
        assert_eq!(battery, None, "the battery is no longer out");
    }

    #[test]
    fn a_stray_child_before_the_battery_does_not_end_the_wait() {
        // The stubs boot: stub D's zombie is what the first wait returns.
        let mut battery = Some(B);
        assert_eq!(step(&mut battery, OK, &reply(STRAY, 11)), Step::Reaped(11));
        assert_eq!(battery, Some(B), "the battery is still out");
        // A stray with the status of a pass is a stray all the same.
        assert_eq!(
            step(&mut battery, OK, &reply(OTHER, BATTERY_PASS << 8)),
            Step::Reaped(BATTERY_PASS << 8)
        );
        assert_eq!(battery, Some(B));
        assert_eq!(
            step(&mut battery, OK, &reply(B, BATTERY_PASS << 8)),
            Step::Verdict(BATTERY_PASS << 8)
        );
    }

    #[test]
    fn the_verdict_is_given_once() {
        let mut battery = Some(B);
        let answers = [
            reply(STRAY, 11),
            reply(B, BATTERY_PASS << 8),
            reply(OTHER, 0x4f00),
            // The battery's pid a second time -- PM hands a pid out once, and
            // if it ever came round again it would be some other child's.
            reply(B, BATTERY_PASS << 8),
            reply(ECHILD, 0),
        ];
        let steps: Vec<Step> = answers.iter().map(|w| step(&mut battery, OK, w)).collect();
        assert_eq!(
            steps,
            [
                Step::Reaped(11),
                Step::Verdict(BATTERY_PASS << 8),
                Step::Reaped(0x4f00),
                Step::Reaped(BATTERY_PASS << 8),
                Step::Park,
            ]
        );
        let verdicts = steps
            .iter()
            .filter(|s| matches!(s, Step::Verdict(_)))
            .count();
        assert_eq!(verdicts, 1);
    }

    #[test]
    fn no_child_left_ends_the_waiting() {
        // After the battery: the ordinary end, and nothing is printed.
        let mut battery = None;
        assert_eq!(step(&mut battery, OK, &reply(ECHILD, 0)), Step::Park);
        assert!(step(&mut battery, OK, &reply(ECHILD, 0)).ends_the_waiting());
        // Every step that is not a reaped child ends it; a reaped child never
        // does.
        assert!(Step::Park.ends_the_waiting());
        assert!(Step::WaitFailed(ECHILD).ends_the_waiting());
        assert!(!Step::Verdict(0).ends_the_waiting());
        assert!(!Step::Reaped(0).ends_the_waiting());
    }

    #[test]
    fn an_answer_that_is_no_pid_ends_the_waiting_whatever_it_is() {
        use minixrs_kernel_shared::error::{EINTR, ENOSYS};
        // With the battery reaped: silence.
        for m_type in [0, ECHILD, EINTR, ENOSYS, i32::MIN] {
            let mut battery = None;
            assert_eq!(step(&mut battery, OK, &reply(m_type, 0)), Step::Park);
        }
        // A trap that failed: the reply was never written, and what the
        // message holds -- here a pid -- is not looked at.
        let mut battery = None;
        assert_eq!(step(&mut battery, ENOSYS, &reply(STRAY, 11)), Step::Park);
    }

    #[test]
    fn a_wait_that_fails_with_the_battery_out_is_reported() {
        use minixrs_kernel_shared::error::{EINTR, ENOSYS};
        for m_type in [0, ECHILD, EINTR, i32::MIN] {
            let mut battery = Some(B);
            assert_eq!(
                step(&mut battery, OK, &reply(m_type, 0)),
                Step::WaitFailed(m_type)
            );
            assert_eq!(battery, Some(B));
        }
        // The trap's own failure, over a message that still holds the
        // request -- or anything else, the battery's pid included.
        let mut battery = Some(B);
        assert_eq!(
            step(&mut battery, ENOSYS, &reply(B, BATTERY_PASS << 8)),
            Step::WaitFailed(ENOSYS)
        );
        assert_eq!(battery, Some(B));
    }

    #[test]
    fn a_fork_that_failed_leaves_no_battery_to_judge() {
        // `main` enters the loop with no battery out: whatever comes back is
        // a stray, and the end is silent.
        let mut battery = None;
        assert_eq!(
            step(&mut battery, OK, &reply(B, 0x100)),
            Step::Reaped(0x100)
        );
        assert_eq!(step(&mut battery, OK, &reply(ECHILD, 0)), Step::Park);
    }

    #[test]
    fn only_the_sentinel_is_a_pass() {
        assert_eq!(verdict(BATTERY_PASS << 8), b"minix.rs init: battery ok\n");
        // The sentinel in the low seven bits is a death by that signal, not
        // an exit with it.
        assert_eq!(
            verdict(BATTERY_PASS),
            b"minix.rs init: battery FAIL killed sig=66\n"
        );
        assert_eq!(
            verdict(BATTERY_PASS << 16),
            b"minix.rs init: battery FAIL status=0x420000\n"
        );
        assert_eq!(
            verdict((BATTERY_PASS << 8) | 1),
            b"minix.rs init: battery FAIL status=0x4201\n"
        );
    }

    #[test]
    fn status_zero_is_a_failure() {
        // What `exit(0)` leaves: a battery that ended without its sentinel.
        assert_eq!(verdict(0), b"minix.rs init: battery FAIL status=0x0\n");
    }

    #[test]
    fn a_killed_battery_is_named_as_killed() {
        use minixrs_kernel_shared::signal::{SIGKILL, SIGSEGV, SIGTERM};
        // The status of a death is the signal's number in the low seven bits.
        assert_eq!(
            verdict(SIGSEGV),
            b"minix.rs init: battery FAIL killed sig=11\n"
        );
        assert_eq!(
            verdict(SIGKILL),
            b"minix.rs init: battery FAIL killed sig=9\n"
        );
        assert_eq!(
            verdict(SIGTERM),
            b"minix.rs init: battery FAIL killed sig=15\n"
        );
        // Never a pass, whatever the number — the sentinel's own included.
        assert!(!passed(BATTERY_PASS));
        assert!(!passed(SIGSEGV));
        // A death and an exit code in one word is neither, and printed whole.
        assert_eq!(
            verdict((BATTERY_PASS << 8) | SIGSEGV),
            b"minix.rs init: battery FAIL status=0x420b\n"
        );
    }

    #[test]
    fn every_other_status_is_printed_whole() {
        assert_eq!(
            verdict(0x5a00),
            b"minix.rs init: battery FAIL status=0x5a00\n"
        );
        assert_eq!(
            verdict(-1),
            b"minix.rs init: battery FAIL status=0xffffffff\n"
        );
    }

    #[test]
    fn a_refused_exec_is_a_failure_like_any_other() {
        // Under the child's own `battery FAIL exec rc=-N`.
        assert_eq!(
            verdict(EXEC_REFUSED << 8),
            b"minix.rs init: battery FAIL status=0x4500\n"
        );
    }

    #[test]
    fn the_longest_line_fits() {
        let mut line = [0u8; LINE_LEN];
        let n = verdict_line(&mut line, -1);
        assert_eq!(n, 46);
        assert_eq!(line[n - 1], b'\n');
        let n = rc_line(&mut line, b"exec", i32::MIN);
        assert_eq!(line[n - 1], b'\n');
        let n = reaped_line(&mut line, -1);
        assert_eq!(n, 40);
        assert_eq!(line[n - 1], b'\n');
    }

    #[test]
    fn a_never_started_battery_names_the_step_and_the_errno() {
        let line_for = |what: &[u8], rc: i32| {
            let mut line = [0u8; LINE_LEN];
            let n = rc_line(&mut line, what, rc);
            line[..n].to_vec()
        };
        assert_eq!(
            line_for(b"fork", -11),
            b"minix.rs init: battery FAIL fork rc=-11\n"
        );
        assert_eq!(
            line_for(b"exec", -2),
            b"minix.rs init: battery FAIL exec rc=-2\n"
        );
        assert_eq!(
            line_for(b"wait", -10),
            b"minix.rs init: battery FAIL wait rc=-10\n"
        );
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

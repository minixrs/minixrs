// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Signal numbers (slice 4.5).
//!
//! Only the signals the kernel and PM name are defined: the ones they raise,
//! and — since pre-Phase-7 chunk 8 — the ones PM's default-disposition table
//! has to tell apart when a `PM_KILL` arrives. Every other number in `1..NSIG`
//! is valid on the wire and simply terminates.
//!
//! The values are the ones **musl's `<signal.h>` gives them on aarch64** (the
//! Linux numbering), because a C program's `kill(pid, SIGTERM)` puts musl's
//! number on the wire untranslated. For the signals named here through chunk 7
//! that is also the classic POSIX / MINIX 3 `sys/sys/signal.h` number; for the
//! job-control and I/O signals it is not (modern MINIX 3, following NetBSD,
//! has `SIGCHLD` at 20; musl has it at 17), and musl's is the one that counts. musl's header stays authoritative:
//! the generated C headers emit no signal numbers, and the fork's shim pins
//! these with `_Static_assert`s so the two cannot drift silently.

/// Abnormal termination — what `abort()` raises on itself. Terminates.
pub const SIGABRT: i32 = 6;
/// Kill (cannot be caught or ignored).
pub const SIGKILL: i32 = 9;
/// Invalid memory reference — raised by VM via `SYS_KILL` when a page fault
/// lands outside every region of the faulter (slice 4.5).
pub const SIGSEGV: i32 = 11;
/// Software termination signal.
pub const SIGTERM: i32 = 15;
/// A child stopped or terminated. Ignored by default. PM does not raise it yet.
pub const SIGCHLD: i32 = 17;
/// Continue a stopped process. Ignored: nothing is ever stopped.
pub const SIGCONT: i32 = 18;
/// Stop (cannot be caught or ignored). **Ignored** by PM, as the three
/// terminal stop signals below are: nothing can stop, and terminating on a
/// stop signal would be wrong.
pub const SIGSTOP: i32 = 19;
/// Terminal stop. Ignored — see [`SIGSTOP`].
pub const SIGTSTP: i32 = 20;
/// Background read from the terminal. Ignored — see [`SIGSTOP`].
pub const SIGTTIN: i32 = 21;
/// Background write to the terminal. Ignored — see [`SIGSTOP`].
pub const SIGTTOU: i32 = 22;
/// Urgent data on a socket. Ignored by default.
pub const SIGURG: i32 = 23;
/// The terminal's window size changed. Ignored by default.
pub const SIGWINCH: i32 = 28;

/// One past the highest valid signal number; valid signals are `1..NSIG`.
/// Sized so a pending-signal set fits one `u32` bitmap (`Proc::sig_pending`).
pub const NSIG: usize = 32;

const _: () = assert!(NSIG <= 32);
const _: () = assert!(SIGKILL > 0 && (SIGKILL as usize) < NSIG);
const _: () = assert!(SIGSEGV > 0 && (SIGSEGV as usize) < NSIG);
const _: () = assert!(SIGTERM > 0 && (SIGTERM as usize) < NSIG);
const _: () = assert!(SIGABRT > 0 && (SIGABRT as usize) < NSIG);
const _: () = assert!(SIGCHLD > 0 && (SIGCHLD as usize) < NSIG);
const _: () = assert!(SIGCONT > 0 && (SIGCONT as usize) < NSIG);
const _: () = assert!(SIGSTOP > 0 && (SIGSTOP as usize) < NSIG);
const _: () = assert!(SIGTSTP > 0 && (SIGTSTP as usize) < NSIG);
const _: () = assert!(SIGTTIN > 0 && (SIGTTIN as usize) < NSIG);
const _: () = assert!(SIGTTOU > 0 && (SIGTTOU as usize) < NSIG);
const _: () = assert!(SIGURG > 0 && (SIGURG as usize) < NSIG);
const _: () = assert!(SIGWINCH > 0 && (SIGWINCH as usize) < NSIG);

#[cfg(test)]
mod tests {
    use super::*;

    /// Every signal this module names.
    const ALL_NAMED: [i32; 12] = [
        SIGABRT, SIGKILL, SIGSEGV, SIGTERM, SIGCHLD, SIGCONT, SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU,
        SIGURG, SIGWINCH,
    ];

    #[test]
    fn signal_numbers_match_posix() {
        // Pinned by MINIX 3 sys/sys/signal.h (POSIX numbering); the musl
        // wrappers built in Phase 5 depend on these values.
        assert_eq!(SIGKILL, 9);
        assert_eq!(SIGSEGV, 11);
        assert_eq!(SIGTERM, 15);
    }

    #[test]
    fn the_disposition_signals_carry_musl_numbers() {
        // Pre-Phase-7 chunk 8. These are musl's aarch64 `<signal.h>` values —
        // what a C `kill()` puts on the wire — and deliberately not modern
        // MINIX 3's (`SIGCHLD` is 20 there). The fork's shim pins them, and `SIGABRT` with them.
        assert_eq!(SIGABRT, 6);
        assert_eq!(SIGCHLD, 17);
        assert_eq!(SIGCONT, 18);
        assert_eq!(SIGSTOP, 19);
        assert_eq!(SIGTSTP, 20);
        assert_eq!(SIGTTIN, 21);
        assert_eq!(SIGTTOU, 22);
        assert_eq!(SIGURG, 23);
        assert_eq!(SIGWINCH, 28);
    }

    #[test]
    fn every_named_signal_is_distinct() {
        let all = ALL_NAMED;
        assert_eq!(
            all.len(),
            12,
            "a signal was named without joining this list"
        );
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn signals_fit_pending_bitmap() {
        assert_eq!(NSIG, 32);
        for s in ALL_NAMED {
            assert!(s >= 1 && (s as usize) < NSIG);
        }
    }
}

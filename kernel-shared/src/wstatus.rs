// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Reading the status word of a reaped child (pre-Phase-7 chunk 8).
//!
//! PM hands a parent one `i32` at `callnr::PM_WAIT_STATUS_OFF`, in the layout
//! the C `W*` macros read: a child that exited has its exit code in bits 8..16
//! and nothing else set; a child a signal terminated has the signal's number in
//! the low seven bits and nothing above them. Until chunk 8 the second form did
//! not exist — a killed child was reaped with 0, which reads as `exit(0)` — so
//! every Rust parent here compared the word with one expected value and called
//! everything else "a wrong status". [`decode`] is the reading that tells the
//! two apart, in one place, for the parents that are not C: `userland/init` and
//! `userland/battery`. A C parent uses musl's `WIFEXITED` / `WIFSIGNALED`.
//!
//! The *encoding* is PM's (`servers/pm/src/mproc.rs`, `status_exited` and
//! `status_signaled`); the tests below hold this decoder to the same two
//! formulas.

/// What a status word says happened to the child.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum WaitStatus {
    /// The child called `exit`; the low byte of what it passed.
    Exited(i32),
    /// A signal terminated the child; its number, in `1..=0x7f`.
    Signaled(i32),
    /// Neither form: a bit set outside the exit-code byte together with one in
    /// it, the core-dump bit, or anything above bit 15. PM writes no such word;
    /// a parent that reads one prints it whole.
    Other,
}

/// Read a status word PM returned from `PM_WAIT`.
///
/// Strict in both directions: a word is an exit only when nothing but the
/// exit-code byte is set (so 0 is `Exited(0)`), and a death only when nothing
/// but the low seven bits is. A word that mixes the two is [`WaitStatus::Other`]
/// rather than whichever half a looser reading would have picked.
pub const fn decode(status: i32) -> WaitStatus {
    if status & !0xff00 == 0 {
        WaitStatus::Exited(status >> 8)
    } else if status & !0x7f == 0 {
        WaitStatus::Signaled(status)
    } else {
        WaitStatus::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::{NSIG, SIGABRT, SIGKILL, SIGSEGV, SIGTERM};

    /// PM's `status_exited`, spelled out again.
    fn exited(code: i32) -> i32 {
        (code & 0xff) << 8
    }

    /// PM's `status_signaled`, spelled out again.
    fn signaled(sig: i32) -> i32 {
        sig & 0x7f
    }

    #[test]
    fn every_exit_code_reads_back() {
        for code in 0..=0xff {
            assert_eq!(decode(exited(code)), WaitStatus::Exited(code));
        }
        // `exit(0)` is an exit, not a death by signal 0.
        assert_eq!(decode(0), WaitStatus::Exited(0));
    }

    #[test]
    fn every_signal_reads_back() {
        for sig in 1..NSIG as i32 {
            assert_eq!(decode(signaled(sig)), WaitStatus::Signaled(sig));
        }
        for sig in [SIGABRT, SIGKILL, SIGSEGV, SIGTERM] {
            assert_eq!(decode(sig), WaitStatus::Signaled(sig));
        }
        // The whole of the seven-bit field, not only the numbers PM raises.
        assert_eq!(decode(0x7f), WaitStatus::Signaled(0x7f));
    }

    #[test]
    fn a_death_is_never_read_as_an_exit() {
        // The defect this module exists for: SIGSEGV's status is 11, and a
        // reading of bits 8..16 alone calls that "exit code 0".
        assert_ne!(decode(SIGSEGV), WaitStatus::Exited(0));
        for sig in 1..NSIG as i32 {
            assert!(!matches!(decode(signaled(sig)), WaitStatus::Exited(_)));
        }
    }

    #[test]
    fn a_word_in_neither_form_is_other() {
        // Both halves set.
        assert_eq!(decode(exited(1) | SIGSEGV), WaitStatus::Other);
        // The core-dump bit.
        assert_eq!(decode(0x80 | SIGSEGV), WaitStatus::Other);
        assert_eq!(decode(0x80), WaitStatus::Other);
        // Anything above the exit-code byte, the sign bit included.
        assert_eq!(decode(0x1_0000), WaitStatus::Other);
        assert_eq!(decode(-1), WaitStatus::Other);
        assert_eq!(decode(i32::MIN), WaitStatus::Other);
    }
}

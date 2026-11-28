// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The console's input ring (slice 6.5, spec R3).
//!
//! Bytes the PL011 receives wait here until a `CDEV_READ` collects them. The
//! ring is plain data: no `unsafe`, no IPC, no register access, so every rule
//! below is pinned by a host test rather than by a boot.
//!
//! ## Why `peek` and `consume` are two calls
//!
//! A read is served in three steps: copy the oldest bytes out of the ring into
//! a staging buffer, hand them to the client with `SYS_SAFECOPY`, and only then
//! remove them. The copy can fail, with `EPERM` for a grant that does not
//! authorize it or `EFAULT` for a buffer that is not mapped, and a failed read
//! must **consume nothing** (spec R1): the bytes are still owed to whoever asks
//! next. A single `pop`-into-slice call could not express that, because by the
//! time the copy's result is known the bytes would already be gone. So
//! [`Ring::peek`] takes `&self` and cannot remove anything, and
//! [`Ring::consume`] is called with the count that was actually delivered.
//!
//! ## Why a full ring drops the newest byte
//!
//! When [`TTY_INPUT_MAX`] bytes are already waiting, [`Ring::push`] refuses the
//! new one, counts it in [`Ring::dropped`], and returns `false` (spec R3).
//! Overwriting the oldest instead would tear a hole in the front of what the
//! reader has not yet seen; dropping the newest keeps every byte already
//! buffered, in the order it arrived, and loses only the tail of a burst
//! nobody was reading fast enough to keep.
//!
//! ## The keyboard's way in, and the echo rule
//!
//! The ring has a second source since slice 6.8: the keyboard. TTY pulls key
//! records from the keyboard driver with `CDEV_READ` (decision K8; the walk is
//! `kbd_pull` in `main.rs`), and the three decisions of one pull are made
//! here, where a host test can see them:
//!
//! 1. [`pull_reply`] — what the driver's answer means: a batch of whole
//!    records, the `EAGAIN` that ends the walk, or a fault.
//! 2. [`keys_to_bytes`] — the records, through the keymap, as bytes.
//! 3. [`accept_keyboard`] — the bytes into the ring, and which of them are
//!    echoed (decision K10): a byte is shown only if the ring accepted it and
//!    [`echo_of`] passes it.
//!
//! And one more, over the first: [`pull_turn`] — what a whole turn of the walk
//! comes to, given that answer and whether the turn's grant was revoked.
//!
//! That leaves the binary's keyboard arm with the grant, the `SENDREC`, and
//! one `console_write` per pull. Serial input does not come this way and is
//! not echoed.

use minixrs_kernel_shared::callnr::CDEV_MAX_IO;
use minixrs_kernel_shared::error::EAGAIN;
use minixrs_kernel_shared::input::{KEY_EVENT_SIZE, KeyEvent};
use minixrs_tty::keymap::Keymap;

/// Capacity of the input ring in bytes.
///
/// Equal to `CDEV_MAX_IO` today, so one read can empty a full ring, but the two
/// are separate facts: this one bounds what may wait between reads, that one
/// bounds what a single request moves.
pub const TTY_INPUT_MAX: usize = 256;

/// A fixed-capacity byte FIFO.
///
/// `head` is the index of the oldest byte and `len` the number buffered; the
/// newest byte is at `head + len - 1`, wrapped. Both invariants,
/// `head < TTY_INPUT_MAX` and `len <= TTY_INPUT_MAX`, hold after every call.
pub struct Ring {
    buf: [u8; TTY_INPUT_MAX],
    head: usize,
    len: usize,
    dropped: u32,
}

/// `idx + by`, wrapped into `0..TTY_INPUT_MAX`.
///
/// Total over all of `usize`: both operands are reduced first, and the sum is
/// then formed by subtraction from the capacity, so there is no addition that
/// could wrap in a release build (`overflow-checks = false`) and panic under
/// `cargo test`.
const fn advance(idx: usize, by: usize) -> usize {
    let idx = idx % TTY_INPUT_MAX;
    let by = by % TTY_INPUT_MAX;
    // `idx < TTY_INPUT_MAX`, so `room` is in `1..=TTY_INPUT_MAX`.
    let room = TTY_INPUT_MAX - idx;
    if by < room {
        // No wrap: `idx + by`, written as a subtraction that cannot underflow
        // (`room - by` is in `1..=room`).
        TTY_INPUT_MAX - (room - by)
    } else {
        // Wrapped past the end: what is left of `by` after reaching it.
        by - room
    }
}

impl Ring {
    /// An empty ring. `const`, so it can initialize a `static` or sit in
    /// `main`'s frame without a runtime constructor.
    pub const fn new() -> Self {
        Self {
            buf: [0u8; TTY_INPUT_MAX],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    /// Append `b` as the newest byte. Returns whether it was stored.
    ///
    /// A full ring keeps what it has: the new byte is dropped, counted in
    /// [`Ring::dropped`] (saturating), and `false` comes back.
    pub fn push(&mut self, b: u8) -> bool {
        if self.len >= TTY_INPUT_MAX {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        // The slot one past the newest byte; `advance` is always in range.
        self.buf[advance(self.head, self.len)] = b;
        // `len < TTY_INPUT_MAX` was just checked, so this cannot saturate.
        self.len = self.len.saturating_add(1);
        true
    }

    /// Copy up to `out.len()` of the oldest bytes into `out`, oldest first,
    /// **without removing them**. Returns how many were copied.
    pub fn peek(&self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.len);
        for (i, dst) in out.iter_mut().take(n).enumerate() {
            // `i < n <= TTY_INPUT_MAX`, and `advance` reduces regardless.
            *dst = self.buf[advance(self.head, i)];
        }
        n
    }

    /// Remove the `min(n, len)` oldest bytes.
    pub fn consume(&mut self, n: usize) {
        let n = n.min(self.len);
        self.head = advance(self.head, n);
        self.len -= n;
    }

    /// Bytes buffered. Never more than [`TTY_INPUT_MAX`].
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether nothing is buffered.
    // Only the host tests ask today: the driver decides on `len` (see
    // `cdev::read_plan`). Kept as `len`'s companion rather than deleted.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes refused because the ring was full, saturating at `u32::MAX`.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }
}

/// The most bytes one keyboard pull can produce.
///
/// A pull is one `CDEV_READ` of at most `CDEV_MAX_IO` bytes of whole
/// `KeyEvent` records, and the keymap turns each record into at most one byte.
/// A caller that sizes its echo buffer with this constant can never have
/// [`accept_keyboard`] truncate the echo.
pub const KBD_PULL_BYTES_MAX: usize = CDEV_MAX_IO / KEY_EVENT_SIZE;

// A partial trailing record would make the bound above one too small.
const _: () = assert!(CDEV_MAX_IO.is_multiple_of(KEY_EVENT_SIZE));

/// What the keyboard driver's answer to one pull means (slice 6.8, decision
/// K8). See [`pull_reply`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PullReply {
    /// This many bytes of whole [`KeyEvent`] records were copied to the
    /// granted buffer: a multiple of [`KEY_EVENT_SIZE`], in
    /// `KEY_EVENT_SIZE..=CDEV_MAX_IO`. Take them and pull again.
    Records(usize),
    /// `EAGAIN`: the driver has nothing more, and has recorded TTY as the
    /// endpoint it notifies at the next key. The one quiet end of a walk.
    Drained,
    /// Zero or a negative errno other than `EAGAIN`, carried unchanged: the
    /// driver will not serve this read. The walk ends and the fault is
    /// reported.
    Refused(i32),
    /// A positive count no keyboard driver may answer — not a whole number of
    /// records, or more than was asked for. Nothing in the buffer is
    /// believed; the walk ends and the fault is reported.
    BadCount(i32),
}

/// Decide what the reply `m_type` of one keyboard `CDEV_READ` — for
/// `CDEV_MAX_IO` bytes — means.
///
/// Only two answers keep the keyboard alive: a whole batch of records, after
/// which TTY asks again, and `EAGAIN`, after which the driver owes TTY a
/// `NOTIFY`. Every other value ends the walk with the driver owing nothing,
/// so each is a fault to report rather than a state to wait in:
///
/// * `0` is EOF on the CDEV band and is never sent for a non-zero request by
///   a driver that can say `EAGAIN`. Reading it as "drained" would wait for a
///   notification nobody promised; reading it as "ask again" would spin.
/// * A count that is not a multiple of [`KEY_EVENT_SIZE`], or exceeds
///   `CDEV_MAX_IO`, is not something the staging buffer can hold as records.
///   That includes `NOTIFY_MESSAGE` (4096) arriving as a reply, the symptom
///   of the kernel defect slice 6.5 fixed.
pub const fn pull_reply(rc: i32) -> PullReply {
    if rc == EAGAIN {
        return PullReply::Drained;
    }
    if rc <= 0 {
        return PullReply::Refused(rc);
    }
    // `rc > 0`, so the cast is exact.
    let n = rc as usize;
    if n <= CDEV_MAX_IO && n.is_multiple_of(KEY_EVENT_SIZE) {
        PullReply::Records(n)
    } else {
        PullReply::BadCount(rc)
    }
}

/// The fault that ends a keyboard walk short of a quiet `EAGAIN`, as one
/// turn of it found it. `Display` is the tail of TTY's `kbd FAIL …` line, so
/// the spellings the forbidden marker's comment lists are held by a host
/// test.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PullFault {
    /// The `SENDREC` itself failed; there was no reply to read.
    Sendrec(i32),
    /// [`PullReply::Refused`], with the driver's answer.
    Refused(i32),
    /// [`PullReply::BadCount`], with the driver's answer.
    BadCount(i32),
    /// The grant on the staging buffer could not be revoked. It may still be
    /// live, and the pool's one slot is still taken, so the next turn's grant
    /// would be refused: the keyboard is over for the boot.
    Revoke(i32),
}

impl core::fmt::Display for PullFault {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::Sendrec(rc) => write!(f, "sendrec rc={rc}"),
            Self::Refused(rc) => write!(f, "pull rc={rc}"),
            Self::BadCount(rc) => write!(f, "pull count={rc}"),
            Self::Revoke(rc) => write!(f, "revoke rc={rc}"),
        }
    }
}

/// What one turn of the keyboard walk comes to. See [`pull_turn`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PullTurn {
    /// The bytes of whole records in the staging buffer, if the driver
    /// answered with any. They are taken whatever `fault` says: the driver
    /// has already consumed them on its side.
    pub records: Option<usize>,
    /// The fault to report, if the turn had one.
    pub fault: Option<PullFault>,
    /// Whether to go round again. Never with a `fault`, and never without
    /// `records`.
    pub again: bool,
}

/// Decide one turn of the keyboard walk from its two results: `answer`, the
/// `SENDREC`'s (`Ok` is the reply `m_type`, read through [`pull_reply`];
/// `Err` is the trap's own failure), and `revoked`, the result of revoking
/// the turn's grant afterwards.
///
/// The second matters on **every** answer, the quiet one included. A walk
/// that ends at `EAGAIN` with its grant still in the pool's one slot looks
/// healthy and is not: the next key's notification starts a walk whose first
/// grant is refused. So a failed revoke is a fault whatever the driver said,
/// and it always ends the walk.
///
/// When the answer is itself a fault, that one is reported and the revoke's
/// is not: a walk reports one fault, the first, and the pull's came first.
pub const fn pull_turn(answer: Result<i32, i32>, revoked: Result<(), i32>) -> PullTurn {
    let reply = match answer {
        Ok(rc) => pull_reply(rc),
        Err(rc) => {
            return PullTurn {
                records: None,
                fault: Some(PullFault::Sendrec(rc)),
                again: false,
            };
        }
    };
    let revoke_fault = match revoked {
        Ok(()) => None,
        Err(rc) => Some(PullFault::Revoke(rc)),
    };
    match reply {
        PullReply::Records(n) => PullTurn {
            records: Some(n),
            fault: revoke_fault,
            again: revoke_fault.is_none(),
        },
        PullReply::Drained => PullTurn {
            records: None,
            fault: revoke_fault,
            again: false,
        },
        PullReply::Refused(rc) => PullTurn {
            records: None,
            fault: Some(PullFault::Refused(rc)),
            again: false,
        },
        PullReply::BadCount(rc) => PullTurn {
            records: None,
            fault: Some(PullFault::BadCount(rc)),
            again: false,
        },
    }
}

/// Run one pull's records through the keymap; returns how many bytes they
/// typed, written to the front of `out` in order.
///
/// `records` is the pulled bytes: whole [`KeyEvent`] records, each decoded
/// and handed to [`Keymap::feed`]. A record types at most one byte, and many
/// type none — a release, a modifier, an unmapped key — so the result may be
/// `0` for a pull that was perfectly good. `keymap` carries the modifier
/// state from one pull to the next, which is why it is the caller's.
///
/// Total, for any slice. A trailing fragment shorter than one record is not a
/// record and is ignored. If `records` holds more than `out` has room for —
/// which a slice [`pull_reply`] accepted cannot — the bytes that do not fit
/// are lost, but every record is still fed, so the modifier state stays true.
pub fn keys_to_bytes(
    keymap: &mut Keymap,
    records: &[u8],
    out: &mut [u8; KBD_PULL_BYTES_MAX],
) -> usize {
    let mut n = 0usize;
    // The whole records; the remainder, a fragment, is not looked at.
    let (whole, _fragment) = records.as_chunks::<KEY_EVENT_SIZE>();
    for record in whole {
        let event = KeyEvent::decode(record);
        if let Some(byte) = keymap.feed(event.code, event.value)
            && let Some(slot) = out.get_mut(n)
        {
            *slot = byte;
            // Bounded by `out.len()`, so it cannot saturate.
            n = n.saturating_add(1);
        }
    }
    n
}

/// The echo rule (slice 6.8, decision K10): the byte to show for an input
/// byte, or `None` if it is not shown.
///
/// Printable ASCII (`0x20..=0x7E`) and `\n` echo as themselves. Nothing else
/// echoes: not `\r`, not Tab, not `ESC`, not Backspace's `0x7F`, no other
/// control byte and nothing at or above `0x80`. There is no `^X` notation and
/// no erase — those belong to the line discipline (Phase 7).
pub const fn echo_of(byte: u8) -> Option<u8> {
    match byte {
        b'\n' | 0x20..=0x7E => Some(byte),
        _ => None,
    }
}

/// What [`accept_keyboard`] did with one pull's bytes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct KbdAccepted {
    /// How many of the bytes the ring stored. The rest were dropped, and are
    /// counted in [`Ring::dropped`].
    pub arrived: usize,
    /// How many bytes were written to the front of the echo buffer.
    pub echo_len: usize,
}

/// Push the bytes one keyboard pull produced into `ring`, and collect in
/// `echo` the ones to show (K10).
///
/// Every byte of `bytes` is offered to the ring, in order. A byte is written
/// to `echo` only if the ring **accepted** it *and* [`echo_of`] says it is
/// shown — so the screen never shows input no reader will get. The echoed
/// bytes are `echo[..echo_len]`, in arrival order, ready for one
/// `console_write`.
///
/// **A short `echo` truncates the echo and nothing else.** Once it is full,
/// further bytes are still offered to the ring and still counted in
/// `arrived`; they are just not shown. Input is never refused for want of
/// somewhere to echo it, and nothing here panics. With `echo` at least
/// [`KBD_PULL_BYTES_MAX`] long, truncation cannot happen for one pull.
pub fn accept_keyboard(ring: &mut Ring, bytes: &[u8], echo: &mut [u8]) -> KbdAccepted {
    let mut arrived = 0usize;
    let mut echo_len = 0usize;
    for &byte in bytes {
        // Offered whatever came before it: a refused byte is counted by the
        // ring, and a later one may still fit only if a reader made room,
        // which cannot happen inside this call.
        if !ring.push(byte) {
            continue;
        }
        // Bounded by `bytes.len()`, so neither count can saturate.
        arrived = arrived.saturating_add(1);
        if let Some(shown) = echo_of(byte)
            && let Some(slot) = echo.get_mut(echo_len)
        {
            *slot = shown;
            echo_len = echo_len.saturating_add(1);
        }
    }
    KbdAccepted { arrived, echo_len }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::error::{EINVAL, EIO, ENXIO, EPERM};
    use minixrs_kernel_shared::input::{
        KEY_1, KEY_A, KEY_B, KEY_D, KEY_DOT, KEY_ENTER, KEY_I, KEY_K, KEY_LEFTSHIFT, KEY_M, KEY_N,
        KEY_PRESS, KEY_Q, KEY_R, KEY_RELEASE, KEY_S, KEY_SPACE, KEY_W, KEY_X, KeyEvent,
    };

    /// The evdev records one `send-key` of `text` produces, as a keyboard
    /// driver would serve them: press and release per key, Shift held around
    /// a key that needs it.
    fn records_for(keys: &[(u16, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        for &(code, shift) in keys {
            let mut ev = |code: u16, value: u8| {
                out.extend_from_slice(&KeyEvent { code, value }.encode());
            };
            if shift {
                ev(KEY_LEFTSHIFT, KEY_PRESS);
            }
            ev(code, KEY_PRESS);
            ev(code, KEY_RELEASE);
            if shift {
                ev(KEY_LEFTSHIFT, KEY_RELEASE);
            }
        }
        out
    }

    /// Review Focus 9, the decision half: only a whole, in-range batch of
    /// records is taken; only `EAGAIN` ends the walk quietly.
    #[test]
    fn pull_reply_takes_whole_record_batches_only() {
        for rc in 1..=(CDEV_MAX_IO as i32 + 64) {
            let whole = (rc as usize).is_multiple_of(KEY_EVENT_SIZE);
            let fits = rc as usize <= CDEV_MAX_IO;
            let want = if whole && fits {
                PullReply::Records(rc as usize)
            } else {
                PullReply::BadCount(rc)
            };
            assert_eq!(pull_reply(rc), want, "rc={rc}");
        }
        // The named edges, by hand.
        assert_eq!(pull_reply(4), PullReply::Records(4));
        assert_eq!(pull_reply(256), PullReply::Records(256));
        assert_eq!(pull_reply(3), PullReply::BadCount(3));
        assert_eq!(pull_reply(5), PullReply::BadCount(5));
        assert_eq!(pull_reply(255), PullReply::BadCount(255));
        assert_eq!(pull_reply(260), PullReply::BadCount(260));
        assert_eq!(pull_reply(i32::MAX), PullReply::BadCount(i32::MAX));
        // `NOTIFY_MESSAGE` read as a count — a notification delivered as the
        // reply — is a multiple of four and must still be refused.
        assert_eq!(pull_reply(4096), PullReply::BadCount(4096));
    }

    #[test]
    fn pull_reply_ends_the_walk_quietly_on_eagain_alone() {
        assert_eq!(pull_reply(EAGAIN), PullReply::Drained);
        // `0` is EOF on this band, and a keyboard has none: a fault, not an
        // empty ring — treating it as "drained" would leave the driver owing
        // no notification, and treating it as "ask again" would spin.
        assert_eq!(pull_reply(0), PullReply::Refused(0));
        for rc in [EIO, ENXIO, EPERM, EINVAL, -1, i32::MIN] {
            assert_ne!(rc, EAGAIN);
            assert_eq!(pull_reply(rc), PullReply::Refused(rc), "rc={rc}");
        }
    }

    /// Every answer the driver can give, one of each kind and the edges.
    const ANSWERS: [Result<i32, i32>; 12] = [
        Ok(4),
        Ok(8),
        Ok(CDEV_MAX_IO as i32),
        Ok(EAGAIN),
        Ok(0),
        Ok(EIO),
        Ok(EPERM),
        Ok(3),
        Ok(4096),
        Err(EIO),
        Err(-1),
        Err(EAGAIN),
    ];

    #[test]
    fn a_turn_with_a_clean_revoke_is_what_the_answer_says() {
        let turn = |answer| pull_turn(answer, Ok(()));
        let quiet = PullTurn {
            records: None,
            fault: None,
            again: false,
        };
        let faulted = |fault| PullTurn {
            fault: Some(fault),
            ..quiet
        };
        for n in [4, 8, CDEV_MAX_IO] {
            let want = PullTurn {
                records: Some(n),
                fault: None,
                again: true,
            };
            assert_eq!(turn(Ok(n as i32)), want, "n={n}");
        }
        assert_eq!(turn(Ok(EAGAIN)), quiet);
        assert_eq!(turn(Ok(0)), faulted(PullFault::Refused(0)));
        assert_eq!(turn(Ok(EIO)), faulted(PullFault::Refused(EIO)));
        assert_eq!(turn(Ok(3)), faulted(PullFault::BadCount(3)));
        assert_eq!(turn(Ok(4096)), faulted(PullFault::BadCount(4096)));
        // The trap's own failure is never read as a reply: `Err(EAGAIN)` is
        // not the quiet end.
        assert_eq!(turn(Err(EIO)), faulted(PullFault::Sendrec(EIO)));
        assert_eq!(turn(Err(EAGAIN)), faulted(PullFault::Sendrec(EAGAIN)));
    }

    /// The review finding this function exists for: the walk's last turn —
    /// `EAGAIN`, on every healthy walk — left the loop before the revoke's
    /// result was looked at, so a grant left in the pool's one slot was
    /// silent until the next key.
    #[test]
    fn a_failed_revoke_is_a_fault_on_every_answer_and_ends_the_walk() {
        for answer in ANSWERS {
            for rc in [EINVAL, EPERM, -1] {
                let turn = pull_turn(answer, Err(rc));
                assert!(turn.fault.is_some(), "{answer:?} revoke rc={rc}");
                assert!(!turn.again, "{answer:?} revoke rc={rc}");
            }
        }
        // The quiet end is not quiet.
        assert_eq!(
            pull_turn(Ok(EAGAIN), Err(EINVAL)),
            PullTurn {
                records: None,
                fault: Some(PullFault::Revoke(EINVAL)),
                again: false,
            }
        );
        // Records the driver has already consumed are still taken.
        assert_eq!(
            pull_turn(Ok(8), Err(EINVAL)),
            PullTurn {
                records: Some(8),
                fault: Some(PullFault::Revoke(EINVAL)),
                again: false,
            }
        );
    }

    #[test]
    fn a_turn_reports_the_pulls_fault_ahead_of_the_revokes() {
        assert_eq!(
            pull_turn(Ok(EIO), Err(EINVAL)).fault,
            Some(PullFault::Refused(EIO))
        );
        assert_eq!(
            pull_turn(Ok(3), Err(EINVAL)).fault,
            Some(PullFault::BadCount(3))
        );
        assert_eq!(
            pull_turn(Err(EIO), Err(EINVAL)).fault,
            Some(PullFault::Sendrec(EIO))
        );
    }

    #[test]
    fn a_turn_goes_round_only_with_records_and_no_fault() {
        for answer in ANSWERS {
            for revoked in [Ok(()), Err(EINVAL)] {
                let turn = pull_turn(answer, revoked);
                assert_eq!(
                    turn.again,
                    turn.records.is_some() && turn.fault.is_none(),
                    "{answer:?} {revoked:?}"
                );
            }
        }
    }

    /// The tails of `[diag tty] kbd FAIL …` as `tests/qemu-boot.forbidden`
    /// and the conventions list them.
    #[test]
    fn a_fault_is_spelled_as_the_fail_line_has_it() {
        assert_eq!(format!("{}", PullFault::Sendrec(-5)), "sendrec rc=-5");
        assert_eq!(format!("{}", PullFault::Refused(0)), "pull rc=0");
        assert_eq!(format!("{}", PullFault::Refused(-1)), "pull rc=-1");
        assert_eq!(format!("{}", PullFault::BadCount(4096)), "pull count=4096");
        assert_eq!(format!("{}", PullFault::Revoke(-22)), "revoke rc=-22");
    }

    #[test]
    fn keys_to_bytes_types_the_probe_with_its_shifts() {
        let records = records_for(&[
            (KEY_M, true),
            (KEY_I, false),
            (KEY_N, false),
            (KEY_I, false),
            (KEY_X, false),
            (KEY_DOT, false),
            (KEY_R, false),
            (KEY_S, false),
            (KEY_SPACE, false),
            (KEY_K, false),
            (KEY_B, false),
            (KEY_D, false),
            (KEY_1, true),
            (KEY_ENTER, false),
        ]);
        assert!(records.len() <= CDEV_MAX_IO);
        let mut keymap = Keymap::new();
        let mut out = [0xAAu8; KBD_PULL_BYTES_MAX];
        let n = keys_to_bytes(&mut keymap, &records, &mut out);
        assert_eq!(&out[..n], b"Minix.rs kbd!\n");
        assert!(out[n..].iter().all(|&b| b == 0xAA));
        // Every Shift was released again.
        assert_eq!(keymap, Keymap::new());
    }

    /// A pull that holds nothing but a modifier press types nothing, and the
    /// modifier is still held for the next pull — the keymap outlives a pull.
    #[test]
    fn keys_to_bytes_carries_modifiers_from_one_pull_to_the_next() {
        let mut keymap = Keymap::new();
        let mut out = [0xAAu8; KBD_PULL_BYTES_MAX];
        let shift_down = KeyEvent {
            code: KEY_LEFTSHIFT,
            value: KEY_PRESS,
        }
        .encode();
        assert_eq!(keys_to_bytes(&mut keymap, &shift_down, &mut out), 0);
        assert_eq!(out, [0xAA; KBD_PULL_BYTES_MAX]);
        let a = records_for(&[(KEY_A, false)]);
        assert_eq!(keys_to_bytes(&mut keymap, &a, &mut out), 1);
        assert_eq!(out[0], b'A');
    }

    #[test]
    fn keys_to_bytes_yields_nothing_for_releases_and_unmapped_codes() {
        let mut keymap = Keymap::new();
        let mut out = [0xAAu8; KBD_PULL_BYTES_MAX];
        let mut records = Vec::new();
        records.extend_from_slice(
            &KeyEvent {
                code: KEY_A,
                value: KEY_RELEASE,
            }
            .encode(),
        );
        // No key has this code.
        records.extend_from_slice(
            &KeyEvent {
                code: 0x2FF,
                value: KEY_PRESS,
            }
            .encode(),
        );
        // Not a press, a release or a repeat.
        records.extend_from_slice(
            &KeyEvent {
                code: KEY_A,
                value: 7,
            }
            .encode(),
        );
        assert_eq!(keys_to_bytes(&mut keymap, &records, &mut out), 0);
        assert_eq!(out, [0xAA; KBD_PULL_BYTES_MAX]);
    }

    /// The pad byte is not part of the record, and a trailing fragment is not
    /// a record: neither types anything nor disturbs what came before.
    #[test]
    fn keys_to_bytes_ignores_the_pad_byte_and_a_trailing_fragment() {
        let mut keymap = Keymap::new();
        let mut out = [0u8; KBD_PULL_BYTES_MAX];
        let mut records = KeyEvent {
            code: KEY_Q,
            value: KEY_PRESS,
        }
        .encode()
        .to_vec();
        records[3] = 0xFF;
        for extra in 0..KEY_EVENT_SIZE {
            let mut r = records.clone();
            // The start of a press of `w`, cut short.
            r.extend_from_slice(
                &KeyEvent {
                    code: KEY_W,
                    value: KEY_PRESS,
                }
                .encode()[..extra],
            );
            let mut keymap = keymap.clone();
            assert_eq!(keys_to_bytes(&mut keymap, &r, &mut out), 1, "extra={extra}");
            assert_eq!(out[0], b'q');
        }
        assert_eq!(keys_to_bytes(&mut keymap, &[], &mut out), 0);
    }

    /// The largest pull there is fills the buffer the constant sizes exactly,
    /// and a longer slice — which no pull can be — loses its tail's bytes but
    /// not its modifiers, and cannot write past the buffer.
    #[test]
    fn keys_to_bytes_fills_but_never_overruns_the_buffer() {
        let press_x = KeyEvent {
            code: KEY_X,
            value: KEY_PRESS,
        }
        .encode();
        let mut records = Vec::new();
        for _ in 0..KBD_PULL_BYTES_MAX {
            records.extend_from_slice(&press_x);
        }
        assert_eq!(records.len(), CDEV_MAX_IO);
        let mut keymap = Keymap::new();
        let mut out = [0u8; KBD_PULL_BYTES_MAX];
        assert_eq!(
            keys_to_bytes(&mut keymap, &records, &mut out),
            KBD_PULL_BYTES_MAX
        );
        assert_eq!(out, [b'x'; KBD_PULL_BYTES_MAX]);

        records.extend_from_slice(&press_x);
        records.extend_from_slice(
            &KeyEvent {
                code: KEY_LEFTSHIFT,
                value: KEY_PRESS,
            }
            .encode(),
        );
        let mut out = [0u8; KBD_PULL_BYTES_MAX];
        assert_eq!(
            keys_to_bytes(&mut keymap, &records, &mut out),
            KBD_PULL_BYTES_MAX
        );
        assert_eq!(out, [b'x'; KBD_PULL_BYTES_MAX]);
        // The Shift after the overflow was still seen.
        let a = records_for(&[(KEY_A, false)]);
        assert_eq!(keys_to_bytes(&mut keymap, &a, &mut out), 1);
        assert_eq!(out[0], b'A');
    }

    /// A ring with exactly `room` free slots, filled with a byte no test
    /// pushes.
    fn ring_with_room(room: usize) -> Ring {
        let mut r = Ring::new();
        for _ in 0..(TTY_INPUT_MAX - room) {
            assert!(r.push(0xEE));
        }
        r
    }

    /// Review Focus 12, the rule itself, over every byte.
    #[test]
    fn echo_of_is_printable_ascii_and_newline_only() {
        let mut shown = 0;
        for byte in 0..=u8::MAX {
            let want = match byte {
                b'\n' => Some(b'\n'),
                b' '..=b'~' => Some(byte),
                _ => None,
            };
            assert_eq!(echo_of(byte), want, "byte {byte:#04x}");
            if want.is_some() {
                shown += 1;
            }
        }
        // 95 printable characters and the newline.
        assert_eq!(shown, 96);
    }

    #[test]
    fn echo_of_refuses_each_named_control_byte() {
        for byte in [
            0x00u8, 0x03, 0x08, b'\t', b'\r', 0x1B, 0x1F, 0x7F, 0x80, 0xFF,
        ] {
            assert_eq!(echo_of(byte), None, "byte {byte:#04x}");
        }
        assert_eq!(echo_of(0x20), Some(0x20));
        assert_eq!(echo_of(0x7E), Some(0x7E));
        assert_eq!(echo_of(0x0A), Some(0x0A));
    }

    #[test]
    fn accepted_echoable_bytes_are_collected_in_order() {
        let mut r = Ring::new();
        let mut echo = [0xAAu8; KBD_PULL_BYTES_MAX];
        let got = accept_keyboard(&mut r, b"Minix.rs kbd!\n", &mut echo);
        assert_eq!(
            got,
            KbdAccepted {
                arrived: 14,
                echo_len: 14
            }
        );
        assert_eq!(&echo[..got.echo_len], b"Minix.rs kbd!\n");
        // Nothing past the echoed bytes was written.
        assert!(echo[got.echo_len..].iter().all(|&b| b == 0xAA));
        assert_eq!(contents(&r), b"Minix.rs kbd!\n");
        assert_eq!(r.dropped(), 0);
    }

    /// Review Focus 12: a byte the ring dropped is not echoed.
    #[test]
    fn a_full_ring_echoes_nothing_and_counts_nothing_as_arrived() {
        let mut r = ring_with_room(0);
        let before = contents(&r);
        let mut echo = [0xAAu8; KBD_PULL_BYTES_MAX];
        let got = accept_keyboard(&mut r, b"abc\n", &mut echo);
        assert_eq!(
            got,
            KbdAccepted {
                arrived: 0,
                echo_len: 0
            }
        );
        assert_eq!(echo, [0xAA; KBD_PULL_BYTES_MAX]);
        // Each refused byte was offered, and counted.
        assert_eq!(r.dropped(), 4);
        assert_eq!(contents(&r), before);
    }

    #[test]
    fn a_ring_with_room_for_k_of_n_takes_and_echoes_exactly_the_first_k() {
        let input = b"abcdefgh";
        for k in 0..=input.len() {
            let mut r = ring_with_room(k);
            let mut echo = [0xAAu8; KBD_PULL_BYTES_MAX];
            let got = accept_keyboard(&mut r, input, &mut echo);
            assert_eq!(got.arrived, k, "k={k}");
            assert_eq!(&echo[..got.echo_len], &input[..k], "k={k}");
            assert_eq!(r.dropped() as usize, input.len() - k, "k={k}");
            assert_eq!(r.len(), TTY_INPUT_MAX);
            let held = contents(&r);
            assert_eq!(&held[TTY_INPUT_MAX - k..], &input[..k], "k={k}");
        }
    }

    /// The dropped tail holds echoable bytes and the accepted head does not:
    /// neither half of "accepted and echoable" suffices alone.
    #[test]
    fn a_dropped_echoable_byte_after_accepted_silent_ones_is_not_echoed() {
        let mut r = ring_with_room(2);
        let mut echo = [0xAAu8; KBD_PULL_BYTES_MAX];
        let got = accept_keyboard(&mut r, &[0x7F, 0x1B, b'x', b'y'], &mut echo);
        assert_eq!(
            got,
            KbdAccepted {
                arrived: 2,
                echo_len: 0
            }
        );
        assert_eq!(echo, [0xAA; KBD_PULL_BYTES_MAX]);
        assert_eq!(r.dropped(), 2);
    }

    #[test]
    fn accepted_bytes_that_do_not_echo_arrive_but_are_not_shown() {
        let mut r = Ring::new();
        let mut echo = [0xAAu8; KBD_PULL_BYTES_MAX];
        let input = [
            b'a', 0x7F, b'b', b'\r', 0x03, b'\t', 0x1B, b'c', b'\n', 0x00,
        ];
        let got = accept_keyboard(&mut r, &input, &mut echo);
        assert_eq!(got.arrived, input.len());
        assert_eq!(&echo[..got.echo_len], b"abc\n");
        // The reader gets all of it, silent bytes included.
        assert_eq!(contents(&r), input);
    }

    #[test]
    fn an_empty_pull_does_nothing() {
        let mut r = Ring::new();
        let mut echo = [0xAAu8; 4];
        let got = accept_keyboard(&mut r, &[], &mut echo);
        assert_eq!(
            got,
            KbdAccepted {
                arrived: 0,
                echo_len: 0
            }
        );
        assert!(r.is_empty());
        assert_eq!(echo, [0xAA; 4]);
    }

    /// A short echo buffer truncates the echo; the input still arrives.
    #[test]
    fn an_echo_buffer_smaller_than_the_input_truncates_and_cannot_overflow() {
        let input = b"abcdefgh";
        for cap in 0..=input.len() {
            let mut r = Ring::new();
            let mut echo = [0xAAu8; 8];
            let got = accept_keyboard(&mut r, input, &mut echo[..cap]);
            assert_eq!(got.arrived, input.len(), "cap={cap}");
            assert_eq!(got.echo_len, cap, "cap={cap}");
            assert_eq!(&echo[..cap], &input[..cap], "cap={cap}");
            assert!(echo[cap..].iter().all(|&b| b == 0xAA), "cap={cap}");
            assert_eq!(contents(&r), input, "cap={cap}");
            assert_eq!(r.dropped(), 0, "cap={cap}");
        }
    }

    /// Silent bytes take no room in the echo buffer, so they do not bring the
    /// truncation forward.
    #[test]
    fn silent_bytes_use_no_echo_room() {
        let mut r = Ring::new();
        let mut echo = [0xAAu8; 2];
        let got = accept_keyboard(&mut r, &[0x7F, 0x1B, b'a', 0x00, b'b', b'c'], &mut echo);
        assert_eq!(
            got,
            KbdAccepted {
                arrived: 6,
                echo_len: 2
            }
        );
        assert_eq!(&echo, b"ab");
    }

    /// The largest pull there is, into the buffer the constant sizes: every
    /// byte echoed, none truncated.
    #[test]
    fn a_maximal_pull_fits_the_buffer_the_constant_sizes() {
        assert_eq!(KBD_PULL_BYTES_MAX, 64);
        let input = [b'x'; KBD_PULL_BYTES_MAX];
        let mut r = Ring::new();
        let mut echo = [0u8; KBD_PULL_BYTES_MAX];
        let got = accept_keyboard(&mut r, &input, &mut echo);
        assert_eq!(
            got,
            KbdAccepted {
                arrived: KBD_PULL_BYTES_MAX,
                echo_len: KBD_PULL_BYTES_MAX
            }
        );
        assert_eq!(echo, input);
    }

    /// A ring whose `head` sits at `at`, reached through the public API only:
    /// push `at` bytes and consume them.
    fn ring_with_head_at(at: usize) -> Ring {
        let mut r = Ring::new();
        for _ in 0..at {
            assert!(r.push(0xEE));
        }
        r.consume(at);
        assert!(r.is_empty());
        assert_eq!(r.head, at % TTY_INPUT_MAX);
        r
    }

    /// Everything buffered, oldest first, without disturbing the ring.
    fn contents(r: &Ring) -> Vec<u8> {
        let mut out = [0u8; TTY_INPUT_MAX];
        let n = r.peek(&mut out);
        out[..n].to_vec()
    }

    #[test]
    fn a_new_ring_is_empty() {
        let r = Ring::new();
        assert_eq!(r.len(), 0);
        assert!(r.is_empty());
        assert_eq!(r.dropped(), 0);
        let mut out = [0xAAu8; 8];
        assert_eq!(r.peek(&mut out), 0);
        // Nothing was copied, so nothing was written.
        assert_eq!(out, [0xAA; 8]);
    }

    #[test]
    fn push_then_peek_returns_bytes_oldest_first() {
        let mut r = Ring::new();
        for &b in b"abc" {
            assert!(r.push(b));
        }
        assert_eq!(r.len(), 3);
        assert!(!r.is_empty());
        let mut out = [0u8; 8];
        assert_eq!(r.peek(&mut out), 3);
        assert_eq!(&out[..3], b"abc");
    }

    #[test]
    fn peek_copies_no_more_than_the_slice_holds() {
        let mut r = Ring::new();
        for &b in b"abcdef" {
            r.push(b);
        }
        let mut out = [0u8; 4];
        assert_eq!(r.peek(&mut out), 4);
        assert_eq!(&out, b"abcd");
        // An empty slice is legal and copies nothing.
        assert_eq!(r.peek(&mut []), 0);
    }

    /// Review Focus 1, and the host half of mutation 7: a `SYS_SAFECOPY` that
    /// fails after the peek must leave every byte where it was.
    #[test]
    fn peek_does_not_consume() {
        let mut r = Ring::new();
        for &b in b"hello" {
            r.push(b);
        }
        let mut first = [0u8; 8];
        let mut second = [0u8; 8];
        assert_eq!(r.peek(&mut first), 5);
        assert_eq!(r.len(), 5);
        assert_eq!(r.peek(&mut second), 5);
        assert_eq!(first, second);
        assert_eq!(&first[..5], b"hello");
    }

    #[test]
    fn consume_removes_the_oldest_and_keeps_the_rest_in_order() {
        let mut r = Ring::new();
        for &b in b"abcdef" {
            r.push(b);
        }
        r.consume(2);
        assert_eq!(r.len(), 4);
        assert_eq!(contents(&r), b"cdef");
        r.consume(0);
        assert_eq!(contents(&r), b"cdef");
        r.consume(4);
        assert!(r.is_empty());
    }

    /// The served-read sequence: peek a short count, deliver it, consume
    /// exactly that count, and the remainder is what the next read sees.
    #[test]
    fn peek_then_consume_of_a_short_count_leaves_the_remainder() {
        let mut r = Ring::new();
        for &b in b"minix.rs" {
            r.push(b);
        }
        let mut out = [0u8; 5];
        let n = r.peek(&mut out);
        assert_eq!(&out[..n], b"minix");
        r.consume(n);
        assert_eq!(contents(&r), b".rs");
    }

    #[test]
    fn consume_of_more_than_is_buffered_empties_the_ring_and_no_more() {
        for n in [4usize, TTY_INPUT_MAX, TTY_INPUT_MAX + 1, usize::MAX] {
            let mut r = Ring::new();
            for &b in b"abc" {
                r.push(b);
            }
            r.consume(n);
            assert_eq!(r.len(), 0, "consume({n})");
            assert!(r.is_empty());
            // Still a working ring afterwards, with its invariants intact.
            assert!(r.head < TTY_INPUT_MAX, "consume({n})");
            assert!(r.push(b'z'));
            assert_eq!(contents(&r), b"z");
        }
    }

    #[test]
    fn consume_on_an_empty_ring_is_a_no_op() {
        let mut r = Ring::new();
        r.consume(1);
        r.consume(usize::MAX);
        assert_eq!(r.len(), 0);
        assert_eq!(r.head, 0);
    }

    /// Review Focus 2: with `head` on the last index, the second byte pushed
    /// lands at index 0 and a peek has to read across the end of the array.
    #[test]
    fn push_and_peek_wrap_across_the_end_of_the_array() {
        let mut r = ring_with_head_at(TTY_INPUT_MAX - 1);
        for &b in b"wxyz" {
            assert!(r.push(b));
        }
        assert_eq!(r.len(), 4);
        // Where the bytes physically are: one at the last index, three wrapped.
        assert_eq!(r.buf[TTY_INPUT_MAX - 1], b'w');
        assert_eq!(&r.buf[..3], b"xyz");
        assert_eq!(contents(&r), b"wxyz");

        // Consuming across the wrap leaves `head` in range and the order intact.
        r.consume(2);
        assert_eq!(r.head, 1);
        assert_eq!(contents(&r), b"yz");
    }

    #[test]
    fn a_ring_filled_from_the_last_index_holds_a_full_capacity_in_order() {
        let mut r = ring_with_head_at(TTY_INPUT_MAX - 1);
        for i in 0..TTY_INPUT_MAX {
            assert!(r.push(i as u8), "push {i}");
        }
        assert_eq!(r.len(), TTY_INPUT_MAX);
        let want: Vec<u8> = (0..TTY_INPUT_MAX).map(|i| i as u8).collect();
        assert_eq!(contents(&r), want);
        // Full, and wrapped: the next push is refused.
        assert!(!r.push(0xFF));
        assert_eq!(contents(&r), want);
    }

    /// Review Focus 2 and spec R3: the reader's unread bytes survive a burst.
    #[test]
    fn a_full_ring_drops_the_newest_and_keeps_what_it_had_in_order() {
        let mut r = Ring::new();
        for i in 0..TTY_INPUT_MAX {
            assert!(r.push(i as u8), "push {i}");
        }
        let before = contents(&r);
        assert_eq!(before.len(), TTY_INPUT_MAX);

        assert!(!r.push(0xAB));
        assert!(!r.push(0xCD));
        assert_eq!(r.dropped(), 2);
        assert_eq!(r.len(), TTY_INPUT_MAX);
        assert_eq!(contents(&r), before);

        // Room made by a read is usable again, and the dropped bytes are gone
        // for good rather than reappearing.
        r.consume(1);
        assert!(r.push(0xEF));
        assert_eq!(r.dropped(), 2);
        let after = contents(&r);
        assert_eq!(after[..TTY_INPUT_MAX - 1], before[1..]);
        assert_eq!(after[TTY_INPUT_MAX - 1], 0xEF);
    }

    #[test]
    fn a_stored_byte_is_not_counted_as_dropped() {
        let mut r = Ring::new();
        for i in 0..TTY_INPUT_MAX {
            r.push(i as u8);
        }
        assert_eq!(r.dropped(), 0);
    }

    /// Review Focus 2: over several laps of pushes and uneven reads, with
    /// overflows mixed in, `len` and `head` never leave their ranges and the
    /// bytes come out in the order they went in.
    #[test]
    fn len_never_exceeds_the_capacity() {
        let mut r = Ring::new();
        let mut model: std::collections::VecDeque<u8> = std::collections::VecDeque::new();
        let mut next = 0u8;
        for round in 0..(TTY_INPUT_MAX * 5) {
            // Push more than is read in most rounds, so the ring fills and
            // overflows repeatedly.
            for _ in 0..(round % 7) {
                let stored = r.push(next);
                assert_eq!(stored, model.len() < TTY_INPUT_MAX, "round {round}");
                if stored {
                    model.push_back(next);
                }
                next = next.wrapping_add(1);
                assert_eq!(r.len().min(TTY_INPUT_MAX), r.len(), "round {round}");
            }
            let take = round % 5;
            r.consume(take);
            for _ in 0..take.min(model.len()) {
                model.pop_front();
            }
            assert_eq!(r.len(), model.len(), "round {round}");
            assert_eq!(r.len().min(TTY_INPUT_MAX), r.len(), "round {round}");
            assert_eq!(r.head.min(TTY_INPUT_MAX - 1), r.head, "round {round}");
            assert_eq!(contents(&r), Vec::from(model.clone()), "round {round}");
        }
        // The loop is only a proof if it actually overflowed.
        assert_ne!(r.dropped(), 0);
    }

    /// Four thousand million pushes is not a unit test, so start the counter
    /// one short of its ceiling.
    #[test]
    fn the_dropped_counter_saturates() {
        let mut r = Ring::new();
        for i in 0..TTY_INPUT_MAX {
            r.push(i as u8);
        }
        r.dropped = u32::MAX - 1;
        assert!(!r.push(1));
        assert_eq!(r.dropped(), u32::MAX);
        assert!(!r.push(2));
        assert_eq!(r.dropped(), u32::MAX);
        assert_eq!(r.len(), TTY_INPUT_MAX);
    }

    /// `rust-style.md`: release builds do not check overflow, so the index
    /// helper gets the extreme operands explicitly.
    #[test]
    fn advance_wraps_and_is_total_over_usize() {
        assert_eq!(advance(0, 0), 0);
        assert_eq!(advance(0, 1), 1);
        assert_eq!(advance(10, 20), 30);
        assert_eq!(advance(TTY_INPUT_MAX - 1, 0), TTY_INPUT_MAX - 1);
        assert_eq!(advance(TTY_INPUT_MAX - 1, 1), 0);
        assert_eq!(advance(TTY_INPUT_MAX - 1, 2), 1);
        assert_eq!(advance(TTY_INPUT_MAX - 2, 1), TTY_INPUT_MAX - 1);
        assert_eq!(advance(5, TTY_INPUT_MAX), 5);
        assert_eq!(
            advance(TTY_INPUT_MAX - 1, TTY_INPUT_MAX - 1),
            TTY_INPUT_MAX - 2
        );
        for (idx, by) in [
            (usize::MAX, usize::MAX),
            (usize::MAX, 0),
            (0, usize::MAX),
            (TTY_INPUT_MAX - 1, usize::MAX),
        ] {
            let got = advance(idx, by);
            assert!(got < TTY_INPUT_MAX, "advance({idx}, {by}) = {got}");
            assert_eq!(
                got as u128,
                (idx as u128 + by as u128) % TTY_INPUT_MAX as u128,
                "advance({idx}, {by})"
            );
        }
    }
}

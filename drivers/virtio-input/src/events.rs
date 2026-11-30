// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! What the keyboard does with an event, with no device and no IPC in it
//! (slice 6.8, spec K6): decoding one used buffer, the ring of key records
//! waiting for TTY, how one `CDEV_READ` is answered, and who may ask.
//! `main.rs` does the queue calls, the copies and the replies, and asks this
//! module what each one is allowed to be. No `unsafe`; host-tested.
//!
//! ## From a used buffer to a record
//!
//! The device fills one 8-byte event buffer per event and returns it through
//! `eventq`. [`decode_used`] turns the used length and those 8 bytes into a
//! [`Decoded`]: a [`KeyEvent`] for an `EV_KEY` event, a discard for everything
//! else, or a fault for a used length that is not exactly 8. A fault breaks
//! the device; the buffer is not re-posted.
//!
//! ## Why `peek` and `consume_bytes` are two calls
//!
//! A read is served in three steps, as in TTY's byte ring: copy the oldest
//! records out of the ring into a staging buffer, hand them to the caller with
//! `SYS_SAFECOPY`, and only then remove them. A copy the kernel refuses must
//! **consume nothing** — the records are still owed to the next read — so
//! [`KeyRing::peek`] takes `&self` and cannot remove anything, and
//! [`KeyRing::consume_bytes`] is called with the count that was delivered.
//! [`deliver`] is those three steps in that order with the copy passed in, so
//! that a host test can refuse it: no boot can.
//!
//! ## Why a full ring drops the newest record
//!
//! When [`KEY_RING_RECORDS`] records are waiting, [`KeyRing::push`] refuses
//! the new one, counts it in [`KeyRing::dropped`] and returns `false`.
//! Overwriting the oldest would tear a hole in the front of what TTY has not
//! yet read; dropping the newest keeps every record already buffered, in the
//! order it arrived. (What can be lost that way is a key *release*, which
//! leaves a modifier held in TTY's keymap until the key is pressed again; that
//! takes 64 unread records, with TTY pulling on every notification.)
//!
//! ## Whole records only
//!
//! Everything that crosses to TTY is a multiple of [`KEY_EVENT_SIZE`] bytes.
//! The ring is counted in records, [`KeyRing::peek`] copies whole records, and
//! [`kbd_read_plan`] rounds a read down to whole records and refuses one too
//! short to hold any.

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

use crate::bringup::{EVENT_BUFS_MAX, VIRTIO_INPUT_EVENT_SIZE};
use minixrs_driver_rt::cdev;
use minixrs_kernel_shared::callnr::CDEV_MAX_IO;
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::OK;
use minixrs_kernel_shared::input::{EV_KEY, KEY_EVENT_SIZE, KeyEvent};

/// Capacity of the record ring, in records.
///
/// `KEY_RING_RECORDS * KEY_EVENT_SIZE` equals `CDEV_MAX_IO` today, so one read
/// can empty a full ring, but the two are separate facts: this one bounds what
/// may wait between reads, that one bounds what a single request moves.
pub const KEY_RING_RECORDS: usize = 64;

// `kbd_read_plan` rounds `min(want, buffered, CDEV_MAX_IO)` down to whole
// records; with the clamp itself a whole number of records, a full staging
// buffer never ends in a partial one.
const _: () = assert!(CDEV_MAX_IO.is_multiple_of(KEY_EVENT_SIZE));
// `KeyRing::len_bytes` multiplies without a check; this is why it may.
const _: () = assert!(KEY_RING_RECORDS <= usize::MAX / KEY_EVENT_SIZE);

/// What one used element of `eventq` turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoded {
    /// An `EV_KEY` event: a record for the ring. The buffer is re-posted.
    Key(KeyEvent),
    /// An event the keyboard does not serve — `EV_SYN`, any other type, or an
    /// `EV_KEY` whose value does not fit a record. Nothing is stored; the
    /// buffer is re-posted.
    Discard,
    /// The device returned a buffer with a used length that is not exactly
    /// [`VIRTIO_INPUT_EVENT_SIZE`]. The caller breaks the device and does
    /// **not** re-post the buffer (spec K6).
    Fault,
}

/// Decode one used element: `used_len` is the length the device reported for
/// it and `raw` the [`VIRTIO_INPUT_EVENT_SIZE`] bytes read from its buffer —
/// `type` (`u16` LE), `code` (`u16` LE), `value` (`u32` LE).
///
/// - `used_len != 8` is [`Decoded::Fault`], decided **before** `raw` is looked
///   at: with any other length the buffer does not hold one event, and what is
///   in it is not to be believed. A short one would be decoded from stale
///   bytes; a zero-length one, re-posted, is how a device makes a driver spin.
/// - `EV_KEY` with `value <= 255` is [`Decoded::Key`]. evdev defines 0
///   (release), 1 (press) and 2 (repeat); the others that fit are carried
///   unchanged, as [`KeyEvent::value`] documents, for the keymap to ignore.
/// - `EV_KEY` with `value > 255` is [`Decoded::Discard`]. A record's `value`
///   is a `u8`, and truncating would turn, say, 256 into a release and 257
///   into a press — inventing a key event the device never sent. No such value
///   means anything in evdev, so the event is dropped whole.
/// - Every other event type is [`Decoded::Discard`].
pub fn decode_used(used_len: u32, raw: &[u8; VIRTIO_INPUT_EVENT_SIZE]) -> Decoded {
    if usize::try_from(used_len) != Ok(VIRTIO_INPUT_EVENT_SIZE) {
        return Decoded::Fault;
    }
    let [t0, t1, c0, c1, v0, v1, v2, v3] = *raw;
    if u16::from_le_bytes([t0, t1]) != EV_KEY {
        return Decoded::Discard;
    }
    match u8::try_from(u32::from_le_bytes([v0, v1, v2, v3])) {
        Ok(value) => Decoded::Key(KeyEvent {
            code: u16::from_le_bytes([c0, c1]),
            value,
        }),
        Err(_) => Decoded::Discard,
    }
}

/// A fixed-capacity FIFO of key records.
///
/// `head` is the index of the oldest record and `len` the number buffered; the
/// newest is at `head + len - 1`, wrapped. Both invariants,
/// `head < KEY_RING_RECORDS` and `len <= KEY_RING_RECORDS`, hold after every
/// call.
pub struct KeyRing {
    buf: [KeyEvent; KEY_RING_RECORDS],
    head: usize,
    len: usize,
    dropped: u32,
}

/// `idx + by`, wrapped into `0..KEY_RING_RECORDS`.
///
/// Total over all of `usize`, exactly as `drivers/tty/src/input.rs`'s is: both
/// operands are reduced first, and the sum is then formed by subtraction from
/// the capacity, so there is no addition that could wrap in a release build
/// (`overflow-checks = false`) and panic under `cargo test`.
const fn advance(idx: usize, by: usize) -> usize {
    let idx = idx % KEY_RING_RECORDS;
    let by = by % KEY_RING_RECORDS;
    // `idx < KEY_RING_RECORDS`, so `room` is in `1..=KEY_RING_RECORDS`.
    let room = KEY_RING_RECORDS - idx;
    if by < room {
        // No wrap: `idx + by`, written as a subtraction that cannot underflow
        // (`room - by` is in `1..=room`).
        KEY_RING_RECORDS - (room - by)
    } else {
        // Wrapped past the end: what is left of `by` after reaching it.
        by - room
    }
}

impl KeyRing {
    /// An empty ring. `const`, so it can sit in `main`'s frame without a
    /// runtime constructor.
    pub const fn new() -> Self {
        Self {
            buf: [KeyEvent { code: 0, value: 0 }; KEY_RING_RECORDS],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    /// Append `event` as the newest record. Returns whether it was stored.
    ///
    /// A full ring keeps what it has: the new record is dropped, counted in
    /// [`KeyRing::dropped`] (saturating), and `false` comes back.
    pub fn push(&mut self, event: KeyEvent) -> bool {
        if self.len >= KEY_RING_RECORDS {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        // The slot one past the newest record; `advance` is always in range.
        self.buf[advance(self.head, self.len)] = event;
        // `len < KEY_RING_RECORDS` was just checked, so this cannot saturate.
        self.len = self.len.saturating_add(1);
        true
    }

    /// Bytes buffered: [`KEY_EVENT_SIZE`] for each record, so always a
    /// multiple of it and never more than `KEY_RING_RECORDS * KEY_EVENT_SIZE`.
    /// This is the `buffered` that [`kbd_read_plan`] takes.
    pub fn len_bytes(&self) -> usize {
        // `len <= KEY_RING_RECORDS`, and the product of the two constants
        // is asserted above to fit.
        self.len.saturating_mul(KEY_EVENT_SIZE)
    }

    /// Whether nothing is buffered.
    // The tests' reader; the driver asks `len_bytes`, which `kbd_read_plan`
    // takes.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copy the oldest records into `out`, encoded, oldest first, **without
    /// removing them**. Returns how many **bytes** were written — always a
    /// multiple of [`KEY_EVENT_SIZE`].
    ///
    /// Only whole records are copied: as many as are buffered and `out` has
    /// room for. If `out.len()` is not a multiple of [`KEY_EVENT_SIZE`] its
    /// last one to three bytes are left untouched, and an `out` shorter than
    /// one record gets nothing.
    pub fn peek(&self, out: &mut [u8]) -> usize {
        // `as_chunks_mut` leaves a trailing partial record out of `slots`.
        let (slots, _) = out.as_chunks_mut::<KEY_EVENT_SIZE>();
        let n = slots.len().min(self.len);
        for (i, slot) in slots.iter_mut().take(n).enumerate() {
            // `i < n <= KEY_RING_RECORDS`, and `advance` reduces regardless.
            *slot = self.buf[advance(self.head, i)].encode();
        }
        // `n <= KEY_RING_RECORDS`, as in `len_bytes`.
        n.saturating_mul(KEY_EVENT_SIZE)
    }

    /// Remove the records that `n` bytes hold: the `min(n / KEY_EVENT_SIZE,
    /// buffered)` oldest.
    ///
    /// `n` is the byte count a read delivered, which [`kbd_read_plan`] makes a
    /// whole number of records. **An `n` that is not a multiple of
    /// [`KEY_EVENT_SIZE`] is rounded down**: a record is removed only if all
    /// of it was delivered, so the remainder consumes nothing (and an `n`
    /// below one record is a no-op). An `n` beyond what is buffered empties
    /// the ring and no more. Never panics.
    pub fn consume_bytes(&mut self, n: usize) {
        let records = (n / KEY_EVENT_SIZE).min(self.len);
        self.head = advance(self.head, records);
        self.len -= records;
    }

    /// Records refused because the ring was full, saturating at `u32::MAX`.
    // The loss is counted, as spec K6 asks, and nothing in the driver prints
    // the count: the spec names no line for it. The tests read it.
    #[allow(dead_code)]
    pub fn dropped(&self) -> u32 {
        self.dropped
    }
}

impl Default for KeyRing {
    fn default() -> Self {
        Self::new()
    }
}

/// What the driver does with one validated `CDEV_READ` of the keyboard (spec
/// K6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KbdReadPlan {
    /// A zero-length read: reply `0` and touch nothing.
    Zero,
    /// A non-zero read too short to hold one record: reply `EINVAL`.
    Short,
    /// The device is broken, so no key can ever arrive: reply `EIO`.
    Stopped,
    /// No record is buffered: record the caller as the waiter and reply
    /// `EAGAIN`.
    Empty,
    /// Copy this many bytes of the oldest records to the caller, then consume
    /// them. Never `0`, always a multiple of [`KEY_EVENT_SIZE`], never more
    /// than `CDEV_MAX_IO`.
    Copy(usize),
}

/// Decide how a `CDEV_READ` of the keyboard that passed
/// `driver-rt::cdev::validate_read` with `want` is answered, given how many
/// bytes are `buffered` ([`KeyRing::len_bytes`]) and whether the device is
/// still working (`device_ok`; `false` once the driver has marked it broken).
///
/// The order is `driver-rt::cdev::read_plan`'s — which this calls — with one
/// check added:
///
/// 1. `want == 0` is [`KbdReadPlan::Zero`], before anything else: a
///    zero-length read is `0`, never `EINVAL`, `EIO` or `EAGAIN`, and records
///    no waiter.
/// 2. `0 < want < KEY_EVENT_SIZE` is [`KbdReadPlan::Short`].
/// 3. A broken device is [`KbdReadPlan::Stopped`], before the ring is looked
///    at: records buffered when the device broke are not handed out.
/// 4. No whole record buffered is [`KbdReadPlan::Empty`].
/// 5. Otherwise [`KbdReadPlan::Copy`] of `min(want, buffered, CDEV_MAX_IO)`
///    rounded **down** to a multiple of [`KEY_EVENT_SIZE`].
///
/// **Why `Short` sits after `Zero` and before `Stopped` and `Empty`.** It is a
/// fact about the request alone — no state of the device or the ring could
/// make a three-byte read of four-byte records succeed — so it belongs with
/// the validator's `EINVAL`s, which every driver answers before it consults
/// its device (a malformed request to a broken `virtio-console` is `EINVAL`,
/// not `EIO`). The same request then gets the same answer whenever it is sent,
/// and a caller fixing its length learns about the device next. It **must**
/// precede `Empty`: `EAGAIN` records the caller as the waiter and promises a
/// `NOTIFY`, and a caller woken by it would re-send the same too-short read —
/// to hear `EAGAIN` again with nothing buffered, or, with a record waiting, an
/// answer that could only be a zero-byte copy. It comes after `Zero` because
/// `driver-rt::cdev` answers a zero-length read before everything else, and a
/// length of zero is not "too short": it asks for nothing and gets it.
pub fn kbd_read_plan(want: usize, buffered: usize, device_ok: bool) -> KbdReadPlan {
    if want != 0 && want < KEY_EVENT_SIZE {
        return KbdReadPlan::Short;
    }
    match cdev::read_plan(want, buffered, device_ok) {
        cdev::ReadPlan::Zero => KbdReadPlan::Zero,
        cdev::ReadPlan::Stopped => KbdReadPlan::Stopped,
        cdev::ReadPlan::Empty => KbdReadPlan::Empty,
        // `n` is `min(want, buffered, CDEV_MAX_IO)`; drop the partial record
        // at its end. `n % KEY_EVENT_SIZE <= n`, so this cannot underflow.
        cdev::ReadPlan::Copy(n) => match n - n % KEY_EVENT_SIZE {
            0 => KbdReadPlan::Empty,
            whole => KbdReadPlan::Copy(whole),
        },
    }
}

/// [`deliver`] could not fill its staging slice: the ring holds fewer whole
/// records than the slice asks for, or the slice is not a whole number of
/// records. Nothing was copied to anyone and nothing was consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeekShort;

/// Serve one planned read: **peek, copy, then consume** — in that order, and
/// the last only if the copy succeeded.
///
/// `out` is the staging slice, exactly as long as the read
/// ([`KbdReadPlan::Copy`]'s count). The oldest records are peeked into all of
/// it; `copy` is then handed that same slice and answers what `SYS_SAFECOPY`
/// answered; and the records are removed from `ring` only when that answer is
/// `OK`. Any other answer comes back as it is with the ring untouched — the
/// records are still owed to the next read (Review Focus 1). `Ok` carries
/// `copy`'s answer, whatever it was.
///
/// [`PeekShort`] when the peek did not fill `out`: `copy` is never called and
/// nothing is consumed. `main.rs` cannot reach it, having sized `out` from this
/// ring's own count through [`kbd_read_plan`], and breaks the device if it
/// does.
///
/// `copy` takes the slice `&mut` because `server-rt`'s `buf_addr` does: the
/// kernel reads the buffer through its own mapping, and the exclusive borrow
/// is what says nobody else is using it meanwhile.
pub fn deliver(
    ring: &mut KeyRing,
    out: &mut [u8],
    copy: impl FnOnce(&mut [u8]) -> i32,
) -> Result<i32, PeekShort> {
    // Peek, do not consume: `peek` takes `&self` and removes nothing.
    if ring.peek(out) != out.len() {
        return Err(PeekShort);
    }
    let rc = copy(out);
    if rc == OK {
        // Delivered: only now do the records leave the ring.
        ring.consume_bytes(out.len());
    }
    Ok(rc)
}

/// The source gate (spec K6): whether `source` — the kernel-stamped `m_source`
/// of a request — may be served. Only the terminal driver may: `tty` is TTY's
/// endpoint, and every request from anyone else is `EPERM`.
///
/// The driver asks this **before anything else** about a request, the minor
/// check included, so a foreign caller learns nothing about the device.
pub const fn may_read(source: Endpoint, tty: Endpoint) -> bool {
    source == tty
}

/// Which event buffer each chain in `eventq` carries (spec K6).
///
/// `VirtQueue::add` answers the head descriptor of the chain it published, and
/// the device names that head when it returns the chain. Each chain here is one
/// event buffer, so this is the map from a head to the index of the buffer
/// that was chained under it — what tells the handler which 8 bytes a used
/// element filled, and which buffer to chain back in.
///
/// It is the driver's own record, kept outside the memory shared with the
/// device. A used element whose head has no entry is not one of this driver's
/// buffers, and [`InFlight::complete`] says so with `None`; the caller breaks
/// the device rather than guess. (`driver-rt`'s queue refuses such an element
/// first, as a `QueueFault`; this is the second, independent refusal.)
pub struct InFlight {
    /// Indexed by head descriptor; `Some(i)` while buffer `i` is with the
    /// device under that head.
    by_head: [Option<usize>; EVENT_BUFS_MAX],
}

impl InFlight {
    /// Nothing is with the device.
    pub const fn new() -> Self {
        Self {
            by_head: [None; EVENT_BUFS_MAX],
        }
    }

    /// Record that the chain headed `head` carries buffer `buf`.
    ///
    /// `false`, with nothing recorded, when `head` is not a descriptor of the
    /// queue, `buf` is not a buffer index, `head` already carries a buffer, or
    /// `buf` is already with the device under another head: each is the
    /// driver's bookkeeping no longer adding up, and the caller stops using
    /// the device.
    pub fn post(&mut self, head: u16, buf: usize) -> bool {
        if buf >= EVENT_BUFS_MAX || self.by_head.contains(&Some(buf)) {
            return false;
        }
        match self.by_head.get_mut(usize::from(head)) {
            Some(slot @ None) => {
                *slot = Some(buf);
                true
            }
            _ => false,
        }
    }

    /// The buffer the chain headed `head` carried — and forget it, since the
    /// device has returned it. `None` when `head` is not a descriptor of the
    /// queue or carries nothing: not one of this driver's buffers.
    pub fn complete(&mut self, head: u16) -> Option<usize> {
        self.by_head.get_mut(usize::from(head))?.take()
    }
}

impl Default for InFlight {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::com::{TTY_PROC_NR, VFS_PROC_NR, VINPUT_PROC_NR, boot_endpoint};
    use minixrs_kernel_shared::input::{
        EV_ABS, EV_REL, EV_SYN, KEY_A, KEY_ENTER, KEY_LEFTSHIFT, KEY_M, KEY_PRESS, KEY_RELEASE,
        KEY_REPEAT,
    };
    use std::collections::VecDeque;

    // ---- decoding one used element (Review Focus 4) ----

    /// The 8 bytes of one `virtio_input_event`, little-endian.
    fn raw(ty: u16, code: u16, value: u32) -> [u8; 8] {
        let mut b = [0u8; 8];
        b[..2].copy_from_slice(&ty.to_le_bytes());
        b[2..4].copy_from_slice(&code.to_le_bytes());
        b[4..].copy_from_slice(&value.to_le_bytes());
        b
    }

    fn key(code: u16, value: u8) -> Decoded {
        Decoded::Key(KeyEvent { code, value })
    }

    #[test]
    fn a_press_a_release_and_a_repeat_each_decode_to_a_record() {
        assert_eq!(
            decode_used(8, &raw(EV_KEY, KEY_A, 1)),
            key(KEY_A, KEY_PRESS)
        );
        assert_eq!(
            decode_used(8, &raw(EV_KEY, KEY_A, 0)),
            key(KEY_A, KEY_RELEASE)
        );
        assert_eq!(
            decode_used(8, &raw(EV_KEY, KEY_A, 2)),
            key(KEY_A, KEY_REPEAT)
        );
        assert_eq!(
            decode_used(8, &raw(EV_KEY, KEY_LEFTSHIFT, 1)),
            key(KEY_LEFTSHIFT, KEY_PRESS)
        );
    }

    /// The bytes as they sit in the buffer, written out by hand: asymmetric,
    /// so a big-endian field or two swapped fields cannot pass.
    #[test]
    fn the_wire_layout_is_type_code_value_little_endian() {
        // type = 0x0001 (EV_KEY), code = 0x1234, value = 0x0000_0001.
        let bytes = [0x01, 0x00, 0x34, 0x12, 0x01, 0x00, 0x00, 0x00];
        assert_eq!(decode_used(8, &bytes), key(0x1234, 1));
        // The same bytes with type and code swapped are not a key event.
        let swapped = [0x34, 0x12, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00];
        assert_eq!(decode_used(8, &swapped), Decoded::Discard);
        // A big-endian EV_KEY (0x0100) is type 256: discarded.
        let big_endian = [0x00, 0x01, 0x12, 0x34, 0x00, 0x00, 0x00, 0x01];
        assert_eq!(decode_used(8, &big_endian), Decoded::Discard);
    }

    #[test]
    fn every_key_code_is_forwarded_named_or_not() {
        for code in [0u16, 1, KEY_ENTER, 0x00FF, 0x0100, 0x0110, 0x7FFF, 0xFFFF] {
            assert_eq!(decode_used(8, &raw(EV_KEY, code, 1)), key(code, 1));
        }
    }

    #[test]
    fn a_syn_event_is_discarded() {
        assert_eq!(decode_used(8, &raw(EV_SYN, 0, 0)), Decoded::Discard);
        // Whatever its code and value say.
        assert_eq!(decode_used(8, &raw(EV_SYN, KEY_A, 1)), Decoded::Discard);
    }

    #[test]
    fn relative_and_absolute_events_are_discarded() {
        assert_eq!(decode_used(8, &raw(EV_REL, 0, 5)), Decoded::Discard);
        assert_eq!(decode_used(8, &raw(EV_REL, KEY_A, 1)), Decoded::Discard);
        assert_eq!(decode_used(8, &raw(EV_ABS, 0, 100)), Decoded::Discard);
        assert_eq!(decode_used(8, &raw(EV_ABS, KEY_A, 1)), Decoded::Discard);
    }

    #[test]
    fn an_unknown_event_type_is_discarded() {
        // EV_MSC, EV_LED, EV_REP, and types evdev does not define.
        for ty in [4u16, 0x11, 0x14, 0x00FF, 0x0100, 0x0101, 0x8001, 0xFFFF] {
            assert_eq!(
                decode_used(8, &raw(ty, KEY_A, 1)),
                Decoded::Discard,
                "{ty:#x}"
            );
        }
    }

    /// Review Focus 4: anything but exactly 8 bytes breaks the device, even
    /// when the buffer happens to hold a well-formed key event.
    #[test]
    fn a_used_length_that_is_not_8_is_a_fault() {
        let press = raw(EV_KEY, KEY_A, 1);
        for len in [0u32, 1, 7, 9, 16, 4096, u32::MAX] {
            assert_eq!(decode_used(len, &press), Decoded::Fault, "len {len}");
        }
        assert_eq!(decode_used(8, &press), key(KEY_A, 1));
    }

    /// The length is judged before the type: a discardable event with a bad
    /// length is still a fault, not a discard that would be re-posted.
    #[test]
    fn a_bad_length_is_a_fault_whatever_the_event_type() {
        for ty in [EV_SYN, EV_REL, EV_ABS, 0xFFFF] {
            for len in [0u32, 7, 9, 16] {
                assert_eq!(
                    decode_used(len, &raw(ty, 0, 0)),
                    Decoded::Fault,
                    "type {ty} len {len}"
                );
            }
        }
    }

    #[test]
    fn a_key_value_that_fits_a_byte_is_carried_unchanged() {
        for value in [3u32, 0x7F, 0x80, 0xFF] {
            assert_eq!(
                decode_used(8, &raw(EV_KEY, KEY_A, value)),
                key(KEY_A, value as u8),
                "value {value}"
            );
        }
    }

    /// A value above 255 is dropped, not truncated: 256 must not become a
    /// release, nor 257 a press.
    #[test]
    fn a_key_value_above_255_is_discarded_not_truncated() {
        for value in [
            0x100u32,
            0x101,
            0x102,
            0x1_0000,
            0x0100_0001,
            0x8000_0000,
            u32::MAX,
        ] {
            assert_eq!(
                decode_used(8, &raw(EV_KEY, KEY_A, value)),
                Decoded::Discard,
                "value {value:#x}"
            );
        }
    }

    // ---- the record ring (Review Focus 1-3) ----

    /// The `i`th distinct test record.
    fn ev(i: usize) -> KeyEvent {
        KeyEvent {
            code: i as u16,
            value: (i % 3) as u8,
        }
    }

    /// A ring whose `head` sits at `at`, reached through the public API only:
    /// push `at` records and consume them.
    fn ring_with_head_at(at: usize) -> KeyRing {
        let mut r = KeyRing::new();
        for _ in 0..at {
            assert!(r.push(KeyEvent {
                code: 0xEEEE,
                value: 0xEE
            }));
        }
        r.consume_bytes(at * KEY_EVENT_SIZE);
        assert!(r.is_empty());
        assert_eq!(r.head, at % KEY_RING_RECORDS);
        r
    }

    /// Everything buffered, oldest first, without disturbing the ring.
    fn contents(r: &KeyRing) -> Vec<KeyEvent> {
        let mut out = [0u8; KEY_RING_RECORDS * KEY_EVENT_SIZE];
        let n = r.peek(&mut out);
        assert!(n.is_multiple_of(KEY_EVENT_SIZE));
        out[..n]
            .as_chunks::<KEY_EVENT_SIZE>()
            .0
            .iter()
            .map(KeyEvent::decode)
            .collect()
    }

    fn evs(range: std::ops::Range<usize>) -> Vec<KeyEvent> {
        range.map(ev).collect()
    }

    #[test]
    fn the_ring_holds_64_records_which_is_one_reads_worth() {
        assert_eq!(KEY_RING_RECORDS, 64);
        assert_eq!(KEY_EVENT_SIZE, 4);
        assert_eq!(KEY_RING_RECORDS * KEY_EVENT_SIZE, 256);
        assert_eq!(KEY_RING_RECORDS * KEY_EVENT_SIZE, CDEV_MAX_IO);
    }

    #[test]
    fn a_new_ring_is_empty() {
        let r = KeyRing::new();
        assert_eq!(r.len_bytes(), 0);
        assert!(r.is_empty());
        assert_eq!(r.dropped(), 0);
        let mut out = [0xAAu8; 16];
        assert_eq!(r.peek(&mut out), 0);
        // Nothing was copied, so nothing was written.
        assert_eq!(out, [0xAA; 16]);
        let d = KeyRing::default();
        assert!(d.is_empty());
    }

    #[test]
    fn push_then_peek_returns_encoded_records_oldest_first() {
        let mut r = KeyRing::new();
        assert!(r.push(KeyEvent {
            code: KEY_LEFTSHIFT,
            value: KEY_PRESS
        }));
        assert!(r.push(KeyEvent {
            code: KEY_M,
            value: KEY_PRESS
        }));
        assert!(r.push(KeyEvent {
            code: 0x1234,
            value: KEY_RELEASE
        }));
        assert_eq!(r.len_bytes(), 12);
        assert!(!r.is_empty());
        let mut out = [0xAAu8; 16];
        assert_eq!(r.peek(&mut out), 12);
        // By hand: code LE, value, a zero pad byte.
        assert_eq!(
            out,
            [
                42, 0, 1, 0, 50, 0, 1, 0, 0x34, 0x12, 0, 0, 0xAA, 0xAA, 0xAA, 0xAA
            ]
        );
    }

    #[test]
    fn len_bytes_is_four_per_record() {
        let mut r = KeyRing::new();
        for i in 0..KEY_RING_RECORDS {
            assert_eq!(r.len_bytes(), i * 4);
            assert!(r.push(ev(i)));
        }
        assert_eq!(r.len_bytes(), 256);
    }

    #[test]
    fn peek_copies_no_more_records_than_the_slice_holds() {
        let mut r = KeyRing::new();
        for i in 0..6 {
            r.push(ev(i));
        }
        let mut out = [0u8; 8];
        assert_eq!(r.peek(&mut out), 8);
        assert_eq!(out[..4], ev(0).encode());
        assert_eq!(out[4..], ev(1).encode());
        // An empty slice is legal and copies nothing.
        assert_eq!(r.peek(&mut []), 0);
    }

    /// Review Focus 2: a buffer that is not a whole number of records gets
    /// whole records only, and its tail is not written.
    #[test]
    fn peek_into_a_length_that_is_not_a_multiple_of_4_copies_whole_records_only() {
        let mut r = KeyRing::new();
        for i in 1..=3 {
            r.push(ev(i));
        }
        for (len, want) in [
            (0usize, 0usize),
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 4),
            (5, 4),
            (6, 4),
            (7, 4),
            (8, 8),
            (9, 8),
            (11, 8),
            (12, 12),
            (13, 12),
            (15, 12),
            (255, 12),
        ] {
            let mut out = [0xAAu8; 255];
            assert_eq!(r.peek(&mut out[..len]), want, "len {len}");
            let mut expect = Vec::new();
            for i in 1..=want / 4 {
                expect.extend_from_slice(&ev(i).encode());
            }
            assert_eq!(&out[..want], &expect[..], "len {len}");
            assert!(out[want..].iter().all(|&b| b == 0xAA), "len {len}");
        }
    }

    /// Review Focus 1: a `SYS_SAFECOPY` that fails after the peek must leave
    /// every record where it was.
    #[test]
    fn peek_does_not_consume() {
        let mut r = KeyRing::new();
        for i in 0..5 {
            r.push(ev(i));
        }
        let mut first = [0u8; 32];
        let mut second = [0u8; 32];
        assert_eq!(r.peek(&mut first), 20);
        assert_eq!(r.len_bytes(), 20);
        assert_eq!(r.peek(&mut second), 20);
        assert_eq!(first, second);
        assert_eq!(contents(&r), evs(0..5));
        assert_eq!(r.dropped(), 0);
    }

    #[test]
    fn consume_removes_the_oldest_and_keeps_the_rest_in_order() {
        let mut r = KeyRing::new();
        for i in 0..6 {
            r.push(ev(i));
        }
        r.consume_bytes(8);
        assert_eq!(r.len_bytes(), 16);
        assert_eq!(contents(&r), evs(2..6));
        r.consume_bytes(0);
        assert_eq!(contents(&r), evs(2..6));
        r.consume_bytes(16);
        assert!(r.is_empty());
    }

    /// The served-read sequence: peek a short count, deliver it, consume
    /// exactly that count, and the remainder is what the next read sees.
    #[test]
    fn peek_then_consume_of_a_short_count_leaves_the_remainder() {
        let mut r = KeyRing::new();
        for i in 0..8 {
            r.push(ev(i));
        }
        let mut out = [0u8; 20];
        let n = r.peek(&mut out);
        assert_eq!(n, 20);
        r.consume_bytes(n);
        assert_eq!(contents(&r), evs(5..8));
        assert_eq!(r.len_bytes(), 12);
    }

    /// A count that is not a whole number of records removes only the records
    /// it wholly covers.
    #[test]
    fn consume_of_a_non_multiple_rounds_down_to_whole_records() {
        for (n, removed) in [
            (1usize, 0usize),
            (2, 0),
            (3, 0),
            (4, 1),
            (5, 1),
            (7, 1),
            (8, 2),
            (9, 2),
            (11, 2),
        ] {
            let mut r = KeyRing::new();
            for i in 0..4 {
                r.push(ev(i));
            }
            r.consume_bytes(n);
            assert_eq!(contents(&r), evs(removed..4), "consume_bytes({n})");
        }
    }

    #[test]
    fn consume_of_more_than_is_buffered_empties_the_ring_and_no_more() {
        for n in [
            16usize,
            17,
            KEY_RING_RECORDS * KEY_EVENT_SIZE,
            KEY_RING_RECORDS * KEY_EVENT_SIZE + 1,
            usize::MAX - 3,
            usize::MAX,
        ] {
            let mut r = KeyRing::new();
            for i in 0..3 {
                r.push(ev(i));
            }
            r.consume_bytes(n);
            assert_eq!(r.len_bytes(), 0, "consume_bytes({n})");
            assert!(r.is_empty());
            // Still a working ring afterwards, with its invariants intact.
            assert!(r.head < KEY_RING_RECORDS, "consume_bytes({n})");
            assert!(r.push(ev(9)));
            assert_eq!(contents(&r), [ev(9)]);
        }
    }

    #[test]
    fn consume_on_an_empty_ring_is_a_no_op() {
        let mut r = KeyRing::new();
        r.consume_bytes(4);
        r.consume_bytes(usize::MAX);
        assert_eq!(r.len_bytes(), 0);
        assert_eq!(r.head, 0);
    }

    /// Review Focus 3: with `head` on the last index, the second record pushed
    /// lands at index 0 and a peek has to read across the end of the array.
    #[test]
    fn push_and_peek_wrap_across_the_end_of_the_array() {
        let mut r = ring_with_head_at(KEY_RING_RECORDS - 1);
        for i in 1..=4 {
            assert!(r.push(ev(i)));
        }
        assert_eq!(r.len_bytes(), 16);
        // Where the records physically are: one at the last index, three
        // wrapped.
        assert_eq!(r.buf[KEY_RING_RECORDS - 1], ev(1));
        assert_eq!(r.buf[..3], [ev(2), ev(3), ev(4)]);
        assert_eq!(contents(&r), evs(1..5));

        // Consuming across the wrap leaves `head` in range and the order
        // intact.
        r.consume_bytes(8);
        assert_eq!(r.head, 1);
        assert_eq!(contents(&r), evs(3..5));
    }

    #[test]
    fn a_ring_filled_from_the_last_index_holds_a_full_capacity_in_order() {
        let mut r = ring_with_head_at(KEY_RING_RECORDS - 1);
        for i in 0..KEY_RING_RECORDS {
            assert!(r.push(ev(i)), "push {i}");
        }
        assert_eq!(r.len_bytes(), 256);
        assert_eq!(contents(&r), evs(0..KEY_RING_RECORDS));
        // Full, and wrapped: the next push is refused.
        assert!(!r.push(ev(999)));
        assert_eq!(contents(&r), evs(0..KEY_RING_RECORDS));
    }

    /// Review Focus 3 and spec K6: TTY's unread records survive a burst.
    #[test]
    fn a_full_ring_drops_the_newest_and_keeps_what_it_had_in_order() {
        let mut r = KeyRing::new();
        for i in 0..KEY_RING_RECORDS {
            assert!(r.push(ev(i)), "push {i}");
        }
        let before = contents(&r);
        assert_eq!(before, evs(0..KEY_RING_RECORDS));

        assert!(!r.push(ev(1000)));
        assert!(!r.push(ev(1001)));
        assert_eq!(r.dropped(), 2);
        assert_eq!(r.len_bytes(), 256);
        assert_eq!(contents(&r), before);

        // Room made by a read is usable again, and the dropped records are
        // gone for good rather than reappearing.
        r.consume_bytes(4);
        assert!(r.push(ev(2000)));
        assert_eq!(r.dropped(), 2);
        let after = contents(&r);
        assert_eq!(after[..KEY_RING_RECORDS - 1], before[1..]);
        assert_eq!(after[KEY_RING_RECORDS - 1], ev(2000));
    }

    #[test]
    fn a_stored_record_is_not_counted_as_dropped() {
        let mut r = KeyRing::new();
        for i in 0..KEY_RING_RECORDS {
            r.push(ev(i));
        }
        assert_eq!(r.dropped(), 0);
    }

    /// Review Focus 3: over several laps of pushes and uneven reads, with
    /// overflows mixed in, `len` and `head` never leave their ranges and the
    /// records come out in the order they went in.
    #[test]
    fn the_ring_agrees_with_a_model_over_many_laps() {
        let mut r = KeyRing::new();
        let mut model: VecDeque<KeyEvent> = VecDeque::new();
        let mut next = 0usize;
        let mut dropped = 0u32;
        for round in 0..(KEY_RING_RECORDS * 20) {
            // Push more than is read in most rounds, so the ring fills and
            // overflows repeatedly.
            for _ in 0..(round % 7) {
                let stored = r.push(ev(next));
                assert_eq!(stored, model.len() < KEY_RING_RECORDS, "round {round}");
                if stored {
                    model.push_back(ev(next));
                } else {
                    dropped += 1;
                }
                next += 1;
            }
            // Byte counts that are and are not whole records.
            let take_bytes = round % 23;
            r.consume_bytes(take_bytes);
            for _ in 0..(take_bytes / KEY_EVENT_SIZE).min(model.len()) {
                model.pop_front();
            }
            assert_eq!(r.len_bytes(), model.len() * KEY_EVENT_SIZE, "round {round}");
            assert_eq!(r.len.min(KEY_RING_RECORDS), r.len, "round {round}");
            assert_eq!(r.head.min(KEY_RING_RECORDS - 1), r.head, "round {round}");
            assert_eq!(contents(&r), Vec::from(model.clone()), "round {round}");
            assert_eq!(r.dropped(), dropped, "round {round}");
        }
        // The loop is only a proof if it actually overflowed.
        assert_ne!(r.dropped(), 0);
    }

    /// Four thousand million pushes is not a unit test, so start the counter
    /// one short of its ceiling.
    #[test]
    fn the_dropped_counter_saturates() {
        let mut r = KeyRing::new();
        for i in 0..KEY_RING_RECORDS {
            r.push(ev(i));
        }
        r.dropped = u32::MAX - 1;
        assert!(!r.push(ev(1)));
        assert_eq!(r.dropped(), u32::MAX);
        assert!(!r.push(ev(2)));
        assert_eq!(r.dropped(), u32::MAX);
        assert_eq!(r.len_bytes(), 256);
    }

    /// `rust-style.md`: release builds do not check overflow, so the index
    /// helper gets the extreme operands explicitly.
    #[test]
    fn advance_wraps_and_is_total_over_usize() {
        assert_eq!(advance(0, 0), 0);
        assert_eq!(advance(0, 1), 1);
        assert_eq!(advance(10, 20), 30);
        assert_eq!(advance(KEY_RING_RECORDS - 1, 0), KEY_RING_RECORDS - 1);
        assert_eq!(advance(KEY_RING_RECORDS - 1, 1), 0);
        assert_eq!(advance(KEY_RING_RECORDS - 1, 2), 1);
        assert_eq!(advance(KEY_RING_RECORDS - 2, 1), KEY_RING_RECORDS - 1);
        assert_eq!(advance(5, KEY_RING_RECORDS), 5);
        assert_eq!(
            advance(KEY_RING_RECORDS - 1, KEY_RING_RECORDS - 1),
            KEY_RING_RECORDS - 2
        );
        for (idx, by) in [
            (usize::MAX, usize::MAX),
            (usize::MAX, 0),
            (0, usize::MAX),
            (KEY_RING_RECORDS - 1, usize::MAX),
        ] {
            let got = advance(idx, by);
            assert!(got < KEY_RING_RECORDS, "advance({idx}, {by}) = {got}");
            assert_eq!(
                got as u128,
                (idx as u128 + by as u128) % KEY_RING_RECORDS as u128,
                "advance({idx}, {by})"
            );
        }
    }

    // ---- the read plan (spec K6, Review Focus 2) ----

    use KbdReadPlan::{Copy, Empty, Short, Stopped, Zero};

    /// Every answer for a working device, written out by hand: rows are
    /// `want`, columns are `buffered` = 0, 4, 8, 256.
    #[test]
    fn the_plan_for_a_working_device_by_hand() {
        let table: [(usize, [KbdReadPlan; 4]); 9] = [
            (0, [Zero, Zero, Zero, Zero]),
            (1, [Short, Short, Short, Short]),
            (3, [Short, Short, Short, Short]),
            (4, [Empty, Copy(4), Copy(4), Copy(4)]),
            (5, [Empty, Copy(4), Copy(4), Copy(4)]),
            (7, [Empty, Copy(4), Copy(4), Copy(4)]),
            (8, [Empty, Copy(4), Copy(8), Copy(8)]),
            (255, [Empty, Copy(4), Copy(8), Copy(252)]),
            (256, [Empty, Copy(4), Copy(8), Copy(256)]),
        ];
        for (want, row) in table {
            for (buffered, plan) in [0usize, 4, 8, 256].into_iter().zip(row) {
                assert_eq!(
                    kbd_read_plan(want, buffered, true),
                    plan,
                    "want {want} buffered {buffered}"
                );
            }
        }
    }

    /// The same rows for a broken device: the ring no longer matters.
    #[test]
    fn the_plan_for_a_broken_device_by_hand() {
        let table: [(usize, KbdReadPlan); 9] = [
            (0, Zero),
            (1, Short),
            (3, Short),
            (4, Stopped),
            (5, Stopped),
            (7, Stopped),
            (8, Stopped),
            (255, Stopped),
            (256, Stopped),
        ];
        for (want, plan) in table {
            for buffered in [0usize, 4, 8, 256] {
                assert_eq!(
                    kbd_read_plan(want, buffered, false),
                    plan,
                    "want {want} buffered {buffered}"
                );
            }
        }
    }

    /// `driver-rt::cdev`'s first rule, kept: zero before everything.
    #[test]
    fn a_zero_length_read_is_planned_before_anything_else() {
        for buffered in [0usize, 1, 4, 256, usize::MAX] {
            for device_ok in [true, false] {
                assert_eq!(kbd_read_plan(0, buffered, device_ok), Zero);
            }
        }
    }

    /// The order this module adds: a too-short read is `EINVAL` whether the
    /// device works or not and whether records wait or not — never the `EIO`
    /// of a broken device, and never an `EAGAIN` that would record a waiter.
    #[test]
    fn a_short_read_is_short_before_stopped_and_before_empty() {
        for want in 1..KEY_EVENT_SIZE {
            for buffered in [0usize, 4, 8, 256, usize::MAX] {
                for device_ok in [true, false] {
                    assert_eq!(
                        kbd_read_plan(want, buffered, device_ok),
                        Short,
                        "want {want} buffered {buffered} ok {device_ok}"
                    );
                }
            }
        }
    }

    /// A broken device hands out nothing, records buffered or not, and never
    /// parks the reader.
    #[test]
    fn a_broken_device_is_stopped_before_the_ring_is_looked_at() {
        for want in [4usize, 8, 256, usize::MAX] {
            for buffered in [0usize, 4, 256, usize::MAX] {
                assert_eq!(kbd_read_plan(want, buffered, false), Stopped);
            }
        }
    }

    /// Whatever the caller passes, a copy is a whole number of records, at
    /// least one, and fits the staging buffer.
    #[test]
    fn a_copy_is_whole_records_and_never_exceeds_cdev_max_io() {
        assert_eq!(kbd_read_plan(usize::MAX, usize::MAX, true), Copy(256));
        assert_eq!(kbd_read_plan(usize::MAX, 260, true), Copy(256));
        assert_eq!(kbd_read_plan(257, usize::MAX, true), Copy(256));
        assert_eq!(kbd_read_plan(259, 300, true), Copy(256));
        for want in 0..=300usize {
            for buffered in 0..=300usize {
                match kbd_read_plan(want, buffered, true) {
                    Copy(n) => {
                        assert_ne!(n, 0, "want {want} buffered {buffered}");
                        assert!(n.is_multiple_of(KEY_EVENT_SIZE));
                        assert!(n <= want && n <= buffered && n <= CDEV_MAX_IO);
                        // Rounded down, not further: the next record would
                        // not have fitted.
                        let limit = want.min(buffered).min(CDEV_MAX_IO);
                        assert!(limit - n < KEY_EVENT_SIZE);
                    }
                    Zero => assert_eq!(want, 0),
                    Short => assert!((1..KEY_EVENT_SIZE).contains(&want)),
                    Empty => {
                        assert!(want >= KEY_EVENT_SIZE);
                        assert!(buffered < KEY_EVENT_SIZE);
                    }
                    Stopped => panic!("a working device is never Stopped"),
                }
            }
        }
    }

    /// The ring never reports a partial record, but the plan does not rely on
    /// that: under one record buffered is `Empty`, never a zero-byte copy.
    #[test]
    fn a_buffered_count_under_one_record_is_empty_never_copy_zero() {
        for buffered in 1..KEY_EVENT_SIZE {
            for want in [4usize, 8, 256] {
                assert_eq!(kbd_read_plan(want, buffered, true), Empty);
            }
        }
        // And a partial record past whole ones is left behind.
        assert_eq!(kbd_read_plan(256, 5, true), Copy(4));
        assert_eq!(kbd_read_plan(256, 7, true), Copy(4));
        assert_eq!(kbd_read_plan(256, 11, true), Copy(8));
    }

    /// Where the two overlap, the plan is `driver-rt::cdev::read_plan`'s: same
    /// order, same answers, for every request that is a whole number of
    /// records against a ring that holds whole records.
    #[test]
    fn the_plan_agrees_with_driver_rts_on_whole_record_requests() {
        for want in (0..=256usize).step_by(4) {
            for buffered in (0..=256usize).step_by(4) {
                for device_ok in [true, false] {
                    let want_plan = match cdev::read_plan(want, buffered, device_ok) {
                        cdev::ReadPlan::Zero => Zero,
                        cdev::ReadPlan::Stopped => Stopped,
                        cdev::ReadPlan::Empty => Empty,
                        cdev::ReadPlan::Copy(n) => Copy(n),
                    };
                    assert_eq!(kbd_read_plan(want, buffered, device_ok), want_plan);
                }
            }
        }
    }

    /// The plan and the ring together: what the plan says to copy is what
    /// `peek` copies and what `consume_bytes` removes.
    #[test]
    fn a_planned_copy_is_what_peek_delivers_and_consume_removes() {
        let mut r = KeyRing::new();
        for i in 0..5 {
            r.push(ev(i));
        }
        // TTY asks for 10 bytes: two whole records.
        let Copy(n) = kbd_read_plan(10, r.len_bytes(), true) else {
            panic!("records are buffered");
        };
        assert_eq!(n, 8);
        let mut staging = [0u8; CDEV_MAX_IO];
        assert_eq!(r.peek(&mut staging[..n]), n);
        r.consume_bytes(n);
        assert_eq!(contents(&r), evs(2..5));
        // The rest, then nothing.
        assert_eq!(kbd_read_plan(CDEV_MAX_IO, r.len_bytes(), true), Copy(12));
        r.consume_bytes(12);
        assert_eq!(kbd_read_plan(CDEV_MAX_IO, r.len_bytes(), true), Empty);
    }

    // ---- peek, copy, then consume (Review Focus 1) ----

    /// The copy the kernel refuses: every record stays, and the read that
    /// follows is handed the same bytes. Moving the consume ahead of the copy
    /// fails this and nothing else in the tree — no boot can make that copy
    /// fail.
    #[test]
    fn a_refused_copy_consumes_nothing_and_the_next_delivery_repeats_it() {
        use minixrs_kernel_shared::error::{EFAULT, EPERM};
        // The two errnos `SYS_SAFECOPY` gives a bad grant, and a positive
        // value: only `OK` consumes, not "anything that is not negative".
        for refusal in [EFAULT, EPERM, 1, i32::MIN, i32::MAX] {
            assert_ne!(refusal, OK);
            let mut r = ring_with_head_at(61);
            for i in 0..5 {
                r.push(ev(i));
            }
            let mut out = [0u8; 8];
            let mut refused = Vec::new();
            let got = deliver(&mut r, &mut out, |bytes| {
                refused.extend_from_slice(bytes);
                refusal
            });
            assert_eq!(got, Ok(refusal), "the copy's answer, verbatim");
            assert_eq!(r.len_bytes(), 20, "rc {refusal}");
            assert_eq!(contents(&r), evs(0..5), "rc {refusal}");
            assert_eq!(r.dropped(), 0);

            // The next read gets the records the refused one was shown.
            let mut again = [0u8; 8];
            let mut delivered = Vec::new();
            let got = deliver(&mut r, &mut again, |bytes| {
                delivered.extend_from_slice(bytes);
                OK
            });
            assert_eq!(got, Ok(OK));
            assert_eq!(delivered, refused);
            assert_eq!(delivered, [ev(0).encode(), ev(1).encode()].concat());
            assert_eq!(contents(&r), evs(2..5));
        }
    }

    #[test]
    fn a_copy_that_succeeds_consumes_exactly_what_it_delivered() {
        // Across the end of the array, and for every whole count up to all
        // of it.
        for records in 0..=6 {
            let mut r = ring_with_head_at(62);
            for i in 0..6 {
                r.push(ev(i));
            }
            let mut staging = [0u8; CDEV_MAX_IO];
            let n = records * KEY_EVENT_SIZE;
            assert_eq!(deliver(&mut r, &mut staging[..n], |_| OK), Ok(OK));
            assert_eq!(r.len_bytes(), 24 - n, "{records} records");
            assert_eq!(contents(&r), evs(records..6), "{records} records");
        }
    }

    /// What reaches the copy is the peek of the ring as it stood before the
    /// call: the oldest records, all of the slice, and nothing consumed first.
    #[test]
    fn the_copy_is_handed_exactly_the_peeked_bytes() {
        let mut r = ring_with_head_at(60);
        for i in 0..7 {
            r.push(ev(i));
        }
        let mut want = [0u8; 12];
        assert_eq!(r.peek(&mut want), 12);

        // Staging holds something else beforehand; all of it is overwritten.
        let mut out = [0xAAu8; 12];
        let mut seen = Vec::new();
        let got = deliver(&mut r, &mut out, |bytes| {
            seen.extend_from_slice(bytes);
            OK
        });
        assert_eq!(got, Ok(OK));
        assert_eq!(seen, want);
        assert_eq!(out, want);
        assert_eq!(contents(&r), evs(3..7));
    }

    /// The branch `main.rs` cannot reach: a slice the ring cannot fill is
    /// refused before any copy, and costs the ring nothing.
    #[test]
    fn a_peek_that_comes_up_short_copies_nothing_and_consumes_nothing() {
        // (records buffered, slice length): more than is buffered; not a
        // whole number of records; shorter than one; an empty ring.
        for (buffered, len) in [(1, 8), (2, 6), (2, 3), (0, 4), (64, 255)] {
            let mut r = KeyRing::new();
            for i in 0..buffered {
                r.push(ev(i));
            }
            let mut staging = [0u8; CDEV_MAX_IO];
            let mut called = false;
            let got = deliver(&mut r, &mut staging[..len], |_| {
                called = true;
                OK
            });
            assert_eq!(got, Err(PeekShort), "{buffered} records, {len} bytes");
            assert!(!called, "{buffered} records, {len} bytes");
            assert_eq!(contents(&r), evs(0..buffered));
        }
    }

    // ---- the source gate (spec K6, Review Focus 8) ----

    #[test]
    fn only_tty_may_read_the_keyboard() {
        let tty = boot_endpoint(TTY_PROC_NR);
        assert!(may_read(tty, tty));
        for other in [
            boot_endpoint(VFS_PROC_NR),
            boot_endpoint(VINPUT_PROC_NR),
            0,
            -1,
            tty + 1,
            tty - 1,
            i32::MAX,
            i32::MIN,
        ] {
            assert_ne!(other, tty);
            assert!(!may_read(other, tty), "endpoint {other}");
        }
    }

    /// The gate compares against whatever endpoint it is given as TTY's; it
    /// holds no endpoint of its own.
    #[test]
    fn the_gate_follows_the_endpoint_it_is_given() {
        let vfs = boot_endpoint(VFS_PROC_NR);
        let tty = boot_endpoint(TTY_PROC_NR);
        assert!(may_read(vfs, vfs));
        assert!(!may_read(tty, vfs));
    }

    // ---- which buffer a used element names (spec K6) ----

    #[test]
    fn a_posted_head_completes_to_its_buffer_once() {
        let mut f = InFlight::new();
        assert!(f.post(3, 5));
        assert_eq!(f.complete(3), Some(5));
        // The device returned it; a second element naming the head is not ours.
        assert_eq!(f.complete(3), None);
    }

    #[test]
    fn a_head_nothing_was_posted_under_is_not_ours() {
        let mut f = InFlight::new();
        for head in 0..=u16::MAX {
            assert_eq!(f.complete(head), None, "head {head}");
        }
        assert!(f.post(0, 0));
        assert_eq!(f.complete(1), None);
        // Looking under the wrong head disturbed nothing.
        assert_eq!(f.complete(0), Some(0));
    }

    #[test]
    fn every_buffer_can_be_in_flight_at_once_under_any_heads() {
        let mut f = InFlight::new();
        // Heads in reverse of the buffers, so the two are not confused.
        for buf in 0..EVENT_BUFS_MAX {
            let head = (EVENT_BUFS_MAX - 1 - buf) as u16;
            assert!(f.post(head, buf), "buffer {buf}");
        }
        for buf in 0..EVENT_BUFS_MAX {
            let head = (EVENT_BUFS_MAX - 1 - buf) as u16;
            assert_eq!(f.complete(head), Some(buf));
        }
    }

    #[test]
    fn post_refuses_what_does_not_add_up_and_records_nothing() {
        let mut f = InFlight::new();
        // A head outside the queue, at the boundary and far past it.
        assert!(!f.post(EVENT_BUFS_MAX as u16, 0));
        assert!(!f.post(u16::MAX, 0));
        // A buffer index outside the layout.
        assert!(!f.post(0, EVENT_BUFS_MAX));
        assert!(!f.post(0, usize::MAX));
        assert_eq!(f.complete(0), None);

        assert!(f.post(2, 4));
        // The head is taken.
        assert!(!f.post(2, 5));
        // The buffer is already with the device.
        assert!(!f.post(3, 4));
        // Neither refusal changed what was recorded.
        assert_eq!(f.complete(3), None);
        assert_eq!(f.complete(2), Some(4));
        // Returned, both are free again.
        assert!(f.post(3, 4));
    }

    /// The handler's cycle: complete a head, chain the same buffer back in
    /// under whatever head the queue hands out next.
    #[test]
    fn a_buffer_is_reposted_under_a_new_head() {
        let mut f = InFlight::new();
        assert!(f.post(0, 7));
        let buf = f.complete(0).unwrap();
        assert!(f.post(6, buf));
        assert_eq!(f.complete(0), None);
        assert_eq!(f.complete(6), Some(7));
    }
}

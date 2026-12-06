// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! What the network card sends and what it makes of what it receives, with no
//! device and no IPC in it (slice 6.9, spec N5/N6): the one boot frame, how a
//! used receive buffer is decoded, how many `rx ok` lines are printed, and the
//! transmit buffer's one-shot life. `main.rs` does the queue calls and the
//! copies and asks this module what each one is allowed to be. No `unsafe`;
//! host-tested.
//!
//! ## The boot frame
//!
//! [`boot_frame`] builds the transmit buffer's contents: a zeroed 12-byte
//! `virtio_net_hdr` (no `NEEDS_CSUM`, no GSO) and a 42-byte ARP request —
//! "who has `10.0.2.2`, tell `10.0.2.15`" — broadcast from the device's MAC,
//! which is also the ARP sender address. The two IPv4 addresses are slirp's
//! defaults, pinned by `qemu-run.sh`'s `net=10.0.2.0/24`, and
//! [`GUEST_IP`] / [`GATEWAY_IP`] are the whole of the driver's knowledge of IP
//! (spec N5): it answers no ARP, resends nothing and keeps no table.
//!
//! ## A used receive buffer
//!
//! [`decode_rx`] takes the used length the device reported and the first
//! [`RX_PEEK_LEN`] bytes of the buffer, and gives the frame's length (the used
//! length less the header) and its ethertype (big-endian, frame bytes 12–13,
//! buffer bytes 24–25) — or a fault, when the used length cannot be one header
//! and one Ethernet frame that fits the buffer. A fault breaks the device; the
//! buffer is not re-posted.
//!
//! ## Which receive buffer came back
//!
//! [`RxInFlight`] maps the head descriptor of each chain in `receiveq1` to the
//! receive buffer it carries, so a used element names a buffer — or, when its
//! head carries none, is a fault (Review Focus 7's receive-side twin).
//!
//! ## The report cap
//!
//! [`RxReport`] counts every frame and says which ones get an `rx ok` line:
//! the first [`RX_REPORT_MAX`], with `n=1..=4`; after that frames are counted
//! silently, so a chatty backend cannot flood the serial line (spec N6). The
//! count saturates and never wraps back into the reported range.
//!
//! ## The transmit buffer
//!
//! [`TxOnce`] is the transmit buffer's life: posted once, completed once,
//! never sent again (Review Focus 7). A second completion of the same head,
//! a completion of a head that was never posted, or one before anything was
//! sent is a fault.

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

use crate::bringup::{ETH_ALEN, RX_BUF_LEN, RX_BUFS_MAX, VIRTIO_NET_HDR_LEN};

// ---- Ethernet and ARP ----

/// Bytes of an Ethernet header: destination, source, ethertype.
pub const ETH_HDR_LEN: usize = 14;
/// Ethertype of ARP.
pub const ETHERTYPE_ARP: u16 = 0x0806;
/// Ethertype of IPv4, ARP's protocol type for an IPv4 address.
pub const ETHERTYPE_IPV4: u16 = 0x0800;
/// The broadcast Ethernet address.
pub const ETH_BROADCAST: [u8; ETH_ALEN] = [0xFF; ETH_ALEN];

/// ARP hardware type of Ethernet.
const ARP_HTYPE_ETHERNET: u16 = 1;
/// ARP opcode of a request.
const ARP_OP_REQUEST: u16 = 1;
/// Bytes of an IPv4 address, ARP's `plen`.
const IPV4_ALEN: usize = 4;

/// This guest's IPv4 address on slirp's network, `10.0.2.15`: the ARP
/// sender protocol address.
pub const GUEST_IP: [u8; IPV4_ALEN] = [10, 0, 2, 15];
/// slirp's gateway, `10.0.2.2`: the address the boot frame asks for.
pub const GATEWAY_IP: [u8; IPV4_ALEN] = [10, 0, 2, 2];

/// Bytes of the boot frame (the ARP request, without the virtio header): the
/// `len` of `[diag vnet] tx ok len=42`.
pub const BOOT_FRAME_LEN: usize = 42;
/// Bytes the boot frame takes in the transmit buffer: header and frame, 54.
pub const BOOT_TX_LEN: usize = VIRTIO_NET_HDR_LEN + BOOT_FRAME_LEN;

// An ARP request for IPv4 over Ethernet: the Ethernet header, then `htype`,
// `ptype`, `hlen`, `plen`, `oper` (8 bytes), then two hardware and protocol
// address pairs.
const _: () = assert!(BOOT_FRAME_LEN == ETH_HDR_LEN + 8 + 2 * (ETH_ALEN + IPV4_ALEN));
const _: () = assert!(BOOT_TX_LEN <= RX_BUF_LEN);

/// The transmit buffer's contents for the boot frame (spec N5): 12 zero
/// header bytes, then an ARP request broadcast from `mac` asking who has
/// [`GATEWAY_IP`], to be told at [`GUEST_IP`] / `mac`.
pub fn boot_frame(mac: [u8; ETH_ALEN]) -> [u8; BOOT_TX_LEN] {
    let mut out = [0u8; BOOT_TX_LEN];
    // The header stays zero. Every piece of the frame is a fixed-size array,
    // so the chain is exactly `BOOT_FRAME_LEN` bytes (asserted above); `zip`
    // writes no further than either side.
    let [pt0, pt1] = ETHERTYPE_IPV4.to_be_bytes();
    let [ht0, ht1] = ARP_HTYPE_ETHERNET.to_be_bytes();
    let [et0, et1] = ETHERTYPE_ARP.to_be_bytes();
    let [op0, op1] = ARP_OP_REQUEST.to_be_bytes();
    // `ETH_ALEN` and `IPV4_ALEN` are 6 and 4, so each fits `hlen` / `plen`.
    let hlen = ETH_ALEN as u8;
    let plen = IPV4_ALEN as u8;
    let fixed = [et0, et1, ht0, ht1, pt0, pt1, hlen, plen, op0, op1];
    let unknown = [0u8; ETH_ALEN];
    let frame = ETH_BROADCAST
        .iter()
        .chain(&mac)
        .chain(&fixed)
        .chain(&mac)
        .chain(&GUEST_IP)
        .chain(&unknown)
        .chain(&GATEWAY_IP);
    let body = out.get_mut(VIRTIO_NET_HDR_LEN..).unwrap_or(&mut []);
    for (dst, &src) in body.iter_mut().zip(frame) {
        *dst = src;
    }
    out
}

// ---- a used receive buffer ----

/// The shortest used length that is a frame: a header and an Ethernet header,
/// 26.
pub const RX_USED_MIN: u32 = (VIRTIO_NET_HDR_LEN + ETH_HDR_LEN) as u32;
/// The longest: the whole receive buffer, 1526.
pub const RX_USED_MAX: u32 = RX_BUF_LEN as u32;
/// Bytes of a used receive buffer [`decode_rx`] looks at: the header and the
/// Ethernet header, through the ethertype.
pub const RX_PEEK_LEN: usize = VIRTIO_NET_HDR_LEN + ETH_HDR_LEN;

/// What one used element of `receiveq1` held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RxFrame {
    /// The frame's length: the used length less the 12-byte header.
    pub len: u32,
    /// The frame's ethertype, read big-endian from frame bytes 12–13.
    pub ethertype: u16,
}

/// Why a used receive buffer is a fault, not a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RxFault {
    /// Used length below [`RX_USED_MIN`]: not a header and an Ethernet header.
    Short,
    /// Used length above [`RX_USED_MAX`]: more than the buffer posted holds.
    Long,
}

impl RxFault {
    /// A short reason for the `virtio FAIL step=io why=…` line: one token, no
    /// spaces.
    pub const fn as_str(&self) -> &'static str {
        match self {
            RxFault::Short => "rx-short",
            RxFault::Long => "rx-long",
        }
    }
}

/// Decode one used element of `receiveq1`: `used_len` is the length the device
/// reported for it and `peek` the first [`RX_PEEK_LEN`] bytes read from its
/// buffer.
///
/// The used length is checked **before** `peek` is looked at: below
/// [`RX_USED_MIN`] the buffer does not hold a whole Ethernet header and its
/// bytes are stale, and above [`RX_USED_MAX`] the device claims to have
/// written past the buffer it was given. Either is a fault. Otherwise the frame
/// is `used_len - 12` bytes long and its ethertype is buffer bytes 24–25.
pub fn decode_rx(used_len: u32, peek: &[u8; RX_PEEK_LEN]) -> Result<RxFrame, RxFault> {
    if used_len < RX_USED_MIN {
        return Err(RxFault::Short);
    }
    if used_len > RX_USED_MAX {
        return Err(RxFault::Long);
    }
    // `used_len >= RX_USED_MIN > VIRTIO_NET_HDR_LEN`, so this cannot fail; the
    // fallback is the fault rather than a panic path.
    let hdr = u32::try_from(VIRTIO_NET_HDR_LEN).map_err(|_| RxFault::Short)?;
    let len = used_len.checked_sub(hdr).ok_or(RxFault::Short)?;
    let [.., t0, t1] = *peek;
    Ok(RxFrame {
        len,
        ethertype: u16::from_be_bytes([t0, t1]),
    })
}

// ---- which receive buffer came back (spec N6) ----

/// Which receive buffer each chain in `receiveq1` carries: `virtio-input`'s
/// `InFlight`, for this driver's buffers. A chain is one device-writable
/// descriptor, and the device hands back only its head, so the head is the
/// one thing a used element says about which buffer it was.
#[derive(Debug)]
pub struct RxInFlight {
    /// Indexed by head descriptor; `Some(i)` while receive buffer `i` is with
    /// the device under that head.
    by_head: [Option<usize>; RX_BUFS_MAX],
}

impl RxInFlight {
    /// Nothing is with the device.
    pub const fn new() -> Self {
        Self {
            by_head: [None; RX_BUFS_MAX],
        }
    }

    /// Record that the chain headed `head` carries receive buffer `buf`.
    ///
    /// `false`, with nothing recorded, when `head` is not a descriptor of the
    /// queue, `buf` is not a buffer index, `head` already carries a buffer, or
    /// `buf` is already with the device under another head: each is the
    /// driver's bookkeeping no longer adding up, and the caller stops using
    /// the device.
    pub fn post(&mut self, head: u16, buf: usize) -> bool {
        if buf >= RX_BUFS_MAX || self.by_head.contains(&Some(buf)) {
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

impl Default for RxInFlight {
    fn default() -> Self {
        Self::new()
    }
}

// ---- the report cap (spec N6) ----

/// How many received frames get an `rx ok` line.
pub const RX_REPORT_MAX: u32 = 4;

/// The count of frames received, and which of them are reported.
#[derive(Debug, Default)]
pub struct RxReport {
    seen: u32,
}

impl RxReport {
    /// No frame yet.
    pub const fn new() -> Self {
        Self { seen: 0 }
    }

    /// Count one frame. `Some(n)` — print `rx ok … n=<n>` — for the first
    /// [`RX_REPORT_MAX`] frames, `n` being the count so far; `None`, print
    /// nothing, for every later one. The count saturates at `u32::MAX`, so it
    /// never wraps back into the reported range.
    pub fn record(&mut self) -> Option<u32> {
        self.seen = self.seen.saturating_add(1);
        (self.seen <= RX_REPORT_MAX).then_some(self.seen)
    }

    /// Frames counted so far, reported or not.
    // An observer for the host tests: the driver prints only what `record`
    // returns.
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn seen(&self) -> u32 {
        self.seen
    }
}

// ---- the transmit buffer (Review Focus 7) ----

/// Why a transmit-side event is a fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxFault {
    /// A completion when nothing was ever sent.
    NotSent,
    /// A completion of a head that is not the one the boot frame went under.
    NotOurs(u16),
    /// A second completion of the boot frame's head: the buffer was reported
    /// once already.
    Again(u16),
}

/// Where the one transmit buffer is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TxState {
    /// Nothing sent yet.
    Idle,
    /// The boot frame is with the device under `head`.
    InFlight { head: u16 },
    /// The device returned it under `head`; it is never sent again.
    Done { head: u16 },
}

/// The transmit buffer's one-shot life: one send, one completion, then
/// nothing (spec N6, Review Focus 7).
#[derive(Debug)]
pub struct TxOnce {
    state: TxState,
}

impl TxOnce {
    /// Nothing sent.
    pub const fn new() -> Self {
        Self {
            state: TxState::Idle,
        }
    }

    /// Record that the boot frame was posted under `head`. `false`, with
    /// nothing recorded, if anything was ever posted before: the buffer is
    /// sent once.
    pub fn sent(&mut self, head: u16) -> bool {
        match self.state {
            TxState::Idle => {
                self.state = TxState::InFlight { head };
                true
            }
            TxState::InFlight { .. } | TxState::Done { .. } => false,
        }
    }

    /// The device returned `head` on `transmitq1`. `Ok(())` — print `tx ok`
    /// — the one time it is the boot frame's head coming back; every other
    /// completion is a [`TxFault`] and leaves the state as it was.
    pub fn complete(&mut self, head: u16) -> Result<(), TxFault> {
        match self.state {
            TxState::Idle => Err(TxFault::NotSent),
            TxState::InFlight { head: sent } if sent == head => {
                self.state = TxState::Done { head };
                Ok(())
            }
            TxState::Done { head: done } if done == head => Err(TxFault::Again(head)),
            TxState::InFlight { .. } | TxState::Done { .. } => Err(TxFault::NotOurs(head)),
        }
    }

    /// Whether the boot frame has come back.
    // An observer for the host tests: the driver acts on `complete`'s answer.
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn done(&self) -> bool {
        matches!(self.state, TxState::Done { .. })
    }
}

impl Default for TxOnce {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- the boot frame (spec N5, Review Focus 3) ----

    /// The transmit buffer for QEMU's `52:54:00:12:34:56`, written out by hand
    /// from RFC 826 and the virtio header — not built from this module's
    /// constants.
    #[rustfmt::skip]
    const BOOT_TX_QEMU_MAC: [u8; 54] = [
        // virtio_net_hdr: flags, gso_type, hdr_len, gso_size, csum_start,
        // csum_offset, num_buffers — all zero.
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        // Ethernet: destination (broadcast), source, ethertype ARP.
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0x52, 0x54, 0x00, 0x12, 0x34, 0x56,
        0x08, 0x06,
        // ARP: htype 1, ptype 0x0800, hlen 6, plen 4, oper 1 (request).
        0x00, 0x01, 0x08, 0x00, 0x06, 0x04, 0x00, 0x01,
        // sha, spa 10.0.2.15
        0x52, 0x54, 0x00, 0x12, 0x34, 0x56,
        0x0a, 0x00, 0x02, 0x0f,
        // tha (unknown), tpa 10.0.2.2
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x0a, 0x00, 0x02, 0x02,
    ];

    /// The same for a locally administered `02:aa:bb:cc:dd:ee`, so a MAC that
    /// is not QEMU's is seen to reach both the Ethernet source and the ARP
    /// sender field.
    #[rustfmt::skip]
    const BOOT_TX_OTHER_MAC: [u8; 54] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0x08, 0x06,
        0x00, 0x01, 0x08, 0x00, 0x06, 0x04, 0x00, 0x01,
        0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0x0a, 0x00, 0x02, 0x0f,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x0a, 0x00, 0x02, 0x02,
    ];

    #[test]
    fn the_boot_frame_is_42_bytes_after_a_12_byte_header() {
        assert_eq!(BOOT_FRAME_LEN, 42);
        assert_eq!(BOOT_TX_LEN, 54);
        assert_eq!(VIRTIO_NET_HDR_LEN, 12);
    }

    #[test]
    fn the_boot_frame_for_qemus_mac_is_the_hand_written_arp_request() {
        let got = boot_frame([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        assert_eq!(got, BOOT_TX_QEMU_MAC);
    }

    #[test]
    fn the_mac_is_both_the_ethernet_source_and_the_arp_sender() {
        let got = boot_frame([0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
        assert_eq!(got, BOOT_TX_OTHER_MAC);
    }

    #[test]
    fn the_header_is_all_zero_whatever_the_mac() {
        for mac in [[0u8; 6], [0xFF; 6], [0x52, 0x54, 0x00, 0x12, 0x34, 0x56]] {
            assert_eq!(boot_frame(mac)[..12], [0u8; 12], "{mac:?}");
        }
    }

    #[test]
    fn the_address_constants_are_slirps_defaults() {
        assert_eq!(GUEST_IP, [10, 0, 2, 15]);
        assert_eq!(GATEWAY_IP, [10, 0, 2, 2]);
        assert_eq!(ETH_BROADCAST, [0xFF; 6]);
        assert_eq!((ETHERTYPE_ARP, ETHERTYPE_IPV4), (0x0806, 0x0800));
    }

    /// The frame the driver sends decodes, as a received frame would, to its
    /// own length and ethertype.
    #[test]
    fn the_boot_frame_decodes_as_42_bytes_of_arp() {
        let buf = boot_frame([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        let peek: [u8; RX_PEEK_LEN] = buf[..RX_PEEK_LEN].try_into().unwrap();
        assert_eq!(
            decode_rx(54, &peek),
            Ok(RxFrame {
                len: 42,
                ethertype: 0x0806
            })
        );
    }

    // ---- decode_rx (spec N6, Review Focus 4) ----

    /// The first 26 bytes of a buffer holding slirp's ARP reply, by hand: a
    /// header that is zero but for `num_buffers` = 1, then destination `52:54:00:12:34:56`, source
    /// `52:55:0a:00:02:02` (slirp's gateway MAC), ethertype ARP.
    #[rustfmt::skip]
    const REPLY_PEEK: [u8; 26] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x52, 0x54, 0x00, 0x12, 0x34, 0x56,
        0x52, 0x55, 0x0a, 0x00, 0x02, 0x02,
        0x08, 0x06,
    ];

    /// A peek holding `hdr_tail` at buffer bytes 12–13 (frame bytes 0–1, where
    /// a decoder that forgot the header would find its "ethertype") and
    /// `ethertype` at buffer bytes 24–25 (frame bytes 12–13).
    fn peek_with(hdr_tail: u16, ethertype: u16) -> [u8; RX_PEEK_LEN] {
        let mut p = [0u8; RX_PEEK_LEN];
        p[12..14].copy_from_slice(&hdr_tail.to_be_bytes());
        p[24..26].copy_from_slice(&ethertype.to_be_bytes());
        p
    }

    #[test]
    fn the_peek_is_the_header_and_the_ethernet_header() {
        assert_eq!(RX_PEEK_LEN, 26);
        assert_eq!((RX_USED_MIN, RX_USED_MAX), (26, 1526));
    }

    #[test]
    fn the_frame_is_the_used_length_less_the_header() {
        for (used, len) in [(26u32, 14u32), (54, 42), (72, 60), (1526, 1514)] {
            assert_eq!(
                decode_rx(used, &REPLY_PEEK),
                Ok(RxFrame {
                    len,
                    ethertype: 0x0806
                }),
                "used {used}"
            );
        }
    }

    #[test]
    fn the_ethertype_is_big_endian_from_frame_bytes_12_and_13() {
        let p = peek_with(0x86dd, 0x0800);
        assert_eq!(decode_rx(60, &p).map(|f| f.ethertype), Ok(0x0800));
        let p = peek_with(0x0000, 0x88b5);
        assert_eq!(decode_rx(60, &p).map(|f| f.ethertype), Ok(0x88b5));
        // Byte order: 0x12 then 0x34 is 0x1234, not 0x3412.
        let p = peek_with(0x0000, 0x1234);
        assert_eq!(decode_rx(60, &p).map(|f| f.ethertype), Ok(0x1234));
    }

    #[test]
    fn a_used_length_below_26_is_a_fault() {
        for used in [0u32, 1, 11, 12, 13, 25] {
            assert_eq!(
                decode_rx(used, &REPLY_PEEK),
                Err(RxFault::Short),
                "used {used}"
            );
        }
    }

    #[test]
    fn a_used_length_of_exactly_26_is_an_empty_payload_frame() {
        assert_eq!(
            decode_rx(26, &REPLY_PEEK),
            Ok(RxFrame {
                len: 14,
                ethertype: 0x0806
            })
        );
    }

    #[test]
    fn a_used_length_of_exactly_1526_fills_the_buffer() {
        assert_eq!(decode_rx(1526, &REPLY_PEEK).map(|f| f.len), Ok(1514));
    }

    #[test]
    fn a_used_length_above_1526_is_a_fault() {
        for used in [1527u32, 1528, 4096, 65535, u32::MAX - 1, u32::MAX] {
            assert_eq!(
                decode_rx(used, &REPLY_PEEK),
                Err(RxFault::Long),
                "used {used}"
            );
        }
    }

    #[test]
    fn each_rx_fault_is_one_distinct_token() {
        let all = [(RxFault::Short, "rx-short"), (RxFault::Long, "rx-long")];
        for (why, want) in all {
            assert_eq!(why.as_str(), want);
            assert!(why.as_str().bytes().all(|b| b.is_ascii_graphic()));
        }
    }

    // ---- which receive buffer came back (spec N6) ----

    #[test]
    fn a_posted_buffer_comes_back_under_its_head_once() {
        let mut f = RxInFlight::new();
        assert!(f.post(3, 5));
        assert_eq!(f.complete(3), Some(5));
        // Forgotten once returned: a second completion is not ours.
        assert_eq!(f.complete(3), None);
    }

    #[test]
    fn every_buffer_can_be_in_flight_at_once_under_its_own_head() {
        let mut f = RxInFlight::new();
        for i in 0..RX_BUFS_MAX {
            let head = u16::try_from(RX_BUFS_MAX - 1 - i).expect("small");
            assert!(f.post(head, i), "buf {i}");
        }
        for i in 0..RX_BUFS_MAX {
            let head = u16::try_from(RX_BUFS_MAX - 1 - i).expect("small");
            assert_eq!(f.complete(head), Some(i), "head {head}");
        }
    }

    #[test]
    fn a_head_that_carries_nothing_is_not_ours() {
        let mut f = RxInFlight::new();
        assert_eq!(f.complete(0), None);
        let past = u16::try_from(RX_BUFS_MAX).expect("small");
        assert_eq!(f.complete(past), None);
        assert_eq!(f.complete(u16::MAX), None);
    }

    #[test]
    fn a_head_outside_the_queue_or_a_buffer_outside_the_layout_is_refused() {
        let mut f = RxInFlight::new();
        let past = u16::try_from(RX_BUFS_MAX).expect("small");
        assert!(!f.post(past, 0));
        assert!(!f.post(u16::MAX, 0));
        assert!(!f.post(0, RX_BUFS_MAX));
        assert!(!f.post(0, usize::MAX));
        // Nothing was recorded by the refusals.
        assert_eq!(f.complete(0), None);
    }

    #[test]
    fn a_head_or_a_buffer_already_in_flight_is_refused_and_changes_nothing() {
        let mut f = RxInFlight::new();
        assert!(f.post(1, 2));
        // The same head again, with another buffer.
        assert!(!f.post(1, 3));
        // The same buffer again, under another head.
        assert!(!f.post(4, 2));
        assert_eq!(f.complete(4), None);
        assert_eq!(f.complete(1), Some(2));
        // Once back, the buffer and the head may go out again.
        assert!(f.post(4, 2));
        assert!(f.post(1, 3));
    }

    // ---- the report cap (spec N6, Review Focus 5) ----

    #[test]
    fn the_first_four_frames_are_reported_with_n_1_to_4() {
        let mut r = RxReport::new();
        assert_eq!(RX_REPORT_MAX, 4);
        assert_eq!(r.seen(), 0);
        let got: Vec<Option<u32>> = (0..4).map(|_| r.record()).collect();
        assert_eq!(got, [Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(r.seen(), 4);
    }

    #[test]
    fn later_frames_are_counted_silently() {
        let mut r = RxReport::new();
        for _ in 0..4 {
            assert!(r.record().is_some());
        }
        for i in 5..=1000u32 {
            assert_eq!(r.record(), None, "frame {i}");
            assert_eq!(r.seen(), i);
        }
    }

    #[test]
    fn the_count_saturates_and_never_wraps_back_into_the_reported_range() {
        let mut r = RxReport { seen: u32::MAX - 2 };
        assert_eq!(r.record(), None);
        assert_eq!(r.seen(), u32::MAX - 1);
        assert_eq!(r.record(), None);
        assert_eq!(r.seen(), u32::MAX);
        // A wrap would put the count at 0 and the next frame at `n=1`.
        for _ in 0..8 {
            assert_eq!(r.record(), None);
            assert_eq!(r.seen(), u32::MAX);
        }
    }

    // ---- the transmit buffer (Review Focus 7) ----

    #[test]
    fn the_boot_frame_is_completed_once() {
        let mut tx = TxOnce::new();
        assert!(!tx.done());
        assert!(tx.sent(3));
        assert!(!tx.done());
        assert_eq!(tx.complete(3), Ok(()));
        assert!(tx.done());
    }

    #[test]
    fn a_second_completion_of_the_same_head_is_a_fault() {
        let mut tx = TxOnce::new();
        assert!(tx.sent(0));
        assert_eq!(tx.complete(0), Ok(()));
        assert_eq!(tx.complete(0), Err(TxFault::Again(0)));
        assert_eq!(tx.complete(0), Err(TxFault::Again(0)));
        assert!(tx.done());
    }

    #[test]
    fn the_buffer_is_never_sent_twice() {
        let mut tx = TxOnce::new();
        assert!(tx.sent(0));
        assert!(!tx.sent(0));
        assert!(!tx.sent(1));
        assert_eq!(tx.complete(0), Ok(()));
        // Not after it came back either.
        assert!(!tx.sent(0));
        assert!(!tx.sent(1));
        assert_eq!(tx.complete(0), Err(TxFault::Again(0)));
    }

    #[test]
    fn a_completion_before_anything_was_sent_is_a_fault() {
        let mut tx = TxOnce::new();
        for head in [0u16, 1, 7, u16::MAX] {
            assert_eq!(tx.complete(head), Err(TxFault::NotSent), "head {head}");
        }
        // And it does not count as the send.
        assert!(tx.sent(2));
        assert_eq!(tx.complete(2), Ok(()));
    }

    #[test]
    fn a_completion_of_another_head_is_a_fault_and_changes_nothing() {
        let mut tx = TxOnce::new();
        assert!(tx.sent(5));
        assert_eq!(tx.complete(4), Err(TxFault::NotOurs(4)));
        assert!(!tx.done());
        // The real completion still lands, once.
        assert_eq!(tx.complete(5), Ok(()));
        assert_eq!(tx.complete(6), Err(TxFault::NotOurs(6)));
        assert_eq!(tx.complete(5), Err(TxFault::Again(5)));
    }
}

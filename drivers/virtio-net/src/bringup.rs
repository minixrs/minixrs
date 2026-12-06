// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The pure half of virtio-net's bring-up (slice 6.9, spec N3/N4): the one
//! feature the driver asks for and the word it accepts, the two queues'
//! indices, where the MAC sits in the configuration space, and where the two
//! queues and the packet buffers sit in the DMA run. Host-tested; `main.rs`
//! does the kernel calls and register accesses around it. (The DMA cookie
//! check is `minixrs_driver_rt::cookie_ok`.)
//!
//! These constants live here and not in `kernel-shared` (spec N14): nothing
//! else — and no C — reads them.

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

use minixrs_driver_rt::transport::{VIRTIO_F_VERSION_1, accept_features};
use minixrs_driver_rt::{DmaBuf, DmaRegion, QUEUE_SIZE, QueueLayout, QueueMem};
use minixrs_kernel_shared::message::USER_PAGE_SIZE;

/// The bit virtio-net's interrupt notifications carry in the pending word.
pub const VNET_IRQ_NOTIFY_ID: u8 = 0;

// ---- features (spec N3) ----

/// `VIRTIO_NET_F_MAC` (bit 5): the device has a MAC address of its own, in
/// configuration space at [`VIRTIO_NET_CFG_MAC_OFF`].
pub const VIRTIO_NET_F_MAC: u64 = 1 << 5;
/// Optional features requested: `MAC` and nothing else (spec N3) — no
/// checksum offload, no `MRG_RXBUF`, no control queue, no `STATUS`, no
/// multiqueue, whatever the device offers.
pub const VNET_WANTED_FEATURES: u64 = VIRTIO_NET_F_MAC;
/// The one feature word a usable device ends up with: `MAC | VERSION_1`,
/// `0x1_0000_0020`.
// The tests' statement of the word; the driver prints what `vnet_features`
// returned, so outside them nothing reads it.
#[cfg_attr(not(test), allow(dead_code))]
pub const VNET_FEATURES: u64 = VIRTIO_NET_F_MAC | VIRTIO_F_VERSION_1;

/// Why a virtio-net device's features make it unusable (spec N3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureRefusal {
    /// `VIRTIO_F_VERSION_1` is not in the word: not a modern device.
    NoVersion1,
    /// `VIRTIO_NET_F_MAC` is not in the word: a NIC with no address of its own
    /// cannot send the boot frame (spec N5).
    NoMac,
}

impl FeatureRefusal {
    /// A short reason for the `virtio FAIL step=features why=…` line: one
    /// token, no spaces.
    pub const fn as_str(&self) -> &'static str {
        match self {
            FeatureRefusal::NoVersion1 => "no-version-1",
            FeatureRefusal::NoMac => "no-mac",
        }
    }
}

/// The feature word the driver accepts from `word`, or why it cannot.
///
/// `word` may be what the device **offers** or what `driver-rt`'s `negotiate`
/// returned as **accepted** (`VNET_WANTED_FEATURES ∩ offered`, plus
/// `VERSION_1`): either way the answer is [`VNET_FEATURES`] exactly, whatever
/// else the word holds, or the refusal. The two agree — the accepted word of an
/// offer gets the same answer as the offer — so `main.rs` can check the word
/// `negotiate` hands back. `VERSION_1` is checked first, as `accept_features`
/// does.
pub const fn vnet_features(word: u64) -> Result<u64, FeatureRefusal> {
    let Some(accepted) = accept_features(word, VNET_WANTED_FEATURES) else {
        return Err(FeatureRefusal::NoVersion1);
    };
    if accepted & VIRTIO_NET_F_MAC == 0 {
        return Err(FeatureRefusal::NoMac);
    }
    Ok(accepted)
}

// ---- queues and configuration space (spec N3, N4) ----

/// Queue index of `receiveq1`, the device-to-driver queue of received frames.
pub const RX_QUEUE: u16 = 0;
/// Queue index of `transmitq1`, the driver-to-device queue of frames to send.
/// No other queue (control, more pairs) is configured (spec N3).
pub const TX_QUEUE: u16 = 1;

/// Bytes of `struct virtio_net_hdr` in front of every frame, both ways. Under
/// `VIRTIO_F_VERSION_1` it is 12 whether or not `MRG_RXBUF` is negotiated:
/// `flags`, `gso_type`, `hdr_len`, `gso_size`, `csum_start`, `csum_offset`,
/// `num_buffers`.
pub const VIRTIO_NET_HDR_LEN: usize = 12;
/// The longest Ethernet frame the device may deliver with no `GUEST_TSO*`,
/// `GUEST_UFO` or `MRG_RXBUF` negotiated: 14 bytes of header and a 1500-byte
/// payload, without the FCS.
pub const ETH_FRAME_MAX: usize = 1514;
/// Bytes in one receive buffer: a header and the longest frame, 1526.
pub const RX_BUF_LEN: usize = VIRTIO_NET_HDR_LEN + ETH_FRAME_MAX;
/// Bytes in the transmit buffer: as a receive buffer, room for a header and
/// the longest frame. The boot frame uses the front of it; `main.rs` posts a
/// prefix of exactly what it wrote.
pub const TX_BUF_LEN: usize = RX_BUF_LEN;

/// Offset of `mac` (six `u8`s, read byte-wide) in the device's configuration
/// space, `struct virtio_net_config`. Defined only under [`VIRTIO_NET_F_MAC`].
pub const VIRTIO_NET_CFG_MAC_OFF: usize = 0;
/// Bytes in `mac`, and in any Ethernet address.
pub const ETH_ALEN: usize = 6;

// ---- the DMA run (spec N3) ----

/// The most receive buffers the layout hands out: one per `receiveq1` entry,
/// and the driver's queue has at most `QUEUE_SIZE` entries.
pub const RX_BUFS_MAX: usize = QUEUE_SIZE as usize;
/// Receive buffers to a page: two 1526-byte buffers fit a 4096-byte page,
/// three do not, and none crosses into the next page.
pub const RX_BUFS_PER_PAGE: usize = 2;

/// Page of the DMA run holding `receiveq1` (descriptor table and both rings).
pub const VNET_RXQ_PAGE: u64 = 0;
/// Page of the DMA run holding `transmitq1`.
pub const VNET_TXQ_PAGE: u64 = 1;
/// First of the pages holding the receive buffers (device-writable).
pub const VNET_RX_FIRST_PAGE: u64 = 2;
/// Pages holding the receive buffers: pages 2 to 5.
pub const VNET_RX_PAGES: u64 = (RX_BUFS_MAX / RX_BUFS_PER_PAGE) as u64;
/// Page of the DMA run holding the one transmit buffer (driver-written).
pub const VNET_TX_PAGE: u64 = 6;
/// Pages of the DMA run the layout uses; a shorter run is refused.
pub const VNET_PAGES: u64 = 7;

// The queues are split off the front of the run, so their pages come first, in
// order; then the receive pages, then the transmit page, then nothing.
const _: () = assert!(VNET_RXQ_PAGE == 0 && VNET_TXQ_PAGE == 1);
const _: () = assert!(VNET_RX_FIRST_PAGE == VNET_TXQ_PAGE + 1);
const _: () = assert!(RX_BUFS_MAX.is_multiple_of(RX_BUFS_PER_PAGE));
const _: () = assert!(VNET_TX_PAGE == VNET_RX_FIRST_PAGE + VNET_RX_PAGES);
const _: () = assert!(VNET_PAGES == VNET_TX_PAGE + 1);
// `RX_BUFS_PER_PAGE` buffers end inside their page; the transmit buffer fits
// its own.
const _: () = assert!((RX_BUFS_PER_PAGE * RX_BUF_LEN) as u64 <= USER_PAGE_SIZE);
const _: () = assert!(TX_BUF_LEN as u64 <= USER_PAGE_SIZE);

/// Where virtio-net's two queues and its packet buffers sit in its DMA run.
///
/// Not `Copy` or `Clone`: `rxq` and `txq` are the one handle on each queue
/// page and move into `VirtQueue::new`. The buffers are `Copy` and come from
/// the rest of the run, so none can reach a queue page.
#[derive(Debug)]
pub struct VnetLayout {
    /// `receiveq1`'s page (queue [`RX_QUEUE`]).
    pub rxq: QueueMem,
    /// `transmitq1`'s page (queue [`TX_QUEUE`]).
    pub txq: QueueMem,
    /// The receive buffers, [`RX_BUF_LEN`] bytes each, disjoint: the first `n`
    /// entries are `Some` and the rest `None`, where `n` is `receiveq1`'s size.
    /// Buffer `i` is at byte `(i % 2) * RX_BUF_LEN` of page
    /// `VNET_RX_FIRST_PAGE + i / 2`.
    pub rx_bufs: [Option<DmaBuf>; RX_BUFS_MAX],
    /// The transmit buffer, [`TX_BUF_LEN`] bytes at the start of page
    /// [`VNET_TX_PAGE`].
    pub tx_buf: DmaBuf,
}

/// Lay virtio-net out in `region`, consuming it (spec N3): `receiveq1` on page
/// 0, `transmitq1` on page 1, `rxq.size` receive buffers two to a page on pages
/// 2–5, and the transmit buffer on page 6.
///
/// `rxq` and `txq` are the layouts of the queues the driver sized — each
/// `queue_layout` of `clamp_queue_size(QueueNumMax)` for its own queue — so
/// each size is `min(QueueNumMax, QUEUE_SIZE)` (as a power of two). The two may
/// differ: each queue is sized under its own `QueueNumMax`, every entry of
/// `receiveq1` gets a buffer, and `transmitq1` carries one buffer whatever its
/// size.
///
/// `None` unless the run is page-aligned at both ends of the translation,
/// holds all [`VNET_PAGES`] pages, each queue fits in one page, each size is in
/// `1..=RX_BUFS_MAX`, and no buffer has been handed out of `region` yet. Both
/// queue pages are split off before any buffer is taken, which is what keeps
/// every buffer away from the rings.
pub fn vnet_layout(region: DmaRegion, rxq: QueueLayout, txq: QueueLayout) -> Option<VnetLayout> {
    let run = region.run();
    if !run.va.is_multiple_of(USER_PAGE_SIZE) || !run.pa.is_multiple_of(USER_PAGE_SIZE) {
        return None;
    }
    if run.len < VNET_PAGES.checked_mul(USER_PAGE_SIZE)? {
        return None;
    }
    for q in [&rxq, &txq] {
        if u64::try_from(q.bytes).ok()? > USER_PAGE_SIZE {
            return None;
        }
        // A size above `RX_BUFS_MAX` is not one `clamp_queue_size` produces,
        // and `VirtQueue::new` would refuse it.
        let size = usize::from(q.size);
        if size == 0 || size > RX_BUFS_MAX {
            return None;
        }
    }
    let count = usize::from(rxq.size);
    let page_len = usize::try_from(USER_PAGE_SIZE).ok()?;
    // Page 0 of the run (`VNET_RXQ_PAGE`) becomes `receiveq1`'s and page 1
    // (`VNET_TXQ_PAGE`) `transmitq1`'s, both asserted above; `rest` then
    // starts at page `VNET_RX_FIRST_PAGE`, so a page of the run is that many
    // pages earlier in it.
    let (rxq_mem, after_rxq) = region.split_queue(page_len)?;
    let (txq_mem, rest) = after_rxq.split_queue(page_len)?;
    // Byte offset in `rest` of page `page` of the run.
    let page_off = |page: u64| -> Option<usize> {
        let in_rest = page.checked_sub(VNET_RX_FIRST_PAGE)?;
        usize::try_from(in_rest.checked_mul(USER_PAGE_SIZE)?).ok()
    };
    let mut rx_bufs = [None; RX_BUFS_MAX];
    for (i, slot) in rx_bufs.iter_mut().take(count).enumerate() {
        let page = VNET_RX_FIRST_PAGE.checked_add(u64::try_from(i / RX_BUFS_PER_PAGE).ok()?)?;
        let within = (i % RX_BUFS_PER_PAGE).checked_mul(RX_BUF_LEN)?;
        let off = page_off(page)?.checked_add(within)?;
        // `DmaRegion::buf` refuses a range the remainder does not wholly hold.
        *slot = Some(rest.buf(off, RX_BUF_LEN)?);
    }
    let tx_buf = rest.buf(page_off(VNET_TX_PAGE)?, TX_BUF_LEN)?;
    Some(VnetLayout {
        rxq: rxq_mem,
        txq: txq_mem,
        rx_bufs,
        tx_buf,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_driver_rt::{DmaRun, VirtQueue, clamp_queue_size, queue_layout};

    const PA: u64 = 0x4800_0000;
    const PAGE: u64 = USER_PAGE_SIZE;
    /// Host pages behind each test region: the seven the layout uses and one
    /// to spare, so a run can start a page in.
    const HOST_PAGES: u64 = 8;

    #[repr(C, align(4096))]
    struct Pages([u8; (HOST_PAGES * PAGE) as usize]);

    /// Zeroed, page-aligned host pages for the regions of one test, **freed
    /// when this is dropped** — which production memory never is. `DmaBuf`s
    /// are `Copy` and carry no lifetime, so the rule is the one `driver-rt`'s
    /// `HostDma` states: declare the `HostPages` first in the test and use
    /// nothing made from it after it is dropped. (Freed rather than leaked so
    /// that Miri's leak check passes.)
    struct HostPages(*mut Pages);

    impl HostPages {
        fn new() -> Self {
            Self(Box::into_raw(Box::new(Pages(
                [0; (HOST_PAGES * PAGE) as usize],
            ))))
        }

        /// A region over `len` bytes of these pages, starting `skip` bytes in,
        /// with physical address `pa`. Each call adopts the memory afresh: a
        /// test makes a new region only once the last one's handles are done
        /// with, and every access is a volatile raw-pointer one either way.
        fn region(&self, skip: u64, pa: u64, len: u64) -> DmaRegion {
            assert!(skip + len <= HOST_PAGES * PAGE);
            let run = DmaRun {
                va: self.0.expose_provenance() as u64 + skip,
                pa,
                len,
            };
            // SAFETY: `skip..skip + len` lies inside the allocation (asserted
            // above), which is writable, has no reference to it, and outlives
            // every use of the region under this type's rule.
            unsafe { DmaRegion::new(run) }.expect("a valid host run")
        }

        /// The seven pages the layout uses, from the start, at [`PA`].
        fn whole(&self) -> DmaRegion {
            self.region(0, PA, VNET_PAGES * PAGE)
        }
    }

    impl Drop for HostPages {
        fn drop(&mut self) {
            // SAFETY: the pointer came from `Box::into_raw` in `new` and is
            // freed once, here.
            drop(unsafe { Box::from_raw(self.0) });
        }
    }

    fn q(size: u16) -> QueueLayout {
        queue_layout(size).expect("a valid queue size")
    }

    fn q8() -> QueueLayout {
        q(QUEUE_SIZE)
    }

    fn layout(r: DmaRegion) -> Option<VnetLayout> {
        vnet_layout(r, q8(), q8())
    }

    /// The receive buffers a layout handed out, in index order.
    fn rx_bufs(l: &VnetLayout) -> Vec<DmaBuf> {
        l.rx_bufs.iter().flatten().copied().collect()
    }

    /// Whether `[a, a + a_len)` and `[b, b + b_len)` share a byte.
    fn overlap(a: u64, a_len: u32, b: u64, b_len: u32) -> bool {
        a < b + u64::from(b_len) && b < a + u64::from(a_len)
    }

    // ---- features (spec N3, Review Focus 2) ----

    /// A `virtio-net-device`'s default offer in QEMU 11 (the `DEFINE_PROP_BIT64`
    /// defaults of `hw/net/virtio-net.c` and the transport's own bits) — read
    /// from the source, not the device; Task 2's boot prints the word the
    /// device accepted.
    const QEMU_DEFAULT_OFFER: u64 = (1 << 0) // CSUM
        | (1 << 1) // GUEST_CSUM
        | (1 << 2) // CTRL_GUEST_OFFLOADS
        | (1 << 5) // MAC
        | (1 << 7) // GUEST_TSO4
        | (1 << 8) // GUEST_TSO6
        | (1 << 9) // GUEST_ECN
        | (1 << 10) // GUEST_UFO
        | (1 << 11) // HOST_TSO4
        | (1 << 12) // HOST_TSO6
        | (1 << 13) // HOST_ECN
        | (1 << 14) // HOST_UFO
        | (1 << 15) // MRG_RXBUF
        | (1 << 16) // STATUS
        | (1 << 17) // CTRL_VQ
        | (1 << 18) // CTRL_RX
        | (1 << 19) // CTRL_VLAN
        | (1 << 20) // CTRL_RX_EXTRA
        | (1 << 21) // GUEST_ANNOUNCE
        | (1 << 23) // CTRL_MAC_ADDR
        | (1 << 24) // NOTIFY_ON_EMPTY
        | (1 << 27) // ANY_LAYOUT
        | (1 << 28) // RING_INDIRECT_DESC
        | (1 << 29) // RING_EVENT_IDX
        | (1 << 32); // VERSION_1

    #[test]
    fn the_mac_feature_is_bit_5_and_the_accepted_word_is_0x100000020() {
        assert_eq!(VIRTIO_NET_F_MAC, 0x20);
        assert_eq!(VNET_WANTED_FEATURES, 0x20);
        assert_eq!(VNET_FEATURES, 0x1_0000_0020);
    }

    #[test]
    fn qemus_default_offer_is_accepted_as_mac_and_version_1_only() {
        assert_eq!(vnet_features(QEMU_DEFAULT_OFFER), Ok(0x1_0000_0020));
    }

    #[test]
    fn whatever_else_is_offered_only_mac_and_version_1_are_accepted() {
        assert_eq!(vnet_features(u64::MAX), Ok(0x1_0000_0020));
        assert_eq!(vnet_features(VNET_FEATURES), Ok(0x1_0000_0020));
        // Every single extra bit, one at a time.
        for bit in 0..64 {
            let offer = VNET_FEATURES | (1u64 << bit);
            assert_eq!(vnet_features(offer), Ok(0x1_0000_0020), "bit {bit}");
        }
    }

    #[test]
    fn a_device_without_mac_is_refused() {
        assert_eq!(
            vnet_features(QEMU_DEFAULT_OFFER & !VIRTIO_NET_F_MAC),
            Err(FeatureRefusal::NoMac)
        );
        assert_eq!(
            vnet_features(VIRTIO_F_VERSION_1),
            Err(FeatureRefusal::NoMac)
        );
        assert_eq!(vnet_features(!VIRTIO_NET_F_MAC), Err(FeatureRefusal::NoMac));
    }

    #[test]
    fn a_device_without_version_1_is_refused_first() {
        assert_eq!(
            vnet_features(QEMU_DEFAULT_OFFER & !VIRTIO_F_VERSION_1),
            Err(FeatureRefusal::NoVersion1)
        );
        // Neither bit: `VERSION_1` is the reason given.
        assert_eq!(vnet_features(0), Err(FeatureRefusal::NoVersion1));
        assert_eq!(
            vnet_features(VIRTIO_NET_F_MAC),
            Err(FeatureRefusal::NoVersion1)
        );
    }

    /// `main.rs` checks the word `negotiate` returned; that word must get the
    /// same answer as the offer it came from.
    #[test]
    fn the_accepted_word_of_an_offer_gets_the_offers_answer() {
        for offer in [
            QEMU_DEFAULT_OFFER,
            QEMU_DEFAULT_OFFER & !VIRTIO_NET_F_MAC,
            u64::MAX,
            VIRTIO_F_VERSION_1,
            VNET_FEATURES,
        ] {
            let accepted = accept_features(offer, VNET_WANTED_FEATURES).unwrap();
            assert_eq!(vnet_features(accepted), vnet_features(offer), "{offer:#x}");
        }
    }

    #[test]
    fn each_refusal_is_one_distinct_token() {
        let all = [
            (FeatureRefusal::NoVersion1, "no-version-1"),
            (FeatureRefusal::NoMac, "no-mac"),
        ];
        for (why, want) in all {
            assert_eq!(why.as_str(), want);
            assert!(why.as_str().bytes().all(|b| b.is_ascii_graphic()));
        }
    }

    // ---- queues and configuration space (spec N3, N4) ----

    #[test]
    fn receive_is_queue_0_and_transmit_is_queue_1() {
        assert_eq!((RX_QUEUE, TX_QUEUE), (0, 1));
    }

    #[test]
    fn the_header_is_12_bytes_and_a_receive_buffer_1526() {
        assert_eq!(VIRTIO_NET_HDR_LEN, 12);
        assert_eq!(ETH_FRAME_MAX, 1514);
        assert_eq!(RX_BUF_LEN, 1526);
        assert_eq!(TX_BUF_LEN, 1526);
    }

    /// `struct virtio_net_config` (virtio 1.x, device type 1): `mac[6]` first.
    #[test]
    fn the_mac_is_the_first_six_bytes_of_configuration_space() {
        assert_eq!(VIRTIO_NET_CFG_MAC_OFF, 0);
        assert_eq!(ETH_ALEN, 6);
    }

    // ---- the DMA layout (spec N3, Review Focus 1) ----

    #[test]
    fn the_page_numbers_every_layout_test_rests_on() {
        assert_eq!(USER_PAGE_SIZE, 4096);
        assert_eq!(QUEUE_SIZE, 8);
        assert_eq!(RX_BUFS_MAX, 8);
        assert_eq!(RX_BUFS_PER_PAGE, 2);
        assert_eq!(
            (
                VNET_RXQ_PAGE,
                VNET_TXQ_PAGE,
                VNET_RX_FIRST_PAGE,
                VNET_RX_PAGES,
                VNET_TX_PAGE
            ),
            (0, 1, 2, 4, 6)
        );
        assert_eq!(VNET_PAGES * USER_PAGE_SIZE, 28672);
        // Two buffers take 3052 bytes of their page; a third would end at
        // 4578, past it.
        assert_eq!(2 * RX_BUF_LEN, 3052);
        assert_eq!(3 * RX_BUF_LEN, 4578);
    }

    #[test]
    fn layout_puts_receiveq1_on_page_0_and_transmitq1_on_page_1() {
        let m = HostPages::new();
        let r = m.whole();
        let va = r.run().va;
        let l = layout(r).expect("a seven-page run");
        assert_eq!((l.rxq.pa(), l.rxq.va()), (0x4800_0000, va));
        assert_eq!(l.rxq.len(), 4096);
        assert_eq!((l.txq.pa(), l.txq.va()), (0x4800_1000, va + 0x1000));
        assert_eq!(l.txq.len(), 4096);
    }

    #[test]
    fn layout_puts_eight_receive_buffers_two_to_a_page_on_pages_2_to_5() {
        let m = HostPages::new();
        let r = m.whole();
        let va = r.run().va;
        let l = layout(r).unwrap();
        assert!(l.rx_bufs.iter().all(Option::is_some));
        let got: Vec<(u64, u64, u32)> = rx_bufs(&l)
            .iter()
            .map(|b| (b.pa(), b.va() - va, b.len()))
            .collect();
        // By hand: page p starts at p * 0x1000; the second buffer of a page
        // starts 1526 = 0x5F6 bytes into it.
        assert_eq!(
            got,
            [
                (0x4800_2000, 0x2000, 1526),
                (0x4800_25F6, 0x25F6, 1526),
                (0x4800_3000, 0x3000, 1526),
                (0x4800_35F6, 0x35F6, 1526),
                (0x4800_4000, 0x4000, 1526),
                (0x4800_45F6, 0x45F6, 1526),
                (0x4800_5000, 0x5000, 1526),
                (0x4800_55F6, 0x55F6, 1526),
            ]
        );
    }

    #[test]
    fn layout_puts_the_transmit_buffer_at_the_start_of_page_6() {
        let m = HostPages::new();
        let r = m.whole();
        let va = r.run().va;
        let l = layout(r).unwrap();
        assert_eq!(
            (l.tx_buf.pa(), l.tx_buf.va() - va, l.tx_buf.len()),
            (0x4800_6000, 0x6000, 1526)
        );
    }

    /// Review Focus 1: no receive buffer crosses a page boundary.
    #[test]
    fn no_buffer_crosses_a_page_boundary() {
        let m = HostPages::new();
        let l = layout(m.whole()).unwrap();
        let mut all = rx_bufs(&l);
        all.push(l.tx_buf);
        for b in &all {
            let first = b.pa() / PAGE;
            let last = (b.pa() + u64::from(b.len()) - 1) / PAGE;
            assert_eq!(first, last, "{b:?}");
        }
    }

    #[test]
    fn no_buffer_overlaps_a_queue_page_or_another_buffer() {
        let m = HostPages::new();
        let l = layout(m.whole()).unwrap();
        let mut all = rx_bufs(&l);
        all.push(l.tx_buf);
        assert_eq!(all.len(), 9);
        for (i, a) in all.iter().enumerate() {
            for (qpa, qva, qlen) in [
                (l.rxq.pa(), l.rxq.va(), l.rxq.len()),
                (l.txq.pa(), l.txq.va(), l.txq.len()),
            ] {
                assert!(!overlap(a.pa(), a.len(), qpa, qlen), "{a:?}");
                assert!(!overlap(a.va(), a.len(), qva, qlen), "{a:?}");
            }
            // Past both queue pages and inside the seven, by number.
            assert!(a.pa() >= 0x4800_2000, "{a:?}");
            assert!(a.pa() + u64::from(a.len()) <= 0x4800_7000, "{a:?}");
            for (j, b) in all.iter().enumerate() {
                if i != j {
                    assert!(!overlap(a.pa(), a.len(), b.pa(), b.len()), "{i} {j}");
                    assert!(!overlap(a.va(), a.len(), b.va(), b.len()), "{i} {j}");
                }
            }
        }
        // The two queues do not overlap each other either.
        assert!(!overlap(l.rxq.pa(), l.rxq.len(), l.txq.pa(), l.txq.len()));
    }

    /// `n = min(QueueNumMax, QUEUE_SIZE)` for `receiveq1`: a device with a
    /// smaller queue gets that many receive buffers, the first `n` slots.
    #[test]
    fn layout_hands_out_one_receive_buffer_per_receiveq1_entry() {
        let m = HostPages::new();
        for (device_max, want) in [(1u16, 1usize), (2, 2), (3, 2), (4, 4), (8, 8), (256, 8)] {
            let size = clamp_queue_size(device_max).unwrap();
            let l = vnet_layout(m.whole(), q(size), q8()).expect("a valid size");
            assert_eq!(rx_bufs(&l).len(), want, "QueueNumMax {device_max}");
            for (i, slot) in l.rx_bufs.iter().enumerate() {
                assert_eq!(
                    slot.is_some(),
                    i < want,
                    "QueueNumMax {device_max} slot {i}"
                );
            }
            // The transmit buffer is there whatever `receiveq1`'s size.
            assert_eq!(l.tx_buf.pa(), 0x4800_6000);
        }
    }

    /// The two queues are sized apart, each under its own `QueueNumMax`, and
    /// need not match.
    #[test]
    fn the_two_queue_sizes_may_differ() {
        let m = HostPages::new();
        for (rx, tx) in [(8u16, 1u16), (1, 8), (2, 4), (4, 2)] {
            let l = vnet_layout(m.whole(), q(rx), q(tx)).expect("sizes in range");
            assert_eq!(rx_bufs(&l).len(), usize::from(rx), "rx {rx} tx {tx}");
            assert_eq!(l.tx_buf.len(), 1526);
        }
    }

    #[test]
    fn layout_keeps_the_placement_relative_to_the_run() {
        let m = HostPages::new();
        // Wherever the run starts: here one page into the host memory, at
        // another PA.
        let pa = PA + 0x9000;
        let r = m.region(PAGE, pa, VNET_PAGES * PAGE);
        let run = r.run();
        assert_eq!(run.pa, pa);
        let l = layout(r).unwrap();
        assert_eq!((l.rxq.pa(), l.rxq.va()), (run.pa, run.va));
        assert_eq!((l.txq.pa(), l.txq.va()), (run.pa + 0x1000, run.va + 0x1000));
        for (i, b) in rx_bufs(&l).iter().enumerate() {
            let off = 0x2000 + 0x1000 * (i as u64 / 2) + 1526 * (i as u64 % 2);
            assert_eq!((b.pa(), b.va()), (run.pa + off, run.va + off), "buffer {i}");
        }
        assert_eq!(
            (l.tx_buf.pa(), l.tx_buf.va()),
            (run.pa + 0x6000, run.va + 0x6000)
        );
        // The same numbers through the page constants.
        assert_eq!(l.rxq.pa(), run.pa + VNET_RXQ_PAGE * PAGE);
        assert_eq!(l.txq.pa(), run.pa + VNET_TXQ_PAGE * PAGE);
        assert_eq!(
            l.rx_bufs[0].unwrap().pa(),
            run.pa + VNET_RX_FIRST_PAGE * PAGE
        );
        assert_eq!(l.tx_buf.pa(), run.pa + VNET_TX_PAGE * PAGE);
    }

    #[test]
    fn a_buffer_refuses_an_access_past_its_end_and_leaves_its_neighbours_alone() {
        let m = HostPages::new();
        let l = layout(m.whole()).unwrap();
        let mut all = rx_bufs(&l);
        all.push(l.tx_buf);
        for (i, b) in all.iter().enumerate() {
            let fill = [i as u8 + 1; RX_BUF_LEN];
            assert!(b.write_from(0, &fill));
            assert!(!b.write_from(0, &[0u8; RX_BUF_LEN + 1]));
            assert!(!b.write_from(RX_BUF_LEN, &[0]));
            assert!(!b.write_from(1, &fill));
        }
        // Each still holds what was written to it, and only that: the two
        // buffers sharing a page did not run into each other.
        for (i, b) in all.iter().enumerate() {
            let mut got = [0u8; RX_BUF_LEN];
            assert!(b.read_into(0, &mut got));
            assert!(got.iter().all(|&x| x == i as u8 + 1), "buffer {i}");
        }
    }

    /// What Task 2 does with the layout: each queue page builds a queue,
    /// every receive buffer can be posted to `receiveq1` device-writable, and
    /// the transmit buffer's prefix to `transmitq1` driver-written.
    #[test]
    fn the_queue_pages_build_queues_that_take_the_buffers() {
        let m = HostPages::new();
        for size in [1u16, 2, 4, 8] {
            let l = vnet_layout(m.whole(), q(size), q(size)).unwrap();
            let all = rx_bufs(&l);
            let tx = l.tx_buf;
            let mut rxq = VirtQueue::new(l.rxq, q(size)).expect("a page holds the queue");
            let mut txq = VirtQueue::new(l.txq, q(size)).expect("a page holds the queue");
            for (i, b) in all.iter().enumerate() {
                assert!(rxq.add(&[], &[*b]).is_some(), "size {size} buffer {i}");
            }
            assert_eq!(rxq.num_free(), 0, "size {size}");
            let frame = tx.prefix(54).expect("54 bytes of 1526");
            assert!(txq.add(&[frame], &[]).is_some(), "size {size}");
            assert_eq!(txq.num_free(), size - 1, "size {size}");
        }
    }

    #[test]
    fn layout_refuses_a_region_that_already_lent_a_buffer() {
        let m = HostPages::new();
        // Any handle made before the split could cover a queue page.
        let r = m.whole();
        assert!(r.buf(0, 8).is_some());
        assert!(layout(r).is_none());
        // A peek is not a handle: the cookie check leaves the region whole.
        let r = m.whole();
        let mut word = [0u8; 8];
        assert!(r.peek(0, &mut word));
        assert!(layout(r).is_some());
    }

    #[test]
    fn layout_refuses_a_run_shorter_than_seven_pages() {
        let m = HostPages::new();
        for pages in 1..VNET_PAGES {
            assert!(
                layout(m.region(0, PA, pages * PAGE)).is_none(),
                "{pages} pages"
            );
        }
        // Six pages and the transmit buffer's bytes: the bytes would fit, but
        // the layout owns whole pages.
        assert!(layout(m.region(0, PA, 6 * PAGE + 1526)).is_none());
        // One byte short of the seventh page's end.
        assert!(layout(m.region(0, PA, 7 * PAGE - 1)).is_none());
        // Exactly seven pages is enough, and so is more.
        assert!(layout(m.region(0, PA, 7 * PAGE)).is_some());
        assert!(layout(m.region(0, PA, 8 * PAGE)).is_some());
    }

    #[test]
    fn layout_refuses_a_queue_larger_than_its_page() {
        let m = HostPages::new();
        let big = q(256);
        assert!(big.bytes > 0x1000);
        assert!(vnet_layout(m.whole(), big, q8()).is_none());
        assert!(vnet_layout(m.whole(), q8(), big).is_none());
    }

    /// A size-16 queue fits one page, but it is not a queue `clamp_queue_size`
    /// can produce and there are only eight receive buffer slots.
    #[test]
    fn layout_refuses_a_queue_of_more_than_eight_entries() {
        let m = HostPages::new();
        let sixteen = q(16);
        assert!(sixteen.bytes <= 0x1000);
        assert!(vnet_layout(m.whole(), sixteen, q8()).is_none());
        assert!(vnet_layout(m.whole(), q8(), sixteen).is_none());
    }

    #[test]
    fn layout_refuses_a_queue_of_no_entries() {
        let m = HostPages::new();
        // `queue_layout` never returns this; the fields are public, so a
        // caller could still build one.
        let none = QueueLayout { size: 0, ..q8() };
        assert!(vnet_layout(m.whole(), none, q8()).is_none());
        assert!(vnet_layout(m.whole(), q8(), none).is_none());
    }

    #[test]
    fn layout_refuses_an_unaligned_run() {
        let m = HostPages::new();
        let len = VNET_PAGES * PAGE;
        assert!(layout(m.region(0, PA + 16, len)).is_none());
        assert!(layout(m.region(16, PA, len)).is_none());
        assert!(layout(m.region(16, PA + 16, len)).is_none());
        assert!(layout(m.region(PAGE, PA, len)).is_some());
    }
}

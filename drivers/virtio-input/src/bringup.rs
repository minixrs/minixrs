// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The pure half of virtio-input's bring-up (slice 6.8, spec K3/K4): where the
//! one queue and the event buffers sit in the DMA run, where the fields of the
//! device's configuration space are, whether what the device says about itself
//! makes it a keyboard, and how its name is printed. Host-tested; `main.rs`
//! does the kernel calls and register accesses around it. (The DMA cookie check
//! is `minixrs_driver_rt::cookie_ok`.)

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

use minixrs_driver_rt::{DmaBuf, DmaRegion, QUEUE_SIZE, QueueLayout, QueueMem};
use minixrs_kernel_shared::input::{EV_ABS, EV_KEY, EV_REL};
use minixrs_kernel_shared::message::USER_PAGE_SIZE;

/// The bit virtio-input's interrupt notifications carry in the pending word.
pub const VINPUT_IRQ_NOTIFY_ID: u8 = 0;
/// Optional features requested: none (spec K3). virtio-input defines no
/// feature bits, so `negotiate` accepts `VIRTIO_F_VERSION_1` alone.
pub const VINPUT_WANTED_FEATURES: u64 = 0;
/// Queue index of `eventq`, the device-to-driver queue that carries input
/// events. `statusq` (queue 1, LED state toward the device) is never
/// configured (spec K3).
pub const EVENT_QUEUE: u16 = 0;

/// Bytes in one `struct virtio_input_event`: `type` (`u16` LE), `code` (`u16`
/// LE), `value` (`u32` LE). The device writes exactly one per buffer.
pub const VIRTIO_INPUT_EVENT_SIZE: usize = 8;
/// The most event buffers the layout hands out: one per `eventq` entry, and
/// the driver's queue has at most `QUEUE_SIZE` entries.
pub const EVENT_BUFS_MAX: usize = QUEUE_SIZE as usize;

/// Page of the DMA run holding `eventq` (descriptor table and both rings).
pub const VINPUT_EVQ_PAGE: u64 = 0;
/// Page of the DMA run holding every event buffer (the device writes them).
pub const VINPUT_EVENT_PAGE: u64 = 1;
/// Pages of the DMA run the layout uses; a shorter run is refused.
pub const VINPUT_PAGES: u64 = 2;

// The queue is split off the front of the run, so its page must be the first,
// and the event buffers' page must come after it, inside the run.
const _: () = assert!(VINPUT_EVQ_PAGE == 0);
const _: () = assert!(VINPUT_EVENT_PAGE > VINPUT_EVQ_PAGE && VINPUT_EVENT_PAGE < VINPUT_PAGES);
// Buffer `i` starts `i * VIRTIO_INPUT_EVENT_SIZE` bytes into the event page;
// the last one must end inside that page.
const _: () = assert!((EVENT_BUFS_MAX * VIRTIO_INPUT_EVENT_SIZE) as u64 <= USER_PAGE_SIZE);

/// Where virtio-input's queue and its event buffers sit in its DMA run.
///
/// Not `Copy` or `Clone`: `evq` is the one handle on the queue page and moves
/// into `VirtQueue::new`. The buffers are `Copy` and come from the rest of the
/// run, so none can reach the queue page.
#[derive(Debug)]
pub struct VinputLayout {
    /// `eventq`'s page (queue [`EVENT_QUEUE`]).
    pub evq: QueueMem,
    /// The event buffers, [`VIRTIO_INPUT_EVENT_SIZE`] bytes each, disjoint:
    /// the first `n` entries are `Some` and the rest `None`, where `n` is the
    /// queue's size. Buffer `i` is at byte `i * VIRTIO_INPUT_EVENT_SIZE` of
    /// page [`VINPUT_EVENT_PAGE`].
    pub bufs: [Option<DmaBuf>; EVENT_BUFS_MAX],
}

/// Lay virtio-input out in `region`, consuming it (spec K3): `eventq` on page
/// 0 and `evq.size` event buffers on page 1.
///
/// `evq` is the layout of the queue the driver sized — `queue_layout` of
/// `clamp_queue_size(QueueNumMax)` — so `evq.size` is `min(QueueNumMax,
/// QUEUE_SIZE)` (as a power of two) and every entry of the queue gets one
/// buffer.
///
/// `None` unless the run is page-aligned at both ends of the translation,
/// holds all [`VINPUT_PAGES`] pages, the queue fits in one page, its size is
/// in `1..=EVENT_BUFS_MAX`, and no buffer has been handed out of `region` yet.
/// The queue page is split off before any buffer is taken, which is what keeps
/// every buffer away from the rings.
pub fn vinput_layout(region: DmaRegion, evq: QueueLayout) -> Option<VinputLayout> {
    let run = region.run();
    if !run.va.is_multiple_of(USER_PAGE_SIZE) || !run.pa.is_multiple_of(USER_PAGE_SIZE) {
        return None;
    }
    if run.len < VINPUT_PAGES.checked_mul(USER_PAGE_SIZE)? {
        return None;
    }
    if u64::try_from(evq.bytes).ok()? > USER_PAGE_SIZE {
        return None;
    }
    // One buffer per queue entry. A size above `EVENT_BUFS_MAX` is not one
    // `clamp_queue_size` produces, and `VirtQueue::new` would refuse it.
    let count = usize::from(evq.size);
    if count == 0 || count > EVENT_BUFS_MAX {
        return None;
    }
    let page_len = usize::try_from(USER_PAGE_SIZE).ok()?;
    // Page 0 of the run (`VINPUT_EVQ_PAGE`, asserted above) becomes the
    // queue's; `rest` then starts at page 1, so a page of the run is one page
    // earlier in it.
    let (evq_mem, rest) = region.split_queue(page_len)?;
    let in_rest = VINPUT_EVENT_PAGE.checked_sub(VINPUT_EVQ_PAGE.checked_add(1)?)?;
    let page_off = usize::try_from(in_rest.checked_mul(USER_PAGE_SIZE)?).ok()?;
    let mut bufs = [None; EVENT_BUFS_MAX];
    for (i, slot) in bufs.iter_mut().take(count).enumerate() {
        let off = page_off.checked_add(i.checked_mul(VIRTIO_INPUT_EVENT_SIZE)?)?;
        // `DmaRegion::buf` refuses a range the remainder does not wholly hold.
        *slot = Some(rest.buf(off, VIRTIO_INPUT_EVENT_SIZE)?);
    }
    Some(VinputLayout { evq: evq_mem, bufs })
}

/// Offset of `select` (`u8`, written by the driver) in the device's
/// configuration space: which piece of information the device is asked for.
pub const VIRTIO_INPUT_CFG_SELECT_OFF: usize = 0;
/// Offset of `subsel` (`u8`, written by the driver): which instance of it —
/// for [`VIRTIO_INPUT_CFG_EV_BITS`], the event type whose bitmap is wanted.
pub const VIRTIO_INPUT_CFG_SUBSEL_OFF: usize = 1;
/// Offset of `size` (`u8`, read): how many bytes of the union the device
/// filled for the current `select` / `subsel`; 0 means "nothing".
pub const VIRTIO_INPUT_CFG_SIZE_OFF: usize = 2;
/// Offset of the union `u` (read): the answer, `size` bytes of it valid.
pub const VIRTIO_INPUT_CFG_UNION_OFF: usize = 8;
/// Bytes in the union `u`, and so the most `size` can validly be.
pub const VIRTIO_INPUT_CFG_UNION_LEN: usize = 128;

/// `select` value: the device's name, as a string with no terminator.
pub const VIRTIO_INPUT_CFG_ID_NAME: u8 = 0x01;
/// `select` value: the bitmap of event codes the device supports for the event
/// type in `subsel` (bit `c` of the bitmap, byte `c / 8`, is code `c`).
pub const VIRTIO_INPUT_CFG_EV_BITS: u8 = 0x11;

/// `subsel` value for [`VIRTIO_INPUT_CFG_EV_BITS`]: the bitmap of key codes.
pub const VIRTIO_INPUT_SUBSEL_KEY: u8 = EV_KEY as u8;
/// `subsel` value for [`VIRTIO_INPUT_CFG_EV_BITS`]: the bitmap of relative
/// axes.
pub const VIRTIO_INPUT_SUBSEL_REL: u8 = EV_REL as u8;
/// `subsel` value for [`VIRTIO_INPUT_CFG_EV_BITS`]: the bitmap of absolute
/// axes.
pub const VIRTIO_INPUT_SUBSEL_ABS: u8 = EV_ABS as u8;

// `subsel` is one byte and an evdev event type is a `u16`: the three casts
// above are exact only while the types the driver asks about fit a byte.
const _: () = assert!(EV_KEY <= 0xFF && EV_REL <= 0xFF && EV_ABS <= 0xFF);

/// Why a virtio-input device is not a keyboard (spec K4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotKeyboard {
    /// `EV_BITS` for `EV_KEY` reported no key at all: `size == 0`, or a bitmap
    /// with no bit set inside `size`.
    NoKeys,
    /// `EV_BITS` for `EV_REL` reported a non-zero `size`: the device has
    /// relative axes (a mouse).
    RelativeAxes,
    /// `EV_BITS` for `EV_ABS` reported a non-zero `size`: the device has
    /// absolute axes (a tablet).
    AbsoluteAxes,
}

impl NotKeyboard {
    /// A short reason for the `virtio FAIL step=kind why=…` line: one token,
    /// no spaces.
    pub const fn as_str(&self) -> &'static str {
        match self {
            NotKeyboard::NoKeys => "no-keys",
            NotKeyboard::RelativeAxes => "rel-axes",
            NotKeyboard::AbsoluteAxes => "abs-axes",
        }
    }
}

/// Decide whether the device is a keyboard from the three answers the driver
/// read out of its configuration space (spec K4): the `EV_KEY` bitmap with the
/// `size` reported for it, and the `size` reported for `EV_REL` and for
/// `EV_ABS`.
///
/// A keyboard has **at least one key bit, no relative axis and no absolute
/// axis**. The checks run in that order and the first that fails is the one
/// reported, so a mouse — which has buttons, and those are `EV_KEY` codes — is
/// [`NotKeyboard::RelativeAxes`], not `NoKeys`.
///
/// Only the first `key_size` bytes of `key_bits` are the bitmap; whatever
/// follows them is left over from an earlier answer and is not looked at. A
/// `key_size` above [`VIRTIO_INPUT_CFG_UNION_LEN`] (the device may not report
/// one) or above `key_bits.len()` is clamped to the smaller of the two, so
/// nothing is indexed out of bounds whatever the device says.
///
/// For the two axis types `size` alone decides: the bitmap is not read, and a
/// non-zero `size` refuses the device even if every bit in it were clear.
pub fn keyboard_kind(
    key_bits: &[u8],
    key_size: u8,
    rel_size: u8,
    abs_size: u8,
) -> Result<(), NotKeyboard> {
    let valid = usize::from(key_size)
        .min(VIRTIO_INPUT_CFG_UNION_LEN)
        .min(key_bits.len());
    // `valid <= key_bits.len()`, so the range is in bounds; `get` regardless.
    let bitmap = key_bits.get(..valid).unwrap_or(&[]);
    if bitmap.iter().all(|&byte| byte == 0) {
        return Err(NotKeyboard::NoKeys);
    }
    if rel_size != 0 {
        return Err(NotKeyboard::RelativeAxes);
    }
    if abs_size != 0 {
        return Err(NotKeyboard::AbsoluteAxes);
    }
    Ok(())
}

/// The device's `ID_NAME` as one printable token for the verdict line.
///
/// The verdict line is a list of `key=value` tokens separated by spaces, and
/// the name comes from the device, so it is made safe to sit in one:
///
/// - at most `size` bytes of `raw` are the name, and never more than
///   [`VIRTIO_INPUT_CFG_UNION_LEN`] or `raw.len()`;
/// - it stops at the first NUL (the virtio string has no terminator, but a
///   device that pads with one is not printed past it);
/// - a space becomes `_`, so the name stays one token;
/// - any other byte outside printable ASCII (`0x21..=0x7E`) becomes `?`;
/// - an empty name is the literal `-`.
///
/// The token is written to the front of `out` and returned as a `&str`
/// borrowed from it; nothing is allocated. It is never empty and never holds a
/// space or a control byte.
pub fn printable_name<'a>(
    raw: &[u8],
    size: u8,
    out: &'a mut [u8; VIRTIO_INPUT_CFG_UNION_LEN],
) -> &'a str {
    let valid = usize::from(size)
        .min(VIRTIO_INPUT_CFG_UNION_LEN)
        .min(raw.len());
    let mut len = 0usize;
    // `zip` stops at the shorter side, so neither `raw` nor `out` is indexed.
    for (dst, &byte) in out.iter_mut().zip(raw.iter().take(valid)) {
        *dst = match byte {
            0 => break,
            b' ' => b'_',
            0x21..=0x7E => byte,
            _ => b'?',
        };
        // Bounded by `out.len()`, so this cannot saturate.
        len = len.saturating_add(1);
    }
    if len == 0 {
        out[0] = b'-';
        len = 1;
    }
    // Every byte written above is ASCII, so this cannot fail; the fallback is
    // the empty-name token rather than a panic path.
    core::str::from_utf8(out.get(..len).unwrap_or(&[])).unwrap_or("-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_driver_rt::transport::accept_features;
    use minixrs_driver_rt::{DmaRun, VirtQueue, clamp_queue_size, queue_layout};
    use minixrs_kernel_shared::input::{KEY_A, KEY_ESC, KEY_RIGHTCTRL, KEY_SPACE};

    const PA: u64 = 0x4800_0000;
    const PAGE: u64 = USER_PAGE_SIZE;
    /// Host pages behind each test region.
    const HOST_PAGES: u64 = 4;

    #[repr(C, align(4096))]
    struct Pages([u8; (HOST_PAGES * PAGE) as usize]);

    /// A region over `len` bytes of leaked, page-aligned host memory, starting
    /// `skip` bytes in, with physical address `pa`.
    fn region(skip: u64, pa: u64, len: u64) -> DmaRegion {
        assert!(skip + len <= HOST_PAGES * PAGE);
        // Leaked on purpose: a DMA run is never unmapped.
        let base = Box::into_raw(Box::new(Pages([0; (HOST_PAGES * PAGE) as usize])));
        let run = DmaRun {
            va: base.expose_provenance() as u64 + skip,
            pa,
            len,
        };
        // SAFETY: `skip..skip + len` lies inside the leaked allocation (asserted
        // above), which is writable, never freed, and has no reference to it.
        unsafe { DmaRegion::new(run) }.expect("a valid host run")
    }

    fn q(size: u16) -> QueueLayout {
        queue_layout(size).expect("a valid queue size")
    }

    fn q8() -> QueueLayout {
        q(QUEUE_SIZE)
    }

    fn layout(r: DmaRegion) -> Option<VinputLayout> {
        vinput_layout(r, q8())
    }

    /// The buffers a layout handed out, in index order.
    fn bufs(l: &VinputLayout) -> Vec<DmaBuf> {
        l.bufs.iter().flatten().copied().collect()
    }

    /// Whether `[a, a + a_len)` and `[b, b + b_len)` share a byte.
    fn overlap(a: u64, a_len: u32, b: u64, b_len: u32) -> bool {
        a < b + u64::from(b_len) && b < a + u64::from(a_len)
    }

    // ---- the DMA layout (spec K3) ----

    #[test]
    fn the_page_size_is_4096_and_an_event_is_8_bytes() {
        // Every explicit number below rests on these.
        assert_eq!(USER_PAGE_SIZE, 4096);
        assert_eq!(VIRTIO_INPUT_EVENT_SIZE, 8);
        assert_eq!(EVENT_BUFS_MAX, 8);
        assert_eq!(QUEUE_SIZE, 8);
        assert_eq!(VINPUT_PAGES * USER_PAGE_SIZE, 8192);
        // All eight buffers take 64 bytes of their page.
        assert_eq!(EVENT_BUFS_MAX * VIRTIO_INPUT_EVENT_SIZE, 64);
    }

    #[test]
    fn layout_puts_the_queue_on_page_0() {
        let r = region(0, PA, HOST_PAGES * PAGE);
        let va = r.run().va;
        let l = layout(r).expect("a four-page run holds two pages");
        assert_eq!((l.evq.pa(), l.evq.va()), (0x4800_0000, va));
        assert_eq!(l.evq.len(), 4096);
    }

    #[test]
    fn layout_puts_eight_buffers_of_8_bytes_at_i_times_8_in_page_1() {
        let r = region(0, PA, HOST_PAGES * PAGE);
        let va = r.run().va;
        let l = layout(r).unwrap();
        assert!(l.bufs.iter().all(Option::is_some));
        let got: Vec<(u64, u64, u32)> = bufs(&l)
            .iter()
            .map(|b| (b.pa(), b.va() - va, b.len()))
            .collect();
        assert_eq!(
            got,
            [
                (0x4800_1000, 0x1000, 8),
                (0x4800_1008, 0x1008, 8),
                (0x4800_1010, 0x1010, 8),
                (0x4800_1018, 0x1018, 8),
                (0x4800_1020, 0x1020, 8),
                (0x4800_1028, 0x1028, 8),
                (0x4800_1030, 0x1030, 8),
                (0x4800_1038, 0x1038, 8),
            ]
        );
    }

    /// `n = min(QueueNumMax, QUEUE_SIZE)`: a device with a smaller queue gets
    /// that many buffers, the first `n` slots, and no more.
    #[test]
    fn layout_hands_out_one_buffer_per_queue_entry() {
        for (device_max, want) in [(1u16, 1usize), (2, 2), (4, 4), (8, 8), (64, 8), (1024, 8)] {
            let size = clamp_queue_size(device_max).unwrap();
            let r = region(0, PA, HOST_PAGES * PAGE);
            let l = vinput_layout(r, q(size)).expect("a valid size");
            assert_eq!(bufs(&l).len(), want, "QueueNumMax {device_max}");
            for (i, slot) in l.bufs.iter().enumerate() {
                assert_eq!(
                    slot.is_some(),
                    i < want,
                    "QueueNumMax {device_max} slot {i}"
                );
                if let Some(b) = slot {
                    assert_eq!(b.pa(), 0x4800_1000 + 8 * i as u64);
                    assert_eq!(b.len(), 8);
                }
            }
        }
    }

    #[test]
    fn no_buffer_overlaps_the_queue_page_or_another_buffer() {
        let l = layout(region(0, PA, HOST_PAGES * PAGE)).unwrap();
        let all = bufs(&l);
        assert_eq!(all.len(), 8);
        for (i, a) in all.iter().enumerate() {
            assert!(!overlap(a.pa(), a.len(), l.evq.pa(), l.evq.len()), "{a:?}");
            assert!(!overlap(a.va(), a.len(), l.evq.va(), l.evq.len()), "{a:?}");
            // Past the end of the queue page and inside the event page, by
            // number.
            assert!(a.pa() >= 0x4800_1000, "{a:?}");
            assert!(a.pa() + u64::from(a.len()) <= 0x4800_2000, "{a:?}");
            for (j, b) in all.iter().enumerate() {
                if i != j {
                    assert!(!overlap(a.pa(), a.len(), b.pa(), b.len()), "{i} {j}");
                    assert!(!overlap(a.va(), a.len(), b.va(), b.len()), "{i} {j}");
                }
            }
        }
        // The last buffer ends 0x40 into page 1.
        assert_eq!(all[7].pa() + u64::from(all[7].len()), 0x4800_1040);
    }

    #[test]
    fn layout_keeps_the_placement_relative_to_the_run() {
        // eventq = run page 0, the buffers = page 1, wherever the run starts:
        // here one page into the host memory, at another PA.
        let pa = PA + 0x7000;
        let r = region(PAGE, pa, 2 * PAGE);
        let run = r.run();
        assert_eq!(run.pa, pa);
        let l = layout(r).unwrap();
        assert_eq!((l.evq.pa(), l.evq.va()), (run.pa, run.va));
        for (i, b) in bufs(&l).iter().enumerate() {
            let off = 4096 + 8 * i as u64;
            assert_eq!((b.pa(), b.va()), (run.pa + off, run.va + off), "buffer {i}");
        }
        // The same numbers through the page constants.
        assert_eq!(l.evq.pa(), run.pa + VINPUT_EVQ_PAGE * PAGE);
        assert_eq!(l.bufs[0].unwrap().pa(), run.pa + VINPUT_EVENT_PAGE * PAGE);
    }

    #[test]
    fn a_buffer_refuses_an_access_past_its_end_and_leaves_its_neighbours_alone() {
        let l = layout(region(0, PA, HOST_PAGES * PAGE)).unwrap();
        let all = bufs(&l);
        for (i, b) in all.iter().enumerate() {
            assert!(b.write_from(0, &[i as u8 + 1; 8]));
            assert!(!b.write_from(0, &[0u8; 9]));
            assert!(!b.write_from(8, &[0]));
            assert!(!b.write_from(1, &[0u8; 8]));
        }
        // Each still holds what was written to it, and only that.
        for (i, b) in all.iter().enumerate() {
            let mut got = [0u8; 8];
            assert!(b.read_into(0, &mut got));
            assert_eq!(got, [i as u8 + 1; 8], "buffer {i}");
        }
    }

    /// What Task 4 does with the layout: the queue page builds a queue, and
    /// every buffer can be posted to it device-writable, one chain each.
    #[test]
    fn the_queue_page_builds_a_queue_that_takes_every_buffer() {
        for size in [1u16, 2, 4, 8] {
            let l = vinput_layout(region(0, PA, HOST_PAGES * PAGE), q(size)).unwrap();
            let all = bufs(&l);
            let mut vq = VirtQueue::new(l.evq, q(size)).expect("a page holds the queue");
            assert_eq!(vq.size(), size);
            for (i, b) in all.iter().enumerate() {
                assert!(vq.add(&[], &[*b]).is_some(), "size {size} buffer {i}");
            }
            assert_eq!(vq.num_free(), 0, "size {size}");
        }
    }

    #[test]
    fn layout_refuses_a_region_that_already_lent_a_buffer() {
        // Any handle made before the split could cover the queue page.
        let r = region(0, PA, HOST_PAGES * PAGE);
        assert!(r.buf(0, 8).is_some());
        assert!(layout(r).is_none());
        // A peek is not a handle: the cookie check leaves the region whole.
        let r = region(0, PA, HOST_PAGES * PAGE);
        let mut word = [0u8; 8];
        assert!(r.peek(0, &mut word));
        assert!(layout(r).is_some());
    }

    #[test]
    fn layout_rejects_a_one_page_run() {
        assert!(layout(region(0, PA, PAGE)).is_none());
        // One page and the buffers' 64 bytes: the bytes would fit, but the
        // layout owns whole pages.
        assert!(layout(region(0, PA, PAGE + 64)).is_none());
        // One byte short of the second page's end.
        assert!(layout(region(0, PA, 2 * PAGE - 1)).is_none());
        // Exactly two pages is enough.
        assert!(layout(region(0, PA, 2 * PAGE)).is_some());
    }

    #[test]
    fn layout_rejects_a_queue_larger_than_its_page() {
        let big = q(256);
        assert!(big.bytes > 0x1000);
        assert!(vinput_layout(region(0, PA, HOST_PAGES * PAGE), big).is_none());
    }

    /// A size-16 queue fits one page, but it is not a queue `clamp_queue_size`
    /// can produce and there are only eight buffer slots.
    #[test]
    fn layout_rejects_a_queue_with_more_entries_than_buffer_slots() {
        let sixteen = q(16);
        assert!(sixteen.bytes <= 0x1000);
        assert!(vinput_layout(region(0, PA, HOST_PAGES * PAGE), sixteen).is_none());
    }

    #[test]
    fn layout_rejects_a_queue_of_no_entries() {
        // `queue_layout` never returns this; the fields are public, so a
        // caller could still build one.
        let none = QueueLayout { size: 0, ..q8() };
        assert!(vinput_layout(region(0, PA, HOST_PAGES * PAGE), none).is_none());
    }

    #[test]
    fn layout_rejects_an_unaligned_run() {
        let len = 2 * PAGE;
        assert!(layout(region(0, PA + 16, len)).is_none());
        assert!(layout(region(16, PA, len)).is_none());
        assert!(layout(region(16, PA + 16, len)).is_none());
        assert!(layout(region(PAGE, PA, len)).is_some());
    }

    #[test]
    fn the_event_queue_is_queue_0() {
        assert_eq!(EVENT_QUEUE, 0);
    }

    #[test]
    fn no_feature_is_wanted_so_only_version_1_is_accepted() {
        const VERSION_1: u64 = 1 << 32;
        assert_eq!(VINPUT_WANTED_FEATURES, 0);
        let accept = |offered| accept_features(offered, VINPUT_WANTED_FEATURES);
        assert_eq!(accept(VERSION_1), Some(0x1_0000_0000));
        assert_eq!(accept(u64::MAX), Some(0x1_0000_0000));
        assert_eq!(accept(0), None);
    }

    // ---- configuration space (spec K4) ----

    /// `struct virtio_input_config` (virtio 1.x, device type 18): `select`,
    /// `subsel`, `size`, five reserved bytes, then the 128-byte union.
    #[test]
    fn the_config_offsets_are_the_virtio_input_config_struct() {
        assert_eq!(VIRTIO_INPUT_CFG_SELECT_OFF, 0);
        assert_eq!(VIRTIO_INPUT_CFG_SUBSEL_OFF, 1);
        assert_eq!(VIRTIO_INPUT_CFG_SIZE_OFF, 2);
        assert_eq!(VIRTIO_INPUT_CFG_UNION_OFF, 8);
        assert_eq!(VIRTIO_INPUT_CFG_UNION_LEN, 128);
        assert_eq!(VIRTIO_INPUT_CFG_ID_NAME, 0x01);
        assert_eq!(VIRTIO_INPUT_CFG_EV_BITS, 0x11);
    }

    // ---- the kind verdict (spec K4, Review Focus 7) ----

    /// A 128-byte bitmap with the bits for `codes` set, as the device lays it
    /// out: code `c` is bit `c % 8` of byte `c / 8`.
    fn bitmap(codes: &[u16]) -> [u8; VIRTIO_INPUT_CFG_UNION_LEN] {
        let mut bits = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
        for &c in codes {
            bits[usize::from(c / 8)] |= 1 << (c % 8);
        }
        bits
    }

    #[test]
    fn a_device_with_keys_and_no_axes_is_a_keyboard() {
        let bits = bitmap(&[KEY_ESC, KEY_A, KEY_SPACE, KEY_RIGHTCTRL]);
        // QEMU's keyboard reports the bitmap up to its highest code.
        assert_eq!(keyboard_kind(&bits, 13, 0, 0), Ok(()));
        assert_eq!(keyboard_kind(&bits, 128, 0, 0), Ok(()));
    }

    #[test]
    fn one_key_bit_anywhere_inside_size_is_enough() {
        for byte in [0usize, 1, 63, 126, 127] {
            for bit in [0u8, 3, 7] {
                let mut bits = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
                bits[byte] = 1 << bit;
                assert_eq!(
                    keyboard_kind(&bits, 128, 0, 0),
                    Ok(()),
                    "byte {byte} bit {bit}"
                );
                // `size` reaching exactly that byte still sees it.
                assert_eq!(
                    keyboard_kind(&bits, byte as u8 + 1, 0, 0),
                    Ok(()),
                    "byte {byte} bit {bit}"
                );
            }
        }
    }

    #[test]
    fn a_key_size_of_zero_is_no_keys_whatever_the_buffer_holds() {
        assert_eq!(
            keyboard_kind(&[0u8; 128], 0, 0, 0),
            Err(NotKeyboard::NoKeys)
        );
        // Bytes left over from an earlier answer are not a bitmap.
        assert_eq!(
            keyboard_kind(&[0xFFu8; 128], 0, 0, 0),
            Err(NotKeyboard::NoKeys)
        );
        assert_eq!(keyboard_kind(&[], 0, 0, 0), Err(NotKeyboard::NoKeys));
    }

    /// Review Focus 7: a non-zero `size` over a bitmap of all zeroes.
    #[test]
    fn an_all_zero_bitmap_with_a_non_zero_size_is_no_keys() {
        for size in [1u8, 13, 96, 127, 128, 129, 255] {
            assert_eq!(
                keyboard_kind(&[0u8; 128], size, 0, 0),
                Err(NotKeyboard::NoKeys),
                "size {size}"
            );
        }
    }

    #[test]
    fn a_bit_past_size_is_not_a_key() {
        let mut bits = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
        bits[13] = 0x01;
        assert_eq!(keyboard_kind(&bits, 13, 0, 0), Err(NotKeyboard::NoKeys));
        assert_eq!(keyboard_kind(&bits, 14, 0, 0), Ok(()));
        // Everything past `size` set, everything inside it clear.
        let mut bits = [0xFFu8; VIRTIO_INPUT_CFG_UNION_LEN];
        bits[..4].fill(0);
        assert_eq!(keyboard_kind(&bits, 4, 0, 0), Err(NotKeyboard::NoKeys));
    }

    /// A `size` the union cannot hold, and one the caller's slice cannot,
    /// index nothing out of bounds and read nothing past either limit.
    #[test]
    fn an_oversized_key_size_is_clamped_to_the_union_and_to_the_slice() {
        // Larger than the union, slice exactly the union.
        let bits = bitmap(&[KEY_A]);
        for size in [129u8, 200, 255] {
            assert_eq!(keyboard_kind(&bits, size, 0, 0), Ok(()), "size {size}");
        }
        // Larger than a short slice.
        assert_eq!(keyboard_kind(&[0, 0, 0, 0x40], 255, 0, 0), Ok(()));
        assert_eq!(
            keyboard_kind(&[0, 0, 0, 0], 255, 0, 0),
            Err(NotKeyboard::NoKeys)
        );
        assert_eq!(keyboard_kind(&[], 255, 0, 0), Err(NotKeyboard::NoKeys));
        // A slice longer than the union: byte 128 onward is not bitmap.
        let mut long = [0u8; 200];
        long[128] = 0xFF;
        long[199] = 0xFF;
        assert_eq!(keyboard_kind(&long, 255, 0, 0), Err(NotKeyboard::NoKeys));
        long[127] = 0x80;
        assert_eq!(keyboard_kind(&long, 255, 0, 0), Ok(()));
    }

    #[test]
    fn relative_axes_make_it_not_a_keyboard() {
        // A mouse: buttons are `EV_KEY` codes, so the key bitmap is not empty.
        let buttons = bitmap(&[0x110, 0x111, 0x112]);
        for rel in [1u8, 2, 128, 255] {
            assert_eq!(
                keyboard_kind(&buttons, 128, rel, 0),
                Err(NotKeyboard::RelativeAxes),
                "rel {rel}"
            );
        }
    }

    #[test]
    fn absolute_axes_make_it_not_a_keyboard() {
        // A tablet: buttons and absolute axes.
        let buttons = bitmap(&[0x110, 0x111, 0x112]);
        for abs in [1u8, 2, 128, 255] {
            assert_eq!(
                keyboard_kind(&buttons, 128, 0, abs),
                Err(NotKeyboard::AbsoluteAxes),
                "abs {abs}"
            );
        }
    }

    /// The first failing check is the one reported: keys, then relative, then
    /// absolute.
    #[test]
    fn the_verdict_reports_the_first_failing_check() {
        let keys = bitmap(&[KEY_A]);
        let none = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
        assert_eq!(keyboard_kind(&none, 128, 1, 1), Err(NotKeyboard::NoKeys));
        assert_eq!(keyboard_kind(&none, 0, 1, 0), Err(NotKeyboard::NoKeys));
        assert_eq!(keyboard_kind(&none, 0, 0, 1), Err(NotKeyboard::NoKeys));
        assert_eq!(
            keyboard_kind(&keys, 128, 1, 1),
            Err(NotKeyboard::RelativeAxes)
        );
        assert_eq!(
            keyboard_kind(&keys, 128, 0, 1),
            Err(NotKeyboard::AbsoluteAxes)
        );
        assert_eq!(keyboard_kind(&keys, 128, 0, 0), Ok(()));
    }

    /// Every combination of "has it / has it not" for the three answers: only
    /// keys alone is a keyboard.
    #[test]
    fn only_keys_and_nothing_else_is_a_keyboard() {
        let keys = bitmap(&[KEY_A]);
        let mut ok = 0;
        for has_keys in [false, true] {
            for rel in [0u8, 3] {
                for abs in [0u8, 3] {
                    let size = if has_keys { 128 } else { 0 };
                    let got = keyboard_kind(&keys, size, rel, abs);
                    assert_eq!(
                        got.is_ok(),
                        has_keys && rel == 0 && abs == 0,
                        "keys {has_keys} rel {rel} abs {abs}"
                    );
                    ok += usize::from(got.is_ok());
                }
            }
        }
        assert_eq!(ok, 1);
    }

    #[test]
    fn each_reason_is_one_distinct_token() {
        let all = [
            (NotKeyboard::NoKeys, "no-keys"),
            (NotKeyboard::RelativeAxes, "rel-axes"),
            (NotKeyboard::AbsoluteAxes, "abs-axes"),
        ];
        for (why, want) in all {
            assert_eq!(why.as_str(), want);
            assert!(why.as_str().bytes().all(|b| b.is_ascii_graphic()));
        }
    }

    /// The `subsel` values the driver asks `EV_BITS` about are evdev's event
    /// types, which is what the three answers above are named for.
    #[test]
    fn the_three_subsels_are_the_evdev_event_types() {
        assert_eq!((EV_KEY, EV_REL, EV_ABS), (1, 2, 3));
        // They fit the 8-bit `subsel` field.
        for ev in [EV_KEY, EV_REL, EV_ABS] {
            assert!(u8::try_from(ev).is_ok());
        }
    }

    // ---- the printable name ----

    /// `printable_name` over a fresh buffer, as an owned string.
    fn name(raw: &[u8], size: u8) -> String {
        let mut out = [0xAAu8; VIRTIO_INPUT_CFG_UNION_LEN];
        printable_name(raw, size, &mut out).to_owned()
    }

    #[test]
    fn qemus_keyboard_name_becomes_one_token() {
        let raw = b"QEMU Virtio Keyboard";
        assert_eq!(name(raw, raw.len() as u8), "QEMU_Virtio_Keyboard");
    }

    #[test]
    fn the_name_is_borrowed_from_the_front_of_the_callers_buffer() {
        let mut out = [0xAAu8; VIRTIO_INPUT_CFG_UNION_LEN];
        let len = printable_name(b"kbd 1", 5, &mut out).len();
        assert_eq!(len, 5);
        assert_eq!(&out[..5], b"kbd_1");
        // Nothing past the token was written.
        assert!(out[5..].iter().all(|&b| b == 0xAA));
    }

    #[test]
    fn the_name_is_at_most_size_bytes() {
        // The union still holds the tail of an earlier, longer answer.
        let raw = b"KeyboardXXXXXXXX";
        assert_eq!(name(raw, 8), "Keyboard");
        assert_eq!(name(raw, 1), "K");
        assert_eq!(name(raw, 16), "KeyboardXXXXXXXX");
    }

    #[test]
    fn the_name_stops_at_the_first_nul() {
        assert_eq!(name(b"kbd\0junk", 8), "kbd");
        assert_eq!(name(b"a\0b\0c", 5), "a");
    }

    #[test]
    fn an_empty_name_is_a_dash() {
        assert_eq!(name(b"", 0), "-");
        assert_eq!(name(b"Keyboard", 0), "-");
        assert_eq!(name(b"\0Keyboard", 9), "-");
        assert_eq!(name(&[], 255), "-");
        assert_eq!(name(&[0u8; 128], 128), "-");
    }

    #[test]
    fn bytes_outside_printable_ascii_become_question_marks() {
        assert_eq!(name(b"a\tb\nc\rd", 7), "a?b?c?d");
        assert_eq!(name(&[0x01, 0x1F, 0x7F, 0x80, 0xFF], 5), "?????");
        assert_eq!(name("clé".as_bytes(), 4), "cl??");
        // The edges of the printable range pass; a space is `_`.
        assert_eq!(name(&[0x20, 0x21, 0x7E], 3), "_!~");
        // `=` is printable and is kept: the value is everything up to the
        // next space.
        assert_eq!(name(b"a=b", 3), "a=b");
    }

    /// Every byte value, one at a time: the token is never empty and never
    /// holds a space, a control byte or a non-ASCII byte.
    #[test]
    fn every_byte_maps_to_one_safe_character() {
        for b in 0..=u8::MAX {
            let got = name(&[b'x', b, b'y'], 3);
            let want = match b {
                0 => "x".to_owned(),
                b' ' => "x_y".to_owned(),
                0x21..=0x7E => format!("x{}y", b as char),
                _ => "x?y".to_owned(),
            };
            assert_eq!(got, want, "byte {b:#04x}");
            assert!(got.bytes().all(|c| c.is_ascii_graphic()), "byte {b:#04x}");
        }
    }

    #[test]
    fn an_oversized_name_size_is_clamped_to_the_union_and_to_the_slice() {
        // 128 bytes with no NUL and a size the union cannot hold.
        assert_eq!(name(&[b'k'; 128], 255), "k".repeat(128));
        assert_eq!(name(&[b'k'; 128], 128), "k".repeat(128));
        // A slice longer than the union is cut at the union's length.
        assert_eq!(name(&[b'k'; 200], 255), "k".repeat(128));
        // A slice shorter than `size` is read to its end and no further.
        assert_eq!(name(b"abc", 255), "abc");
    }
}

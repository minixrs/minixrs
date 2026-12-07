// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The pure half of virtio-gpu's bring-up (slice 6.10, G7): the feature word,
//! the one queue, where it and the two command slots sit in the DMA run, and
//! whether the kernel's GPU surface is one the device can scan out as
//! `B8G8R8X8`. Host-tested; `main.rs` does the kernel calls and register
//! accesses around it. (The DMA cookie check is `minixrs_driver_rt::cookie_ok`,
//! inside `adopt`.)
//!
//! These constants live here and not in `kernel-shared`: nothing else — and
//! no C — reads them.

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

use minixrs_driver_rt::transport::{VIRTIO_F_VERSION_1, accept_features};
use minixrs_driver_rt::{DmaBuf, DmaRegion, QUEUE_SIZE, QueueLayout, QueueMem};
use minixrs_kernel_shared::error::{EINVAL, EPERM, OK};
use minixrs_kernel_shared::message::USER_PAGE_SIZE;
use minixrs_kernel_shared::virtio::Access;

use crate::cmds::{FORMAT_B8G8R8X8_UNORM, REQ_MAX, RESP_MAX, Rect};
use crate::scanout::Scanout;

/// The bit virtio-gpu's interrupt notifications carry in the pending word.
pub const VGPU_IRQ_NOTIFY_ID: u8 = 0;

// ---- features (G7) ----

/// Optional features requested: none — no `VIRGL`, `EDID`, `RESOURCE_UUID`,
/// `RESOURCE_BLOB` or `CONTEXT_INIT`. `negotiate` adds `VERSION_1`.
pub const VGPU_WANTED_FEATURES: u64 = 0;
/// The one feature word a usable device ends up with: `VERSION_1` alone,
/// `0x1_0000_0000` — G9's `features=`.
// The tests' statement of the word; the driver prints what `negotiate`
// returned, so outside them nothing reads it.
#[cfg_attr(not(test), allow(dead_code))]
pub const VGPU_FEATURES: u64 = VIRTIO_F_VERSION_1;

/// The feature word the driver would accept from a device offering
/// `offered`: `None` when the device is not modern. `negotiate` computes the
/// same with `driver-rt`'s `accept_features`; this names it for the tests.
#[cfg_attr(not(test), allow(dead_code))]
pub const fn vgpu_features(offered: u64) -> Option<u64> {
    accept_features(offered, VGPU_WANTED_FEATURES)
}

// ---- queues (G7) ----

/// `controlq`: every command this driver sends.
pub const CONTROL_QUEUE: u16 = 0;
/// `cursorq`: never sized or enabled — virtio lets a driver leave a queue it
/// does not use disabled. Named for the tests; nothing writes to it.
#[cfg_attr(not(test), allow(dead_code))]
pub const CURSOR_QUEUE: u16 = 1;

// ---- the DMA run ----

/// Page of the DMA run holding `controlq`.
pub const VGPU_CTRLQ_PAGE: u64 = 0;
/// Page of the DMA run holding the command slots.
pub const VGPU_CMD_PAGE: u64 = 1;
/// Pages of the DMA run the layout uses; a shorter run is refused.
pub const VGPU_PAGES: u64 = 2;

/// Command slots: one request and its response each. Two, because a flush
/// is two chains in flight at once (G8); bring-up uses slot 0 alone.
pub const CMD_SLOTS: usize = 2;
/// Bytes per command slot.
pub const CMD_SLOT_BYTES: usize = 1024;
/// Offset of the request buffer in a slot, and its size.
pub const REQ_OFF: usize = 0;
/// Bytes in a request buffer (a descriptor names a prefix of it, exactly the
/// request's length).
pub const REQ_BUF_BYTES: usize = 512;
/// Offset of the response buffer in a slot.
pub const RESP_OFF: usize = REQ_OFF + REQ_BUF_BYTES;
/// Bytes in a response buffer (a descriptor names a prefix of it, exactly
/// the response's length).
pub const RESP_BUF_BYTES: usize = CMD_SLOT_BYTES - REQ_BUF_BYTES;

const _: () = assert!(VGPU_CTRLQ_PAGE == 0);
const _: () = assert!(VGPU_CMD_PAGE > VGPU_CTRLQ_PAGE && VGPU_CMD_PAGE < VGPU_PAGES);
const _: () = assert!(REQ_MAX <= REQ_BUF_BYTES && RESP_MAX <= RESP_BUF_BYTES);
const _: () = assert!((CMD_SLOTS * CMD_SLOT_BYTES) as u64 <= USER_PAGE_SIZE);
// A chain is two descriptors (request, response) and a flush keeps two
// chains in flight: the queue must have at least four.
const _: () = assert!(QUEUE_SIZE as usize >= 2 * CMD_SLOTS);

/// One command slot: a device-readable request buffer and a device-writable
/// response buffer, disjoint.
#[derive(Debug, Clone, Copy)]
pub struct CmdSlot {
    /// The request, [`REQ_BUF_BYTES`] bytes.
    pub req: DmaBuf,
    /// The response, [`RESP_BUF_BYTES`] bytes.
    pub resp: DmaBuf,
}

/// Where virtio-gpu's queue and its command slots sit in its DMA run.
///
/// Not `Copy` or `Clone`: `ctrlq` is the one handle on the queue page and
/// moves into `VirtQueue::new`.
#[derive(Debug)]
pub struct VgpuLayout {
    /// `controlq`'s page.
    pub ctrlq: QueueMem,
    /// The command slots, on page [`VGPU_CMD_PAGE`].
    pub slots: [CmdSlot; CMD_SLOTS],
}

/// Lay virtio-gpu out in `region`, consuming it: `controlq` on page 0, the
/// command slots on page 1.
///
/// `None` unless the run is page-aligned at both ends of the translation,
/// holds all [`VGPU_PAGES`] pages, the queue fits in one page and has at
/// least two descriptors per slot, and no buffer has been handed out of
/// `region` yet.
pub fn vgpu_layout(region: DmaRegion, ctrlq: QueueLayout) -> Option<VgpuLayout> {
    let run = region.run();
    if !run.va.is_multiple_of(USER_PAGE_SIZE) || !run.pa.is_multiple_of(USER_PAGE_SIZE) {
        return None;
    }
    if run.len < VGPU_PAGES.checked_mul(USER_PAGE_SIZE)? {
        return None;
    }
    if u64::try_from(ctrlq.bytes).ok()? > USER_PAGE_SIZE {
        return None;
    }
    if usize::from(ctrlq.size) < CMD_SLOTS.checked_mul(2)? {
        return None;
    }
    let page_len = usize::try_from(USER_PAGE_SIZE).ok()?;
    let (ctrlq_mem, rest) = region.split_queue(page_len)?;
    // `rest` starts at page 1 of the run.
    let in_rest = VGPU_CMD_PAGE.checked_sub(VGPU_CTRLQ_PAGE.checked_add(1)?)?;
    let page_off = usize::try_from(in_rest.checked_mul(USER_PAGE_SIZE)?).ok()?;
    let slot = |i: usize| -> Option<CmdSlot> {
        let base = page_off.checked_add(i.checked_mul(CMD_SLOT_BYTES)?)?;
        Some(CmdSlot {
            req: rest.buf(base.checked_add(REQ_OFF)?, REQ_BUF_BYTES)?,
            resp: rest.buf(base.checked_add(RESP_OFF)?, RESP_BUF_BYTES)?,
        })
    };
    Some(VgpuLayout {
        ctrlq: ctrlq_mem,
        slots: [slot(0)?, slot(1)?],
    })
}

// ---- the surface (G5, G7) ----

/// The GPU surface, checked: what the device is told about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    /// Physical address of its first pixel — the backing's one entry.
    pub pa: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes in the backing: `pitch * height`.
    pub len: u32,
    /// The resource format the pixels are in.
    pub format: u32,
}

impl Surface {
    /// The whole surface as a rect at the origin: the scanout's, the
    /// transfer's and the flush's.
    pub const fn rect(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }
}

/// Why the kernel's surface cannot be scanned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRefusal {
    /// The physical address is 0.
    Pa,
    /// Not 32 bits per pixel.
    Bpp,
    /// The channels are not `r=16 g=8 b=0` — not `B8G8R8X8` in memory.
    Format,
    /// Width or height is 0.
    ZeroSize,
    /// The pitch is not `width * 4`: the device reads the backing at the
    /// resource's own stride, which is the width's, so any other pitch would
    /// shear the picture.
    Pitch,
    /// `pitch * height` does not fit the backing entry's `u32` length.
    Size,
}

impl SurfaceRefusal {
    /// One token for the `surface FAIL why=…` line.
    pub const fn as_str(&self) -> &'static str {
        match self {
            SurfaceRefusal::Pa => "pa",
            SurfaceRefusal::Bpp => "bpp",
            SurfaceRefusal::Format => "format",
            SurfaceRefusal::ZeroSize => "zero-size",
            SurfaceRefusal::Pitch => "pitch",
            SurfaceRefusal::Size => "size",
        }
    }
}

/// The name of a resource format, for the `scanout ok … fmt=` line.
pub const fn format_name(format: u32) -> &'static str {
    match format {
        FORMAT_B8G8R8X8_UNORM => "B8G8R8X8",
        _ => "?",
    }
}

/// Decide whether the kernel's `GET_SCANOUT` answer is a surface this driver
/// can hand the device, checks in the order of [`SurfaceRefusal`]'s
/// variants.
pub fn surface_verdict(s: &Scanout) -> Result<Surface, SurfaceRefusal> {
    if s.pa == 0 {
        return Err(SurfaceRefusal::Pa);
    }
    if s.bpp != 32 {
        return Err(SurfaceRefusal::Bpp);
    }
    if (s.red_shift, s.green_shift, s.blue_shift) != (16, 8, 0) {
        return Err(SurfaceRefusal::Format);
    }
    if s.width == 0 || s.height == 0 {
        return Err(SurfaceRefusal::ZeroSize);
    }
    if s.width.checked_mul(4) != Some(s.pitch) {
        return Err(SurfaceRefusal::Pitch);
    }
    let len = s.pitch.checked_mul(s.height).ok_or(SurfaceRefusal::Size)?;
    Ok(Surface {
        pa: s.pa,
        width: s.width,
        height: s.height,
        len,
        format: FORMAT_B8G8R8X8_UNORM,
    })
}

/// What the deny battery's out-of-slot devio read must answer (G10, case 1),
/// judged as the kernel judges it: from this driver's own `GET_VIRTIO_MMIO`
/// reply (`rc`, and the `access` word when `rc` is `OK`), not from whether
/// `adopt` succeeded. A devio assignment has its offset checked, so `EINVAL`;
/// anything else — no device, or a GPU alone in its page and so on MMIO — is
/// refused before the offset is looked at, so `EPERM`.
pub const fn devio_deny_want(rc: i32, access: u32) -> i32 {
    if rc == OK && matches!(Access::from_wire(access), Some(Access::Devio)) {
        EINVAL
    } else {
        EPERM
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_driver_rt::{DmaRun, queue_layout};

    const PA: u64 = 0x4800_0000;
    const PAGE: u64 = USER_PAGE_SIZE;
    const HOST_PAGES: u64 = 4;

    #[repr(C, align(4096))]
    struct Pages([u8; (HOST_PAGES * PAGE) as usize]);

    /// Zeroed, page-aligned host pages, freed on drop — `virtio-net`'s
    /// `HostPages`: declare it first and use nothing made from it after.
    struct HostPages(*mut Pages);

    impl HostPages {
        fn new() -> Self {
            Self(Box::into_raw(Box::new(Pages(
                [0; (HOST_PAGES * PAGE) as usize],
            ))))
        }

        fn region(&self, skip: u64, pa: u64, len: u64) -> DmaRegion {
            assert!(skip + len <= HOST_PAGES * PAGE);
            let run = DmaRun {
                va: self.0.expose_provenance() as u64 + skip,
                pa,
                len,
            };
            // SAFETY: `skip..skip + len` lies inside the allocation, which is
            // writable, has no reference to it, and outlives every use of the
            // region under this type's rule.
            unsafe { DmaRegion::new(run) }.expect("a valid host run")
        }
    }

    impl Drop for HostPages {
        fn drop(&mut self) {
            // SAFETY: from `Box::into_raw` in `new`, freed once, here.
            drop(unsafe { Box::from_raw(self.0) });
        }
    }

    fn q(size: u16) -> QueueLayout {
        queue_layout(size).expect("a valid queue size")
    }

    // ---- features ----

    /// A `virtio-gpu-device`'s offer in QEMU 11.0.3 with no `virgl`: `EDID`
    /// (bit 1), the transport's `INDIRECT_DESC` (28), `EVENT_IDX` (29),
    /// `VERSION_1` (32) and `RING_RESET` (40) — `0x10130000002`, measured on
    /// slice 6.10 Task 3b's first boot.
    const QEMU_OFFER: u64 = (1 << 1) | (1 << 28) | (1 << 29) | (1 << 32) | (1 << 40);

    #[test]
    fn the_feature_word_is_version_1_alone() {
        assert_eq!(VGPU_FEATURES, 0x1_0000_0000);
        assert_eq!(vgpu_features(QEMU_OFFER), Some(0x1_0000_0000));
        // Every optional GPU feature offered, none taken.
        assert_eq!(vgpu_features(u64::MAX), Some(0x1_0000_0000));
    }

    #[test]
    fn a_device_without_version_1_is_refused() {
        assert_eq!(vgpu_features(QEMU_OFFER & !(1 << 32)), None);
        assert_eq!(vgpu_features(0), None);
    }

    #[test]
    fn only_the_control_queue_is_used() {
        assert_eq!(CONTROL_QUEUE, 0);
        assert_eq!(CURSOR_QUEUE, 1);
    }

    // ---- layout ----

    #[test]
    fn layout_puts_the_queue_on_page_0_and_the_slots_on_page_1() {
        let host = HostPages::new();
        let l = vgpu_layout(host.region(0, PA, 2 * PAGE), q(QUEUE_SIZE)).expect("fits");
        assert_eq!(l.ctrlq.pa(), PA);
        assert_eq!(l.ctrlq.len() as u64, PAGE);
        // Slot i: request at page 1 + 1024 i, response 512 after it.
        for (i, s) in l.slots.iter().enumerate() {
            let base = PA + PAGE + 1024 * i as u64;
            assert_eq!(s.req.pa(), base, "slot {i} req");
            assert_eq!(s.req.len(), 512);
            assert_eq!(s.resp.pa(), base + 512, "slot {i} resp");
            assert_eq!(s.resp.len(), 512);
        }
        // The largest request and response fit their buffers.
        assert_eq!(REQ_MAX, 56);
        assert_eq!(RESP_MAX, 408);
    }

    #[test]
    fn layout_refuses_a_short_or_misaligned_run() {
        let host = HostPages::new();
        assert!(vgpu_layout(host.region(0, PA, 2 * PAGE - 1), q(8)).is_none());
        assert!(vgpu_layout(host.region(0, PA, PAGE), q(8)).is_none());
        assert!(vgpu_layout(host.region(0, PA + 8, 2 * PAGE), q(8)).is_none());
        assert!(vgpu_layout(host.region(8, PA, 2 * PAGE), q(8)).is_none());
    }

    #[test]
    fn layout_refuses_a_queue_too_small_for_two_chains() {
        let host = HostPages::new();
        assert!(vgpu_layout(host.region(0, PA, 2 * PAGE), q(2)).is_none());
        assert!(vgpu_layout(host.region(0, PA, 2 * PAGE), q(4)).is_some());
    }

    #[test]
    fn layout_refuses_a_region_that_has_lent_a_buffer() {
        let host = HostPages::new();
        let r = host.region(0, PA, 2 * PAGE);
        let _lent = r.buf(PAGE as usize, 8).expect("a buffer");
        assert!(vgpu_layout(r, q(8)).is_none());
    }

    // ---- the surface ----

    /// 6.10's surface: 800×600, pitch 3200, r=16 g=8 b=0, 32 bpp.
    fn gpu_surface() -> Scanout {
        Scanout {
            pa: 0x4005_0000,
            width: 800,
            height: 600,
            pitch: 3200,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
            bpp: 32,
        }
    }

    #[test]
    fn the_kernels_surface_is_accepted_as_b8g8r8x8() {
        let s = surface_verdict(&gpu_surface()).expect("accepted");
        assert_eq!(
            s,
            Surface {
                pa: 0x4005_0000,
                width: 800,
                height: 600,
                len: 1_920_000,
                format: 2,
            }
        );
        assert_eq!(
            s.rect(),
            Rect {
                x: 0,
                y: 0,
                width: 800,
                height: 600
            }
        );
        assert_eq!(format_name(s.format), "B8G8R8X8");
        assert_eq!(format_name(134), "?");
    }

    #[test]
    fn each_refusal() {
        type Case = (fn(&mut Scanout), SurfaceRefusal);
        let cases: [Case; 8] = [
            (|s| s.pa = 0, SurfaceRefusal::Pa),
            (|s| s.bpp = 24, SurfaceRefusal::Bpp),
            (|s| s.red_shift = 0, SurfaceRefusal::Format),
            (
                |s| {
                    s.red_shift = 0;
                    s.blue_shift = 16;
                },
                SurfaceRefusal::Format,
            ),
            (|s| s.width = 0, SurfaceRefusal::ZeroSize),
            (|s| s.height = 0, SurfaceRefusal::ZeroSize),
            (|s| s.pitch = 3204, SurfaceRefusal::Pitch),
            (
                |s| {
                    s.width = 0x4000_0000;
                    s.pitch = 0;
                },
                SurfaceRefusal::Pitch,
            ),
        ];
        for (i, (edit, want)) in cases.into_iter().enumerate() {
            let mut s = gpu_surface();
            edit(&mut s);
            assert_eq!(surface_verdict(&s), Err(want), "case {i}");
        }
    }

    #[test]
    fn a_backing_too_long_for_a_u32_is_refused() {
        let mut s = gpu_surface();
        s.width = 0x1000;
        s.pitch = 0x4000;
        s.height = 0x4_0000;
        assert_eq!(surface_verdict(&s), Err(SurfaceRefusal::Size));
        s.height = 0x3_FFFF;
        assert!(surface_verdict(&s).is_ok());
    }

    #[test]
    fn refusal_tokens_are_one_word() {
        for r in [
            SurfaceRefusal::Pa,
            SurfaceRefusal::Bpp,
            SurfaceRefusal::Format,
            SurfaceRefusal::ZeroSize,
            SurfaceRefusal::Pitch,
            SurfaceRefusal::Size,
        ] {
            assert!(!r.as_str().is_empty() && !r.as_str().contains(' '));
        }
    }

    #[test]
    fn the_deny_read_is_judged_by_the_kernels_access_not_by_adopt() {
        // A devio assignment: the offset is judged.
        assert_eq!(devio_deny_want(OK, Access::Devio.to_wire()), EINVAL);
        // A GPU alone in its page is on MMIO: no devio assignment at all.
        assert_eq!(devio_deny_want(OK, Access::Mmio.to_wire()), EPERM);
        // No device (`ENOENT`), or any refused reply, whatever the word says.
        assert_eq!(devio_deny_want(-2, Access::Devio.to_wire()), EPERM);
        assert_eq!(devio_deny_want(EPERM, Access::Devio.to_wire()), EPERM);
        // An access this runtime does not know is no devio assignment.
        assert_eq!(devio_deny_want(OK, 2), EPERM);
    }
}

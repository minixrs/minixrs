// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The virtio-gpu control-queue commands this driver sends and the responses
//! it reads, as bytes (slice 6.10, G6/G7).
//!
//! Every structure is the virtio 1.2 §5.7.6 one, little-endian, packed as C
//! lays it out with no padding the spec does not name. The values and layouts
//! were checked against QEMU's copy of the Linux header,
//! `include/standard-headers/linux/virtio_gpu.h` (qemu/qemu `master` at
//! `1774f220`, read 2026-12-06):
//!
//! | structure                           | bytes        |
//! | ----------------------------------- | ------------ |
//! | `virtio_gpu_ctrl_hdr`               | 24           |
//! | `virtio_gpu_resource_create_2d`     | 40           |
//! | `virtio_gpu_resource_attach_backing`| 32 + 16 each |
//! | `virtio_gpu_set_scanout`            | 48           |
//! | `virtio_gpu_transfer_to_host_2d`    | 56           |
//! | `virtio_gpu_resource_flush`         | 48           |
//! | `virtio_gpu_resp_display_info`      | 24 + 16 × 24 |
//!
//! Encoding is into fixed arrays and decoding is from slices with every field
//! bounds-checked, so nothing here can panic on what the device wrote. Pure
//! and host-tested; `main.rs` copies the bytes into and out of its DMA
//! buffers.

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

/// `VIRTIO_GPU_CMD_GET_DISPLAY_INFO`.
pub const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
/// `VIRTIO_GPU_CMD_RESOURCE_CREATE_2D`.
pub const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
/// `VIRTIO_GPU_CMD_SET_SCANOUT`.
pub const CMD_SET_SCANOUT: u32 = 0x0103;
/// `VIRTIO_GPU_CMD_RESOURCE_FLUSH`.
pub const CMD_RESOURCE_FLUSH: u32 = 0x0104;
/// `VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D`.
pub const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
/// `VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING`.
pub const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;

/// `VIRTIO_GPU_RESP_OK_NODATA`: the answer to every command here but one.
pub const RESP_OK_NODATA: u32 = 0x1100;
/// `VIRTIO_GPU_RESP_OK_DISPLAY_INFO`: the answer to `GET_DISPLAY_INFO`.
pub const RESP_OK_DISPLAY_INFO: u32 = 0x1101;

/// `VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM`: bytes B, G, R, X in memory, so a
/// little-endian `u32` pixel is `0x00RRGGBB` — `r=16 g=8 b=0` (G7).
pub const FORMAT_B8G8R8X8_UNORM: u32 = 2;

/// `VIRTIO_GPU_MAX_SCANOUTS`: entries in a display-info response.
pub const MAX_SCANOUTS: usize = 16;

/// Bytes in `virtio_gpu_ctrl_hdr`: `type`, `flags` (u32 each), `fence_id`
/// (u64), `ctx_id` (u32), `ring_idx` (u8) and three bytes of padding.
pub const HDR_LEN: usize = 24;
/// Bytes in `virtio_gpu_rect`: `x`, `y`, `width`, `height`, u32 each.
pub const RECT_LEN: usize = 16;
/// Bytes in a `GET_DISPLAY_INFO` request: the header alone.
pub const GET_DISPLAY_INFO_LEN: usize = HDR_LEN;
/// Bytes in `virtio_gpu_resource_create_2d`.
pub const RESOURCE_CREATE_2D_LEN: usize = 40;
/// Bytes in `virtio_gpu_resource_attach_backing` before its entries.
pub const ATTACH_BACKING_LEN: usize = 32;
/// Bytes in one `virtio_gpu_mem_entry`: `addr` (u64), `length`, padding.
pub const MEM_ENTRY_LEN: usize = 16;
/// Bytes in the one attach request this driver sends: the header and one
/// entry (G7 step 3 — the surface is contiguous).
pub const ATTACH_BACKING_ONE_LEN: usize = ATTACH_BACKING_LEN + MEM_ENTRY_LEN;
/// Bytes in `virtio_gpu_set_scanout`.
pub const SET_SCANOUT_LEN: usize = 48;
/// Bytes in `virtio_gpu_transfer_to_host_2d`.
pub const TRANSFER_TO_HOST_2D_LEN: usize = 56;
/// Bytes in `virtio_gpu_resource_flush`.
pub const RESOURCE_FLUSH_LEN: usize = 48;
/// Bytes in one `virtio_gpu_display_one`: a rect, `enabled`, `flags`.
pub const DISPLAY_ONE_LEN: usize = RECT_LEN + 8;
/// Bytes in `virtio_gpu_resp_display_info`.
pub const RESP_DISPLAY_INFO_LEN: usize = HDR_LEN + MAX_SCANOUTS * DISPLAY_ONE_LEN;
/// Bytes in an `OK_NODATA` response: the header alone.
pub const RESP_NODATA_LEN: usize = HDR_LEN;

/// The largest request this driver encodes; a command buffer holds this.
pub const REQ_MAX: usize = TRANSFER_TO_HOST_2D_LEN;
/// The largest response it reads.
pub const RESP_MAX: usize = RESP_DISPLAY_INFO_LEN;

/// `virtio_gpu_rect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge, in pixels.
    pub x: u32,
    /// Top edge, in pixels.
    pub y: u32,
    /// Width, in pixels.
    pub width: u32,
    /// Height, in pixels.
    pub height: u32,
}

/// One scanout's entry in a display-info response (`virtio_gpu_display_one`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayOne {
    /// The scanout's preferred position and size.
    pub rect: Rect,
    /// Non-zero when the scanout is enabled.
    pub enabled: u32,
    /// The scanout's flags.
    pub flags: u32,
}

/// Write `v` little-endian at `off`. Every caller's offset is a constant
/// inside its array; out of range writes nothing rather than panic.
fn put32(buf: &mut [u8], off: usize, v: u32) {
    if let Some(dst) = off.checked_add(4).and_then(|end| buf.get_mut(off..end)) {
        dst.copy_from_slice(&v.to_le_bytes());
    }
}

/// Write `v` little-endian at `off`, as [`put32`].
fn put64(buf: &mut [u8], off: usize, v: u64) {
    if let Some(dst) = off.checked_add(8).and_then(|end| buf.get_mut(off..end)) {
        dst.copy_from_slice(&v.to_le_bytes());
    }
}

/// The little-endian `u32` at `off`, or `None` past the end of `buf`.
fn get32(buf: &[u8], off: usize) -> Option<u32> {
    let bytes = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// A header of type `ty` at the front of `buf`: every other field — `flags`
/// (no fence), `fence_id`, `ctx_id`, `ring_idx`, the padding — zero.
fn put_hdr(buf: &mut [u8], ty: u32) {
    put32(buf, 0, ty);
}

/// `rect` at `off`.
fn put_rect(buf: &mut [u8], off: usize, rect: Rect) {
    put32(buf, off, rect.x);
    put32(buf, off.saturating_add(4), rect.y);
    put32(buf, off.saturating_add(8), rect.width);
    put32(buf, off.saturating_add(12), rect.height);
}

/// `GET_DISPLAY_INFO`: the header alone.
pub fn get_display_info() -> [u8; GET_DISPLAY_INFO_LEN] {
    let mut b = [0u8; GET_DISPLAY_INFO_LEN];
    put_hdr(&mut b, CMD_GET_DISPLAY_INFO);
    b
}

/// `RESOURCE_CREATE_2D`: header, `resource_id`, `format`, `width`, `height`.
pub fn resource_create_2d(
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
) -> [u8; RESOURCE_CREATE_2D_LEN] {
    let mut b = [0u8; RESOURCE_CREATE_2D_LEN];
    put_hdr(&mut b, CMD_RESOURCE_CREATE_2D);
    put32(&mut b, HDR_LEN, resource_id);
    put32(&mut b, HDR_LEN + 4, format);
    put32(&mut b, HDR_LEN + 8, width);
    put32(&mut b, HDR_LEN + 12, height);
    b
}

/// `RESOURCE_ATTACH_BACKING` with one memory entry: header, `resource_id`,
/// `nr_entries` = 1, then the entry — `addr`, `length`, padding.
pub fn attach_backing_one(
    resource_id: u32,
    addr: u64,
    length: u32,
) -> [u8; ATTACH_BACKING_ONE_LEN] {
    let mut b = [0u8; ATTACH_BACKING_ONE_LEN];
    put_hdr(&mut b, CMD_RESOURCE_ATTACH_BACKING);
    put32(&mut b, HDR_LEN, resource_id);
    put32(&mut b, HDR_LEN + 4, 1);
    put64(&mut b, ATTACH_BACKING_LEN, addr);
    put32(&mut b, ATTACH_BACKING_LEN + 8, length);
    b
}

/// `SET_SCANOUT`: header, `rect`, `scanout_id`, `resource_id`.
pub fn set_scanout(scanout_id: u32, resource_id: u32, rect: Rect) -> [u8; SET_SCANOUT_LEN] {
    let mut b = [0u8; SET_SCANOUT_LEN];
    put_hdr(&mut b, CMD_SET_SCANOUT);
    put_rect(&mut b, HDR_LEN, rect);
    put32(&mut b, HDR_LEN + RECT_LEN, scanout_id);
    put32(&mut b, HDR_LEN + RECT_LEN + 4, resource_id);
    b
}

/// `TRANSFER_TO_HOST_2D`: header, `rect`, `offset` (u64: where in the
/// backing the rect's first pixel is), `resource_id`, padding.
pub fn transfer_to_host_2d(
    resource_id: u32,
    rect: Rect,
    offset: u64,
) -> [u8; TRANSFER_TO_HOST_2D_LEN] {
    let mut b = [0u8; TRANSFER_TO_HOST_2D_LEN];
    put_hdr(&mut b, CMD_TRANSFER_TO_HOST_2D);
    put_rect(&mut b, HDR_LEN, rect);
    put64(&mut b, HDR_LEN + RECT_LEN, offset);
    put32(&mut b, HDR_LEN + RECT_LEN + 8, resource_id);
    b
}

/// `RESOURCE_FLUSH`: header, `rect`, `resource_id`, padding.
pub fn resource_flush(resource_id: u32, rect: Rect) -> [u8; RESOURCE_FLUSH_LEN] {
    let mut b = [0u8; RESOURCE_FLUSH_LEN];
    put_hdr(&mut b, CMD_RESOURCE_FLUSH);
    put_rect(&mut b, HDR_LEN, rect);
    put32(&mut b, HDR_LEN + RECT_LEN, resource_id);
    b
}

/// A response's `type`, from its header. `None` when fewer than
/// [`HDR_LEN`] bytes were written — not a response at all.
pub fn resp_type(resp: &[u8], written: u32) -> Option<u32> {
    let written = usize::try_from(written).ok()?;
    if written < HDR_LEN {
        return None;
    }
    get32(resp, 0)
}

/// Scanout `idx`'s entry in a display-info response of `written` bytes.
/// `None` if the entry lies past what the device wrote or past `resp`.
pub fn display_one(resp: &[u8], written: u32, idx: usize) -> Option<DisplayOne> {
    let written = usize::try_from(written).ok()?;
    let off = idx.checked_mul(DISPLAY_ONE_LEN)?.checked_add(HDR_LEN)?;
    let end = off.checked_add(DISPLAY_ONE_LEN)?;
    if idx >= MAX_SCANOUTS || end > written {
        return None;
    }
    let e = resp.get(off..end)?;
    Some(DisplayOne {
        rect: Rect {
            x: get32(e, 0)?,
            y: get32(e, 4)?,
            width: get32(e, 8)?,
            height: get32(e, 12)?,
        },
        enabled: get32(e, 16)?,
        flags: get32(e, 20)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The little-endian u32 at `off`, for the assertions.
    fn le32(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
    }

    fn le64(b: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
    }

    const R: Rect = Rect {
        x: 0x1111_1111,
        y: 0x2222_2222,
        width: 0x3333_3333,
        height: 0x4444_4444,
    };

    // ---- the values, as virtio 1.2 §5.7.6.7 and QEMU's header have them ----

    #[test]
    fn command_and_response_values() {
        assert_eq!(CMD_GET_DISPLAY_INFO, 0x0100);
        assert_eq!(CMD_RESOURCE_CREATE_2D, 0x0101);
        assert_eq!(CMD_SET_SCANOUT, 0x0103);
        assert_eq!(CMD_RESOURCE_FLUSH, 0x0104);
        assert_eq!(CMD_TRANSFER_TO_HOST_2D, 0x0105);
        assert_eq!(CMD_RESOURCE_ATTACH_BACKING, 0x0106);
        assert_eq!(RESP_OK_NODATA, 0x1100);
        assert_eq!(RESP_OK_DISPLAY_INFO, 0x1101);
        assert_eq!(FORMAT_B8G8R8X8_UNORM, 2);
    }

    // ---- sizes (Review Focus 6), each the sum of its fields by hand ----

    #[test]
    fn sizes_are_the_spec_structures() {
        // hdr: type 4 + flags 4 + fence_id 8 + ctx_id 4 + ring_idx 1 + pad 3.
        assert_eq!(HDR_LEN, 24);
        // create_2d: hdr 24 + resource_id, format, width, height (4 each).
        assert_eq!(RESOURCE_CREATE_2D_LEN, 40);
        // attach_backing: hdr 24 + resource_id 4 + nr_entries 4; each entry
        // addr 8 + length 4 + padding 4.
        assert_eq!(ATTACH_BACKING_LEN, 32);
        assert_eq!(MEM_ENTRY_LEN, 16);
        assert_eq!(ATTACH_BACKING_ONE_LEN, 48);
        // set_scanout: hdr 24 + rect 16 + scanout_id 4 + resource_id 4.
        assert_eq!(SET_SCANOUT_LEN, 48);
        // transfer: hdr 24 + rect 16 + offset 8 + resource_id 4 + pad 4.
        assert_eq!(TRANSFER_TO_HOST_2D_LEN, 56);
        // flush: hdr 24 + rect 16 + resource_id 4 + pad 4.
        assert_eq!(RESOURCE_FLUSH_LEN, 48);
        // display info: hdr 24 + 16 × (rect 16 + enabled 4 + flags 4).
        assert_eq!(RESP_DISPLAY_INFO_LEN, 408);
        assert_eq!(get_display_info().len(), 24);
        assert_eq!(resource_create_2d(0, 0, 0, 0).len(), 40);
        assert_eq!(attach_backing_one(0, 0, 0).len(), 48);
        assert_eq!(set_scanout(0, 0, R).len(), 48);
        assert_eq!(transfer_to_host_2d(0, R, 0).len(), 56);
        assert_eq!(resource_flush(0, R).len(), 48);
    }

    // ---- encodings, field by field at hand-computed offsets ----

    #[test]
    fn get_display_info_is_a_bare_header() {
        let b = get_display_info();
        let mut want = [0u8; 24];
        want[0] = 0x00;
        want[1] = 0x01; // 0x0100 little-endian
        assert_eq!(b, want);
    }

    #[test]
    fn resource_create_2d_fields() {
        let b = resource_create_2d(0xA1A2_A3A4, 2, 800, 600);
        assert_eq!(le32(&b, 0), 0x0101);
        assert_eq!(&b[4..24], &[0u8; 20], "flags, fence, ctx, ring, pad zero");
        assert_eq!(le32(&b, 24), 0xA1A2_A3A4);
        assert_eq!(le32(&b, 28), 2);
        assert_eq!(le32(&b, 32), 800);
        assert_eq!(le32(&b, 36), 600);
        // Little-endian, byte for byte, on one field.
        assert_eq!(&b[24..28], &[0xA4, 0xA3, 0xA2, 0xA1]);
    }

    #[test]
    fn attach_backing_one_fields() {
        let b = attach_backing_one(7, 0x0102_0304_0506_0708, 1_920_000);
        assert_eq!(le32(&b, 0), 0x0106);
        assert_eq!(&b[4..24], &[0u8; 20]);
        assert_eq!(le32(&b, 24), 7, "resource_id");
        assert_eq!(le32(&b, 28), 1, "nr_entries");
        assert_eq!(le64(&b, 32), 0x0102_0304_0506_0708, "entry addr");
        assert_eq!(le32(&b, 40), 1_920_000, "entry length");
        assert_eq!(le32(&b, 44), 0, "entry padding");
    }

    #[test]
    fn set_scanout_fields() {
        let b = set_scanout(0x5555_5555, 0x6666_6666, R);
        assert_eq!(le32(&b, 0), 0x0103);
        assert_eq!(&b[4..24], &[0u8; 20]);
        assert_eq!(le32(&b, 24), R.x);
        assert_eq!(le32(&b, 28), R.y);
        assert_eq!(le32(&b, 32), R.width);
        assert_eq!(le32(&b, 36), R.height);
        assert_eq!(le32(&b, 40), 0x5555_5555, "scanout_id");
        assert_eq!(le32(&b, 44), 0x6666_6666, "resource_id");
    }

    #[test]
    fn transfer_to_host_2d_fields() {
        let b = transfer_to_host_2d(0x7777_7777, R, 0x8888_8888_9999_9999);
        assert_eq!(le32(&b, 0), 0x0105);
        assert_eq!(&b[4..24], &[0u8; 20]);
        assert_eq!(le32(&b, 24), R.x);
        assert_eq!(le32(&b, 28), R.y);
        assert_eq!(le32(&b, 32), R.width);
        assert_eq!(le32(&b, 36), R.height);
        assert_eq!(le64(&b, 40), 0x8888_8888_9999_9999, "offset");
        assert_eq!(le32(&b, 48), 0x7777_7777, "resource_id");
        assert_eq!(le32(&b, 52), 0, "padding");
    }

    #[test]
    fn resource_flush_fields() {
        let b = resource_flush(0x7777_7777, R);
        assert_eq!(le32(&b, 0), 0x0104);
        assert_eq!(&b[4..24], &[0u8; 20]);
        assert_eq!(le32(&b, 24), R.x);
        assert_eq!(le32(&b, 28), R.y);
        assert_eq!(le32(&b, 32), R.width);
        assert_eq!(le32(&b, 36), R.height);
        assert_eq!(le32(&b, 40), 0x7777_7777, "resource_id");
        assert_eq!(le32(&b, 44), 0, "padding");
    }

    // ---- decoding ----

    #[test]
    fn resp_type_reads_the_header_and_refuses_a_short_write() {
        let mut r = [0u8; 24];
        r[0..4].copy_from_slice(&0x1100u32.to_le_bytes());
        assert_eq!(resp_type(&r, 24), Some(0x1100));
        assert_eq!(resp_type(&r, 100), Some(0x1100));
        assert_eq!(resp_type(&r, 23), None);
        assert_eq!(resp_type(&r, 0), None);
        assert_eq!(resp_type(&r[..3], 24), None, "a buffer shorter than 4");
    }

    /// A display-info response with scanout `i` at byte `24 + 24 * i`, each
    /// field distinct.
    fn display_resp() -> [u8; 408] {
        let mut r = [0u8; 408];
        r[0..4].copy_from_slice(&0x1101u32.to_le_bytes());
        for i in 0..16u32 {
            let off = 24 + 24 * i as usize;
            for (k, v) in [
                i * 100 + 1,
                i * 100 + 2,
                i * 100 + 3,
                i * 100 + 4,
                i * 100 + 5,
                i * 100 + 6,
            ]
            .into_iter()
            .enumerate()
            {
                r[off + 4 * k..off + 4 * k + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        r
    }

    #[test]
    fn display_one_reads_each_scanout_at_its_offset() {
        let r = display_resp();
        assert_eq!(
            display_one(&r, 408, 0),
            Some(DisplayOne {
                rect: Rect {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4
                },
                enabled: 5,
                flags: 6,
            })
        );
        assert_eq!(
            display_one(&r, 408, 15),
            Some(DisplayOne {
                rect: Rect {
                    x: 1501,
                    y: 1502,
                    width: 1503,
                    height: 1504
                },
                enabled: 1505,
                flags: 1506,
            })
        );
    }

    #[test]
    fn display_one_refuses_what_the_device_did_not_write() {
        let r = display_resp();
        // Scanout 0 ends at byte 48.
        assert!(display_one(&r, 48, 0).is_some());
        assert_eq!(display_one(&r, 47, 0), None);
        assert_eq!(display_one(&r, 24, 0), None);
        assert_eq!(display_one(&r, 408, 16), None, "past MAX_SCANOUTS");
        assert_eq!(display_one(&r, u32::MAX, usize::MAX), None);
        assert_eq!(display_one(&r[..40], 408, 0), None, "a short buffer");
    }

    #[test]
    fn put_past_the_end_writes_nothing() {
        let mut b = [0xEEu8; 8];
        put32(&mut b, 6, 0);
        put32(&mut b, usize::MAX, 0);
        put64(&mut b, 1, 0);
        put64(&mut b, usize::MAX, 0);
        assert_eq!(b, [0xEE; 8]);
        assert_eq!(get32(&b, 5), None);
        assert_eq!(get32(&b, usize::MAX), None);
    }
}

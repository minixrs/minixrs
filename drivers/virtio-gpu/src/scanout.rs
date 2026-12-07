// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The `GET_SCANOUT` reply, decoded (slice 6.10, G5).
//!
//! The kernel allocates the GPU surface when the bootloader reported no
//! framebuffer, maps it into TTY, and tells this driver where it is in
//! physical memory and what shape it has. This driver never maps the surface;
//! it only names it to the device. Nothing here is checked against the
//! device yet — Task 3b's bring-up decides what a usable surface is.

use minixrs_kernel_shared::callnr::{
    GETINFO_SCANOUT_BLUE_SHIFT_OFF, GETINFO_SCANOUT_BPP_OFF, GETINFO_SCANOUT_GREEN_SHIFT_OFF,
    GETINFO_SCANOUT_HEIGHT_OFF, GETINFO_SCANOUT_PA_OFF, GETINFO_SCANOUT_PITCH_OFF,
    GETINFO_SCANOUT_RED_SHIFT_OFF, GETINFO_SCANOUT_WIDTH_OFF,
};

/// A `GET_SCANOUT` reply's fields, as the kernel wrote them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scanout {
    /// Physical address of the surface's first pixel.
    pub pa: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes per row.
    pub pitch: u32,
    /// The red channel's bit offset in a pixel.
    pub red_shift: u8,
    /// The green channel's bit offset.
    pub green_shift: u8,
    /// The blue channel's bit offset.
    pub blue_shift: u8,
    /// Bits per pixel.
    pub bpp: u8,
}

impl Scanout {
    /// Read the fields out of a reply message's payload at the offsets
    /// `kernel-shared::callnr` names. The kernel writes them native-endian.
    pub fn decode(payload: &[u8; 96]) -> Self {
        Self {
            pa: u64::from_ne_bytes(field(payload, GETINFO_SCANOUT_PA_OFF)),
            width: u32::from_ne_bytes(field(payload, GETINFO_SCANOUT_WIDTH_OFF)),
            height: u32::from_ne_bytes(field(payload, GETINFO_SCANOUT_HEIGHT_OFF)),
            pitch: u32::from_ne_bytes(field(payload, GETINFO_SCANOUT_PITCH_OFF)),
            red_shift: byte(payload, GETINFO_SCANOUT_RED_SHIFT_OFF),
            green_shift: byte(payload, GETINFO_SCANOUT_GREEN_SHIFT_OFF),
            blue_shift: byte(payload, GETINFO_SCANOUT_BLUE_SHIFT_OFF),
            bpp: byte(payload, GETINFO_SCANOUT_BPP_OFF),
        }
    }
}

/// `N` bytes of `payload` at `off`, or zeros if the field would run past it.
/// The offsets are constants `callnr.rs` asserts lie inside the payload, so
/// the fallback is unreachable; it is a zero field rather than a panic.
fn field<const N: usize>(payload: &[u8; 96], off: usize) -> [u8; N] {
    off.checked_add(N)
        .and_then(|end| payload.get(off..end))
        .and_then(|bytes| bytes.try_into().ok())
        .unwrap_or([0; N])
}

/// One byte of `payload` at `off`, or zero past its end.
fn byte(payload: &[u8; 96], off: usize) -> u8 {
    payload.get(off).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_reads_each_field_at_its_offset() {
        // G5's table, hand-placed: pa u64 at 0, three u32 at 8/12/16, four u8
        // at 20..24.
        let mut payload = [0u8; 96];
        payload[0..8].copy_from_slice(&0x4c7a_0000u64.to_ne_bytes());
        payload[8..12].copy_from_slice(&800u32.to_ne_bytes());
        payload[12..16].copy_from_slice(&600u32.to_ne_bytes());
        payload[16..20].copy_from_slice(&3200u32.to_ne_bytes());
        payload[20] = 16;
        payload[21] = 8;
        payload[22] = 0;
        payload[23] = 32;
        assert_eq!(
            Scanout::decode(&payload),
            Scanout {
                pa: 0x4c7a_0000,
                width: 800,
                height: 600,
                pitch: 3200,
                red_shift: 16,
                green_shift: 8,
                blue_shift: 0,
                bpp: 32,
            }
        );
    }

    #[test]
    fn decode_keeps_the_fields_apart() {
        // Every field distinct and every byte of it non-zero, so a field read
        // at a neighbour's offset, or a byte short, changes the answer.
        let mut payload = [0u8; 96];
        payload[0..8].copy_from_slice(&0x0102_0304_0506_0708u64.to_ne_bytes());
        payload[8..12].copy_from_slice(&0x1112_1314u32.to_ne_bytes());
        payload[12..16].copy_from_slice(&0x2122_2324u32.to_ne_bytes());
        payload[16..20].copy_from_slice(&0x3132_3334u32.to_ne_bytes());
        payload[20] = 0x41;
        payload[21] = 0x42;
        payload[22] = 0x43;
        payload[23] = 0x44;
        payload[24..].fill(0xEE);
        assert_eq!(
            Scanout::decode(&payload),
            Scanout {
                pa: 0x0102_0304_0506_0708,
                width: 0x1112_1314,
                height: 0x2122_2324,
                pitch: 0x3132_3334,
                red_shift: 0x41,
                green_shift: 0x42,
                blue_shift: 0x43,
                bpp: 0x44,
            }
        );
    }

    #[test]
    fn field_past_the_payload_is_zero_not_a_panic() {
        let payload = [0xFFu8; 96];
        assert_eq!(field::<8>(&payload, 89), [0; 8]);
        assert_eq!(field::<4>(&payload, usize::MAX), [0; 4]);
        assert_eq!(byte(&payload, 96), 0);
        assert_eq!(field::<8>(&payload, 88), [0xFF; 8]);
    }
}

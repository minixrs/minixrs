// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `SYS_GETINFO` — kernel-state introspection.
//!
//! The request sub-type lives in the first 4 bytes of the message payload
//! (mirrors MINIX 3 `mess_lsys_krn_sys_getinfo.request`). Six sub-types are
//! implemented: `GET_WHOAMI` (Phase 2), `GET_RAMDISK` (slice 5.7),
//! `GET_VIRTIO_MMIO` / `GET_DMA` (slice 6.2), `GET_FRAMEBUFFER` (slice 6.7),
//! and `GET_SCANOUT` (slice 6.10). Every other
//! sub-type returns `EINVAL` so a caller that sends an unsupported request gets a
//! recognizable error rather than a silently-zeroed reply.

use minixrs_kernel_shared::callnr::{
    GET_DMA, GET_FRAMEBUFFER, GET_RAMDISK, GET_SCANOUT, GET_VIRTIO_MMIO, GET_WHOAMI,
    GETINFO_DMA_LEN_OFF, GETINFO_DMA_PA_OFF, GETINFO_DMA_VA_OFF, GETINFO_FB_BLUE_SHIFT_OFF,
    GETINFO_FB_BPP_OFF, GETINFO_FB_GREEN_SHIFT_OFF, GETINFO_FB_HEIGHT_OFF, GETINFO_FB_PITCH_OFF,
    GETINFO_FB_RED_SHIFT_OFF, GETINFO_FB_SOURCE_OFF, GETINFO_FB_VA_OFF, GETINFO_FB_WIDTH_OFF,
    GETINFO_RAMDISK_LEN_OFF, GETINFO_RAMDISK_VA_OFF, GETINFO_SCANOUT_BLUE_SHIFT_OFF,
    GETINFO_SCANOUT_BPP_OFF, GETINFO_SCANOUT_GREEN_SHIFT_OFF, GETINFO_SCANOUT_HEIGHT_OFF,
    GETINFO_SCANOUT_PA_OFF, GETINFO_SCANOUT_PITCH_OFF, GETINFO_SCANOUT_RED_SHIFT_OFF,
    GETINFO_SCANOUT_WIDTH_OFF, GETINFO_VIRTIO_ACCESS_OFF, GETINFO_VIRTIO_INTID_OFF,
    GETINFO_VIRTIO_SLOT_OFF, GETINFO_VIRTIO_VA_OFF, SYS_GETINFO_NAME_LEN,
};
use minixrs_kernel_shared::com::{MEM_PROC_NR, ROOTFS_MODULE_NAME, TTY_PROC_NR, VGPU_PROC_NR};
use minixrs_kernel_shared::error::{EINVAL, ENOENT, EPERM, OK};
use minixrs_kernel_shared::framebuffer::{FB_BPP, FbSource};
use minixrs_kernel_shared::message::Message;
use minixrs_kernel_shared::uspace::{
    DMA_RUN_BYTES, DMA_VA, FB_VA, RAMDISK_VA, VIRTIO_MMIO_PAGE_VA,
};
use minixrs_kernel_shared::virtio::{Access, virtio_driver_index};

use crate::arch::aarch64::framebuffer;
use crate::arch::aarch64::virtio_mmio::assignment;
use crate::proc::proc_struct::PROC_NAME_LEN;
use crate::proc::{Priv, Proc};

// The GET_WHOAMI reply embeds `caller.name` verbatim, so the kernel's
// per-slot name field and the wire-format name field must stay the same
// size. If `PROC_NAME_LEN` ever changes, update `SYS_GETINFO_NAME_LEN`
// (and the layout-table comment below) to match.
const _: () = assert!(PROC_NAME_LEN == SYS_GETINFO_NAME_LEN);

/// `SYS_GETINFO` entry point. Dispatches by request sub-type.
pub(super) fn do_getinfo(caller: &mut Proc, caller_priv: &Priv, msg: &mut Message) -> i32 {
    let request = i32::from_ne_bytes(
        msg.payload[0..4]
            .try_into()
            .expect("payload is at least 4 bytes"),
    );
    match request {
        GET_WHOAMI => fill_whoami(caller, caller_priv, msg),
        GET_RAMDISK => fill_ramdisk(caller, msg),
        GET_VIRTIO_MMIO => fill_virtio_mmio(caller, msg),
        GET_DMA => fill_dma(caller, msg),
        GET_FRAMEBUFFER => fill_framebuffer(caller, msg),
        GET_SCANOUT => fill_scanout(caller, msg),
        _ => EINVAL,
    }
}

/// `GET_WHOAMI` reply — fills `msg.payload` in-place. Layout:
///
/// | offset  | type     | meaning                            |
/// |---------|----------|------------------------------------|
/// |   0..4  | i32      | caller endpoint                    |
/// |   4..8  | i32      | `Priv::flags`, zero-extended       |
/// |   8..12 | i32      | init flags (always 0 for Phase 2)  |
/// |  12..28 | [u8; 16] | `Proc::name`, NUL-padded           |
fn fill_whoami(caller: &Proc, caller_priv: &Priv, msg: &mut Message) -> i32 {
    msg.payload[0..4].copy_from_slice(&caller.endpoint.to_ne_bytes());
    msg.payload[4..8].copy_from_slice(&(caller_priv.flags as i32).to_ne_bytes());
    msg.payload[8..12].copy_from_slice(&0_i32.to_ne_bytes());
    msg.payload[12..12 + PROC_NAME_LEN].copy_from_slice(&caller.name);
    OK
}

/// `GET_RAMDISK` reply (slice 5.7) — where the boot ramdisk was mapped, and how
/// long it is:
///
/// | offset  | type | meaning                     |
/// |---------|------|-----------------------------|
/// |   0..8  | u64  | `uspace::RAMDISK_VA`        |
/// |   8..16 | u64  | image length in bytes       |
///
/// **Gated on the caller being the `memory` driver.** The ramdisk is pre-mapped
/// into exactly one address space — `arch::aarch64::userland::load_boot_server`
/// installs it under a `nr == MEM_PROC_NR` arm — so the VA is meaningless in any
/// other, and handing it out would be handing out an address that faults. The two
/// `MEM_PROC_NR` tests must agree: if the loader's arm and this gate ever named
/// different procs, the outcome is either a driver whose every access is `EFAULT`
/// (gate too narrow) or a driver aimed at an unmapped VA (gate too wide).
///
/// No new kernel state backs this. The VA is a constant and the length is the
/// `rootfs` MXBI module's, read straight out of the archive — so there is nothing
/// here that a `SYS_EXEC` or a reboot could leave stale. `ENOENT` when the module
/// is absent, which cannot happen with a `kernel/build.rs` that packed it, but is
/// the honest answer rather than a zero length the driver would have to
/// special-case.
fn fill_ramdisk(caller: &Proc, msg: &mut Message) -> i32 {
    if caller.nr != MEM_PROC_NR {
        return EPERM;
    }
    let Some(blob) = crate::boot_image::BootImage::get().module_by_name(ROOTFS_MODULE_NAME) else {
        return ENOENT;
    };
    msg.payload[GETINFO_RAMDISK_VA_OFF..GETINFO_RAMDISK_VA_OFF + 8]
        .copy_from_slice(&RAMDISK_VA.to_ne_bytes());
    msg.payload[GETINFO_RAMDISK_LEN_OFF..GETINFO_RAMDISK_LEN_OFF + 8]
        .copy_from_slice(&(blob.len() as u64).to_ne_bytes());
    OK
}

/// `GET_VIRTIO_MMIO` reply (slice 6.2, spec T8; `access` slice 6.10, G4) --
/// where the driver's register page is mapped, its interrupt line, its
/// transport slot, and how it reaches the registers:
///
/// | offset  | type | meaning                                                         |
/// |---------|------|-----------------------------------------------------------------|
/// |   0..8  | u64  | `VIRTIO_MMIO_PAGE_VA` + the slot's offset in its page; 0 for devio |
/// |   8..12 | u32  | INTID                                                           |
/// |  12..16 | u32  | transport slot                                                  |
/// |  16..20 | u32  | access: 0 = MMIO (the page is mapped), 1 = devio (`SYS_DEVIO`)  |
///
/// A devio assignment has no mapping, so its VA is 0 rather than an address
/// that would fault.
///
/// **Gated on the caller being one of the five virtio driver procs**: the VA means
/// nothing in any other address space, so `EPERM`. A driver with no assignment
/// gets `ENOENT` -- how it is told there is no device, not an error path.
fn fill_virtio_mmio(caller: &Proc, msg: &mut Message) -> i32 {
    if virtio_driver_index(caller.nr).is_none() {
        return EPERM;
    }
    let Some(dev) = assignment(caller.nr) else {
        return ENOENT;
    };
    let va = match dev.access {
        Access::Mmio => VIRTIO_MMIO_PAGE_VA
            .checked_add(dev.in_page_off)
            .expect("in_page_off is below one page"),
        Access::Devio => 0,
    };
    msg.payload[GETINFO_VIRTIO_VA_OFF..GETINFO_VIRTIO_VA_OFF + 8]
        .copy_from_slice(&va.to_ne_bytes());
    msg.payload[GETINFO_VIRTIO_INTID_OFF..GETINFO_VIRTIO_INTID_OFF + 4]
        .copy_from_slice(&dev.intid.to_ne_bytes());
    msg.payload[GETINFO_VIRTIO_SLOT_OFF..GETINFO_VIRTIO_SLOT_OFF + 4]
        .copy_from_slice(&dev.slot.to_ne_bytes());
    msg.payload[GETINFO_VIRTIO_ACCESS_OFF..GETINFO_VIRTIO_ACCESS_OFF + 4]
        .copy_from_slice(&dev.access.to_wire().to_ne_bytes());
    OK
}

/// `GET_DMA` reply (slice 6.2, spec T8) -- the driver's pre-mapped DMA run:
///
/// | offset  | type | meaning                     |
/// |---------|------|-----------------------------|
/// |   0..8  | u64  | `uspace::DMA_VA`            |
/// |   8..16 | u64  | physical address of the run |
/// |  16..24 | u64  | length in bytes             |
///
/// Same gate and absent answer as [`fill_virtio_mmio`].
fn fill_dma(caller: &Proc, msg: &mut Message) -> i32 {
    if virtio_driver_index(caller.nr).is_none() {
        return EPERM;
    }
    let Some(dev) = assignment(caller.nr) else {
        return ENOENT;
    };
    msg.payload[GETINFO_DMA_VA_OFF..GETINFO_DMA_VA_OFF + 8].copy_from_slice(&DMA_VA.to_ne_bytes());
    msg.payload[GETINFO_DMA_PA_OFF..GETINFO_DMA_PA_OFF + 8]
        .copy_from_slice(&dev.dma_pa.to_ne_bytes());
    msg.payload[GETINFO_DMA_LEN_OFF..GETINFO_DMA_LEN_OFF + 8]
        .copy_from_slice(&DMA_RUN_BYTES.to_ne_bytes());
    OK
}

/// `GET_FRAMEBUFFER` reply (slice 6.7, spec F4) — where the boot framebuffer is
/// mapped in the caller, its geometry and its pixel format:
///
/// | offset   | type | meaning                              |
/// |----------|------|--------------------------------------|
/// |   0..8   | u64  | `uspace::FB_VA`                      |
/// |   8..12  | u32  | width in pixels                      |
/// |  12..16  | u32  | height in pixels                     |
/// |  16..20  | u32  | pitch: bytes per row                 |
/// |  20..21  | u8   | red channel's bit offset in a pixel  |
/// |  21..22  | u8   | green channel's bit offset           |
/// |  22..23  | u8   | blue channel's bit offset            |
/// |  23..24  | u8   | bits per pixel (always 32)           |
/// |  24..25  | u8   | source: 0 firmware, 1 GPU surface    |
///
/// `source` (slice 6.10, G5) says which framebuffer this is: the bootloader's,
/// mapped device, or the GPU surface the kernel allocated, mapped normal and
/// scanned out by `vgpu`.
///
/// **Gated on the caller being the TTY driver.** The framebuffer is pre-mapped
/// into exactly one address space — `arch::aarch64::userland::load_boot_server`
/// installs it under its `nr == TTY_PROC_NR` arm — so the VA is meaningless in
/// any other, hence `EPERM`. The two `TTY_PROC_NR` tests must agree, the rule
/// [`fill_ramdisk`] states for `MEM_PROC_NR`: a gate naming another proc than
/// the loader's arm either leaves TTY serial-only beside a mapped screen (too
/// narrow) or aims a driver at an unmapped VA (too wide).
///
/// `ENOENT` when the kernel has no framebuffer — Limine reported none (or one
/// `kernel-shared::framebuffer::validate` refused) and no GPU surface was
/// allocated. That is how TTY learns it is serial-only, not an error path.
///
/// The values are the ones recorded once at boot in
/// `arch::aarch64::framebuffer`, the same record the loader's arm maps from, so
/// the geometry reported cannot describe more than was mapped: `validate`
/// bounded `pitch * height` by the page count the arm maps. No mask sizes are
/// on the wire because only 8-bit channels are accepted.
fn fill_framebuffer(caller: &Proc, msg: &mut Message) -> i32 {
    if caller.nr != TTY_PROC_NR {
        return EPERM;
    }
    let Some(framebuffer::Accepted { fb, source }) = framebuffer::accepted() else {
        return ENOENT;
    };
    msg.payload[GETINFO_FB_VA_OFF..GETINFO_FB_VA_OFF + 8].copy_from_slice(&FB_VA.to_ne_bytes());
    msg.payload[GETINFO_FB_WIDTH_OFF..GETINFO_FB_WIDTH_OFF + 4]
        .copy_from_slice(&fb.width.to_ne_bytes());
    msg.payload[GETINFO_FB_HEIGHT_OFF..GETINFO_FB_HEIGHT_OFF + 4]
        .copy_from_slice(&fb.height.to_ne_bytes());
    msg.payload[GETINFO_FB_PITCH_OFF..GETINFO_FB_PITCH_OFF + 4]
        .copy_from_slice(&fb.pitch.to_ne_bytes());
    msg.payload[GETINFO_FB_RED_SHIFT_OFF] = fb.red_shift;
    msg.payload[GETINFO_FB_GREEN_SHIFT_OFF] = fb.green_shift;
    msg.payload[GETINFO_FB_BLUE_SHIFT_OFF] = fb.blue_shift;
    msg.payload[GETINFO_FB_BPP_OFF] = FB_BPP;
    msg.payload[GETINFO_FB_SOURCE_OFF] = source.to_wire();
    OK
}

/// `GET_SCANOUT` reply (slice 6.10, spec G5) — the GPU surface, for the GPU
/// driver to name to its device:
///
/// | offset   | type | meaning                              |
/// |----------|------|--------------------------------------|
/// |   0..8   | u64  | the surface's physical address       |
/// |   8..12  | u32  | width in pixels                      |
/// |  12..16  | u32  | height in pixels                     |
/// |  16..20  | u32  | pitch: bytes per row                 |
/// |  20..21  | u8   | red channel's bit offset in a pixel  |
/// |  21..22  | u8   | green channel's bit offset           |
/// |  22..23  | u8   | blue channel's bit offset            |
/// |  23..24  | u8   | bits per pixel (always 32)           |
///
/// **Gated on the caller being the GPU driver** (`VGPU_PROC_NR`) → `EPERM`: a
/// physical address is its business alone, and it never maps the surface.
/// `ENOENT` when there is no GPU surface — the firmware's framebuffer won (the
/// kernel then allocates none), or there was no GPU to allocate one for.
///
/// The values are the record `GET_FRAMEBUFFER` reports from and the loader
/// mapped TTY's window from, so the memory TTY draws into and the memory the
/// device is told to scan out are the same frames.
fn fill_scanout(caller: &Proc, msg: &mut Message) -> i32 {
    if caller.nr != VGPU_PROC_NR {
        return EPERM;
    }
    let Some(framebuffer::Accepted {
        fb,
        source: FbSource::Gpu,
    }) = framebuffer::accepted()
    else {
        return ENOENT;
    };
    msg.payload[GETINFO_SCANOUT_PA_OFF..GETINFO_SCANOUT_PA_OFF + 8]
        .copy_from_slice(&fb.pa.to_ne_bytes());
    msg.payload[GETINFO_SCANOUT_WIDTH_OFF..GETINFO_SCANOUT_WIDTH_OFF + 4]
        .copy_from_slice(&fb.width.to_ne_bytes());
    msg.payload[GETINFO_SCANOUT_HEIGHT_OFF..GETINFO_SCANOUT_HEIGHT_OFF + 4]
        .copy_from_slice(&fb.height.to_ne_bytes());
    msg.payload[GETINFO_SCANOUT_PITCH_OFF..GETINFO_SCANOUT_PITCH_OFF + 4]
        .copy_from_slice(&fb.pitch.to_ne_bytes());
    msg.payload[GETINFO_SCANOUT_RED_SHIFT_OFF] = fb.red_shift;
    msg.payload[GETINFO_SCANOUT_GREEN_SHIFT_OFF] = fb.green_shift;
    msg.payload[GETINFO_SCANOUT_BLUE_SHIFT_OFF] = fb.blue_shift;
    msg.payload[GETINFO_SCANOUT_BPP_OFF] = FB_BPP;
    OK
}

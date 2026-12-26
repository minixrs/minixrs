// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `SYS_DEVIO` — one register access inside the caller's own virtio-mmio
//! transport slot (slice 6.10, G3).
//!
//! MINIX 3's call of the same name (`kernel/system/do_devio.c`) reads or writes
//! one x86 port the caller's privilege I/O table admits. Here the table is the
//! caller's one virtio assignment: a driver whose slot shares its 4 KiB page
//! with another present device is assigned `Access::Devio`, gets no mapping, and
//! reaches its registers only through this call. The rules — devio assignment
//! or `EPERM`, then op, width and offset within the 0x200-byte slot or `EINVAL`
//! — are the pure, host-tested `kernel-shared::virtio::devio_check`; this file
//! only looks the assignment up and performs the access it admitted.
//!
//! Request and reply layouts are in `callnr::SYS_DEVIO`'s doc comment. Gated by
//! `k_call_mask` to the virtio driver slots only (`proc::table::populate_priv`).
//!
//! The access goes through the slot's HHDM alias — Device memory, mapped by
//! `kmmio` — as the boot probe's `read_reg` does,
//! volatile, at exactly the checked width. **Before every write the kernel
//! issues `dsb st`**: the caller filled its rings through its own Normal
//! mapping of the DMA run, and those stores must be visible to the device
//! before a write such as `QueueNotify` reaches it — the ordering
//! `Transport::notify` promises (6.2). The barrier precedes the store; after it
//! would order nothing the device can observe.

use core::ptr::{read_volatile, write_volatile};

use minixrs_kernel_shared::callnr::{
    DEVIO_OFFSET_OFF, DEVIO_OP_OFF, DEVIO_REPLY_VALUE_OFF, DEVIO_VALUE_OFF, DEVIO_WIDTH_OFF,
};
use minixrs_kernel_shared::error::OK;
use minixrs_kernel_shared::message::Message;
use minixrs_kernel_shared::virtio::{DevioOp, DevioWidth, devio_check};

use crate::arch::aarch64::virtio_mmio::assignment;
use crate::proc::{Priv, Proc};

fn payload_u32(msg: &Message, off: usize) -> u32 {
    u32::from_ne_bytes(
        msg.payload[off..off + 4]
            .try_into()
            .expect("a SYS_DEVIO field is inside the payload"),
    )
}

/// Full-system store barrier: every store the CPU issued before it completes
/// before any store after it.
#[inline(always)]
fn dsb_st() {
    // SAFETY: a barrier instruction; it touches no memory and no register.
    unsafe { core::arch::asm!("dsb st", options(nostack, preserves_flags)) };
}

/// `SYS_DEVIO` entry point.
pub(super) fn do_devio(caller: &mut Proc, _caller_priv: &Priv, msg: &mut Message) -> i32 {
    let dev = assignment(caller.nr);
    let req = match devio_check(
        payload_u32(msg, DEVIO_OP_OFF),
        payload_u32(msg, DEVIO_WIDTH_OFF),
        payload_u32(msg, DEVIO_OFFSET_OFF),
        dev.map(|d| d.access),
    ) {
        Ok(r) => r,
        Err(e) => return e,
    };
    // `devio_check` admitted only a devio assignment, so there is one.
    let dev = dev.expect("devio_check admitted a caller with an assignment");
    let pa = dev
        .page_pa
        .checked_add(dev.in_page_off)
        .and_then(|slot| slot.checked_add(u64::from(req.offset)))
        .expect("a checked devio offset stays inside the slot");
    let va = crate::mm::phys_to_hhdm(pa);

    let value = payload_u32(msg, DEVIO_VALUE_OFF);
    let read = match (req.op, req.width) {
        (DevioOp::Read, DevioWidth::Word) => {
            // SAFETY: `pa` is inside the caller's own transport slot
            // (`devio_check` bounded the offset by the slot size, which a
            // const assert in `virtio_mmio` pins to the stride) and 4-aligned;
            // every slot lies in `kmmio`'s virtio-mmio window, which the probe reads
            // through. Volatile because this is MMIO.
            unsafe { read_volatile(va as *const u32) }
        }
        (DevioOp::Read, DevioWidth::Byte) => {
            // SAFETY: as above; a byte inside the slot's configuration space.
            u32::from(unsafe { read_volatile(va as *const u8) })
        }
        (DevioOp::Write, DevioWidth::Word) => {
            dsb_st();
            // SAFETY: as for the word read; the barrier above precedes the
            // store, so the caller's ring writes reach the device first.
            unsafe { write_volatile(va as *mut u32, value) };
            0
        }
        (DevioOp::Write, DevioWidth::Byte) => {
            dsb_st();
            // SAFETY: as for the byte read; barrier first, as for the word
            // write. Truncation to the low byte is the width-1 contract.
            unsafe { write_volatile(va, value as u8) };
            0
        }
    };
    msg.payload[DEVIO_REPLY_VALUE_OFF..DEVIO_REPLY_VALUE_OFF + 4]
        .copy_from_slice(&read.to_ne_bytes());
    OK
}

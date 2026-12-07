// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The kernel-mediated virtio-mmio transport (slice 6.10, spec G4).
//!
//! A device whose 4 KiB register page holds another present device is mapped
//! to nobody (G2): its driver is assigned `Access::Devio` and reaches its own
//! 0x200-byte slot only through `SYS_DEVIO` (G3), one kernel call per register
//! access — MINIX 3's port-I/O call, aimed at a slot instead of a port.
//! [`DevioTransport`] is that driver's [`Transport`]: the same register layout
//! and the same access sequences as [`MmioTransport`](crate::MmioTransport)
//! (both go through `mmio.rs`'s helpers), with each single access a call. A
//! register is a width-4 call; an 8-bit configuration field a width-1 call,
//! which `SYS_DEVIO` admits only in the configuration space — exactly where the
//! helpers make byte accesses (a host test in `mmio.rs` holds every access they
//! make to `devio_check`).
//!
//! There is no `unsafe` here: nothing is mapped, so there is no memory to vouch
//! for.
//!
//! ## The `notify` ordering
//!
//! [`Transport::notify`] promises that every queue store the caller made is
//! visible to the device before the device is told to look. Here the kernel
//! keeps that promise: `do_devio` issues `dsb st` before **every** write it
//! performs, `QueueNotify` included, so the caller's stores through its own
//! Normal mapping of the DMA run complete before the register write. The user
//! side adds no hardware barrier. It does keep the compiler from moving a ring
//! store past the call — the call's `svc` is an `asm!` without `nomem`, which
//! already is such a barrier, and [`DevioTransport::notify`] says so explicitly
//! with a `compiler_fence` rather than leaning on how `minixrs-ipc` spells its
//! trap.
//!
//! ## A refused call
//!
//! The kernel refuses a `SYS_DEVIO` only for a caller without a devio
//! assignment (`EPERM`), a call outside the caller's `k_call_mask`, or an
//! access `devio_check` does not admit (`EINVAL`) — none of which a transport
//! built by `adopt` from a devio reply, making only the helpers' accesses, can
//! hit. A refusal is therefore a defect, and it is made visible, not fatal: the
//! first one prints `devio FAIL op=<read|write> width=<w> off=<o> rc=<rc>`
//! (forbidden in every marker set) and every refused access then behaves as an
//! access outside the slot does on [`MmioTransport`](crate::MmioTransport): a
//! read answers 0, a write does nothing. A driver reading a status of 0 or a
//! wrong magic then fails its own bring-up step with its own line. A panic was
//! the alternative and was rejected: a driver's panic handler spins without a
//! word, so the defect would show only as a missing marker.

use crate::mmio::{
    CONFIG_GENERATION, DEVICE_ID, INTERRUPT_ACK, INTERRUPT_STATUS, MmioError, QUEUE_NOTIFY, Regs,
    STATUS, check_slot, config_read_raw, config_read_u8_raw, config_write_u8_raw, device_features,
    queue_enable, queue_max, set_driver_features,
};
use crate::queue::VirtQueue;
use crate::transport::Transport;
use core::cell::Cell;
use core::sync::atomic::{Ordering, compiler_fence};
use minixrs_kernel_shared::callnr::{DEVIO_READ, DEVIO_WRITE};
use minixrs_kernel_shared::error::OK;
use minixrs_server_rt::{diag_fmt, sys_devio};

/// One virtio-mmio v2 slot reached through `SYS_DEVIO`.
///
/// Built only by [`adopt`](crate::adopt()), once per process, from a
/// `GET_VIRTIO_MMIO` reply that said `Access::Devio`. The kernel finds the slot
/// from the caller's own assignment; `slot` is kept for the failure line only.
pub struct DevioTransport {
    slot: u32,
    /// Whether a refused call has been reported (once per transport).
    reported: Cell<bool>,
}

impl DevioTransport {
    /// Check the magic and version of the caller's slot, through the kernel.
    pub(crate) fn new(slot: u32) -> Result<Self, MmioError> {
        let t = Self {
            slot,
            reported: Cell::new(false),
        };
        check_slot(&t)?;
        Ok(t)
    }

    /// One `SYS_DEVIO`. `off` is a slot offset the `Regs` contract keeps below
    /// 0x200, so it fits a `u32`. A refusal is reported once and answers 0.
    fn call(&self, op: u32, width: u32, off: usize, val: u32) -> u32 {
        let Ok(offset) = u32::try_from(off) else {
            self.refused(op, width, off, 0);
            return 0;
        };
        let (rc, read) = sys_devio(op, width, offset, val);
        if rc == OK {
            read
        } else {
            self.refused(op, width, off, rc);
            0
        }
    }

    fn refused(&self, op: u32, width: u32, off: usize, rc: i32) {
        if !self.reported.replace(true) {
            let op = if op == DEVIO_WRITE { "write" } else { "read" };
            diag_fmt(format_args!(
                "devio FAIL op={op} width={width} off={off:#x} rc={rc} slot={}",
                self.slot
            ));
        }
    }
}

impl Regs for DevioTransport {
    fn read(&self, off: usize) -> u32 {
        self.call(DEVIO_READ, 4, off, 0)
    }
    fn write(&mut self, off: usize, val: u32) {
        self.call(DEVIO_WRITE, 4, off, val);
    }
    fn read8(&self, off: usize) -> u8 {
        // A width-1 read answers its byte in the low eight bits.
        self.call(DEVIO_READ, 1, off, 0) as u8
    }
    fn write8(&mut self, off: usize, val: u8) {
        self.call(DEVIO_WRITE, 1, off, u32::from(val));
    }
}

impl Transport for DevioTransport {
    fn device_id(&self) -> u32 {
        self.read(DEVICE_ID)
    }
    fn status(&self) -> u32 {
        self.read(STATUS)
    }
    fn set_status(&mut self, status: u32) {
        self.write(STATUS, status);
    }
    fn device_features(&mut self) -> u64 {
        device_features(self)
    }
    fn set_driver_features(&mut self, features: u64) {
        set_driver_features(self, features);
    }
    fn queue_max(&mut self, queue: u16) -> u16 {
        queue_max(self, queue)
    }
    fn queue_enable(&mut self, queue: u16, q: &VirtQueue) {
        queue_enable(self, queue, q);
    }
    fn notify(&mut self, queue: u16) {
        // The hardware ordering is the kernel's `dsb st` before the write (see
        // the module docs); this keeps the compiler from sinking a ring store
        // below the call.
        compiler_fence(Ordering::SeqCst);
        self.write(QUEUE_NOTIFY, u32::from(queue));
    }
    fn interrupt_status(&self) -> u32 {
        self.read(INTERRUPT_STATUS)
    }
    fn interrupt_ack(&mut self, bits: u32) {
        self.write(INTERRUPT_ACK, bits);
    }
    fn config_generation(&self) -> u32 {
        self.read(CONFIG_GENERATION)
    }
    fn config_read_raw(&self, offset: usize, buf: &mut [u8]) {
        config_read_raw(self, offset, buf);
    }
    fn config_read_u8_raw(&self, offset: usize) -> u8 {
        config_read_u8_raw(self, offset)
    }
    fn config_write_u8_raw(&mut self, offset: usize, val: u8) {
        config_write_u8_raw(self, offset, val);
    }
}

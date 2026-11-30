// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The virtio-mmio **version 2** (modern) transport (slice 6.2, spec T10).
//!
//! The crate's only register `unsafe` (`dma.rs` has its own, for the memory shared
//! with the device): every register access is a volatile, aligned, 32-bit load or
//! store, because the page is Device memory. 64-bit values travel as
//! low/high pairs. The one exception is the device configuration space, whose
//! 8-bit fields are reached by volatile **byte-wide** accesses (slice 6.8, spec
//! K4): virtio requires the access width to match the field's. The legacy
//! (version 1) layout is not supported.

use crate::queue::VirtQueue;
use crate::transport::Transport;
use core::sync::atomic::{Ordering, fence};

const MAGIC_VALUE: usize = 0x000;
const VERSION: usize = 0x004;
const DEVICE_ID: usize = 0x008;
const DEVICE_FEATURES: usize = 0x010;
const DEVICE_FEATURES_SEL: usize = 0x014;
const DRIVER_FEATURES: usize = 0x020;
const DRIVER_FEATURES_SEL: usize = 0x024;
const QUEUE_SEL: usize = 0x030;
const QUEUE_NUM_MAX: usize = 0x034;
const QUEUE_NUM: usize = 0x038;
const QUEUE_READY: usize = 0x044;
const QUEUE_NOTIFY: usize = 0x050;
const INTERRUPT_STATUS: usize = 0x060;
const INTERRUPT_ACK: usize = 0x064;
const STATUS: usize = 0x070;
const QUEUE_DESC_LOW: usize = 0x080;
const QUEUE_DESC_HIGH: usize = 0x084;
const QUEUE_DRIVER_LOW: usize = 0x090;
const QUEUE_DRIVER_HIGH: usize = 0x094;
const QUEUE_DEVICE_LOW: usize = 0x0A0;
const QUEUE_DEVICE_HIGH: usize = 0x0A4;
const CONFIG_GENERATION: usize = 0x0FC;
const CONFIG: usize = 0x100;
/// Size of one slot's register window.
const SLOT_SIZE: usize = 0x200;

/// The magic a virtio-mmio device answers at offset 0 ("virt", little-endian).
const MAGIC: u32 = 0x7472_6976;

/// Why [`MmioTransport::new`] refused a slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MmioError {
    /// `MagicValue` was not the virtio magic.
    BadMagic(u32),
    /// `Version` was not 2 (1 is the legacy layout).
    LegacyVersion(u32),
}

/// One virtio-mmio v2 slot mapped in this process.
pub struct MmioTransport {
    base: *mut u32,
}

impl MmioTransport {
    /// Check the magic and version of the slot at `base_va`.
    ///
    /// # Safety
    /// `base_va` is this process's mapping of one virtio-mmio slot, valid for
    /// 0x200 bytes, 4-byte aligned, and not accessed through any other path.
    pub unsafe fn new(base_va: u64) -> Result<Self, MmioError> {
        let t = Self {
            base: base_va as usize as *mut u32,
        };
        let magic = t.read(MAGIC_VALUE);
        if magic != MAGIC {
            return Err(MmioError::BadMagic(magic));
        }
        let version = t.read(VERSION);
        if version != 2 {
            return Err(MmioError::LegacyVersion(version));
        }
        Ok(t)
    }

    fn read(&self, off: usize) -> u32 {
        debug_assert!(off.is_multiple_of(4) && off < SLOT_SIZE);
        // SAFETY: `new`'s contract makes `base` valid for SLOT_SIZE bytes;
        // `off` is a 4-aligned register offset inside it. Volatile because the
        // access is a device register access the compiler must not elide.
        unsafe { self.base.byte_add(off).read_volatile() }
    }

    fn write(&mut self, off: usize, val: u32) {
        debug_assert!(off.is_multiple_of(4) && off < SLOT_SIZE);
        // SAFETY: as in `read`; the store is a register write, never elided.
        unsafe { self.base.byte_add(off).write_volatile(val) }
    }

    /// Byte-wide load of the config-space byte at slot offset `off`.
    fn read8(&self, off: usize) -> u8 {
        debug_assert!((CONFIG..SLOT_SIZE).contains(&off));
        // SAFETY: `new`'s contract makes `base` valid for SLOT_SIZE bytes; the
        // caller has checked `off` lies inside it, and a `u8` has no alignment
        // to satisfy. The access is one byte wide, so no neighbouring field is
        // read. Volatile because the access is a device register access the
        // compiler must not elide or widen.
        unsafe { self.base.cast::<u8>().byte_add(off).read_volatile() }
    }

    /// Byte-wide store to the config-space byte at slot offset `off`.
    fn write8(&mut self, off: usize, val: u8) {
        debug_assert!((CONFIG..SLOT_SIZE).contains(&off));
        // SAFETY: as in `read8`; the store is one byte wide, so no neighbouring
        // field is written, and it is a register write, never elided or widened.
        unsafe { self.base.cast::<u8>().byte_add(off).write_volatile(val) }
    }

    fn write64(&mut self, low: usize, high: usize, val: u64) {
        self.write(low, val as u32);
        self.write(high, (val >> 32) as u32);
    }
}

impl Transport for MmioTransport {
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
        self.write(DEVICE_FEATURES_SEL, 0);
        let low = u64::from(self.read(DEVICE_FEATURES));
        self.write(DEVICE_FEATURES_SEL, 1);
        let high = u64::from(self.read(DEVICE_FEATURES));
        (high << 32) | low
    }
    fn set_driver_features(&mut self, features: u64) {
        self.write(DRIVER_FEATURES_SEL, 0);
        self.write(DRIVER_FEATURES, features as u32);
        self.write(DRIVER_FEATURES_SEL, 1);
        self.write(DRIVER_FEATURES, (features >> 32) as u32);
    }
    fn queue_max(&mut self, queue: u16) -> u16 {
        self.write(QUEUE_SEL, u32::from(queue));
        // QueueNumMax is at most 32768, so it fits; saturate on a bad device.
        u16::try_from(self.read(QUEUE_NUM_MAX)).unwrap_or(u16::MAX)
    }
    fn queue_enable(&mut self, queue: u16, q: &VirtQueue) {
        let addrs = q.addrs();
        self.write(QUEUE_SEL, u32::from(queue));
        self.write(QUEUE_NUM, u32::from(q.size()));
        self.write64(QUEUE_DESC_LOW, QUEUE_DESC_HIGH, addrs.desc_pa);
        self.write64(QUEUE_DRIVER_LOW, QUEUE_DRIVER_HIGH, addrs.avail_pa);
        self.write64(QUEUE_DEVICE_LOW, QUEUE_DEVICE_HIGH, addrs.used_pa);
        self.write(QUEUE_READY, 1);
    }
    fn notify(&mut self, queue: u16) {
        // The store that publishes `avail.idx` goes to normal memory; this one goes
        // to Device memory and tells the device to look. The first must be ordered
        // before the second, and that ordering must not depend on what the caller
        // did last (`VirtQueue::add` happens to end in a fence; a caller that
        // touched anything else in between would have no such guarantee). So the
        // barrier is issued here, immediately before the register write.
        fence(Ordering::SeqCst);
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
    /// Aligned 32-bit accesses only, bytes taken little-endian from each word. Virtio
    /// permits that only for 32- and 64-bit config fields; an 8-bit field goes
    /// through `config_read_u8_raw` below, and there is no 16-bit access yet. Bytes
    /// outside the slot (or past an offset overflow) read as 0.
    fn config_read_raw(&self, offset: usize, buf: &mut [u8]) {
        for (i, byte) in buf.iter_mut().enumerate() {
            let reg = offset
                .checked_add(i)
                .and_then(|pos| CONFIG.checked_add(pos & !3).map(|reg| (pos, reg)));
            *byte = match reg {
                Some((pos, reg)) if reg < SLOT_SIZE => self.read(reg).to_le_bytes()[pos & 3],
                _ => 0,
            };
        }
    }
    /// One byte-wide load at `CONFIG + offset`. A byte outside the slot (or past
    /// an offset overflow) reads as 0.
    fn config_read_u8_raw(&self, offset: usize) -> u8 {
        match CONFIG.checked_add(offset) {
            Some(reg) if reg < SLOT_SIZE => self.read8(reg),
            _ => 0,
        }
    }
    /// One byte-wide store at `CONFIG + offset`. A byte outside the slot (or past
    /// an offset overflow) is not written.
    fn config_write_u8_raw(&mut self, offset: usize, val: u8) {
        match CONFIG.checked_add(offset) {
            Some(reg) if reg < SLOT_SIZE => self.write8(reg, val),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::virtio::{
        VIRTIO_MMIO_DEVICE_ID_OFF, VIRTIO_MMIO_MAGIC, VIRTIO_MMIO_MAGIC_OFF,
        VIRTIO_MMIO_VERSION_OFF,
    };

    #[test]
    fn the_probe_offsets_match_kernel_shared() {
        assert_eq!(MAGIC_VALUE, VIRTIO_MMIO_MAGIC_OFF);
        assert_eq!(VERSION, VIRTIO_MMIO_VERSION_OFF);
        assert_eq!(DEVICE_ID, VIRTIO_MMIO_DEVICE_ID_OFF);
        assert_eq!(MAGIC, VIRTIO_MMIO_MAGIC);
    }

    /// Bytes of device configuration space in one slot.
    const CONFIG_LEN: usize = SLOT_SIZE - CONFIG;

    /// One slot's worth of host memory standing in for the register page: the
    /// magic and version `MmioTransport::new` checks, and a configuration space
    /// in which every byte differs from its neighbours.
    ///
    /// It is exactly `SLOT_SIZE` bytes, so an access that left the slot would be
    /// out of bounds of the allocation, which Miri reports. The memory is only
    /// ever touched through the raw pointer `new` was given (`bytes` included):
    /// the transport's contract is that nothing else accesses the slot.
    #[repr(C, align(4))]
    struct HostSlot([u8; SLOT_SIZE]);

    impl HostSlot {
        fn boxed() -> Box<Self> {
            let mut slot = Box::new(Self([0; SLOT_SIZE]));
            slot.0[MAGIC_VALUE..MAGIC_VALUE + 4].copy_from_slice(&MAGIC.to_le_bytes());
            slot.0[VERSION..VERSION + 4].copy_from_slice(&2u32.to_le_bytes());
            for (i, b) in slot.0[CONFIG..].iter_mut().enumerate() {
                *b = config_pattern(i);
            }
            slot
        }
    }

    /// The patterned config byte at config offset `i`: never 0, never 0x5A, and
    /// different from the bytes either side of it.
    fn config_pattern(i: usize) -> u8 {
        0x80 | (i % 0x40) as u8
    }

    /// A transport over a leaked [`HostSlot`], and the pointer to read it back by.
    fn host_transport() -> (MmioTransport, *mut HostSlot) {
        let raw = Box::into_raw(HostSlot::boxed());
        // SAFETY: `raw` is a live, 4-aligned allocation of SLOT_SIZE bytes holding
        // the magic and version 2, and from here on it is accessed only through
        // this pointer value.
        let t = unsafe { MmioTransport::new(raw as usize as u64) }.unwrap();
        (t, raw)
    }

    /// The slot's bytes as they now stand; frees nothing.
    fn bytes(raw: *mut HostSlot) -> [u8; SLOT_SIZE] {
        // SAFETY: `raw` came from `Box::into_raw` in `host_transport` and has not
        // been freed; the transport over it is not mid-access.
        unsafe { raw.cast::<[u8; SLOT_SIZE]>().read_volatile() }
    }

    fn free(raw: *mut HostSlot) {
        // SAFETY: `raw` came from `Box::into_raw` and is freed exactly once, after
        // the last use of the transport made over it.
        drop(unsafe { Box::from_raw(raw) });
    }

    #[test]
    fn a_config_byte_read_returns_only_its_byte() {
        let (t, raw) = host_transport();
        for off in 0..CONFIG_LEN {
            assert_eq!(t.config_read_u8_raw(off), config_pattern(off), "{off}");
        }
        free(raw);
    }

    #[test]
    fn a_config_byte_write_touches_only_its_byte() {
        let (mut t, raw) = host_transport();
        // Every alignment within a word, and both ends of the config space.
        for off in [0, 1, 2, 3, 5, 6, 135, CONFIG_LEN - 1] {
            let before = bytes(raw);
            t.config_write_u8_raw(off, 0x5A);
            let mut want = before;
            want[CONFIG + off] = 0x5A;
            assert_eq!(bytes(raw), want, "{off}");
            assert_eq!(t.config_read_u8_raw(off), 0x5A);
        }
        free(raw);
    }

    #[test]
    fn config_byte_access_outside_the_slot_reads_zero_and_writes_nothing() {
        let (mut t, raw) = host_transport();
        let before = bytes(raw);
        for off in [CONFIG_LEN, CONFIG_LEN + 1, usize::MAX - CONFIG, usize::MAX] {
            assert_eq!(t.config_read_u8_raw(off), 0, "{off}");
            t.config_write_u8_raw(off, 0x5A);
        }
        assert_eq!(bytes(raw), before);
        free(raw);
    }

    #[test]
    fn the_word_wide_config_read_agrees_with_the_byte_wide_one() {
        let (t, raw) = host_transport();
        let mut word = [0u8; 8];
        t.config_read_raw(4, &mut word);
        for (i, b) in word.iter().enumerate() {
            assert_eq!(*b, t.config_read_u8_raw(4 + i));
        }
        free(raw);
    }
}

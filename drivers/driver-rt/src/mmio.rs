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
//!
//! The register layout and the sequences built from single accesses (the
//! feature words, a queue's programming, the configuration-space reads) are
//! also `devio.rs`'s (slice 6.10, G4): both transports implement the crate's
//! private `Regs` trait — one 32-bit access, or one byte-wide configuration access
//! — and their [`Transport`] impls call the same sequence helpers here, so the
//! order of the writes cannot drift between them.

use crate::queue::VirtQueue;
use crate::transport::Transport;
use core::sync::atomic::{Ordering, fence};

pub(crate) const MAGIC_VALUE: usize = 0x000;
pub(crate) const VERSION: usize = 0x004;
pub(crate) const DEVICE_ID: usize = 0x008;
const DEVICE_FEATURES: usize = 0x010;
const DEVICE_FEATURES_SEL: usize = 0x014;
const DRIVER_FEATURES: usize = 0x020;
const DRIVER_FEATURES_SEL: usize = 0x024;
const QUEUE_SEL: usize = 0x030;
const QUEUE_NUM_MAX: usize = 0x034;
const QUEUE_NUM: usize = 0x038;
const QUEUE_READY: usize = 0x044;
pub(crate) const QUEUE_NOTIFY: usize = 0x050;
pub(crate) const INTERRUPT_STATUS: usize = 0x060;
pub(crate) const INTERRUPT_ACK: usize = 0x064;
pub(crate) const STATUS: usize = 0x070;
const QUEUE_DESC_LOW: usize = 0x080;
const QUEUE_DESC_HIGH: usize = 0x084;
const QUEUE_DRIVER_LOW: usize = 0x090;
const QUEUE_DRIVER_HIGH: usize = 0x094;
const QUEUE_DEVICE_LOW: usize = 0x0A0;
const QUEUE_DEVICE_HIGH: usize = 0x0A4;
pub(crate) const CONFIG_GENERATION: usize = 0x0FC;
pub(crate) const CONFIG: usize = 0x100;
/// Size of one slot's register window.
pub(crate) const SLOT_SIZE: usize = 0x200;

/// The magic a virtio-mmio device answers at offset 0 ("virt", little-endian).
const MAGIC: u32 = 0x7472_6976;

/// Why [`MmioTransport::new`] (or `DevioTransport`'s constructor) refused a slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MmioError {
    /// `MagicValue` was not the virtio magic.
    BadMagic(u32),
    /// `Version` was not 2 (1 is the legacy layout).
    LegacyVersion(u32),
}

/// One register access of a virtio-mmio slot, however it is reached: a mapped
/// page ([`MmioTransport`]) or the kernel (`DevioTransport`).
///
/// `off` is a slot offset. `read`/`write` are given only 4-aligned offsets below
/// [`SLOT_SIZE`], `read8`/`write8` only offsets in `CONFIG..SLOT_SIZE` — the
/// helpers below guarantee it, and a host test holds every access they make to
/// `SYS_DEVIO`'s rules.
pub(crate) trait Regs {
    fn read(&self, off: usize) -> u32;
    fn write(&mut self, off: usize, val: u32);
    fn read8(&self, off: usize) -> u8;
    fn write8(&mut self, off: usize, val: u8);
}

/// The magic and version check both transports make before anything else.
pub(crate) fn check_slot<R: Regs>(r: &R) -> Result<(), MmioError> {
    let magic = r.read(MAGIC_VALUE);
    if magic != MAGIC {
        return Err(MmioError::BadMagic(magic));
    }
    let version = r.read(VERSION);
    if version != 2 {
        return Err(MmioError::LegacyVersion(version));
    }
    Ok(())
}

fn write64<R: Regs>(r: &mut R, low: usize, high: usize, val: u64) {
    r.write(low, val as u32);
    r.write(high, (val >> 32) as u32);
}

/// [`Transport::device_features`] over single accesses.
pub(crate) fn device_features<R: Regs>(r: &mut R) -> u64 {
    r.write(DEVICE_FEATURES_SEL, 0);
    let low = u64::from(r.read(DEVICE_FEATURES));
    r.write(DEVICE_FEATURES_SEL, 1);
    let high = u64::from(r.read(DEVICE_FEATURES));
    (high << 32) | low
}

/// [`Transport::set_driver_features`] over single accesses.
pub(crate) fn set_driver_features<R: Regs>(r: &mut R, features: u64) {
    r.write(DRIVER_FEATURES_SEL, 0);
    r.write(DRIVER_FEATURES, features as u32);
    r.write(DRIVER_FEATURES_SEL, 1);
    r.write(DRIVER_FEATURES, (features >> 32) as u32);
}

/// [`Transport::queue_max`] over single accesses.
pub(crate) fn queue_max<R: Regs>(r: &mut R, queue: u16) -> u16 {
    r.write(QUEUE_SEL, u32::from(queue));
    // QueueNumMax is at most 32768, so it fits; saturate on a bad device.
    u16::try_from(r.read(QUEUE_NUM_MAX)).unwrap_or(u16::MAX)
}

/// [`Transport::queue_enable`] over single accesses.
pub(crate) fn queue_enable<R: Regs>(r: &mut R, queue: u16, q: &VirtQueue) {
    let addrs = q.addrs();
    r.write(QUEUE_SEL, u32::from(queue));
    r.write(QUEUE_NUM, u32::from(q.size()));
    write64(r, QUEUE_DESC_LOW, QUEUE_DESC_HIGH, addrs.desc_pa);
    write64(r, QUEUE_DRIVER_LOW, QUEUE_DRIVER_HIGH, addrs.avail_pa);
    write64(r, QUEUE_DEVICE_LOW, QUEUE_DEVICE_HIGH, addrs.used_pa);
    r.write(QUEUE_READY, 1);
}

/// [`Transport::config_read_raw`]: aligned 32-bit accesses only, bytes taken
/// little-endian from each word. Virtio permits that only for 32- and 64-bit
/// config fields; an 8-bit field goes through [`config_read_u8_raw`], and there
/// is no 16-bit access yet. Bytes outside the slot (or past an offset overflow)
/// read as 0 without an access.
pub(crate) fn config_read_raw<R: Regs>(r: &R, offset: usize, buf: &mut [u8]) {
    for (i, byte) in buf.iter_mut().enumerate() {
        let reg = offset
            .checked_add(i)
            .and_then(|pos| CONFIG.checked_add(pos & !3).map(|reg| (pos, reg)));
        *byte = match reg {
            Some((pos, reg)) if reg < SLOT_SIZE => r.read(reg).to_le_bytes()[pos & 3],
            _ => 0,
        };
    }
}

/// [`Transport::config_read_u8_raw`]: one byte-wide load at `CONFIG + offset`.
/// A byte outside the slot (or past an offset overflow) reads as 0 without an
/// access.
pub(crate) fn config_read_u8_raw<R: Regs>(r: &R, offset: usize) -> u8 {
    match CONFIG.checked_add(offset) {
        Some(reg) if reg < SLOT_SIZE => r.read8(reg),
        _ => 0,
    }
}

/// [`Transport::config_write_u8_raw`]: one byte-wide store at `CONFIG +
/// offset`. A byte outside the slot (or past an offset overflow) is not
/// written.
pub(crate) fn config_write_u8_raw<R: Regs>(r: &mut R, offset: usize, val: u8) {
    if let Some(reg) = CONFIG.checked_add(offset).filter(|&reg| reg < SLOT_SIZE) {
        r.write8(reg, val);
    }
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
        check_slot(&t)?;
        Ok(t)
    }
}

impl Regs for MmioTransport {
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

    /// Every access a [`Regs`] receives: `(write, width, offset)`.
    #[derive(Default)]
    struct Recorder {
        log: core::cell::RefCell<Vec<(bool, u32, usize)>>,
    }

    impl Regs for Recorder {
        fn read(&self, off: usize) -> u32 {
            self.log.borrow_mut().push((false, 4, off));
            0
        }
        fn write(&mut self, off: usize, _: u32) {
            self.log.borrow_mut().push((true, 4, off));
        }
        fn read8(&self, off: usize) -> u8 {
            self.log.borrow_mut().push((false, 1, off));
            0
        }
        fn write8(&mut self, off: usize, _: u8) {
            self.log.borrow_mut().push((true, 1, off));
        }
    }

    /// `DevioTransport` turns each `Regs` access into one `SYS_DEVIO` of the
    /// same width and offset, so the kernel answers `EINVAL` to none of them
    /// only if every access the shared helpers make is one `devio_check`
    /// admits: width 4 aligned inside the slot, width 1 in configuration space
    /// only. Driven over every helper, every config offset and length that
    /// reaches the slot's end, and offsets past it.
    #[test]
    fn every_helper_access_is_one_sys_devio_admits() {
        use crate::dma::testmem::HostDma;
        use crate::queue::queue_layout;
        use minixrs_kernel_shared::callnr::{DEVIO_READ, DEVIO_WRITE};
        use minixrs_kernel_shared::virtio::{Access, devio_check};

        let host = HostDma::new(0x4800_0000);
        let q = VirtQueue::new(host.queue_mem(4096, 4096), queue_layout(4).unwrap()).unwrap();
        let mut r = Recorder::default();
        check_slot(&r).unwrap_err();
        device_features(&mut r);
        set_driver_features(&mut r, u64::MAX);
        queue_max(&mut r, 1);
        queue_enable(&mut r, 1, &q);
        for off in 0..CONFIG_LEN + 8 {
            config_read_u8_raw(&r, off);
            config_write_u8_raw(&mut r, off, 0x5A);
            let mut buf = [0u8; 8];
            config_read_raw(&r, off, &mut buf);
        }
        config_read_u8_raw(&r, usize::MAX);
        config_write_u8_raw(&mut r, usize::MAX, 0);
        config_read_raw(&r, usize::MAX - 2, &mut [0u8; 8]);

        let log = r.log.into_inner();
        // The helpers did reach both ends of the configuration space, and both
        // widths and directions were exercised.
        for want in [
            (false, 1, CONFIG),
            (true, 1, SLOT_SIZE - 1),
            (false, 4, SLOT_SIZE - 4),
            (true, 4, QUEUE_READY),
        ] {
            assert!(log.contains(&want), "{want:?} never made");
        }
        for (write, width, off) in log {
            let op = if write { DEVIO_WRITE } else { DEVIO_READ };
            let off32 = u32::try_from(off).expect("a slot offset");
            assert!(
                devio_check(op, width, off32, Some(Access::Devio)).is_ok(),
                "write={write} width={width} off={off:#x} would be refused"
            );
        }
    }
}

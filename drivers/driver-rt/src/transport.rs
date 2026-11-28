// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The transport seam and device bring-up (slice 6.2, spec T10).
//!
//! [`Transport`] is what a device driver and its virtqueue need and nothing
//! register-shaped. [`negotiate`] writes the virtio 1.x initialisation sequence
//! once for every device and every future transport; the decision inside
//! ([`accept_features`]) is pure and host-tested against a mock transport.
//! Nothing here reads a register in a loop waiting for a value: the only loops
//! are the bounded generation checks of [`config_read`], [`config_read_u8`] and
//! [`config_write_then_read_u8`].

use crate::queue::VirtQueue;

/// Status bit: the guest has noticed the device.
pub const STATUS_ACKNOWLEDGE: u32 = 1;
/// Status bit: the guest knows how to drive the device.
pub const STATUS_DRIVER: u32 = 2;
/// Status bit: the driver is set up and the device may go live.
pub const STATUS_DRIVER_OK: u32 = 4;
/// Status bit: the driver has accepted the feature set.
pub const STATUS_FEATURES_OK: u32 = 8;
/// Status bit: the device hit an unrecoverable error and needs a reset.
pub const STATUS_NEEDS_RESET: u32 = 64;
/// Status bit: the driver gave up on the device.
pub const STATUS_FAILED: u32 = 128;

/// Feature bit 32: the device follows the virtio 1.x (non-legacy) layout.
pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;

/// Most attempts [`config_read`] makes to see a stable `ConfigGeneration`.
pub const CONFIG_READ_RETRIES: usize = 8;

/// Guest-physical addresses of one split virtqueue's three areas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct QueueAddrs {
    /// Descriptor table.
    pub desc_pa: u64,
    /// Available (driver) ring.
    pub avail_pa: u64,
    /// Used (device) ring.
    pub used_pa: u64,
}

/// What a virtio device driver needs from the bus it sits on.
pub trait Transport {
    /// The virtio DeviceID (2 = block, ...).
    fn device_id(&self) -> u32;
    /// The device status byte.
    fn status(&self) -> u32;
    /// Write the status byte; 0 resets the device.
    fn set_status(&mut self, status: u32);
    /// The device's 64 offered feature bits.
    fn device_features(&mut self) -> u64;
    /// Write the 64 feature bits the driver accepts.
    fn set_driver_features(&mut self, features: u64);
    /// Largest size the device supports for `queue`; 0 means the queue is unavailable.
    fn queue_max(&mut self, queue: u16) -> u16;
    /// Program and enable `queue` as `q`: its size ([`VirtQueue::size`]) and the
    /// three addresses of its areas ([`VirtQueue::addrs`]).
    ///
    /// Taking the queue rather than a size and three numbers is what keeps this
    /// safe to call: the addresses derive from the `QueueMem` the queue was built
    /// over, which lies inside the driver's DMA run, so the rings themselves cannot
    /// be placed outside it. Where the device goes from there is decided by the
    /// descriptor table, which only the queue can write: `QueueMem` is disjoint
    /// from every buffer handle a driver can hold (see `dma.rs`).
    fn queue_enable(&mut self, queue: u16, q: &VirtQueue);
    /// Tell the device `queue` has new available buffers.
    ///
    /// An implementation orders all prior queue stores before the notification:
    /// the store that published `avail.idx` must be visible to the device by the
    /// time it is told to look, whatever the caller did last.
    fn notify(&mut self, queue: u16);
    /// The pending interrupt reasons.
    fn interrupt_status(&self) -> u32;
    /// Acknowledge the interrupt reasons in `bits`.
    fn interrupt_ack(&mut self, bits: u32);
    /// The configuration-space generation counter.
    fn config_generation(&self) -> u32;
    /// One raw (not generation-checked) read of device config at `offset`.
    ///
    /// Restriction: the MMIO implementation performs aligned 32-bit accesses, which
    /// virtio permits only for 32- and 64-bit config fields. An 8-bit field goes
    /// through [`Self::config_read_u8_raw`] instead (slice 6.8, spec K4); there is
    /// still no 16-bit access, because no driver has a 16-bit field to touch.
    fn config_read_raw(&self, offset: usize, buf: &mut [u8]);
    /// One raw (not generation-checked) **byte-wide** read of the 8-bit config
    /// field at `offset`. It accesses that byte and no neighbour; an offset
    /// outside the device's configuration space reads as 0.
    fn config_read_u8_raw(&self, offset: usize) -> u8;
    /// One **byte-wide** write of `val` to the 8-bit config field at `offset`. It
    /// accesses that byte and no neighbour; an offset outside the device's
    /// configuration space writes nothing.
    fn config_write_u8_raw(&mut self, offset: usize, val: u8);
}

/// `wanted ∩ offered` plus `VERSION_1`; `None` when the device does not offer `VERSION_1`.
pub const fn accept_features(offered: u64, wanted: u64) -> Option<u64> {
    if offered & VIRTIO_F_VERSION_1 == 0 {
        return None;
    }
    Some((wanted & offered) | VIRTIO_F_VERSION_1)
}

/// Why [`negotiate`] failed. After `NoVersion1` or `FeaturesRejected` the device
/// has been left with `FAILED` set; after `ResetIncomplete` nothing was written
/// past the reset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NegotiateError {
    /// The device does not offer `VIRTIO_F_VERSION_1`.
    NoVersion1 {
        /// The feature word the device offered.
        offered: u64,
    },
    /// The device cleared `FEATURES_OK` on read-back.
    FeaturesRejected {
        /// The status read back.
        status: u32,
    },
    /// Status did not read 0 right after the reset write.
    ResetIncomplete {
        /// The status read back.
        status: u32,
    },
}

/// Reset, `ACKNOWLEDGE`, `DRIVER`, feature exchange, `FEATURES_OK`, read-back.
/// Returns the accepted feature word. A feature failure sets `FAILED` and returns
/// the reason; a device whose status does not read 0 after the reset write is
/// left as it is (`ResetIncomplete`, nothing written after the reset).
/// `DRIVER_OK` is separate ([`driver_ok`]), after the queues exist.
pub fn negotiate<T: Transport>(t: &mut T, wanted: u64) -> Result<u64, NegotiateError> {
    t.set_status(0);
    // No wait-for-zero loop: the spec's wait is needed for the PCI transport, not
    // for MMIO, where reset completes inside the Status write; and this module may
    // not poll. One non-looping read-back catches a device that did not reset.
    let after_reset = t.status();
    if after_reset != 0 {
        return Err(NegotiateError::ResetIncomplete {
            status: after_reset,
        });
    }
    t.set_status(STATUS_ACKNOWLEDGE);
    t.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
    let offered = t.device_features();
    let Some(accepted) = accept_features(offered, wanted) else {
        t.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FAILED);
        return Err(NegotiateError::NoVersion1 { offered });
    };
    t.set_driver_features(accepted);
    let with_ok = STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK;
    t.set_status(with_ok);
    let status = t.status();
    if status & STATUS_FEATURES_OK == 0 {
        // FAILED goes without FEATURES_OK: a device re-validates features on any write
        // that sets it and drops the whole write when validation fails.
        t.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FAILED);
        return Err(NegotiateError::FeaturesRejected { status });
    }
    Ok(accepted)
}

/// Set `DRIVER_OK`; `Err(status)` without writing if the device already shows
/// `FAILED` or `NEEDS_RESET`, and if the read-back shows `FAILED` or
/// `NEEDS_RESET`, or lacks `DRIVER_OK`.
pub fn driver_ok<T: Transport>(t: &mut T) -> Result<(), u32> {
    let before = t.status();
    if before & (STATUS_FAILED | STATUS_NEEDS_RESET) != 0 {
        // Never echo a device-owned bit back in a write.
        return Err(before);
    }
    t.set_status(before | STATUS_DRIVER_OK);
    let status = t.status();
    if status & (STATUS_FAILED | STATUS_NEEDS_RESET) != 0 || status & STATUS_DRIVER_OK == 0 {
        return Err(status);
    }
    Ok(())
}

/// Give up on a device after a successful [`negotiate`]: write `FAILED` on top of
/// the status read back, without echoing the device-owned `NEEDS_RESET` and
/// without resetting. Re-writing bits the device still shows re-asserts nothing
/// it cleared, and `FEATURES_OK` already holds, so the write triggers no
/// re-validation.
pub fn fail<T: Transport>(t: &mut T) {
    let status = t.status();
    t.set_status((status & !STATUS_NEEDS_RESET) | STATUS_FAILED);
}

/// Generation-stable read of device config: re-read while `ConfigGeneration`
/// changed across the read, at most [`CONFIG_READ_RETRIES`] attempts. `true`
/// when a generation-stable read was obtained; `false` when it gave up, with the
/// last read left in `buf` (a config space that never settles must not hang).
pub fn config_read<T: Transport>(t: &T, offset: usize, buf: &mut [u8]) -> bool {
    for _ in 0..CONFIG_READ_RETRIES {
        let before = t.config_generation();
        t.config_read_raw(offset, buf);
        if t.config_generation() == before {
            return true;
        }
    }
    false
}

/// Generation-stable read of the 8-bit config field at `offset`, by a byte-wide
/// access: [`config_read`]'s loop and bound. `None` when the generation never
/// held still across the read.
pub fn config_read_u8<T: Transport>(t: &T, offset: usize) -> Option<u8> {
    for _ in 0..CONFIG_READ_RETRIES {
        let before = t.config_generation();
        let val = t.config_read_u8_raw(offset);
        if t.config_generation() == before {
            return Some(val);
        }
    }
    None
}

/// Write `val` to the 8-bit config field at `offset`, by a byte-wide access.
///
/// There is no generation check and no retry: the generation guards what the
/// *device* changes under a read, and a lone write reads nothing. A write whose
/// effect is then read back (a selector) belongs in
/// [`config_write_then_read_u8`], which checks the two together.
pub fn config_write_u8<T: Transport>(t: &mut T, offset: usize, val: u8) {
    t.config_write_u8_raw(offset, val);
}

/// Write some 8-bit config fields, then read some, as one generation-checked
/// operation — what a config space with selector fields needs (virtio-input's
/// `select` and `subsel`, then `size` and the payload they chose).
///
/// One attempt writes every `(offset, value)` of `writes` in order, samples
/// `ConfigGeneration`, fills each `(offset, buffer)` of `reads` in order with the
/// consecutive bytes from its offset, and samples the generation again. If the
/// two samples differ the **whole** attempt is repeated, writes included, at most
/// [`CONFIG_READ_RETRIES`] times. `true` when an attempt's reads were
/// generation-stable; `false` when it gave up, with the last attempt's bytes left
/// in the buffers (they are not to be believed).
///
/// The first sample is taken *after* the writes on purpose: a device may count
/// the driver's own selector write as a configuration change, and a sample taken
/// before the writes would then never match. QEMU's virtio-input does so once it
/// is live — measured on QEMU 11.0.3 (slice 6.8): one selector write after
/// `DRIVER_OK` moved `ConfigGeneration` 0 → 1 and raised the line, and the same
/// writes before `DRIVER_OK` moved nothing. What the check has to cover is the
/// reads — that they all saw one configuration, the one the writes selected —
/// and every write precedes every read in every attempt.
///
/// Every access is byte-wide. A byte whose offset overflows `usize` reads as 0
/// without touching the transport.
pub fn config_write_then_read_u8<T: Transport>(
    t: &mut T,
    writes: &[(usize, u8)],
    reads: &mut [(usize, &mut [u8])],
) -> bool {
    for _ in 0..CONFIG_READ_RETRIES {
        for &(offset, val) in writes {
            t.config_write_u8_raw(offset, val);
        }
        let before = t.config_generation();
        for (offset, buf) in reads.iter_mut() {
            for (i, byte) in buf.iter_mut().enumerate() {
                *byte = match offset.checked_add(i) {
                    Some(pos) => t.config_read_u8_raw(pos),
                    None => 0,
                };
            }
        }
        if t.config_generation() == before {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct MockTransport {
        offered: u64,
        reject_features: bool,
        rejected: bool,
        reset_sticks: bool,
        drop_driver_ok: bool,
        status: u32,
        status_writes: Vec<u32>,
        feature_writes: Vec<u64>,
        generations: RefCell<Vec<u32>>,
        last_gen: Cell<u32>,
        raw_reads: Cell<usize>,
        /// Every `queue_enable`: `(queue, size, addrs)`.
        enabled: Vec<(u16, u16, QueueAddrs)>,
        /// The device configuration space, one byte per offset.
        cfg: [u8; MOCK_CFG_LEN],
        /// Every byte-wide config access and every generation read, in order.
        ops: RefCell<Vec<Op>>,
        /// Like virtio-input: bytes from offset 2 up read as stored only while
        /// bytes 0 and 1 hold this `(select, subsel)`; otherwise they read 0.
        selector: Option<(u8, u8)>,
        /// Every config write bumps the generation — QEMU's virtio-input after
        /// `DRIVER_OK` (measured on 11.0.3, slice 6.8; before `DRIVER_OK` its
        /// generation does not move).
        bump_on_write: bool,
    }

    /// Bytes of configuration space the mock device has.
    const MOCK_CFG_LEN: usize = 16;

    /// One byte-wide config access, or one read of the generation counter.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Op {
        Write(usize, u8),
        Read(usize),
        Generation,
    }

    impl MockTransport {
        fn new(offered: u64) -> Self {
            Self {
                offered,
                reject_features: false,
                rejected: false,
                reset_sticks: false,
                drop_driver_ok: false,
                status: 0,
                status_writes: Vec::new(),
                feature_writes: Vec::new(),
                generations: RefCell::new(Vec::new()),
                last_gen: Cell::new(0),
                raw_reads: Cell::new(0),
                enabled: Vec::new(),
                cfg: [0; MOCK_CFG_LEN],
                ops: RefCell::new(Vec::new()),
                selector: None,
                bump_on_write: false,
            }
        }

        /// A device whose config bytes are `0xA0 + offset`, so every byte differs
        /// from its neighbours.
        fn with_patterned_config() -> Self {
            let mut t = Self::new(0);
            for (i, b) in t.cfg.iter_mut().enumerate() {
                *b = 0xA0 + i as u8;
            }
            t
        }

        /// A virtio-input-shaped device: `size` at 2 and a payload from 8, served
        /// only while `select`/`subsel` (bytes 0 and 1) hold `(sel, subsel)`.
        fn input_like(sel: u8, subsel: u8, payload: &[u8]) -> Self {
            let mut t = Self::new(0);
            t.selector = Some((sel, subsel));
            t.cfg[2] = payload.len() as u8;
            t.cfg[8..8 + payload.len()].copy_from_slice(payload);
            t
        }

        fn writes(&self) -> Vec<(usize, u8)> {
            let ops = self.ops.borrow();
            ops.iter()
                .filter_map(|op| match *op {
                    Op::Write(off, val) => Some((off, val)),
                    _ => None,
                })
                .collect()
        }

        fn reads(&self) -> usize {
            let ops = self.ops.borrow();
            ops.iter().filter(|op| matches!(op, Op::Read(_))).count()
        }
    }

    impl Transport for MockTransport {
        fn device_id(&self) -> u32 {
            2
        }
        fn status(&self) -> u32 {
            self.status
        }
        fn set_status(&mut self, status: u32) {
            self.status_writes.push(status);
            if status == 0 && self.reset_sticks {
                return;
            }
            if self.reject_features && status & STATUS_FEATURES_OK != 0 {
                // Like QEMU: the first FEATURES_OK write fails validation and the bit
                // reads back clear; any later write carrying FEATURES_OK is dropped whole.
                if !self.rejected {
                    self.rejected = true;
                    self.status = status & !STATUS_FEATURES_OK;
                }
                return;
            }
            if self.drop_driver_ok && status & STATUS_DRIVER_OK != 0 {
                return;
            }
            self.status = status;
        }
        fn device_features(&mut self) -> u64 {
            self.offered
        }
        fn set_driver_features(&mut self, features: u64) {
            self.feature_writes.push(features);
        }
        fn queue_max(&mut self, _queue: u16) -> u16 {
            8
        }
        fn queue_enable(&mut self, queue: u16, q: &VirtQueue) {
            self.enabled.push((queue, q.size(), q.addrs()));
        }
        fn notify(&mut self, _queue: u16) {}
        fn interrupt_status(&self) -> u32 {
            0
        }
        fn interrupt_ack(&mut self, _bits: u32) {}
        fn config_generation(&self) -> u32 {
            self.ops.borrow_mut().push(Op::Generation);
            let mut g = self.generations.borrow_mut();
            if g.is_empty() {
                // Script exhausted: keep answering the last value served.
                return self.last_gen.get();
            }
            let v = g.remove(0);
            self.last_gen.set(v);
            v
        }
        fn config_read_raw(&self, _offset: usize, buf: &mut [u8]) {
            self.raw_reads.set(self.raw_reads.get() + 1);
            buf.fill(0xAB);
        }
        fn config_read_u8_raw(&self, offset: usize) -> u8 {
            self.ops.borrow_mut().push(Op::Read(offset));
            // Outside the device's config space: reads as 0, like the transport.
            let Some(&stored) = self.cfg.get(offset) else {
                return 0;
            };
            match self.selector {
                Some((sel, subsel))
                    if offset >= 2 && (self.cfg[0], self.cfg[1]) != (sel, subsel) =>
                {
                    0
                }
                _ => stored,
            }
        }
        fn config_write_u8_raw(&mut self, offset: usize, val: u8) {
            self.ops.borrow_mut().push(Op::Write(offset, val));
            // A write outside the config space is dropped, not stored somewhere else.
            let Some(byte) = self.cfg.get_mut(offset) else {
                return;
            };
            *byte = val;
            if self.bump_on_write {
                self.last_gen.set(self.last_gen.get().wrapping_add(1));
            }
        }
    }

    #[test]
    fn accept_features_requires_version_1() {
        assert_eq!(accept_features(0xFF, 0), None);
    }

    #[test]
    fn accept_features_is_the_intersection_plus_version_1() {
        assert_eq!(
            accept_features(VIRTIO_F_VERSION_1 | 0b1010, 0b0110),
            Some(VIRTIO_F_VERSION_1 | 0b0010)
        );
    }

    #[test]
    fn negotiate_writes_the_spec_sequence() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1 | 0b1010);
        let got = negotiate(&mut t, 0b0110);
        assert_eq!(got, Ok(VIRTIO_F_VERSION_1 | 0b0010));
        assert_eq!(t.status_writes, [0, 1, 3, 11]);
        assert_eq!(t.feature_writes, [VIRTIO_F_VERSION_1 | 0b0010]);
    }

    #[test]
    fn negotiate_without_version_1_sets_failed() {
        let mut t = MockTransport::new(0xFF);
        assert_eq!(
            negotiate(&mut t, 0),
            Err(NegotiateError::NoVersion1 { offered: 0xFF })
        );
        assert_ne!(t.status_writes.last().unwrap() & STATUS_FAILED, 0);
        assert!(t.feature_writes.is_empty());
    }

    #[test]
    fn negotiate_fails_when_the_device_clears_features_ok() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        t.reject_features = true;
        let got = negotiate(&mut t, 0);
        assert!(matches!(got, Err(NegotiateError::FeaturesRejected { .. })));
        // The device state, not just the write log: FAILED must have landed.
        assert_ne!(t.status & STATUS_FAILED, 0);
        assert_eq!(t.status & STATUS_FEATURES_OK, 0);
    }

    #[test]
    fn driver_ok_sets_the_bit_and_succeeds() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        negotiate(&mut t, 0).unwrap();
        assert_eq!(driver_ok(&mut t), Ok(()));
        assert_eq!(t.status & STATUS_DRIVER_OK, STATUS_DRIVER_OK);
    }

    #[test]
    fn driver_ok_reports_needs_reset() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        negotiate(&mut t, 0).unwrap();
        t.status |= STATUS_NEEDS_RESET;
        let got = driver_ok(&mut t);
        assert!(matches!(got, Err(s) if s & STATUS_NEEDS_RESET != 0));
    }

    #[test]
    fn negotiate_fails_cleanly_when_reset_does_not_clear_status() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        t.status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
        t.reset_sticks = true;
        let got = negotiate(&mut t, 0);
        assert_eq!(got, Err(NegotiateError::ResetIncomplete { status: 3 }));
        assert_eq!(t.status_writes, [0]);
    }

    #[test]
    fn driver_ok_refuses_a_failed_device_without_writing() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        t.status = STATUS_ACKNOWLEDGE | STATUS_FAILED;
        assert_eq!(driver_ok(&mut t), Err(STATUS_ACKNOWLEDGE | STATUS_FAILED));
        assert!(t.status_writes.is_empty());
    }

    #[test]
    fn driver_ok_refuses_needs_reset_without_echoing_it() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        t.status = STATUS_NEEDS_RESET;
        assert_eq!(driver_ok(&mut t), Err(STATUS_NEEDS_RESET));
        assert!(t.status_writes.is_empty());
    }

    #[test]
    fn driver_ok_fails_when_the_bit_is_missing_on_read_back() {
        // A device that ignores the DRIVER_OK write.
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        t.status = STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK;
        t.drop_driver_ok = true;
        let got = driver_ok(&mut t);
        assert_eq!(
            got,
            Err(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK)
        );
    }

    #[test]
    fn fail_sets_failed_on_top_of_the_status_read_back() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        negotiate(&mut t, 0).unwrap();
        let before = t.status;
        fail(&mut t);
        assert_eq!(t.status_writes.last(), Some(&(before | STATUS_FAILED)));
        // The device state: FAILED landed and FEATURES_OK was not dropped.
        assert_ne!(t.status & STATUS_FAILED, 0);
        assert_ne!(t.status & STATUS_FEATURES_OK, 0);
    }

    #[test]
    fn fail_never_echoes_needs_reset() {
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        negotiate(&mut t, 0).unwrap();
        let before = t.status;
        t.status |= STATUS_NEEDS_RESET;
        fail(&mut t);
        assert_eq!(t.status_writes.last(), Some(&(before | STATUS_FAILED)));
    }

    #[test]
    fn queue_enable_is_handed_the_queues_own_size_and_addresses() {
        use crate::dma::testmem::HostDma;
        use crate::queue::queue_layout;

        let host = HostDma::new(0x4800_0000);
        let layout = queue_layout(4).unwrap();
        let q = VirtQueue::new(host.queue_mem(4096, 4096), layout).unwrap();
        let mut t = MockTransport::new(VIRTIO_F_VERSION_1);
        t.queue_enable(0, &q);
        assert_eq!(
            t.enabled,
            [(
                0,
                4,
                QueueAddrs {
                    desc_pa: 0x4800_1000,
                    avail_pa: 0x4800_1040,
                    used_pa: 0x4800_1050,
                }
            )]
        );
    }

    #[test]
    fn config_read_retries_until_the_generation_is_stable() {
        let t = MockTransport::new(0);
        *t.generations.borrow_mut() = vec![1, 2, 2, 2];
        let mut buf = [0u8; 4];
        assert!(config_read(&t, 0, &mut buf));
        assert_eq!(t.raw_reads.get(), 2);
        assert_eq!(buf, [0xAB; 4]);
    }

    #[test]
    fn config_read_gives_up_after_the_retry_bound() {
        let t = MockTransport::new(0);
        *t.generations.borrow_mut() = (1..=100).collect();
        let mut buf = [0u8; 4];
        assert!(!config_read(&t, 0, &mut buf));
        assert_eq!(t.raw_reads.get(), CONFIG_READ_RETRIES);
        assert_eq!(buf, [0xAB; 4]);
    }

    #[test]
    fn a_byte_write_touches_only_its_byte() {
        let mut t = MockTransport::with_patterned_config();
        let before = t.cfg;
        config_write_u8(&mut t, 5, 0x11);
        let mut want = before;
        want[5] = 0x11;
        assert_eq!(t.cfg, want);
        assert_eq!(t.ops.borrow().as_slice(), [Op::Write(5, 0x11)]);
    }

    #[test]
    fn a_byte_read_returns_only_its_byte() {
        let t = MockTransport::with_patterned_config();
        for off in 0..MOCK_CFG_LEN {
            assert_eq!(config_read_u8(&t, off), Some(0xA0 + off as u8));
        }
        // One byte-wide access per call, at that offset and no other.
        let t = MockTransport::with_patterned_config();
        assert_eq!(config_read_u8(&t, 7), Some(0xA7));
        assert_eq!(
            t.ops.borrow().as_slice(),
            [Op::Generation, Op::Read(7), Op::Generation]
        );
    }

    #[test]
    fn config_read_u8_retries_until_the_generation_is_stable() {
        let t = MockTransport::with_patterned_config();
        *t.generations.borrow_mut() = vec![1, 2, 2, 2];
        assert_eq!(config_read_u8(&t, 3), Some(0xA3));
        assert_eq!(t.reads(), 2);
    }

    #[test]
    fn config_read_u8_gives_up_after_the_retry_bound() {
        let t = MockTransport::with_patterned_config();
        *t.generations.borrow_mut() = (1..=100).collect();
        assert_eq!(config_read_u8(&t, 3), None);
        assert_eq!(t.reads(), CONFIG_READ_RETRIES);
    }

    #[test]
    fn byte_access_outside_the_config_space_reads_zero_and_writes_nothing() {
        let mut t = MockTransport::with_patterned_config();
        let before = t.cfg;
        assert_eq!(config_read_u8(&t, MOCK_CFG_LEN), Some(0));
        assert_eq!(config_read_u8(&t, usize::MAX), Some(0));
        config_write_u8(&mut t, MOCK_CFG_LEN, 0x11);
        config_write_u8(&mut t, usize::MAX, 0x11);
        assert_eq!(t.cfg, before);
    }

    #[test]
    fn select_then_read_orders_every_write_before_every_read() {
        let mut t = MockTransport::input_like(0x11, 0x01, &[0xDE, 0xAD, 0xBE]);
        let mut size = [0xFFu8; 1];
        let mut payload = [0xFFu8; 4];
        assert!(config_write_then_read_u8(
            &mut t,
            &[(0, 0x11), (1, 0x01)],
            &mut [(2, &mut size), (8, &mut payload)],
        ));
        // The device served them only because the selectors were already in place.
        assert_eq!(size, [3]);
        assert_eq!(payload, [0xDE, 0xAD, 0xBE, 0]);
        assert_eq!(
            t.ops.borrow().as_slice(),
            [
                Op::Write(0, 0x11),
                Op::Write(1, 0x01),
                Op::Generation,
                Op::Read(2),
                Op::Read(8),
                Op::Read(9),
                Op::Read(10),
                Op::Read(11),
                Op::Generation,
            ]
        );
    }

    #[test]
    fn select_then_read_of_another_selector_reads_an_empty_answer() {
        // The mock refuses what was not selected: `size` is 0, not a stale 3.
        let mut t = MockTransport::input_like(0x11, 0x01, &[0xDE, 0xAD, 0xBE]);
        let mut size = [0xFFu8; 1];
        let mut payload = [0xFFu8; 3];
        assert!(config_write_then_read_u8(
            &mut t,
            &[(0, 0x11), (1, 0x02)],
            &mut [(2, &mut size), (8, &mut payload)],
        ));
        assert_eq!(size, [0]);
        assert_eq!(payload, [0; 3]);
    }

    #[test]
    fn a_generation_change_mid_sequence_retries_the_whole_sequence() {
        let mut t = MockTransport::input_like(0x11, 0x01, &[0xDE]);
        // First attempt: 1 before the reads, 2 after. Second attempt: stable.
        *t.generations.borrow_mut() = vec![1, 2, 2, 2];
        let mut size = [0u8; 1];
        let mut payload = [0u8; 1];
        assert!(config_write_then_read_u8(
            &mut t,
            &[(0, 0x11), (1, 0x01)],
            &mut [(2, &mut size), (8, &mut payload)],
        ));
        assert_eq!((size, payload), ([1], [0xDE]));
        // The selectors were written again, not just the reads repeated.
        assert_eq!(t.writes(), [(0, 0x11), (1, 0x01), (0, 0x11), (1, 0x01)]);
        assert_eq!(t.reads(), 4);
        // And in each attempt the writes came first.
        let ops = t.ops.borrow();
        assert_eq!(
            ops[..6],
            [
                Op::Write(0, 0x11),
                Op::Write(1, 0x01),
                Op::Generation,
                Op::Read(2),
                Op::Read(8),
                Op::Generation,
            ]
        );
        assert_eq!(ops[..6], ops[6..]);
    }

    #[test]
    fn select_then_read_reports_failure_when_the_retries_run_out() {
        let mut t = MockTransport::input_like(0x11, 0x01, &[0xDE]);
        *t.generations.borrow_mut() = (1..=100).collect();
        let mut size = [0u8; 1];
        assert!(!config_write_then_read_u8(
            &mut t,
            &[(0, 0x11), (1, 0x01)],
            &mut [(2, &mut size)],
        ));
        assert_eq!(t.writes().len(), 2 * CONFIG_READ_RETRIES);
        assert_eq!(t.reads(), CONFIG_READ_RETRIES);
    }

    #[test]
    fn a_device_that_bumps_the_generation_on_every_write_still_reads_stably() {
        // QEMU's virtio-input raises a config change for each `select`/`subsel`
        // write; a generation sampled before the writes would never match.
        let mut t = MockTransport::input_like(0x11, 0x01, &[0xDE]);
        t.bump_on_write = true;
        let mut size = [0u8; 1];
        assert!(config_write_then_read_u8(
            &mut t,
            &[(0, 0x11), (1, 0x01)],
            &mut [(2, &mut size)],
        ));
        assert_eq!(size, [1]);
        assert_eq!(t.writes().len(), 2);
    }

    #[test]
    fn a_read_range_that_overflows_reads_zero_without_wrapping() {
        let mut t = MockTransport::with_patterned_config();
        let mut buf = [0xFFu8; 3];
        assert!(config_write_then_read_u8(
            &mut t,
            &[],
            &mut [(usize::MAX - 1, &mut buf)],
        ));
        // The third byte's offset overflows: it must not wrap round to offset 0.
        assert_eq!(buf, [0; 3]);
        assert_eq!(t.reads(), 2);
    }
}

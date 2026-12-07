// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The first three bring-up steps every virtio driver shares: take the device
//! the kernel assigned (slice 6.9's fix round, which moved them here from four
//! nearly identical copies).
//!
//! [`adopt`] does, in this order, and stops at the first that fails:
//!
//! 1. `SYS_GETINFO(GET_VIRTIO_MMIO)` — the register window, the INTID, the
//!    transport slot and, since slice 6.10 (G4), how the registers are reached
//!    ([`window_verdict`]): a mapped page at a VA (`Access::Mmio`), or the
//!    kernel's `SYS_DEVIO` (`Access::Devio`, VA 0). `ENOENT` is the no-device
//!    path: the kernel's probe gave this driver nothing.
//! 2. `SYS_GETINFO(GET_DMA)` — the DMA run, adopted as a [`DmaRegion`], and the
//!    proof that its VA and PA name the same memory: the kernel's stamp in the
//!    run's first eight bytes ([`cookie_ok`]).
//! 3. The transport the reply named — [`MmioTransport::new`] or
//!    [`DevioTransport`]'s constructor, each checking magic and version 2 —
//!    handed over as an [`AnyTransport`], and the `DeviceID` the caller names.
//!    Drivers stay generic over [`Transport`]: none names which transport it
//!    got.
//!
//! A failure prints the step's one `[diag]` verdict line and returns `None`; the
//! caller prints nothing more for it and abandons the rest of its bring-up. The
//! lines are [`AdoptFail`]'s `Display`, which is the pure half and is
//! host-tested; the system calls and register reads are proved by the boot.
//!
//! The two adoptions are the crate's third home for `unsafe`, after `mmio.rs` and
//! `dma.rs`: [`DmaRegion::new`] and [`MmioTransport::new`] are each called once
//! here, so no driver needs an `unsafe` block for them. That makes [`adopt`] a
//! safe function only because it runs **once per process**: a second call
//! (which no driver makes) is refused with `virtio FAIL step=adopt again` before
//! any system call, so no two regions or transports ever cover the same memory.
//! A devio transport needs no `unsafe` (nothing is mapped), and a VA is
//! dereferenced only when the reply said MMIO and the VA passed
//! [`window_verdict`] — never the devio reply's 0.

use crate::devio::DevioTransport;
use crate::dma::{DmaRegion, DmaRun, cookie_ok};
use crate::mmio::{MmioError, MmioTransport};
use crate::queue::VirtQueue;
use crate::transport::Transport;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    GET_DMA, GET_VIRTIO_MMIO, GETINFO_DMA_LEN_OFF, GETINFO_DMA_PA_OFF, GETINFO_DMA_VA_OFF,
    GETINFO_VIRTIO_ACCESS_OFF, GETINFO_VIRTIO_INTID_OFF, GETINFO_VIRTIO_SLOT_OFF,
    GETINFO_VIRTIO_VA_OFF,
};
use minixrs_kernel_shared::error::{ENOENT, OK};
use minixrs_kernel_shared::virtio::Access;
use minixrs_server_rt::{diag_fmt, rd_i32, rd_u64, sys_getinfo};

/// The transport [`adopt`] built: whichever the kernel's `GET_VIRTIO_MMIO`
/// reply named (slice 6.10, G4). It implements [`Transport`] by delegating
/// every method to the one inside, so a driver written against the trait runs
/// on either without naming one.
pub enum AnyTransport {
    /// The slot is mapped in this process (`Access::Mmio`).
    Mmio(MmioTransport),
    /// The slot is reached through `SYS_DEVIO` (`Access::Devio`).
    Devio(DevioTransport),
}

/// Call `$call` on whichever transport `$self` holds.
macro_rules! delegate {
    ($self:ident, $t:ident => $call:expr) => {
        match $self {
            AnyTransport::Mmio($t) => $call,
            AnyTransport::Devio($t) => $call,
        }
    };
}

impl Transport for AnyTransport {
    fn device_id(&self) -> u32 {
        delegate!(self, t => t.device_id())
    }
    fn status(&self) -> u32 {
        delegate!(self, t => t.status())
    }
    fn set_status(&mut self, status: u32) {
        delegate!(self, t => t.set_status(status))
    }
    fn device_features(&mut self) -> u64 {
        delegate!(self, t => t.device_features())
    }
    fn set_driver_features(&mut self, features: u64) {
        delegate!(self, t => t.set_driver_features(features))
    }
    fn queue_max(&mut self, queue: u16) -> u16 {
        delegate!(self, t => t.queue_max(queue))
    }
    fn queue_enable(&mut self, queue: u16, q: &VirtQueue) {
        delegate!(self, t => t.queue_enable(queue, q))
    }
    fn notify(&mut self, queue: u16) {
        delegate!(self, t => t.notify(queue))
    }
    fn interrupt_status(&self) -> u32 {
        delegate!(self, t => t.interrupt_status())
    }
    fn interrupt_ack(&mut self, bits: u32) {
        delegate!(self, t => t.interrupt_ack(bits))
    }
    fn config_generation(&self) -> u32 {
        delegate!(self, t => t.config_generation())
    }
    fn config_read_raw(&self, offset: usize, buf: &mut [u8]) {
        delegate!(self, t => t.config_read_raw(offset, buf))
    }
    fn config_read_u8_raw(&self, offset: usize) -> u8 {
        delegate!(self, t => t.config_read_u8_raw(offset))
    }
    fn config_write_u8_raw(&mut self, offset: usize, val: u8) {
        delegate!(self, t => t.config_write_u8_raw(offset, val))
    }
}

/// What [`adopt`] hands a driver: everything the kernel assigned it, checked.
pub struct Adopted {
    /// The device's registers, mapped or through the kernel; its magic,
    /// version and `DeviceID` are checked, and nothing has been written to it.
    pub transport: AnyTransport,
    /// The whole DMA run. Only [`DmaRegion::peek`] has touched it, so the
    /// kernel's stamp is still in its first eight bytes: clearing it would take
    /// a writable handle on what becomes the first queue's page
    /// ([`DmaRegion::split_queue`] always takes the front), and
    /// `VirtQueue::new` zeroes the queue's bytes, these among them.
    pub region: DmaRegion,
    /// The run as the kernel reported it, for the driver's own failure lines.
    pub run: DmaRun,
    /// The device's interrupt, for `IrqLine::new`.
    pub intid: u32,
    /// The transport slot, for the driver's `virtio ok` line.
    pub slot: u32,
}

/// Why [`adopt`] refused, one variant per verdict line. Its `Display` is the
/// line, exactly as the drivers printed it before the steps moved here; it is
/// never formatted with a width, so it writes rather than pads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AdoptFail {
    /// `GET_VIRTIO_MMIO` answered `ENOENT`: no device was assigned.
    NoDevice,
    /// `GET_VIRTIO_MMIO` answered another error.
    GetInfo { rc: i32 },
    /// `GET_VIRTIO_MMIO`'s `access` is no `Access` this runtime knows.
    Access { access: u32 },
    /// `GET_VIRTIO_MMIO` said MMIO with a VA no slot mapping can have.
    Va { va: u64 },
    /// `GET_DMA` answered an error.
    Dma { rc: i32 },
    /// The reported run cannot hold the 8-aligned stamp, or
    /// [`DmaRegion::new`] refused it.
    DmaRun { va: u64, len: u64 },
    /// The run's first eight bytes are not the kernel's stamp for its PA.
    Cookie { word: u64, pa: u64 },
    /// The transport's constructor read a wrong magic.
    Magic { magic: u32 },
    /// The transport's constructor read a version other than 2.
    Version { version: u32 },
    /// The device is not the kind the driver serves.
    Id { id: u32 },
    /// [`adopt`] was called a second time in this process.
    Again,
}

impl fmt::Display for AdoptFail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NoDevice => f.write_str("no device"),
            Self::GetInfo { rc } => write!(f, "virtio FAIL step=getinfo rc={rc}"),
            Self::Access { access } => write!(f, "virtio FAIL step=getinfo access={access}"),
            Self::Va { va } => write!(f, "virtio FAIL step=getinfo va={va:#x}"),
            Self::Dma { rc } => write!(f, "virtio FAIL step=dma rc={rc}"),
            Self::DmaRun { va, len } => write!(f, "virtio FAIL step=dma va={va:#x} len={len}"),
            Self::Cookie { word, pa } => {
                write!(f, "virtio FAIL step=dma cookie={word:#x} pa={pa:#x}")
            }
            Self::Magic { magic } => write!(f, "virtio FAIL step=transport magic={magic:#x}"),
            Self::Version { version } => write!(
                f,
                "virtio FAIL step=transport version={version} need -global virtio-mmio.force-legacy=false"
            ),
            Self::Id { id } => write!(f, "virtio FAIL step=id id={id}"),
            Self::Again => f.write_str("virtio FAIL step=adopt again"),
        }
    }
}

impl From<MmioError> for AdoptFail {
    fn from(e: MmioError) -> Self {
        match e {
            MmioError::BadMagic(magic) => Self::Magic { magic },
            MmioError::LegacyVersion(version) => Self::Version { version },
        }
    }
}

/// Step 1's verdict on `GET_VIRTIO_MMIO`'s `rc`.
pub fn mmio_verdict(rc: i32) -> Result<(), AdoptFail> {
    match rc {
        OK => Ok(()),
        ENOENT => Err(AdoptFail::NoDevice),
        rc => Err(AdoptFail::GetInfo { rc }),
    }
}

/// How step 3 will reach the registers, decided from `GET_VIRTIO_MMIO`'s reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Window {
    /// Through this process's mapping at `va`.
    Mmio { va: u64 },
    /// Through `SYS_DEVIO`; the reply's VA is not looked at.
    Devio,
}

/// Step 1's verdict on `GET_VIRTIO_MMIO`'s `access` wire value and `va`.
///
/// An unknown `access` is refused (a kernel newer than this runtime, or a
/// garbled reply), and so is an MMIO answer whose VA cannot be a slot's
/// mapping: 0 (what a devio reply carries — dereferencing it is the fault 6.10
/// Task 1 saw) or not 0x200-aligned (a slot's window always is). A devio
/// answer's VA is ignored: nothing is dereferenced through it.
pub fn window_verdict(access: u32, va: u64) -> Result<Window, AdoptFail> {
    match Access::from_wire(access) {
        Some(Access::Mmio) if va != 0 && va.is_multiple_of(0x200) => Ok(Window::Mmio { va }),
        Some(Access::Mmio) => Err(AdoptFail::Va { va }),
        Some(Access::Devio) => Ok(Window::Devio),
        None => Err(AdoptFail::Access { access }),
    }
}

/// Step 2's verdict on `GET_DMA`'s `rc`.
pub fn dma_verdict(rc: i32) -> Result<(), AdoptFail> {
    if rc == OK {
        Ok(())
    } else {
        Err(AdoptFail::Dma { rc })
    }
}

/// Whether `run` can hold the stamp: it is the run's first eight bytes, and the
/// kernel writes it 8-aligned (slice 6.2's T7).
pub fn run_verdict(run: DmaRun) -> Result<(), AdoptFail> {
    if run.va.is_multiple_of(8) && run.len >= 8 {
        Ok(())
    } else {
        Err(AdoptFail::DmaRun {
            va: run.va,
            len: run.len,
        })
    }
}

/// Step 2's cookie verdict on the eight bytes `peek` read at offset 0 (`read`
/// is `peek`'s answer). The kernel writes the word in its native order, which
/// on aarch64 is little-endian.
pub fn cookie_verdict(run: DmaRun, read: bool, bytes: [u8; 8]) -> Result<(), AdoptFail> {
    let word = u64::from_le_bytes(bytes);
    if read && cookie_ok(word, run.pa) {
        Ok(())
    } else {
        Err(AdoptFail::Cookie { word, pa: run.pa })
    }
}

/// Step 3's verdict on the `DeviceID` the transport reads.
pub fn id_verdict(id: u32, expected: u32) -> Result<(), AdoptFail> {
    if id == expected {
        Ok(())
    } else {
        Err(AdoptFail::Id { id })
    }
}

/// The once-per-process latch [`adopt`] claims before anything else.
struct Once(AtomicBool);

impl Once {
    const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    /// `true` for the first call only.
    fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::Relaxed)
    }
}

static ADOPTED: Once = Once::new();

/// Run bring-up steps 1–3 for a driver that serves `DeviceID` `expected_id`.
///
/// `None`, after printing the failing step's line (see [`AdoptFail`]), if any
/// of them fails; the caller then prints nothing more and abandons bring-up.
/// Callable once per process: a second call is refused, see the module docs.
pub fn adopt(expected_id: u32) -> Option<Adopted> {
    match try_adopt(expected_id) {
        Ok(adopted) => Some(adopted),
        Err(fail) => {
            diag_fmt(format_args!("{fail}"));
            None
        }
    }
}

fn try_adopt(expected_id: u32) -> Result<Adopted, AdoptFail> {
    if !ADOPTED.claim() {
        return Err(AdoptFail::Again);
    }
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };

    // Step 1: where the registers are, and how they are reached.
    mmio_verdict(sys_getinfo(GET_VIRTIO_MMIO, &mut m))?;
    let window = window_verdict(
        rd_i32(&m, GETINFO_VIRTIO_ACCESS_OFF) as u32,
        rd_u64(&m, GETINFO_VIRTIO_VA_OFF),
    )?;
    let intid = rd_i32(&m, GETINFO_VIRTIO_INTID_OFF) as u32;
    let slot = rd_i32(&m, GETINFO_VIRTIO_SLOT_OFF) as u32;

    // Step 2: the DMA run, and the proof that its VA and PA are the same memory.
    dma_verdict(sys_getinfo(GET_DMA, &mut m))?;
    let run = DmaRun {
        va: rd_u64(&m, GETINFO_DMA_VA_OFF),
        pa: rd_u64(&m, GETINFO_DMA_PA_OFF),
        len: rd_u64(&m, GETINFO_DMA_LEN_OFF),
    };
    run_verdict(run)?;
    // SAFETY: `run` is the kernel's own `GET_DMA` report (`dma_verdict` passed
    // its `OK`): it mapped `run.len` bytes of RAM starting at `run.pa`
    // read-write at `run.va` in this address space alone, and never unmaps them
    // — a process holding a virtio assignment may not exit or exec (T7). No Rust
    // reference to that memory exists or is ever made: the driver reaches it
    // only through the `DmaRegion` built here and the `QueueMem`s and `DmaBuf`s
    // (and their prefixes) that come out of it. This is the only place the run
    // is adopted, and `ADOPTED` lets it run once per process.
    let region = unsafe { DmaRegion::new(run) }.ok_or(AdoptFail::DmaRun {
        va: run.va,
        len: run.len,
    })?;
    // A volatile byte copy that makes no buffer handle: these eight bytes are in
    // the page the driver's first `split_queue` takes for a queue, which no
    // `DmaBuf` may ever cover.
    let mut word = [0u8; 8];
    let read = region.peek(0, &mut word);
    cookie_verdict(run, read, word)?;

    // Step 3: the transport, and that it is the device the driver serves.
    let transport = match window {
        Window::Mmio { va } => {
            // SAFETY: the reply said `Access::Mmio`, so `va` is
            // `VIRTIO_MMIO_PAGE_VA` plus the slot's 0x200-aligned offset in its
            // page, which the kernel mapped Device-RW in this address space
            // alone (T5) and reported through `GET_VIRTIO_MMIO` — and
            // `window_verdict` refused the 0 a devio reply carries. The 0x200-byte
            // window lies inside that page, and nothing else touches it —
            // `ADOPTED` makes this the only transport built over it. `new`
            // re-checks the magic, which is the proof the VA is the device the
            // kernel probed.
            AnyTransport::Mmio(unsafe { MmioTransport::new(va) }?)
        }
        Window::Devio => AnyTransport::Devio(DevioTransport::new(slot)?),
    };
    id_verdict(transport.device_id(), expected_id)?;

    Ok(Adopted {
        transport,
        region,
        run,
        intid,
        slot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::error::EPERM;
    use minixrs_kernel_shared::uspace::DMA_COOKIE;

    /// The lines are the drivers' pre-6.9-fix-round strings, byte for byte: the
    /// boot-log checks and the phase file's refusal boots grep for them.
    #[test]
    fn every_verdict_prints_the_drivers_line() {
        let cases = [
            (AdoptFail::NoDevice, "no device"),
            (
                AdoptFail::GetInfo { rc: -1 },
                "virtio FAIL step=getinfo rc=-1",
            ),
            (
                AdoptFail::Access { access: 2 },
                "virtio FAIL step=getinfo access=2",
            ),
            (AdoptFail::Va { va: 0 }, "virtio FAIL step=getinfo va=0x0"),
            (AdoptFail::Dma { rc: -13 }, "virtio FAIL step=dma rc=-13"),
            (
                AdoptFail::DmaRun {
                    va: 0xc000_0004,
                    len: 4,
                },
                "virtio FAIL step=dma va=0xc0000004 len=4",
            ),
            (
                AdoptFail::Cookie {
                    word: 0x0,
                    pa: 0x4_4000_0000,
                },
                "virtio FAIL step=dma cookie=0x0 pa=0x440000000",
            ),
            (
                AdoptFail::Magic { magic: 0x7472_6977 },
                "virtio FAIL step=transport magic=0x74726977",
            ),
            (
                AdoptFail::Version { version: 1 },
                "virtio FAIL step=transport version=1 need -global virtio-mmio.force-legacy=false",
            ),
            (AdoptFail::Id { id: 0 }, "virtio FAIL step=id id=0"),
            (AdoptFail::Again, "virtio FAIL step=adopt again"),
        ];
        for (fail, line) in cases {
            assert_eq!(fail.to_string(), line);
        }
    }

    #[test]
    fn transport_refusals_map_to_their_lines() {
        assert_eq!(
            AdoptFail::from(MmioError::BadMagic(7)),
            AdoptFail::Magic { magic: 7 }
        );
        assert_eq!(
            AdoptFail::from(MmioError::LegacyVersion(1)),
            AdoptFail::Version { version: 1 }
        );
    }

    #[test]
    fn enoent_is_no_device_and_any_other_error_is_getinfo() {
        assert_eq!(mmio_verdict(OK), Ok(()));
        assert_eq!(mmio_verdict(ENOENT), Err(AdoptFail::NoDevice));
        assert_eq!(mmio_verdict(EPERM), Err(AdoptFail::GetInfo { rc: EPERM }));
    }

    /// The wire values are written out, not taken from `Access::to_wire`: the
    /// test pins the protocol, not the encoder.
    #[test]
    fn the_reply_access_picks_the_transport() {
        // MMIO: the slot's mapping, as the kernel reports it (page VA plus a
        // 0x200-aligned in-page offset).
        assert_eq!(
            window_verdict(0, 0x4000_1000),
            Ok(Window::Mmio { va: 0x4000_1000 })
        );
        assert_eq!(
            window_verdict(0, 0x4000_1200),
            Ok(Window::Mmio { va: 0x4000_1200 })
        );
        // Devio: VA 0, and the VA is not looked at even if a kernel sent one.
        assert_eq!(window_verdict(1, 0), Ok(Window::Devio));
        assert_eq!(window_verdict(1, 0x4000_1000), Ok(Window::Devio));
    }

    #[test]
    fn an_mmio_reply_without_a_slot_va_is_refused() {
        // The devio reply's 0, read as MMIO, must never be dereferenced.
        assert_eq!(window_verdict(0, 0), Err(AdoptFail::Va { va: 0 }));
        // Not a slot boundary.
        assert_eq!(
            window_verdict(0, 0x4000_1004),
            Err(AdoptFail::Va { va: 0x4000_1004 })
        );
        assert_eq!(
            window_verdict(0, 0x4000_1100),
            Err(AdoptFail::Va { va: 0x4000_1100 })
        );
    }

    #[test]
    fn an_unknown_access_is_refused_whatever_the_va() {
        for access in [2, 3, 0x100, u32::MAX] {
            for va in [0, 0x4000_1000] {
                assert_eq!(
                    window_verdict(access, va),
                    Err(AdoptFail::Access { access })
                );
            }
        }
    }

    #[test]
    fn a_dma_error_is_step_dma_even_enoent() {
        assert_eq!(dma_verdict(OK), Ok(()));
        assert_eq!(dma_verdict(EPERM), Err(AdoptFail::Dma { rc: EPERM }));
        assert_eq!(dma_verdict(ENOENT), Err(AdoptFail::Dma { rc: ENOENT }));
    }

    #[test]
    fn the_run_must_be_8_aligned_and_hold_eight_bytes() {
        let run = |va, len| DmaRun {
            va,
            pa: 0x4000,
            len,
        };
        assert_eq!(run_verdict(run(0x1000, 8)), Ok(()));
        assert_eq!(run_verdict(run(0x1000, 0x1_0000)), Ok(()));
        assert_eq!(
            run_verdict(run(0x1004, 0x1_0000)),
            Err(AdoptFail::DmaRun {
                va: 0x1004,
                len: 0x1_0000
            })
        );
        assert_eq!(
            run_verdict(run(0x1000, 7)),
            Err(AdoptFail::DmaRun { va: 0x1000, len: 7 })
        );
    }

    #[test]
    fn only_the_stamp_for_this_pa_passes_the_cookie_check() {
        let run = DmaRun {
            va: 0x1000,
            pa: 0x4_4000_0000,
            len: 0x1_0000,
        };
        let stamp = (run.pa ^ DMA_COOKIE).to_le_bytes();
        assert_eq!(cookie_verdict(run, true, stamp), Ok(()));
        // Another PA's stamp: the VA and the PA are not the same memory.
        let other = ((run.pa + 0x1000) ^ DMA_COOKIE).to_le_bytes();
        assert_eq!(
            cookie_verdict(run, true, other),
            Err(AdoptFail::Cookie {
                word: u64::from_le_bytes(other),
                pa: run.pa
            })
        );
        // The stamp read in the wrong byte order.
        let swapped = (run.pa ^ DMA_COOKIE).to_be_bytes();
        assert!(cookie_verdict(run, true, swapped).is_err());
        // A zeroed run (no stamp at all).
        assert_eq!(
            cookie_verdict(run, true, [0; 8]),
            Err(AdoptFail::Cookie {
                word: 0,
                pa: run.pa
            })
        );
        // A failed peek fails even if the bytes happen to match.
        assert!(cookie_verdict(run, false, stamp).is_err());
    }

    #[test]
    fn the_id_must_be_the_one_asked_for() {
        assert_eq!(id_verdict(1, 1), Ok(()));
        assert_eq!(id_verdict(0, 1), Err(AdoptFail::Id { id: 0 }));
        assert_eq!(id_verdict(2, 18), Err(AdoptFail::Id { id: 2 }));
    }

    #[test]
    fn the_latch_lets_exactly_one_claim_through() {
        let once = Once::new();
        assert!(once.claim());
        assert!(!once.claim());
        assert!(!once.claim());
    }
}

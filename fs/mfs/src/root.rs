// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Whether the root filesystem has a block driver to be mounted from (slice
//! 6.3, B2; one driver since pre-Phase-7 chunk 9).
//!
//! One driver can serve the root: `vblk` (virtio-blk, a disk). This module is
//! the whole of the decision to mount through it or to refuse — in the library
//! because no host test, Miri or coverage job sees `main.rs` (CI only lints it,
//! with the `server` feature, and boots it).
//!
//! **A DS entry for `vblk` is not a root.** The driver publishes as soon as the
//! kernel assigns it a device, before it has read a single sector, because
//! anything later would lose the race with this server's lookup. What says
//! whether the device carries a minix.rs root is the driver's *answer*: it
//! replies `ENXIO` to every BDEV request when it has none. So the server asks
//! once — a zero-length `BDEV_READ` of the root minor, which the shared BDEV
//! validation answers `0` on a live minor with no grant use and no device I/O —
//! and that SENDREC cannot be answered early, because the driver does not reach
//! its receive loop until its own root check has a verdict.
//!
//! **Only `0` selects the disk.** `ENXIO` is the designed refusal, but every
//! other reply is refused too, positive ones included: a driver that answers a
//! zero-length read with a byte count, or with an errno this server did not
//! expect, is not one to mount a filesystem through.
//!
//! **A refusal is a failure, not a fallback.** Until pre-Phase-7 chunk 9 a
//! second driver stood behind this one — `memory`, serving a ramdisk — and a
//! [`Refusal`] selected it. Nothing stands there now: the server prints one
//! `bdev.root FAIL` line saying which refusal it was (the reply verbatim, when
//! there was one), mounts nothing, and answers `ENODEV` — to every FS request
//! but `FS_READSUPER`, which retries the mount and answers `EIO`, so `EIO` is
//! what a client of VFS sees.

use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::OK;

/// DS name `virtio-blk` publishes under — its proc name.
pub const VBLK_NAME: &[u8] = b"vblk";

/// What the server learned about `vblk` before choosing.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum VblkProbe {
    /// DS has no `vblk` entry: the kernel assigned the driver no virtio-mmio
    /// device, so it published nothing. Seen only on the hand-run
    /// `MINIXRS_ROOT=nodisk` boot.
    Absent,
    /// DS resolved `vblk` to `ep`, and the driver answered the zero-length
    /// root read with `rc` (the reply `m_type`, or the trap's own errno if the
    /// SENDREC itself failed).
    Answered { ep: Endpoint, rc: i32 },
}

/// Why there is no root to mount — what the probe learned, kept apart so the
/// one line the server prints can say which it was.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// No `vblk` in DS at all: `bdev.root FAIL vblk=absent`.
    Absent,
    /// A `vblk` answered the probe with something other than `0`:
    /// `bdev.root FAIL vblk rc=<rc>`. `ENXIO` is a disk with no root on it
    /// (the hand-run `MINIXRS_ROOT=rootless` boot).
    Answered { rc: i32 },
}

/// Choose the root device from what the `vblk` probe found: the driver's
/// endpoint, or the reason there is none.
pub fn select(probe: VblkProbe) -> Result<Endpoint, Refusal> {
    match probe {
        VblkProbe::Absent => Err(Refusal::Absent),
        VblkProbe::Answered { ep, rc: OK } => Ok(ep),
        VblkProbe::Answered { rc, .. } => Err(Refusal::Answered { rc }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::error::{EINVAL, EIO, ENXIO, EPERM};

    const EP: Endpoint = 0x1_0007;

    #[test]
    fn a_ds_miss_is_a_refusal_that_says_absent() {
        assert_eq!(select(VblkProbe::Absent), Err(Refusal::Absent));
    }

    #[test]
    fn a_zero_reply_selects_the_disk_at_the_resolved_endpoint() {
        assert_eq!(select(VblkProbe::Answered { ep: EP, rc: 0 }), Ok(EP));
    }

    #[test]
    fn enxio_is_refused_and_carries_the_errno() {
        assert_eq!(
            select(VblkProbe::Answered { ep: EP, rc: ENXIO }),
            Err(Refusal::Answered { rc: ENXIO })
        );
    }

    #[test]
    fn every_other_negative_reply_is_refused_with_that_reply() {
        for rc in [EIO, EINVAL, EPERM, -1, i32::MIN] {
            assert_eq!(
                select(VblkProbe::Answered { ep: EP, rc }),
                Err(Refusal::Answered { rc }),
                "rc={rc}"
            );
        }
    }

    #[test]
    fn a_positive_reply_to_a_zero_length_read_is_refused_too() {
        // A byte count for a request that asked for no bytes is not success.
        for rc in [1, 4096, i32::MAX] {
            assert_eq!(
                select(VblkProbe::Answered { ep: EP, rc }),
                Err(Refusal::Answered { rc }),
                "rc={rc}"
            );
        }
    }

    #[test]
    fn no_reply_but_zero_yields_an_endpoint() {
        // The attack this module exists to stop: a filesystem mounted through
        // a driver that refused. Nothing but `rc == 0` may produce `Ok`, and a
        // refusal names no endpoint at all.
        for rc in [ENXIO, EIO, -1, 1, i32::MIN, i32::MAX] {
            assert!(
                select(VblkProbe::Answered { ep: EP, rc }).is_err(),
                "rc={rc}"
            );
        }
        assert!(select(VblkProbe::Absent).is_err());
    }

    #[test]
    fn the_name_fits_a_ds_key_with_its_nul() {
        // A DS key is 16 bytes, NUL-padded; a name that filled it would have no
        // terminator.
        assert_eq!(VBLK_NAME, b"vblk");
        assert_eq!(VBLK_NAME.len().min(15), VBLK_NAME.len());
    }
}

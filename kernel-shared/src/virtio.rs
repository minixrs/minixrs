// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! virtio-mmio probe constants, the pure slot-assignment logic (slice 6.2, T4)
//! and the pure `SYS_DEVIO` check (slice 6.10, G2/G3).
//!
//! The kernel reads three registers from each of the platform's transport slots
//! and hands the triples to [`assign`], which decides which slot (if any) each
//! virtio driver gets, and how the driver reaches it. The decision is pure and
//! lives here so it is host-tested; the register reads and the platform facts
//! (base, stride, INTID) stay in the kernel's arch module.
//!
//! The rules, in the order [`assign`] applies them to each present device:
//!
//! 1. A device with an unknown id is [`SlotVerdict::NoDriver`].
//! 2. A device whose driver has no boot module is [`SlotVerdict::NoModule`] and
//!    does not consume the driver.
//! 3. Among the rest, the lowest slot wins a `DeviceID`; later ones are
//!    [`SlotVerdict::Duplicate`]. The winner is [`SlotVerdict::Assigned`].
//! 4. An assigned device alone in its 4 KiB page gets [`Access::Mmio`]: the
//!    kernel maps it the page. One whose page holds any other *present* device
//!    (claimed or not) gets [`Access::Devio`]: nothing is mapped, and its driver
//!    reaches its own 0x200-byte slot only through `SYS_DEVIO`, which
//!    [`devio_check`] bounds. Either way no driver is handed a neighbour's
//!    registers (H2, as amended by 6.10's G2).
//!
//! `Version` is never judged here: refusing a legacy transport is the driver's
//! job.

use crate::callnr::{DEVIO_READ, DEVIO_WRITE};
use crate::com::{VBLK_PROC_NR, VCON_PROC_NR, VGPU_PROC_NR, VINPUT_PROC_NR, VNET_PROC_NR};
use crate::endpoint::ProcNr;
use crate::error::{EINVAL, EPERM};

/// `MagicValue` register contents of a virtio-mmio transport ("virt").
pub const VIRTIO_MMIO_MAGIC: u32 = 0x7472_6976;
/// Offset of `MagicValue`.
pub const VIRTIO_MMIO_MAGIC_OFF: usize = 0x000;
/// Offset of `Version`.
pub const VIRTIO_MMIO_VERSION_OFF: usize = 0x004;
/// Offset of `DeviceID`.
pub const VIRTIO_MMIO_DEVICE_ID_OFF: usize = 0x008;

/// virtio `DeviceID` of a network card.
pub const VIRTIO_ID_NET: u32 = 1;
/// virtio `DeviceID` of a block device.
pub const VIRTIO_ID_BLOCK: u32 = 2;
/// virtio `DeviceID` of a console.
pub const VIRTIO_ID_CONSOLE: u32 = 3;
/// virtio `DeviceID` of an input device.
pub const VIRTIO_ID_INPUT: u32 = 18;
/// virtio `DeviceID` of a GPU (slice 6.10).
pub const VIRTIO_ID_GPU: u32 = 16;

/// Number of virtio driver slots in the boot image.
pub const NR_VIRTIO_DRIVERS: usize = 5;

/// One virtio driver slot: its proc number, the device it serves, and its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VirtioDriver {
    pub nr: ProcNr,
    pub device_id: u32,
    pub name: &'static str,
}

/// Index order is slot order: vblk, vcon, vinput, vnet, vgpu.
pub const VIRTIO_DRIVERS: [VirtioDriver; NR_VIRTIO_DRIVERS] = [
    VirtioDriver {
        nr: VBLK_PROC_NR,
        device_id: VIRTIO_ID_BLOCK,
        name: "vblk",
    },
    VirtioDriver {
        nr: VCON_PROC_NR,
        device_id: VIRTIO_ID_CONSOLE,
        name: "vcon",
    },
    VirtioDriver {
        nr: VINPUT_PROC_NR,
        device_id: VIRTIO_ID_INPUT,
        name: "vinput",
    },
    VirtioDriver {
        nr: VNET_PROC_NR,
        device_id: VIRTIO_ID_NET,
        name: "vnet",
    },
    VirtioDriver {
        nr: VGPU_PROC_NR,
        device_id: VIRTIO_ID_GPU,
        name: "vgpu",
    },
];

/// Index into [`VIRTIO_DRIVERS`] of the driver with proc number `nr`, if any.
pub const fn virtio_driver_index(nr: ProcNr) -> Option<usize> {
    let mut i = 0;
    while i < NR_VIRTIO_DRIVERS {
        if VIRTIO_DRIVERS[i].nr.get() == nr.get() {
            return Some(i);
        }
        i += 1;
    }
    None
}

const fn driver_for_device(device_id: u32) -> Option<usize> {
    let mut i = 0;
    while i < NR_VIRTIO_DRIVERS {
        if VIRTIO_DRIVERS[i].device_id == device_id {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The three registers the probe reads from one transport slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlotProbe {
    pub magic: u32,
    pub version: u32,
    pub device_id: u32,
}

impl SlotProbe {
    /// A device is present when the magic is right and `DeviceID` is non-zero. An
    /// empty QEMU slot reads good magic, `Version` 2 and `DeviceID` 0.
    pub const fn present(&self) -> bool {
        self.magic == VIRTIO_MMIO_MAGIC && self.device_id != 0
    }
}

/// How an assigned driver reaches its device's registers (G2).
///
/// The discriminants are the wire values of `GET_VIRTIO_MMIO`'s `access` field
/// (`callnr::GETINFO_VIRTIO_ACCESS_OFF`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Access {
    /// The device is alone in its page; the kernel maps the page into the driver.
    Mmio = 0,
    /// The page holds another present device; nothing is mapped, and every
    /// register access is one `SYS_DEVIO`.
    Devio = 1,
}

impl Access {
    /// The value `GET_VIRTIO_MMIO` carries for this access.
    pub const fn to_wire(self) -> u32 {
        self as u32
    }

    /// Decode `GET_VIRTIO_MMIO`'s `access` field; `None` for an unknown value.
    pub const fn from_wire(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Mmio),
            1 => Some(Self::Devio),
            _ => None,
        }
    }
}

/// One driver's assignment: the transport slot it got and how it reaches it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Assignment {
    pub slot: usize,
    pub access: Access,
}

/// The probe's decision for one slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlotVerdict {
    /// No device.
    Empty,
    /// Assigned to `VIRTIO_DRIVERS[d]`, reached by the given [`Access`].
    Assigned(usize, Access),
    /// No driver serves this `DeviceID`.
    NoDriver,
    /// Belongs to `VIRTIO_DRIVERS[d]`, which has no module in the boot archive.
    NoModule(usize),
    /// `VIRTIO_DRIVERS[d]` already went to a lower slot.
    Duplicate(usize),
}

/// Decide each slot's fate. `assigned[d]` is the slot (and access) given to
/// `VIRTIO_DRIVERS[d]`. `slots_per_page` is how many consecutive slots share one
/// 4 KiB page.
pub fn assign<const N: usize>(
    slots: &[SlotProbe; N],
    slots_per_page: usize,
    has_module: [bool; NR_VIRTIO_DRIVERS],
) -> ([SlotVerdict; N], [Option<Assignment>; NR_VIRTIO_DRIVERS]) {
    let mut verdicts = [SlotVerdict::Empty; N];
    let mut assigned: [Option<Assignment>; NR_VIRTIO_DRIVERS] = [None; NR_VIRTIO_DRIVERS];
    let per_page = slots_per_page.max(1);

    for (i, slot) in slots.iter().enumerate() {
        if !slot.present() {
            continue;
        }
        verdicts[i] = match driver_for_device(slot.device_id) {
            None => SlotVerdict::NoDriver,
            Some(d) if !has_module[d] => SlotVerdict::NoModule(d),
            Some(d) if assigned[d].is_some() => SlotVerdict::Duplicate(d),
            Some(d) => {
                let page_start = i - i % per_page;
                let page_end = page_start.saturating_add(per_page).min(N);
                let present_in_page = slots[page_start..page_end]
                    .iter()
                    .filter(|s| s.present())
                    .count();
                let access = if present_in_page > 1 {
                    Access::Devio
                } else {
                    Access::Mmio
                };
                assigned[d] = Some(Assignment { slot: i, access });
                SlotVerdict::Assigned(d, access)
            }
        };
    }
    (verdicts, assigned)
}

/// Bytes of one virtio-mmio transport slot: the bound of a `SYS_DEVIO` offset.
pub const DEVIO_SLOT_BYTES: u32 = 0x200;
/// Start of the device-specific configuration space within a slot, the only
/// range where virtio permits (and `SYS_DEVIO` admits) a 1-byte access.
pub const DEVIO_CONFIG_OFF: u32 = 0x100;

const _: () = assert!(DEVIO_CONFIG_OFF < DEVIO_SLOT_BYTES);

/// Direction of one `SYS_DEVIO` access.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DevioOp {
    Read,
    Write,
}

/// Width of one `SYS_DEVIO` access.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DevioWidth {
    Byte,
    Word,
}

/// A `SYS_DEVIO` request [`devio_check`] admitted: the kernel performs exactly
/// this access at `offset` bytes into the caller's own slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DevioReq {
    pub op: DevioOp,
    pub width: DevioWidth,
    pub offset: u32,
}

/// The rules of `SYS_DEVIO` (G3), over the request's raw fields and the
/// caller's assignment access (`None` when the caller has no assignment).
///
/// - no assignment, or [`Access::Mmio`] → `EPERM` (a mapped driver has its page
///   and needs no second door);
/// - `op` other than `DEVIO_READ`/`DEVIO_WRITE` → `EINVAL`;
/// - width 4: `offset` 4-aligned and below [`DEVIO_SLOT_BYTES`];
/// - width 1: `DEVIO_CONFIG_OFF <= offset < DEVIO_SLOT_BYTES`;
/// - any other width, or an offset outside those ranges → `EINVAL`.
pub fn devio_check(
    op: u32,
    width: u32,
    offset: u32,
    access: Option<Access>,
) -> Result<DevioReq, i32> {
    if access != Some(Access::Devio) {
        return Err(EPERM);
    }
    let op = match op {
        DEVIO_READ => DevioOp::Read,
        DEVIO_WRITE => DevioOp::Write,
        _ => return Err(EINVAL),
    };
    let width = match width {
        4 if offset.is_multiple_of(4) && offset < DEVIO_SLOT_BYTES => DevioWidth::Word,
        1 if (DEVIO_CONFIG_OFF..DEVIO_SLOT_BYTES).contains(&offset) => DevioWidth::Byte,
        _ => return Err(EINVAL),
    };
    Ok(DevioReq { op, width, offset })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 8;
    const EMPTY: SlotProbe = SlotProbe {
        magic: VIRTIO_MMIO_MAGIC,
        version: 2,
        device_id: 0,
    };
    const ALL: [bool; NR_VIRTIO_DRIVERS] = [true; NR_VIRTIO_DRIVERS];

    fn dev(id: u32) -> SlotProbe {
        SlotProbe {
            magic: VIRTIO_MMIO_MAGIC,
            version: 2,
            device_id: id,
        }
    }

    fn mmio(slot: usize) -> Option<Assignment> {
        Some(Assignment {
            slot,
            access: Access::Mmio,
        })
    }

    fn devio(slot: usize) -> Option<Assignment> {
        Some(Assignment {
            slot,
            access: Access::Devio,
        })
    }

    fn bus(devs: &[(usize, u32)]) -> [SlotProbe; 32] {
        let mut b = [EMPTY; 32];
        for &(s, id) in devs {
            b[s] = dev(id);
        }
        b
    }

    #[test]
    fn empty_bus_assigns_nothing() {
        let (v, a) = assign(&bus(&[]), PAGE, ALL);
        assert_eq!(v, [SlotVerdict::Empty; 32]);
        assert_eq!(a, [None; NR_VIRTIO_DRIVERS]);
        let zero = SlotProbe {
            magic: 0,
            version: 0,
            device_id: 0,
        };
        let (v, a) = assign(&[zero; 32], PAGE, ALL);
        assert_eq!(v, [SlotVerdict::Empty; 32]);
        assert_eq!(a, [None; NR_VIRTIO_DRIVERS]);
    }

    #[test]
    fn one_block_device_goes_to_vblk() {
        let (v, a) = assign(&bus(&[(0, VIRTIO_ID_BLOCK)]), PAGE, ALL);
        // Alone in its page: mapped, as before 6.10.
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Mmio));
        assert_eq!(a, [mmio(0), None, None, None, None]);
    }

    #[test]
    fn bad_magic_is_empty_even_with_an_id() {
        let mut b = bus(&[]);
        b[3] = SlotProbe {
            magic: 0x1234,
            version: 2,
            device_id: VIRTIO_ID_BLOCK,
        };
        let (v, a) = assign(&b, PAGE, ALL);
        assert_eq!(v[3], SlotVerdict::Empty);
        assert_eq!(a, [None; NR_VIRTIO_DRIVERS]);
    }

    #[test]
    fn two_claimed_devices_in_one_page_are_both_devio() {
        // Until 6.10 both were refused (`SharedPage`). G2: both are assigned,
        // and neither gets the page mapped.
        let (v, a) = assign(&bus(&[(0, 2), (1, 3)]), PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Devio));
        assert_eq!(v[1], SlotVerdict::Assigned(1, Access::Devio));
        assert_eq!(a, [devio(0), devio(1), None, None, None]);
    }

    #[test]
    fn the_default_machines_shared_page_makes_vnet_and_its_mate_devio() {
        // 6.10's machine: `vnet` on slot 24 and the GPU on 25, one page. Since
        // G1 the GPU has its driver row, `vgpu`, and both page-mates are
        // assigned as devio — neither page is mapped to anyone.
        let (v, a) = assign(&bus(&[(24, VIRTIO_ID_NET), (25, VIRTIO_ID_GPU)]), PAGE, ALL);
        assert_eq!(v[24], SlotVerdict::Assigned(3, Access::Devio));
        assert_eq!(v[25], SlotVerdict::Assigned(4, Access::Devio));
        assert_eq!(a, [None, None, None, devio(24), devio(25)]);
    }

    #[test]
    fn the_gpu_without_its_module_is_no_module_and_vnet_stays_devio() {
        // A kernel packed without the `vgpu` ELF: the GPU is reported as
        // `skip=no-module for=vgpu`, and its presence still makes `vnet` devio.
        let mut m = ALL;
        m[4] = false;
        let (v, a) = assign(&bus(&[(24, VIRTIO_ID_NET), (25, VIRTIO_ID_GPU)]), PAGE, m);
        assert_eq!(v[24], SlotVerdict::Assigned(3, Access::Devio));
        assert_eq!(v[25], SlotVerdict::NoModule(4));
        assert_eq!(a, [None, None, None, devio(24), None]);
    }

    #[test]
    fn a_claimed_device_beside_an_unclaimed_stray_is_devio() {
        // Until 6.10 a driverless neighbour refused the whole page. Now the
        // claimed device is devio — its page is still mapped to nobody — and
        // the stray is reported as it would be alone.
        let (v, a) = assign(&bus(&[(0, 2), (7, 4)]), PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Devio));
        assert_eq!(v[7], SlotVerdict::NoDriver);
        assert_eq!(a, [devio(0), None, None, None, None]);
    }

    #[test]
    fn a_shared_page_is_mapped_to_nobody() {
        // Review focus 1: whatever the page-mates are — claimed, driverless,
        // module-less or a duplicate — no assignment in a page with two present
        // devices is MMIO, for every placement of the pair within a page.
        let mut no_vcon = ALL;
        no_vcon[1] = false;
        for first in 0..PAGE {
            for second in 0..PAGE {
                if first == second {
                    continue;
                }
                for mate in [3, 4, 2] {
                    for m in [ALL, no_vcon] {
                        let base = 8;
                        let (_, a) =
                            assign(&bus(&[(base + first, 2), (base + second, mate)]), PAGE, m);
                        for x in a.iter().flatten() {
                            assert_eq!(x.access, Access::Devio, "slot {} was mapped", x.slot);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_lone_device_stays_mmio_beside_a_shared_page() {
        // A devio page next door changes nothing for a device alone in its own.
        let (v, a) = assign(&bus(&[(0, 2), (24, 1), (25, 4)]), PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Mmio));
        assert_eq!(v[24], SlotVerdict::Assigned(3, Access::Devio));
        assert_eq!(a, [mmio(0), None, None, devio(24), None]);
    }

    #[test]
    fn devices_in_different_pages_are_independent() {
        let (v, a) = assign(&bus(&[(0, 2), (8, 3)]), PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Mmio));
        assert_eq!(v[8], SlotVerdict::Assigned(1, Access::Mmio));
        assert_eq!(a, [mmio(0), mmio(8), None, None, None]);
    }

    #[test]
    fn the_lowest_slot_wins_a_device_id() {
        let (v, a) = assign(&bus(&[(0, 2), (8, 2)]), PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Mmio));
        assert_eq!(v[8], SlotVerdict::Duplicate(0));
        assert_eq!(a[0], mmio(0));
    }

    #[test]
    fn the_lowest_slot_wins_even_in_a_shared_page() {
        // Until 6.10 a shared page refused both and a later lone duplicate won
        // (`a_refused_device_does_not_block_a_later_duplicate`). With no refusal
        // left, the ordinary rule holds across pages: slot 0 wins as devio (its
        // page-mate is present), and both later copies are duplicates.
        let (v, a) = assign(&bus(&[(0, 2), (1, 2), (8, 2)]), PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Devio));
        assert_eq!(v[1], SlotVerdict::Duplicate(0));
        assert_eq!(v[8], SlotVerdict::Duplicate(0));
        assert_eq!(a[0], devio(0));
    }

    #[test]
    fn no_module_means_no_assignment() {
        let mut m = ALL;
        m[1] = false;
        let (v, a) = assign(&bus(&[(8, VIRTIO_ID_CONSOLE)]), PAGE, m);
        assert_eq!(v[8], SlotVerdict::NoModule(1));
        assert_eq!(a, [None; NR_VIRTIO_DRIVERS]);
    }

    #[test]
    fn no_module_does_not_consume_the_driver() {
        // Same id twice, no module: both NoModule, neither Duplicate.
        let mut m = ALL;
        m[0] = false;
        let (v, a) = assign(&bus(&[(0, 2), (8, 2)]), PAGE, m);
        assert_eq!(v[0], SlotVerdict::NoModule(0));
        assert_eq!(v[8], SlotVerdict::NoModule(0));
        assert_eq!(a, [None; NR_VIRTIO_DRIVERS]);
    }

    #[test]
    fn a_no_module_page_mate_still_makes_its_neighbour_devio() {
        // Until 6.10 the shared page outranked the missing module and both were
        // refused. Now the moduled device is assigned, as devio — its module-less
        // page-mate is present, so the page is mapped to nobody — and the mate
        // is NoModule as it would be alone.
        let mut m = ALL;
        m[1] = false; // no module for DeviceID 3's driver
        let (v, a) = assign(&bus(&[(0, 2), (1, 3)]), PAGE, m);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Devio));
        assert_eq!(v[1], SlotVerdict::NoModule(1));
        assert_eq!(a, [devio(0), None, None, None, None]);
    }

    #[test]
    fn an_unknown_device_alone_in_its_page_is_no_driver() {
        let (v, a) = assign(&bus(&[(16, 4)]), PAGE, ALL);
        assert_eq!(v[16], SlotVerdict::NoDriver);
        assert_eq!(a, [None; NR_VIRTIO_DRIVERS]);
    }

    #[test]
    fn legacy_version_does_not_change_the_verdict() {
        let mut b = bus(&[]);
        b[0] = SlotProbe {
            magic: VIRTIO_MMIO_MAGIC,
            version: 1,
            device_id: VIRTIO_ID_BLOCK,
        };
        let (v, _) = assign(&b, PAGE, ALL);
        assert_eq!(v[0], SlotVerdict::Assigned(0, Access::Mmio));
    }

    #[test]
    fn driver_table_matches_the_com_slots() {
        assert_eq!(virtio_driver_index(VBLK_PROC_NR), Some(0));
        assert_eq!(virtio_driver_index(VCON_PROC_NR), Some(1));
        assert_eq!(virtio_driver_index(VINPUT_PROC_NR), Some(2));
        assert_eq!(virtio_driver_index(VNET_PROC_NR), Some(3));
        assert_eq!(virtio_driver_index(VGPU_PROC_NR), Some(4));
        assert_eq!(virtio_driver_index(ProcNr::new(0)), None);
        assert_eq!(NR_VIRTIO_DRIVERS, 5);
        assert_eq!(
            VIRTIO_DRIVERS[4],
            VirtioDriver {
                nr: VGPU_PROC_NR,
                device_id: 16,
                name: "vgpu",
            }
        );
    }

    #[test]
    fn access_wire_values_are_fixed() {
        // G4: GET_VIRTIO_MMIO's `access` is 0 for MMIO, 1 for devio.
        assert_eq!(Access::Mmio.to_wire(), 0);
        assert_eq!(Access::Devio.to_wire(), 1);
        assert_eq!(Access::from_wire(0), Some(Access::Mmio));
        assert_eq!(Access::from_wire(1), Some(Access::Devio));
        assert_eq!(Access::from_wire(2), None);
        assert_eq!(Access::from_wire(u32::MAX), None);
    }

    const D: Option<Access> = Some(Access::Devio);

    fn req(op: DevioOp, width: DevioWidth, offset: u32) -> Result<DevioReq, i32> {
        Ok(DevioReq { op, width, offset })
    }

    #[test]
    fn devio_needs_a_devio_assignment() {
        // No assignment, or a mapped one: EPERM, even for an otherwise good
        // request — and before any other rule, so a bad request from a mapped
        // driver is EPERM too.
        for access in [None, Some(Access::Mmio)] {
            assert_eq!(devio_check(DEVIO_READ, 4, 0, access), Err(EPERM));
            assert_eq!(devio_check(DEVIO_WRITE, 4, 0x50, access), Err(EPERM));
            assert_eq!(devio_check(DEVIO_READ, 1, 0x100, access), Err(EPERM));
            assert_eq!(devio_check(7, 2, u32::MAX, access), Err(EPERM));
        }
    }

    #[test]
    fn devio_word_access_is_aligned_and_inside_the_slot() {
        assert_eq!(
            devio_check(DEVIO_READ, 4, 0, D),
            req(DevioOp::Read, DevioWidth::Word, 0)
        );
        assert_eq!(
            devio_check(DEVIO_WRITE, 4, 0x50, D),
            req(DevioOp::Write, DevioWidth::Word, 0x50)
        );
        // The last word of the slot is in; the first past it is not.
        assert_eq!(
            devio_check(DEVIO_READ, 4, 0x1FC, D),
            req(DevioOp::Read, DevioWidth::Word, 0x1FC)
        );
        assert_eq!(devio_check(DEVIO_READ, 4, 0x200, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_WRITE, 4, 0x200, D), Err(EINVAL));
        // Unaligned, including the slot's last byte.
        assert_eq!(devio_check(DEVIO_READ, 4, 0x1FF, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 4, 0x2, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 4, 0x101, D), Err(EINVAL));
        // Far out, and the aligned value whose `offset + 4` would wrap.
        assert_eq!(devio_check(DEVIO_READ, 4, u32::MAX, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 4, u32::MAX - 3, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 4, 0x1000, D), Err(EINVAL));
    }

    #[test]
    fn devio_byte_access_is_config_space_only() {
        assert_eq!(
            devio_check(DEVIO_READ, 1, 0x100, D),
            req(DevioOp::Read, DevioWidth::Byte, 0x100)
        );
        assert_eq!(
            devio_check(DEVIO_WRITE, 1, 0x1FF, D),
            req(DevioOp::Write, DevioWidth::Byte, 0x1FF)
        );
        assert_eq!(
            devio_check(DEVIO_READ, 1, 0x105, D),
            req(DevioOp::Read, DevioWidth::Byte, 0x105)
        );
        // Below config space, and past the slot.
        assert_eq!(devio_check(DEVIO_READ, 1, 0xFF, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 1, 0, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_WRITE, 1, 0x70, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 1, 0x200, D), Err(EINVAL));
        assert_eq!(devio_check(DEVIO_READ, 1, u32::MAX, D), Err(EINVAL));
    }

    #[test]
    fn devio_refuses_other_widths_and_ops() {
        for width in [0, 2, 3, 5, 8, u32::MAX] {
            assert_eq!(
                devio_check(DEVIO_READ, width, 0x100, D),
                Err(EINVAL),
                "w{width}"
            );
            assert_eq!(
                devio_check(DEVIO_WRITE, width, 0, D),
                Err(EINVAL),
                "w{width}"
            );
        }
        for op in [2, 3, u32::MAX] {
            assert_eq!(devio_check(op, 4, 0, D), Err(EINVAL), "op{op}");
            assert_eq!(devio_check(op, 1, 0x100, D), Err(EINVAL), "op{op}");
        }
    }

    #[test]
    fn devio_bounds_match_the_slot_geometry() {
        assert_eq!(DEVIO_SLOT_BYTES, 0x200);
        assert_eq!(DEVIO_CONFIG_OFF, 0x100);
    }
}

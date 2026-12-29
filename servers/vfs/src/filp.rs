// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The open-file table: what a descriptor refers to (slice 7.1, decision X1).
//!
//! A **filp** is one open file, shared by every descriptor that references it:
//! the object behind it, the offset, the access mode it was opened with, and a
//! count of the descriptors — in any process's row — that name it. `fd.rs` keeps
//! the rows; this module keeps what they point at.
//!
//! The split is what makes an offset *shared*. Until slice 7.1 a descriptor
//! carried its own position, so two descriptors could never move together and
//! nothing counted references. `dup` and `fork` hand out a second reference to
//! the **same** filp, so a read through one moves the other — which is what a
//! shell's `(cmd1; cmd2) > file` depends on.
//!
//! ## The rules
//!
//! - **`count == 0` is a free entry**, and the only thing that says so. A free
//!   entry's other fields are [`Filp::FREE`]'s and mean nothing.
//! - **Close-on-exec is not here.** It belongs to the descriptor: two
//!   descriptors on one filp may differ, as POSIX has it.
//! - **No size is cached** — the rule a file descriptor carried before there
//!   were filps. EOF is a read returning 0, one source of truth.
//! - **MFS keeps no per-open state**, so allocating and freeing a filp sends
//!   nothing to it.
//!
//! ## Shape
//!
//! `fd.rs`'s: every helper takes the table as a borrowed slice and is total, so
//! it is host-tested against a local fixture. **There is no static here.** The
//! filps and the descriptor rows live in one `UnsafeCell` static in `fd.rs`,
//! because every operation that changes a row changes a count too, and one
//! static is one borrow.

use minixrs_kernel_shared::error::{EBADF, EINVAL, ENFILE, ESPIPE};
use minixrs_kernel_shared::fcntl::{O_ACCMODE, O_RDONLY, O_RDWR, O_WRONLY, SEEK_CUR, SEEK_SET};

/// Open files VFS can hold at once, across every process.
///
/// VFS-local, like `NR_FDS`: a client learns the table is full from `ENFILE`,
/// never from arithmetic on a published constant. 128 rather than one per
/// possible descriptor (`NR_SERVED_PROCS × NR_FDS`, 1024): that figure is every
/// descriptor in the system naming a different open file, which inheritance
/// makes the rare case. Re-read when slice 7.2 raised the process ceiling from
/// 32 to 64, and kept (spec Y5): a fork takes no filp — the child's descriptors
/// are more counts on its parent's — so the ceiling alone opens nothing. What
/// did change is the margin: 128 is now two filps a process at the ceiling,
/// where it was four.
pub const NR_FILPS: usize = 128;

/// Which character driver a [`Object::CharDev`] talks to (slice 5.11; the
/// virtio console joined in 6.6).
///
/// An enum rather than an `Endpoint`, because the table every process starts
/// from is a `const` and a DS-resolved endpoint is a runtime value. `retry.rs`'s
/// `CharPeers::endpoint` is the one place this becomes an address.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum CharDriver {
    /// TTY: the console, minor `CDEV_MINOR_CONSOLE`.
    Tty,
    /// The memory driver: `CDEV_MINOR_NULL` and `CDEV_MINOR_ZERO`.
    Memory,
    /// The virtio console driver (`vcon`): `/dev/hvc0`, minor `CDEV_MINOR_HVC0`
    /// (slice 6.6).
    Vcon,
}

impl CharDriver {
    /// Every driver, once each. What lets a table or a test say "for each
    /// character driver" instead of naming them and going stale;
    /// `tests::all_names_every_driver_exactly_once` is the tripwire that a new
    /// variant is added here too.
    pub const ALL: [CharDriver; 3] = [CharDriver::Tty, CharDriver::Memory, CharDriver::Vcon];
}

/// What an open file is.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Object {
    /// A character device: the console on TTY, `/dev/null` / `/dev/zero` on the
    /// memory driver, or `/dev/hvc0` on the virtio console driver, routed by
    /// `dev`.
    CharDev {
        /// The driver that owns `minor`. Minors are a per-driver namespace, so
        /// this is half of the address, not decoration.
        dev: CharDriver,
        /// Device minor, e.g. `CDEV_MINOR_CONSOLE`. Passed through to the
        /// driver, which is the one that decides whether it exists (`ENXIO`).
        minor: i32,
    },
    /// A regular file on the mounted filesystem.
    File {
        /// The inode, as MFS handed it out from an `FS_LOOKUP`.
        ino: u32,
    },
}

/// One open file.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Filp {
    /// What is open.
    pub object: Object,
    /// The offset. Meaningless for a character device, which has none.
    pub pos: u64,
    /// The access mode it was opened with: `O_RDONLY`, `O_WRONLY` or `O_RDWR`,
    /// and no other bit.
    pub flags: i32,
    /// Descriptors, in any row, that reference this entry. Zero is free.
    pub count: u32,
}

impl Filp {
    /// A free entry.
    pub const FREE: Filp = Filp {
        object: Object::File { ino: 0 },
        pos: 0,
        flags: O_RDONLY,
        count: 0,
    };

    /// Whether nothing references this entry.
    pub const fn is_free(&self) -> bool {
        self.count == 0
    }
}

/// Whether a descriptor opened with access mode `flags` may be read through
/// (decision X3).
///
/// The reserved access-mode value 3 is neither readable nor writable; `open`
/// refuses it, so no filp carries it.
pub const fn readable(flags: i32) -> bool {
    let mode = flags & O_ACCMODE;
    mode == O_RDONLY || mode == O_RDWR
}

/// Whether a descriptor opened with access mode `flags` may be written through.
pub const fn writable(flags: i32) -> bool {
    let mode = flags & O_ACCMODE;
    mode == O_WRONLY || mode == O_RDWR
}

/// Take the **lowest free** entry for a newly opened `object`, at offset 0 with
/// one reference, and return its index.
///
/// Only the access-mode bits of `flags` are kept: the other open flags are
/// consumed at open (`O_CREAT`, `O_TRUNC`) or belong to the descriptor
/// (`O_CLOEXEC`). `ENFILE` when every entry is in use — the system-wide limit,
/// where `EMFILE` is one process's.
pub fn alloc_in(filps: &mut [Filp], object: Object, flags: i32) -> Result<usize, i32> {
    let idx = filps.iter().position(Filp::is_free).ok_or(ENFILE)?;
    let entry = filps.get_mut(idx).ok_or(ENFILE)?;
    *entry = Filp {
        object,
        pos: 0,
        flags: flags & O_ACCMODE,
        count: 1,
    };
    Ok(idx)
}

/// The entry at `idx`, if it is in use.
pub fn get_in(filps: &[Filp], idx: usize) -> Option<Filp> {
    filps.get(idx).copied().filter(|f| !f.is_free())
}

/// Count one more reference to the entry at `idx`.
///
/// `EBADF` for an index that is out of range or free — a reference to nothing
/// must not bring an entry back to life with whatever its fields last held.
/// `ENFILE` if the count cannot grow; unreachable, since there are far fewer
/// descriptors than a `u32` counts, but a wrapped count would free an open file
/// under its holders. Nothing changes on a refusal.
pub fn hold_in(filps: &mut [Filp], idx: usize) -> Result<(), i32> {
    let entry = filps.get_mut(idx).filter(|f| !f.is_free()).ok_or(EBADF)?;
    entry.count = entry.count.checked_add(1).ok_or(ENFILE)?;
    Ok(())
}

/// Drop one reference to the entry at `idx`. Returns `true` when that was the
/// last one and the entry is now free.
///
/// An index that is out of range or already free is `false` and changes
/// nothing: the count never goes below zero, so a double release cannot make a
/// free entry look held.
pub fn release_in(filps: &mut [Filp], idx: usize) -> bool {
    let Some(entry) = filps.get_mut(idx).filter(|f| !f.is_free()) else {
        return false;
    };
    // `count >= 1` here, so this cannot underflow; `saturating_sub` is for the
    // shipped profile, which has overflow checks off.
    entry.count = entry.count.saturating_sub(1);
    if entry.is_free() {
        // Left clean, so the entry's next user inherits nothing — and so that
        // "free" has one representation a test can compare against.
        *entry = Filp::FREE;
        return true;
    }
    false
}

/// Advance the offset of the file at `idx` by `n` bytes.
///
/// A no-op for a character device — it has no position — and for an index that
/// is out of range or free. `saturating_add`, because an offset that wrapped
/// would send the next read back to the start of the file rather than
/// reporting EOF.
///
/// Silently ignoring a bad index is right here and only here: this is called
/// *after* a successful transfer on a filp resolved a moment ago, by a caller
/// that is blocked and cannot have closed it, so there is nothing left to tell
/// anyone.
pub fn advance_in(filps: &mut [Filp], idx: usize, n: u64) {
    let Some(entry) = filps.get_mut(idx).filter(|f| !f.is_free()) else {
        return;
    };
    if let Object::File { .. } = entry.object {
        entry.pos = entry.pos.saturating_add(n);
    }
}

/// Reposition the file at `idx` (`lseek`), returning the new offset.
///
/// `SEEK_END` is `EINVAL`: VFS holds no file size (MFS owns it) and the offset
/// is a plain cursor. A character device is `ESPIPE`; an index that is out of
/// range or free is `EBADF`. Seeking past EOF is legal, so no upper bound is
/// checked. The sum is `checked_add` on `i64` — a result that would wrap, or go
/// negative, is `EINVAL` rather than a panic or a silent wrap — and a stored
/// offset above `i64::MAX` (unreachable, since every seek lands at or below it,
/// but [`advance_in`] saturates at `u64::MAX`) is treated as overflow. Nothing
/// changes unless the whole seek succeeds.
pub fn seek_in(filps: &mut [Filp], idx: usize, whence: i32, offset: i64) -> Result<u64, i32> {
    let entry = filps.get_mut(idx).filter(|f| !f.is_free()).ok_or(EBADF)?;
    match entry.object {
        Object::File { .. } => {}
        Object::CharDev { .. } => return Err(ESPIPE),
    }
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => i64::try_from(entry.pos).map_err(|_| EINVAL)?,
        _ => return Err(EINVAL),
    };
    let new = u64::try_from(base.checked_add(offset).ok_or(EINVAL)?).map_err(|_| EINVAL)?;
    entry.pos = new;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::fcntl::{O_CLOEXEC, O_CREAT, O_TRUNC, SEEK_END};

    const FILE: Object = Object::File { ino: 5 };
    const NULL: Object = Object::CharDev {
        dev: CharDriver::Memory,
        minor: 3,
    };

    /// A small private table: nothing here is about the real capacity, and a
    /// four-entry one makes "full" three lines away.
    fn table() -> [Filp; 4] {
        [Filp::FREE; 4]
    }

    #[test]
    fn all_names_every_driver_exactly_once() {
        // The `match` has no wildcard, so a new variant does not compile until
        // it is given an index here — and the assertions then fail until `ALL`
        // has grown to hold it.
        let index = |d: CharDriver| match d {
            CharDriver::Tty => 0,
            CharDriver::Memory => 1,
            CharDriver::Vcon => 2,
        };
        let mut seen = [0usize; CharDriver::ALL.len()];
        for d in CharDriver::ALL {
            seen[index(d)] += 1;
        }
        assert_eq!(seen, [1; CharDriver::ALL.len()]);
    }

    #[test]
    fn a_free_entry_is_free_and_an_allocated_one_is_not() {
        let mut t = table();
        assert!(t.iter().all(Filp::is_free));
        assert_eq!(alloc_in(&mut t, FILE, O_RDWR), Ok(0));
        assert!(!t[0].is_free());
        assert!(t[1..].iter().all(Filp::is_free));
    }

    #[test]
    fn alloc_takes_the_lowest_free_entry_with_one_reference_at_offset_zero() {
        let mut t = table();
        assert_eq!(alloc_in(&mut t, FILE, O_WRONLY), Ok(0));
        assert_eq!(alloc_in(&mut t, NULL, O_RDONLY), Ok(1));
        assert_eq!(
            t[0],
            Filp {
                object: FILE,
                pos: 0,
                flags: O_WRONLY,
                count: 1
            }
        );
        assert_eq!(
            t[1],
            Filp {
                object: NULL,
                pos: 0,
                flags: O_RDONLY,
                count: 1
            }
        );
    }

    #[test]
    fn alloc_keeps_the_access_mode_and_no_other_flag() {
        // `O_CREAT` and `O_TRUNC` are consumed at open; `O_CLOEXEC` is the
        // descriptor's. A filp that kept any of them would report it from
        // `F_GETFL`.
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC).unwrap();
        assert_eq!(t[idx].flags, O_RDWR);
        let idx = alloc_in(&mut t, FILE, O_WRONLY | O_CLOEXEC).unwrap();
        assert_eq!(t[idx].flags, O_WRONLY);
    }

    #[test]
    fn alloc_reuses_a_freed_entry_and_starts_it_clean() {
        // The reuse is the dangerous moment: an entry that kept its old offset
        // would start the next file part-way in.
        let mut t = table();
        assert_eq!(alloc_in(&mut t, FILE, O_RDWR), Ok(0));
        assert_eq!(alloc_in(&mut t, FILE, O_RDWR), Ok(1));
        advance_in(&mut t, 0, 77);
        assert!(release_in(&mut t, 0));
        assert_eq!(t[0], Filp::FREE);
        assert_eq!(alloc_in(&mut t, NULL, O_RDONLY), Ok(0), "lowest free");
        assert_eq!(
            t[0],
            Filp {
                object: NULL,
                pos: 0,
                flags: O_RDONLY,
                count: 1
            }
        );
        // The neighbour never moved.
        assert_eq!(t[1].count, 1);
        assert_eq!(t[1].object, FILE);
    }

    #[test]
    fn a_full_table_is_enfile_and_changes_nothing() {
        let mut t = table();
        for want in 0..t.len() {
            assert_eq!(alloc_in(&mut t, FILE, O_RDWR), Ok(want));
        }
        let before = t;
        assert_eq!(alloc_in(&mut t, NULL, O_RDONLY), Err(ENFILE));
        assert_eq!(t, before);
        // One release makes room for exactly one.
        assert!(release_in(&mut t, 2));
        assert_eq!(alloc_in(&mut t, NULL, O_RDONLY), Ok(2));
        assert_eq!(alloc_in(&mut t, NULL, O_RDONLY), Err(ENFILE));
    }

    #[test]
    fn an_empty_table_is_enfile_and_holds_nothing() {
        // Degenerate borrow: no entries at all. Nothing may index it.
        assert_eq!(alloc_in(&mut [], FILE, O_RDWR), Err(ENFILE));
        assert_eq!(get_in(&[], 0), None);
        assert_eq!(hold_in(&mut [], 0), Err(EBADF));
        assert!(!release_in(&mut [], 0));
        advance_in(&mut [], 0, 1);
        assert_eq!(seek_in(&mut [], 0, SEEK_SET, 0), Err(EBADF));
    }

    #[test]
    fn get_answers_for_an_entry_in_use_and_for_nothing_else() {
        let mut t = table();
        assert_eq!(alloc_in(&mut t, FILE, O_RDWR), Ok(0));
        assert_eq!(get_in(&t, 0), Some(t[0]));
        assert_eq!(get_in(&t, 1), None, "free");
        for idx in [t.len(), t.len() + 1, usize::MAX] {
            assert_eq!(get_in(&t, idx), None, "index {idx}");
        }
    }

    #[test]
    fn hold_and_release_count_one_at_a_time_and_free_at_zero() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        assert_eq!(t[idx].count, 1);
        assert_eq!(hold_in(&mut t, idx), Ok(()));
        assert_eq!(t[idx].count, 2);
        assert_eq!(hold_in(&mut t, idx), Ok(()));
        assert_eq!(t[idx].count, 3);

        assert!(!release_in(&mut t, idx), "two holders left");
        assert_eq!(t[idx].count, 2);
        assert!(!release_in(&mut t, idx), "one holder left");
        assert_eq!(t[idx].count, 1);
        assert_eq!(t[idx].object, FILE, "still the same open file");
        assert!(release_in(&mut t, idx), "the last reference frees it");
        assert_eq!(t[idx], Filp::FREE);
    }

    #[test]
    fn a_release_too_many_never_goes_below_zero() {
        // A count that wrapped to `u32::MAX` would make a free entry look held
        // for ever, and the table one entry smaller.
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        assert!(release_in(&mut t, idx));
        assert!(!release_in(&mut t, idx));
        assert!(!release_in(&mut t, idx));
        assert_eq!(t[idx], Filp::FREE);
        for idx in [t.len(), usize::MAX] {
            assert!(!release_in(&mut t, idx), "index {idx}");
        }
        assert_eq!(t, table());
    }

    #[test]
    fn a_free_entry_cannot_be_held_back_to_life() {
        // Holding a free entry would hand out a reference to whatever its
        // fields last were.
        let mut t = table();
        assert_eq!(hold_in(&mut t, 0), Err(EBADF));
        for idx in [t.len(), usize::MAX] {
            assert_eq!(hold_in(&mut t, idx), Err(EBADF), "index {idx}");
        }
        assert_eq!(t, table());
    }

    #[test]
    fn a_count_at_the_ceiling_refuses_rather_than_wrapping() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        t[idx].count = u32::MAX;
        assert_eq!(hold_in(&mut t, idx), Err(ENFILE));
        assert_eq!(t[idx].count, u32::MAX);
    }

    #[test]
    fn advance_moves_a_files_offset_and_nothing_else() {
        let mut t = table();
        let file = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        let other = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        advance_in(&mut t, file, 31);
        assert_eq!(t[file].pos, 31);
        advance_in(&mut t, file, 9);
        assert_eq!(t[file].pos, 40);
        // Two opens of one inode are two filps: the other offset did not move.
        assert_eq!(t[other].pos, 0);
        assert_eq!((t[file].count, t[file].object), (1, FILE));
    }

    #[test]
    fn advance_is_a_no_op_on_a_character_device_or_a_free_entry() {
        // A device has no offset, and advancing a free entry must not make it
        // look like anything.
        let mut t = table();
        let dev = alloc_in(&mut t, NULL, O_RDWR).unwrap();
        let before = t;
        advance_in(&mut t, dev, 100);
        advance_in(&mut t, 1, 100);
        let past = t.len();
        advance_in(&mut t, past, 100);
        advance_in(&mut t, usize::MAX, 100);
        assert_eq!(t, before);
    }

    #[test]
    fn an_offset_saturates_rather_than_wrapping() {
        // A wrapped offset would send the next read back to the start of the
        // file instead of reporting EOF — silently returning the wrong bytes.
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        t[idx].pos = u64::MAX - 3;
        advance_in(&mut t, idx, 100);
        assert_eq!(t[idx].pos, u64::MAX);
    }

    #[test]
    fn seek_set_moves_a_file_and_returns_the_offset() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        assert_eq!(seek_in(&mut t, idx, SEEK_SET, 31), Ok(31));
        assert_eq!(t[idx].pos, 31);
    }

    #[test]
    fn seek_cur_is_relative() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        advance_in(&mut t, idx, 10);
        assert_eq!(seek_in(&mut t, idx, SEEK_CUR, -4), Ok(6));
        assert_eq!(t[idx].pos, 6);
        assert_eq!(seek_in(&mut t, idx, SEEK_CUR, 0), Ok(6));
    }

    #[test]
    fn seek_end_and_an_unknown_whence_are_einval_and_move_nothing() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        advance_in(&mut t, idx, 7);
        for whence in [SEEK_END, 3, -1, i32::MAX, i32::MIN] {
            assert_eq!(seek_in(&mut t, idx, whence, 0), Err(EINVAL), "{whence}");
        }
        assert_eq!(t[idx].pos, 7);
    }

    #[test]
    fn a_negative_result_is_einval() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        advance_in(&mut t, idx, 2);
        assert_eq!(seek_in(&mut t, idx, SEEK_CUR, -3), Err(EINVAL));
        assert_eq!(seek_in(&mut t, idx, SEEK_SET, -1), Err(EINVAL));
        assert_eq!(t[idx].pos, 2);
    }

    #[test]
    fn overflow_is_einval_not_a_panic() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        let top = i64::MAX as u64;
        t[idx].pos = top;
        assert_eq!(seek_in(&mut t, idx, SEEK_CUR, 1), Err(EINVAL));
        assert_eq!(t[idx].pos, top);
        t[idx].pos = 0;
        assert_eq!(seek_in(&mut t, idx, SEEK_CUR, i64::MIN), Err(EINVAL));
        // An offset above `i64::MAX` is unreachable but must not wrap negative.
        t[idx].pos = u64::MAX;
        assert_eq!(seek_in(&mut t, idx, SEEK_CUR, 0), Err(EINVAL));
        assert_eq!(t[idx].pos, u64::MAX);
    }

    #[test]
    fn past_eof_is_legal() {
        let mut t = table();
        let idx = alloc_in(&mut t, FILE, O_RDWR).unwrap();
        assert_eq!(seek_in(&mut t, idx, SEEK_SET, 1 << 40), Ok(1 << 40));
        assert_eq!(t[idx].pos, 1 << 40);
    }

    #[test]
    fn a_character_device_is_espipe_and_a_free_entry_is_ebadf() {
        let mut t = table();
        let dev = alloc_in(&mut t, NULL, O_RDWR).unwrap();
        assert_eq!(seek_in(&mut t, dev, SEEK_SET, 0), Err(ESPIPE));
        assert_eq!(seek_in(&mut t, 1, SEEK_SET, 0), Err(EBADF));
        let past = t.len();
        assert_eq!(seek_in(&mut t, past, SEEK_SET, 0), Err(EBADF));
        assert_eq!(seek_in(&mut t, usize::MAX, SEEK_SET, 0), Err(EBADF));
    }

    #[test]
    fn the_access_mode_decides_which_way_bytes_may_travel() {
        // Decision X3, as a truth table — and the reserved value 3 is neither.
        let rows = [
            (O_RDONLY, true, false),
            (O_WRONLY, false, true),
            (O_RDWR, true, true),
            (O_ACCMODE, false, false),
        ];
        for (mode, r, w) in rows {
            assert_eq!(readable(mode), r, "readable({mode})");
            assert_eq!(writable(mode), w, "writable({mode})");
        }
        // Only the access-mode bits are read: another flag riding along must
        // not turn a write-only descriptor readable.
        assert!(!readable(O_WRONLY | O_CLOEXEC | O_CREAT));
        assert!(!writable(O_RDONLY | O_CLOEXEC | O_TRUNC));
    }
}

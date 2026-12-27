// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `open(2)` flags (slice 5.10b), `lseek(2)` whences, and the `fcntl(2)`
//! commands and descriptor flag (slice 7.1).
//!
//! **The Linux/musl values**, for decision D7's reason applied to a second ABI:
//! musl's `open()` passes its own `O_CREAT` straight to the syscall, so matching
//! the numbers means the `__minixrs_syscall` shim needs no translation table:
//! its `openat` case passes the flags through as they are. (When slice 5.10b
//! chose the values the only client was `userland/battery`, which is Rust, and
//! the choice was forward-looking; the shim has had `openat` since pre-Phase-6
//! chunk 5, and the C programs under `userland/` open files through it.)
//!
//! **Not emitted by `tools/gen-c-headers`**, exactly like the `AT_*` auxv values
//! slice 5.5 added: musl's own `fcntl.h` defines these, and a second definition
//! in `minixrs/*.h` would be a redefinition in any translation unit that included
//! both. The `const _`s below are what pin the values instead.
//!
//! Slice 7.1 added [`O_CLOEXEC`], the `F_*` commands [`VFS_FCNTL`] takes and
//! [`FD_CLOEXEC`]. They are **musl's aarch64 values** for the same reason — the
//! shim passes `openat`'s flags, `dup3`'s flags and `fcntl`'s command through
//! untranslated — and **none is emitted to C** either: each is pinned here by a
//! literal `const _`, and the fork's shim `_Static_assert`s the same numbers
//! against musl's `<fcntl.h>`, so the two cannot drift silently.
//!
//! [`VFS_FCNTL`]: crate::callnr::VFS_FCNTL

/// Mask selecting the access mode.
pub const O_ACCMODE: i32 = 0o3;
/// Access mode: read only.
pub const O_RDONLY: i32 = 0;
/// Access mode: write only.
pub const O_WRONLY: i32 = 1;
/// Access mode: read and write.
pub const O_RDWR: i32 = 2;

/// Create the file if it does not exist.
pub const O_CREAT: i32 = 0o100;
/// Discard the contents of a file that does exist.
pub const O_TRUNC: i32 = 0o1000;

/// Mark the new descriptor close-on-exec (slice 7.1): it is closed when its
/// process takes a new image. A property of the **descriptor**, not of the open
/// file — two descriptors on one open file may differ — and the one flag
/// `VFS_DUP` accepts.
pub const O_CLOEXEC: i32 = 0o2000000;

/// Every bit this build reads. Any other bit in an `open` request is `EINVAL`.
///
/// All of them are acted on. The access mode is **kept and enforced** since
/// slice 7.1: the open file records it, a read through a write-only descriptor
/// and a write through a read-only one are `EBADF`, and [`F_GETFL`] reports
/// it. (It was accepted and ignored until then. There is still no uid, no gid
/// and no permission check at `open`: the mode is the descriptor honouring
/// what its opener asked for, nothing more.) `O_CREAT` and `O_TRUNC` are
/// consumed at open; `O_CLOEXEC` becomes the new descriptor's flag.
pub const O_KNOWN: i32 = O_ACCMODE | O_CREAT | O_TRUNC | O_CLOEXEC;

/// `fcntl` command: duplicate the descriptor onto the lowest free one at or
/// above the argument. The new descriptor's close-on-exec flag is clear.
pub const F_DUPFD: i32 = 0;
/// `fcntl` command: read the descriptor's flags ([`FD_CLOEXEC`] or 0).
pub const F_GETFD: i32 = 1;
/// `fcntl` command: set the descriptor's flags from the argument. Any bit but
/// [`FD_CLOEXEC`] is `EINVAL`.
pub const F_SETFD: i32 = 2;
/// `fcntl` command: read the open file's status flags — today its access mode
/// and nothing else.
pub const F_GETFL: i32 = 3;
/// `fcntl` command: [`F_DUPFD`], with the new descriptor's close-on-exec flag
/// set.
pub const F_DUPFD_CLOEXEC: i32 = 1030;

/// The descriptor flag `F_GETFD` reports and `F_SETFD` sets: close-on-exec.
/// What [`O_CLOEXEC`] asks for at open, in the form `fcntl` speaks.
pub const FD_CLOEXEC: i32 = 1;

/// `lseek` whence: offset is absolute.
pub const SEEK_SET: i32 = 0;
/// `lseek` whence: offset is relative to the current position.
pub const SEEK_CUR: i32 = 1;
/// `lseek` whence: offset is relative to end of file. `VFS_LSEEK` answers
/// `EINVAL` for it until a stat request has a consumer.
pub const SEEK_END: i32 = 2;

/// A flag bit this build does **not** honour — what a denial probe aims at.
///
/// Derived from [`O_KNOWN`] rather than written as a literal, so that a flag
/// becoming real makes the probe using it fail loudly instead of passing
/// vacuously. That is slice 5.8's `VFS_WRITE + 1` lesson and slice 5.10a's
/// `write-file` lesson, applied before the fact rather than after.
///
/// `O_KNOWN + 1` sets at least one bit outside `O_KNOWN` (the carry stops at the
/// first clear bit), and the mask keeps only those — so the result is non-zero
/// and disjoint from `O_KNOWN` for any non-negative `O_KNOWN`.
pub const O_UNKNOWN_BIT: i32 = (O_KNOWN + 1) & !O_KNOWN;

// The values are Linux's, and that identity is the whole point — a literal test
// rather than a restatement of the definitions above.
const _: () = assert!(O_ACCMODE == 3);
const _: () = assert!(O_RDONLY == 0);
const _: () = assert!(O_WRONLY == 1);
const _: () = assert!(O_RDWR == 2);
const _: () = assert!(O_CREAT == 64);
const _: () = assert!(O_TRUNC == 512);
const _: () = assert!(O_CLOEXEC == 0o2000000);

// musl's aarch64 `fcntl` commands and its one descriptor flag, pinned the same
// way.
const _: () = assert!(F_DUPFD == 0);
const _: () = assert!(F_GETFD == 1);
const _: () = assert!(F_SETFD == 2);
const _: () = assert!(F_GETFL == 3);
const _: () = assert!(F_DUPFD_CLOEXEC == 1030);
const _: () = assert!(FD_CLOEXEC == 1);

// Linux's `lseek` whences, pinned by literal like the flags above.
const _: () = assert!(SEEK_SET == 0);
const _: () = assert!(SEEK_CUR == 1);
const _: () = assert!(SEEK_END == 2);

// The access mode and the behaviour bits must not overlap, or masking one would
// silently read the other.
const _: () = assert!(O_ACCMODE & (O_CREAT | O_TRUNC | O_CLOEXEC) == 0);
const _: () = assert!(O_CREAT & O_TRUNC == 0);
const _: () = assert!(O_CLOEXEC & (O_CREAT | O_TRUNC) == 0);
// One bit, so `VFS_DUP` can tell "0 or `O_CLOEXEC`" from anything else.
const _: () = assert!(O_CLOEXEC.count_ones() == 1);

// The commands are told apart by value, so no two may be equal.
const _: () = assert!(F_DUPFD != F_GETFD && F_DUPFD != F_SETFD && F_DUPFD != F_GETFL);
const _: () = assert!(F_GETFD != F_SETFD && F_GETFD != F_GETFL && F_SETFD != F_GETFL);
const _: () = assert!(F_DUPFD_CLOEXEC != F_DUPFD && F_DUPFD_CLOEXEC != F_GETFD);
const _: () = assert!(F_DUPFD_CLOEXEC != F_SETFD && F_DUPFD_CLOEXEC != F_GETFL);

// The denial probe's bit really is outside what this build honours.
const _: () = assert!(O_UNKNOWN_BIT != 0);
const _: () = assert!(O_UNKNOWN_BIT & O_KNOWN == 0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_access_mode_masks_out_of_a_combined_flag_word() {
        // The one piece of arithmetic a caller performs on these.
        assert_eq!((O_RDWR | O_CREAT | O_TRUNC) & O_ACCMODE, O_RDWR);
        assert_eq!((O_WRONLY | O_TRUNC) & O_ACCMODE, O_WRONLY);
        assert_eq!(O_CREAT & O_ACCMODE, O_RDONLY);
    }

    #[test]
    fn the_seek_whences_are_linuxs_zero_one_two() {
        assert_eq!((SEEK_SET, SEEK_CUR, SEEK_END), (0, 1, 2));
    }

    #[test]
    fn every_honoured_bit_is_in_the_known_mask() {
        for flag in [
            O_ACCMODE, O_RDONLY, O_WRONLY, O_RDWR, O_CREAT, O_TRUNC, O_CLOEXEC,
        ] {
            assert_eq!(flag & !O_KNOWN, 0, "flag {flag:o} is outside O_KNOWN");
        }
        // And nothing else is: the mask is exactly the honoured bits, so a bit
        // added to it without a name here fails.
        assert_eq!(O_KNOWN, O_ACCMODE | O_CREAT | O_TRUNC | O_CLOEXEC);
    }

    #[test]
    fn o_cloexec_is_musls_bit_and_moves_no_other_flag() {
        assert_eq!(O_CLOEXEC, 0o2000000);
        assert_eq!(O_CLOEXEC.count_ones(), 1);
        for other in [O_ACCMODE, O_CREAT, O_TRUNC] {
            assert_eq!(O_CLOEXEC & other, 0, "O_CLOEXEC overlaps {other:o}");
        }
        // The denial probe's bit is still outside the mask, and still not the
        // new flag.
        assert_ne!(O_UNKNOWN_BIT, 0);
        assert_eq!(O_UNKNOWN_BIT & O_KNOWN, 0);
        assert_ne!(O_UNKNOWN_BIT, O_CLOEXEC);
    }

    #[test]
    fn the_fcntl_commands_are_musls_and_pairwise_distinct() {
        let cmds = [
            ("F_DUPFD", F_DUPFD, 0),
            ("F_GETFD", F_GETFD, 1),
            ("F_SETFD", F_SETFD, 2),
            ("F_GETFL", F_GETFL, 3),
            ("F_DUPFD_CLOEXEC", F_DUPFD_CLOEXEC, 1030),
        ];
        assert_eq!(cmds.len(), 5, "an fcntl command was added");
        for (i, (name, got, want)) in cmds.iter().enumerate() {
            assert_eq!(got, want, "{name} is not musl's value");
            for (other, value, _) in &cmds[i + 1..] {
                assert_ne!(got, value, "{name} collides with {other}");
            }
        }
        // The one descriptor flag, and the only bit `F_SETFD` accepts.
        assert_eq!(FD_CLOEXEC, 1);
    }
}

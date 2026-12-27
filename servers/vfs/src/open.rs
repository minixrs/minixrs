// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `VFS_OPEN` request parsing, validation, and the classification of what
//! `FS_LOOKUP` came back with (slice 5.8).
//!
//! A sibling of `rw.rs` rather than a part of it, because almost nothing is
//! shared: `open` takes a *path* where read and write take a descriptor, and its
//! whole job is turning what the filesystem said about an inode into either a
//! descriptor or an errno. Everything here is a total function over plain values,
//! so it carries the crate's unit tests while the IPC round trip lives in
//! `main.rs` — the `drivers/tty` `cdev.rs` / `main.rs` split.
//!
//! ## The path arrives as an address, and VFS reads it itself
//!
//! `VFS_OPEN`'s client is an ordinary user process with no grant table, so the
//! payload carries a raw buffer address. VFS copies the bytes out with `SYS_COPY`
//! — **the first live consumer of decision D4's "`SYS_COPY` for control plane"
//! sentence**, and the confused-deputy rule in its sharpest form: `SYS_COPY` has
//! *no per-target authorization at all*, so a payload-supplied source process
//! would let any client read any process's memory through VFS. The source is the
//! kernel-stamped `m_source`, and there is no field for it.
//!
//! That copy is `main.rs`'s business. What lives here is deciding whether the
//! request is worth making it for ([`validate`]) and what to do with the answer
//! ([`classify`]).

use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{FS_PATH_MAX, VFS_FLAGS_OFF, VFS_PATH_LEN_OFF, VFS_PATH_OFF};
use minixrs_kernel_shared::error::{EFAULT, EINVAL, EISDIR, ENAMETOOLONG};
use minixrs_kernel_shared::fcntl::{O_ACCMODE, O_CLOEXEC, O_CREAT, O_KNOWN, O_RDWR, O_TRUNC};
use minixrs_kernel_shared::message::user_range_ok;
use minixrs_server_rt::{rd_i32, rd_u64};

use crate::filp::Object;

/// A parsed `VFS_OPEN` request. Field-for-field the payload, with no
/// interpretation applied.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct OpenRequest {
    /// The path buffer's address **in the caller's own address space**.
    pub path: u64,
    /// Its length in bytes, not counting any terminator the caller may have.
    pub len: i32,
    /// `open(2)` flags — [`minixrs_kernel_shared::fcntl`]'s values, which are
    /// musl's. Checked by [`validate_flags`].
    pub flags: i32,
}

/// Read a `VFS_OPEN` request out of a message payload.
///
/// Total: both fields are fixed-offset scalar reads that cannot fail, so a
/// malformed request becomes an invalid *value* the checks reject, never a panic.
pub fn parse(msg: &Message) -> OpenRequest {
    OpenRequest {
        path: rd_u64(msg, VFS_PATH_OFF),
        len: rd_i32(msg, VFS_PATH_LEN_OFF),
        flags: rd_i32(msg, VFS_FLAGS_OFF),
    }
}

/// Decide how many path bytes to copy in, or which errno to reply.
///
/// The checks, in order — each is the first thing that can be wrong given the
/// ones before it:
///
/// 1. `len <= 0` → `EINVAL`. Unlike a read or a write, an **empty path is not a
///    legal no-op**: there is no file it could name. Negative is the same class of
///    bug it is everywhere else — left unchecked it would widen into a ~16 EiB
///    `u64` on the copy.
/// 2. `len >= FS_PATH_MAX` → `ENAMETOOLONG`, **refused before the wire**. The FS
///    band carries the path inline in a fixed, NUL-padded field, so the longest
///    path that can travel is one byte shorter than the field — and catching it
///    here means the client hears a specific errno without a round trip, rather
///    than a truncated path resolving to some other file.
/// 3. The buffer lies in the user address range → else `EFAULT`. `user_range_ok`,
///    the no-alignment variant, since a path is a byte buffer. Defence in depth
///    rather than the load-bearing gate: the kernel's copy engine walks the
///    caller's page tables and answers `EFAULT` regardless (D5).
pub fn validate(len: i32, path: u64) -> Result<usize, i32> {
    if len <= 0 {
        return Err(EINVAL);
    }
    let len = len as usize;
    if len >= FS_PATH_MAX {
        return Err(ENAMETOOLONG);
    }
    if !user_range_ok(path, len as u64) {
        return Err(EFAULT);
    }
    Ok(len)
}

/// What the honoured open flags amount to.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct OpenFlags {
    /// The access mode — `O_RDONLY`, `O_WRONLY` or `O_RDWR` — which the open
    /// file keeps and `read` / `write` enforce.
    pub mode: i32,
    /// Create the file if the lookup says it is not there.
    pub create: bool,
    /// Discard the contents of a file that is there.
    pub truncate: bool,
    /// Mark the new descriptor close-on-exec.
    pub cloexec: bool,
}

/// Check `flags` and reduce them to what this build acts on.
///
/// The **access mode is kept** (slice 7.1, decision X3): it goes into the open
/// file, a `read` through a write-only descriptor and a `write` through a
/// read-only one are `EBADF`, and `F_GETFL` reports it. That is the descriptor
/// honouring what its opener asked for and nothing more — there is still no
/// uid, no gid and no permission check at `open`, so any process may open any
/// file in any mode.
///
/// **`O_CLOEXEC` is kept too**, as the new descriptor's close-on-exec flag, on
/// a device node as on a file.
///
/// **Every other bit is `EINVAL`.** `O_APPEND` is the case that makes this the
/// right default: silently ignoring it would have a client's appends overwrite
/// from position 0 and report success. An unimplemented flag has to fail loudly,
/// and this function is where each one lands as it becomes real.
///
/// The reserved access-mode value `3` needs its own check, because it is *inside*
/// [`O_ACCMODE`] and therefore inside [`O_KNOWN`]: the mask cannot catch it, and
/// without this it would be recorded as a mode that is neither readable nor
/// writable.
pub fn validate_flags(flags: i32) -> Result<OpenFlags, i32> {
    if flags & !O_KNOWN != 0 {
        return Err(EINVAL);
    }
    let mode = flags & O_ACCMODE;
    if mode > O_RDWR {
        return Err(EINVAL);
    }
    Ok(OpenFlags {
        mode,
        create: flags & O_CREAT != 0,
        truncate: flags & O_TRUNC != 0,
        cloexec: flags & O_CLOEXEC != 0,
    })
}

/// Turn an `FS_LOOKUP` reply's mode into the kind of object to open, or the
/// errno to reply.
///
/// Two answers, and the second is the one worth having:
///
/// * A **regular file** becomes an [`Object::File`], with the inode left for the
///   caller to fill in.
/// * A **directory** is `EISDIR`. Not `EINVAL`, and not silently opened: there is
///   no `O_DIRECTORY` and nothing that could read one (no `GETDENTS`), so a
///   descriptor onto a directory would be a descriptor every subsequent `read`
///   had to refuse. Saying so at `open` is both the POSIX-shaped answer and the
///   one that keeps `read`'s own `EISDIR` arm from being the only line of defence.
/// * Anything else — a device node, a symlink, a mode this build does not
///   recognize — is `EINVAL`. `mkfs-mfs` writes none of them, so this arm exists
///   to make an unrecognized mode a refusal rather than a file.
///
/// The mode arrives as an i32 widened from MinixFS's `u16`, so it is masked back
/// down before the type bits are read.
pub fn classify(mode: i32) -> Result<Object, i32> {
    const I_TYPE: u16 = 0o170000;
    const I_REGULAR: u16 = 0o100000;
    const I_DIRECTORY: u16 = 0o040000;

    match (mode as u16) & I_TYPE {
        I_REGULAR => Ok(Object::File { ino: 0 }),
        I_DIRECTORY => Err(EISDIR),
        _ => Err(EINVAL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::fcntl::{O_CLOEXEC, O_RDONLY, O_UNKNOWN_BIT, O_WRONLY};
    use minixrs_kernel_shared::message::USER_VA_TOP;
    use minixrs_server_rt::{wr_i32, wr_u64};

    /// A plausible user buffer: non-zero and well inside the user range.
    const BUF: u64 = 0x0010_0000;

    fn request(path: u64, len: i32) -> Message {
        let mut m = Message {
            m_source: 0,
            m_type: 0,
            payload: [0u8; 96],
        };
        wr_u64(&mut m, VFS_PATH_OFF, path);
        wr_i32(&mut m, VFS_PATH_LEN_OFF, len);
        m
    }

    #[test]
    fn parse_reads_all_three_fields_from_their_own_offsets() {
        // Three distinct values, so any swapped pair of offsets would fail.
        let mut m = request(BUF, 9);
        wr_i32(&mut m, VFS_FLAGS_OFF, O_CREAT);
        assert_eq!(
            parse(&m),
            OpenRequest {
                path: BUF,
                len: 9,
                flags: O_CREAT
            }
        );
    }

    #[test]
    fn a_bare_access_mode_is_accepted_and_reported() {
        // Kept, not ignored (slice 7.1, X3): the mode comes back out so that
        // `do_open` can record it in the open file. A `validate_flags` that
        // dropped it would make every descriptor `O_RDONLY`.
        for mode in [O_RDONLY, O_WRONLY, O_RDWR] {
            assert_eq!(
                validate_flags(mode),
                Ok(OpenFlags {
                    mode,
                    create: false,
                    truncate: false,
                    cloexec: false,
                }),
                "mode {mode}"
            );
        }
    }

    #[test]
    fn each_honoured_bit_is_reported_on_its_own_and_together() {
        assert_eq!(
            validate_flags(O_RDWR | O_CREAT),
            Ok(OpenFlags {
                mode: O_RDWR,
                create: true,
                truncate: false,
                cloexec: false,
            })
        );
        assert_eq!(
            validate_flags(O_WRONLY | O_TRUNC),
            Ok(OpenFlags {
                mode: O_WRONLY,
                create: false,
                truncate: true,
                cloexec: false,
            })
        );
        assert_eq!(
            validate_flags(O_RDWR | O_CREAT | O_TRUNC),
            Ok(OpenFlags {
                mode: O_RDWR,
                create: true,
                truncate: true,
                cloexec: false,
            })
        );
        // The mode is read out of the word whatever rides beside it: with
        // every honoured bit set it is still the mode that was asked for.
        assert_eq!(
            validate_flags(O_RDONLY | O_CREAT | O_TRUNC | O_CLOEXEC),
            Ok(OpenFlags {
                mode: O_RDONLY,
                create: true,
                truncate: true,
                cloexec: true,
            })
        );
    }

    #[test]
    fn any_unimplemented_bit_is_einval() {
        // The case that matters is `O_APPEND`: ignoring it silently would have a
        // client's appends overwrite from position 0 and report success. So an
        // unimplemented flag fails loudly, and this function is where each one
        // lands as it becomes real.
        for flag in [O_UNKNOWN_BIT, 0o2000, 0o4000, i32::MIN] {
            assert_eq!(validate_flags(flag), Err(EINVAL), "flag {flag:o}");
            assert_eq!(validate_flags(O_RDWR | flag), Err(EINVAL), "flag {flag:o}");
        }
    }

    #[test]
    fn o_cloexec_is_accepted_and_reported_beside_every_mode() {
        // Slice 7.1 (X4): a descriptor has somewhere to keep the flag now, so
        // the refusal the slice's first commit put here is gone. It is reported
        // — not merely tolerated — and it changes nothing else in the answer.
        for mode in [O_RDONLY, O_WRONLY, O_RDWR] {
            assert_eq!(
                validate_flags(mode | O_CLOEXEC),
                Ok(OpenFlags {
                    mode,
                    create: false,
                    truncate: false,
                    cloexec: true,
                }),
                "mode {mode}"
            );
            assert_eq!(
                validate_flags(mode).map(|f| f.cloexec),
                Ok(false),
                "mode {mode}"
            );
        }
        // Not an escape from the other refusals: an unknown bit and the
        // reserved mode are still `EINVAL` with it set.
        assert_eq!(validate_flags(O_CLOEXEC | O_UNKNOWN_BIT), Err(EINVAL));
        assert_eq!(validate_flags(O_CLOEXEC | O_ACCMODE), Err(EINVAL));
    }

    #[test]
    fn the_reserved_access_mode_value_is_einval() {
        // 3 is not an access mode. It is inside `O_ACCMODE` and therefore inside
        // `O_KNOWN`, so the mask cannot catch it -- without its own check it
        // would read as `O_RDONLY | something`.
        assert_eq!(validate_flags(O_ACCMODE), Err(EINVAL));
        assert_eq!(validate_flags(O_ACCMODE | O_CREAT), Err(EINVAL));
    }

    #[test]
    fn parse_of_a_zeroed_payload_yields_a_rejectable_request() {
        // A client that sent nothing: length 0 is refused without the (null)
        // buffer ever being looked at.
        let req = parse(&Message {
            m_source: 0,
            m_type: 0,
            payload: [0u8; 96],
        });
        assert_eq!(req.len, 0);
        assert_eq!(validate(req.len, req.path), Err(EINVAL));
    }

    #[test]
    fn a_normal_path_length_passes_through() {
        for len in [1i32, 9, 12, FS_PATH_MAX as i32 - 1] {
            assert_eq!(validate(len, BUF), Ok(len as usize), "len {len}");
        }
    }

    #[test]
    fn an_empty_path_is_einval_not_a_legal_no_op() {
        // The one place `open` differs from `read`/`write` on length: zero bytes
        // is a legal empty transfer there, and names no file here.
        assert_eq!(validate(0, BUF), Err(EINVAL));
        assert_eq!(validate(0, 0), Err(EINVAL));
    }

    #[test]
    fn a_negative_path_length_is_einval() {
        // Left unchecked it would widen into a ~16 EiB `u64` on the copy.
        for len in [-1i32, -64, i32::MIN] {
            assert_eq!(validate(len, BUF), Err(EINVAL), "len {len}");
        }
    }

    #[test]
    fn a_path_past_the_wire_field_is_enametoolong_before_the_wire() {
        // The FS band carries the path inline in a fixed, NUL-padded field; this
        // is the cap that makes that viable, and refusing here is what stops a
        // truncated path resolving to a different file.
        //
        // The boundary is `FS_PATH_MAX - 1`, not `FS_PATH_MAX`: a path that
        // filled the field would leave no room for the terminator, and MFS would
        // answer `ENAMETOOLONG` a round trip later. Refusing both here means the
        // two layers cannot disagree about where the limit is.
        assert_eq!(validate(FS_PATH_MAX as i32, BUF), Err(ENAMETOOLONG));
        assert_eq!(validate(FS_PATH_MAX as i32 + 1, BUF), Err(ENAMETOOLONG));
        assert_eq!(validate(i32::MAX, BUF), Err(ENAMETOOLONG));
        assert_eq!(
            validate(FS_PATH_MAX as i32 - 1, BUF),
            Ok(FS_PATH_MAX - 1),
            "the longest path that leaves room for the NUL"
        );
    }

    #[test]
    fn a_path_buffer_outside_the_user_range_is_efault() {
        // NULL, a range that overflows, and one that runs past the top of the
        // user address space.
        assert_eq!(validate(9, 0), Err(EFAULT));
        assert_eq!(validate(9, u64::MAX), Err(EFAULT));
        assert_eq!(validate(9, USER_VA_TOP), Err(EFAULT));
    }

    #[test]
    fn the_length_checks_precede_the_buffer_check() {
        // A request wrong in two ways reports the *first* problem, so a client
        // fixing one learns about the next.
        assert_eq!(validate(-1, 0), Err(EINVAL));
        assert_eq!(validate(i32::MAX, 0), Err(ENAMETOOLONG));
    }

    #[test]
    fn a_regular_file_becomes_a_file_object() {
        // The inode is filled in by the caller, which is the one that knows it;
        // what this decides is the *kind* of object. Where it starts — offset 0
        // — is the filp table's business now.
        assert_eq!(classify(0o100644), Ok(Object::File { ino: 0 }));
        assert_eq!(classify(0o100755), Ok(Object::File { ino: 0 }));
    }

    #[test]
    fn a_directory_is_eisdir() {
        // Not EINVAL, and not silently opened: there is nothing that could read a
        // directory, so a descriptor onto one would be refused by every
        // subsequent `read`. Delete this arm and `open("/etc")` succeeds.
        assert_eq!(classify(0o040755), Err(EISDIR));
        assert_eq!(classify(0o040000), Err(EISDIR));
    }

    #[test]
    fn an_unrecognized_mode_is_einval_rather_than_a_file() {
        // mkfs-mfs writes none of these, so the arm exists to make an
        // unrecognized mode a refusal rather than something that reads as data.
        for mode in [
            0o020000, // character device
            0o060000, // block device
            0o010000, // FIFO
            0o120000, // symlink
            0o140000, // socket
            0,        // a zeroed inode
        ] {
            assert_eq!(classify(mode), Err(EINVAL), "mode {mode:o}");
        }
    }

    #[test]
    fn only_the_type_bits_decide() {
        // The permission bits must not change the answer, and the widening from
        // MinixFS's u16 must not let a high bit leak in.
        for perm in [0, 0o444, 0o777] {
            assert_eq!(
                classify(0o100000 | perm),
                Ok(Object::File { ino: 0 }),
                "perm {perm:o}"
            );
            assert_eq!(classify(0o040000 | perm), Err(EISDIR), "perm {perm:o}");
        }
        // A value with rubbish above bit 16 still classifies on the low bits,
        // because the reply field is a widened u16 and nothing above it is ours.
        assert_eq!(
            classify(0x7fff_0000u32 as i32 | 0o100644),
            Ok(Object::File { ino: 0 })
        );
    }
}

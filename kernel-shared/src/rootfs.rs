// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The root filesystem image's own header — a *build-time to run-time* ABI
//! (slice 5.7).
//!
//! The image is the contents of the boot disk's root partition: `kernel/build.rs`
//! builds it with `tools/mkfs-mfs` and writes it to a file, and `tools/mkimage`
//! copies that file into the partition. `tools/mkfs-mfs` writes the header and
//! the tail label at build time; `virtio-blk` reads both back at run time, in
//! the root check behind its `root ok blocks=512 tail=1` marker, and MFS reads
//! the tail label through it. Crates that may not depend on one another, so the
//! bytes live here: one literal, shared, cannot drift.
//!
//! (The image was first a *ramdisk*: from slice 5.7 until pre-Phase-7 chunk 9
//! the boot archive carried it and the `memory` driver served it out of RAM,
//! with the same header check. That root is retired; the disk's is the only
//! one.)
//!
//! ## Why a header at all, when there is already a superblock
//!
//! Because a *block driver* must not depend on the *filesystem format*.
//! `virtio-blk` checks that the partition it found is the image it expects; that
//! is a device-level question, and answering it with `minixrs-mfs`'s superblock
//! decoder would tie the driver to the filesystem above it.
//!
//! So the header sits in the **boot block** — bytes `0..1024` of block 0, which
//! MinixFS never reads (its superblock starts at byte 1024) — and carries the
//! three geometry facts a driver can check without knowing what a superblock is.
//! `tools/mkfs-mfs`'s round-trip tests assert those three equal the real
//! superblock's, which is what licenses a boot marker to check the header instead.
//!
//! ## The tail label
//!
//! [`IMAGE_TAIL_LABEL`] is written into the image's **last** zone, which mkfs
//! reserves (its zone-bitmap bit is set, so no file can be allocated there). It
//! exists to make one class of bug visible: an image that is present at its
//! first block and wrong further in — a copy that stopped or failed to advance,
//! a partition shorter than the image, an extent whose end is misplaced. Every
//! header check passes on such a device; reading a different label from the far
//! end is what distinguishes "the image is here" from "its first block is here".
//!
//! Both labels are 16 bytes and differ from each other, so a 32-byte read of
//! either end is self-identifying.
//!
//! ## The root partition's type GUID
//!
//! Since slice 6.4 the image is the contents of a GPT partition on the virtio
//! disk. [`ROOT_PARTITION_TYPE_GUID`] is how that partition is found:
//! `tools/mkimage` writes it and `virtio-blk` selects the root by it, and it
//! lives here for the reason the labels do.

use crate::callnr::BDEV_BLOCK_SIZE;

/// Blocks in the root filesystem image: 512 × 4 KiB = 2 MiB.
///
/// **Fixed, not derived from the content.** When the musl sysroot is absent
/// `kernel/build.rs` packs the 15 KB `worker` ELF under every C program's
/// name, so a content-sized image would make every size-derived boot marker
/// config-dependent — the slice-5.5/5.6 "right in one config, vacuous in the
/// other" trap. An image that outgrows this is a *build* failure naming this
/// constant (`MkfsError::TooBig`), with a one-constant fix.
pub const ROOTFS_IMAGE_BLOCKS: u32 = 512;

/// Inodes in the root filesystem image.
///
/// **256, i.e. four inode-table blocks.** 64 was one block and ample through
/// slice 5.9; slice 5.10b's `/full` directory (see [`ROOTFS_FULL_ENTRIES`]) costs
/// 62 inodes on its own and took it to 128; pre-Phase-7 chunk 7 doubled it with
/// the image, for Phase 7's `/bin` and `/etc`. Raising it shifts
/// `first_data_zone` by one block per 64 inodes (6 at 128, 8 now), which moves
/// every zone number in the image — the layout unit tests and mkfs's fixtures
/// move with it.
pub const ROOTFS_NINODES: u32 = 256;

/// Size of the root filesystem image in bytes.
pub const ROOTFS_IMAGE_BYTES: usize = ROOTFS_IMAGE_BLOCKS as usize * BDEV_BLOCK_SIZE;

/// The reserved last block, which holds [`IMAGE_TAIL_LABEL`].
pub const ROOTFS_TAIL_BLOCK: u32 = ROOTFS_IMAGE_BLOCKS - 1;

/// Bytes of image header at the start of block 0.
pub const IMAGE_HDR_LEN: usize = 32;

// ---------------------------------------------------------------------------
// The image's contents — a second build-time to run-time ABI (slice 5.8).
//
// `kernel/build.rs` builds the image from these; the MFS server reads them back
// over BDEV and compares. Exactly the reasoning [`IMAGE_LABEL`] above already
// carries, one level up: three crates that may not depend on each other
// (`tools/mkfs-mfs` writes, `fs/mfs` reads, `kernel/build.rs` orchestrates) have
// to agree on bytes, so the bytes live here.
//
// Until this slice these literals sat inline in `build_rootfs`, which made the
// server's read proof a *transcription* of them rather than a check against
// them — the failure mode where both sides are edited together and the test
// keeps passing while the content silently changed.
// ---------------------------------------------------------------------------

/// Path of the C milestone program inside the root image. Slice 5.9 execs it.
pub const ROOTFS_HELLO_PATH: &str = "/bin/hello";

/// Path of the C file-I/O proof inside the root image (pre-Phase-6 chunk 5).
///
/// Built and packed exactly like [`ROOTFS_HELLO_PATH`] — the same toolchain
/// flavour, and in the sysroot-absent fallback the same `worker` ELF under this
/// name — and exec'd out of the filesystem by the battery in the same rotation.
pub const ROOTFS_FILEIO_PATH: &str = "/bin/fileio";

/// Path of the two-source-file C program inside the root image (pre-Phase-7
/// chunk 7): `userland/args`, which prints its argument vector.
///
/// Built, packed and exec'd exactly like [`ROOTFS_HELLO_PATH`] — the same
/// toolchain flavour, the same `worker` ELF under this name in the
/// sysroot-absent fallback, the same rotation in the battery.
pub const ROOTFS_ARGS_PATH: &str = "/bin/args";

/// Path of the process proof inside the root image (pre-Phase-7 chunk 8):
/// `userland/spawn`, the C program that forks, `execve`s [`ROOTFS_ARGS_PATH`]
/// with arguments and an environment, waits by pid and kills — through musl,
/// onto PM.
///
/// Built and packed exactly like [`ROOTFS_HELLO_PATH`] — the same toolchain
/// flavour, the same `worker` ELF under this name in the sysroot-absent
/// fallback. **Not a rotation entry**: the battery execs it once, after its
/// rotation has ended. `spawn.c` spells [`ROOTFS_ARGS_PATH`] out for itself;
/// no C header carries these paths.
pub const ROOTFS_SPAWN_PATH: &str = "/bin/spawn";

/// Path of the descriptor proof inside the root image (slice 7.1, spec X11):
/// `userland/fds`, the C program that shares an offset across `fork`, makes
/// and marks descriptors with `dup` / `dup2` / `dup3` / `fcntl`, and execs
/// itself as `fds check …` to see which descriptors an exec closed — through
/// musl, onto VFS and PM.
///
/// Built and packed exactly like [`ROOTFS_HELLO_PATH`] — the same toolchain
/// flavour, the same `worker` ELF under this name in the sysroot-absent
/// fallback. **Not a rotation entry**: the battery execs it after its rotation
/// has ended, once bare and once in `check` mode from its `fd.cloexec` probe.
/// `fds.c` spells this path out for itself; no C header carries these paths.
pub const ROOTFS_FDS_PATH: &str = "/bin/fds";

/// Path of the greppable message-of-the-day file.
pub const ROOTFS_MOTD_PATH: &str = "/etc/motd";

/// Contents of [`ROOTFS_MOTD_PATH`], byte for byte.
///
/// Short enough to cross the whole stack in one `FS_READ`, and *greppable*: it
/// reaches the console verbatim when the battery reads the file and writes it to fd 1,
/// which is the slice-5.8 milestone marker. Content rather than length is what
/// the proof asserts — a path that moved the right number of wrong bytes is the
/// bug a length check cannot see.
pub const ROOTFS_MOTD: &[u8] = b"minix.rs rootfs: motd from MFS\n";

/// Path of the file that forces MinixFS's single-indirect zone arm.
pub const ROOTFS_PATTERN_PATH: &str = "/etc/pattern";

/// Length of [`ROOTFS_PATTERN_PATH`]: 40 KiB, i.e. 10 blocks.
///
/// **Mandatory rather than filler.** Seven direct zones cover 28 KiB, so a file
/// past that boundary is what keeps the single-indirect arm (and mkfs's indirect
/// writer) live. `/bin/hello` cannot serve: it is ~129 KB as installed by the
/// in-tree musl flavour (~34 KB by the SDK's) but the 15 KB `worker` ELF in
/// the musl-sysroot-absent fallback,
/// which fits inside the direct zones — so an indirect proof keyed on it would be
/// dead in exactly the configuration CI's non-QEMU jobs build. This length is
/// constant in every configuration.
pub const ROOTFS_PATTERN_LEN: usize = 40 * 1024;

/// Byte `i` of [`ROOTFS_PATTERN_PATH`]'s contents.
///
/// Position-dependent and non-repeating over a block (251 is prime and coprime
/// with the 4096-byte block size), so a read that lost, duplicated, or reordered
/// a block changes the bytes rather than landing on the same value again.
pub const fn rootfs_pattern_byte(i: usize) -> u8 {
    (i % 251) as u8
}

// The pattern really does run past the direct zones, which is the whole reason
// it exists. Seven zones at 4 KiB is 28 KiB; anything shorter would make the
// single-indirect arm unreachable without saying so.
const _: () = assert!(ROOTFS_PATTERN_LEN > 7 * BDEV_BLOCK_SIZE);
// ...and the motd must fit one FS transfer, so the read proof is one round trip.
const _: () = assert!(!ROOTFS_MOTD.is_empty());
const _: () = assert!(ROOTFS_MOTD.len() <= BDEV_BLOCK_SIZE);

/// A file the root image ships **empty**, for slice 5.10a's write proof to fill.
///
/// Create did not exist when this file was chosen in 5.10a, so the write path
/// needed a target that was already in the image. Zero-length rather than
/// pre-sized: that makes growth-from-nothing the ordinary path rather than a
/// special case, and it keeps
/// `/etc/motd` and `/etc/pattern` — which are *read* proofs — untouched by a
/// probe that writes.
pub const ROOTFS_SCRATCH_PATH: &str = "/etc/scratch";

/// Bytes the battery writes to [`ROOTFS_SCRATCH_PATH`]: 32 KiB, i.e. 8 blocks.
///
/// **Mandatory rather than round.** Seven direct zones cover 28 KiB, so this
/// length is what puts the single-indirect *allocation* arm — and the allocation
/// of the indirect block itself — on a boot marker. The last zone is indirect
/// slot 0. Unlike [`ROOTFS_PATTERN_LEN`] this content is written at runtime, so
/// the length is a claim the battery proves rather than something the image asserts.
pub const ROOTFS_SCRATCH_LEN: usize = 32 * 1024;

/// Period of [`rootfs_scratch_byte`]. Prime, and coprime with the 4096-byte
/// block, so a lost, duplicated, or reordered block changes the bytes rather
/// than landing on the same value again — [`rootfs_pattern_byte`]'s reasoning.
///
/// It is *also* what lets the battery hold a single source buffer: the battery's write chunk is
/// a whole multiple of this, so every chunk's contents are identical and one
/// `const`-generated static is correct for all of them.
pub const ROOTFS_SCRATCH_PERIOD: usize = 251;

/// Byte `i` of what the battery writes to [`ROOTFS_SCRATCH_PATH`].
///
/// Skewed by 7 off [`rootfs_pattern_byte`] so that reading the wrong file is a
/// mismatch rather than a coincidence.
pub const fn rootfs_scratch_byte(i: usize) -> u8 {
    ((i + 7) % ROOTFS_SCRATCH_PERIOD) as u8
}

// The scratch file really does run past the direct zones, which is the whole
// reason its length is what it is. Anything shorter would make the
// single-indirect *allocation* arm unreachable without saying so.
const _: () = assert!(ROOTFS_SCRATCH_LEN > 7 * BDEV_BLOCK_SIZE);
// ...and it must stay inside the single-indirect span, which is what MFS's
// writer covers: 7 direct zones plus one block of 4-byte pointers.
const _: () = assert!(ROOTFS_SCRATCH_LEN <= (7 + BDEV_BLOCK_SIZE / 4) * BDEV_BLOCK_SIZE);
/// Zones the write proof allocates at **runtime**: one per block of
/// [`ROOTFS_SCRATCH_LEN`], plus the single indirect block holding the pointer to
/// the eighth.
///
/// Named rather than open-coded because three places need the same number and
/// must not drift — this module's headroom guard below, `kernel/build.rs`'s check
/// that the *built* image really leaves that many zones free, and the test that
/// proves that check is not vacuous. The image ships `/etc/scratch` empty, so
/// every one of these zones is allocated by MFS while the kernel is running;
/// running out is `ENOSPC` at boot, which is why the count is checked against a
/// real image rather than reasoned about.
pub const ROOTFS_SCRATCH_GROWTH_ZONES: usize = ROOTFS_SCRATCH_LEN.div_ceil(BDEV_BLOCK_SIZE) + 1;

// The image is at least large enough in principle. This is a *necessary*
// condition only — it says nothing about what the image's other contents leave
// free, which depends on the `hello` flavour and so cannot be known here. The
// sufficient check is `kernel/build.rs`'s, against the bytes it just built.
const _: () = assert!(ROOTFS_SCRATCH_GROWTH_ZONES < ROOTFS_IMAGE_BLOCKS as usize);

/// The boot counter: a file the image ships holding [`ROOTFS_BOOTS_INITIAL`],
/// which the battery reads and rewrites once per boot (slice 6.4, spec P9).
///
/// It is the **persistence proof**. The battery prints the generation it read as
/// `persist gen=<n>` and then stores `n + 1`, so a boot of a freshly built image
/// prints `gen=0` and a second boot of *the same disk image* prints `gen=1` —
/// which nothing can print unless the first boot's write reached the device and
/// outlived the machine. (The ramdisk root, retired in pre-Phase-7 chunk 9, was
/// rebuilt from the boot archive every boot and printed `gen=0` forever; that
/// is the difference the proof is of.)
///
/// Its own file, and written by nothing else: the write battery's files are
/// truncated, created and refilled by probes that were designed against a fresh
/// image, so none of them holds a value one boot could hand to the next.
pub const ROOTFS_BOOTS_PATH: &str = "/etc/boots";

/// What the image ships in [`ROOTFS_BOOTS_PATH`]: one byte, ASCII `0`.
///
/// **One ASCII digit, not a binary counter**, so the file is readable in a
/// hexdump of the image and the generation needs no byte order. One byte costs
/// the image one inode and one zone; the rewrite truncates before it writes, so
/// the file never holds more than that one zone and
/// [`ROOTFS_RUNTIME_ZONES`] / [`ROOTFS_RUNTIME_INODES`] do not move for it.
pub const ROOTFS_BOOTS_INITIAL: &[u8] = b"0";

/// The largest generation [`ROOTFS_BOOTS_PATH`] can hold: one decimal digit.
///
/// [`boots_next`] saturates here, so the tenth and every later boot of one image
/// reads `9` and writes `9` back. The proof needs `0 -> 1` (and the hand-run
/// third boot `1 -> 2`); a counter that wrapped to `0` would make a much-booted
/// image indistinguishable from a fresh one, which is the one thing this file
/// exists to tell apart.
pub const ROOTFS_BOOTS_MAX: u8 = 9;

/// The generation a read of [`ROOTFS_BOOTS_PATH`] returned, or `None` when the
/// bytes are not a generation.
///
/// `bytes` is **what the read returned**, however large the caller's buffer was.
/// Exactly one byte in `'0'..='9'` is a generation; an empty file, a longer one,
/// or any other byte is `None`, which the battery reports as `persist FAIL value`
/// rather than guessing — a truncate that reached the device without its write
/// (an empty file) and a write that landed on top of an untruncated file are the
/// two defects this refuses to read as a number.
pub const fn boots_generation(bytes: &[u8]) -> Option<u8> {
    if bytes.len() != ROOTFS_BOOTS_INITIAL.len() {
        return None;
    }
    let b = bytes[0];
    if b < b'0' || b > b'0' + ROOTFS_BOOTS_MAX {
        return None;
    }
    Some(b - b'0')
}

/// The byte the battery stores in [`ROOTFS_BOOTS_PATH`] after reading generation `n`:
/// the ASCII digit for `n + 1`, saturating at [`ROOTFS_BOOTS_MAX`].
///
/// Total over `u8` — an `n` past the maximum (which [`boots_generation`] never
/// returns) also stores the maximum — so the result is always something
/// [`boots_generation`] reads back.
pub const fn boots_next(n: u8) -> u8 {
    if n >= ROOTFS_BOOTS_MAX {
        b'0' + ROOTFS_BOOTS_MAX
    } else {
        b'0' + n + 1
    }
}

// The image's own contents are a generation, and it is generation zero: the
// common marker set requires `persist gen=0` of every fresh boot.
const _: () = assert!(matches!(boots_generation(ROOTFS_BOOTS_INITIAL), Some(0)));
// One digit: `boots_next` adds to `b'0'` and must stay inside `'0'..='9'`.
const _: () = assert!(ROOTFS_BOOTS_MAX <= 9);

/// Bytes per MinixFS v3 directory entry.
///
/// Duplicated from `minixrs_mfs::dirent::DIRENT_SIZE` — `fs/mfs` depends on this
/// crate, so the dependency cannot run the other way. `tools/mkfs-mfs` depends on
/// both and carries the test that pins them equal.
pub const ROOTFS_DIRENT_SIZE: usize = 64;

/// A **sparse** file the image ships, for the write-back proof.
///
/// Its first block is a hole and its second holds a pattern, so a write at
/// position 0 assigns `zone[0]` while `size` does not move. That is the only way
/// to reach the second half of MFS's write-back condition — "a zone was assigned
/// **or** the size grew" — because with no `lseek` every write runs forward from
/// a descriptor's position and therefore always extends the file. Slice 5.10a
/// left that half unproven and predicted `FS_TRUNC` would reach it; it does not,
/// and this file is the correction.
pub const ROOTFS_HOLEY_PATH: &str = "/etc/holey";

/// Length of [`ROOTFS_HOLEY_PATH`]: two blocks, the first of them a hole.
pub const ROOTFS_HOLEY_LEN: usize = 2 * BDEV_BLOCK_SIZE;

/// Leading bytes of [`ROOTFS_HOLEY_PATH`] the image leaves **unallocated**.
///
/// Exactly one filesystem block, which is what makes the battery's write at position 0
/// assign `zone[0]` and touch nothing else. It is named here rather than reached
/// for as `minixrs_mfs::MFS_BLOCK_SIZE` so that the file's length and the shape
/// of its hole are defined together, in the one place that owns everything else
/// about this file — and so `kernel/build.rs` needs no direct dependency on
/// `fs/mfs` to describe it. `fs/mfs`'s own `lib.rs` const-asserts
/// `MFS_BLOCK_SIZE == BDEV_BLOCK_SIZE`, so the two names cannot drift.
pub const ROOTFS_HOLEY_HOLE: usize = BDEV_BLOCK_SIZE;

/// Byte `i` of [`ROOTFS_HOLEY_PATH`]'s **shipped** contents.
///
/// Zero throughout the hole — which is what a hole reads as, so the image is
/// self-consistent — and a position-dependent pattern after it. Skewed off
/// [`rootfs_scratch_byte`] and [`rootfs_pattern_byte`] so that reading the wrong
/// file is a mismatch rather than a coincidence.
pub const fn rootfs_holey_byte(i: usize) -> u8 {
    if i < BDEV_BLOCK_SIZE {
        0
    } else {
        ((i + 23) % ROOTFS_SCRATCH_PERIOD) as u8
    }
}

/// What the battery writes at position 0 of [`ROOTFS_HOLEY_PATH`], filling the hole.
pub const ROOTFS_HOLEY_TEXT: &[u8] = b"minix.rs holey: filled at zero\n";

/// A file that is **not** in the image, which `/bin/fileio` creates at runtime
/// (pre-Phase-6 chunk 5) to prove a write past end of file through `lseek`.
///
/// `fileio` opens it `O_CREAT | O_TRUNC` — every exec, so the truncate comes
/// first and the file is the same shape each time — seeks to
/// [`ROOTFS_SEEKHOLE_OFFSET`], writes [`ROOTFS_SEEKHOLE_TAIL_LEN`] bytes, and
/// reads the whole file back: a leading block of zeros MFS never allocated, then
/// the tail. Its own file rather than [`ROOTFS_HOLEY_PATH`], which is the battery's
/// write-back proof and ships with its hole already in place.
pub const ROOTFS_SEEKHOLE_PATH: &str = "/etc/seekhole";

/// Where `fileio`'s one write to [`ROOTFS_SEEKHOLE_PATH`] lands: one whole block
/// in, so the file's first block is a hole. The C program carries it as a
/// literal (the C headers do not emit this module) with a comment naming it.
pub const ROOTFS_SEEKHOLE_OFFSET: usize = BDEV_BLOCK_SIZE;

/// Bytes `fileio` writes at [`ROOTFS_SEEKHOLE_OFFSET`] — a C literal too.
pub const ROOTFS_SEEKHOLE_TAIL_LEN: usize = 8;

/// Zones [`ROOTFS_SEEKHOLE_PATH`] holds once `fileio` has written it: the blocks
/// its data touches, and not the hole before it. One, as laid out today.
pub const ROOTFS_SEEKHOLE_ZONES: usize = (ROOTFS_SEEKHOLE_OFFSET + ROOTFS_SEEKHOLE_TAIL_LEN)
    .div_ceil(BDEV_BLOCK_SIZE)
    - ROOTFS_SEEKHOLE_OFFSET / BDEV_BLOCK_SIZE;

// The hole is whole blocks — so MFS allocates nothing for it — and the file stays
// inside the seven direct zones, so this proves the hole, not the indirect arm.
const _: () = assert!(ROOTFS_SEEKHOLE_OFFSET.is_multiple_of(BDEV_BLOCK_SIZE));
const _: () = assert!(ROOTFS_SEEKHOLE_OFFSET > 0);
const _: () = assert!(ROOTFS_SEEKHOLE_TAIL_LEN > 0);
const _: () = assert!(ROOTFS_SEEKHOLE_OFFSET + ROOTFS_SEEKHOLE_TAIL_LEN <= 7 * BDEV_BLOCK_SIZE);

/// The directory the **destructive** denial probes aim at.
///
/// It holds [`ROOTFS_DENY_PATH`] and nothing else, which is its entire purpose.
/// `FS_TRUNC` on a directory must be refused, and the only way to probe that
/// refusal is to aim a real truncate at a real directory — so it is aimed here,
/// where an accidental success frees the zones of a directory whose sole
/// occupant is the other denial probe's target. Aimed at `/etc` (which is what
/// slice 5.10b first did) the same accident would take `/etc/motd`,
/// `/etc/pattern`, `/etc/scratch`, `/etc/holey` and this file with it, and the
/// boot log would say nothing about *which* guard had regressed.
///
/// The rule it exists to satisfy: never aim a "must be refused" probe at
/// something whose accidental write would destroy a proof other than its own.
pub const ROOTFS_DENY_DIR: &str = "/deny";

/// A file the image ships **empty**, as the `EEXIST` probe's target.
///
/// Read by nothing else, so a probe that accidentally *succeeded* in creating a
/// second entry for this name would corrupt no proof but its own. It exists
/// because the probe re-resolves the name afterwards and compares inode numbers:
/// a dropped `EEXIST` would insert a duplicate entry shadowing the first,
/// silently, with every other marker still green.
///
/// It lives in [`ROOTFS_DENY_DIR`] rather than in `/etc` so that the truncate
/// probe next to it has the same containment.
pub const ROOTFS_DENY_PATH: &str = "/deny/file";

/// A directory whose single block is **exactly full**, so that the first create
/// in it must allocate a second directory zone.
pub const ROOTFS_FULL_DIR: &str = "/full";

/// Files [`ROOTFS_FULL_DIR`] ships, all zero-length.
///
/// `.` and `..` plus these must be exactly one block of entries — the `const _`
/// below is what enforces it — so directory growth is on a boot marker rather
/// than being an arm no QEMU boot executes. They cost 62 inodes and no zones.
pub const ROOTFS_FULL_ENTRIES: usize = 62;

/// The create that must grow [`ROOTFS_FULL_DIR`].
pub const ROOTFS_FULL_NEW_PATH: &str = "/full/new";

/// What the battery writes to [`ROOTFS_FULL_NEW_PATH`]. The text still says
/// `init`, which ran this proof until pre-Phase-7 chunk 6: the bytes are file
/// contents and their count is in a boot marker, so they did not move with it.
pub const ROOTFS_DIRGROW_TEXT: &[u8] = b"minix.rs dirgrow by init\n";

/// A file that is **not** in the image, which the battery creates at boot.
pub const ROOTFS_CREATE_PATH: &str = "/etc/new";

/// What the battery writes to [`ROOTFS_CREATE_PATH`] (and why it says `init`:
/// see [`ROOTFS_DIRGROW_TEXT`]).
pub const ROOTFS_CREATE_TEXT: &[u8] = b"minix.rs created by init\n";

/// A file the battery creates to prove that a *failing* write allocates nothing.
pub const ROOTFS_LEAK_PATH: &str = "/etc/leak";

/// What the battery writes to [`ROOTFS_LEAK_PATH`] once the failing writes are done.
pub const ROOTFS_LEAK_TEXT: &[u8] = b"minix.rs leak: nothing lost\n";

/// Failing writes the leak probe issues before its one good write.
///
/// **[`ROOTFS_IMAGE_BLOCKS`], which is greater than any possible free-zone count
/// in the image**, so the probe is config-independent *by construction* rather
/// than by measurement — no number here differs between the musl, SDK and
/// sysroot-absent `hello` flavours, which is the slice-5.5/5.6 trap. Before the
/// staging fix each failure leaked one zone, so this many of them would exhaust
/// the image and the probe's final good write would answer `ENOSPC`.
pub const ROOTFS_LEAK_PROBES: usize = ROOTFS_IMAGE_BLOCKS as usize;

/// Zones the boot-time probes allocate at **runtime**, in total.
///
/// `/etc/scratch`'s eight data blocks and its indirect block
/// ([`ROOTFS_SCRATCH_GROWTH_ZONES`]), plus one each for `/etc/new`,
/// `/full/new`, `/etc/holey`'s filled hole and `/etc/leak`'s one good write, plus
/// one for `/full`'s second directory block, plus `/etc/seekhole`'s data
/// ([`ROOTFS_SEEKHOLE_ZONES`] — one zone, since its first block is a hole; it is
/// truncated and rewritten every `fileio` exec, so it never holds more). Checked
/// against the *built* image by `kernel/build.rs`, for the reason that check
/// already carries: the image's largest files are the C programs (`/bin/hello`,
/// `/bin/fileio`, `/bin/args`, `/bin/spawn`, `/bin/fds`), whose sizes are a property of
/// the toolchain flavour, so no unit test over a fixture measures this image.
pub const ROOTFS_RUNTIME_ZONES: usize = ROOTFS_SCRATCH_GROWTH_ZONES + 5 + ROOTFS_SEEKHOLE_ZONES;

/// Inodes the boot-time probes allocate at runtime: `/etc/new`, `/full/new` and
/// `/etc/leak` (the battery's), and `/etc/seekhole` (`fileio`'s).
pub const ROOTFS_RUNTIME_INODES: usize = 4;

// C10: `.` + `..` + the filler files must be exactly one block of entries. One
// short and the create finds a free slot; one over and mkfs has already grown the
// directory, so the arm this exists for stays unreachable either way.
const _: () = assert!(2 + ROOTFS_FULL_ENTRIES == BDEV_BLOCK_SIZE / ROOTFS_DIRENT_SIZE);

// The sparse file's hole is exactly its first block, and its tail is real.
const _: () = assert!(ROOTFS_HOLEY_LEN == 2 * ROOTFS_HOLEY_HOLE);
// ...and what the battery writes into the hole fits inside it, so the write assigns
// `zone[0]` and touches nothing else.
const _: () = assert!(!ROOTFS_HOLEY_TEXT.is_empty());
const _: () = assert!(ROOTFS_HOLEY_TEXT.len() < BDEV_BLOCK_SIZE);

// Each of the three created files fits one FS transfer, so its proof is one
// round trip and its marker's byte count is a literal.
const _: () = assert!(ROOTFS_CREATE_TEXT.len() <= BDEV_BLOCK_SIZE);
const _: () = assert!(ROOTFS_DIRGROW_TEXT.len() <= BDEV_BLOCK_SIZE);
const _: () = assert!(ROOTFS_LEAK_TEXT.len() <= BDEV_BLOCK_SIZE);

// The leak probe must out-number the image's free-zone count, or a pre-fix build
// would finish the battery with zones to spare and the probe would prove nothing.
// **That cannot be asserted here**: nothing in this file knows how many zones the
// image leaves free — it depends on `/bin/hello`, whose size is a property of the
// toolchain flavour. `kernel/build.rs` checks it against the bytes it just built,
// beside the two headroom asserts. An `assert!(ROOTFS_LEAK_PROBES >=
// ROOTFS_IMAGE_BLOCKS)` here would restate the definition above and hold whether
// the image left 1 free zone or 500.

// Necessary conditions only — the sufficient checks are `kernel/build.rs`'s,
// against the bytes it just built.
const _: () = assert!(ROOTFS_RUNTIME_ZONES < ROOTFS_IMAGE_BLOCKS as usize);
const _: () = assert!(ROOTFS_RUNTIME_INODES < ROOTFS_NINODES as usize);

/// Label at the start of the image. NUL-padded to [`IMAGE_LABEL_LEN`].
pub const IMAGE_LABEL: [u8; IMAGE_LABEL_LEN] = *b"minix.rs rootfs\0";

/// Label at the start of the reserved last block. Deliberately different from
/// [`IMAGE_LABEL`] — that difference is the whole proof (see the module docs).
pub const IMAGE_TAIL_LABEL: [u8; IMAGE_LABEL_LEN] = *b"minix.rs tailv1\0";

/// Length of each label.
pub const IMAGE_LABEL_LEN: usize = 16;

/// Offset of the label within the header (and within the tail block).
pub const HDR_LABEL_OFF: usize = 0;
/// Offset of the image's block count within the header (u32).
pub const HDR_BLOCKS_OFF: usize = 16;
/// Offset of the image's block size within the header (u32).
pub const HDR_BLOCK_SIZE_OFF: usize = 20;
/// Offset of the MinixFS magic within the header (i32, sign-extended from the
/// superblock's `s_magic`). The one format fact a device-level check may look at:
/// it says "a filesystem was written here", not what its geometry is.
pub const HDR_MFS_MAGIC_OFF: usize = 24;

// The header tiles exactly, with the trailing bytes reserved (written as zero).
const _: () = assert!(HDR_LABEL_OFF + IMAGE_LABEL_LEN == HDR_BLOCKS_OFF);
const _: () = assert!(HDR_BLOCKS_OFF + 4 == HDR_BLOCK_SIZE_OFF);
const _: () = assert!(HDR_BLOCK_SIZE_OFF + 4 == HDR_MFS_MAGIC_OFF);
const _: () = assert!(HDR_MFS_MAGIC_OFF + 4 <= IMAGE_HDR_LEN);

// The header must fit inside MinixFS's boot block (bytes 0..1024 of block 0),
// which the filesystem never reads. Overrunning it would overwrite the superblock.
const _: () = assert!(IMAGE_HDR_LEN <= 1024);

// What bounds the image's size is the root partition, not anything here:
// `tools/mkimage` sizes the partition from `ROOTFS_IMAGE_BYTES`
// (`layout::ROOT_SECTORS`) and `build_image` refuses a root image that is not
// exactly that long (`Error::RootLength`). (Until pre-Phase-7 chunk 9 an assert
// here bounded it by the ramdisk's VA window as well.)
//
// It must be a whole number of blocks, which it is by construction — but the
// driver's root check and mkimage's sector arithmetic lean on it, so state it.
const _: () = assert!(ROOTFS_IMAGE_BYTES.is_multiple_of(BDEV_BLOCK_SIZE));
const _: () = assert!(ROOTFS_IMAGE_BLOCKS > 0);

// ---------------------------------------------------------------------------
// The root partition on the GPT disk (slice 6.4).
// ---------------------------------------------------------------------------

/// The GPT partition **type** GUID of the minix.rs root partition,
/// `10FDAC43-2E55-4E0E-8D18-2D46479E1B44`, as the 16 bytes a partition entry
/// holds **on disk** (phase decision H6, slice 6.4).
///
/// `tools/mkimage` writes these bytes into the root partition's entry, and
/// `virtio-blk` selects the root — minor [`BDEV_MINOR_ROOT`] — as the one
/// partition whose type field equals them. Neither crate may depend on the
/// other, so the bytes live here: one literal, shared, cannot drift. The GUID was
/// generated for slice 6.4 and names nothing else; it is a *type*, the same on
/// every minix.rs disk, and is not the partition's unique GUID.
///
/// **The byte order is not the text order.** GPT stores a GUID mixed-endian: the
/// first three fields (a `u32` and two `u16`s) little-endian, the last two (two
/// bytes, then six) in the order written. So `10FDAC43` is stored `43 AC FD 10`,
/// `2E55` as `55 2E`, `4E0E` as `0E 4E`, and `8D18-2D46479E1B44` byte for byte.
/// Compare an entry's 16 type bytes with this array directly — no decoding — and
/// expect `sgdisk -i` to print the text form above for it. A test pins the two
/// forms to each other.
///
/// Additive under D8: no existing value moved. It is not emitted into the
/// generated C headers, like the rest of this module — no C reads a partition
/// table.
///
/// [`BDEV_MINOR_ROOT`]: crate::callnr::BDEV_MINOR_ROOT
pub const ROOT_PARTITION_TYPE_GUID: [u8; 16] = [
    0x43, 0xAC, 0xFD, 0x10, // 10FDAC43, little-endian
    0x55, 0x2E, // 2E55, little-endian
    0x0E, 0x4E, // 4E0E, little-endian
    0x8D, 0x18, // 8D18, as written
    0x2D, 0x46, 0x47, 0x9E, 0x1B, 0x44, // 2D46479E1B44, as written
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_is_two_mebibytes_of_four_kib_blocks() {
        assert_eq!(ROOTFS_IMAGE_BLOCKS, 512);
        assert_eq!(ROOTFS_IMAGE_BYTES, 2 * 1024 * 1024);
        assert_eq!(ROOTFS_IMAGE_BYTES / BDEV_BLOCK_SIZE, 512);
        assert_eq!(ROOTFS_TAIL_BLOCK, 511);
        // `vblk`'s `root ok blocks=512 tail=1` boot marker is this number.
        assert_eq!(ROOTFS_IMAGE_BYTES / 4096, 512);
        // Four inode-table blocks: 64 inodes of 64 bytes to a 4 KiB block.
        assert_eq!(ROOTFS_NINODES, 256);
    }

    #[test]
    fn the_two_labels_differ() {
        // Head and tail must be distinguishable, or a copy loop that never
        // advanced would pass both probes.
        assert_ne!(IMAGE_LABEL, IMAGE_TAIL_LABEL);
        assert_eq!(IMAGE_LABEL.len(), IMAGE_LABEL_LEN);
        assert_eq!(IMAGE_TAIL_LABEL.len(), IMAGE_LABEL_LEN);
    }

    #[test]
    fn each_label_is_nul_padded_and_not_full() {
        // A trailing NUL means the label reads as a C string too, which is what
        // makes it greppable in a hexdump without a length.
        for label in [IMAGE_LABEL, IMAGE_TAIL_LABEL] {
            assert_eq!(*label.last().unwrap(), 0);
            assert!(label.iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn the_header_fields_are_ordered_and_fit_the_boot_block() {
        let fields = [
            ("label", HDR_LABEL_OFF, IMAGE_LABEL_LEN),
            ("blocks", HDR_BLOCKS_OFF, 4),
            ("block_size", HDR_BLOCK_SIZE_OFF, 4),
            ("mfs_magic", HDR_MFS_MAGIC_OFF, 4),
        ];
        for pair in fields.windows(2) {
            let (name, off, width) = pair[0];
            let (next_name, next_off, _) = pair[1];
            assert!(
                off + width <= next_off,
                "{name} ({off}..{}) overlaps {next_name} at {next_off}",
                off + width
            );
        }
        let (_, last_off, last_width) = fields[fields.len() - 1];
        assert!(last_off + last_width <= IMAGE_HDR_LEN);
        // MinixFS's superblock starts at byte 1024; the header must not reach it.
        assert_eq!(IMAGE_HDR_LEN.min(1024), IMAGE_HDR_LEN);
    }

    #[test]
    fn the_motd_is_one_greppable_line() {
        // It reaches the console verbatim as the slice-5.8 milestone marker, so
        // it must be exactly one line: no interior newline (which would split the
        // marker across two console writes and two log lines) and a trailing one.
        assert_eq!(*ROOTFS_MOTD.last().unwrap(), b'\n');
        assert_eq!(
            ROOTFS_MOTD.iter().filter(|&&b| b == b'\n').count(),
            1,
            "an interior newline would split the boot marker"
        );
        assert!(
            ROOTFS_MOTD[..ROOTFS_MOTD.len() - 1]
                .iter()
                .all(|&b| (0x20..0x7f).contains(&b)),
            "the marker must be printable ASCII to survive `grep -aF`"
        );
    }

    #[test]
    fn the_pattern_reaches_past_the_direct_zones() {
        // 40 KiB is ten 4 KiB blocks; the seven direct zones cover 28 KiB. So the
        // file's last three blocks are addressed through the single-indirect
        // block, which is the arm the `fs.indirect` boot marker exists to reach.
        assert_eq!(ROOTFS_PATTERN_LEN, 40 * 1024);
        assert_eq!(ROOTFS_PATTERN_LEN / BDEV_BLOCK_SIZE, 10);
        let direct = 7 * BDEV_BLOCK_SIZE;
        assert_eq!(direct, 28 * 1024);
        assert_eq!(
            ROOTFS_PATTERN_LEN.min(direct),
            direct,
            "the pattern no longer needs the indirect block"
        );
    }

    #[test]
    fn the_pattern_generator_does_not_repeat_within_a_block() {
        // Non-repeating over a block is what makes a lost or duplicated block
        // visible: two different offsets 4096 apart must not produce the same
        // byte, or a copy that returned the wrong block could still compare equal.
        for i in 0..BDEV_BLOCK_SIZE {
            assert_ne!(
                rootfs_pattern_byte(i),
                rootfs_pattern_byte(i + BDEV_BLOCK_SIZE),
                "offset {i} repeats one block later"
            );
        }
        // And it really is position-dependent at the offset the indirect proof
        // reads from (block 7, the first indirect one).
        let indirect_off = 7 * BDEV_BLOCK_SIZE;
        assert_ne!(
            rootfs_pattern_byte(indirect_off),
            rootfs_pattern_byte(indirect_off + 1)
        );
    }

    #[test]
    fn the_scratch_file_spans_the_direct_indirect_seam() {
        // W9/W3: the write proof must cross 7 direct zones, or the single-indirect
        // allocation arm has no boot marker. Same reasoning ROOTFS_PATTERN_LEN
        // records for the read side.
        assert_eq!(ROOTFS_SCRATCH_LEN, 32 * 1024);
        // Strictly past the seam, not merely up to it: at exactly 7 * BDEV_BLOCK_SIZE
        // the file still fits the direct zones and the arm this test exists to keep
        // on a boot marker becomes unreachable. `.min(seam + 1)` is the house idiom
        // for an ordering assertion (there is no `assert_gt!`), and it is the whole
        // point here — a `.min(seam)` form would hold at the failing length.
        assert_eq!(
            ROOTFS_SCRATCH_LEN.min(7 * BDEV_BLOCK_SIZE + 1),
            7 * BDEV_BLOCK_SIZE + 1
        );
    }

    #[test]
    fn the_scratch_generator_is_position_dependent_and_skewed_off_the_pattern() {
        // Skewed by 7 so a cross-file mix-up is a mismatch, not a coincidence.
        assert_ne!(rootfs_scratch_byte(0), rootfs_pattern_byte(0));
        // Non-repeating across a block: 251 is prime and coprime with 4096.
        assert_ne!(rootfs_scratch_byte(0), rootfs_scratch_byte(BDEV_BLOCK_SIZE));
        // Periodic with period 251, which is what lets the battery hold one source buffer.
        assert_eq!(
            rootfs_scratch_byte(0),
            rootfs_scratch_byte(ROOTFS_SCRATCH_PERIOD)
        );
    }

    #[test]
    fn every_image_path_is_absolute_and_distinct() {
        // Every file the image ships under a name, and every file a boot probe
        // creates beside them (`/etc/seekhole`, `/etc/new`, `/etc/leak`,
        // `/full/new`): a created file must not collide with a shipped one, and
        // `/etc/boots` -- the one file whose contents must survive the write
        // battery -- must be nobody else's target.
        let paths = [
            ROOTFS_HELLO_PATH,
            ROOTFS_FILEIO_PATH,
            ROOTFS_ARGS_PATH,
            ROOTFS_SPAWN_PATH,
            ROOTFS_FDS_PATH,
            ROOTFS_MOTD_PATH,
            ROOTFS_PATTERN_PATH,
            ROOTFS_SCRATCH_PATH,
            ROOTFS_SEEKHOLE_PATH,
            ROOTFS_HOLEY_PATH,
            ROOTFS_DENY_PATH,
            ROOTFS_BOOTS_PATH,
            ROOTFS_CREATE_PATH,
            ROOTFS_LEAK_PATH,
            ROOTFS_FULL_NEW_PATH,
        ];
        for p in paths {
            assert!(p.starts_with('/'), "{p} is not absolute");
            assert!(!p.ends_with('/'), "{p} names a directory");
        }
        for (i, a) in paths.iter().enumerate() {
            for b in &paths[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn the_seek_hole_file_holds_one_zone_after_a_hole() {
        // fileio writes one block in, so the leading block is a hole and only
        // the tail's block is allocated -- the `+ 1` ROOTFS_RUNTIME_ZONES gained
        // for it.
        assert_eq!(ROOTFS_SEEKHOLE_OFFSET, 4096);
        assert_eq!(ROOTFS_SEEKHOLE_TAIL_LEN, 8);
        assert_eq!(ROOTFS_SEEKHOLE_ZONES, 1);
        assert_eq!(ROOTFS_RUNTIME_ZONES, ROOTFS_SCRATCH_GROWTH_ZONES + 6);
        assert_ne!(ROOTFS_SEEKHOLE_PATH, ROOTFS_HOLEY_PATH);
    }

    #[test]
    fn the_boot_counter_ships_as_generation_zero() {
        // One byte, ASCII '0': `persist gen=0` on a fresh image is this.
        assert_eq!(ROOTFS_BOOTS_INITIAL, b"0");
        assert_eq!(boots_generation(ROOTFS_BOOTS_INITIAL), Some(0));
    }

    #[test]
    fn every_digit_is_a_generation_and_nothing_else_is() {
        for n in 0..=ROOTFS_BOOTS_MAX {
            assert_eq!(boots_generation(&[b'0' + n]), Some(n));
        }
        // The bytes either side of the digits, and the values a zeroed or
        // erased block would hold.
        for b in [b'0' - 1, b'9' + 1, 0x00, 0xFF, b' ', b'\n', 1, 9] {
            assert_eq!(boots_generation(&[b]), None, "byte {b:#04x}");
        }
        // Every byte value, so no off-by-one at either end of the range hides.
        let digits = (0..=u8::MAX)
            .filter(|&b| boots_generation(&[b]).is_some())
            .count();
        assert_eq!(digits, 10);
    }

    #[test]
    fn an_empty_or_longer_file_is_not_a_generation() {
        // Empty: a truncate that reached the device without the write after it.
        assert_eq!(boots_generation(b""), None);
        // Longer: a write that landed on an untruncated file, or a file that is
        // not this one. The first byte being a digit must not be enough.
        assert_eq!(boots_generation(b"10"), None);
        assert_eq!(boots_generation(b"1\n"), None);
        assert_eq!(boots_generation(b"0000"), None);
    }

    #[test]
    fn the_next_generation_counts_up_and_stops_at_nine() {
        // 0 -> 1 is the proof; 1 -> 2 is the hand-run third boot.
        assert_eq!(boots_next(0), b'1');
        assert_eq!(boots_next(1), b'2');
        assert_eq!(boots_next(8), b'9');
        // Saturating, never wrapping to '0': a much-booted image must not read
        // as a fresh one.
        assert_eq!(boots_next(9), b'9');
        assert_eq!(boots_next(u8::MAX), b'9');
        // What is stored always reads back, as the generation after this one.
        for n in 0..ROOTFS_BOOTS_MAX {
            assert_eq!(boots_generation(&[boots_next(n)]), Some(n + 1));
        }
        assert_eq!(
            boots_generation(&[boots_next(ROOTFS_BOOTS_MAX)]),
            Some(ROOTFS_BOOTS_MAX)
        );
    }

    /// The canonical text of the root partition's type GUID, as `gdisk`, `sgdisk
    /// -i` and the UEFI specification print one. The tests below derive the
    /// on-disk bytes from *this*, so the constant is checked against the form a
    /// person reads rather than against a second copy of itself.
    const ROOT_GUID_TEXT: &str = "10FDAC43-2E55-4E0E-8D18-2D46479E1B44";

    /// The hex digits of `text`, in the order written, with the dashes dropped.
    fn guid_text_bytes(text: &str) -> [u8; 16] {
        let mut out = [0u8; 16];
        let mut nibbles = 0usize;
        for c in text.chars() {
            if c == '-' {
                continue;
            }
            let digit = c.to_digit(16).expect("a GUID is hex digits and dashes") as u8;
            out[nibbles / 2] = (out[nibbles / 2] << 4) | digit;
            nibbles += 1;
        }
        assert_eq!(nibbles, 32, "a GUID is 32 hex digits");
        out
    }

    #[test]
    fn the_root_type_guid_is_the_mixed_endian_encoding_of_its_text() {
        // The text groups are 8-4-4-4-12 digits, and the dashes are where the
        // five fields end.
        let groups: [usize; 5] = [8, 4, 4, 4, 12];
        let mut split = ROOT_GUID_TEXT.split('-');
        for want in groups {
            assert_eq!(split.next().map(str::len), Some(want));
        }
        assert_eq!(split.next(), None);

        // As written: big-endian, field by field.
        let text = guid_text_bytes(ROOT_GUID_TEXT);
        // GPT stores the first three fields little-endian...
        let g = ROOT_PARTITION_TYPE_GUID;
        assert_eq!(
            u32::from_le_bytes([g[0], g[1], g[2], g[3]]),
            u32::from_be_bytes([text[0], text[1], text[2], text[3]])
        );
        assert_eq!(
            u16::from_le_bytes([g[4], g[5]]),
            u16::from_be_bytes([text[4], text[5]])
        );
        assert_eq!(
            u16::from_le_bytes([g[6], g[7]]),
            u16::from_be_bytes([text[6], text[7]])
        );
        // ...and the last two as written.
        assert_eq!(g[8..], text[8..]);

        // The same numbers as literals, so a typo in the text above and a
        // matching one in the constant cannot agree with each other unnoticed.
        assert_eq!(u32::from_le_bytes([g[0], g[1], g[2], g[3]]), 0x10FD_AC43);
        assert_eq!(u16::from_le_bytes([g[4], g[5]]), 0x2E55);
        assert_eq!(u16::from_le_bytes([g[6], g[7]]), 0x4E0E);
        assert_eq!(g[8..10], [0x8D, 0x18]);
        assert_eq!(g[10..], [0x2D, 0x46, 0x47, 0x9E, 0x1B, 0x44]);
    }

    #[test]
    fn the_root_type_guid_is_not_the_text_order_and_not_a_well_known_type() {
        // The byte order is the whole point of the constant: written out in text
        // order it would be a *different* GUID that no tool prints this way, and
        // the driver would never find the partition `mkimage` made.
        assert_ne!(ROOT_PARTITION_TYPE_GUID, guid_text_bytes(ROOT_GUID_TEXT));
        // Not the unused-entry type (all zero), which a parser skips...
        assert_ne!(ROOT_PARTITION_TYPE_GUID, [0u8; 16]);
        // ...and not the EFI System Partition's, which is the image's other
        // partition: C12A7328-F81F-11D2-BA4B-00A0C93EC93B.
        let esp: [u8; 16] = [
            0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E,
            0xC9, 0x3B,
        ];
        assert_ne!(ROOT_PARTITION_TYPE_GUID, esp);
    }
}

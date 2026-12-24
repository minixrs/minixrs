// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The SysV/Linux initial process stack that `exec` hands a new image.
//!
//! musl's `crt1` → `__libc_start_main` → `__init_libc` reads `argc`, `argv`,
//! `envp` and the auxiliary vector straight off the stack in the Linux/SysV
//! shape, and takes `libc.page_size` out of `AT_PAGESZ`; `__init_tls` walks the
//! program headers from `AT_PHDR`. Phase 5's standing principle (D13) is to keep
//! the musl fork's diff to `arch/aarch64/syscall_arch.h` + `src/minix/` — nothing
//! in crt — which only holds if the *kernel* hands over a real SysV frame. This
//! module is where that frame's byte layout is defined and proved.
//!
//! The frame is laid out upward from `sp`, which the AAPCS64 requires to be
//! 16-byte aligned at entry (`SCTLR_EL1.SA0` turns a violation into an EL0
//! alignment abort):
//!
//! ```text
//! sp  + 0   argc                            (u64)
//!     + 8   argv[0] .. argv[argc-1]         (u64 each, VAs in the new image)
//!     +...  argv NULL terminator
//!     +...  envp[0] .. envp[envc-1]         (u64 each)
//!     +...  envp NULL terminator
//!     +...  auxv pairs, 16 bytes each: (a_type, a_val)
//!     +...  AT_NULL, 0                      (auxv terminator)
//!     +...  the strings: `argc` NUL-terminated arguments, then `envc`
//!           NUL-terminated environment strings, back to back
//!     +...  zero padding up to `stack_top`
//! ```
//!
//! The strings are the caller's **argument block** (`PM_EXEC`, pre-Phase-7
//! chunk 8): a flat run of `argc + envc` NUL-terminated strings with no
//! pointers in it, so the only thing to validate is that it holds exactly that
//! many NULs and ends on one. The pointer vectors are built here, beneath it.
//! One limit bounds the whole frame — [`INITIAL_STACK_MAX`], one page — and a
//! frame past it is refused, not truncated.
//!
//! An exec with no block (`SYS_EXEC` naming a boot-embedded binary, and every
//! caller older than chunk 8) gets the **legacy frame**: `argc == 1`, `argv[0]`
//! the exec name, an empty environment. It is the block layout's
//! one-argument, no-environment case, and [`build_initial_stack`] writes it byte
//! for byte as the builder did before blocks existed — a host test holds the
//! recorded bytes. Auxv order is fixed by the caller rather than inherited from
//! Linux's incidental ordering, so the kernel trace and these tests stay
//! deterministic.
//!
//! Building is split in two so the kernel needs **one** buffer and no staging
//! copy of the block: [`plan_initial_stack`] decides the geometry from the
//! counts alone and says where in the buffer the strings belong; the kernel
//! copies the block out of the caller's address space straight to that spot;
//! [`finish_initial_stack`] then validates the bytes where they lie and writes
//! the vectors under them. Every count and length here comes from an untrusted
//! process, so all of the arithmetic is checked and nothing in this module can
//! panic.
//!
//! Pure and allocation-free, with zero `unsafe`: the kernel crate has no
//! `#[cfg(test)]` (it is bare-metal only), so host-runnable logic over a shared
//! ABI shape belongs here — the [`crate::message::user_va_ok`] /
//! [`crate::message::page_chunks`] precedent. The kernel builds the frame in a
//! buffer on its own stack and copies it into the new address space with
//! `mm::uaccess::copy_to_user_as`.
//!
//! The `AT_*` values are the Linux/SysV ones (`elf.h`), which is the whole point
//! — musl defines them itself, so they are deliberately **not** emitted by
//! `tools/gen-c-headers`.
//!
//! ## What is deliberately *not* in the vector
//!
//! musl's `__init_libc` decodes the auxv into `size_t aux[AUX_CNT] = { 0 }`, so
//! an entry the kernel omits simply reads back as 0. Checked against the fork's
//! `src/env/__libc_start_main.c`, that makes the following safe to leave out for
//! now — but each is a real entry a later slice may need to add:
//!
//!   - `AT_RANDOM` — musl passes it straight to `__init_ssp`, which falls back
//!     to `(uintptr_t)&__stack_chk_guard * 1103515245` when it is null. So the
//!     stack-protector canary works, but it is *derived from an address*, not
//!     entropy. Revisit once there is a randomness source (slice 5.6 confirms
//!     the SSP path actually runs; hardening is later).
//!   - `AT_UID`/`AT_EUID`/`AT_GID`/`AT_EGID`/`AT_SECURE` — all-zero means
//!     uid == euid and `!AT_SECURE`, so `__init_libc` takes its early return and
//!     skips the secure-mode descriptor fixup. Correct for a system with no
//!     credentials yet; it becomes wrong the moment set-uid exists.
//!   - `AT_HWCAP`, `AT_SYSINFO`, `AT_EXECFN`, `AT_BASE`, `AT_ENTRY` — unused,
//!     guarded, or (for `AT_EXECFN`) covered because `crt1` passes `argv[0]` as
//!     the program name explicitly.
//!
//! [`AT_PAGESZ`], by contrast, is **not** optional: `libc.page_size =
//! aux[AT_PAGESZ]` is unconditional, so omitting it leaves musl believing the
//! page size is 0. It is always emitted, and a boot marker counts the pairs.

use crate::callnr::{EXEC_NAME_LEN, PM_EXEC_ARGS_MAX};
use crate::error::{E2BIG, EINVAL};
use crate::uspace::USER_STACK_BYTES;

/// End of the auxiliary vector. The pair `(AT_NULL, 0)` terminates it.
pub const AT_NULL: u64 = 0;
/// Address of the program headers in the new image (`__init_tls` walks these).
pub const AT_PHDR: u64 = 3;
/// Size of one program header entry (`e_phentsize`; 56 for ELF64).
pub const AT_PHENT: u64 = 4;
/// Number of program header entries (`e_phnum`).
pub const AT_PHNUM: u64 = 5;
/// System page size — musl copies this into `libc.page_size`.
pub const AT_PAGESZ: u64 = 6;

/// Stack alignment the AAPCS64 requires of `sp` at process entry.
pub const STACK_ALIGN: usize = 16;

/// Exit status `userland/worker` uses to say "I checked the initial stack and it
/// was correct" — the boot probe's **positive** verdict.
///
/// Not part of the exec ABI: it is a handshake between two userland probe
/// programs — `worker`, and `userland/battery`, which reaps it — and it lives
/// here only because `kernel-shared` is the one crate both already depend on.
///
/// It is a distinctive non-zero value rather than the obvious `0` because
/// *silence must not read as success*: `0` is what a worker that exits without
/// having checked anything leaves behind, and with `0` meaning "pass" that is
/// a boot log cheerfully announcing that a frame nobody read was fine.
///
/// A worker that *died* before reporting — say it faulted dereferencing a
/// pointer out of a malformed frame, which VM turns into a SIGSEGV rather than
/// an unhandled EL0 abort — is not that case since pre-Phase-7 chunk 8: PM's
/// one termination path records the signal, so the child is reaped with the
/// signal's number in the low seven bits of its status and no exit code at
/// all ([`crate::wstatus`]), and the battery names it (`exec stack FAIL killed
/// sig=11`). Until then PM's kill path left `0` in a killed child's status,
/// and the sentinel was the only thing telling that death from a pass.
pub const EXEC_STACK_PROBE_PASS: i32 = 0x5A;

// The status round-trips through MINIX's `W_EXITCODE` (`(s & 0xff) << 8`), so it
// has to survive being squeezed into one byte, and 0 is the value it exists to
// be distinguishable from.
const _: () = assert!(EXEC_STACK_PROBE_PASS > 0 && EXEC_STACK_PROBE_PASS <= 0xff);

/// Exit status `userland/battery` uses to say "I ran to my end": every proof
/// was attempted, the fork rotation finished, and the last child was reaped.
/// `userland/init`, which starts the battery and reaps it, prints `battery ok`
/// for this status and `battery FAIL` for every other.
///
/// It says *ran to its end*, not *every proof passed*: a failed proof prints
/// its own `FAIL` line and the battery carries on.
///
/// Like [`EXEC_STACK_PROBE_PASS`] it is no part of any ABI — not of the exec
/// stack this module otherwise describes, and not of the frozen surface
/// (`Message`, call numbers, endpoints, errnos); no generated C header carries
/// it. It is a handshake between two userland programs, kept here for the
/// same reason as its sibling: `kernel-shared` is the one crate both already
/// depend on. And it is positive for the same reason: 0 is what a battery that
/// exits without having run to its end leaves behind, and must not read as a
/// pass. (A battery a signal ended is reaped with the signal in its status,
/// since pre-Phase-7 chunk 8, and `init` names it: `battery FAIL killed
/// sig=<n>`. Until then PM's kill path left 0 there too.)
pub const BATTERY_PASS: i32 = 0x42;

const _: () = assert!(BATTERY_PASS > 0 && BATTERY_PASS <= 0xff);
// A `worker` packed under the battery's name by some future mistake must not
// be able to exit with the battery's verdict.
const _: () = assert!(BATTERY_PASS != EXEC_STACK_PROBE_PASS);

/// Bytes per frame word: `argc`, every `argv`/`envp` pointer and both NULL
/// terminators are one `u64` each.
const WORD: usize = 8;

/// Bytes per auxv entry: an `(a_type, a_val)` pair of `u64`s.
const AUXV_ENTRY_LEN: usize = 16;

/// Most real auxv pairs the kernel ever emits (`AT_PHDR`, `AT_PHNUM`,
/// `AT_PHENT`, `AT_PAGESZ`), excluding the `AT_NULL` terminator.
pub const MAX_AUXV: usize = 4;

/// The ceiling on the **whole** frame — `argc`, both pointer vectors, the auxv
/// and the strings, padding included: one page (pre-Phase-7 chunk 8; it was 256
/// bytes while the frame held one name). A frame that would be longer is
/// refused with [`FrameError::TooBig`], whatever buffer the caller brought.
///
/// It is also the size of the buffer the kernel builds the frame in, a local on
/// its own stack, so no allocator is involved.
pub const INITIAL_STACK_MAX: usize = 4096;

// The legacy frame always fits: the fixed words for one argument and no
// environment, every auxv pair plus the terminator, the longest name `SYS_EXEC`
// accepts with its NUL, and the worst alignment padding.
const _: () = assert!(
    INITIAL_STACK_MAX
        >= WORD * 4 + AUXV_ENTRY_LEN * (MAX_AUXV + 1) + EXEC_NAME_LEN + 1 + (STACK_ALIGN - 1)
);
// A frame of exactly the ceiling must leave `sp` aligned.
const _: () = assert!(INITIAL_STACK_MAX.is_multiple_of(STACK_ALIGN));
// The frame is written below the top of a stack `load_exec_image` maps eagerly
// and whole, so the destination is always there.
const _: () = assert!(INITIAL_STACK_MAX as u64 <= USER_STACK_BYTES);
// A block longer than the frame could never fit one; the two limits are the
// same page, and the block's is checked first so an over-long block is refused
// without being read.
const _: () = assert!(PM_EXEC_ARGS_MAX <= INITIAL_STACK_MAX);

/// Why a frame was refused. Nothing is half-built: on any of these the caller
/// abandons the buffer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The request contradicts itself — `EINVAL`: `argc < 1`, a negative
    /// `envc`, a block whose NUL count is not `argc + envc`, a block that does
    /// not end on a NUL, or (the legacy call) an empty name.
    Invalid,
    /// The request is well-formed and too large — `E2BIG`: a block longer than
    /// [`PM_EXEC_ARGS_MAX`], a frame longer than [`INITIAL_STACK_MAX`] or than
    /// the caller's buffer, or a `stack_top` too low to hold it.
    TooBig,
    /// The *kernel's* half is wrong, not the process's: a `stack_top` that is
    /// not [`STACK_ALIGN`]-aligned, or a [`FrameLayout`] handed to
    /// [`finish_initial_stack`] that does not describe the buffer and auxv
    /// given with it. Unreachable from user input.
    Caller,
}

impl FrameError {
    /// The errno `SYS_EXEC` answers for this refusal.
    ///
    /// [`Self::Caller`] is `E2BIG`, which is what the pre-block builder's one
    /// undifferentiated failure was reported as; it names a kernel bug and no
    /// process can provoke it.
    pub const fn errno(self) -> i32 {
        match self {
            FrameError::Invalid => EINVAL,
            FrameError::TooBig | FrameError::Caller => E2BIG,
        }
    }
}

/// The geometry of a frame, decided by [`plan_initial_stack`] before a single
/// byte of it exists.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FrameLayout {
    /// Virtual address the frame begins at — the value `sp` must hold at entry.
    /// 16-byte aligned.
    pub sp: u64,
    /// Length of the whole frame; `sp + len == stack_top`. A multiple of 16.
    pub len: usize,
    /// Offset in the buffer at which the strings start — where the caller
    /// copies the argument block before calling [`finish_initial_stack`].
    pub strings_off: usize,
    /// Length of the strings: the block's length, exactly.
    pub strings_len: usize,
    /// Number of argument strings. At least 1.
    pub argc: usize,
    /// Number of environment strings.
    pub envc: usize,
    /// Number of real auxv pairs, excluding the `AT_NULL` terminator.
    pub n_auxv: usize,
}

impl FrameLayout {
    /// The buffer range the argument block belongs in:
    /// `strings_off .. strings_off + strings_len`. `None` only for a layout
    /// [`plan_initial_stack`] did not produce.
    pub fn strings(&self) -> Option<core::ops::Range<usize>> {
        Some(self.strings_off..self.strings_off.checked_add(self.strings_len)?)
    }
}

/// Where the builder placed the frame it just wrote.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InitialStack {
    /// Virtual address the frame begins at — the value `sp` must hold at entry,
    /// pointing at `argc`. 16-byte aligned.
    pub sp: u64,
    /// Bytes written, starting at `buf[0]`. `buf[0]` corresponds to VA [`Self::sp`].
    pub len: usize,
    /// VA of the NUL-terminated `argv[0]` string within the frame — the value
    /// stored in the `argv[0]` slot.
    pub argv0_va: u64,
    /// The `argc` the frame carries.
    pub argc: usize,
    /// The number of environment strings the frame carries.
    pub envc: usize,
}

/// Decide the geometry of a frame for a process starting at `stack_top`, from
/// the counts alone. Writes nothing and reads no string.
///
/// `block_len`, `argc` and `envc` are taken in the types the `SYS_EXEC` payload
/// carries them in, unvalidated: this is where they are judged. `buf_len` is
/// the length of the buffer the frame will be built in, and `n_auxv` the number
/// of real auxv pairs [`finish_initial_stack`] will be given.
///
/// Refusals, in the order they are tested:
///
///   - [`FrameError::Caller`] — `stack_top` is not [`STACK_ALIGN`]-aligned (the
///     frame's own alignment is derived from it, so a misaligned top cannot
///     yield an aligned `sp`);
///   - [`FrameError::Invalid`] — `argc < 1` or `envc < 0`;
///   - [`FrameError::TooBig`] — `block_len` exceeds [`PM_EXEC_ARGS_MAX`];
///   - [`FrameError::Invalid`] — `block_len < argc + envc`: every string costs
///     at least its NUL, so such a block cannot hold that many, and counts
///     large enough to trouble the arithmetic below end here;
///   - [`FrameError::TooBig`] — the frame is longer than [`INITIAL_STACK_MAX`]
///     or than `buf_len`, or `stack_top` is too low to hold it.
pub fn plan_initial_stack(
    buf_len: usize,
    stack_top: u64,
    block_len: u64,
    argc: i32,
    envc: i32,
    n_auxv: usize,
) -> Result<FrameLayout, FrameError> {
    use FrameError::{Caller, Invalid, TooBig};

    if !stack_top.is_multiple_of(STACK_ALIGN as u64) {
        return Err(Caller);
    }
    if argc < 1 || envc < 0 {
        return Err(Invalid);
    }
    let argc = usize::try_from(argc).map_err(|_| Invalid)?;
    let envc = usize::try_from(envc).map_err(|_| Invalid)?;
    if block_len > PM_EXEC_ARGS_MAX as u64 {
        return Err(TooBig);
    }
    let strings_len = usize::try_from(block_len).map_err(|_| TooBig)?;
    let n_strings = argc.checked_add(envc).ok_or(Invalid)?;
    if strings_len < n_strings {
        return Err(Invalid);
    }

    // Everything beneath the strings: `argc`, the two vectors with a NULL
    // after each, the caller's auxv pairs and the AT_NULL terminator.
    let strings_off = vectors_len(argc, envc, n_auxv).ok_or(TooBig)?;
    let unpadded = strings_off.checked_add(strings_len).ok_or(TooBig)?;
    // Round the whole frame up so `sp = stack_top - len` stays 16-aligned; the
    // padding lands *above* the strings, past everything the program reads.
    let len = unpadded
        .checked_next_multiple_of(STACK_ALIGN)
        .ok_or(TooBig)?;
    if len > INITIAL_STACK_MAX || len > buf_len {
        return Err(TooBig);
    }
    let sp = stack_top.checked_sub(len as u64).ok_or(TooBig)?;

    Ok(FrameLayout {
        sp,
        len,
        strings_off,
        strings_len,
        argc,
        envc,
        n_auxv,
    })
}

/// Bytes of frame beneath the strings: `argc`, `argc` pointers and a NULL,
/// `envc` pointers and a NULL, `n_auxv` pairs and the `AT_NULL` pair. `None` on
/// overflow.
fn vectors_len(argc: usize, envc: usize, n_auxv: usize) -> Option<usize> {
    let words = argc.checked_add(envc)?.checked_add(3)?;
    let auxv = n_auxv.checked_add(1)?.checked_mul(AUXV_ENTRY_LEN)?;
    words.checked_mul(WORD)?.checked_add(auxv)
}

/// Complete a frame whose strings are already in place.
///
/// `buf[layout.strings()]` must hold the argument block — the caller put it
/// there after [`plan_initial_stack`]. This validates those bytes and then
/// writes the rest of `buf[..layout.len]` around them: `argc`, a pointer to
/// each string, the two NULL terminators, `auxv` verbatim in the given order,
/// the `AT_NULL` pair, and zeroes over the padding above the strings. Bytes
/// past `layout.len` are not touched.
///
/// Refusals:
///
///   - [`FrameError::Invalid`] — the block does not end on a NUL, or does not
///     hold exactly `argc + envc` NULs. An empty string is legal, so `""`
///     arguments and environment entries pass. Tested before anything is
///     written;
///   - [`FrameError::Caller`] — `layout` does not fit `buf`, does not match
///     `auxv.len()`, or is not one [`plan_initial_stack`] could have returned.
pub fn finish_initial_stack(
    buf: &mut [u8],
    layout: &FrameLayout,
    auxv: &[(u64, u64)],
) -> Result<InitialStack, FrameError> {
    use FrameError::{Caller, Invalid};

    // The layout's fields are public, so nothing about it is taken on trust:
    // the vectors must end exactly where it says the strings begin, or the
    // writes below could land on the block.
    if auxv.len() != layout.n_auxv
        || vectors_len(layout.argc, layout.envc, layout.n_auxv) != Some(layout.strings_off)
    {
        return Err(Caller);
    }
    let strings_end = layout.strings().ok_or(Caller)?.end;
    if strings_end > layout.len {
        return Err(Caller);
    }
    let n_strings = layout.argc.checked_add(layout.envc).ok_or(Caller)?;

    let frame = buf.get_mut(..layout.len).ok_or(Caller)?;
    let (vectors, rest) = frame
        .split_at_mut_checked(layout.strings_off)
        .ok_or(Caller)?;
    let (strings, padding) = rest
        .split_at_mut_checked(layout.strings_len)
        .ok_or(Caller)?;

    // The block is `argc + envc` strings, each ended by its NUL, and nothing
    // else: so it ends on a NUL and holds exactly that many.
    if strings.last() != Some(&0) {
        return Err(Invalid);
    }
    if strings.iter().filter(|&&b| b == 0).count() != n_strings {
        return Err(Invalid);
    }

    // Zero first: the argv/envp NULLs and the AT_NULL pair are holes this fill
    // leaves correct, and the padding must not carry kernel-stack bytes out.
    vectors.fill(0);
    padding.fill(0);
    wr_u64(vectors, 0, layout.argc as u64).ok_or(Caller)?;

    let strings_va = layout
        .sp
        .checked_add(layout.strings_off as u64)
        .ok_or(Caller)?;
    // One pointer per string. String `n` starts where string `n - 1`'s NUL
    // ended; the environment's slots sit one word further on than a plain
    // count would put them, past the argv NULL.
    let mut start = 0usize;
    let mut n = 0usize;
    for (i, &b) in strings.iter().enumerate() {
        if b != 0 {
            continue;
        }
        let slot = if n < layout.argc {
            n.checked_add(1)
        } else {
            n.checked_add(2)
        }
        .and_then(|w| w.checked_mul(WORD))
        .ok_or(Caller)?;
        let va = strings_va.checked_add(start as u64).ok_or(Caller)?;
        wr_u64(vectors, slot, va).ok_or(Caller)?;
        start = i.checked_add(1).ok_or(Caller)?;
        n = n.checked_add(1).ok_or(Caller)?;
    }

    let auxv_off = n_strings
        .checked_add(3)
        .and_then(|w| w.checked_mul(WORD))
        .ok_or(Caller)?;
    for (i, &(a_type, a_val)) in auxv.iter().enumerate() {
        let off = i
            .checked_mul(AUXV_ENTRY_LEN)
            .and_then(|o| o.checked_add(auxv_off))
            .ok_or(Caller)?;
        wr_u64(vectors, off, a_type).ok_or(Caller)?;
        wr_u64(vectors, off.checked_add(WORD).ok_or(Caller)?, a_val).ok_or(Caller)?;
    }
    // The (AT_NULL, 0) pair, the last 16 bytes of `vectors` — already zero.

    Ok(InitialStack {
        sp: layout.sp,
        len: layout.len,
        argv0_va: strings_va,
        argc: layout.argc,
        envc: layout.envc,
    })
}

/// Build the **legacy** frame for a process starting at `stack_top`: one
/// argument, `argv0`, and an empty environment — what an exec with no argument
/// block gets.
///
/// Writes the frame into `buf[..len]`, where `buf[0]` corresponds to the
/// returned `sp` and `sp + len == stack_top`; `auxv` is emitted verbatim, in
/// the given order, before the `AT_NULL` terminator. It is
/// [`plan_initial_stack`] and [`finish_initial_stack`] over the one-string
/// block `argv0\0`, and its output is byte-identical to the builder that
/// predates blocks.
///
/// Refuses — writing nothing on the first two — when:
///
///   - `argv0` is empty ([`FrameError::Invalid`]). A block may hold an empty
///     string, but this name is also the process's, and an exec has one;
///   - the plan is refused: a misaligned `stack_top`, or a frame that does not
///     fit `buf`, [`INITIAL_STACK_MAX`] or the space below `stack_top`;
///   - `argv0` contains a NUL ([`FrameError::Invalid`]): it is stored
///     NUL-terminated, so an embedded NUL would silently truncate the name the
///     program sees. Found as a NUL count of two where one was planned.
pub fn build_initial_stack(
    buf: &mut [u8],
    stack_top: u64,
    argv0: &str,
    auxv: &[(u64, u64)],
) -> Result<InitialStack, FrameError> {
    let name = argv0.as_bytes();
    if name.is_empty() {
        return Err(FrameError::Invalid);
    }
    let block_len = name.len().checked_add(1).ok_or(FrameError::TooBig)?;
    let layout = plan_initial_stack(buf.len(), stack_top, block_len as u64, 1, 0, auxv.len())?;

    let strings = layout
        .strings()
        .and_then(|r| buf.get_mut(r))
        .ok_or(FrameError::Caller)?;
    let (terminator, body) = strings.split_last_mut().ok_or(FrameError::Caller)?;
    if body.len() != name.len() {
        return Err(FrameError::Caller);
    }
    body.copy_from_slice(name);
    *terminator = 0;

    finish_initial_stack(buf, &layout, auxv)
}

/// Store one native-endian `u64` at `off`, or `None` if it would not fit.
///
/// Native rather than explicitly little-endian: this is a *memory image* built
/// for the process that will read it back with ordinary loads, not a file or
/// wire format (contrast the ELF loader's `from_le_bytes`).
fn wr_u64(buf: &mut [u8], off: usize, v: u64) -> Option<()> {
    let end = off.checked_add(8)?;
    buf.get_mut(off..end)?.copy_from_slice(&v.to_ne_bytes());
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The auxv the kernel builds for an image whose header table is mapped:
    /// all four pairs. The stack top is an arbitrary aligned one.
    const TOP: u64 = 0x0020_0000;
    const AUXV: [(u64, u64); 4] = [
        (AT_PHDR, 0x0010_0040),
        (AT_PHNUM, 3),
        (AT_PHENT, 56),
        (AT_PAGESZ, 4096),
    ];

    fn rd_u64(buf: &[u8], off: usize) -> u64 {
        u64::from_ne_bytes(buf[off..off + 8].try_into().unwrap())
    }

    /// What the kernel does with a block, minus the user copy: plan, put the
    /// block where the plan says, finish.
    fn build_block(
        buf: &mut [u8],
        stack_top: u64,
        block: &[u8],
        argc: i32,
        envc: i32,
        auxv: &[(u64, u64)],
    ) -> Result<InitialStack, FrameError> {
        let layout = plan_initial_stack(
            buf.len(),
            stack_top,
            block.len() as u64,
            argc,
            envc,
            auxv.len(),
        )?;
        buf[layout.strings().unwrap()].copy_from_slice(block);
        finish_initial_stack(buf, &layout, auxv)
    }

    /// The NUL-terminated string at VA `va` of a frame built at `sp`.
    fn str_at(buf: &[u8], sp: u64, va: u64) -> &[u8] {
        let off = (va - sp) as usize;
        let len = buf[off..].iter().position(|&b| b == 0).unwrap();
        &buf[off..off + len]
    }

    #[test]
    fn layout_is_exactly_the_sysv_frame() {
        let mut buf = [0xAAu8; INITIAL_STACK_MAX];
        let f = build_initial_stack(&mut buf, TOP, "worker", &AUXV).unwrap();

        // 32 head + 5 auxv pairs (4 real + AT_NULL) + "worker\0" = 119 -> 128.
        assert_eq!(f.len, 128);
        assert_eq!(f.sp, TOP - 128);
        assert_eq!(f.sp + f.len as u64, TOP);

        assert_eq!(rd_u64(&buf, 0), 1, "argc");
        assert_eq!(rd_u64(&buf, 8), f.argv0_va, "argv[0]");
        assert_eq!(rd_u64(&buf, 16), 0, "argv NULL");
        assert_eq!(rd_u64(&buf, 24), 0, "envp NULL");

        for (i, &(a_type, a_val)) in AUXV.iter().enumerate() {
            assert_eq!(rd_u64(&buf, 32 + i * 16), a_type, "auxv[{i}].a_type");
            assert_eq!(rd_u64(&buf, 32 + i * 16 + 8), a_val, "auxv[{i}].a_val");
        }
        // The terminator, then the string right after it.
        assert_eq!(rd_u64(&buf, 32 + 4 * 16), AT_NULL);
        assert_eq!(rd_u64(&buf, 32 + 4 * 16 + 8), 0);
        assert_eq!(&buf[112..119], b"worker\0");
    }

    #[test]
    fn argv0_pointer_addresses_the_string_in_the_frame() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        let f = build_initial_stack(&mut buf, TOP, "worker", &AUXV).unwrap();

        // The stored pointer is a VA; its offset into the frame must index the
        // NUL-terminated name. An off-by-one here is what the boot marker catches.
        let off = (f.argv0_va - f.sp) as usize;
        assert_eq!(&buf[off..off + 7], b"worker\0");
        assert_eq!(rd_u64(&buf, 8), f.sp + off as u64);
    }

    #[test]
    fn sp_is_16_aligned_for_every_name_length() {
        // AAPCS64 requires it at entry, and SCTLR_EL1.SA0 makes a violation an
        // EL0 alignment abort — so this must hold whatever the name rounds to.
        for len in 1..=EXEC_NAME_LEN {
            let name = "w".repeat(len);
            let mut buf = [0u8; INITIAL_STACK_MAX];
            let f = build_initial_stack(&mut buf, TOP, &name, &AUXV).unwrap();
            assert_eq!(f.sp % STACK_ALIGN as u64, 0, "len={len}");
            assert_eq!(f.len % STACK_ALIGN, 0, "len={len}");
        }
    }

    #[test]
    fn padding_and_holes_are_zeroed_over_dirty_memory() {
        let mut buf = [0xFFu8; INITIAL_STACK_MAX];
        let f = build_initial_stack(&mut buf, TOP, "worker", &AUXV).unwrap();
        // Everything past the name up to the frame end is padding.
        assert!(buf[119..f.len].iter().all(|&b| b == 0));
        // ...and nothing was written past the frame.
        assert!(buf[f.len..].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn auxv_is_at_null_terminated_even_when_empty() {
        let mut buf = [0xFFu8; INITIAL_STACK_MAX];
        let f = build_initial_stack(&mut buf, TOP, "w", &[]).unwrap();
        assert_eq!(rd_u64(&buf, 32), AT_NULL);
        assert_eq!(rd_u64(&buf, 40), 0);
        assert_eq!(f.argv0_va, f.sp + 48);
        assert_eq!(&buf[48..50], b"w\0");
    }

    #[test]
    fn auxv_order_is_preserved_verbatim() {
        // The kernel picks the order so the trace and these tests are stable;
        // the builder must not sort or reorder.
        let reversed: [(u64, u64); 4] = [AUXV[3], AUXV[2], AUXV[1], AUXV[0]];
        let mut buf = [0u8; INITIAL_STACK_MAX];
        build_initial_stack(&mut buf, TOP, "worker", &reversed).unwrap();
        for (i, &(a_type, _)) in reversed.iter().enumerate() {
            assert_eq!(rd_u64(&buf, 32 + i * 16), a_type);
        }
    }

    #[test]
    fn rejects_a_buffer_too_small_for_the_frame() {
        let mut exact = [0u8; 128];
        assert!(build_initial_stack(&mut exact, TOP, "worker", &AUXV).is_ok());
        let mut one_short = [0xFFu8; 127];
        assert_eq!(
            build_initial_stack(&mut one_short, TOP, "worker", &AUXV),
            Err(FrameError::TooBig)
        );
        // Nothing was written on the rejection.
        assert!(one_short.iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn rejects_a_misaligned_stack_top() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        assert_eq!(
            build_initial_stack(&mut buf, TOP - 8, "worker", &AUXV),
            Err(FrameError::Caller)
        );
        assert_eq!(
            build_initial_stack(&mut buf, TOP - 1, "worker", &AUXV),
            Err(FrameError::Caller)
        );
        // The same top with a block, and before the counts are even looked at:
        // it is the kernel's mistake, so it is not reported as the process's.
        assert_eq!(
            plan_initial_stack(INITIAL_STACK_MAX, TOP - 8, 0, 0, -1, 4),
            Err(FrameError::Caller)
        );
        assert_eq!(
            build_block(&mut buf, TOP + 4, b"a\0", 1, 0, &AUXV),
            Err(FrameError::Caller)
        );
    }

    #[test]
    fn rejects_an_empty_or_nul_bearing_name() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        for name in ["", "wor\0ker", "worker\0", "\0"] {
            assert_eq!(
                build_initial_stack(&mut buf, TOP, name, &AUXV),
                Err(FrameError::Invalid),
                "name={name:?}"
            );
        }
    }

    #[test]
    fn rejects_a_stack_top_too_low_to_hold_the_frame() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        for top in [0, 112] {
            assert_eq!(
                build_initial_stack(&mut buf, top, "worker", &AUXV),
                Err(FrameError::TooBig),
                "top={top}"
            );
        }
        // ...and the smallest top that does fit works.
        assert_eq!(
            build_initial_stack(&mut buf, 128, "worker", &AUXV).map(|f| f.sp),
            Ok(0)
        );
    }

    #[test]
    fn the_worst_case_legacy_frame_is_far_inside_the_ceiling() {
        // The longest name SYS_EXEC accepts, with every auxv pair: 32 + 80 + 17
        // = 129 -> 144 bytes. The ceiling is a page because of argument blocks,
        // not because of this.
        let name = "n".repeat(EXEC_NAME_LEN);
        let auxv = [(AT_PHDR, u64::MAX); MAX_AUXV];
        let mut buf = [0u8; INITIAL_STACK_MAX];
        let f = build_initial_stack(&mut buf, TOP, &name, &auxv).unwrap();
        assert_eq!(f.len, 144);
        assert_eq!((f.argc, f.envc), (1, 0));
    }

    /// The frame the pre-chunk-8 builder wrote for `("worker", AUXV)` under a
    /// stack top of `0x4000_0000`, recorded from that builder on 2026-12-23
    /// before it was generalised. Little-endian words, as on every target and
    /// host this project has.
    #[rustfmt::skip]
    const LEGACY_WORKER: [u8; 128] = [
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0xff, 0xff, 0x3f, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x38, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x77, 0x6f, 0x72, 0x6b, 0x65, 0x72, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// The same, for a full-width 16-byte name and `AT_PAGESZ` alone — the
    /// frame of an image whose header table no `PT_LOAD` maps.
    #[rustfmt::skip]
    const LEGACY_FULL_WIDTH_NAME: [u8; 96] = [
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xe0, 0xff, 0xff, 0x3f, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x61, 0x5f, 0x73, 0x69, 0x78, 0x74, 0x65, 0x65, 0x6e, 0x5f, 0x62, 0x79, 0x74, 0x65, 0x5f, 0x6e,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn the_legacy_frame_is_byte_identical_to_the_pre_block_builder() {
        // Over dirty memory, so a hole the new builder forgets to zero shows.
        let mut buf = [0xAAu8; 256];
        let f = build_initial_stack(&mut buf, 0x4000_0000, "worker", &AUXV).unwrap();
        assert_eq!((f.sp, f.len, f.argv0_va), (0x3fff_ff80, 128, 0x3fff_fff0));
        assert_eq!(&buf[..f.len], &LEGACY_WORKER[..]);
        assert!(buf[f.len..].iter().all(|&b| b == 0xAA));

        let mut buf = [0xAAu8; 256];
        let f = build_initial_stack(&mut buf, 0x4000_0000, "a_sixteen_byte_n", &AUXV[3..]).unwrap();
        assert_eq!((f.sp, f.len, f.argv0_va), (0x3fff_ffa0, 96, 0x3fff_ffe0));
        assert_eq!(&buf[..f.len], &LEGACY_FULL_WIDTH_NAME[..]);
        assert!(buf[f.len..].iter().all(|&b| b == 0xAA));
    }

    #[test]
    fn a_four_argument_one_environment_frame_word_by_word() {
        // `spawn`'s exec of `/args` (spec P10).
        let block = b"args\0one\0two\0three\0MINIXRS_PROOF=1\0";
        let mut buf = [0xAAu8; INITIAL_STACK_MAX];
        let f = build_block(&mut buf, TOP, block, 4, 1, &AUXV).unwrap();

        // argc + (4 + NULL) + (1 + NULL) words = 64, 5 auxv pairs = 80, so the
        // strings start at 144; 144 + 35 = 179 -> 192.
        assert_eq!(f.len, 192);
        assert_eq!(f.sp, TOP - 192);
        assert_eq!(f.sp % STACK_ALIGN as u64, 0);
        assert_eq!(f.sp + f.len as u64, TOP);
        assert_eq!((f.argc, f.envc), (4, 1));
        assert_eq!(f.argv0_va, f.sp + 144);

        assert_eq!(rd_u64(&buf, 0), 4, "argc");
        assert_eq!(rd_u64(&buf, 8), f.sp + 144, "argv[0]");
        assert_eq!(rd_u64(&buf, 16), f.sp + 149, "argv[1]");
        assert_eq!(rd_u64(&buf, 24), f.sp + 153, "argv[2]");
        assert_eq!(rd_u64(&buf, 32), f.sp + 157, "argv[3]");
        assert_eq!(rd_u64(&buf, 40), 0, "argv NULL");
        assert_eq!(rd_u64(&buf, 48), f.sp + 163, "envp[0]");
        assert_eq!(rd_u64(&buf, 56), 0, "envp NULL");

        // ...and each pointer, followed, reads back the string it should.
        let want: [&[u8]; 4] = [b"args", b"one", b"two", b"three"];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(str_at(&buf, f.sp, rd_u64(&buf, 8 + i * 8)), *w, "argv[{i}]");
        }
        assert_eq!(str_at(&buf, f.sp, rd_u64(&buf, 48)), b"MINIXRS_PROOF=1");

        for (i, &(a_type, a_val)) in AUXV.iter().enumerate() {
            assert_eq!(rd_u64(&buf, 64 + i * 16), a_type, "auxv[{i}].a_type");
            assert_eq!(rd_u64(&buf, 64 + i * 16 + 8), a_val, "auxv[{i}].a_val");
        }
        assert_eq!(rd_u64(&buf, 128), AT_NULL);
        assert_eq!(rd_u64(&buf, 136), 0);

        assert_eq!(&buf[144..179], &block[..]);
        assert!(buf[179..192].iter().all(|&b| b == 0), "padding zeroed");
        assert!(
            buf[192..].iter().all(|&b| b == 0xAA),
            "nothing past the frame"
        );
    }

    #[test]
    fn a_block_of_one_string_is_the_legacy_frame() {
        // The legacy frame is the block layout's argc=1/envc=0 case, not a
        // second layout: the same bytes come out either way.
        let mut legacy = [0xAAu8; 256];
        let a = build_initial_stack(&mut legacy, TOP, "worker", &AUXV).unwrap();
        let mut block = [0x55u8; 256];
        let b = build_block(&mut block, TOP, b"worker\0", 1, 0, &AUXV).unwrap();
        assert_eq!(a, b);
        assert_eq!(&legacy[..a.len], &block[..b.len]);
    }

    #[test]
    fn refuses_an_argc_below_one() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        for argc in [0, -1, i32::MIN] {
            assert_eq!(
                build_block(&mut buf, TOP, b"a\0", argc, 0, &AUXV),
                Err(FrameError::Invalid),
                "argc={argc}"
            );
        }
        // Not even with an environment string to make the NUL count come out.
        assert_eq!(
            build_block(&mut buf, TOP, b"a\0", 0, 1, &AUXV),
            Err(FrameError::Invalid)
        );
    }

    #[test]
    fn refuses_a_negative_envc() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        for envc in [-1, i32::MIN] {
            assert_eq!(
                build_block(&mut buf, TOP, b"a\0", 1, envc, &AUXV),
                Err(FrameError::Invalid),
                "envc={envc}"
            );
        }
        // argc + envc == the NUL count, with envc negative: still refused.
        assert_eq!(
            build_block(&mut buf, TOP, b"a\0", 2, -1, &AUXV),
            Err(FrameError::Invalid)
        );
    }

    #[test]
    fn refuses_a_block_with_more_nuls_than_strings() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        assert_eq!(
            build_block(&mut buf, TOP, b"a\0b\0", 1, 0, &AUXV),
            Err(FrameError::Invalid)
        );
        assert_eq!(
            build_block(&mut buf, TOP, b"a\0b\0c\0", 1, 1, &AUXV),
            Err(FrameError::Invalid)
        );
    }

    #[test]
    fn refuses_a_block_with_fewer_nuls_than_strings() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        // Long enough to hold three strings, so only the count can refuse it.
        assert_eq!(
            build_block(&mut buf, TOP, b"ab\0cd\0", 2, 1, &AUXV),
            Err(FrameError::Invalid)
        );
        // Too short to hold them at all: refused by the plan, unread.
        assert_eq!(
            plan_initial_stack(INITIAL_STACK_MAX, TOP, 2, 2, 1, 4),
            Err(FrameError::Invalid)
        );
    }

    #[test]
    fn refuses_a_block_whose_last_byte_is_not_nul() {
        let mut buf = [0u8; INITIAL_STACK_MAX];
        // Two NULs for two strings — the count is right — but the second
        // string is `b` and then a third, unterminated one trails it.
        assert_eq!(
            build_block(&mut buf, TOP, b"a\0b\0c", 2, 0, &AUXV),
            Err(FrameError::Invalid)
        );
        assert_eq!(
            build_block(&mut buf, TOP, b"a", 1, 0, &AUXV),
            Err(FrameError::Invalid)
        );
    }

    #[test]
    fn a_refused_block_leaves_the_vectors_unwritten() {
        // Validation comes before the first write: the bytes beneath the
        // strings are still what the buffer held.
        let mut buf = [0xAAu8; INITIAL_STACK_MAX];
        assert_eq!(
            build_block(&mut buf, TOP, b"a\0b\0", 1, 0, &AUXV),
            Err(FrameError::Invalid)
        );
        assert!(buf[..112].iter().all(|&b| b == 0xAA));
    }

    #[test]
    fn empty_strings_are_legal_arguments_and_environment() {
        let mut buf = [0xAAu8; INITIAL_STACK_MAX];
        // argv = {"", "", "x"}, envp = {""}.
        let f = build_block(&mut buf, TOP, b"\0\0x\0\0", 3, 1, &[]).unwrap();
        // 8 * (3 + 1 + 3) = 56, + the AT_NULL pair = 72.
        assert_eq!(f.argv0_va, f.sp + 72);
        assert_eq!(rd_u64(&buf, 0), 3);
        assert_eq!(rd_u64(&buf, 8), f.sp + 72);
        assert_eq!(rd_u64(&buf, 16), f.sp + 73);
        assert_eq!(rd_u64(&buf, 24), f.sp + 74);
        assert_eq!(rd_u64(&buf, 32), 0, "argv NULL");
        assert_eq!(rd_u64(&buf, 40), f.sp + 76, "envp[0]");
        assert_eq!(rd_u64(&buf, 48), 0, "envp NULL");
        assert_eq!(str_at(&buf, f.sp, rd_u64(&buf, 8)), b"");
        assert_eq!(str_at(&buf, f.sp, rd_u64(&buf, 24)), b"x");
        assert_eq!(str_at(&buf, f.sp, rd_u64(&buf, 40)), b"");

        // A lone empty argument is a block too — unlike the legacy name.
        let f = build_block(&mut buf, TOP, b"\0", 1, 0, &[]).unwrap();
        assert_eq!((f.argc, f.envc), (1, 0));
    }

    #[test]
    fn a_frame_of_exactly_one_page_fits_and_one_byte_more_does_not() {
        // One argument, four auxv pairs: 112 bytes beneath the strings, so a
        // 3984-byte block makes a frame of exactly INITIAL_STACK_MAX.
        let mut block = [b'a'; 3985];
        block[3983] = 0;
        let mut buf = [0xAAu8; INITIAL_STACK_MAX];
        let f = build_block(&mut buf, TOP, &block[..3984], 1, 0, &AUXV).unwrap();
        assert_eq!(f.len, INITIAL_STACK_MAX);
        assert_eq!(f.sp, TOP - INITIAL_STACK_MAX as u64);
        assert_eq!(
            buf[INITIAL_STACK_MAX - 1],
            0,
            "the last byte is the string's NUL"
        );
        assert_eq!(buf[INITIAL_STACK_MAX - 2], b'a');

        block[3983] = b'a';
        block[3984] = 0;
        assert_eq!(
            build_block(&mut buf, TOP, &block, 1, 0, &AUXV),
            Err(FrameError::TooBig)
        );
        // The ceiling is INITIAL_STACK_MAX, not the buffer: a bigger buffer
        // buys nothing.
        let mut big = [0u8; INITIAL_STACK_MAX + 64];
        assert_eq!(
            build_block(&mut big, TOP, &block, 1, 0, &AUXV),
            Err(FrameError::TooBig)
        );
    }

    #[test]
    fn the_vectors_count_against_the_page_too() {
        // 500 empty arguments: a 500-byte block, but 8 * 503 + 16 = 4040 bytes
        // of vectors beneath it -> 4540. One limit bounds the whole frame.
        let block = [0u8; 500];
        let mut buf = [0u8; INITIAL_STACK_MAX];
        assert_eq!(
            build_block(&mut buf, TOP, &block, 500, 0, &[]),
            Err(FrameError::TooBig)
        );
        // 400 of them fit: 8 * 403 + 16 + 400 = 3640 -> 3648.
        let f = build_block(&mut buf, TOP, &block[..400], 400, 0, &[]).unwrap();
        assert_eq!(f.len, 3648);
        assert_eq!(rd_u64(&buf, 8 * 400), f.argv0_va + 399, "argv[399]");
        assert_eq!(rd_u64(&buf, 8 * 401), 0, "argv NULL");
    }

    #[test]
    fn a_block_longer_than_pm_exec_args_max_is_refused_unread() {
        // The plan never sees the bytes, so this is "refused unread" by
        // construction.
        for len in [
            PM_EXEC_ARGS_MAX as u64 + 1,
            1 << 32,
            i64::MAX as u64,
            u64::MAX,
        ] {
            assert_eq!(
                plan_initial_stack(INITIAL_STACK_MAX, TOP, len, 1, 0, 4),
                Err(FrameError::TooBig),
                "len={len}"
            );
        }
        // Exactly the maximum is not refused *as a block* — but no frame can
        // hold it beside its own vectors, so the answer is the same errno.
        assert_eq!(
            plan_initial_stack(INITIAL_STACK_MAX, TOP, PM_EXEC_ARGS_MAX as u64, 1, 0, 0),
            Err(FrameError::TooBig)
        );
    }

    #[test]
    fn counts_that_would_overflow_the_arithmetic_are_refused_not_wrapped() {
        // i32::MAX pointers is 16 GiB of vector; both counts at once pass
        // u32. Neither may wrap into a small frame, or panic.
        for (argc, envc) in [(i32::MAX, 0), (1, i32::MAX), (i32::MAX, i32::MAX)] {
            for len in [1, 2, PM_EXEC_ARGS_MAX as u64] {
                assert_eq!(
                    plan_initial_stack(INITIAL_STACK_MAX, TOP, len, argc, envc, 4),
                    Err(FrameError::Invalid),
                    "argc={argc} envc={envc} len={len}"
                );
            }
            // With an over-long block as well, the block's errno wins.
            assert_eq!(
                plan_initial_stack(INITIAL_STACK_MAX, TOP, u64::MAX, argc, envc, 4),
                Err(FrameError::TooBig)
            );
        }
        // An absurd auxv count is the kernel's own, and must not wrap either.
        assert_eq!(
            plan_initial_stack(usize::MAX, TOP, 2, 1, 0, usize::MAX),
            Err(FrameError::TooBig)
        );
        assert_eq!(
            plan_initial_stack(usize::MAX, TOP, 2, 1, 0, usize::MAX / 16),
            Err(FrameError::TooBig)
        );
    }

    #[test]
    fn finish_refuses_a_layout_the_plan_did_not_make() {
        let good = plan_initial_stack(INITIAL_STACK_MAX, TOP, 2, 1, 0, 4).unwrap();
        let mut buf = [0u8; INITIAL_STACK_MAX];
        buf[good.strings().unwrap()].copy_from_slice(b"a\0");
        assert!(finish_initial_stack(&mut buf, &good, &AUXV).is_ok());

        // The fields are public, so each lie is tried: none may panic, write
        // out of range, or put a pointer on top of the strings.
        let lies = [
            FrameLayout { n_auxv: 3, ..good },
            FrameLayout { argc: 2, ..good },
            FrameLayout { envc: 1, ..good },
            FrameLayout {
                strings_off: good.strings_off - 8,
                ..good
            },
            FrameLayout {
                strings_off: usize::MAX,
                ..good
            },
            FrameLayout {
                strings_len: usize::MAX,
                ..good
            },
            FrameLayout {
                strings_len: good.len,
                ..good
            },
            FrameLayout {
                len: good.strings_off,
                ..good
            },
            FrameLayout {
                len: INITIAL_STACK_MAX + 16,
                ..good
            },
            FrameLayout {
                argc: usize::MAX,
                envc: usize::MAX,
                ..good
            },
        ];
        for lie in lies {
            assert_eq!(
                finish_initial_stack(&mut buf, &lie, &AUXV),
                Err(FrameError::Caller),
                "{lie:?}"
            );
        }
        // A different auxv than the one planned for.
        assert_eq!(
            finish_initial_stack(&mut buf, &good, &AUXV[..3]),
            Err(FrameError::Caller)
        );
        // A buffer shorter than the frame.
        assert_eq!(
            finish_initial_stack(&mut buf[..good.len - 1], &good, &AUXV),
            Err(FrameError::Caller)
        );
        // An `sp` so high the string VAs would wrap.
        let high = FrameLayout {
            sp: u64::MAX - 15,
            ..good
        };
        assert_eq!(
            finish_initial_stack(&mut buf, &high, &AUXV),
            Err(FrameError::Caller)
        );
    }

    #[test]
    fn each_refusal_has_the_errno_spec_p1_gives_it() {
        assert_eq!(FrameError::Invalid.errno(), EINVAL);
        assert_eq!(FrameError::TooBig.errno(), E2BIG);
        // A kernel bug, reported as the pre-block builder reported everything.
        assert_eq!(FrameError::Caller.errno(), E2BIG);
    }
}

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `worker` — the slice-4.7 exec target, and the slice-5.5 exec-ABI probe.
//!
//! A tiny freestanding EL0 program that is *not* a boot server: it is packed
//! into the boot-image archive only so `SYS_EXEC` can resolve it by name, and it
//! is never loaded at boot (`kernel/build.rs` tags its MXBI record with
//! `com::EXEC_ONLY_PROC_NR`). PM's `handle_exec` selects it; the kernel loads it
//! into a forked child's fresh address space, replacing the child's image.
//!
//! Since EL0 has no console, the worker proves it ran through observable IPC: a
//! few `PM_GETPID` round-trips (visible as `[ipc] caller=<child nr> target=0x0`,
//! returning the child's preserved pid) followed by `PM_EXIT`, which tears it
//! down so the parent's `wait()` reaps it and the
//! rotation's next round recycles the slot.
//!
//! ## The exec ABI probe (slice 5.5)
//!
//! `SYS_EXEC` now hands a new image a real SysV/Linux initial stack so musl's
//! crt can run unpatched. A kernel `[exec]` trace only says the kernel *thinks*
//! it wrote that frame — so the worker reads its own `sp` and checks the frame
//! byte for byte ([`validate`]). That is what [`_start`] is `naked` for: a
//! prologue would perturb `sp` before Rust could see it, and taking the value in
//! `x0` from the kernel would prove nothing about `SP_EL0`.
//!
//! The verdict travels out as the **exit status**, not as a console line: the
//! worker runs once per round of the battery's fork rotation
//! (`userland/battery`), and a status is something its parent can check where
//! a line is only printed. The battery checks every worker's status and
//! reports the first one's as the `exec stack` line.
//! A failure additionally writes to fd 2 directly — belt and braces, since the
//! status path could itself be what broke.
//!
//! Built as a freestanding aarch64 ELF (`userland/worker/user.ld`, which uses the
//! `FILEHDR PHDRS` idiom so the first `PT_LOAD` covers the ELF header and the
//! kernel has an `AT_PHDR` to report). It uses `minixrs-ipc` directly — no
//! `server-rt`/SEF, because it is a plain user program, not a server. The
//! `_start` shim and panic handler are gated to `not(test)`.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

use minixrs_ipc::ipc_sendrec;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    PM_EXIT, PM_GETPID, VFS_BUF_OFF, VFS_FD_OFF, VFS_LEN_OFF, VFS_WRITE,
};
use minixrs_kernel_shared::com::{PM_PROC_NR, VFS_PROC_NR, boot_endpoint};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::execstack::{
    AT_NULL, AT_PAGESZ, AT_PHDR, AT_PHENT, AT_PHNUM, EXEC_STACK_PROBE_PASS, STACK_ALIGN,
};
use minixrs_kernel_shared::message::USER_PAGE_SIZE;

/// Number of observable `PM_GETPID` round-trips before exiting — enough to make
/// the worker's activity unmistakable in the boot trace without flooding it.
const GETPID_ROUNDS: usize = 3;

/// Standard error, pre-opened by VFS to the console.
const STDERR: i32 = 2;

/// What `argv[0]` may say — the names this image can legitimately be exec'd
/// under. The kernel copies the `SYS_EXEC` name field into the frame, so this
/// checks the exact bytes it wrote, which is the point of the probe.
///
/// Six entries, not one, and the others are not hypothetical. Since slice 5.6
/// the exec target is named by the caller (the battery's `ROTATION`), and when
/// the musl sysroot is absent `kernel/build.rs` packs **this** ELF under the
/// names of the C programs — `hello`, `fileio` (since pre-Phase-6 chunk 5),
/// `args` (since pre-Phase-7 chunk 7), `spawn` (since pre-Phase-7 chunk 8,
/// exec'd by the battery once, after its rotation) and `fds` (since slice 7.1,
/// exec'd twice after the rotation; see [`ARGV_NAME`]) — as its fallback, so
/// the same binary really does run under any of the six.
/// Hardcoding `worker` made that fallback print `stack FAIL`, which is on the
/// forbidden list: a missing sysroot would have looked like a broken exec ABI.
/// Every row of `kernel/build.rs`'s `C_PROGRAMS` needs its name here.
const ARGV0_NAMES: [&[u8]; 6] = [b"worker", b"hello", b"fileio", b"args", b"spawn", ARGV_NAME];

/// The one name this image is exec'd under **with an argument block**: the
/// battery's `fd.cloexec` probe (slice 7.1) execs `/bin/fds` as `fds check
/// +<kept> -<gone> -<gone>`, and in the sysroot-absent fallback `/bin/fds` is this
/// ELF. Under this name, and no other, [`validate`] accepts an `argc` above 1
/// and walks the vectors by it; without that the fallback boot would print
/// `stack FAIL` and `fd.cloexec FAIL`, both forbidden, for a frame that is
/// exactly what the caller asked for. Every other name keeps the strict check:
/// nothing execs them with arguments, so an `argc` that is not 1 there is a
/// kernel that built the wrong frame.
const ARGV_NAME: &[u8] = b"fds";

/// The most arguments [`validate`] will walk under [`ARGV_NAME`]. Above what
/// the one caller sends (5) and small enough that the vectors stay inside the
/// frame's one page.
const ARGV_MAX: u64 = 16;

/// Link base of this image (`user.ld`). `AT_PHDR` must point into the first
/// `PT_LOAD`, whose `p_vaddr` is exactly this.
const LOAD_BASE: u64 = 0x0010_0000;

/// `PT_LOAD`, the `p_type` of the segment `AT_PHDR` must describe.
const PT_LOAD: u32 = 1;

/// Bytes per ELF64 program header — what `AT_PHENT` must report.
const PHENT: u64 = 56;

/// Upper bound on the auxv scan. The frame the kernel builds carries four real
/// pairs; a bound well above that keeps a corrupt, unterminated vector from
/// walking off the stack page instead of being reported.
const AUXV_SCAN_MAX: usize = 16;

/// ELF entry point. `SYS_EXEC` primes `SP_EL0` to point at the initial stack
/// frame it built, so `_start` hands `sp` straight to [`main`] and dives into
/// Rust without setting up a stack itself.
///
/// Naked on purpose: an ordinary function's prologue may adjust `sp` before the
/// body runs, and reading a perturbed value would prove nothing about what the
/// kernel handed over. `mov x0, sp` is the first instruction the process
/// executes.
#[cfg(all(not(test), target_arch = "aarch64"))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
#[unsafe(naked)]
pub extern "C" fn _start() -> ! {
    core::arch::naked_asm!(
        "mov x0, sp",
        "b {main}",
        main = sym main,
    )
}

/// Non-aarch64 fallback so the crate stays `cargo check --workspace`-able on the
/// host (CI's blocking clippy job runs on x86_64). The worker only ever runs at
/// EL0 on aarch64; calling this off-target is a build-configuration bug. It
/// still calls [`main`] so the real entry path stays type-checked rather than
/// becoming dead code.
#[cfg(all(not(test), not(target_arch = "aarch64")))]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    main(0)
}

#[cfg_attr(test, allow(dead_code))]
extern "C" fn main(sp: u64) -> ! {
    let pm = boot_endpoint(PM_PROC_NR);

    // Check the frame first, while nothing has run that could disturb it.
    let verdict = validate(sp);
    if verdict != 0 {
        // The status path is the primary channel; this line is the backup, for
        // the case where the status path is itself what regressed.
        let vfs = boot_endpoint(VFS_PROC_NR);
        vfs_write(vfs, STDERR, b"minix.rs worker: stack FAIL\n");
    }

    // Prove the new image is running: a few getpid round-trips. PM replies with
    // this proc's preserved pid (exec keeps the fork child's identity).
    for _ in 0..GETPID_ROUNDS {
        let mut msg = Message {
            m_source: 0,
            m_type: PM_GETPID,
            payload: [0u8; 96],
        };
        let _ = ipc_sendrec(pm, &mut msg);
    }

    // exit(status): `EXEC_STACK_PROBE_PASS` when the frame checked out, else the
    // number of the first failing check. A *positive* pass value on purpose —
    // dying before this point leaves the zombie's status at 0, which must not be
    // readable as success. PM encodes it as `W_EXITCODE` and hands it to whoever
    // `wait()`s — the battery, which checks each and reports the first worker's.
    // PM tears us down
    // via SYS_EXIT rather than replying, so this SENDREC never returns.
    let status = if verdict == 0 {
        EXEC_STACK_PROBE_PASS
    } else {
        verdict
    };
    let mut msg = Message {
        m_source: 0,
        m_type: PM_EXIT,
        payload: [0u8; 96],
    };
    msg.payload[0..4].copy_from_slice(&status.to_ne_bytes());
    let _ = ipc_sendrec(pm, &mut msg);

    // Unreachable: PM never replies to a dead child.
    loop {
        core::hint::spin_loop()
    }
}

/// Check the SysV initial stack frame `SYS_EXEC` built, reading it off the real
/// `sp`.
///
/// Returns `0` when every check passes, else the **1-based number of the first
/// failing check** — which [`main`] turns into the exit status (a pass becomes
/// [`EXEC_STACK_PROBE_PASS`], never 0), so a boot log says not just that the
/// frame was wrong but which property broke:
///
/// 1. `sp` is 16-byte aligned (AAPCS64 at entry; `SCTLR_EL1.SA0` would otherwise
///    make the first stack access an alignment abort).
/// 2. `argc == 1` — or, under [`ARGV_NAME`] alone, anything from 1 to
///    [`ARGV_MAX`], since that name is exec'd with arguments.
/// 3. `argv[0]` is the NUL-terminated exec name — the pointer *and* the bytes,
///    so an off-by-one on the string's VA is caught.
/// 4. `argv` is NULL-terminated: the word after its `argc` pointers is 0.
/// 5. `envp` is empty (its NULL sits immediately after `argv`'s).
/// 6. `AT_PAGESZ` is the page size — musl copies this into `libc.page_size`.
/// 7. `AT_PHENT`/`AT_PHNUM` are sane and `AT_PHDR` really points at this image's
///    program headers (the first is a `PT_LOAD` at the link base) — what
///    `__init_tls` walks.
/// 8. The auxv terminates with `AT_NULL`.
#[cfg_attr(test, allow(dead_code))]
fn validate(sp: u64) -> i32 {
    if !sp.is_multiple_of(STACK_ALIGN as u64) {
        return 1;
    }
    // SAFETY (this call and every one below): `sp` is the stack pointer the
    // kernel installed, pointing at a frame it wrote into this process's own
    // mapped stack page, and the check above proved it 16-aligned — hence
    // 8-aligned, which is what each `u64` read here needs. The frame is at most
    // a few hundred bytes and every offset read below lies within it, so all of
    // these are reads of mapped, readable memory.
    let argc = unsafe { rd_u64(sp) };
    if argc == 0 || argc > ARGV_MAX {
        return 2;
    }
    let argv0 = unsafe { rd_u64(sp + 8) };
    // SAFETY: as for the name check below, which this one precedes only so
    // that a frame with arguments is refused as check 2, not as check 4.
    if argc != 1 && !unsafe { str_eq(argv0, ARGV_NAME) } {
        return 2;
    }
    // SAFETY: `argv0` is the frame's argv[0] pointer, which the kernel aimed at
    // the NUL-terminated name it wrote above the vectors; `str_eq` bounds its
    // own walk. Matching any legal name still proves the exact bytes.
    if !ARGV0_NAMES
        .iter()
        .any(|want| unsafe { str_eq(argv0, want) })
    {
        return 3;
    }
    // `argc` is 1 for every name but one, and then these are the offsets they
    // always were: 16, 24 and 32.
    let argv_end = sp + 8 + argc * 8;
    if unsafe { rd_u64(argv_end) } != 0 {
        return 4;
    }
    if unsafe { rd_u64(argv_end + 8) } != 0 {
        return 5;
    }

    let auxv = argv_end + 16;
    if unsafe { auxv_get(auxv, AT_PAGESZ) } != Some(USER_PAGE_SIZE) {
        return 6;
    }
    if !unsafe { phdrs_are_readable(auxv) } {
        return 7;
    }
    if !unsafe { auxv_terminated(auxv) } {
        return 8;
    }
    0
}

/// Does `AT_PHDR` point at this image's program header table?
///
/// Checked against what the linker script pins rather than merely "some pointer
/// is present": `AT_PHENT` is ELF64's 56, `AT_PHNUM` is non-zero, and the first
/// entry at `AT_PHDR` is a `PT_LOAD` whose `p_vaddr` is the link base. That last
/// read is the real assertion — it dereferences the VA the kernel reported, so
/// it fails if the headers are not actually mapped there.
///
/// SAFETY: `auxv` addresses the frame's auxiliary vector (see [`validate`]). The
/// `AT_PHDR` dereference is guarded by the kernel's own contract: it emits
/// `AT_PHDR` only for a `PT_LOAD` whose file range covers the header table, so
/// the VA is inside a mapped segment of this image.
unsafe fn phdrs_are_readable(auxv: u64) -> bool {
    let (Some(phdr), Some(phent), Some(phnum)) = (
        unsafe { auxv_get(auxv, AT_PHDR) },
        unsafe { auxv_get(auxv, AT_PHENT) },
        unsafe { auxv_get(auxv, AT_PHNUM) },
    ) else {
        return false;
    };
    if phent != PHENT || phnum == 0 || !phdr.is_multiple_of(8) {
        return false;
    }
    // Elf64_Phdr: p_type at +0 (u32), p_vaddr at +16 (u64).
    unsafe { rd_u32(phdr) == PT_LOAD && rd_u64(phdr + 16) == LOAD_BASE }
}

/// Value of `want` in the auxiliary vector at `auxv`, or `None`.
///
/// SAFETY: `auxv` must address the frame's auxiliary vector; see [`validate`].
unsafe fn auxv_get(auxv: u64, want: u64) -> Option<u64> {
    for i in 0..AUXV_SCAN_MAX {
        let at = auxv + (i as u64) * 16;
        let a_type = unsafe { rd_u64(at) };
        if a_type == AT_NULL {
            return None;
        }
        if a_type == want {
            return Some(unsafe { rd_u64(at + 8) });
        }
    }
    None
}

/// Does the auxiliary vector at `auxv` terminate with `AT_NULL`?
///
/// SAFETY: `auxv` must address the frame's auxiliary vector; see [`validate`].
unsafe fn auxv_terminated(auxv: u64) -> bool {
    (0..AUXV_SCAN_MAX).any(|i| unsafe { rd_u64(auxv + (i as u64) * 16) } == AT_NULL)
}

/// Is the NUL-terminated string at `va` exactly `want`?
///
/// SAFETY: `va` must be a readable VA holding a NUL-terminated string; here it
/// is the `argv[0]` pointer out of the kernel-built frame, which points into
/// that same frame.
unsafe fn str_eq(va: u64, want: &[u8]) -> bool {
    for (i, &b) in want.iter().enumerate() {
        if unsafe { rd_u8(va + i as u64) } != b {
            return false;
        }
    }
    unsafe { rd_u8(va + want.len() as u64) == 0 }
}

/// SAFETY: `va` must be an 8-aligned, mapped, readable address.
unsafe fn rd_u64(va: u64) -> u64 {
    unsafe { core::ptr::read_volatile(va as *const u64) }
}

/// SAFETY: `va` must be a 4-aligned, mapped, readable address.
unsafe fn rd_u32(va: u64) -> u32 {
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

/// SAFETY: `va` must be a mapped, readable address.
unsafe fn rd_u8(va: u64) -> u8 {
    unsafe { core::ptr::read_volatile(va as *const u8) }
}

/// `write(fd, buf, buf.len())` through VFS — the slice-5.4 path.
///
/// The buffer travels as a raw address in the worker's own address space: a user
/// process holds no grant table, and VFS is what turns the address into a magic
/// grant naming this process (taken from the kernel-stamped `m_source`, never
/// from the payload). Best-effort — the exit status is the primary channel.
#[cfg_attr(test, allow(dead_code))]
fn vfs_write(vfs: Endpoint, fd: i32, buf: &[u8]) {
    let mut m = Message {
        m_source: 0,
        m_type: VFS_WRITE,
        payload: [0u8; 96],
    };
    m.payload[VFS_FD_OFF..VFS_FD_OFF + 4].copy_from_slice(&fd.to_ne_bytes());
    m.payload[VFS_LEN_OFF..VFS_LEN_OFF + 4].copy_from_slice(&(buf.len() as i32).to_ne_bytes());
    m.payload[VFS_BUF_OFF..VFS_BUF_OFF + 8]
        .copy_from_slice(&(buf.as_ptr() as usize as u64).to_ne_bytes());
    let _ = ipc_sendrec(vfs, &mut m);
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame as `SYS_EXEC` lays it out, in host memory: `argc`, the `argv`
    /// pointers and their NULL, `envp`'s NULL, an auxiliary vector, a program
    /// header for `AT_PHDR` to point at, and the strings. `u64` words, so the
    /// base is 8-aligned; the frame starts at whichever of the first two
    /// words is 16-aligned.
    struct Frame {
        words: [u64; 48],
        strings: [u8; 64],
        at: usize,
    }

    impl Frame {
        /// Build the frame for `args` (the first is `argv[0]`), with `envc`
        /// environment pointers ahead of `envp`'s NULL.
        fn new(args: &[&[u8]], envc: usize) -> Box<Self> {
            let mut f = Box::new(Frame {
                words: [0; 48],
                strings: [0; 64],
                at: 0,
            });
            let base = f.words.as_ptr() as u64;
            f.at = if base.is_multiple_of(16) { 0 } else { 1 };
            let strings = f.strings.as_ptr() as u64;
            // The program header lives at the top of the word array.
            let phdr_at = 40;
            f.words[phdr_at] = u64::from(PT_LOAD);
            f.words[phdr_at + 2] = LOAD_BASE;
            let phdr = base + (phdr_at as u64) * 8;

            let mut w = f.at;
            f.words[w] = args.len() as u64;
            w += 1;
            let mut s = 0;
            for arg in args {
                f.strings[s..s + arg.len()].copy_from_slice(arg);
                f.words[w] = strings + s as u64;
                s += arg.len() + 1;
                w += 1;
            }
            w += 1; // argv's NULL
            for _ in 0..envc {
                f.words[w] = strings; // any string will do
                w += 1;
            }
            w += 1; // envp's NULL
            for (a_type, a_val) in [
                (AT_PAGESZ, USER_PAGE_SIZE),
                (AT_PHDR, phdr),
                (AT_PHENT, PHENT),
                (AT_PHNUM, 1),
                (AT_NULL, 0),
            ] {
                f.words[w] = a_type;
                f.words[w + 1] = a_val;
                w += 2;
            }
            assert!(w <= phdr_at);
            f
        }

        fn sp(&self) -> u64 {
            self.words.as_ptr() as u64 + (self.at as u64) * 8
        }
    }

    #[test]
    fn every_name_passes_with_one_argument() {
        for name in ARGV0_NAMES {
            assert_eq!(validate(Frame::new(&[name], 0).sp()), 0);
        }
    }

    #[test]
    fn a_name_this_image_is_never_given_is_check_3() {
        assert_eq!(validate(Frame::new(&[b"sh"], 0).sp()), 3);
        // A prefix and an extension of a real name are not the name.
        assert_eq!(validate(Frame::new(&[b"fd"], 0).sp()), 3);
        assert_eq!(validate(Frame::new(&[b"fdsx"], 0).sp()), 3);
    }

    #[test]
    fn arguments_are_accepted_under_fds_and_under_nothing_else() {
        let block: [&[u8]; 5] = [b"fds", b"check", b"+3", b"-4", b"-5"];
        assert_eq!(validate(Frame::new(&block, 0).sp()), 0);
        for name in ARGV0_NAMES {
            if name == ARGV_NAME {
                continue;
            }
            assert_eq!(validate(Frame::new(&[name, b"check"], 0).sp()), 2);
        }
    }

    #[test]
    fn an_argc_of_zero_or_past_the_walk_is_check_2() {
        let f = Frame::new(&[b"fds"], 0);
        let sp = f.sp();
        // SAFETY: `sp` addresses the first word of the frame `f` owns.
        unsafe { core::ptr::write_volatile(sp as *mut u64, 0) };
        assert_eq!(validate(sp), 2);
        unsafe { core::ptr::write_volatile(sp as *mut u64, ARGV_MAX + 1) };
        assert_eq!(validate(sp), 2);
    }

    #[test]
    fn the_vectors_are_walked_by_argc() {
        // An `argc` one short of the pointers present: the word where argv's
        // NULL should be is a pointer.
        let f = Frame::new(&[b"fds", b"check", b"+3"], 0);
        let sp = f.sp();
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(sp as *mut u64, 2) };
        assert_eq!(validate(sp), 4);
        // An environment is check 5, with arguments and without.
        assert_eq!(validate(Frame::new(&[b"fds", b"check"], 1).sp()), 5);
        assert_eq!(validate(Frame::new(&[b"worker"], 1).sp()), 5);
    }

    #[test]
    fn a_misaligned_stack_pointer_is_check_1() {
        assert_eq!(validate(Frame::new(&[b"worker"], 0).sp() + 8), 1);
    }
}

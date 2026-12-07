// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs TTY driver — the console: transmit since slice 5.3 (decision D1),
//! receive since slice 6.5, a screen as well as the serial line since slice 6.7,
//! a keyboard as well as the serial line since slice 6.8.
//!
//! The first user-space *driver* in minix.rs, and the first EL0-originated text on
//! the serial line. Everything before it either came from the kernel's own PL011
//! writer or rode the `SYS_DIAGCTL` debug channel — which is deliberately a debug
//! channel, not stdio.
//!
//! TTY owns the PL011 and serves [`CDEV_WRITE`] and [`CDEV_READ`]. For a write a
//! client grants it a read-only view of a buffer, sends the grant id, and TTY
//! pulls the bytes across with `SYS_SAFECOPY` before transmitting them. Slice 5.4
//! puts VFS's fd 1 and 2 on top of this; slice 5.6's musl `printf` rides the same
//! rails. For a read the grant is writable and the copy runs the other way, out
//! of the input ring (`input.rs`). Two sources fill that ring: the PL011's
//! receive interrupt (`irq.rs`) and, since slice 6.8, the keyboard — whose
//! bytes TTY fetches itself, as a CDEV *client* of the `virtio-input` driver
//! (see "A client as well" below).
//!
//! Built as a freestanding aarch64 ELF (`drivers/tty/user.ld`, a byte copy of the
//! servers'), packed into the MXBI archive by `kernel/build.rs`, and loaded into
//! its own address space at boot — plus two device mappings the other boot
//! processes do not get, both pre-mapped by the kernel with Device attributes: the
//! UART's MMIO registers, one page at `TTY_UART_VA` (see `pl011.rs`), and, when the
//! bootloader reported one, the framebuffer at `FB_VA` (slice 6.7; see below).
//!
//! ## Two sinks, one `console_write`
//!
//! Every console byte — the banner, each `CDEV_WRITE` and the echo of what the
//! keyboard typed — goes through [`console_write`]: the UART first, so that no
//! serial marker's timing depends on painting, then the screen (slice 6.7, spec
//! F9). Kernel and `[diag]` output is not console output and stays serial-only.
//!
//! This file is the **bin** half of the crate and the only one that touches a
//! device. What a byte does to the text grid, which pixels a glyph is, and
//! whether the kernel's description of the framebuffer may be believed are all
//! decided in the library half (`minixrs_tty`: `grid`, `font`, `paint`,
//! `reply`, and `keymap` for what a key types), which is pure, `unsafe`-free
//! and host-tested. What is left here is
//! one kernel call ([`fb_bring_up`]), one verdict line, and one store
//! ([`Screen`]'s `Surface::store`) — a single aligned volatile `u32` write. The
//! framebuffer is never read, never viewed through a slice, and never copied or
//! filled in bulk: a scroll shifts the grid and repaints from it (phase decision
//! H9) — only the cells whose byte changed, found by comparing the grid with
//! `paint::Shown`, TTY's own record of what it painted.
//!
//! Start-up asks `GET_FRAMEBUFFER` once and prints exactly one of
//! `[diag tty] fb ok w=… h=… cols=… rows=…`, `fb none rc=…` (no framebuffer:
//! serial-only) or `fb FAIL <reason>` (a reply TTY will not draw on:
//! serial-only). The screen is cleared before the banner is written, so the
//! banner is its first line.
//!
//! ## Four things that differ from a server
//!
//! **An unknown `m_type` gets a reply, not a drop.** DS silently drops one, which
//! is fine when nothing SENDRECs it in anger — but a driver's clients *all*
//! SENDREC, and a dropped request blocks the caller forever. Every path out of the
//! dispatch below replies.
//!
//! **The granter comes from `m_source`.** TTY holds `SYS_SAFECOPY`; its clients do
//! not. A granter field in the payload would let any client aim a privileged
//! cross-address-space copy at a third party's memory through TTY. The CDEV
//! request (`server-rt::cdev`) has no way to express one.
//!
//! **A negative `SYS_SAFECOPY` result is relayed verbatim.** `EPERM` ("your grant
//! does not authorize this") and `EFAULT` ("your buffer is not mapped") are
//! different bugs on the client's side, and collapsing them to one errno would hide
//! which.
//!
//! **A `CDEV_READ` is answered at once, whether or not there is input** (slice
//! 6.5, spec R1). TTY never withholds the reply: its one client is VFS, and a
//! VFS blocked in a `SENDREC` to TTY serves nobody else. With bytes buffered the
//! reply is the count copied — at least one, never more than was asked for. With
//! none it is `EAGAIN`, and TTY records the caller's endpoint as its *waiter*:
//! when the receive interrupt next delivers a byte, TTY sends that endpoint one
//! `NOTIFY` and forgets it, and the caller asks again with an ordinary
//! `CDEV_READ`. VFS's half — parking the read, retrying on the notification — is
//! in `servers/vfs`.
//!
//! - The request is validated by `CDEV_WRITE`'s rules in `CDEV_WRITE`'s order,
//!   and a zero-length read then answers `0` *before the ring is looked at*.
//! - The bytes are peeked, copied, and only then consumed, so a copy the kernel
//!   refuses (`EPERM`, `EFAULT`, relayed verbatim) loses no input.
//! - `0` stays EOF and is never sent for a non-zero request: the bytes are raw,
//!   with no line discipline (spec R6) — no CR→LF, no erase, no line buffering
//!   — so a console has no EOF yet. A read echoes nothing either: what echo
//!   there is happens when a keyboard byte *arrives*, not when it is read (see
//!   "A client as well" below).
//! - Once no byte can ever arrive — TTY failed to claim its interrupt line, or
//!   the line has stopped since (a proof round gone wrong, `rx FAIL storm`,
//!   `rx FAIL enable`) — the answer is `EIO`, not an `EAGAIN` whose
//!   notification cannot come. A reader already parked when the line stops is
//!   sent its one `NOTIFY` then, so that its retry hears the `EIO` (slice 6.6,
//!   spec C9). **The rule follows the serial line alone** (slice 6.8, spec K8):
//!   a boot whose PL011 line is dead refuses reads even with a working
//!   keyboard. That is the serial-primary arrangement showing through, and it
//!   is left for the slice that reverses it (K17).
//!
//! The decisions in that list — the validator, the answer order, the waiter —
//! are `driver-rt::cdev`'s, shared with `virtio-console` since slice 6.6; this
//! file does what they say.
//!
//! The waiter is notified **after** the interrupt line is re-armed, so the line
//! is live again before VFS can come back with a read. The order is `main`'s:
//! `irq.rs` re-arms and reports, and the loop below sends the `NOTIFY`.
//!
//! ## A client as well: the keyboard (slice 6.8)
//!
//! Keys come from `virtio-input` (`vinput`, boot slot 13), a driver of its own
//! that serves 4-byte `KeyEvent` records — evdev key codes, no text — over
//! `CDEV_READ`, to TTY and to nobody else. Delivery is notify-then-pull (phase
//! decision H8), the `CDEV_READ` contract above with TTY on the *calling*
//! side: `vinput` sends TTY one `NOTIFY` when a key arrives, and TTY then asks
//! until it hears `EAGAIN` ([`kbd_pull`]). So TTY is, for this one peer, what
//! VFS is to TTY — a grant-giving client with a `GrantPool` in `main`'s frame.
//!
//! - **The keyboard is named by its boot endpoint** (spec K7), not through DS:
//!   TTY starts before `vinput`, and no Phase 6 driver can exit or restart, so
//!   a lookup could only ever return this.
//! - **One pull is one grant, one `SENDREC`, one revoke.** The grant is
//!   writable, direct, on the staging buffer, to `vinput` alone, and it is
//!   revoked before the reply is so much as looked at — never live across two
//!   pulls, never left behind by a path out of the walk.
//! - **The walk ends at `EAGAIN` or at a fault, and has no cap** (spec K8).
//!   `EAGAIN` is `vinput` recording TTY as its waiter; stopping anywhere short
//!   of it would leave the driver owing no notification and the keyboard dead.
//!   Which is exactly what a fault does — a refused grant, any other errno, a
//!   count that is not whole records — so each prints `kbd FAIL …`, once per
//!   boot, rather than failing silently. `vinput` never blocks, so each
//!   `SENDREC` returns at once, and the walk is bounded by typing speed.
//! - **Records become bytes in TTY** (`minixrs_tty::keymap`, spec K9), and the
//!   bytes go into the same ring the PL011 fills. A reader cannot tell the two
//!   sources apart, and is woken the same way: one `NOTIFY` after the walk if
//!   any byte arrived ([`wake_waiter`], shared with the serial arm).
//! - **Keyboard input is echoed; serial input is not** (spec K10). A keyboard
//!   byte that the ring *accepted* and that is printable ASCII or `\n` is
//!   written back through [`console_write`], one write per pull — so the
//!   screen never shows input no reader will get, and typing with nobody
//!   reading stops echoing once `TTY_INPUT_MAX` bytes are unread. There is no
//!   `^X` notation and no erase; those are the line discipline's (Phase 7).
//!   The serial line's input is not echoed and its receive path is untouched:
//!   it is the CI and debugging path, its input is a host script's probe, and
//!   it is due to become the secondary console (K17). The rule is decided in
//!   `input.rs` and called from the keyboard arm alone — the `HARDWARE` arm
//!   below reaches no echo.
//! - **TTY never answers `vinput`.** A notification from it starts a pull; any
//!   other message from it is dropped, ahead of the request dispatch. `vinput`
//!   is never TTY's client, so nothing it sends outside a reply can be a
//!   request — and a process that both calls and is notified by a peer is one
//!   misplaced arm away from the two answering each other `ENOSYS` for ever
//!   (6.5's debt 9). Dropping takes TTY's side out of that exchange for this
//!   pair; it is a narrowing, not the general fix.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so the pure logic (`input`, `irq`'s phases) gets host-runnable
// unit tests. The test harness
// needs `std` and its own entry point, so `no_std`/`no_main` and the `_start` shim
// below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod input;
mod irq;
mod pl011;

// The renderer and the keymap are the crate's library half, used as a
// dependency — never `mod`-included a second time, which would compile a
// private copy of it.
use minixrs_kernel_shared::framebuffer::FbSource;
use minixrs_tty::grid::{Damage, Grid};
use minixrs_tty::keymap::Keymap;
use minixrs_tty::paint::{self, Format, Shown, Surface};
use minixrs_tty::reply::{self, Reply};

use minixrs_driver_rt::cdev;
use minixrs_ipc::{ipc_notify, ipc_send, ipc_sendrec};
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    CDEV_GRANT_OFF, CDEV_LEN_OFF, CDEV_MAX_IO, CDEV_MINOR_CONSOLE, CDEV_MINOR_KBD, CDEV_MINOR_OFF,
    CDEV_OFFSET_OFF, CDEV_READ, CDEV_WRITE, GET_DMA, GET_FRAMEBUFFER, GET_VIRTIO_MMIO,
    NOTIFY_IRQ_PENDING_OFF, SAFECOPY_FROM, SAFECOPY_TO, SYS_GETINFO_NAME_LEN,
};
use minixrs_kernel_shared::com::{HARDWARE, VGPU_PROC_NR, VINPUT_PROC_NR, boot_endpoint};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::{EAGAIN, EIO, ENOSYS, EPERM, OK};
use minixrs_kernel_shared::grant::CPF_WRITE;
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_kernel_shared::uspace::{FB_VA, FB_WINDOW_SIZE};
use minixrs_server_rt::{
    GrantPool, SefConfig, buf_addr, diag_fmt, rd_i32, sef_publish_to_ds, sef_startup, sys_getinfo,
    sys_safecopy, wr_i32, wr_u64,
};

/// The GETINFO selectors gated to the virtio drivers; TTY is not one, so each
/// must answer `EPERM` (slice 6.2, spec T8).
const GETINFO_DENIED: [i32; 2] = [GET_VIRTIO_MMIO, GET_DMA];

/// Ask the kernel for each of [`GETINFO_DENIED`] and print one verdict line.
#[cfg_attr(test, allow(dead_code))]
fn getinfo_deny_probe() {
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    for (i, &sel) in GETINFO_DENIED.iter().enumerate() {
        let rc = sys_getinfo(sel, &mut m);
        if rc != EPERM {
            diag_fmt(format_args!("getinfo.deny FAIL case={i} rc={rc}"));
            return;
        }
    }
    diag_fmt(format_args!("getinfo.deny ok n={}", GETINFO_DENIED.len()));
}

/// The banner TTY writes to the console — the UART, and the screen when there
/// is one — as its first console output.
///
/// This line is the slice's milestone, and it is recognizable in the boot log for a
/// specific reason: it carries **no kernel trace prefix**. Every other line in the
/// log is `[as]`, `[ipc]`, `[ksys …]`, `[diag …]` — kernel-formatted. This one was
/// composed at EL0 and reached the wire through a user-space store to a device
/// register.
const BANNER: &str = "minix.rs console: tty online (EL0)\n";

/// The framebuffer as a [`Surface`]: the one place in the driver that touches
/// it, and the only `unsafe` the screen adds (slice 6.7, spec F6).
///
/// Built by [`fb_bring_up`] alone, and only from a [`Format`] that
/// [`reply::accept`] returned — which is what the `SAFETY` argument in `store`
/// rests on.
#[cfg_attr(test, allow(dead_code))]
struct Screen {
    fmt: Format,
    /// Which framebuffer this is (slice 6.10, G5): the firmware's, or the GPU
    /// surface the kernel allocated. On the GPU surface nothing reaches the
    /// display until `vgpu` copies it there, so [`console_write`] notifies
    /// `vgpu` after drawing on it (G8); a firmware framebuffer is scanned out
    /// by the device itself and nobody is told.
    source: FbSource,
}

impl Surface for Screen {
    /// One aligned 32-bit volatile store at `FB_VA + y * pitch + x * 4`.
    ///
    /// The bound is re-checked **here**, per store, although `paint` promises
    /// never to call outside `width × height`: this is the last line before a
    /// device mapping, and a renderer bug must cost a missing pixel, not a
    /// store somewhere else. It is a bound in pixels, never in mapped pages —
    /// the kernel maps `ceil(pitch * height / 4096)` pages, and on QEMU the
    /// last of them runs `0x400` bytes past the framebuffer into
    /// firmware-reserved memory (6.7 Task 0), which no store may reach.
    fn store(&mut self, x: u32, y: u32, pixel: u32) {
        if x >= self.fmt.width() || y >= self.fmt.height() {
            return;
        }
        // In `u64` neither product can wrap, and the sum is below
        // `pitch * height` (see SAFETY), so the `checked_` forms never fail;
        // they are there so that this stays true if the bound above is edited.
        let Some(off) = u64::from(y)
            .checked_mul(u64::from(self.fmt.pitch()))
            .and_then(|row| {
                row.checked_add(u64::from(x).checked_mul(u64::from(paint::BYTES_PER_PIXEL))?)
            })
        else {
            return;
        };
        let Some(addr) = FB_VA.checked_add(off) else {
            return;
        };
        // SAFETY:
        // * **Mapped.** `self.fmt` came from `reply::accept(_, FB_VA,
        //   FB_WINDOW_SIZE)`: the kernel reported this framebuffer at `FB_VA`,
        //   where its loader mapped `ceil(pitch * height / 4096)` pages
        //   read-write before TTY's first instruction (`load_boot_server`'s
        //   TTY arm) — with Device attributes for the firmware's framebuffer,
        //   Normal ones for the GPU surface (slice 6.10, G5) — and never
        //   unmaps them.
        // * **In bounds.** `x < width` and `y < height` were checked above, and
        //   `accept` established `width * 4 <= pitch`. So `off = y * pitch +
        //   x * 4 <= (height - 1) * pitch + pitch - 4`, and the four bytes
        //   written end at or before `pitch * height` — inside the framebuffer
        //   itself, not merely inside its last mapped page.
        // * **Aligned.** `FB_VA` is page-aligned, `pitch` is a multiple of 4
        //   (`accept`) and `x * 4` is, so `addr` is 4-aligned for a `u32`.
        // * **Unaliased.** No reference or slice to this memory exists anywhere
        //   in the driver; it is written only here and never read. `volatile`
        //   keeps the compiler from merging, widening or eliding the store,
        //   which a device mapping does not tolerate (H9); on the GPU
        //   surface's normal mapping it is merely correct.
        unsafe { core::ptr::write_volatile(addr as *mut u32, pixel) };
    }
}

/// Everything [`console_write`] needs: the text on the screen and, when a
/// framebuffer was accepted, the screen itself.
///
/// Lives in `main`'s frame for the life of the driver — the grid and its
/// shadow are about 10 KiB each of the 64 KiB stack, the largest locals TTY
/// has — and is passed down by `&mut`, so there is no static and no `unsafe`
/// to reach it.
#[cfg_attr(test, allow(dead_code))]
struct Console {
    /// `None`: serial-only (no framebuffer, or one TTY refused).
    screen: Option<Screen>,
    /// The screen's text; `0 × 0`, and never written, when `screen` is `None`.
    grid: Grid,
    /// What has been painted, cell by cell — so that a scroll stores only the
    /// cells that changed, without reading the framebuffer to find out. Every
    /// paint after [`fb_bring_up`]'s `clear` goes through it ([`console_write`]
    /// is the only painter), which is what keeps it true.
    shown: Shown,
    /// Whether a failed `NOTIFY` to `vgpu` has been reported (slice 6.10, G8):
    /// `fb notify FAIL` is printed once per boot.
    gpu_notify_failed: bool,
}

/// Ask the kernel for the framebuffer once, decide whether to draw on it, and
/// print the one `[diag tty] fb …` line (slice 6.7, spec F9).
///
/// The decision is `reply::accept`'s (host-tested); this function makes the
/// call and prints. On acceptance the screen is cleared to background **before**
/// the verdict is printed and before anything is written to the console, so the
/// banner is the first thing on it.
#[cfg_attr(test, allow(dead_code))]
fn fb_bring_up() -> Option<Screen> {
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    let rc = sys_getinfo(GET_FRAMEBUFFER, &mut m);
    if rc != OK {
        // `ENOENT` is the kernel saying it accepted no framebuffer — the
        // ordinary serial-only boot. Any other answer is a defect (`EPERM`: the
        // kernel's gate and its loader disagree about who TTY is), and either
        // way there is nothing to draw on.
        diag_fmt(format_args!("fb none rc={rc}"));
        return None;
    }
    let reply = Reply::decode(&m.payload);
    // `accept` has already refused an unknown source, so `source` cannot fail
    // after it; it is asked rather than unwrapped.
    let verdict = reply::accept(&reply, FB_VA, FB_WINDOW_SIZE)
        .and_then(|fmt| Ok((fmt, reply::source(&reply)?)));
    let (fmt, source) = match verdict {
        Ok(v) => v,
        Err(why) => {
            diag_fmt(format_args!("fb FAIL {}", why.as_str()));
            return None;
        }
    };
    let mut screen = Screen { fmt, source };
    paint::clear(&mut screen, &fmt);
    diag_fmt(format_args!(
        "fb ok w={} h={} cols={} rows={}",
        fmt.width(),
        fmt.height(),
        fmt.cols(),
        fmt.rows()
    ));
    Some(screen)
}

/// Write console bytes to both sinks: the UART, then the screen (slice 6.7,
/// spec F9). The one output path — the banner, every `CDEV_WRITE` and the
/// keyboard's echo come through here.
///
/// UART first and whole, so the serial log never waits on a repaint. Then each
/// byte goes through [`Grid::put`], and what it reports changed is painted: one
/// cell for a drawn byte and, after a scroll, each cell whose byte is no longer
/// the one on the screen. Nothing is read back from the framebuffer to shift it
/// or to compare with — `console.shown` is the record of what is there — and a
/// cell that already shows its byte costs no store at all. Repainting every
/// cell on every scroll, which this replaced, cut console throughput about
/// sixfold (spec F13.2). Serial-only, the second half does nothing.
///
/// On the GPU surface (slice 6.10, G8) a write that changed the grid ends with
/// one `NOTIFY` to `vgpu`, which copies the surface to the display. A
/// notification never blocks — the kernel latches it if `vgpu` is busy, and
/// coalesces any number into one — so the console never waits on the
/// display. One that fails is reported once, `fb notify FAIL rc=…`, and the
/// write carries on: the text is on the serial line and in the surface
/// either way, and the next write tries again.
#[cfg_attr(test, allow(dead_code))]
fn console_write(console: &mut Console, bytes: &[u8]) {
    pl011::write(bytes);
    let Some(screen) = console.screen.as_mut() else {
        return;
    };
    let fmt = screen.fmt;
    let mut drew = false;
    for &byte in bytes {
        match console.grid.put(byte) {
            Damage::None => {}
            Damage::Cell { col, row } => {
                let byte = console.grid.cell(col, row);
                paint::paint_cell_diff(screen, &fmt, &mut console.shown, col, row, byte);
                drew = true;
            }
            Damage::All => {
                paint::paint_diff(screen, &fmt, &console.grid, &mut console.shown);
                drew = true;
            }
        }
    }
    if drew && screen.source == FbSource::Gpu {
        let rc = ipc_notify(boot_endpoint(VGPU_PROC_NR));
        if rc != OK && !console.gpu_notify_failed {
            console.gpu_notify_failed = true;
            diag_fmt(format_args!("fb notify FAIL rc={rc}"));
        }
    }
}

/// ELF entry point. The kernel primes `SP_EL0` before `eret`, so `_start` can dive
/// straight into Rust without setting up a stack itself.
// Gate the whole shim to `not(test)`: under `cargo test` the crate links as a
// normal host executable, and an exported `_start` would collide with the C
// runtime's. `.text._start` is an ELF section name, gated to the minixrs target
// so `cargo check --workspace` on a Mach-O host still type-checks.
#[cfg(not(test))]
#[unsafe(no_mangle)]
#[cfg_attr(target_os = "minixrs", unsafe(link_section = ".text._start"))]
pub extern "C" fn _start() -> ! {
    main()
}

// Only `_start` calls `main`; under `cargo test` `_start` is gone, so `main` (and
// the helpers it alone reaches) would read as dead code.
#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    let sef = sef_startup(SefConfig {
        init_fresh: Some(tty_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        // No recovery and nothing to print: a failed handshake means TTY never
        // learned its own endpoint, so it cannot even announce the failure.
        loop {
            core::hint::spin_loop()
        }
    });

    // The screen, before the first console byte (slice 6.7, spec F9): ask for
    // the framebuffer, validate the answer, clear it, print the verdict. The
    // grid is sized to the accepted format, or `0 × 0` when serial-only, and
    // lives in this frame — which never returns — like the staging buffer below.
    // The shadow starts all blank, which is what `fb_bring_up` just made the
    // screen.
    let screen = fb_bring_up();
    let (cols, rows) = screen
        .as_ref()
        .map_or((0, 0), |s| (s.fmt.cols(), s.fmt.rows()));
    let mut console = Console {
        screen,
        grid: Grid::new(cols, rows),
        shown: Shown::new(),
        gpu_notify_failed: false,
    };

    // The banner: TTY's first console output, and so the screen's first line.
    // It is written here rather than in `tty_init` because the console state it
    // goes through is a local of this frame, which a SEF callback (a plain `fn`
    // pointer) cannot reach without a static. Nothing runs between `tty_init`
    // returning and this line, so the serial log's order is what it was: `sef
    // ready`, the DS publish, the banner. A failed publish still means no
    // banner — `sef_startup` returned `Err` above.
    //
    // If the UART's *device mapping* were broken this never returns: the store
    // faults, and TTY has no `ipc_to` edge to VM's fault handler for a device
    // VA, so the process dies on an EL0 data abort that
    // `tests/qemu-boot.forbidden` catches. The same goes for the framebuffer's
    // mapping, one step earlier, at the clear.
    console_write(&mut console, BANNER.as_bytes());

    getinfo_deny_probe();

    // Claim the PL011's interrupt line and prove the call's refusals, then make
    // the line fire (slice 6.1); once the proof is in, the same object turns
    // receive on and services it (slice 6.5). A failure prints its own
    // `[diag tty] irq…FAIL` line and TTY carries on serving TX, which never
    // needed the line.
    // `None` is a refused claim: no interrupt can ever arrive, so a read is
    // answered `EIO` instead of being left to wait for one (spec R1) — as it
    // is once a line that was claimed has stopped (slice 6.6, spec C9).
    let mut irq_service = irq::IrqService::start(irq::claim_and_probe());

    // The staging buffer lives in `main`'s frame, not in a static and not in
    // `tty_init`'s frame — the same rule `GrantPool` follows, and for the same
    // reason: the kernel reads and writes it while TTY is blocked inside the
    // `SYS_SAFECOPY` SENDREC, so the frame must outlive every call that names it.
    // The stack holds it comfortably at `CDEV_MAX_IO` = 256 bytes. One buffer
    // serves both directions, and the keyboard pull as well (slice 6.8): a
    // request is finished before the next message is received, and a pull is
    // finished before it too. For a pull the roles are reversed — TTY is the
    // granter and `vinput` the one that copies into it — and the rule is the
    // same one: the frame outlives the `SENDREC` that names it.
    let mut staging = [0u8; CDEV_MAX_IO];

    // Received bytes not yet read (spec R3), and the endpoint owed a `NOTIFY`
    // when the next one arrives (spec R1). Both are `main`-frame values, like
    // the staging buffer: plain data, no static, no `unsafe`.
    let mut ring = input::Ring::new();
    let mut waiter = cdev::Waiter::new();
    // Whether the one-shot notification probe below has run.
    let mut notify_probed = false;
    // Whether a failed wake-up `NOTIFY` has already been reported.
    let mut notify_failed = false;

    // The keyboard (slice 6.8): the driver TTY pulls key records from, named
    // by its boot endpoint (spec K7), and what the pull keeps between
    // notifications — the grant pool and the keymap's modifier state. A
    // `main`-frame value like the ring, and it has to be: the kernel reads the
    // pool's one grant entry out of this frame when `vinput` copies, and the
    // pool re-registers itself if it is ever moved, so it is built here and
    // only ever borrowed.
    //
    // What it costs the stack: the pool is one 32-byte entry and two words,
    // the keymap five flags. `kbd_pull` is inlined here, so its locals — two
    // `KBD_PULL_BYTES_MAX` (64-byte) arrays and one request `Message` — are
    // this frame's too. Read from the prologue at slice 6.8, the frame is
    // 21 696 bytes (five probed pages and `0x4c0`), 320 more than the 21 376
    // of slice 6.7: still a third of the 64 KiB stack, and still the grid and
    // its shadow almost entirely. (It was 21 728, `0x4e0`, until the turn's
    // decision moved into `input::pull_turn`.)
    let vinput = boot_endpoint(VINPUT_PROC_NR);
    let mut kbd = Kbd::new();

    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        // An interrupt notification (slice 6.1, spec I12) is identified by the
        // kernel-stamped source — `HARDWARE` cannot be forged by a process, a
        // payload can — and gets no reply: nobody is waiting on one.
        if msg.m_source == boot_endpoint(HARDWARE) && msg.m_type == NOTIFY_MESSAGE {
            // The kernel writes the word little-endian; `rd_i32` reads native,
            // which on aarch64 is the same thing.
            let bits = rd_i32(&msg, NOTIFY_IRQ_PENDING_OFF) as u32;
            // The line stopping is this notification ending reception: the
            // service could receive before handling it and cannot after. That
            // happens at most once a boot, since a stopped line never restarts.
            // `cdev::wake_due` folds it with arrival into one decision.
            let wake = match irq_service.as_mut() {
                Some(service) => {
                    let was_stopped = !service.can_receive();
                    let arrived = service.on_notify(bits, &mut ring);
                    cdev::wake_due(arrived, was_stopped, !service.can_receive())
                }
                None => false,
            };
            // Input arrived: tell whoever was refused with `EAGAIN` to ask
            // again — once, then forget them (spec R1). The line stopping is
            // the other reason to: no input will ever arrive now, and the
            // retry hears `EIO` instead of staying parked (spec C9). Both at
            // once is still one `NOTIFY`. `on_notify` has already
            // re-armed the line by now, and that order is the point (spec R4):
            // the line is live before the waiter can come back with a read.
            // `NOTIFY` never blocks; if the waiter is busy the kernel latches
            // it until its next plain `RECEIVE` — never as the reply to a
            // SENDREC (spec R9). With nobody waiting the bytes simply
            // stay in the ring for the next `CDEV_READ`. The send itself is
            // `wake_waiter`, shared with the keyboard arm (slice 6.8) — the
            // one thing the two arms have in common, and the only change that
            // slice made here: nothing on this path echoes (spec K10, K17).
            if wake {
                wake_waiter(&mut waiter, &mut notify_failed);
            }
            continue;
        }
        // The keyboard driver (slice 6.8, spec K7 and K8), identified like
        // `HARDWARE` by the kernel-stamped source. Everything it sends is
        // settled here, ahead of the request dispatch and of the one-shot
        // probe below, so that neither can ever be aimed at it:
        //
        // * Its notification means "keys are waiting": pull until `EAGAIN`,
        //   then wake the reader if any byte reached the ring — exactly as
        //   after a serial interrupt, through the same helper. No reply:
        //   nobody is waiting on one.
        // * **Anything else from it is dropped, never answered.** `vinput` is
        //   never TTY's client — it holds no descriptor and sends TTY no
        //   request — so a message from it outside a `SENDREC`'s reply can
        //   only be a stray: a reply that missed its `SENDREC`, say. The
        //   dispatch below would answer one `ENOSYS`, `vinput`'s would answer
        //   that, and the two would trade replies for ever with nothing in
        //   the log (the hazard under "Always reply" in
        //   `docs/conventions/servers-and-drivers.md`; 6.5's debt 9). Dropping
        //   takes TTY's side out of that exchange for this pair. It costs
        //   nothing: no caller of TTY can be blocked on it.
        if msg.m_source == vinput {
            if msg.m_type == NOTIFY_MESSAGE
                && kbd_pull(&mut kbd, vinput, &mut staging, &mut ring, &mut console)
            {
                wake_waiter(&mut waiter, &mut notify_failed);
            }
            continue;
        }
        // Any other notification is dropped, never answered: nobody is inside
        // a SENDREC waiting on one, and a reply would be a SEND to a process
        // that is not receiving from TTY. The two notifiers TTY has — the
        // kernel on `HARDWARE`'s behalf and the keyboard driver — were both
        // handled above, and RS's heartbeat is answered inside `sef.receive`,
        // so this is for a stranger's.
        if msg.m_type == NOTIFY_MESSAGE {
            continue;
        }
        // Capture the caller *first*: it is both the reply target and the granter,
        // and the dispatch below overwrites `msg.m_source` on the way out.
        let caller_e = msg.m_source;
        // The SENDREC-versus-notification probe (slice 6.5, spec R9): notify
        // the first client **before** replying to its first request. That
        // client is inside a SENDREC to TTY, so the kernel may not deliver the
        // notification now and latches it; the client's *next* SENDREC to TTY
        // then meets a latched notification from the very process it is asking.
        // The kernel must hand it the reply and keep the notification for its
        // next plain `RECEIVE` — MINIX 3's "pending notifications, except for
        // SENDREC" rule in `mini_receive`. Without that rule the notification
        // comes back *as* the reply: VFS, whose prologue is the first client,
        // prints `cdev.short FAIL rc=4096` instead of `cdev.short ok n=256`.
        // To the client it is one spurious "ask again", which the `CDEV_READ`
        // contract already allows.
        if !notify_probed {
            notify_probed = true;
            let _ = ipc_notify(caller_e);
        }
        match msg.m_type {
            CDEV_WRITE => {
                let rc = do_write(caller_e, &msg, &mut staging, &mut console);
                reply(caller_e, &mut msg, rc);
            }
            // Always replied to, and at once: with nothing buffered the answer
            // is `EAGAIN`, never a withheld reply (spec R1).
            CDEV_READ => {
                let rc = do_read(
                    caller_e,
                    &msg,
                    &mut staging,
                    &mut ring,
                    &mut waiter,
                    irq_service
                        .as_ref()
                        .is_some_and(irq::IrqService::can_receive),
                );
                reply(caller_e, &mut msg, rc);
            }
            // Unlike DS, reply rather than drop — the caller is inside a SENDREC
            // and would otherwise block forever.
            _ => reply(caller_e, &mut msg, ENOSYS),
        }
    }
}

/// What the keyboard arm keeps from one notification to the next (slice 6.8).
///
/// One value in `main`'s frame, borrowed by [`kbd_pull`] and never moved: the
/// kernel reads `grants`' single entry out of that frame whenever `vinput`
/// copies records to TTY.
#[cfg_attr(test, allow(dead_code))]
struct Kbd {
    /// TTY's grant table, of one slot (spec K8): a pull holds one grant, and
    /// revokes it before the next is issued. Registered with the kernel by its
    /// first grant, so a boot in which no key is pressed makes no
    /// `SYS_SETGRANT` call at all.
    grants: GrantPool<1>,
    /// Which modifiers are held and whether Caps Lock is on. It outlives a
    /// pull because a chord does: Shift's press and the letter it shifts
    /// usually arrive in different pulls.
    keymap: Keymap,
    /// Whether `kbd ok` has been printed this boot.
    ok_printed: bool,
    /// Whether a `kbd FAIL` line has been printed this boot.
    fail_printed: bool,
}

#[cfg_attr(test, allow(dead_code))]
impl Kbd {
    const fn new() -> Self {
        Self {
            grants: GrantPool::new(),
            keymap: Keymap::new(),
            ok_printed: false,
            fail_printed: false,
        }
    }

    /// Print `kbd FAIL <why>`, the first time only. Every fault that ends a
    /// walk short of `EAGAIN` comes through here, because every one of them
    /// leaves `vinput` owing TTY no notification: the keyboard is dead from
    /// then on, and a dead keyboard with nothing in the log looks exactly like
    /// one nobody typed at. Once per boot, so a fault that recurs — a spurious
    /// notification can start another walk — cannot flood the log.
    fn fail(&mut self, why: core::fmt::Arguments<'_>) {
        if !self.fail_printed {
            self.fail_printed = true;
            diag_fmt(format_args!("kbd FAIL {why}"));
        }
    }
}

/// Send the recorded waiter its one `NOTIFY` and forget it (spec R1): input
/// arrived — from the serial line or from the keyboard — or the serial line
/// stopped (spec C9), and whoever was refused with `EAGAIN` should ask again.
///
/// The one piece of the loop both input arms share. With nobody recorded it
/// does nothing, and the bytes wait in the ring for the next `CDEV_READ`.
#[cfg_attr(test, allow(dead_code))]
fn wake_waiter(waiter: &mut cdev::Waiter, notify_failed: &mut bool) {
    if let Some(who) = waiter.take() {
        let rc = ipc_notify(who);
        if rc != OK {
            // The only wake-up a parked reader gets did not go out. Say so
            // once: a reader left parked with no line in the log would be
            // indistinguishable from one nobody typed at. The waiter is kept,
            // but the retry is nominal — every error `NOTIFY` can answer here
            // (a dead or unknown endpoint, no `ipc_to` edge) is permanent for
            // that endpoint, so it fails again until another reader's `EAGAIN`
            // replaces the slot.
            waiter.record(who);
            if !*notify_failed {
                *notify_failed = true;
                diag_fmt(format_args!("rx FAIL notify rc={rc}"));
            }
        }
    }
}

/// One `CDEV_READ` to the keyboard driver for `CDEV_MAX_IO` bytes of key
/// records, into the buffer `gid` grants. `Ok` is the driver's reply `m_type`;
/// `Err` is the IPC trap's own failure, when no reply exists to read.
///
/// No granter goes in the payload — the band has no field for one: `vinput`
/// takes it from the kernel-stamped `m_source`, which is TTY.
#[cfg_attr(test, allow(dead_code))]
fn kbd_read(vinput: Endpoint, gid: i32) -> Result<i32, i32> {
    let mut m = Message {
        m_source: 0,
        m_type: CDEV_READ,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, CDEV_MINOR_OFF, CDEV_MINOR_KBD);
    wr_i32(&mut m, CDEV_GRANT_OFF, gid);
    wr_i32(&mut m, CDEV_LEN_OFF, CDEV_MAX_IO as i32);
    wr_u64(&mut m, CDEV_OFFSET_OFF, 0);
    let trap_rc = ipc_sendrec(vinput, &mut m);
    if trap_rc != OK {
        return Err(trap_rc);
    }
    Ok(m.m_type)
}

/// The keyboard pull (slice 6.8, spec K8): ask `vinput` for key records until
/// it answers `EAGAIN`, turning each batch into bytes in `ring` and echoing
/// the ones K10 shows. Returns whether any byte reached the ring, which is
/// whether a parked reader is owed its `NOTIFY`.
///
/// Called for `vinput`'s notification and from nowhere else. Each turn:
///
/// 1. **Grant** `staging`, whole and writable, to `vinput` alone.
/// 2. **`SENDREC`** a `CDEV_READ`. `vinput` never withholds a reply, so this
///    returns at once. A key that arrives meanwhile makes no notification —
///    `vinput`'s waiter is empty until it next says `EAGAIN` — and is simply
///    found by a later turn.
/// 3. **Revoke**, before the answer is looked at and whatever it was. A
///    revoke that succeeds — every one, on a healthy boot — means no path out
///    of this turn carries a live grant, and none is live across two turns.
///    One that fails is the single exception: the grant may still be live,
///    the pool's one slot is still taken, and that is a fault of the turn
///    whatever `vinput` answered.
/// 4. Decide on the two results together (`input::pull_turn`, which reads
///    the answer through `input::pull_reply`). Whole records: through the
///    keymap (`input::keys_to_bytes`), into the ring and the echo buffer
///    (`input::accept_keyboard`), one [`console_write`] of the echo, and
///    round again. `EAGAIN`: done — `vinput` has recorded TTY and will notify
///    at the next key. Anything else: `kbd FAIL …` once, and done. A failed
///    revoke is `kbd FAIL revoke rc=…` on **every** answer, `EAGAIN`
///    included, after any records the turn carried have been taken; when the
///    answer was itself a fault, that one is the line. It ends the keyboard
///    for the boot: the next walk's grant finds the slot taken and stops
///    there, and its `grant rc=` is not printed, the one line being spent.
///
/// There is no cap on the turns: `EAGAIN` is the only answer that leaves the
/// driver owing a notification, so it is the only safe place to stop (spec
/// K8). A fault stops too, because asking again could spin — and from then on
/// the keyboard is silent, which is what the `FAIL` line is there to say.
///
/// `kbd ok n=<n>` is printed for the first turn of a boot that returned
/// records: the proof that notify-then-pull works. **`n` is that
/// `CDEV_READ`'s answer — the bytes of key records it moved, a multiple of
/// `KEY_EVENT_SIZE` and never zero — not the number of bytes typed.** The
/// first key of a boot is often a Shift, and a pull that holds only a
/// modifier's press types nothing: counted in typed bytes the line read
/// `kbd ok n=0` on exactly the boots that type a capital first (observed,
/// with the probe `Minix.rs kbd!`). The line is about the pull, so it counts
/// what the pull carried and is not held back for one that types. It is
/// usually `n=4`, one record, but two keys between two walks make it `n=8`:
/// a marker asserts the text up to `n=`.
///
/// `staging` is `main`'s buffer, for the reason `do_write` gives, with the
/// direction reversed: here TTY is the granter and the kernel writes the
/// buffer on `vinput`'s behalf while TTY is inside the `SENDREC`. The two
/// 64-byte arrays below are plain locals — nothing outside TTY names them.
#[cfg_attr(test, allow(dead_code))]
fn kbd_pull(
    kbd: &mut Kbd,
    vinput: Endpoint,
    staging: &mut [u8; CDEV_MAX_IO],
    ring: &mut input::Ring,
    console: &mut Console,
) -> bool {
    let mut any_arrived = false;
    loop {
        let gid = match kbd.grants.grant_direct(
            vinput,
            buf_addr(&mut staging[..]),
            CDEV_MAX_IO as u64,
            CPF_WRITE,
        ) {
            Ok(gid) => gid,
            Err(rc) => {
                // No slot (a revoke below failed) or a refused registration.
                kbd.fail(format_args!("grant rc={rc}"));
                break;
            }
        };
        let answer = kbd_read(vinput, gid);
        // Before anything else, and whatever the answer was.
        let revoked = kbd.grants.revoke(gid);
        // The two results are decided on together, so that no answer — the
        // `EAGAIN` that ends every healthy walk least of all — leaves the
        // loop with the revoke's result unread.
        let turn = input::pull_turn(answer, revoked);

        // Records first, even on a turn whose revoke failed: they are already
        // consumed on `vinput`'s side and must not be lost to a bookkeeping
        // fault here.
        if let Some(n) = turn.records {
            // Before the echo, so that the line starts at the left margin of
            // the serial log rather than after an echoed character.
            if !kbd.ok_printed {
                kbd.ok_printed = true;
                diag_fmt(format_args!("kbd ok n={n}"));
            }

            // Records to bytes to the ring, and the echo of the bytes it
            // took. `n <= CDEV_MAX_IO` (`pull_reply`), so the slice exists.
            let mut typed = [0u8; input::KBD_PULL_BYTES_MAX];
            let typed_len = input::keys_to_bytes(&mut kbd.keymap, &staging[..n], &mut typed);
            let mut echo = [0u8; input::KBD_PULL_BYTES_MAX];
            let got = input::accept_keyboard(ring, &typed[..typed_len], &mut echo);
            // The one echo call in the driver (spec K10): keyboard bytes the
            // ring accepted, once per pull, before the reader is woken.
            console_write(console, &echo[..got.echo_len]);
            any_arrived |= got.arrived > 0;
        }

        // `pull rc=`, `pull count=`, `sendrec rc=` or `revoke rc=`
        // (`PullFault`'s `Display`). After a failed revoke the grant may
        // still be live and the pool's one slot is still taken, so the walk
        // stops rather than go round into an `ENOMEM` — and the next
        // notification's walk ends at its grant, silently, the one line
        // having been printed here.
        if let Some(fault) = turn.fault {
            kbd.fail(format_args!("{fault}"));
        }
        if !turn.again {
            break;
        }
    }
    any_arrived
}

/// SEF fresh-init callback: publish to DS.
///
/// Order matters for the boot log. `sef_startup` has already emitted
/// `[diag tty] sef ready` through the kernel debug channel, so by the time the
/// banner appears — `main` writes it as soon as this returns `OK`, after the
/// framebuffer's verdict — the two independent output paths, debug channel and
/// real console, have each been exercised once, and a failure in either is
/// distinguishable from a failure in the other.
///
/// Until slice 6.7 the banner was written here. It moved to `main` with
/// [`console_write`], whose state is a `main`-frame local.
#[cfg_attr(test, allow(dead_code))]
fn tty_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    sef_publish_to_ds(name)
}

/// Serve one `CDEV_WRITE`. Returns the reply `m_type`: the byte count written
/// (`>= 0`), or a negative errno.
///
/// `staging` is the caller's buffer, passed in rather than declared here so it
/// lives in `main`'s frame (see the comment at its declaration). `console` is
/// where the bytes go: the UART and, when there is one, the screen.
#[cfg_attr(test, allow(dead_code))]
fn do_write(
    caller_e: Endpoint,
    msg: &Message,
    staging: &mut [u8; CDEV_MAX_IO],
    console: &mut Console,
) -> i32 {
    let req = minixrs_server_rt::cdev::parse(msg);
    let n = match cdev::validate_write(req, CDEV_MINOR_CONSOLE) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if n == 0 {
        // A legal zero-length write. No grant is read and nothing is transmitted,
        // so a client polling with `len = 0` cannot use it to probe a grant.
        return 0;
    }

    // Pull the bytes across from the client's granted buffer. `caller_e` is the
    // kernel-stamped source of this very message — the granter can be nothing else.
    let rc = sys_safecopy(
        SAFECOPY_FROM,
        caller_e,
        req.gid,
        req.offset,
        buf_addr(&mut staging[..n]),
        n as u64,
    );
    if rc != OK {
        // Verbatim: EPERM and EFAULT tell the client different things.
        return rc;
    }

    console_write(console, &staging[..n]);
    // The count actually moved, which is `CDEV_MAX_IO` for an over-long request.
    // Replying `OK` here instead would tell a client its whole buffer went out.
    n as i32
}

/// Serve one `CDEV_READ` (slice 6.5, spec R1). Returns the reply `m_type`: the
/// byte count delivered (`>= 0`), or a negative errno — `EAGAIN` when nothing is
/// buffered, in which case `caller_e` has been recorded in `waiter` and is owed
/// one `NOTIFY`; `EIO` when `can_receive` is `false`, which is `main` saying no
/// input can arrive any more (no line, or a stopped one).
///
/// The decision is `cdev::read_plan`'s; this function does what it says. The
/// waiter is recorded before `EAGAIN` is returned, and so before it is sent:
/// TTY is single-threaded and takes no interrupt between the two, so the
/// notification for the next byte cannot be decided before the waiter exists.
///
/// `staging` is `main`'s buffer, for the reason `do_write` gives.
#[cfg_attr(test, allow(dead_code))]
fn do_read(
    caller_e: Endpoint,
    msg: &Message,
    staging: &mut [u8; CDEV_MAX_IO],
    ring: &mut input::Ring,
    waiter: &mut cdev::Waiter,
    can_receive: bool,
) -> i32 {
    let req = minixrs_server_rt::cdev::parse(msg);
    let want = match cdev::validate_read(req, CDEV_MINOR_CONSOLE) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let n = match cdev::read_plan(want, ring.len(), can_receive) {
        // A legal zero-length read: no grant is written, no waiter recorded.
        cdev::ReadPlan::Zero => return 0,
        // No byte can ever arrive: refuse, rather than park the caller.
        cdev::ReadPlan::Stopped => return EIO,
        cdev::ReadPlan::Empty => {
            waiter.record(caller_e);
            return EAGAIN;
        }
        cdev::ReadPlan::Copy(n) => n,
    };

    // Peek, do not pop: the bytes stay in the ring until the copy has
    // succeeded, so a refused copy consumes nothing (spec R1).
    let n = ring.peek(&mut staging[..n]);

    // Push the bytes into the client's granted buffer. `caller_e` is the
    // kernel-stamped source of this very message — the granter can be nothing
    // else.
    let rc = sys_safecopy(
        SAFECOPY_TO,
        caller_e,
        req.gid,
        req.offset,
        buf_addr(&mut staging[..n]),
        n as u64,
    );
    if rc != OK {
        // Verbatim, as for a write — and the input is still owed to whoever
        // asks next.
        return rc;
    }

    ring.consume(n);
    n as i32
}

/// Reply to a SENDREC caller: stamp `m_type`, zero `m_source` (the kernel
/// overwrites it on delivery), and SEND the message back.
#[cfg_attr(test, allow(dead_code))]
fn reply(target_e: Endpoint, msg: &mut Message, m_type: i32) {
    msg.m_type = m_type;
    msg.m_source = 0;
    let _ = ipc_send(target_e, msg);
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

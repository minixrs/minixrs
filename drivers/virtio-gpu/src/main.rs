// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `virtio-gpu` driver — process name `vgpu`, boot slot 15 (slice
//! 6.10).
//!
//! The kernel's boot probe assigns this driver the GPU's virtio-mmio slot —
//! as `access=devio`, because the GPU shares its register page with the
//! network card (G2), so every register access is one `SYS_DEVIO` kernel call
//! through `driver-rt`'s `DevioTransport` — plus a contiguous DMA run and the
//! slot's interrupt line. Separately, having found no firmware framebuffer it
//! could accept, the kernel allocated the **GPU surface** (G5): RAM it mapped
//! into TTY at `FB_VA`, which TTY's unchanged renderer draws the console on.
//! This driver never maps the surface. It asks the kernel where it is
//! (`GET_SCANOUT`), names it to the device as a resource's backing, scans
//! that resource out, and afterwards copies it to the host whenever TTY says
//! it drew.
//!
//! ## No DS name
//!
//! Unlike the other virtio drivers this one does **not** publish to DS: no
//! process looks it up — TTY, the one process that sends it anything, names it
//! by its boot endpoint — and DS's table is small (slice 6.10's ruling). A
//! request that reaches it anyway is answered `ENOSYS` (G11).
//!
//! ## Bring-up (G7)
//!
//! [`bring_up`] runs once, after `sef_startup`, and prints the lines G9 names:
//!
//! 1. `driver-rt`'s `adopt` — `GET_VIRTIO_MMIO`, `GET_DMA` and its cookie, the
//!    transport (devio on the default machine), `DeviceID` 16. It prints its
//!    own failure line, `no device` among them (a `MINIXRS_FB=ramfb` boot has
//!    no GPU).
//! 2. `GET_SCANOUT` — `no surface rc=…` when the kernel allocated none (a
//!    firmware framebuffer won); then `bringup::surface_verdict`, `surface
//!    FAIL why=…` for a surface the device cannot be given as `B8G8R8X8`.
//!    Both are decided before the device is touched.
//! 3. `negotiate`, requesting nothing: the accepted word is `VERSION_1` alone.
//! 4. `controlq` (queue 0) sized under `QueueNumMax`, laid out
//!    (`bringup::vgpu_layout`: the queue, then two command slots) and enabled;
//!    `cursorq` (queue 1) is never touched.
//! 5. `DRIVER_OK`, read back; the interrupt line claimed, and a claim on
//!    `INTID + 1` must answer `EPERM`.
//! 6. The commands, each one request/response chain in command slot 0, the
//!    device notified, and the answer **waited for by interrupt** — a receive
//!    filtered to `HARDWARE`, blocked, never polling, as `virtio-blk` waits:
//!    `GET_DISPLAY_INFO` (scanout 0 must be enabled; then `virtio ok
//!    features=… q0=… display=<w>x<h>`), `RESOURCE_CREATE_2D` (resource 1,
//!    `B8G8R8X8_UNORM`, the surface's size), `RESOURCE_ATTACH_BACKING` (one
//!    entry: the surface's PA and `pitch * height`), `SET_SCANOUT` (scanout
//!    0, resource 1, the whole surface; then `scanout ok …`).
//! 7. One flush posted (G8), so whatever TTY drew before the scanout existed
//!    is shown. Its completion is the receive loop's, like every later one.
//!
//! A transport step that fails prints `virtio FAIL step=…`, as the other
//! drivers' do; a command answered with anything but `OK_NODATA`
//! (`OK_DISPLAY_INFO` for the first) prints `FAIL <step> type=…`, and the
//! driver idles with the device left as it is (G7).
//!
//! ## The flush (G8)
//!
//! TTY sends one `NOTIFY` after every `console_write` that drew on the GPU
//! surface. `flush::Flush` decides what that costs: idle, a pair is posted —
//! `TRANSFER_TO_HOST_2D` in slot 0 and `RESOURCE_FLUSH` in slot 1, both over
//! the whole surface, two chains and **one** queue notification; in flight,
//! one more pair is owed and nothing is posted. When the pair's last chain
//! comes back, the owed pair (if any) is posted. The first completed pair of
//! the boot prints `flush ok n=1`; every later one is silent.
//!
//! ## From an interrupt to a completion
//!
//! [`on_interrupt`] follows `driver-rt`'s documented order: read
//! `InterruptStatus`, acknowledge exactly those bits, walk `controlq` until
//! it is empty, re-arm the line. A used element whose head is not one of the
//! pair's, a response that is not `OK_NODATA`, a completion the flush machine
//! did not expect, a chain that will not post, any `QueueFault` or a refused
//! re-arm ends the device: `FAIL io …` (or `FAIL flush type=…`), once, and the
//! line stays masked. TTY's later notifications are then dropped; the screen
//! keeps what it last showed.
//!
//! ## The deny battery (G10)
//!
//! After bring-up, whatever its verdict, [`deny_probe`] asks two things the
//! kernel must refuse: `GET_FRAMEBUFFER` (TTY's alone) → `EPERM`, and a
//! `SYS_DEVIO` read at offset `0x200`, one past this driver's own slot →
//! `EINVAL` — or `EPERM` when the kernel's own `GET_VIRTIO_MMIO` reply names
//! no devio assignment (no device, or a GPU alone in its page on MMIO), since
//! then the kernel refuses the caller before the offset. `deny ok n=2`
//! or `deny FAIL case=<i> rc=<rc>`.
//!
//! The driver never polls — it blocks in `receive` — and never exits: the
//! kernel halts if a process holding a virtio assignment exits or execs (the
//! DMA-run debt). It has no `unsafe` block.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so the pure modules get host-runnable unit tests. The test
// harness needs `std` and its own entry point, so `no_std`/`no_main` and the
// `_start` shim below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod bringup;
mod cmds;
mod flush;
mod scanout;

use bringup::{
    CONTROL_QUEUE, CmdSlot, Surface, VGPU_IRQ_NOTIFY_ID, VGPU_WANTED_FEATURES, devio_deny_want,
    format_name, surface_verdict, vgpu_layout,
};
use cmds::{
    RESP_DISPLAY_INFO_LEN, RESP_NODATA_LEN, RESP_OK_DISPLAY_INFO, RESP_OK_NODATA, display_one,
    resp_type,
};
use flush::{Action, Flush};
use minixrs_driver_rt::transport::{NegotiateError, driver_ok, fail, negotiate};
use minixrs_driver_rt::{
    Adopted, AnyTransport, IrqLine, Transport, VirtQueue, adopt, clamp_queue_size, queue_layout,
    reply,
};
use minixrs_ipc::ipc_receive;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    DEVIO_READ, GET_FRAMEBUFFER, GET_SCANOUT, GET_VIRTIO_MMIO, GETINFO_VIRTIO_ACCESS_OFF,
    NOTIFY_IRQ_PENDING_OFF,
};
use minixrs_kernel_shared::com::{HARDWARE, TTY_PROC_NR, boot_endpoint};
use minixrs_kernel_shared::error::{ENOSYS, EPERM, OK};
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_kernel_shared::virtio::{DEVIO_SLOT_BYTES, VIRTIO_ID_GPU};
use minixrs_server_rt::{SefConfig, diag_fmt, rd_i32, sef_startup, sys_devio, sys_getinfo};
use scanout::Scanout;

/// The one resource this driver creates: the surface, as the device sees it.
const RESOURCE_ID: u32 = 1;
/// The one scanout it uses.
const SCANOUT_ID: u32 = 0;
/// Command slot of a bring-up command and of a flush pair's transfer.
const SLOT_A: usize = 0;
/// Command slot of a flush pair's `RESOURCE_FLUSH`.
const SLOT_B: usize = 1;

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

/// A GPU that came up: everything an interrupt or a notification needs, kept
/// for the life of the process in `main`'s frame.
struct Gpu {
    t: AnyTransport,
    /// `controlq` (queue 0): every command.
    ctrlq: VirtQueue,
    line: IrqLine,
    /// Command slot 0 (bring-up, then a pair's transfer) and slot 1 (a pair's
    /// flush).
    slots: [CmdSlot; 2],
    /// The surface, checked.
    surface: Surface,
    /// Where the flush is (G8).
    flush: Flush,
    /// The heads of the pair in flight, by slot; `None` once that chain is
    /// back (or before any pair).
    heads: [Option<u16>; 2],
    /// Completed pairs this boot, for `flush ok n=1`.
    pairs: u32,
    /// The device broke: nothing more is posted and the line stays masked.
    broken: bool,
}

// Only `_start` calls `main`; under `cargo test` `_start` is gone, so `main` (and
// the helpers it alone reaches) would read as dead code.
#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    // No `init_fresh`: this driver does not publish to DS (see the module
    // docs), and has nothing else to do inside the handshake.
    let sef = sef_startup(SefConfig {
        init_fresh: None,
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        // No recovery and nothing to print: a failed handshake means this driver
        // never learned its own endpoint, so it cannot even announce the failure.
        loop {
            core::hint::spin_loop()
        }
    });

    // `adopt` prints its own failure line (`no device` on a ramfb machine).
    let mut gpu = adopt(VIRTIO_ID_GPU).and_then(bring_up);

    // Whatever bring-up did: the gates are the kernel's, not the device's.
    deny_probe();

    // The one process whose notification asks for a flush.
    let tty = boot_endpoint(TTY_PROC_NR);
    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        if msg.m_type == NOTIFY_MESSAGE {
            // Identified by the kernel-stamped source, never by payload, and
            // never answered.
            if let Some(gpu) = gpu.as_mut().filter(|g| !g.broken) {
                if msg.m_source == boot_endpoint(HARDWARE) {
                    // The kernel writes the word little-endian; `rd_i32`
                    // reads native, which on aarch64 is the same thing.
                    let pending = rd_i32(&msg, NOTIFY_IRQ_PENDING_OFF) as u32;
                    if gpu.line.fired(pending) {
                        on_interrupt(gpu);
                    }
                } else if msg.m_source == tty && gpu.flush.on_notify() == Action::Post {
                    post_pair(gpu);
                }
            }
            // Any other notification — or any at all with no working device —
            // is dropped.
            continue;
        }
        // Every request, whatever it is and whoever sent it (G11): this
        // driver has no band. Answered rather than dropped — the caller is
        // inside a SENDREC and would otherwise block forever. The reply
        // overwrites `msg.m_source`, so the target is taken first.
        let caller_e = msg.m_source;
        reply(caller_e, &mut msg, ENOSYS);
    }
}

/// The G10 battery: two calls the kernel must refuse, and with what. The
/// second case's answer depends on whether this process holds a devio
/// assignment, which is asked of the kernel again ([`devio_deny_want`]) —
/// not inferred from `adopt`, which can fail after a devio assignment and
/// succeed on an MMIO one.
#[cfg_attr(test, allow(dead_code))]
fn deny_probe() {
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    // Case 0: the firmware/TTY framebuffer selector is TTY's alone.
    let rc = sys_getinfo(GET_FRAMEBUFFER, &mut m);
    if rc != EPERM {
        diag_fmt(format_args!("deny FAIL case=0 rc={rc}"));
        return;
    }
    // Case 1: the first byte past this driver's slot (`devio_check`'s upper
    // bound). A width-4 read, aligned, so the offset alone is wrong.
    let info = sys_getinfo(GET_VIRTIO_MMIO, &mut m);
    let want = devio_deny_want(info, rd_i32(&m, GETINFO_VIRTIO_ACCESS_OFF) as u32);
    let (rc, _) = sys_devio(DEVIO_READ, 4, DEVIO_SLOT_BYTES, 0);
    if rc != want {
        diag_fmt(format_args!("deny FAIL case=1 rc={rc}"));
        return;
    }
    diag_fmt(format_args!("deny ok n=2"));
}

/// Stop using the device after a fault while serving: write `FAILED`,
/// remember it, and say why — once. The line is left masked by not
/// re-arming it.
#[cfg_attr(test, allow(dead_code))]
fn break_device(gpu: &mut Gpu, why: core::fmt::Arguments<'_>) {
    if gpu.broken {
        return;
    }
    gpu.broken = true;
    fail(&mut gpu.t);
    diag_fmt(format_args!("FAIL io {why}"));
}

/// Copy `req` into `slot`'s request buffer and chain it, device-readable,
/// before a device-writable response buffer of `resp_len` bytes. Does **not**
/// notify. The head, or `None` if a buffer would not take the bytes or the
/// queue had no descriptors.
#[cfg_attr(test, allow(dead_code))]
fn chain(q: &mut VirtQueue, slot: CmdSlot, req: &[u8], resp_len: usize) -> Option<u16> {
    let out = slot.req.prefix(req.len())?;
    if !out.write_from(0, req) {
        return None;
    }
    let inb = slot.resp.prefix(resp_len)?;
    q.add(&[out], &[inb])
}

/// Post one flush pair (G8): the transfer in slot A, the flush in slot B, one
/// notification for both. The flush machine has already said `Post`.
#[cfg_attr(test, allow(dead_code))]
fn post_pair(gpu: &mut Gpu) {
    let rect = gpu.surface.rect();
    // The rect starts at the backing's first byte: offset 0.
    let transfer = cmds::transfer_to_host_2d(RESOURCE_ID, rect, 0);
    let flush = cmds::resource_flush(RESOURCE_ID, rect);
    let a = chain(
        &mut gpu.ctrlq,
        gpu.slots[SLOT_A],
        &transfer,
        RESP_NODATA_LEN,
    );
    let b = a.and_then(|_| chain(&mut gpu.ctrlq, gpu.slots[SLOT_B], &flush, RESP_NODATA_LEN));
    let (Some(a), Some(b)) = (a, b) else {
        let free = gpu.ctrlq.num_free();
        break_device(gpu, format_args!("post free={free}"));
        return;
    };
    gpu.heads = [Some(a), Some(b)];
    gpu.t.notify(CONTROL_QUEUE);
}

/// Handle one interrupt on the device's line, in `driver-rt`'s documented
/// order: read `InterruptStatus`, acknowledge exactly those bits, walk
/// `controlq` until it is empty, re-arm. A configuration change (the device's
/// display events) walks an empty ring and re-arms.
#[cfg_attr(test, allow(dead_code))]
fn on_interrupt(gpu: &mut Gpu) {
    // The acknowledgement precedes the walk: `InterruptStatus` is a level, and
    // an ack after it could clear a completion the walk did not see.
    let bits = gpu.t.interrupt_status();
    gpu.t.interrupt_ack(bits);

    loop {
        match gpu.ctrlq.pop_used() {
            Ok(Some((head, written))) => {
                if !complete_one(gpu, head, written) {
                    return;
                }
            }
            Ok(None) => break,
            Err(fault) => {
                break_device(gpu, format_args!("ctrlq {fault:?}"));
                return;
            }
        }
    }

    let rc = gpu.line.rearm();
    if rc != OK {
        break_device(gpu, format_args!("rearm rc={rc}"));
    }
}

/// One used element of a flush pair: which chain it was, that the device
/// answered `OK_NODATA`, and what the flush machine does next. `false` once
/// the device is broken.
#[cfg_attr(test, allow(dead_code))]
fn complete_one(gpu: &mut Gpu, head: u16, written: u32) -> bool {
    let Some(which) = gpu.heads.iter().position(|h| *h == Some(head)) else {
        break_device(gpu, format_args!("head={head}"));
        return false;
    };
    gpu.heads[which] = None;

    let mut resp = [0u8; RESP_NODATA_LEN];
    let read = gpu.slots[which].resp.read_into(0, &mut resp);
    let ty = if read {
        resp_type(&resp, written)
    } else {
        None
    };
    if ty != Some(RESP_OK_NODATA) {
        // A command the device refused: the screen stops updating, which is
        // what the line says. Not `FAILED` — the device kept the ring
        // contract — but nothing more is posted.
        gpu.broken = true;
        match ty {
            Some(ty) => diag_fmt(format_args!("FAIL flush type={ty:#x} slot={which}")),
            None => diag_fmt(format_args!("FAIL flush len={written} slot={which}")),
        }
        return false;
    }

    let ends_pair = gpu.flush.completes_pair();
    let action = match gpu.flush.on_complete() {
        Ok(action) => action,
        Err(_) => {
            // Unreachable while `heads` and the machine agree: a head is
            // recorded only for a pair the machine posted.
            break_device(gpu, format_args!("flush idle head={head}"));
            return false;
        }
    };
    if ends_pair {
        gpu.pairs = gpu.pairs.saturating_add(1);
        if gpu.pairs == 1 {
            diag_fmt(format_args!("flush ok n={}", gpu.pairs));
        }
    }
    if action == Action::Post {
        post_pair(gpu);
    }
    !gpu.broken
}

/// Why a bring-up command did not answer as it should.
enum CmdFail {
    /// The device answered with this response type.
    Type(u32),
    /// The device wrote fewer bytes than a header.
    Short(u32),
    /// The device broke (already reported by [`break_device`]).
    Broken,
}

/// Send one bring-up command in slot A and wait for its answer by interrupt
/// (G7). Nothing else is in flight during bring-up, so the only element the
/// walk may find is this one. On success, `resp` holds the response's first
/// `resp.len()` bytes, its type was `want`, and the answer is the number of
/// bytes the device said it wrote.
///
/// The wait is a receive filtered to `HARDWARE`: blocked, never polling, and
/// blind to TTY's notifications, which the kernel keeps pending for the main
/// loop. A device that never answers hangs the driver here, as `virtio-blk`'s
/// does.
#[cfg_attr(test, allow(dead_code))]
fn command(gpu: &mut Gpu, req: &[u8], resp: &mut [u8], want: u32) -> Result<u32, CmdFail> {
    let Some(head) = chain(&mut gpu.ctrlq, gpu.slots[SLOT_A], req, resp.len()) else {
        let free = gpu.ctrlq.num_free();
        break_device(gpu, format_args!("add free={free}"));
        return Err(CmdFail::Broken);
    };
    gpu.t.notify(CONTROL_QUEUE);

    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    let written = loop {
        let rc = ipc_receive(boot_endpoint(HARDWARE), &mut m);
        if rc != OK {
            // Never retried in a loop: a receive that fails once would fail
            // again at once, and that is a spin.
            break_device(gpu, format_args!("receive rc={rc}"));
            return Err(CmdFail::Broken);
        }
        let pending = rd_i32(&m, NOTIFY_IRQ_PENDING_OFF) as u32;
        if !gpu.line.fired(pending) {
            continue;
        }
        let bits = gpu.t.interrupt_status();
        gpu.t.interrupt_ack(bits);
        let got = match gpu.ctrlq.pop_used() {
            Ok(Some((h, written))) if h == head => Some(written),
            Ok(Some((h, _))) => {
                break_device(gpu, format_args!("head={h} want={head}"));
                return Err(CmdFail::Broken);
            }
            Ok(None) => None,
            Err(fault) => {
                break_device(gpu, format_args!("ctrlq {fault:?}"));
                return Err(CmdFail::Broken);
            }
        };
        let rc = gpu.line.rearm();
        if rc != OK {
            break_device(gpu, format_args!("rearm rc={rc}"));
            return Err(CmdFail::Broken);
        }
        if let Some(written) = got {
            break written;
        }
    };

    if !gpu.slots[SLOT_A].resp.read_into(0, resp) {
        // Unreachable: `resp.len()` is the prefix the chain named.
        break_device(gpu, format_args!("read len={}", resp.len()));
        return Err(CmdFail::Broken);
    }
    match resp_type(resp, written) {
        Some(ty) if ty == want => Ok(written),
        Some(ty) => Err(CmdFail::Type(ty)),
        None => Err(CmdFail::Short(written)),
    }
}

/// Print a bring-up command's failure (G7): `FAIL <step> type=…` or `len=…`.
/// A broken device has said why already.
#[cfg_attr(test, allow(dead_code))]
fn report(step: &str, why: CmdFail) {
    match why {
        CmdFail::Type(ty) => diag_fmt(format_args!("FAIL {step} type={ty:#x}")),
        CmdFail::Short(len) => diag_fmt(format_args!("FAIL {step} len={len}")),
        CmdFail::Broken => {}
    }
}

/// Run bring-up steps 2–7 on an adopted device (see the module docs),
/// printing each verdict line G9 names. `Some` only for a device whose
/// scanout is set and whose first flush is posted.
#[cfg_attr(test, allow(dead_code))]
fn bring_up(adopted: Adopted) -> Option<Gpu> {
    let Adopted {
        transport: mut t,
        region,
        run,
        intid,
        slot: _,
    } = adopted;

    // Step 2: the surface, before the device is touched.
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    let rc = sys_getinfo(GET_SCANOUT, &mut m);
    if rc != OK {
        diag_fmt(format_args!("no surface rc={rc}"));
        return None;
    }
    let surface = match surface_verdict(&Scanout::decode(&m.payload)) {
        Ok(s) => s,
        Err(why) => {
            diag_fmt(format_args!("surface FAIL why={}", why.as_str()));
            return None;
        }
    };

    // Step 3: VERSION_1 and nothing else. `negotiate` begins with a reset.
    let features = match negotiate(&mut t, VGPU_WANTED_FEATURES) {
        Ok(f) => f,
        Err(NegotiateError::NoVersion1 { offered }) => {
            diag_fmt(format_args!(
                "virtio FAIL step=features offered={offered:#x}"
            ));
            return None;
        }
        Err(NegotiateError::FeaturesRejected { status }) => {
            diag_fmt(format_args!(
                "virtio FAIL step=features rejected status={status:#x}"
            ));
            return None;
        }
        Err(NegotiateError::ResetIncomplete { status }) => {
            diag_fmt(format_args!(
                "virtio FAIL step=features reset status={status:#x}"
            ));
            return None;
        }
    };

    // Step 4: `controlq`, and only it.
    let device_max = t.queue_max(CONTROL_QUEUE);
    let Some(qlayout) = clamp_queue_size(device_max).and_then(queue_layout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={CONTROL_QUEUE} max={device_max}"
        ));
        return None;
    };
    let Some(layout) = vgpu_layout(region, qlayout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q0={} len={}",
            qlayout.size, run.len
        ));
        return None;
    };
    let Some(ctrlq) = VirtQueue::new(layout.ctrlq, qlayout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={CONTROL_QUEUE} size={}",
            qlayout.size
        ));
        return None;
    };
    t.queue_enable(CONTROL_QUEUE, &ctrlq);

    // Step 5: live, and the line.
    if let Err(status) = driver_ok(&mut t) {
        fail(&mut t);
        diag_fmt(format_args!("virtio FAIL step=status status={status:#x}"));
        return None;
    }
    let line = match IrqLine::new(intid, VGPU_IRQ_NOTIFY_ID) {
        Ok(line) => line,
        Err(rc) => {
            fail(&mut t);
            diag_fmt(format_args!("virtio FAIL step=irq intid={intid} rc={rc}"));
            return None;
        }
    };
    let neighbour = intid.saturating_add(1);
    match IrqLine::new(neighbour, VGPU_IRQ_NOTIFY_ID) {
        Err(EPERM) => {}
        other => {
            let rc = other.err().unwrap_or(OK);
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=irq-deny intid={neighbour} rc={rc}"
            ));
            return None;
        }
    }

    let mut gpu = Gpu {
        t,
        ctrlq,
        line,
        slots: layout.slots,
        surface,
        flush: Flush::new(),
        heads: [None, None],
        pairs: 0,
        broken: false,
    };
    let rect = surface.rect();

    // Step 6a: what the device says its display is.
    let mut info = [0u8; RESP_DISPLAY_INFO_LEN];
    let written = match command(
        &mut gpu,
        &cmds::get_display_info(),
        &mut info,
        RESP_OK_DISPLAY_INFO,
    ) {
        Ok(written) => written,
        Err(why) => {
            report("display", why);
            return None;
        }
    };
    // Scanout 0's entry must lie inside what the device said it wrote, and
    // the scanout must be enabled (G7).
    let Some(d) = display_one(&info, written, SCANOUT_ID as usize) else {
        diag_fmt(format_args!("FAIL display len={written}"));
        return None;
    };
    if d.enabled == 0 {
        diag_fmt(format_args!("FAIL display enabled=0"));
        return None;
    }
    diag_fmt(format_args!(
        "virtio ok features={features:#x} q0={} display={}x{}",
        qlayout.size, d.rect.width, d.rect.height
    ));

    // Steps 6b–6d: the resource, its backing, the scanout.
    let mut nodata = [0u8; RESP_NODATA_LEN];
    let create =
        cmds::resource_create_2d(RESOURCE_ID, surface.format, surface.width, surface.height);
    if let Err(why) = command(&mut gpu, &create, &mut nodata, RESP_OK_NODATA) {
        report("create", why);
        return None;
    }
    let attach = cmds::attach_backing_one(RESOURCE_ID, surface.pa, surface.len);
    if let Err(why) = command(&mut gpu, &attach, &mut nodata, RESP_OK_NODATA) {
        report("attach", why);
        return None;
    }
    let scanout = cmds::set_scanout(SCANOUT_ID, RESOURCE_ID, rect);
    if let Err(why) = command(&mut gpu, &scanout, &mut nodata, RESP_OK_NODATA) {
        report("scanout", why);
        return None;
    }
    diag_fmt(format_args!(
        "scanout ok res={RESOURCE_ID} w={} h={} fmt={}",
        surface.width,
        surface.height,
        format_name(surface.format)
    ));

    // Step 7: the first flush, completed by the receive loop.
    if gpu.flush.on_notify() == Action::Post {
        post_pair(&mut gpu);
    }
    Some(gpu)
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

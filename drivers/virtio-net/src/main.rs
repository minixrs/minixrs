// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `virtio-net` driver — the network card, DS name `vnet`, boot slot
//! 14 (slice 6.9): packet I/O only.
//!
//! The kernel's boot probe assigns this driver the virtio-mmio transport that
//! carries a network card, pre-maps that register page and a contiguous DMA
//! run into this address space, and puts the transport's interrupt line on
//! this driver's allow-list. The driver brings the card up with one optional
//! feature — `VIRTIO_NET_F_MAC` — and two queues, `receiveq1` (0) and
//! `transmitq1` (1); reads the card's MAC; sends **one** frame of its own, an
//! ARP request for slirp's gateway (spec N5); and reports the frames it
//! receives. Nothing asks it to send anything: the driver has no request band
//! (phase decision H10), so it is a request-free process that answers every
//! request `ENOSYS`.
//!
//! The pure, host-tested half is [`bringup`] (the feature word, the queue
//! indices, the configuration offsets of the MAC and the layout of the DMA
//! run) and [`frames`] (the boot frame, receive decoding, which buffer came
//! back, the report cap and the transmit buffer's one-shot life). This file
//! holds the kernel calls and the register accesses around them.
//!
//! ## Publishing, whatever the device does
//!
//! `vnet_init`, the `init_fresh` callback, publishes this driver to DS
//! **unconditionally** (spec N2, 6.8's K2 rule), as `virtio-console` and
//! `virtio-input` do. Nothing looks the name up and nothing sends the driver
//! anything; the name is there because every process in the boot image can be
//! found. The process is always in its receive loop to answer.
//!
//! ## Bring-up
//!
//! [`bring_up`] runs once, after `sef_startup`, and prints exactly one verdict
//! line. The order is `virtio-input`'s, with the MAC read where that driver
//! asks what kind of input device it has:
//!
//! 1. `GET_VIRTIO_MMIO` — `ENOENT` means the kernel's probe assigned this
//!    driver no device: `no device`.
//! 2. `GET_DMA`; check the kernel's cookie (step 6's queue zeroes over it).
//! 3. `MmioTransport::new` (magic, version 2); `DeviceID` must be 1.
//! 4. `negotiate`, requesting `VIRTIO_NET_F_MAC` alone (spec N3), and
//!    `bringup::vnet_features` on the word it **accepted**: a card that
//!    offers no MAC is `virtio FAIL step=features why=no-mac`, after
//!    `FEATURES_OK` (Task 1's ruling (a)), and `driver-rt`'s `fail` then sets
//!    `FAILED`.
//! 5. **The MAC** (spec N4): six byte-wide, generation-checked reads at
//!    configuration offsets 0–5 — after `FEATURES_OK`, because the field is
//!    defined only under the negotiated `MAC`, and before `DRIVER_OK`, as
//!    `virtio-input` asks its questions.
//! 6. Size both queues, each under its own `QueueNumMax`; lay the run out
//!    (`bringup::vnet_layout`: `receiveq1`, `transmitq1`, the receive
//!    buffers two to a page, the transmit buffer); enable both queues.
//! 7. Chain **every** receive buffer into `receiveq1`, device-writable.
//! 8. `DRIVER_OK`, read back.
//! 9. Claim the INTID; a claim on `INTID + 1` must answer `EPERM`.
//! 10. Notify `receiveq1`, once.
//! 11. `virtio ok features=… rxq=… txq=… slot=… mac=…` — `rxq` and `txq` are
//!     the queues' sizes, read back from the two `VirtQueue`s. The line does
//!     not count buffers: step 7 chains one receive buffer per `receiveq1`
//!     entry and fails bring-up if any will not chain, so on a `virtio ok`
//!     line `rxq` buffers were posted — but `rxq` is printed whatever step 7
//!     did (6.9's mutation 1 skipped it and the line still read `rxq=8`). The
//!     MAC is printed lowercase, colon-separated.
//!
//! Steps 5 and 7–10 are in that order for `virtio-input`'s reasons (its module
//! docs): configuration is read while the device is not yet live, the
//! buffers are there the moment it is, and the first notification comes
//! after `DRIVER_OK` and after the claim, so whatever it provokes arrives on a
//! line this driver already owns. A failing step prints `virtio FAIL
//! step=<step> …` and abandons the rest without resetting the device; a
//! failure after `negotiate` succeeded also sets `FAILED`. No bring-up step
//! waits on a register or a ring.
//!
//! ## The two start-up proofs
//!
//! After bring-up, whatever its verdict, [`getinfo_deny_probe`] asks the
//! kernel for `GET_FRAMEBUFFER` — the screen is TTY's alone, so this driver
//! must hear `EPERM` (spec N8, 6.7's debt 3) — and prints `getinfo.deny ok
//! n=1` or `getinfo.deny FAIL case=0 rc=<rc>`. Then, on a card that came up,
//! [`send_boot_frame`] writes `frames::boot_frame` into the transmit buffer
//! and posts **exactly its first `BOOT_TX_LEN` bytes** — header and frame,
//! nothing past them — as one device-readable chain on `transmitq1`, and
//! notifies that queue. A frame that cannot be posted is `tx FAIL step=…`,
//! and nothing is ever re-sent (spec N5).
//!
//! ## From an interrupt to a report
//!
//! [`on_interrupt`] follows `driver-rt`'s documented order: read
//! `InterruptStatus`, acknowledge exactly those bits, walk both queues until
//! each is empty, re-arm the line.
//!
//! - `receiveq1`: each used element's head names a receive buffer
//!   (`frames::RxInFlight`); the buffer's first `RX_PEEK_LEN` bytes are read
//!   and `frames::decode_rx` judges the used length before it believes them.
//!   A frame is counted (`frames::RxReport`), and the first four print `rx ok
//!   len=<frame length> type=<ethertype> n=<count>`; **that same buffer is
//!   chained straight back in** before the next element is looked at, and
//!   the queue is notified once per walk if anything was.
//! - `transmitq1`: the one element that can come back is the boot frame's;
//!   `frames::TxOnce` accepts its head once and `tx ok len=42` is printed.
//!   The transmit buffer is never re-posted.
//!
//! A used length out of range, a head that carries none of this driver's
//! buffers, a buffer that will not chain back, a second or foreign transmit
//! completion, a `QueueFault`, or a refused re-arm is a fault: the device is
//! marked `FAILED`, reported once as `virtio FAIL step=io …`, and never used
//! again; its line stays masked. Neither walk has an iteration cap (spec N6).
//!
//! ## What a caller hears
//!
//! A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt path; any other
//! `NOTIFY_MESSAGE` is dropped; neither is answered. **Every** request is
//! answered `ENOSYS` (spec N7): there is no band, and a caller inside a
//! `SENDREC` must not be left waiting (the Always-reply rule).
//!
//! The driver never polls — it blocks in `receive` between messages — and
//! never exits: the kernel halts if a process holding a virtio assignment
//! exits or execs (the DMA-run debt). Its only `unsafe` is the two `driver-rt`
//! constructors that adopt the kernel's mappings, in [`bring_up`].

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so `bringup`'s and `frames`'s logic get host-runnable unit
// tests. The test harness needs `std` and its own entry point, so
// `no_std`/`no_main` and the `_start` shim below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod bringup;
mod frames;

use bringup::{
    ETH_ALEN, RX_BUFS_MAX, RX_QUEUE, TX_QUEUE, VIRTIO_NET_CFG_MAC_OFF, VNET_IRQ_NOTIFY_ID,
    VNET_WANTED_FEATURES, vnet_features, vnet_layout,
};
use frames::{
    BOOT_FRAME_LEN, BOOT_TX_LEN, RX_PEEK_LEN, RxInFlight, RxReport, TxOnce, boot_frame, decode_rx,
};
use minixrs_driver_rt::transport::{NegotiateError, config_read_u8, driver_ok, fail, negotiate};
use minixrs_driver_rt::{
    DmaBuf, DmaRegion, DmaRun, IrqLine, MmioError, MmioTransport, Transport, VirtQueue,
    clamp_queue_size, cookie_ok, queue_layout, reply,
};
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    GET_DMA, GET_FRAMEBUFFER, GET_VIRTIO_MMIO, GETINFO_DMA_LEN_OFF, GETINFO_DMA_PA_OFF,
    GETINFO_DMA_VA_OFF, GETINFO_VIRTIO_INTID_OFF, GETINFO_VIRTIO_SLOT_OFF, GETINFO_VIRTIO_VA_OFF,
    NOTIFY_IRQ_PENDING_OFF, SYS_GETINFO_NAME_LEN,
};
use minixrs_kernel_shared::com::{HARDWARE, boot_endpoint};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::{ENOENT, ENOSYS, EPERM, OK};
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_kernel_shared::virtio::VIRTIO_ID_NET;
use minixrs_server_rt::{
    SefConfig, diag_fmt, rd_i32, rd_u64, sef_publish_to_ds, sef_startup, sys_getinfo,
};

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

/// A card that came up: everything an interrupt needs, kept for the life of
/// the process in `main`'s frame.
struct Nic {
    t: MmioTransport,
    /// `receiveq1` (queue 0): every receive buffer, whenever the device has it.
    rxq: VirtQueue,
    /// `transmitq1` (queue 1): the boot frame, once.
    txq: VirtQueue,
    line: IrqLine,
    /// The card's own address, read in bring-up step 5.
    mac: [u8; ETH_ALEN],
    /// The receive buffers (device-writable): the first `rxq.size()` entries
    /// are `Some`. A buffer is read only between the device returning it and
    /// the handler chaining it back in.
    rx_bufs: [Option<DmaBuf>; RX_BUFS_MAX],
    /// Which receive buffer each chain in `receiveq1` carries.
    rx_in_flight: RxInFlight,
    /// Frames received, and which of them get an `rx ok` line.
    report: RxReport,
    /// The transmit buffer (driver-written). Only its first `BOOT_TX_LEN`
    /// bytes are ever posted, once.
    tx_buf: DmaBuf,
    /// The transmit buffer's one-shot life.
    tx: TxOnce,
    /// The device broke the ring contract or can no longer be waited on. Set
    /// once by [`break_device`]; its line is never re-armed after that.
    broken: bool,
}

// Only `_start` calls `main`; under `cargo test` `_start` is gone, so `main` (and
// the helpers it alone reaches) would read as dead code.
#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    let sef = sef_startup(SefConfig {
        init_fresh: Some(vnet_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        // No recovery and nothing to print: a failed handshake means this driver
        // never learned its own endpoint, so it cannot even announce the failure.
        loop {
            core::hint::spin_loop()
        }
    });

    // After `sef_startup`, not inside `vnet_init`: a callback that fails
    // leaves the driver spinning with no way to say why, where this prints a
    // verdict. `None` is no working device — none assigned, or a failed step.
    let mut nic = bring_up();

    // Whatever the device did: the gate is the kernel's, not the card's.
    getinfo_deny_probe();

    // The one frame this driver ever sends (spec N5), after `DRIVER_OK` and
    // the claim — both inside `bring_up`.
    if let Some(nic) = nic.as_mut() {
        send_boot_frame(nic);
    }

    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        // An interrupt notification is identified by the kernel-stamped source,
        // never by payload, and gets no reply. A broken device's line is left
        // masked.
        if msg.m_source == boot_endpoint(HARDWARE) && msg.m_type == NOTIFY_MESSAGE {
            if let Some(nic) = nic.as_mut() {
                // The kernel writes the word little-endian; `rd_i32` reads
                // native, which on aarch64 is the same thing.
                let pending = rd_i32(&msg, NOTIFY_IRQ_PENDING_OFF) as u32;
                if !nic.broken && nic.line.fired(pending) {
                    on_interrupt(nic);
                }
            }
            continue;
        }
        // Any other notification has no sender waiting in a SENDREC: drop it,
        // never answer it.
        if msg.m_type == NOTIFY_MESSAGE {
            continue;
        }
        // Every request, whatever it is and whoever sent it (spec N7): this
        // driver has no band. Answered rather than dropped — the caller is
        // inside a SENDREC and would otherwise block forever. The reply
        // overwrites `msg.m_source`, so the target is taken first.
        let caller_e = msg.m_source;
        reply(caller_e, &mut msg, ENOSYS);
    }
}

/// SEF fresh-init callback: publish to DS, whatever the device turns out to be
/// (spec N2).
///
/// Unconditional, as `virtio-input`'s: nothing looks the name up, and a miss
/// would tell nobody anything. Nothing here touches the device or the kernel's
/// assignment — [`bring_up`] asks, after the handshake, and reports.
///
/// Always `OK`: a non-`OK` return fails `sef_startup` and leaves the driver
/// spinning with no way to say why. A failed publish is reported instead (the
/// debug channel is up before this callback runs), and the driver carries on.
#[cfg_attr(test, allow(dead_code))]
fn vnet_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    let rc = sef_publish_to_ds(name);
    if rc != OK {
        diag_fmt(format_args!("ds FAIL rc={rc}"));
    }
    OK
}

/// This driver's own `getinfo.deny` battery (spec N8): one case,
/// `GET_FRAMEBUFFER`, which only TTY may have. `vnet` holds the two virtio
/// selectors, so a gate that let every virtio driver through would answer it
/// here — the too-wide direction 6.7's mutation 4 could not reach. TTY's
/// `getinfo_deny_probe` is the shape.
#[cfg_attr(test, allow(dead_code))]
fn getinfo_deny_probe() {
    const DENIED: [i32; 1] = [GET_FRAMEBUFFER];
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    for (i, &sel) in DENIED.iter().enumerate() {
        let rc = sys_getinfo(sel, &mut m);
        if rc != EPERM {
            diag_fmt(format_args!("getinfo.deny FAIL case={i} rc={rc}"));
            return;
        }
    }
    diag_fmt(format_args!("getinfo.deny ok n={}", DENIED.len()));
}

/// Stop using the device: write `FAILED`, remember it, and say why — once. The
/// interrupt line is left masked by not re-arming it.
#[cfg_attr(test, allow(dead_code))]
fn break_device(nic: &mut Nic, why: core::fmt::Arguments<'_>) {
    if nic.broken {
        return;
    }
    nic.broken = true;
    fail(&mut nic.t);
    diag_fmt(format_args!("virtio FAIL step=io {why}"));
}

/// Chain receive buffer `idx`, device-writable, into `receiveq1` and record
/// which head carries it. **Does not notify the device** — bring-up notifies
/// once after `DRIVER_OK` and the handler once per walk.
///
/// `false` if there is no such buffer, the queue has no descriptor for it, or
/// the head it answered is already recorded as carrying a buffer. With every
/// buffer either chained or just returned, each of those is bookkeeping that
/// no longer adds up.
///
/// Takes the three fields rather than a [`Nic`] because bring-up chains the
/// buffers before a `Nic` exists.
#[cfg_attr(test, allow(dead_code))]
fn chain_rx_buf(
    rxq: &mut VirtQueue,
    in_flight: &mut RxInFlight,
    bufs: &[Option<DmaBuf>; RX_BUFS_MAX],
    idx: usize,
) -> bool {
    let Some(buf) = bufs.get(idx).copied().flatten() else {
        return false;
    };
    let Some(head) = rxq.add(&[], &[buf]) else {
        return false;
    };
    in_flight.post(head, idx)
}

/// Post the boot frame on `transmitq1`, once (spec N5): build it, write it to
/// the front of the transmit buffer, and chain **exactly those `BOOT_TX_LEN`
/// bytes** as one device-readable descriptor — the header and the 42-byte
/// frame, not the whole 1526-byte buffer. `tx FAIL step=…` if any of that is
/// refused; nothing is retried.
#[cfg_attr(test, allow(dead_code))]
fn send_boot_frame(nic: &mut Nic) {
    let frame = boot_frame(nic.mac);
    let Some(buf) = nic.tx_buf.prefix(BOOT_TX_LEN) else {
        diag_fmt(format_args!(
            "tx FAIL step=prefix len={BOOT_TX_LEN} buf={}",
            nic.tx_buf.len()
        ));
        return;
    };
    if !buf.write_from(0, &frame) {
        diag_fmt(format_args!("tx FAIL step=write len={BOOT_TX_LEN}"));
        return;
    }
    let Some(head) = nic.txq.add(&[buf], &[]) else {
        diag_fmt(format_args!("tx FAIL step=add free={}", nic.txq.num_free()));
        return;
    };
    if !nic.tx.sent(head) {
        // Unreachable: this is the one call, and `TxOnce` starts idle.
        diag_fmt(format_args!("tx FAIL step=again head={head}"));
        return;
    }
    nic.t.notify(TX_QUEUE);
}

/// Handle one interrupt on the device's line, in `driver-rt`'s documented
/// order: read `InterruptStatus`, acknowledge exactly those bits, walk
/// `receiveq1` and then `transmitq1` until each is empty, re-arm.
///
/// A fault — see the module docs — ends the device and the handler at once:
/// the offending buffer is **not** re-posted, a `QueueFault` is sticky, and
/// the line stays masked. On a healthy device the line is re-armed after
/// every interrupt, including one whose walks found nothing (a configuration
/// change).
#[cfg_attr(test, allow(dead_code))]
fn on_interrupt(nic: &mut Nic) {
    // The acknowledgement precedes the walks: `InterruptStatus` is a level, and
    // an ack after them could clear a completion they did not see.
    let bits = nic.t.interrupt_status();
    nic.t.interrupt_ack(bits);

    if !walk_rx(nic) || !walk_tx(nic) {
        return;
    }

    // A line that cannot be re-armed delivers nothing more. That device is
    // unusable.
    let rc = nic.line.rearm();
    if rc != OK {
        break_device(nic, format_args!("rearm rc={rc}"));
    }
}

/// Walk `receiveq1` until it is empty: report each frame (the first four),
/// chain its buffer straight back in, and notify the queue once if anything
/// was. `false` once the device is broken.
#[cfg_attr(test, allow(dead_code))]
fn walk_rx(nic: &mut Nic) -> bool {
    let mut reposted = false;
    loop {
        match nic.rxq.pop_used() {
            Ok(Some((head, written))) => {
                let Some(idx) = nic.rx_in_flight.complete(head) else {
                    break_device(nic, format_args!("rx head={head}"));
                    return false;
                };
                let mut peek = [0u8; RX_PEEK_LEN];
                let read = nic
                    .rx_bufs
                    .get(idx)
                    .copied()
                    .flatten()
                    .is_some_and(|buf| buf.read_into(0, &mut peek));
                if !read {
                    // Unreachable: `idx` is one `chain_rx_buf` recorded, and
                    // every receive buffer is `RX_BUF_LEN` bytes.
                    break_device(nic, format_args!("rx buf={idx}"));
                    return false;
                }
                // The length is the device's word; `decode_rx` judges it before
                // it believes a byte of `peek`.
                match decode_rx(written, &peek) {
                    Ok(frame) => {
                        if let Some(n) = nic.report.record() {
                            diag_fmt(format_args!(
                                "rx ok len={} type={:#06x} n={n}",
                                frame.len, frame.ethertype
                            ));
                        }
                    }
                    Err(fault) => {
                        break_device(nic, format_args!("why={} len={written}", fault.as_str()));
                        return false;
                    }
                }
                // The device gets the buffer back before the next element is
                // looked at: it drops a frame it has no buffer for.
                if !chain_rx_buf(&mut nic.rxq, &mut nic.rx_in_flight, &nic.rx_bufs, idx) {
                    let free = nic.rxq.num_free();
                    break_device(nic, format_args!("rx add buf={idx} free={free}"));
                    return false;
                }
                reposted = true;
            }
            Ok(None) => break,
            Err(fault) => {
                break_device(nic, format_args!("rxq {fault:?}"));
                return false;
            }
        }
    }
    // One notification for everything the walk chained back in.
    if reposted {
        nic.t.notify(RX_QUEUE);
    }
    true
}

/// Walk `transmitq1` until it is empty. The one element that may come back is
/// the boot frame's, once: `tx ok`. Anything else is a fault. The transmit
/// buffer is never re-posted. `false` once the device is broken.
#[cfg_attr(test, allow(dead_code))]
fn walk_tx(nic: &mut Nic) -> bool {
    loop {
        match nic.txq.pop_used() {
            Ok(Some((head, _written))) => {
                // The used length of a device-readable chain says nothing (the
                // device wrote no byte of it), so it is not looked at.
                if let Err(fault) = nic.tx.complete(head) {
                    break_device(nic, format_args!("tx {fault:?}"));
                    return false;
                }
                diag_fmt(format_args!("tx ok len={BOOT_FRAME_LEN}"));
            }
            Ok(None) => return true,
            Err(fault) => {
                break_device(nic, format_args!("txq {fault:?}"));
                return false;
            }
        }
    }
}

/// Size, lay out and enable one queue: `queue_max` under `QUEUE_SIZE`, then
/// its layout. `None`, after `FAILED` and a `virtio FAIL step=queue` line, if
/// the device has no usable queue there.
#[cfg_attr(test, allow(dead_code))]
fn size_queue(t: &mut MmioTransport, q: u16) -> Option<minixrs_driver_rt::QueueLayout> {
    let device_max = t.queue_max(q);
    let layout = clamp_queue_size(device_max).and_then(queue_layout);
    if layout.is_none() {
        fail(t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={q} max={device_max}"
        ));
    }
    layout
}

/// Run the bring-up steps once, printing one verdict line: `no device`, the
/// first failing step's `virtio FAIL step=…`, or `virtio ok …`. `Some` only for
/// the last: the device, both queues, its line and its buffers, every receive
/// buffer chained.
#[cfg_attr(test, allow(dead_code))]
fn bring_up() -> Option<Nic> {
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };

    // Step 1: where the registers are. ENOENT is the no-device path: the
    // kernel's probe found no network card to assign.
    let rc = sys_getinfo(GET_VIRTIO_MMIO, &mut m);
    if rc == ENOENT {
        diag_fmt(format_args!("no device"));
        return None;
    }
    if rc != OK {
        diag_fmt(format_args!("virtio FAIL step=getinfo rc={rc}"));
        return None;
    }
    let regs_va = rd_u64(&m, GETINFO_VIRTIO_VA_OFF);
    let intid = rd_i32(&m, GETINFO_VIRTIO_INTID_OFF) as u32;
    let slot = rd_i32(&m, GETINFO_VIRTIO_SLOT_OFF) as u32;

    // Step 2: the DMA run, and the proof that its VA and PA are the same memory.
    let rc = sys_getinfo(GET_DMA, &mut m);
    if rc != OK {
        diag_fmt(format_args!("virtio FAIL step=dma rc={rc}"));
        return None;
    }
    let run = DmaRun {
        va: rd_u64(&m, GETINFO_DMA_VA_OFF),
        pa: rd_u64(&m, GETINFO_DMA_PA_OFF),
        len: rd_u64(&m, GETINFO_DMA_LEN_OFF),
    };
    // SAFETY: `run` is the kernel's own `GET_DMA` report (`rc == OK` above): it
    // mapped `run.len` bytes of RAM starting at `run.pa` read-write at `run.va`
    // in this address space alone, and never unmaps them — a process holding a
    // virtio assignment may not exit or exec (T7). No Rust reference to that
    // memory exists or is ever made: this driver reaches it only through the
    // `DmaRegion` built here and the two `QueueMem`s and the packet-buffer
    // `DmaBuf`s that come out of it. This is the only place the run is adopted.
    let region = unsafe { DmaRegion::new(run) };
    // The cookie is the run's first eight bytes; the stamp is 8-aligned (T7).
    let Some(region) = region.filter(|_| run.va.is_multiple_of(8) && run.len >= 8) else {
        diag_fmt(format_args!(
            "virtio FAIL step=dma va={:#x} len={}",
            run.va, run.len
        ));
        return None;
    };
    // A volatile byte copy that makes no buffer handle: these eight bytes are in
    // the page step 6 splits off for `receiveq1`, which no `DmaBuf` may ever
    // cover. The kernel writes the word in its native order, which on aarch64
    // is little-endian.
    let mut word = [0u8; 8];
    let read = region.peek(0, &mut word);
    let word = u64::from_le_bytes(word);
    if !read || !cookie_ok(word, run.pa) {
        diag_fmt(format_args!(
            "virtio FAIL step=dma cookie={word:#x} pa={:#x}",
            run.pa
        ));
        return None;
    }
    // The stamp is not cleared here: that would take a writable handle on the
    // queue page. `VirtQueue::new` zeroes the queue's bytes, these among them.

    // Step 3: the transport, and that it is a network card.
    // SAFETY: `regs_va` is `VIRTIO_MMIO_PAGE_VA` plus the slot's 0x200-aligned
    // offset in its page, which the kernel mapped Device-RW in this address space
    // alone (T5) and reported through `GET_VIRTIO_MMIO`; the 0x200-byte window
    // lies inside that page, and nothing else here touches it. `new` re-checks
    // the magic, which is the proof the VA is the device the kernel probed.
    let mut t = match unsafe { MmioTransport::new(regs_va) } {
        Ok(t) => t,
        Err(MmioError::BadMagic(magic)) => {
            diag_fmt(format_args!("virtio FAIL step=transport magic={magic:#x}"));
            return None;
        }
        Err(MmioError::LegacyVersion(version)) => {
            diag_fmt(format_args!(
                "virtio FAIL step=transport version={version} need -global virtio-mmio.force-legacy=false"
            ));
            return None;
        }
    };
    let id = t.device_id();
    if id != VIRTIO_ID_NET {
        diag_fmt(format_args!("virtio FAIL step=id id={id}"));
        return None;
    }

    // Step 4: `MAC` and nothing else (spec N3). `negotiate` begins with a
    // reset, which takes the device back from whatever state it was handed
    // over in.
    let accepted = match negotiate(&mut t, VNET_WANTED_FEATURES) {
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
    // Judged on the word `negotiate` accepted (Task 1's ruling (a)): a card
    // with no `MAC` has `FEATURES_OK` at this point, and `fail` adds `FAILED`.
    let features = match vnet_features(accepted) {
        Ok(f) => f,
        Err(why) => {
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=features why={} accepted={accepted:#x}",
                why.as_str()
            ));
            return None;
        }
    };

    // Step 5: the MAC (spec N4), byte-wide and generation-checked, while the
    // device is not yet live.
    let mut mac = [0u8; ETH_ALEN];
    for (i, byte) in mac.iter_mut().enumerate() {
        let off = VIRTIO_NET_CFG_MAC_OFF.saturating_add(i);
        let Some(b) = config_read_u8(&t, off) else {
            fail(&mut t);
            diag_fmt(format_args!("virtio FAIL step=mac off={off}"));
            return None;
        };
        *byte = b;
    }

    // Step 6: size, lay out and enable both queues — and only them (spec N3).
    let rx_layout = size_queue(&mut t, RX_QUEUE)?;
    let tx_layout = size_queue(&mut t, TX_QUEUE)?;
    let Some(layout) = vnet_layout(region, rx_layout, tx_layout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue rxq={} txq={} len={}",
            rx_layout.size, tx_layout.size, run.len
        ));
        return None;
    };
    // Each queue lives on its own page of the run, split off before any buffer
    // existed and moved into the queue here, so nothing else in this driver can
    // write a descriptor. The device-visible addresses come out of that
    // `QueueMem`, which is why enabling a queue is safe code.
    let Some(mut rxq) = VirtQueue::new(layout.rxq, rx_layout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={RX_QUEUE} size={}",
            rx_layout.size
        ));
        return None;
    };
    let Some(txq) = VirtQueue::new(layout.txq, tx_layout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={TX_QUEUE} size={}",
            tx_layout.size
        ));
        return None;
    };
    t.queue_enable(RX_QUEUE, &rxq);
    t.queue_enable(TX_QUEUE, &txq);

    // Step 7: every receive buffer to the device, before it goes live. One per
    // `receiveq1` entry — `vnet_layout` made exactly `rxq.size()` of them — so
    // the queue is full and stays full but for the buffer the handler is
    // holding inside one walk.
    let rx_bufs = layout.rx_bufs;
    let mut rx_in_flight = RxInFlight::new();
    for idx in 0..usize::from(rxq.size()) {
        if !chain_rx_buf(&mut rxq, &mut rx_in_flight, &rx_bufs, idx) {
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=rx-post buf={idx} free={}",
                rxq.num_free()
            ));
            return None;
        }
    }

    // Step 8: live.
    if let Err(status) = driver_ok(&mut t) {
        fail(&mut t);
        diag_fmt(format_args!("virtio FAIL step=status status={status:#x}"));
        return None;
    }

    // Step 9: the line, and that the allow-list holds exactly that one. The
    // claim leaves the line unmasked; every delivery masks it until `rearm`.
    let line = match IrqLine::new(intid, VNET_IRQ_NOTIFY_ID) {
        Ok(line) => line,
        Err(rc) => {
            fail(&mut t);
            diag_fmt(format_args!("virtio FAIL step=irq intid={intid} rc={rc}"));
            return None;
        }
    };
    let neighbour = intid.saturating_add(1);
    match IrqLine::new(neighbour, VNET_IRQ_NOTIFY_ID) {
        Err(EPERM) => {}
        Err(rc) => {
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=irq-deny intid={neighbour} rc={rc}"
            ));
            return None;
        }
        Ok(_) => {
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=irq-deny intid={neighbour} rc={OK}"
            ));
            return None;
        }
    }

    // Step 10: tell the device the receive buffers are there — after
    // `DRIVER_OK`, which a notification may not precede, and after the claim.
    // From here a frame's interrupt becomes a notification the main loop
    // receives.
    t.notify(RX_QUEUE);

    // Step 11.
    let [m0, m1, m2, m3, m4, m5] = mac;
    diag_fmt(format_args!(
        "virtio ok features={features:#x} rxq={} txq={} slot={slot} \
         mac={m0:02x}:{m1:02x}:{m2:02x}:{m3:02x}:{m4:02x}:{m5:02x}",
        rxq.size(),
        txq.size()
    ));
    Some(Nic {
        t,
        rxq,
        txq,
        line,
        mac,
        rx_bufs,
        rx_in_flight,
        report: RxReport::new(),
        tx_buf: layout.tx_buf,
        tx: TxOnce::new(),
        broken: false,
    })
}

// The freestanding panic handler; under `cargo test` std supplies its own.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

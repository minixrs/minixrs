// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `virtio-input` driver — the keyboard, DS name `vinput`, boot slot
//! 13 (slice 6.8).
//!
//! The kernel's boot probe assigns this driver the virtio-mmio transport that
//! carries an input device, pre-maps that register page and a contiguous DMA
//! run into this address space, and puts the transport's interrupt line on this
//! driver's allow-list. The driver checks that the device is a keyboard, brings
//! it up with no optional feature and one queue — `eventq`, queue 0 — and turns
//! every key event the device reports into one 4-byte
//! `kernel-shared::input::KeyEvent` record. It serves those records over
//! `CDEV_READ` on its one minor, `CDEV_MINOR_KBD`, **to the terminal driver and
//! to nobody else**: TTY owns the keymap (phase decision H8), so no byte of
//! text exists on this side of the boundary.
//!
//! ## Publishing, whatever the device does
//!
//! `vinput_init`, the `init_fresh` callback, publishes this driver to DS
//! **unconditionally** (spec K2), as `virtio-console` does. Nothing looks the
//! name up — TTY names this driver by its boot endpoint (spec K7), and so does
//! VFS's denial probe — so the name is there for the reason every server's is:
//! a process in the boot image can be found. The process is always in its
//! receive loop to answer.
//!
//! ## Bring-up
//!
//! [`bring_up`] runs once, after `sef_startup`, and prints exactly one verdict
//! line:
//!
//! 1. `GET_VIRTIO_MMIO` — `ENOENT` means the kernel's probe assigned this
//!    driver no device: `no device`.
//! 2. `GET_DMA`; check the kernel's cookie (step 6's queue zeroes over it).
//! 3. `MmioTransport::new` (magic, version 2); `DeviceID` must be 18.
//! 4. `negotiate`, requesting nothing (spec K3): virtio-input defines no
//!    feature bit, so the accepted word is `VIRTIO_F_VERSION_1` alone.
//! 5. **What kind of input device** (spec K4). A mouse and a tablet are
//!    `DeviceID` 18 as well, so the device is asked: `select = EV_BITS` with
//!    `subsel = EV_KEY`, then `EV_REL`, then `EV_ABS`, each one
//!    `driver-rt` `config_write_then_read_u8` — the two selector bytes written
//!    and `size` (and, for the keys, the bitmap) read back byte-wide inside one
//!    generation-checked attempt. `bringup::keyboard_kind` decides; anything
//!    but "keys, no relative axis, no absolute axis" is `virtio FAIL step=kind
//!    why=<reason>`. Then `select = ID_NAME` the same way, for the verdict
//!    line.
//! 6. Size `eventq` under the device's `QueueNumMax`, lay the two pages out
//!    (`bringup::vinput_layout`: the queue, then one page of 8-byte event
//!    buffers, one per queue entry) and enable the queue. `statusq` (queue 1,
//!    LED state toward the device) is never sized or enabled.
//! 7. Chain **every** event buffer into `eventq`, device-writable.
//! 8. `DRIVER_OK`, read back.
//! 9. Claim the INTID; a claim on `INTID + 1` must answer `EPERM`.
//! 10. Notify `eventq`, once.
//! 11. `virtio ok features=… evq=… slot=… name=…` — `evq` is the queue's size
//!     and so the number of event buffers; `name` is the device's `ID_NAME`
//!     made one printable token.
//!
//! **Why steps 5 and 7 to 10 are in that order.** The configuration space is
//! read after `FEATURES_OK` and before `DRIVER_OK`: virtio allows a driver to
//! write device configuration only once the features are settled, and a
//! selector write to a device that is already live is a configuration *change*
//! the device reports. Measured on QEMU 11.0.3 (slice 6.8, Task 4): before
//! `DRIVER_OK` the two selector writes leave `ConfigGeneration` at 0 and
//! `InterruptStatus` at 0; one selector write after it moved the generation
//! 0 → 1 and raised the line with `InterruptStatus = 0x3`. Asked here, the
//! questions cost no interrupt.
//! The buffers go in before `DRIVER_OK` because populating the queues is part
//! of the device-specific setup that `DRIVER_OK` ends (virtio 1.x §3.1.1, step
//! 7), so the device finds all of them the moment it goes live. The queue
//! notification comes after `DRIVER_OK` because a driver must not send one
//! before it — and after the claim, so that whatever the notification
//! provokes arrives on a line this driver already owns. (`virtio-console`
//! posts its one buffer after its claim, chaining and notifying in one step;
//! here the two halves of that step sit either side of `DRIVER_OK`.)
//!
//! A failing step prints `virtio FAIL step=<step> …` and abandons the rest
//! without resetting the device or releasing anything; a failure after
//! `negotiate` succeeded also sets `FAILED` through `driver-rt`'s `fail`. No
//! bring-up step waits on a register or a ring. On success everything a
//! request needs is kept in a [`Kbd`] in `main`'s frame for the life of the
//! process.
//!
//! ## From an interrupt to a record
//!
//! [`on_interrupt`] follows `driver-rt`'s documented order: read
//! `InterruptStatus`, acknowledge exactly those bits, walk `eventq` until it
//! is empty, re-arm the line. For each used element the handler finds which
//! buffer it was (`events::InFlight`), reads that buffer's 8 bytes and asks
//! `events::decode_used`:
//!
//! - an `EV_KEY` event becomes one record in the 64-record `events::KeyRing`
//!   (a full ring drops the newest record and counts it);
//! - every other event — the `EV_SYN` that ends each report, for one — is
//!   discarded;
//! - in both cases **the same buffer is chained straight back in**, and the
//!   queue is notified once per walk, after it, if anything was;
//! - a used length that is not exactly 8, a head that is not one of this
//!   driver's buffers, a buffer that will not chain back, or any `driver-rt`
//!   `QueueFault` is a fault, not something to skip: the walk ends and the
//!   device is finished (below).
//!
//! The first `EV_KEY` event of a boot prints `key ok code=<code>`, once (spec
//! K11).
//!
//! There is a ring here, where `virtio-console` has none, because this device
//! cannot be made to wait: a report that does not fit the buffers posted is
//! dropped by the device, whole and without a word, not held (measured on QEMU
//! 11.0.3: seven keys and their `EV_SYN` in one report filled the eight
//! buffers and arrived; eight keys and theirs never did). A keyboard's report
//! is one key and its `EV_SYN` — two buffers — so eight buffers are four key
//! events between two walks. So the buffers go back at once and the records
//! wait on this side.
//!
//! ## The waiter is TTY, from the start
//!
//! The endpoint owed a `NOTIFY` is a `driver-rt::cdev::Waiter`, and it is
//! **seeded** with TTY's boot endpoint before the first message is received
//! (spec K6): the first key notifies TTY without TTY having asked. [`service`]
//! runs the handler and **then**, if at least one record was stored or the
//! device has just broken, sends the waiter its one `NOTIFY` and forgets it —
//! after the re-arm, so the line is live before TTY can come back with a read.
//! TTY pulls until it hears `EAGAIN`, and that answer records it again. A
//! `NOTIFY` that fails keeps the waiter and prints `rx FAIL notify rc=…` once
//! per boot.
//!
//! ## What a caller hears
//!
//! In this order — the first that applies:
//!
//! 1. A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt path, and any other
//!    `NOTIFY_MESSAGE` is dropped: neither is answered.
//! 2. **`EPERM`** for every request whose kernel-stamped `m_source` is not
//!    TTY's endpoint (`events::may_read`) — whatever its type, minor, grant or
//!    length, and whether or not there is a device. The gate is first so that
//!    a foreign caller learns nothing about the keyboard.
//! 3. **`ENOSYS`** for a request number that is neither `CDEV_READ` nor
//!    `CDEV_WRITE`.
//! 4. **`ENXIO`** for every `CDEV_READ` and `CDEV_WRITE`, well-formed or not,
//!    when there is no working device — none assigned, or a failed bring-up.
//! 5. **`EINVAL`** for every `CDEV_WRITE`: a keyboard takes no bytes. Nothing
//!    of the request is looked at.
//! 6. A `CDEV_READ`, in `driver-rt::cdev`'s order with one check added
//!    (`events::kbd_read_plan`): the validator's errors (`ENXIO` for a minor
//!    other than `CDEV_MINOR_KBD`, `EINVAL` for a negative length or an
//!    invalid grant id); `0` for a zero-length read; **`EINVAL`** for a
//!    non-zero read shorter than one record; **`EIO`** once the device has
//!    broken; **`EAGAIN`**, with the caller recorded as the waiter first, when
//!    no record is buffered; otherwise `min(want, buffered)` rounded **down**
//!    to whole records are peeked into a staging buffer and copied to the
//!    caller's grant, and consumed only once `SYS_SAFECOPY` has returned `OK`.
//!    A refused copy is relayed **verbatim** and consumes nothing.
//!
//! Against `virtio-console`: the absent-device `ENXIO` precedes validation in
//! both, and both answer `ENOSYS` to an unknown request number with or without
//! a device. Two things differ. The source gate, which `virtio-console` does
//! not have, comes before everything. And `CDEV_WRITE` is refused without
//! being validated, so a write to a wrong minor is `EINVAL` here where a
//! driver that serves writes would say `ENXIO`, and a write to a broken
//! keyboard is `EINVAL`, not `EIO`.
//!
//! A device that breaks the ring contract, returns something that is not one
//! whole event, or whose line can no longer be re-armed is marked `FAILED`,
//! reported once as `virtio FAIL step=io …`, and never used again: its line
//! stays masked, and the recorded waiter is sent its `NOTIFY` so that its
//! retry hears the `EIO` instead of waiting for a key that cannot come.
//!
//! The driver never polls — it blocks in `receive` between messages — and
//! never exits: the kernel halts if a process holding a virtio assignment
//! exits or execs (the DMA-run debt). The granter of every copy is the
//! kernel-stamped `m_source`, never a payload field.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so `bringup`'s and `events`'s logic get host-runnable unit
// tests. The test harness needs `std` and its own entry point, so
// `no_std`/`no_main` and the `_start` shim below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod bringup;
mod events;

use bringup::{
    EVENT_BUFS_MAX, EVENT_QUEUE, VINPUT_IRQ_NOTIFY_ID, VINPUT_WANTED_FEATURES,
    VIRTIO_INPUT_CFG_EV_BITS, VIRTIO_INPUT_CFG_ID_NAME, VIRTIO_INPUT_CFG_SELECT_OFF,
    VIRTIO_INPUT_CFG_SIZE_OFF, VIRTIO_INPUT_CFG_SUBSEL_OFF, VIRTIO_INPUT_CFG_UNION_LEN,
    VIRTIO_INPUT_CFG_UNION_OFF, VIRTIO_INPUT_EVENT_SIZE, VIRTIO_INPUT_SUBSEL_ABS,
    VIRTIO_INPUT_SUBSEL_KEY, VIRTIO_INPUT_SUBSEL_REL, keyboard_kind, printable_name, vinput_layout,
};
use events::{
    Decoded, InFlight, KbdReadPlan, KeyRing, PeekShort, decode_used, deliver, kbd_read_plan,
    may_read,
};
use minixrs_driver_rt::transport::{
    NegotiateError, config_write_then_read_u8, driver_ok, fail, negotiate,
};
use minixrs_driver_rt::{
    DmaBuf, DmaRegion, DmaRun, IrqLine, MmioError, MmioTransport, Transport, VirtQueue, cdev,
    clamp_queue_size, cookie_ok, queue_layout, reply,
};
use minixrs_ipc::ipc_notify;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    CDEV_MAX_IO, CDEV_MINOR_KBD, CDEV_READ, CDEV_WRITE, GET_DMA, GET_VIRTIO_MMIO,
    GETINFO_DMA_LEN_OFF, GETINFO_DMA_PA_OFF, GETINFO_DMA_VA_OFF, GETINFO_VIRTIO_INTID_OFF,
    GETINFO_VIRTIO_SLOT_OFF, GETINFO_VIRTIO_VA_OFF, NOTIFY_IRQ_PENDING_OFF, SAFECOPY_TO,
    SYS_GETINFO_NAME_LEN,
};
use minixrs_kernel_shared::com::{HARDWARE, TTY_PROC_NR, boot_endpoint};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::{EAGAIN, EINVAL, EIO, ENOENT, ENOSYS, ENXIO, EPERM, OK};
use minixrs_kernel_shared::ipc_const::NOTIFY_MESSAGE;
use minixrs_kernel_shared::virtio::VIRTIO_ID_INPUT;
use minixrs_server_rt::{
    SefConfig, buf_addr, diag_fmt, rd_i32, rd_u64, sef_publish_to_ds, sef_startup, sys_getinfo,
    sys_safecopy,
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

/// A keyboard that came up: everything an interrupt or a request needs, kept
/// for the life of the process in `main`'s frame.
struct Kbd {
    t: MmioTransport,
    /// `eventq` (queue 0): every event buffer, whenever the device has it.
    evq: VirtQueue,
    line: IrqLine,
    /// The event buffers (device-writable), `VIRTIO_INPUT_EVENT_SIZE` bytes
    /// each: the first `evq.size()` entries are `Some`. A buffer is read only
    /// between the device returning it and the handler chaining it back in.
    bufs: [Option<DmaBuf>; EVENT_BUFS_MAX],
    /// Which buffer each chain in `eventq` carries.
    in_flight: InFlight,
    /// The key records waiting for TTY.
    ring: KeyRing,
    /// Whether `key ok` has been printed this boot (spec K11).
    key_seen: bool,
    /// The device broke the ring contract, returned something that is not one
    /// whole event, or can no longer be waited on. Set once by
    /// [`break_device`]; every later read is `EIO`.
    broken: bool,
}

/// The endpoint owed a `NOTIFY` (spec K6), and whether a failed one has been
/// reported yet. `main`-frame state, like the [`Kbd`]; apart from it because a
/// driver with no device still has one.
struct Wake {
    /// TTY, from start-up until the first record is stored; after that,
    /// whoever was last answered `EAGAIN` — which the source gate makes TTY
    /// again.
    waiter: cdev::Waiter,
    /// Whether `rx FAIL notify` has been printed this boot.
    notify_failed: bool,
}

// Only `_start` calls `main`; under `cargo test` `_start` is gone, so `main` (and
// the helpers it alone reaches) would read as dead code.
#[cfg_attr(test, allow(dead_code))]
fn main() -> ! {
    let sef = sef_startup(SefConfig {
        init_fresh: Some(vinput_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        // No recovery and nothing to print: a failed handshake means this driver
        // never learned its own endpoint, so it cannot even announce the failure.
        loop {
            core::hint::spin_loop()
        }
    });

    // After `sef_startup`, not inside `vinput_init`: a callback that fails
    // leaves the driver spinning with no way to say why, where this prints a
    // verdict. `None` is no working device — none assigned, or a failed step —
    // and every CDEV request from TTY then answers `ENXIO` (spec K2).
    let mut kbd = bring_up();

    // The one endpoint that may read the keyboard. Its boot endpoint, not a
    // DS lookup: TTY is a boot server that cannot exit or restart in this
    // phase, so the answer could never differ (spec K7's reasoning, from the
    // other side).
    let tty = boot_endpoint(TTY_PROC_NR);
    // Seeded (spec K6): the first key must notify TTY, and TTY never asks
    // first. Recorded before the first `receive`, so no interrupt can be
    // handled ahead of it.
    let mut wake = Wake {
        waiter: cdev::Waiter::new(),
        notify_failed: false,
    };
    wake.waiter.record(tty);

    // Where the records of one read sit between the ring and the caller's
    // grant. A `main`-frame buffer rather than a static: one request is served
    // at a time.
    let mut staging = [0u8; CDEV_MAX_IO];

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
        // never by payload, and gets no reply. It is a key event, or a
        // configuration change that walks an empty ring. A broken device's line
        // is left masked.
        if msg.m_source == boot_endpoint(HARDWARE) && msg.m_type == NOTIFY_MESSAGE {
            if let Some(kbd) = kbd.as_mut() {
                // The kernel writes the word little-endian; `rd_i32` reads
                // native, which on aarch64 is the same thing.
                let pending = rd_i32(&msg, NOTIFY_IRQ_PENDING_OFF) as u32;
                if !kbd.broken && kbd.line.fired(pending) {
                    service(kbd, &mut wake);
                }
            }
            continue;
        }
        // Any other notification has no sender waiting in a SENDREC: drop it,
        // never answer it.
        if msg.m_type == NOTIFY_MESSAGE {
            continue;
        }
        // Capture the caller first: it is the reply target, the granter (never
        // a payload field) and the waiter, and the reply overwrites
        // `msg.m_source`.
        let caller_e = msg.m_source;
        let rc = if !may_read(caller_e, tty) {
            // The source gate, ahead of everything else about the request
            // (spec K6): keystrokes go to the terminal driver and nowhere
            // else. Not the request number, not the minor, not whether a
            // device exists — a foreign caller is told one thing whatever it
            // sent. A function in `events.rs`, not a comparison here, so that
            // a host test holds it.
            EPERM
        } else {
            match msg.m_type {
                // With no working device every read and write is `ENXIO`, a
                // malformed one and a zero-length one included (spec K2).
                CDEV_READ | CDEV_WRITE => match kbd.as_mut() {
                    None => ENXIO,
                    // Always replied to, and at once: with nothing buffered
                    // the answer is `EAGAIN`, never a withheld reply.
                    Some(kbd) if msg.m_type == CDEV_READ => {
                        do_read(kbd, &mut wake, &mut staging, caller_e, &msg)
                    }
                    // A keyboard takes no bytes (spec K6). No field of the
                    // request is read, so no grant is touched.
                    Some(_) => EINVAL,
                },
                // Reply rather than drop — the caller is inside a SENDREC and
                // would otherwise block forever.
                _ => ENOSYS,
            }
        };
        reply(caller_e, &mut msg, rc);
    }
}

/// SEF fresh-init callback: publish to DS, whatever the device turns out to be
/// (spec K2).
///
/// Unconditional, as `virtio-console`'s: no client reads a miss as an answer.
/// Nothing here touches the device or the kernel's assignment — [`bring_up`]
/// asks, after the handshake, and reports.
///
/// Always `OK`: a non-`OK` return fails `sef_startup` and leaves the driver
/// spinning with no way to say why. A failed publish is reported instead (the
/// debug channel is up before this callback runs), and the driver carries on:
/// both processes that send it anything name it by its boot endpoint.
#[cfg_attr(test, allow(dead_code))]
fn vinput_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    let rc = sef_publish_to_ds(name);
    if rc != OK {
        diag_fmt(format_args!("ds FAIL rc={rc}"));
    }
    OK
}

/// Stop using the device: write `FAILED`, remember it, and say why — once. The
/// interrupt line is left masked by not re-arming it.
///
/// This does not wake the waiter. A caller outside the interrupt path follows
/// it with [`wake_waiter`] ([`break_and_wake`] is the two together);
/// [`service`] does so for a break inside the handler.
#[cfg_attr(test, allow(dead_code))]
fn break_device(kbd: &mut Kbd, why: core::fmt::Arguments<'_>) {
    if kbd.broken {
        return;
    }
    kbd.broken = true;
    fail(&mut kbd.t);
    diag_fmt(format_args!("virtio FAIL step=io {why}"));
}

/// Send the recorded waiter its one `NOTIFY` and forget it (spec K6).
///
/// `NOTIFY` never blocks; if the waiter is busy — TTY is inside a `SENDREC` to
/// this driver whenever a read is being served — the kernel latches it until
/// the waiter's next plain `RECEIVE`, never as the reply to that `SENDREC`.
/// With nobody recorded nothing is sent: TTY has been told and has not yet
/// pulled down to `EAGAIN`, and the records simply wait for it.
///
/// A `NOTIFY` that fails is the only wake-up TTY gets not going out. The
/// failure is reported once per boot — TTY's and `virtio-console`'s line
/// exactly — and the waiter is recorded again, so the next key tries again.
#[cfg_attr(test, allow(dead_code))]
fn wake_waiter(wake: &mut Wake) {
    if let Some(who) = wake.waiter.take() {
        let rc = ipc_notify(who);
        if rc != OK {
            wake.waiter.record(who);
            if !wake.notify_failed {
                wake.notify_failed = true;
                diag_fmt(format_args!("rx FAIL notify rc={rc}"));
            }
        }
    }
}

/// [`break_device`], then the wake-up a stopped device owes its waiter: for a
/// break found outside the interrupt handler.
#[cfg_attr(test, allow(dead_code))]
fn break_and_wake(kbd: &mut Kbd, wake: &mut Wake, why: core::fmt::Arguments<'_>) {
    let was_broken = kbd.broken;
    break_device(kbd, why);
    if cdev::wake_due(false, was_broken, kbd.broken) {
        wake_waiter(wake);
    }
}

/// Chain event buffer `idx`, device-writable, into `eventq` and record which
/// head carries it. **Does not notify the device** — bring-up notifies once
/// after `DRIVER_OK` and the handler once per walk.
///
/// `false` if there is no such buffer, the queue has no descriptor for it, or
/// the head it answered is already recorded as carrying a buffer. With every
/// buffer either chained or just returned, each of those is bookkeeping that
/// no longer adds up.
///
/// Takes the three fields rather than a [`Kbd`] because bring-up chains the
/// buffers before a `Kbd` exists.
#[cfg_attr(test, allow(dead_code))]
fn chain_event_buf(
    evq: &mut VirtQueue,
    in_flight: &mut InFlight,
    bufs: &[Option<DmaBuf>; EVENT_BUFS_MAX],
    idx: usize,
) -> bool {
    let Some(buf) = bufs.get(idx).copied().flatten() else {
        return false;
    };
    let Some(head) = evq.add(&[], &[buf]) else {
        return false;
    };
    in_flight.post(head, idx)
}

/// Handle one interrupt on the device's line, in `driver-rt`'s documented
/// order (spec K6): read `InterruptStatus`, acknowledge exactly those bits,
/// walk `eventq` until it is empty, re-arm. Returns whether the walk stored at
/// least one record.
///
/// Each used element is one event buffer back from the device. Its head names
/// the buffer (`InFlight::complete`), its 8 bytes are read, and
/// `events::decode_used` says what it was: a key goes into the ring, anything
/// else is discarded, and either way **that same buffer is chained back in
/// before the next element is looked at**. The device is told once, after the
/// walk, if anything was chained.
///
/// A fault — a used length that is not one whole event, a head that carries
/// none of this driver's buffers, a buffer that will not chain back, the
/// queue's own `QueueFault` — ends the device and the walk at once: the
/// offending buffer is **not** re-posted, and a `QueueFault` is sticky, so
/// popping again would only report it again. The line then stays masked. On a
/// healthy device the line is re-armed after every interrupt, including one
/// whose walk found nothing (a configuration change); without that the next
/// key never arrives.
///
/// The caller is [`service`], which sends the wake-up this leaves owed.
#[cfg_attr(test, allow(dead_code))]
fn on_interrupt(kbd: &mut Kbd) -> bool {
    // The acknowledgement precedes the walk: `InterruptStatus` is a level, and
    // an ack after it could clear a completion the walk did not see.
    let bits = kbd.t.interrupt_status();
    kbd.t.interrupt_ack(bits);

    let mut stored = false;
    let mut reposted = false;
    loop {
        match kbd.evq.pop_used() {
            Ok(Some((head, written))) => {
                let Some(idx) = kbd.in_flight.complete(head) else {
                    break_device(kbd, format_args!("ev head={head}"));
                    return stored;
                };
                let mut raw = [0u8; VIRTIO_INPUT_EVENT_SIZE];
                let read = kbd
                    .bufs
                    .get(idx)
                    .copied()
                    .flatten()
                    .is_some_and(|buf| buf.read_into(0, &mut raw));
                if !read {
                    // Unreachable: `idx` is one `chain_event_buf` recorded,
                    // and every buffer is `VIRTIO_INPUT_EVENT_SIZE` bytes.
                    break_device(kbd, format_args!("ev buf={idx}"));
                    return stored;
                }
                // The length is the device's word; `decode_used` judges it
                // before it believes a byte of `raw`.
                match decode_used(written, &raw) {
                    Decoded::Key(event) => {
                        if !kbd.key_seen {
                            kbd.key_seen = true;
                            diag_fmt(format_args!("key ok code={}", event.code));
                        }
                        // A full ring keeps what it has and counts the loss.
                        if kbd.ring.push(event) {
                            stored = true;
                        }
                    }
                    Decoded::Discard => {}
                    Decoded::Fault => {
                        break_device(kbd, format_args!("ev len={written}"));
                        return stored;
                    }
                }
                // The device gets the buffer back before the next element is
                // looked at: it drops an event it has no buffer for.
                if !chain_event_buf(&mut kbd.evq, &mut kbd.in_flight, &kbd.bufs, idx) {
                    let free = kbd.evq.num_free();
                    break_device(kbd, format_args!("ev add buf={idx} free={free}"));
                    return stored;
                }
                reposted = true;
            }
            Ok(None) => break,
            Err(fault) => {
                break_device(kbd, format_args!("evq {fault:?}"));
                return stored;
            }
        }
    }
    // One notification for everything the walk chained back in.
    if reposted {
        kbd.t.notify(EVENT_QUEUE);
    }

    // A line that cannot be re-armed delivers nothing more: no key would ever
    // arrive. That device is unusable.
    let rc = kbd.line.rearm();
    if rc != OK {
        break_device(kbd, format_args!("rearm rc={rc}"));
    }
    stored
}

/// Everything one interrupt asks for: [`on_interrupt`], and **then** the
/// wake-up, if a record was stored or the device has just broken
/// (`cdev::wake_due`).
///
/// The order is the point. The handler has re-armed the line by the time the
/// `NOTIFY` goes out, so the line is live before the waiter can come back with
/// a read. (A device that broke has no line to re-arm; its waiter's retry
/// hears `EIO`.)
#[cfg_attr(test, allow(dead_code))]
fn service(kbd: &mut Kbd, wake: &mut Wake) {
    let was_broken = kbd.broken;
    let stored = on_interrupt(kbd);
    if cdev::wake_due(stored, was_broken, kbd.broken) {
        wake_waiter(wake);
    }
}

/// Serve one `CDEV_READ` from TTY on a device that came up (spec K6). Returns
/// the reply `m_type`: the byte count delivered (`> 0`, a whole number of
/// records, or `0` for a zero-length read), or a negative errno — `EAGAIN`
/// when no record is buffered, in which case `caller_e` has been recorded as
/// the waiter and is owed one `NOTIFY`; `EIO` once the device has broken.
///
/// The decision is `cdev::validate_read`'s and `events::kbd_read_plan`'s; this
/// function does what they say, in this order: validate; a zero-length read is
/// `0` before the ring is looked at; a non-zero read too short for one record
/// is `EINVAL`; a broken device is `EIO`; nothing buffered records the waiter
/// and **then** returns `EAGAIN` — the driver is single-threaded and takes no
/// interrupt between the two, so the notification for the next key cannot be
/// decided before the waiter exists.
///
/// Records are **peeked** into `staging`, copied to the caller's grant, and
/// consumed only once that copy has returned `OK`: a refused copy returns its
/// errno from here with the ring untouched.
#[cfg_attr(test, allow(dead_code))]
fn do_read(
    kbd: &mut Kbd,
    wake: &mut Wake,
    staging: &mut [u8; CDEV_MAX_IO],
    caller_e: Endpoint,
    msg: &Message,
) -> i32 {
    let req = minixrs_server_rt::cdev::parse(msg);
    let want = match cdev::validate_read(req, CDEV_MINOR_KBD) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let n = match kbd_read_plan(want, kbd.ring.len_bytes(), !kbd.broken) {
        // A legal zero-length read: no grant is written, no waiter recorded.
        KbdReadPlan::Zero => return 0,
        // No state of the ring could fit a record into this request.
        KbdReadPlan::Short => return EINVAL,
        // No key can ever arrive: refuse, rather than leave the caller waiting.
        KbdReadPlan::Stopped => return EIO,
        KbdReadPlan::Empty => {
            wake.waiter.record(caller_e);
            return EAGAIN;
        }
        KbdReadPlan::Copy(n) => n,
    };

    // Peek, copy, consume — `events::deliver` holds the order, where a host
    // test can refuse the copy: the records stay in the ring until the copy
    // has succeeded. `n` is a whole number of buffered records no larger than
    // `CDEV_MAX_IO`, so the slice exists and the peek fills all of it.
    let delivered = staging.get_mut(..n).ok_or(PeekShort).and_then(|out| {
        deliver(&mut kbd.ring, out, |bytes| {
            // Into the caller's granted buffer. `caller_e` is the
            // kernel-stamped source of this very message — the granter can be
            // nothing else.
            let addr = buf_addr(bytes);
            sys_safecopy(SAFECOPY_TO, caller_e, req.gid, req.offset, addr, n as u64)
        })
    });
    let Ok(rc) = delivered else {
        // Unreachable: `kbd_read_plan` was given this ring's own count.
        let buffered = kbd.ring.len_bytes();
        break_and_wake(kbd, wake, format_args!("peek n={n} buffered={buffered}"));
        return EIO;
    };
    if rc != OK {
        // Verbatim: EPERM ("your grant does not authorize this") and EFAULT
        // ("your buffer is not mapped") are different bugs on the caller's
        // side. Nothing was consumed: the records are owed to the next read.
        return rc;
    }

    n as i32
}

/// One generation-checked question to the device's configuration space (spec
/// K4): write `select` and `subsel`, then read `size` and — into `payload`,
/// which may be empty — the first bytes of the union they chose. Every access
/// is byte-wide. `Some(size)` when the reads were generation-stable; `None`
/// when the configuration never held still, and `payload` is then not to be
/// believed.
#[cfg_attr(test, allow(dead_code))]
fn config_select(t: &mut MmioTransport, select: u8, subsel: u8, payload: &mut [u8]) -> Option<u8> {
    let mut size = [0u8; 1];
    let stable = config_write_then_read_u8(
        t,
        &[
            (VIRTIO_INPUT_CFG_SELECT_OFF, select),
            (VIRTIO_INPUT_CFG_SUBSEL_OFF, subsel),
        ],
        &mut [
            (VIRTIO_INPUT_CFG_SIZE_OFF, &mut size),
            (VIRTIO_INPUT_CFG_UNION_OFF, payload),
        ],
    );
    stable.then_some(size[0])
}

/// Run the bring-up steps once, printing one verdict line: `no device`, the
/// first failing step's `virtio FAIL step=…`, or `virtio ok …`. `Some` only for
/// the last: the device, its queue, its line and its event buffers, every one
/// of them chained.
#[cfg_attr(test, allow(dead_code))]
fn bring_up() -> Option<Kbd> {
    let mut m = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };

    // Step 1: where the registers are. ENOENT is the no-device path: the
    // kernel's probe found no input device to assign.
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
    // `DmaRegion` built here and the one `QueueMem` and the event-buffer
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
    // the page step 6 splits off for `eventq`, which no `DmaBuf` may ever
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

    // Step 3: the transport, and that it is an input device.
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
    if id != VIRTIO_ID_INPUT {
        diag_fmt(format_args!("virtio FAIL step=id id={id}"));
        return None;
    }

    // Step 4: VERSION_1 and nothing else (spec K3). `negotiate` begins with a
    // reset, which takes the device back from whatever state it was handed
    // over in.
    let features = match negotiate(&mut t, VINPUT_WANTED_FEATURES) {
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

    // Step 5: what kind of input device this is (spec K4), asked while the
    // device is not yet live — see the module docs for why here. Three
    // questions, each its own generation-checked attempt: the key bitmap with
    // its size, then the size alone for the two axis types.
    let mut key_bits = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
    let mut sizes = [0u8; 3];
    let questions = [
        VIRTIO_INPUT_SUBSEL_KEY,
        VIRTIO_INPUT_SUBSEL_REL,
        VIRTIO_INPUT_SUBSEL_ABS,
    ];
    for (subsel, size) in questions.into_iter().zip(&mut sizes) {
        // Only the keys' bitmap is read; an axis type is refused on `size`.
        let payload: &mut [u8] = if subsel == VIRTIO_INPUT_SUBSEL_KEY {
            &mut key_bits
        } else {
            &mut []
        };
        let Some(answer) = config_select(&mut t, VIRTIO_INPUT_CFG_EV_BITS, subsel, payload) else {
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=config select={VIRTIO_INPUT_CFG_EV_BITS:#x} subsel={subsel}"
            ));
            return None;
        };
        *size = answer;
    }
    let [key_size, rel_size, abs_size] = sizes;
    if let Err(not) = keyboard_kind(&key_bits, key_size, rel_size, abs_size) {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=kind why={} key={key_size} rel={rel_size} abs={abs_size}",
            not.as_str()
        ));
        return None;
    }
    // The name, for the verdict line only: nothing is decided on it.
    let mut raw_name = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
    let Some(name_size) = config_select(&mut t, VIRTIO_INPUT_CFG_ID_NAME, 0, &mut raw_name) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=config select={VIRTIO_INPUT_CFG_ID_NAME:#x} subsel=0"
        ));
        return None;
    };
    let mut name_buf = [0u8; VIRTIO_INPUT_CFG_UNION_LEN];
    let name = printable_name(&raw_name, name_size, &mut name_buf);

    // Step 6: size, lay out and enable `eventq` — and only it (spec K3).
    let device_max = t.queue_max(EVENT_QUEUE);
    let Some(evq_size) = clamp_queue_size(device_max) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={EVENT_QUEUE} max={device_max}"
        ));
        return None;
    };
    let qlayout = queue_layout(evq_size);
    let (Some(qlayout), Some(vlayout)) =
        (qlayout, qlayout.and_then(|evq| vinput_layout(region, evq)))
    else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue evq={evq_size} len={}",
            run.len
        ));
        return None;
    };
    // The queue lives on its own page of the run, split off before any buffer
    // existed and moved into the queue here, so nothing else in this driver
    // can write a descriptor. The device-visible addresses come out of that
    // `QueueMem`, which is why enabling the queue is safe code.
    let Some(mut evq) = VirtQueue::new(vlayout.evq, qlayout) else {
        fail(&mut t);
        diag_fmt(format_args!(
            "virtio FAIL step=queue q={EVENT_QUEUE} size={evq_size}"
        ));
        return None;
    };
    t.queue_enable(EVENT_QUEUE, &evq);

    // Step 7: every event buffer to the device, before it goes live. One per
    // queue entry — `vinput_layout` made exactly `evq_size` of them — so the
    // queue is full and stays full but for the buffers the handler is holding
    // inside one walk.
    let bufs = vlayout.bufs;
    let mut in_flight = InFlight::new();
    for idx in 0..usize::from(evq_size) {
        if !chain_event_buf(&mut evq, &mut in_flight, &bufs, idx) {
            fail(&mut t);
            diag_fmt(format_args!(
                "virtio FAIL step=ev-post buf={idx} free={}",
                evq.num_free()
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
    let line = match IrqLine::new(intid, VINPUT_IRQ_NOTIFY_ID) {
        Ok(line) => line,
        Err(rc) => {
            fail(&mut t);
            diag_fmt(format_args!("virtio FAIL step=irq intid={intid} rc={rc}"));
            return None;
        }
    };
    let neighbour = intid.saturating_add(1);
    match IrqLine::new(neighbour, VINPUT_IRQ_NOTIFY_ID) {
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

    // Step 10: tell the device the buffers are there — after `DRIVER_OK`,
    // which a notification may not precede, and after the claim. From here a
    // key's interrupt becomes a notification the main loop receives.
    t.notify(EVENT_QUEUE);

    // Step 11.
    diag_fmt(format_args!(
        "virtio ok features={features:#x} evq={evq_size} slot={slot} name={name}"
    ));
    Some(Kbd {
        t,
        evq,
        line,
        bufs,
        in_flight,
        ring: KeyRing::new(),
        key_seen: false,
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

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Driver runtime library: IRQ line, virtio transport and negotiation, typed DMA
//! handles, split virtqueue, a GPT parser, the character-driver read contract,
//! the first three bring-up steps ([`adopt()`]) and two helpers every virtio
//! driver shares, [`cookie_ok`] and [`reply()`]. (The
//! BDEV request parse and validation a block driver needs live in
//! `server-rt::bdev`, not here.)
//!
//! Every virtio driver's loop follows the same order (I12): wait for
//! [`IrqLine::fired`]; read [`Transport::interrupt_status`] and
//! [`Transport::interrupt_ack`] exactly those bits; walk the used ring with
//! [`VirtQueue::pop_used`] until it returns `Ok(None)`; then [`IrqLine::rearm`].
//! An `Err(`[`QueueFault`]`)` from the walk means the device broke the ring
//! contract: nothing was skipped, and the driver stops using the device.
//!
//! The ack precedes the walk because `InterruptStatus` is level-triggered: a
//! completion that lands after the final empty `pop_used` but before an ack placed
//! after the walk would be cleared by that ack, and the re-arm would find the line
//! low, losing the interrupt. Acking first means any later completion re-raises the
//! line, and the walk (which runs after the ack) still sees everything already
//! published. The queue takes no part in interrupt handling and never waits on the
//! ring.
//!
//! The crate's `unsafe` lives in three modules. `mmio.rs` holds the register
//! accesses. `dma.rs` holds every access to memory shared with the device: one
//! `unsafe` constructor ([`DmaRegion::new`]) adopts the kernel-reported run, a
//! queue's memory is split off it first as a [`QueueMem`] that no buffer handle
//! can reach, and the bounds-checked [`DmaBuf`]s handed out of the remainder
//! carry the volatile accessors. `queue.rs` contains no `unsafe` of its own — its
//! ring accesses go through the handle it took out of its `QueueMem` — and its
//! tests are what drive `dma.rs` under Miri. `adopt.rs` holds the one call of
//! each `unsafe` constructor, [`DmaRegion::new`] and [`MmioTransport::new`], so
//! no driver needs an `unsafe` block to take its device; a once-per-process
//! latch is what makes [`adopt()`] safe to call.
//!
//! `devio.rs` (slice 6.10, G4) has none: [`DevioTransport`] is the transport of
//! a device whose register page is mapped to nobody, and each of its register
//! accesses is one `SYS_DEVIO` kernel call. [`adopt()`] hands a driver an
//! [`AnyTransport`] over the two, chosen by the kernel's `GET_VIRTIO_MMIO`
//! reply, and drivers are written against [`Transport`] alone.
//!
//! [`gpt`] is apart from all of that: a pure parser for a GUID Partition Table
//! over byte slices a block driver has already read. It does no I/O, touches no
//! device memory and has no `unsafe`.
//!
//! So is [`cdev`]: the pure half of the character-driver read contract — the
//! request validator, the order a `CDEV_READ` is answered in and the one waiter
//! owed a `NOTIFY` — shared by TTY, `virtio-console` (slice 6.6) and
//! `virtio-input` (slice 6.8), which adds one check of its own to the order. It
//! does no IPC and has no `unsafe`; each driver's `main` does what it decides.
//!
//! Two small helpers every virtio driver used to carry its own copy of live here
//! too (slice 6.8), used by every virtio driver ([`cookie_ok`] through [`adopt()`]):
//! [`cookie_ok`], the check of the kernel's stamp on the DMA run, and [`reply()`],
//! the one function in the crate that sends a message.
//!
//! # Toolchain
//!
//! No unstable features; builds on stable Rust 1.88 or newer. The crate runs
//! only on minix.rs; its queue, DMA, GPT and `cdev` logic is host-tested.

// `no_std` for the real (freestanding) build, but a normal host crate under
// `cargo test` so the pure logic gets host-runnable unit tests (as `server-rt`).
#![cfg_attr(not(test), no_std)]

pub mod adopt;
pub mod cdev;
pub mod devio;
pub mod dma;
pub mod gpt;
pub mod irq;
pub mod mmio;
pub mod queue;
pub mod reply;
pub mod transport;

pub use adopt::{AdoptFail, Adopted, AnyTransport, Window, adopt};
pub use devio::DevioTransport;
pub use dma::{DmaBuf, DmaRegion, DmaRun, QueueMem, cookie_ok};
pub use irq::IrqLine;
pub use mmio::{MmioError, MmioTransport};
pub use queue::{
    DESC_F_NEXT, DESC_F_WRITE, QUEUE_SIZE, QueueFault, QueueLayout, VirtQueue, clamp_queue_size,
    queue_layout,
};
pub use reply::reply;
pub use transport::{QueueAddrs, Transport};

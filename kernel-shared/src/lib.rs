// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Types and constants shared between the minix.rs microkernel, system servers,
//! drivers, and the user-space `minixrs-ipc` library.
//!
//! Everything in this crate is `#![no_std]` and must remain so. Behaviour
//! belongs in the kernel or in `minixrs-ipc` / `server-rt`, not here — the one
//! carve-out is pure logic the kernel cannot host-test: a predicate over an ABI
//! shape defined in this crate (e.g. [`message::user_va_ok`]), or arithmetic the
//! kernel applies at boot ([`memrange`], [`framebuffer`]), which lives here so
//! it stays host-testable.
//! Values are pinned to MINIX 3's ABI where possible (see per-module docs for
//! the specific reference header).
//!
//! # Versions and the ABI
//!
//! This crate *is* the system's ABI, so its version is the ABI's. `Message`
//! layout, call numbers, endpoints and errnos are frozen (the project's
//! decision D8) and there is C in another repository built against them: a
//! deliberate change to any of the four is at least a minor version of this
//! crate, never a patch. Additive names — a new call number in a free slot, a
//! new selector — arrive in a minor version too. `0.2.0` is the ABI as frozen
//! at the project's slice 5.6 plus the additive names of every slice since,
//! through Phase 6.
//!
//! [`rootfs`] is outside that freeze: it is the build-time to run-time format
//! of this repository's own root image, and is here because the drivers and
//! servers that check the image at run time may depend on nothing else.
//!
//! # Toolchain
//!
//! No dependencies and no unstable features; builds on stable Rust 1.88 or
//! newer.

#![no_std]

pub mod brand;
pub mod callnr;
pub mod com;
pub mod endpoint;
pub mod error;
pub mod execimage;
pub mod execstack;
pub mod fcntl;
pub mod framebuffer;
pub mod grant;
pub mod input;
pub mod ipc_const;
pub mod irq;
pub mod memrange;
pub mod message;
pub mod rootfs;
pub mod signal;
pub mod sys_limits;
pub mod uspace;
pub mod virtio;
pub mod wstatus;

pub use endpoint::{Endpoint, GenNr, PrivId, ProcNr, SysId};
pub use message::Message;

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

pub use endpoint::{Endpoint, GenNr, PrivId, ProcNr, SysId};
pub use message::Message;

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs — "MINIX 3, in Rust, for the 64-bit era".
//!
//! This umbrella crate re-exports the reusable, host-buildable libraries of the
//! [minix.rs](https://minix.rs) microkernel OS. It exists so the
//! `minixrs` name resolves to a single entry point on crates.io; the kernel,
//! servers, drivers, and userland programs are freestanding binaries that are not
//! published.
//!
//! # Modules
//!
//! - [`kernel_shared`] — the ABI: message layout, endpoints, call numbers,
//!   errno values, grants and the request bands the kernel, servers, drivers
//!   and C library share.
//! - [`ipc`] — user-space IPC wrappers over the kernel's SVC trap (aarch64).
//! - [`server_rt`] — the server runtime / SEF framework.
//! - [`driver_rt`] — the driver runtime.
//!
//! # Toolchain
//!
//! The five crates are `#![no_std]`, use no unstable feature and build on stable
//! Rust 1.88 or newer. [`ipc`] is aarch64-only; off that architecture it
//! compiles and panics if called. All five share one version, and a deliberate
//! change to the ABI in [`kernel_shared`] is at least a minor version.

#![no_std]

pub use minixrs_driver_rt as driver_rt;
pub use minixrs_ipc as ipc;
pub use minixrs_kernel_shared as kernel_shared;
pub use minixrs_server_rt as server_rt;

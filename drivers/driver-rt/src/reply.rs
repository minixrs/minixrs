// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! A driver's answer to one request (slice 6.8, spec K5).
//!
//! [`reply`] was a private function in `virtio-blk`'s and `virtio-console`'s
//! `main.rs`, each a copy of TTY's; the third virtio driver is where the copies
//! get one home. TTY keeps its own for now. It is the crate's one function that
//! sends a message, and no host test reaches it: there is no kernel to trap to.

use minixrs_ipc::ipc_send;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::endpoint::Endpoint;

/// Reply to a SENDREC caller: stamp `m_type`, zero `m_source` (the kernel
/// overwrites it on delivery), and SEND the message back.
///
/// The send's result is dropped: a caller that is no longer there to receive
/// has nothing a driver could do for it, and the driver goes back to its
/// receive loop either way.
pub fn reply(target_e: Endpoint, msg: &mut Message, m_type: i32) {
    msg.m_type = m_type;
    msg.m_source = 0;
    let _ = ipc_send(target_e, msg);
}

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Kernel-call clients for the cross-address-space copy engine (slice 5.2's
//! `SYS_SAFECOPY` / `SYS_COPY`), plus `SYS_GETINFO`, as of slice 6.1
//! `SYS_IRQCTL`, and as of slice 6.10 `SYS_DEVIO`.
//!
//! Lifted out of PM in slice 5.3, when the TTY driver became the second holder of
//! `SYS_SAFECOPY` and the marshaling would otherwise have been copied verbatim.
//! The payload layouts are documented on the two constants in
//! `kernel-shared::callnr`; this module is the single place they are written.
//!
//! Like [`crate::sef`], [`crate::ds`], and [`crate::diag`], these issue IPC traps,
//! so the module is excluded from host coverage and verified through the kernel's
//! `[ksys SYS_SAFECOPY]` / `[ksys SYS_COPY]` boot traces.
//!
//! ## The confused-deputy rule
//!
//! A server that holds these calls and serves clients that do not must take the
//! **granter from the kernel-stamped `m_source`**, never from a request payload. A
//! caller-supplied granter endpoint would let any client aim a privileged
//! cross-address-space copy at a third party's memory *through* the server. These
//! functions cannot enforce that — the granter is a parameter — so it is the
//! caller's obligation, and it binds every grant-id-carrying request in the CDEV,
//! BDEV, and FS bands.

use minixrs_ipc::ipc_sendrec;
use minixrs_kernel_shared::callnr::{
    DEVIO_OFFSET_OFF, DEVIO_OP_OFF, DEVIO_REPLY_VALUE_OFF, DEVIO_VALUE_OFF, DEVIO_WIDTH_OFF,
    IRQCTL_HOOK_ID_OFF, IRQCTL_NOTIFY_ID_OFF, IRQCTL_POLICY_OFF, IRQCTL_REQUEST_OFF,
    IRQCTL_VECTOR_OFF, SYS_COPY, SYS_DEVIO, SYS_GETINFO, SYS_IRQCTL, SYS_SAFECOPY,
};
use minixrs_kernel_shared::com::{SYSTEM, boot_endpoint};
use minixrs_kernel_shared::error::OK;
use minixrs_kernel_shared::{Endpoint, Message};

use crate::payload::{rd_i32, wr_i32, wr_u64};

/// `SYS_GETINFO` — ask the kernel for the introspection record named by
/// `request` (`GET_WHOAMI`, `GET_VIRTIO_MMIO`, …).
///
/// The kernel replies **in place**: on `OK` the reply fields are in `m.payload`,
/// laid out per the selector's documentation in `kernel-shared::callnr`. `m` is
/// reset before the call, so a caller may reuse one message buffer without a
/// stale field from a previous request reaching the kernel.
///
/// Returns `OK`, or a negative errno — `EINVAL` for an unknown selector, `EPERM`
/// for one the caller is not allowed to ask (`GET_FRAMEBUFFER` is gated on the
/// TTY driver; `GET_VIRTIO_MMIO` and `GET_DMA` are gated on the five virtio
/// driver procs, and answer `ENOENT` to one the probe gave no device).
pub fn sys_getinfo(request: i32, m: &mut Message) -> i32 {
    m.m_source = 0;
    m.m_type = SYS_GETINFO;
    m.payload = [0u8; 96];
    wr_i32(m, 0, request);
    sendrec_to_system(m)
}

/// `SYS_SAFECOPY` — copy between the range grant `gid` describes and the
/// caller's own buffer at `addr`.
///
/// `direction` is `SAFECOPY_FROM` (grant → caller) or `SAFECOPY_TO` (caller →
/// grant); `offset` is measured within the granted range, so a client can drive a
/// short-write loop by advancing it. `granter` must be the endpoint the *kernel*
/// stamped on the request being served — see the module docs.
///
/// Returns the kernel-call result: `OK`, or a negative errno. Callers should relay
/// a negative result **verbatim** rather than collapsing it, because the two
/// failures mean different things to the client: `EPERM` is "your grant does not
/// authorize this" and `EFAULT` is "your buffer is not mapped".
pub fn sys_safecopy(
    direction: i32,
    granter: Endpoint,
    gid: i32,
    offset: u64,
    addr: u64,
    bytes: u64,
) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_SAFECOPY,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, direction);
    wr_i32(&mut m, 4, granter);
    wr_i32(&mut m, 8, gid);
    wr_u64(&mut m, 16, offset);
    wr_u64(&mut m, 24, addr);
    wr_u64(&mut m, 32, bytes);
    sendrec_to_system(&mut m)
}

/// `SYS_COPY` — raw privileged copy from `(src_e, src_addr)` to
/// `(dst_e, dst_addr)`, with no grant involved. `SELF` names the caller.
///
/// There is no per-target authorization here at all: the caller's `k_call_mask`
/// bit *is* the whole check, the `SYS_VMCTL` trust stance. Only for small
/// control-plane reads on behalf of a caller the server already trusts.
pub fn sys_copy(src_e: Endpoint, src_addr: u64, dst_e: Endpoint, dst_addr: u64, bytes: u64) -> i32 {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_COPY,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, 0, src_e);
    wr_i32(&mut m, 4, dst_e);
    wr_u64(&mut m, 16, src_addr);
    wr_u64(&mut m, 24, dst_addr);
    wr_u64(&mut m, 32, bytes);
    sendrec_to_system(&mut m)
}

/// `SYS_IRQCTL` — claim, release, unmask or mask an interrupt line (slice 6.1).
///
/// `request` is the subcode (`IRQ_SETPOLICY` / `IRQ_RMPOLICY` / `IRQ_ENABLE` /
/// `IRQ_DISABLE`). `vector` (the raw GIC INTID) and `policy` (which must be 0)
/// matter only to `IRQ_SETPOLICY`. `id` is overloaded exactly as MINIX overloads
/// it: the caller's own `notify_id` (`0..=31`) on the way in to
/// `IRQ_SETPOLICY`, the kernel's 1-based hook id for the other three.
///
/// Returns `(result, word)`: the kernel-call result (`OK` or a negative errno),
/// and the reply's word at `IRQCTL_HOOK_ID_OFF` — on a successful
/// `IRQ_SETPOLICY`, the hook id to pass to the other three. The word is
/// meaningless on any other outcome.
pub fn sys_irqctl(request: i32, vector: i32, policy: i32, id: i32) -> (i32, i32) {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_IRQCTL,
        payload: [0u8; 96],
    };
    wr_i32(&mut m, IRQCTL_REQUEST_OFF, request);
    wr_i32(&mut m, IRQCTL_VECTOR_OFF, vector);
    wr_i32(&mut m, IRQCTL_POLICY_OFF, policy);
    wr_i32(&mut m, IRQCTL_NOTIFY_ID_OFF, id);
    let rc = sendrec_to_system(&mut m);
    (rc, rd_i32(&m, IRQCTL_HOOK_ID_OFF))
}

/// `SYS_DEVIO` — one register access inside the caller's own virtio-mmio
/// transport slot (slice 6.10, G3).
///
/// `op` is `DEVIO_READ` or `DEVIO_WRITE`, `width` 1 or 4, `offset` the register
/// offset within the slot, and `value` what to write (ignored for a read). The
/// kernel admits only a caller assigned `Access::Devio`, and only the accesses
/// `kernel-shared::virtio::devio_check` allows; it issues `dsb st` before every
/// write, so stores the caller made before this call reach the device first.
///
/// Returns `(result, value)`: the kernel-call result (`OK` or a negative errno)
/// and, on a successful read, the value read (a width-1 read in its low byte).
/// The value is meaningless on any other outcome.
pub fn sys_devio(op: u32, width: u32, offset: u32, value: u32) -> (i32, u32) {
    let mut m = Message {
        m_source: 0,
        m_type: SYS_DEVIO,
        payload: [0u8; 96],
    };
    // The four fields are u32s on the wire; `as i32` keeps each one's bits.
    wr_i32(&mut m, DEVIO_OP_OFF, op as i32);
    wr_i32(&mut m, DEVIO_WIDTH_OFF, width as i32);
    wr_i32(&mut m, DEVIO_OFFSET_OFF, offset as i32);
    wr_i32(&mut m, DEVIO_VALUE_OFF, value as i32);
    let rc = sendrec_to_system(&mut m);
    (rc, rd_i32(&m, DEVIO_REPLY_VALUE_OFF) as u32)
}

/// SENDREC a prepared kernel call to `SYSTEM` and flatten the two failure routes.
///
/// A trap-level failure (the SENDREC itself was refused — no `ipc_to` bit, bad
/// endpoint) and a call-level failure (the kernel ran the call and rejected it)
/// arrive by different paths, so both are checked; the same two-step every other
/// `server-rt` client uses.
fn sendrec_to_system(m: &mut Message) -> i32 {
    let trap_rc = ipc_sendrec(boot_endpoint(SYSTEM), m);
    if trap_rc != OK {
        return trap_rc;
    }
    m.m_type
}

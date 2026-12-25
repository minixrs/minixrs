// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! minix.rs `memory` driver — `/dev/null` and `/dev/zero` (slice 5.11).
//!
//! A character driver with no device behind it. MINIX 3's memory driver owns
//! these two minors (`NULL_DEV` 3, `ZERO_DEV` 5) and so does this one:
//! `CDEV_WRITE` discards and answers the full count, `CDEV_READ` answers `0`
//! for null and fills the whole request for zero. VFS finds the driver through
//! DS, where it publishes itself at start-up.
//!
//! Until pre-Phase-7 chunk 9 this driver was also a *block* driver: the kernel
//! mapped the root image into it and it served that image on the BDEV band
//! (slice 5.7), first as the root and from slice 6.3 as the fallback behind
//! `virtio-blk`. That half is gone with the root it served. The driver makes no
//! `SYS_GETINFO` call, has no kernel-built mapping, and a `BDEV_*` request is
//! answered like any other request type it does not know: `ENOSYS`.
//!
//! ## Three things worth knowing
//!
//! **This driver contains no `unsafe` block.** (The only `unsafe` tokens in the
//! crate are the two ELF-only attributes on `_start`, which every freestanding
//! binary here carries.) The one transfer it makes is `SYS_SAFECOPY` out of a
//! constant, so a client buffer that is not mapped surfaces as an `EFAULT`
//! *return value* from a kernel call.
//!
//! **The granter comes from `m_source`.** This driver holds `SYS_SAFECOPY`; its
//! clients do not. A granter field in the payload would let any client aim a
//! privileged cross-address-space copy at a third party's memory through it.
//! `server-rt`'s `cdev` module has no way to express one.
//!
//! **Nothing is clamped, and a write copies nothing.** There is no staging
//! buffer to protect, so both minors answer the whole request in one round. A
//! null/zero *write* issues no `SYS_SAFECOPY` at all, so a write with an
//! unmapped buffer succeeds — Linux's behaviour, and the reason no `bad-buf`
//! probe may ever be aimed at `/dev/null`. See `cdev.rs`.

// Freestanding for the real (bare-metal) build, but a normal host binary under
// `cargo test` so `cdev`'s logic gets host-runnable unit tests. The test harness
// needs `std` and its own entry point, so `no_std`/`no_main` and the `_start` shim
// below are all gated to `not(test)`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

minixrs_abi_note::brand!();

mod cdev;

use minixrs_ipc::ipc_send;
use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    CDEV_MAX_IO, CDEV_READ, CDEV_WRITE, SAFECOPY_TO, SYS_GETINFO_NAME_LEN,
};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_kernel_shared::error::{EINVAL, ENOSYS, OK};
use minixrs_server_rt::{SefConfig, sef_publish_to_ds, sef_startup, sys_safecopy};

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
        init_fresh: Some(mem_init),
        signal_handler: None,
    })
    .unwrap_or_else(|_| {
        // No recovery and nothing to print: a failed handshake means this driver
        // never learned its own endpoint, so it cannot even announce the failure.
        loop {
            core::hint::spin_loop()
        }
    });

    let mut msg = Message {
        m_source: 0,
        m_type: 0,
        payload: [0u8; 96],
    };
    loop {
        if sef.receive(&mut msg) != OK {
            continue;
        }
        // Capture the caller *first*: it is both the reply target and the granter,
        // and the dispatch below overwrites `msg.m_source` on the way out.
        let caller_e = msg.m_source;
        match msg.m_type {
            CDEV_WRITE => {
                let rc = do_cdev_write(&msg);
                reply(caller_e, &mut msg, rc);
            }
            CDEV_READ => {
                let rc = do_cdev_read(caller_e, &msg);
                reply(caller_e, &mut msg, rc);
            }
            // Every other request type, the block band's included: this driver
            // serves no block device (it did until pre-Phase-7 chunk 9), so a
            // `BDEV_READ` or `BDEV_WRITE` is a request it does not know. Unlike
            // DS, reply rather than drop — the caller is inside a SENDREC and
            // would otherwise block forever.
            _ => reply(caller_e, &mut msg, ENOSYS),
        }
    }
}

/// SEF fresh-init callback: publish to DS, which is how VFS finds the driver
/// behind `/dev/null` and `/dev/zero`. There is nothing else to initialise.
#[cfg_attr(test, allow(dead_code))]
fn mem_init(_endpoint: Endpoint, name: &[u8; SYS_GETINFO_NAME_LEN]) -> i32 {
    sef_publish_to_ds(name)
}

/// The bytes a `/dev/zero` read is served from: one `CDEV_MAX_IO` window of
/// zeroes, copied at advancing grant offsets until the request is filled.
///
/// A static rather than a `main`-frame local for the reason MFS's block buffer
/// is one: the address never changes. (At 256 bytes the one-page stack was never
/// the concern; `.bss` is simply the right home for a constant the kernel reads
/// through a copy call.)
static ZEROS: [u8; CDEV_MAX_IO] = [0u8; CDEV_MAX_IO];

/// Serve one `CDEV_WRITE` to a character minor. Returns the reply `m_type`: the
/// byte count "written" (`>= 0`), or a negative errno.
///
/// Both minors discard, so **no `SYS_SAFECOPY` is issued** — the grant is
/// checked for shape only ([`cdev::validate`]) — and the whole count comes back
/// in one round, `CDEV_MAX_IO` being TTY's staging limit rather than a band rule.
/// A write whose buffer is unmapped therefore succeeds, as it does on Linux,
/// because nothing reads the buffer.
#[cfg_attr(test, allow(dead_code))]
fn do_cdev_write(msg: &Message) -> i32 {
    let req = minixrs_server_rt::cdev::parse(msg);
    match cdev::validate(req) {
        Ok((_, n)) => n as i32,
        Err(e) => e,
    }
}

/// Serve one `CDEV_READ` from a character minor. Returns the reply `m_type`: the
/// byte count read (`0` is EOF), or a negative errno.
///
/// `/dev/null` is EOF. `/dev/zero` pushes [`ZEROS`] into the client's granted
/// buffer one [`cdev::zero_chunk`] at a time, advancing the grant offset, and
/// reports the full length — a short read is *legal* here but there is no
/// reason to give one. `caller_e` is the kernel-stamped source of this very
/// message: the granter can be nothing else.
///
/// A negative `SYS_SAFECOPY` result is relayed verbatim (`EPERM` vs `EFAULT` are
/// different client bugs) — **unless bytes already landed**, in which case the
/// progress is reported, `write_all`'s rule from slice 5.4: those bytes really
/// are in the buffer.
#[cfg_attr(test, allow(dead_code))]
fn do_cdev_read(caller_e: Endpoint, msg: &Message) -> i32 {
    let req = minixrs_server_rt::cdev::parse(msg);
    let (minor, len) = match cdev::validate(req) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match minor {
        cdev::Minor::Null => 0,
        cdev::Minor::Zero => {
            let mut done = 0usize;
            while done < len {
                let chunk = cdev::zero_chunk(len, done);
                let Some(offset) = req.offset.checked_add(done as u64) else {
                    return if done == 0 { EINVAL } else { done as i32 };
                };
                let rc = sys_safecopy(
                    SAFECOPY_TO,
                    caller_e,
                    req.gid,
                    offset,
                    ZEROS.as_ptr() as usize as u64,
                    chunk as u64,
                );
                if rc != OK {
                    return if done == 0 { rc } else { done as i32 };
                }
                done = done.saturating_add(chunk);
            }
            len as i32
        }
    }
}

/// Reply to a SENDREC caller: stamp `m_type`, zero `m_source` (the kernel
/// overwrites it on delivery), and SEND the message back. A copy of TTY's, for the
/// reason TTY's exists.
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

// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Kernel-call numbers — the `m_type` values for `SENDREC`s addressed to the
//! `SYSTEM` task.
//!
//! Numbering convention follows MINIX 3 `include/minix/com.h` (`KERNEL_CALL`
//! base, contiguous offsets). Only the 14 calls needed by Phase 2 are
//! defined; more are added as later phases come online.

/// Base for kernel-call numbers. Matches MINIX 3 `KERNEL_CALL`.
pub const KERNEL_CALL: i32 = 0x600;

#[allow(clippy::identity_op)] // explicit `+ 0` keeps the table aligned visually
pub const SYS_GETINFO: i32 = KERNEL_CALL + 0;
pub const SYS_PRIVCTL: i32 = KERNEL_CALL + 1;
pub const SYS_FORK: i32 = KERNEL_CALL + 2;
/// PM → kernel: replace a target proc's program image (slice 4.7, extended in
/// 5.9 and in pre-Phase-7 chunk 8). Target endpoint in payload `0..4` (i32); the
/// new proc name (NUL-padded, [`EXEC_NAME_LEN`] bytes) in `4..4+EXEC_NAME_LEN`; a
/// source selector in [`EXEC_SRC_OFF`]`..+4`; and the caller's **argument block**
/// in [`EXEC_ARGS_ADDR_OFF`] / [`EXEC_ARGS_LEN_OFF`] / [`EXEC_ARGC_OFF`] /
/// [`EXEC_ENVC_OFF`], which PM forwards unchanged from the [`PM_EXEC`] it is
/// serving.
///
/// Two source forms, and the selector is what tells them apart:
///
/// * [`EXEC_SRC_NAME`] — the `4..20` field doubles as an MXBI module name, which
///   the kernel resolves with `BootImage::module_by_name`. The slice-4.7 form.
/// * [`EXEC_SRC_GRANT`] — the image's bytes live in a *granted* buffer described
///   by [`EXEC_GRANTER_OFF`] / [`EXEC_GRANT_OFF`] / [`EXEC_LEN_OFF`], and the
///   kernel reads them through the grant with the ordinary `verify_grant`
///   validator. This is what makes exec-from-FS possible without a kernel
///   filesystem: VFS stages the file and grants it to PM, PM names the grant here
///   (decision D6 — the kernel keeps ELF authority, PM/VFS do the staging).
///
/// In **both** forms `4..20` is the proc's new name; only where the image's bytes
/// come from changes. PM passes the path's *basename*, never the path, which is
/// what keeps [`EXEC_NAME_LEN`] and `PROC_NAME_LEN` from having to grow.
///
/// **The argument block** (chunk 8) is the flat run of `argc` NUL-terminated
/// argument strings followed by `envc` NUL-terminated environment strings that
/// [`PM_EXEC`] describes. The kernel reads it itself, out of the **target's** old
/// address space, before the point of no return — PM never holds the bytes, the
/// shape the image already has. A zero [`EXEC_ARGS_LEN_OFF`] is the call as it
/// was before chunk 8: `argc` is 1, `argv[0]` is the name field, `envp` is empty,
/// and the address and both counts are ignored. With a block, `argv[0]` is the
/// block's first string and the name field is only the proc name. The refusals
/// are [`PM_EXEC`]'s — `EINVAL`, `E2BIG`, `EFAULT` — and all of them leave the
/// target on its old image.
///
/// Target-taking (like `SYS_FORK`). On success the target has the new image
/// and gets no reply, and it is **left frozen** (`RTS_NO_PRIV`, off the run
/// queue) rather than resumed: PM tells VFS and VM of the exec and then
/// releases it with `SYS_PRIVCTL(`[`PRIVCTL_SET_USER`]`)`, which is when it
/// first runs (slice 7.1). Failures return a negative errno to PM and leave
/// the target on its old image, blocked as it was.
pub const SYS_EXEC: i32 = KERNEL_CALL + 3;
pub const SYS_EXIT: i32 = KERNEL_CALL + 4;
/// Raw privileged cross-address-space copy (MINIX 3 `sys_datacopy`), real as of
/// slice 5.2. Payload: source endpoint in `0..4` (i32, `SELF` allowed),
/// destination endpoint in `4..8` (i32), source address in `16..24` (u64),
/// destination address in `24..32` (u64), byte count in `32..40` (u64).
/// No grant is involved and there is no per-target authorization — the
/// `k_call_mask` gate is the whole check, the `SYS_VMCTL` trust stance. Used
/// for small control-plane reads (e.g. VFS fetching a caller's path string).
pub const SYS_COPY: i32 = KERNEL_CALL + 5;
/// Grant-mediated cross-address-space copy, real as of slice 5.2. One call
/// number covers both directions via the selector in payload `0..4`
/// ([`SAFECOPY_FROM`] / [`SAFECOPY_TO`]). Payload: direction in `0..4` (i32),
/// granter endpoint in `4..8` (i32), grant id in `8..12` (i32), offset within
/// the granted range in `16..24` (u64), the *caller's* buffer address in
/// `24..32` (u64), and the byte count in `32..40` (u64). The kernel reads the
/// grant entry out of the granter's own address space and validates kind,
/// access, grantee, sequence, and range before copying.
pub const SYS_SAFECOPY: i32 = KERNEL_CALL + 6;
pub const SYS_IRQCTL: i32 = KERNEL_CALL + 7;
pub const SYS_VMCTL: i32 = KERNEL_CALL + 8;
pub const SYS_SCHEDULE: i32 = KERNEL_CALL + 9;
pub const SYS_SETALARM: i32 = KERNEL_CALL + 10;
pub const SYS_TIMES: i32 = KERNEL_CALL + 11;
/// Server → kernel: the servers' debug channel (slice 5.1). Subcode in payload
/// `0..4` (i32); for `DIAGCTL_CODE_DIAG`, the text length in `4..8` (i32) and
/// the text itself inline in `DIAG_TEXT_OFF..DIAG_TEXT_OFF+len`. The kernel
/// prints one console line per call, prefixed with the *caller's own* name as
/// the kernel knows it. Caller-local. MINIX 3 (`kernel/system/do_diagctl.c`)
/// passes a `(buf, len)` user pointer here; minix.rs carries the text inline
/// so the debug channel needs no user-copy machinery and cannot fault — it has
/// to work while the copy engine and grants are themselves under construction.
pub const SYS_DIAGCTL: i32 = KERNEL_CALL + 12;
/// Server → kernel: register the caller's grant table (slice 5.2). Payload:
/// entry count in `4..8` (i32; 0 clears the registration) and the table's base
/// address *in the caller's own address space* in `16..24` (u64). The kernel
/// records `(addr, entries)` in the caller's `Priv` and reads entries back out
/// of that address space on each `SYS_SAFECOPY`, so the granter pays no kernel
/// memory and may revoke unilaterally. Caller-local in effect, but it mutates
/// the caller's privilege slot, so it is routed with the target-taking calls.
/// A process on a *shared* privilege slot is rejected (`EPERM`): one table
/// address cannot describe several processes' memory.
pub const SYS_SETGRANT: i32 = KERNEL_CALL + 13;
/// Scheduler claim/release. A user-space scheduler (SCHED) calls this to take a
/// target proc under its management (`target.scheduler = caller`) or hand it
/// back to the kernel scheduler (`SCHEDCTL_FLAG_KERNEL`). Made real in slice 4.3
/// alongside `SYS_SCHEDULE`; payload layout mirrors `SYS_VMCTL` (flags in
/// `0..4`, target endpoint in `4..8`).
pub const SYS_SCHEDCTL: i32 = KERNEL_CALL + 14;
/// Raise a signal on a target proc (slice 4.5). Target endpoint in payload
/// `0..4` (i32), signal number in `4..8` (i32, `1..NSIG`). The kernel records
/// the signal in the target's pending bitmap (`cause_sig`) and notifies PM,
/// which drains via `SYS_GETKSIG` / `SYS_ENDKSIG`. This is the MINIX 3
/// non-PM-caller semantics (queue toward PM); PM's own direct-delivery branch
/// (`send_sig` to a system proc) is deferred until a consumer exists.
pub const SYS_KILL: i32 = KERNEL_CALL + 15;
/// PM → kernel: fetch the next proc with pending kernel signals (slice 4.5).
/// Reply payload: target endpoint in `0..4` (i32; `NONE` when nothing is
/// pending) and the pending-signal bitmap in `4..8` (u32). The kernel hands
/// the bitmap off (clears `Proc::sig_pending`) but leaves the target's
/// signal-pending RTS state set until `SYS_ENDKSIG` acknowledges it.
pub const SYS_GETKSIG: i32 = KERNEL_CALL + 16;
/// PM → kernel: signal processing for the target (payload `0..4`, i32) is
/// complete — clear its signal-pending RTS state (slice 4.5).
pub const SYS_ENDKSIG: i32 = KERNEL_CALL + 17;
/// virtio driver → kernel: one register access inside the caller's own
/// virtio-mmio transport slot (slice 6.10, G3) — MINIX 3's `SYS_DEVIO`
/// (`kernel/system/do_devio.c`), with the privilege's I/O table replaced by the
/// caller's one assignment. Only a driver whose assignment is
/// `virtio::Access::Devio` (its slot shares a page, so nothing is mapped) is
/// admitted; the rules are the pure `virtio::devio_check`.
///
/// | request offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..4` | u32 | [`DEVIO_OP_OFF`] | [`DEVIO_READ`] or [`DEVIO_WRITE`] |
/// | `4..8` | u32 | [`DEVIO_WIDTH_OFF`] | width in bytes: 1 or 4 |
/// | `8..12` | u32 | [`DEVIO_OFFSET_OFF`] | register offset within the caller's slot |
/// | `12..16` | u32 | [`DEVIO_VALUE_OFF`] | value to write (ignored for a read) |
///
/// The reply carries the value read (zero-extended for width 1) at
/// [`DEVIO_REPLY_VALUE_OFF`]. In the `k_call_mask` of the virtio driver slots
/// only. The call number is emitted into the C headers like every `SYS_*`; the
/// payload constants are not (no C caller).
pub const SYS_DEVIO: i32 = KERNEL_CALL + 18;

/// `SYS_DEVIO` op: read a register.
pub const DEVIO_READ: u32 = 0;
/// `SYS_DEVIO` op: write a register.
pub const DEVIO_WRITE: u32 = 1;
/// Offset of the op in a [`SYS_DEVIO`] request (u32).
pub const DEVIO_OP_OFF: usize = 0;
/// Offset of the access width in bytes in a [`SYS_DEVIO`] request (u32).
pub const DEVIO_WIDTH_OFF: usize = 4;
/// Offset of the register offset in a [`SYS_DEVIO`] request (u32).
pub const DEVIO_OFFSET_OFF: usize = 8;
/// Offset of the value to write in a [`SYS_DEVIO`] request (u32).
pub const DEVIO_VALUE_OFF: usize = 12;
/// Offset of the value read in a [`SYS_DEVIO`] reply (u32).
pub const DEVIO_REPLY_VALUE_OFF: usize = 0;

const _: () = assert!(DEVIO_READ != DEVIO_WRITE);
// The request's four u32, ordered, disjoint, inside the payload, and naturally
// aligned within the message (whose payload starts at byte 8); the reply's one.
const _: () = assert!(DEVIO_OP_OFF + 4 <= DEVIO_WIDTH_OFF);
const _: () = assert!(DEVIO_WIDTH_OFF + 4 <= DEVIO_OFFSET_OFF);
const _: () = assert!(DEVIO_OFFSET_OFF + 4 <= DEVIO_VALUE_OFF);
const _: () = assert!(DEVIO_VALUE_OFF + 4 <= 96);
const _: () = assert!(DEVIO_REPLY_VALUE_OFF + 4 <= 96);
const _: () = assert!((8 + DEVIO_OP_OFF).is_multiple_of(4));
const _: () = assert!((8 + DEVIO_WIDTH_OFF).is_multiple_of(4));
const _: () = assert!((8 + DEVIO_OFFSET_OFF).is_multiple_of(4));
const _: () = assert!((8 + DEVIO_VALUE_OFF).is_multiple_of(4));
const _: () = assert!((8 + DEVIO_REPLY_VALUE_OFF).is_multiple_of(4));

/// `SYS_SCHEDCTL` flag: revert the target to kernel scheduling
/// (`target.scheduler = NONE`). Absent → the caller claims the target as its
/// own scheduler. Matches MINIX 3 `SCHEDCTL_FLAG_KERNEL` (`include/minix/com.h`).
pub const SCHEDCTL_FLAG_KERNEL: i32 = 1 << 0;

// ---------------------------------------------------------------------------
// `SYS_SAFECOPY` direction selector (payload `0..4`).
//
// One kernel-call number covers both directions, MINIX-style, because the
// validation and the copy engine are identical either way — only the source and
// destination swap. Numbered from 1 so a zeroed payload is an obvious
// "invalid", the `VMCTL_*` / `PRIVCTL_*` / `DIAGCTL_*` convention.
// ---------------------------------------------------------------------------

/// Copy *out of* the granted range into the caller's buffer. Requires
/// `CPF_READ` on the grant.
pub const SAFECOPY_FROM: i32 = 1;
/// Copy *into* the granted range from the caller's buffer. Requires
/// `CPF_WRITE` on the grant.
pub const SAFECOPY_TO: i32 = 2;

/// Length of the proc-name field carried in the `SYS_EXEC` payload
/// (`4..4+EXEC_NAME_LEN`), NUL-padded. Sized to fit the MXBI record name field
/// (`< 20` bytes); a short name like `"worker"` fits with room to spare.
///
/// In the [`EXEC_SRC_NAME`] form this field is *also* the module name the kernel
/// resolves. In the [`EXEC_SRC_GRANT`] form it is only the name. It is `argv[0]`
/// as well when the call carries no argument block (a zero
/// [`EXEC_ARGS_LEN_OFF`]); a caller's own `argv` travels in that block, never
/// here, which is why neither this width nor `PROC_NAME_LEN` grew when arguments
/// arrived (pre-Phase-7 chunk 8).
pub const EXEC_NAME_LEN: usize = 16;

// ---------------------------------------------------------------------------
// `SYS_EXEC` source selector and the grant triple (slice 5.9, decision D6).
//
// Numbered from 1 so a zeroed payload is an obvious "invalid" rather than
// defaulting to a form — the `SAFECOPY_FROM` / `SAFECOPY_TO` convention, and the
// same reason `VMCTL_*` / `PRIVCTL_*` / `DIAGCTL_*` start at 1.
//
// There is deliberately **no grant-offset field**: the granted buffer holds the
// image starting at offset 0. That is the rule the BDEV and FS bands already
// state — a field nothing sets is a field nothing validates.
// ---------------------------------------------------------------------------

/// Offset of the `SYS_EXEC` source selector (i32).
pub const EXEC_SRC_OFF: usize = 20;

/// Source selector: resolve the `4..20` name against the MXBI boot archive.
pub const EXEC_SRC_NAME: i32 = 1;
/// Source selector: read the image out of the grant described by
/// [`EXEC_GRANTER_OFF`] / [`EXEC_GRANT_OFF`] / [`EXEC_LEN_OFF`].
pub const EXEC_SRC_GRANT: i32 = 2;

/// Offset of the granting process's endpoint in an [`EXEC_SRC_GRANT`] payload
/// (i32).
///
/// Unlike every *device* request in this file, the granter **is** a payload field
/// here, and that is not a confused deputy: `SYS_EXEC`'s caller is PM, a
/// server-grade process the kernel already trusts with a target-taking call, and
/// the grant it names was issued *to PM* by VFS. The kernel re-validates the whole
/// grant with the ordinary `verify_grant` — `who_to` must be PM's own stored
/// endpoint — so naming someone else's grant here buys nothing. The rule those
/// device bands state is about a *server* taking a granter from its own client;
/// this is the kernel taking one from a caller holding the kernel-call bit.
pub const EXEC_GRANTER_OFF: usize = 24;
/// Offset of the grant id in an [`EXEC_SRC_GRANT`] payload (i32).
pub const EXEC_GRANT_OFF: usize = 28;
/// Offset of the image's byte length in an [`EXEC_SRC_GRANT`] payload (u64, so
/// 8-aligned relative to the message base — the payload starts at message offset
/// 8, hence 32; the reasoning [`CDEV_OFFSET_OFF`] documents).
pub const EXEC_LEN_OFF: usize = 32;

/// `SYS_EXEC` **reply**: the loader's page-aligned image end (u64, `40..48`).
///
/// Reply-only, and in bytes no request field uses — past [`EXEC_LEN_OFF`]
/// (`32..40`) and before [`EXEC_ARGS_ADDR_OFF`] (`48..56`) — so it aliases
/// nothing the caller wrote. PM forwards the value to VM as
/// [`VM_EXEC_IMAGE_END_OFF`].
pub const EXEC_IMAGE_END_OFF: usize = 40;

/// Offset of the argument block's address **in the target's address space** in
/// a `SYS_EXEC` request (u64). Read only when [`EXEC_ARGS_LEN_OFF`] is nonzero.
///
/// The address is PM's client's own, forwarded from [`PM_EXEC_ARGS_ADDR_OFF`],
/// and that is not a confused deputy: the kernel reads it in the address space
/// of the call's *target*, and PM names as target the kernel-stamped `m_source`
/// of the `PM_EXEC` — so a caller can only ever point at its own memory.
pub const EXEC_ARGS_ADDR_OFF: usize = 48;
/// Offset of the argument block's length in bytes in a `SYS_EXEC` request (u64).
/// Zero means "no block": the pre-chunk-8 frame, `argv[0]` taken from the name
/// field. More than [`PM_EXEC_ARGS_MAX`] is `E2BIG`, refused unread.
pub const EXEC_ARGS_LEN_OFF: usize = 56;
/// Offset of `argc`, the number of argument strings at the head of the block, in
/// a `SYS_EXEC` request (i32). Less than 1 with a block is `EINVAL`.
pub const EXEC_ARGC_OFF: usize = 64;
/// Offset of `envc`, the number of environment strings that follow the
/// arguments in the block, in a `SYS_EXEC` request (i32). Negative is `EINVAL`.
pub const EXEC_ENVC_OFF: usize = 68;

// The `SYS_EXEC` payload fields are ordered, non-overlapping, and fit the 96-byte
// payload. `EXEC_LEN_OFF` is 8 wide (u64); the rest are 4 (i32), except the name
// field, which is `EXEC_NAME_LEN`.
const _: () = assert!(4 + EXEC_NAME_LEN <= EXEC_SRC_OFF);
const _: () = assert!(EXEC_SRC_OFF + 4 <= EXEC_GRANTER_OFF);
const _: () = assert!(EXEC_GRANTER_OFF + 4 <= EXEC_GRANT_OFF);
const _: () = assert!(EXEC_GRANT_OFF + 4 <= EXEC_LEN_OFF);
const _: () = assert!(EXEC_LEN_OFF + 8 <= 96);
const _: () = assert!((8 + EXEC_LEN_OFF).is_multiple_of(8));
// The reply-only image-end field sits past every request field, so it cannot
// alias anything the caller wrote.
const _: () = assert!(EXEC_LEN_OFF + 8 <= EXEC_IMAGE_END_OFF);
const _: () = assert!(EXEC_IMAGE_END_OFF + 8 <= 96);
// The argument-block fields (chunk 8) start at or after the end of the reply's
// image-end field, are ordered and disjoint, fit the payload, and the two u64s
// are 8-aligned within the message (whose payload starts at byte 8).
const _: () = assert!(EXEC_IMAGE_END_OFF + 8 <= EXEC_ARGS_ADDR_OFF);
const _: () = assert!(EXEC_ARGS_ADDR_OFF + 8 <= EXEC_ARGS_LEN_OFF);
const _: () = assert!(EXEC_ARGS_LEN_OFF + 8 <= EXEC_ARGC_OFF);
const _: () = assert!(EXEC_ARGC_OFF + 4 <= EXEC_ENVC_OFF);
const _: () = assert!(EXEC_ENVC_OFF + 4 <= 96);
const _: () = assert!((8 + EXEC_ARGS_ADDR_OFF).is_multiple_of(8));
const _: () = assert!((8 + EXEC_ARGS_LEN_OFF).is_multiple_of(8));
const _: () = assert!((8 + EXEC_ARGC_OFF).is_multiple_of(4));
const _: () = assert!((8 + EXEC_ENVC_OFF).is_multiple_of(4));
// Selector 0 must stay invalid, so neither form may take it.
const _: () = assert!(EXEC_SRC_NAME != 0 && EXEC_SRC_GRANT != 0);
const _: () = assert!(EXEC_SRC_NAME != EXEC_SRC_GRANT);

/// Number of kernel calls defined. Reached 18 in Phase 4 (slice 4.3 made
/// `SYS_SCHEDULE` real and added `SYS_SCHEDCTL`; slice 4.5 added the signal
/// trio `SYS_KILL` / `SYS_GETKSIG` / `SYS_ENDKSIG`) and stayed there through
/// Phase 5, which added no new call numbers — it filled in bodies for calls that
/// were already numbered and `ENOSYS`-stubbed. Slice 6.10 added `SYS_DEVIO`:
/// 19, additive under D8 (no existing value moved).
///
/// Named `NR_KERN_CALLS_PHASE4` until slice 5.1. The generated C header always
/// emitted it as `NR_KERN_CALLS`, and the two must not diverge past the slice
/// 5.6 ABI freeze.
pub const NR_KERN_CALLS: usize = 19;

/// Size of the privilege-table kernel-call mask, in bits. Sized as a single
/// `u32` chunk (32 slots) to leave headroom past Phase 4's 15 calls while
/// keeping the bitmap a single word per privilege slot.
pub const NR_SYS_CALLS: usize = 32;

const _: () = assert!(NR_SYS_CALLS >= NR_KERN_CALLS);
const _: () = assert!(NR_SYS_CALLS.is_multiple_of(32));

// ---------------------------------------------------------------------------
// `SYS_GETINFO` request sub-types.
//
// `SYS_GETINFO` is a multi-purpose introspection call: the request sub-type
// in the first 4 bytes of the message payload selects what the kernel reports
// back.
//
// **Provenance, stated accurately.** Modern MINIX 3 keeps these selectors in
// `include/minix/com.h`, numbered `0..=25`, where `GET_WHOAMI` is 19 — not 12.
// minix.rs's 12 is its own value and always was; the comment that used to claim
// otherwise (and named `include/minix/sysinfo.h`, which carries the *libsys*
// wrappers rather than the numbers) was simply wrong. The value stays as it is
// past the slice-5.6 ABI freeze — C in the musl fork depends on it — so the fix
// is to the claim, not to the number.
//
// `0..=31` is reserved for selectors that mirror a MINIX 3 one, so a future
// import can keep MINIX's number. minix.rs-specific selectors start at 32;
// the live ones are [`GET_VIRTIO_MMIO`], the first, at 65, to [`GET_SCANOUT`],
// the latest, at 68. **64 is retired, not free**: it was `GET_RAMDISK` (slice
// 5.7 until pre-Phase-7 chunk 9) and `RETIRED_GETINFO_SELECTOR` below keeps it
// from being handed out again.
// ---------------------------------------------------------------------------

/// `SYS_GETINFO` request: return the caller's endpoint, priv flags, init
/// flags, and process name. The kernel writes the reply into the payload of
/// the request message in-place; on return `m_type == OK`.
pub const GET_WHOAMI: i32 = 12;

/// Length of the `name` field in the `GET_WHOAMI` reply payload. minix.rs uses
/// the kernel's own `PROC_NAME_LEN` here rather than MINIX 3's 44-byte field —
/// the name is only used for debug/log output and the kernel never stores more
/// than 16 bytes per slot.
pub const SYS_GETINFO_NAME_LEN: usize = 16;

// The `SYS_GETINFO` selector that was `GET_RAMDISK`: "where did the kernel map
// the boot ramdisk into the `memory` driver, and how long is it" (slice 5.7).
// The ramdisk root was retired in pre-Phase-7 chunk 9 and the name, its two
// reply offsets and the kernel's arm went with it; the kernel answers 64 as it
// answers any selector it does not know, `EINVAL`.
//
// **Retired, not freed.** The number was never emitted into a C header, but a
// binary built against an older `kernel-shared` may still send it, and a new
// selector at 64 would answer that binary with a reply of another shape where
// it expects a VA and a length. So the number stays here, private — nothing can
// name it — and every live selector is asserted different from it below. A new
// `GET_*` selector takes the next number above the latest and adds its line to
// that block.
const RETIRED_GETINFO_SELECTOR: i32 = 64;

// minix.rs-specific, so clear of the `0..=31` block reserved for MINIX
// 3-mirrored numbers — which is why no mirrored import can land on it either.
const _: () = assert!(RETIRED_GETINFO_SELECTOR > 31);
const _: () = assert!(GET_WHOAMI != RETIRED_GETINFO_SELECTOR);

/// `SYS_GETINFO` request: report the caller's virtio-mmio register page (slice
/// 6.2). Reply payload: register base VA (u64) at [`GETINFO_VIRTIO_VA_OFF`],
/// INTID (u32) at [`GETINFO_VIRTIO_INTID_OFF`], transport slot (u32) at
/// [`GETINFO_VIRTIO_SLOT_OFF`], and since slice 6.10 (G4) the access (u32) at
/// [`GETINFO_VIRTIO_ACCESS_OFF`] — `virtio::Access`'s wire value, 0 = MMIO,
/// 1 = devio — with `m_type == OK`. For devio nothing is mapped and the VA is 0.
///
/// Gated on the caller being one of the five virtio driver proc numbers (else
/// `EPERM`); a driver with no assigned device gets `ENOENT`. Driver-gated, so
/// deliberately not emitted into the C headers.
pub const GET_VIRTIO_MMIO: i32 = 65;
/// Offset of the register base VA in a [`GET_VIRTIO_MMIO`] reply (u64).
pub const GETINFO_VIRTIO_VA_OFF: usize = 0;
/// Offset of the INTID in a [`GET_VIRTIO_MMIO`] reply (u32).
pub const GETINFO_VIRTIO_INTID_OFF: usize = 8;
/// Offset of the transport slot in a [`GET_VIRTIO_MMIO`] reply (u32).
pub const GETINFO_VIRTIO_SLOT_OFF: usize = 12;
/// Offset of the access (`virtio::Access` as u32) in a [`GET_VIRTIO_MMIO`]
/// reply (slice 6.10).
pub const GETINFO_VIRTIO_ACCESS_OFF: usize = 16;

/// `SYS_GETINFO` request: report the caller's DMA run (slice 6.2). Reply
/// payload: VA (u64) at [`GETINFO_DMA_VA_OFF`], PA (u64) at
/// [`GETINFO_DMA_PA_OFF`], length in bytes (u64) at [`GETINFO_DMA_LEN_OFF`].
///
/// Same gate and absent answer as [`GET_VIRTIO_MMIO`]; also not emitted into the
/// C headers.
pub const GET_DMA: i32 = 66;
/// Offset of the DMA run VA in a [`GET_DMA`] reply (u64).
pub const GETINFO_DMA_VA_OFF: usize = 0;
/// Offset of the DMA run PA in a [`GET_DMA`] reply (u64).
pub const GETINFO_DMA_PA_OFF: usize = 8;
/// Offset of the DMA run length in a [`GET_DMA`] reply (u64).
pub const GETINFO_DMA_LEN_OFF: usize = 16;

/// `SYS_GETINFO` request: report the framebuffer the kernel mapped into the
/// caller's address space (slice 6.7, decision F4). Reply payload, with
/// `m_type == OK`:
///
/// | offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..8` | u64 | [`GETINFO_FB_VA_OFF`] | the mapping's VA (`uspace::FB_VA`) |
/// | `8..12` | u32 | [`GETINFO_FB_WIDTH_OFF`] | width in pixels |
/// | `12..16` | u32 | [`GETINFO_FB_HEIGHT_OFF`] | height in pixels |
/// | `16..20` | u32 | [`GETINFO_FB_PITCH_OFF`] | pitch: bytes per row |
/// | `20..21` | u8 | [`GETINFO_FB_RED_SHIFT_OFF`] | red channel's bit offset in a pixel |
/// | `21..22` | u8 | [`GETINFO_FB_GREEN_SHIFT_OFF`] | green channel's bit offset |
/// | `22..23` | u8 | [`GETINFO_FB_BLUE_SHIFT_OFF`] | blue channel's bit offset |
/// | `23..24` | u8 | [`GETINFO_FB_BPP_OFF`] | bits per pixel (32 is all the kernel accepts) |
/// | `24..25` | u8 | [`GETINFO_FB_SOURCE_OFF`] | source: 0 = firmware, 1 = GPU surface (slice 6.10) |
///
/// The `source` byte (slice 6.10, G5) is `framebuffer::FbSource`'s wire value:
/// 0 for the bootloader's framebuffer, mapped into TTY as device memory, and 1
/// for the GPU surface the kernel allocated when there was none, mapped as
/// normal memory and scanned out by the GPU driver.
///
/// **Gated on the caller being the TTY driver** (`TTY_PROC_NR`); anyone else
/// gets `EPERM`. The framebuffer is pre-mapped into exactly one address space,
/// so the VA means nothing anywhere else, and the
/// loader's arm and this gate must name the same process. `ENOENT` when the
/// kernel accepted no framebuffer, which is how TTY learns it is serial-only.
///
/// Like its three driver-gated neighbours it is deliberately not emitted into
/// the C headers: only a Rust driver can call it, so its value and layout stay
/// free to change.
pub const GET_FRAMEBUFFER: i32 = 67;
/// Offset of the framebuffer VA in a [`GET_FRAMEBUFFER`] reply (u64).
pub const GETINFO_FB_VA_OFF: usize = 0;
/// Offset of the width in pixels in a [`GET_FRAMEBUFFER`] reply (u32).
pub const GETINFO_FB_WIDTH_OFF: usize = 8;
/// Offset of the height in pixels in a [`GET_FRAMEBUFFER`] reply (u32).
pub const GETINFO_FB_HEIGHT_OFF: usize = 12;
/// Offset of the pitch, in bytes per row, in a [`GET_FRAMEBUFFER`] reply (u32).
pub const GETINFO_FB_PITCH_OFF: usize = 16;
/// Offset of the red channel's bit offset in a [`GET_FRAMEBUFFER`] reply (u8).
pub const GETINFO_FB_RED_SHIFT_OFF: usize = 20;
/// Offset of the green channel's bit offset in a [`GET_FRAMEBUFFER`] reply (u8).
pub const GETINFO_FB_GREEN_SHIFT_OFF: usize = 21;
/// Offset of the blue channel's bit offset in a [`GET_FRAMEBUFFER`] reply (u8).
pub const GETINFO_FB_BLUE_SHIFT_OFF: usize = 22;
/// Offset of the bits-per-pixel count in a [`GET_FRAMEBUFFER`] reply (u8).
pub const GETINFO_FB_BPP_OFF: usize = 23;
/// Offset of the source (`framebuffer::FbSource` as u8) in a
/// [`GET_FRAMEBUFFER`] reply (slice 6.10, G5).
pub const GETINFO_FB_SOURCE_OFF: usize = 24;

/// `SYS_GETINFO` request: report the GPU surface the kernel allocated, for the
/// GPU driver to name to its device (slice 6.10, decision G5). Reply payload,
/// with `m_type == OK`:
///
/// | offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..8` | u64 | [`GETINFO_SCANOUT_PA_OFF`] | the surface's physical address (page-aligned, contiguous) |
/// | `8..12` | u32 | [`GETINFO_SCANOUT_WIDTH_OFF`] | width in pixels |
/// | `12..16` | u32 | [`GETINFO_SCANOUT_HEIGHT_OFF`] | height in pixels |
/// | `16..20` | u32 | [`GETINFO_SCANOUT_PITCH_OFF`] | pitch: bytes per row |
/// | `20..21` | u8 | [`GETINFO_SCANOUT_RED_SHIFT_OFF`] | red channel's bit offset in a pixel |
/// | `21..22` | u8 | [`GETINFO_SCANOUT_GREEN_SHIFT_OFF`] | green channel's bit offset |
/// | `22..23` | u8 | [`GETINFO_SCANOUT_BLUE_SHIFT_OFF`] | blue channel's bit offset |
/// | `23..24` | u8 | [`GETINFO_SCANOUT_BPP_OFF`] | bits per pixel (32) |
///
/// The same geometry [`GET_FRAMEBUFFER`] reports to TTY, with the physical
/// address in place of TTY's VA: the GPU driver never maps the surface, it
/// only names it to the device as its resource's backing. The surface is
/// `pitch * height` bytes rounded up to whole pages, physically contiguous.
///
/// **Gated on the caller being the GPU driver** (`com::VGPU_PROC_NR`); anyone
/// else gets `EPERM` — a physical address is the GPU driver's business alone.
/// `ENOENT` when there is no GPU surface: the bootloader's framebuffer was
/// accepted (it wins, and the kernel allocates no surface), or no GPU was
/// assigned.
///
/// Not emitted into the C headers, like its four driver-gated neighbours.
pub const GET_SCANOUT: i32 = 68;
/// Offset of the surface's physical address in a [`GET_SCANOUT`] reply (u64).
pub const GETINFO_SCANOUT_PA_OFF: usize = 0;
/// Offset of the width in pixels in a [`GET_SCANOUT`] reply (u32).
pub const GETINFO_SCANOUT_WIDTH_OFF: usize = 8;
/// Offset of the height in pixels in a [`GET_SCANOUT`] reply (u32).
pub const GETINFO_SCANOUT_HEIGHT_OFF: usize = 12;
/// Offset of the pitch, in bytes per row, in a [`GET_SCANOUT`] reply (u32).
pub const GETINFO_SCANOUT_PITCH_OFF: usize = 16;
/// Offset of the red channel's bit offset in a [`GET_SCANOUT`] reply (u8).
pub const GETINFO_SCANOUT_RED_SHIFT_OFF: usize = 20;
/// Offset of the green channel's bit offset in a [`GET_SCANOUT`] reply (u8).
pub const GETINFO_SCANOUT_GREEN_SHIFT_OFF: usize = 21;
/// Offset of the blue channel's bit offset in a [`GET_SCANOUT`] reply (u8).
pub const GETINFO_SCANOUT_BLUE_SHIFT_OFF: usize = 22;
/// Offset of the bits-per-pixel count in a [`GET_SCANOUT`] reply (u8).
pub const GETINFO_SCANOUT_BPP_OFF: usize = 23;

const _: () = assert!(GET_VIRTIO_MMIO > 31);
const _: () = assert!(GET_DMA > 31);
const _: () = assert!(GET_FRAMEBUFFER > 31);
const _: () = assert!(GET_VIRTIO_MMIO != RETIRED_GETINFO_SELECTOR);
const _: () = assert!(GET_DMA != GET_VIRTIO_MMIO);
const _: () = assert!(GET_DMA != RETIRED_GETINFO_SELECTOR);
const _: () = assert!(GET_VIRTIO_MMIO != GET_WHOAMI);
const _: () = assert!(GET_DMA != GET_WHOAMI);
const _: () = assert!(GET_FRAMEBUFFER != GET_DMA);
const _: () = assert!(GET_FRAMEBUFFER != GET_VIRTIO_MMIO);
const _: () = assert!(GET_FRAMEBUFFER != RETIRED_GETINFO_SELECTOR);
const _: () = assert!(GET_FRAMEBUFFER != GET_WHOAMI);
const _: () = assert!(GET_SCANOUT > 31);
const _: () = assert!(GET_SCANOUT != GET_FRAMEBUFFER);
const _: () = assert!(GET_SCANOUT != GET_DMA);
const _: () = assert!(GET_SCANOUT != GET_VIRTIO_MMIO);
const _: () = assert!(GET_SCANOUT != RETIRED_GETINFO_SELECTOR);
const _: () = assert!(GET_SCANOUT != GET_WHOAMI);

// `GET_VIRTIO_MMIO`: u64 then three u32, ordered, disjoint, naturally aligned
// within the message (payload starts at byte 8).
const _: () = assert!(GETINFO_VIRTIO_VA_OFF + 8 <= GETINFO_VIRTIO_INTID_OFF);
const _: () = assert!(GETINFO_VIRTIO_INTID_OFF + 4 <= GETINFO_VIRTIO_SLOT_OFF);
const _: () = assert!(GETINFO_VIRTIO_SLOT_OFF + 4 <= GETINFO_VIRTIO_ACCESS_OFF);
const _: () = assert!(GETINFO_VIRTIO_ACCESS_OFF + 4 <= 96);
const _: () = assert!((8 + GETINFO_VIRTIO_VA_OFF).is_multiple_of(8));
const _: () = assert!((8 + GETINFO_VIRTIO_INTID_OFF).is_multiple_of(4));
const _: () = assert!((8 + GETINFO_VIRTIO_SLOT_OFF).is_multiple_of(4));
const _: () = assert!((8 + GETINFO_VIRTIO_ACCESS_OFF).is_multiple_of(4));
// `GET_DMA`: three u64.
const _: () = assert!(GETINFO_DMA_VA_OFF + 8 <= GETINFO_DMA_PA_OFF);
const _: () = assert!(GETINFO_DMA_PA_OFF + 8 <= GETINFO_DMA_LEN_OFF);
const _: () = assert!(GETINFO_DMA_LEN_OFF + 8 <= 96);
const _: () = assert!((8 + GETINFO_DMA_VA_OFF).is_multiple_of(8));
const _: () = assert!((8 + GETINFO_DMA_PA_OFF).is_multiple_of(8));
const _: () = assert!((8 + GETINFO_DMA_LEN_OFF).is_multiple_of(8));
// `GET_FRAMEBUFFER`: one u64, three u32, four u8 — ordered, disjoint, inside the
// payload, and the multi-byte fields naturally aligned within the message (a u8
// is aligned anywhere). The one-byte fields are compared with `<`: `a + 1 <= b`
// trips clippy's `int_plus_one`.
const _: () = assert!(GETINFO_FB_VA_OFF + 8 <= GETINFO_FB_WIDTH_OFF);
const _: () = assert!(GETINFO_FB_WIDTH_OFF + 4 <= GETINFO_FB_HEIGHT_OFF);
const _: () = assert!(GETINFO_FB_HEIGHT_OFF + 4 <= GETINFO_FB_PITCH_OFF);
const _: () = assert!(GETINFO_FB_PITCH_OFF + 4 <= GETINFO_FB_RED_SHIFT_OFF);
const _: () = assert!(GETINFO_FB_RED_SHIFT_OFF < GETINFO_FB_GREEN_SHIFT_OFF);
const _: () = assert!(GETINFO_FB_GREEN_SHIFT_OFF < GETINFO_FB_BLUE_SHIFT_OFF);
const _: () = assert!(GETINFO_FB_BLUE_SHIFT_OFF < GETINFO_FB_BPP_OFF);
const _: () = assert!(GETINFO_FB_BPP_OFF < GETINFO_FB_SOURCE_OFF);
const _: () = assert!(GETINFO_FB_SOURCE_OFF < 96);
const _: () = assert!((8 + GETINFO_FB_VA_OFF).is_multiple_of(8));
const _: () = assert!((8 + GETINFO_FB_WIDTH_OFF).is_multiple_of(4));
const _: () = assert!((8 + GETINFO_FB_HEIGHT_OFF).is_multiple_of(4));
const _: () = assert!((8 + GETINFO_FB_PITCH_OFF).is_multiple_of(4));
// `GET_SCANOUT`: one u64, three u32, four u8 — the same shape and the same
// rules as `GET_FRAMEBUFFER`'s first 24 bytes.
const _: () = assert!(GETINFO_SCANOUT_PA_OFF + 8 <= GETINFO_SCANOUT_WIDTH_OFF);
const _: () = assert!(GETINFO_SCANOUT_WIDTH_OFF + 4 <= GETINFO_SCANOUT_HEIGHT_OFF);
const _: () = assert!(GETINFO_SCANOUT_HEIGHT_OFF + 4 <= GETINFO_SCANOUT_PITCH_OFF);
const _: () = assert!(GETINFO_SCANOUT_PITCH_OFF + 4 <= GETINFO_SCANOUT_RED_SHIFT_OFF);
const _: () = assert!(GETINFO_SCANOUT_RED_SHIFT_OFF < GETINFO_SCANOUT_GREEN_SHIFT_OFF);
const _: () = assert!(GETINFO_SCANOUT_GREEN_SHIFT_OFF < GETINFO_SCANOUT_BLUE_SHIFT_OFF);
const _: () = assert!(GETINFO_SCANOUT_BLUE_SHIFT_OFF < GETINFO_SCANOUT_BPP_OFF);
const _: () = assert!(GETINFO_SCANOUT_BPP_OFF < 96);
const _: () = assert!((8 + GETINFO_SCANOUT_PA_OFF).is_multiple_of(8));
const _: () = assert!((8 + GETINFO_SCANOUT_WIDTH_OFF).is_multiple_of(4));
const _: () = assert!((8 + GETINFO_SCANOUT_HEIGHT_OFF).is_multiple_of(4));
const _: () = assert!((8 + GETINFO_SCANOUT_PITCH_OFF).is_multiple_of(4));

// ---------------------------------------------------------------------------
// `SYS_PRIVCTL` subcodes.
//
// `SYS_PRIVCTL` (real as of slice 4.5) sets up a target proc's privilege
// slot. The target endpoint lives in payload `0..4` and the subcode in `4..8`
// (both i32, the same target-first convention as `SYS_SCHEDULE`). Numbers
// start at 1 so a zeroed payload is an obvious "invalid" (the `VMCTL_*`
// convention). Modeled on MINIX 3 `SYS_PRIV_SET_USER`; the system-proc
// variants (`SET_SYS`, range grants) arrive with RS service starts.
// ---------------------------------------------------------------------------

/// Point a frozen (`RTS_NO_PRIV`) target at the shared USER privilege slot
/// and release it. The USER slot carries `USR_T` traps, `ipc_to` = {PM, VFS,
/// VM}, and an empty kernel-call mask — ordinary user processes make no kernel
/// calls. The 4.6 fork path leans on this to hand forked children a privilege,
/// and since slice 7.1 the exec path leans on it to release a process a
/// successful [`SYS_EXEC`] left frozen — one that was on the USER slot
/// already, so only the release changes anything.
pub const PRIVCTL_SET_USER: i32 = 1;

// ---------------------------------------------------------------------------
// `SYS_DIAGCTL` subcodes + inline-text payload geometry.
//
// The subcode lives in payload `0..4` (the `GET_WHOAMI` / `VMCTL_*`
// convention), numbered from 1 so a zeroed payload is an obvious "invalid".
// Numbering follows MINIX 3's `DIAGCTL_CODE_*` order; only `DIAG` is
// implemented in Phase 5, the rest are reserved so their wire values cannot be
// reused by a later minix.rs-specific code.
// ---------------------------------------------------------------------------

/// Print inline text to the kernel console. Length in payload `4..8`, text in
/// `DIAG_TEXT_OFF..DIAG_TEXT_OFF+len`.
pub const DIAGCTL_CODE_DIAG: i32 = 1;
/// Reserved (MINIX 3 `DIAGCTL_CODE_STACKTRACE`) — `EINVAL` in Phase 5.
pub const DIAGCTL_CODE_STACKTRACE: i32 = 2;
/// Reserved (MINIX 3 `DIAGCTL_CODE_REGISTER`) — `EINVAL` in Phase 5.
pub const DIAGCTL_CODE_REGISTER: i32 = 3;
/// Reserved (MINIX 3 `DIAGCTL_CODE_UNREGISTER`) — `EINVAL` in Phase 5.
pub const DIAGCTL_CODE_UNREGISTER: i32 = 4;

/// Offset of the inline text within the `SYS_DIAGCTL` payload. Follows the
/// subcode (`0..4`) and length (`4..8`) words, so the text starts 8-aligned.
pub const DIAG_TEXT_OFF: usize = 8;

/// Maximum inline text bytes carried by one `SYS_DIAGCTL(DIAGCTL_CODE_DIAG)`
/// call — the rest of the 96-byte payload. `server-rt::diag_print` splits
/// longer strings across successive calls, one console line each.
pub const DIAG_TEXT_MAX: usize = 96 - DIAG_TEXT_OFF;

const _: () = assert!(DIAG_TEXT_OFF + DIAG_TEXT_MAX == 96);

// ---------------------------------------------------------------------------
// `SYS_IRQCTL` subcodes and payload layout (slice 6.1, design I1/I2/I10).

/// `SYS_IRQCTL` subcode: claim an interrupt line. Allocates a hook, configures
/// the line, leaves it unmasked. MINIX 3 `include/minix/com.h` value.
pub const IRQ_SETPOLICY: i32 = 1;
/// `SYS_IRQCTL` subcode: release a hook — mask the line, free the slot.
pub const IRQ_RMPOLICY: i32 = 2;
/// `SYS_IRQCTL` subcode: unmask the hook's line. Doubles as the acknowledgement
/// of a delivered interrupt (I7).
pub const IRQ_ENABLE: i32 = 3;
/// `SYS_IRQCTL` subcode: mask the hook's line.
pub const IRQ_DISABLE: i32 = 4;
/// MINIX's `policy` bit asking the kernel to unmask the line itself after
/// notifying. Defined at MINIX's value but **refused**: `policy` must be 0, so
/// any non-zero word (this bit included) answers `EINVAL` (I10).
pub const IRQ_REENABLE: i32 = 0x001;
/// `SYS_IRQCTL` payload: the subcode (i32), all subcodes.
pub const IRQCTL_REQUEST_OFF: usize = 0;
/// `SYS_IRQCTL` payload: the raw GIC INTID (i32), `IRQ_SETPOLICY` only.
pub const IRQCTL_VECTOR_OFF: usize = 4;
/// `SYS_IRQCTL` payload: the policy word (i32, must be 0), `IRQ_SETPOLICY` only.
pub const IRQCTL_POLICY_OFF: usize = 8;
/// `SYS_IRQCTL` payload: on the way in to `IRQ_SETPOLICY`, the driver's own
/// `notify_id` (`0..=31`, the bit it will see set in its pending word).
pub const IRQCTL_NOTIFY_ID_OFF: usize = 12;
/// `SYS_IRQCTL` payload: the kernel's 1-based hook id — reply on a successful
/// `IRQ_SETPOLICY`, request field for the other three subcodes. Same offset as
/// [`IRQCTL_NOTIFY_ID_OFF`], as in MINIX.
pub const IRQCTL_HOOK_ID_OFF: usize = 12;
/// Payload offset (u32) of the pending-interrupt bitmap in a `HARDWARE`
/// notification: bit `notify_id` is set per pending hook. Read-and-clear (I7).
pub const NOTIFY_IRQ_PENDING_OFF: usize = 0;

// ---------------------------------------------------------------------------
// `SYS_VMCTL` subcalls.
//
// `SYS_VMCTL` mediates all user-space page-table changes: the kernel owns the
// physical frame allocator and every unsafe PTE write, and VM (slice 3.4)
// drives policy by issuing these subcalls. The subcall selector lives in the
// first 4 bytes of the message payload (same convention as `GET_WHOAMI`); the
// target process is named by an endpoint in the next 4 bytes (`SELF` allowed).
// Numbers start at 1 so a zeroed payload (subcall 0) is an obvious "invalid".
// These are minix.rs-specific — MINIX 3's VMCTL subcall set differs because its
// frame allocator lives in VM, not the kernel.
// ---------------------------------------------------------------------------

/// Allocate a fresh zeroed frame and map it at `vaddr` in the target's
/// address space with the requested protection. The allocated PA is returned
/// in the reply payload. (The kernel allocates because the frame allocator is
/// kernel-side; VM supplies only `vaddr` + protection.)
pub const VMCTL_PT_MAP: i32 = 1;
/// Unmap `vaddr` in the target's address space and free the backing frame.
pub const VMCTL_PT_UNMAP: i32 = 2;
/// Clear the target's pending page fault and make it runnable again.
pub const VMCTL_CLEAR_PAGEFAULT: i32 = 3;
/// Read the target's recorded page-fault state (addr/flags/ip) into the reply.
/// Valid only while the target is blocked on a page fault.
pub const VMCTL_GET_PAGEFAULT: i32 = 4;
/// Inhibit scheduling of the target while VM mutates its address space.
pub const VMCTL_VMINHIBIT_SET: i32 = 5;
/// Release a prior `VMCTL_VMINHIBIT_SET`.
pub const VMCTL_VMINHIBIT_CLEAR: i32 = 6;

/// Number of `SYS_VMCTL` subcalls. Locks the dispatch-match coverage in
/// `system::do_vmctl` via a const-assert.
pub const NR_VMCTL_SUBCALLS: usize = 6;

// `VMCTL_PT_MAP` protection bits (message payload, `vaddr`-adjacent word).
/// EL0 may write the mapped page.
pub const VMCTL_PROT_WRITE: i32 = 1 << 0;
/// EL0 may execute from the mapped page.
pub const VMCTL_PROT_EXEC: i32 = 1 << 1;

// ---------------------------------------------------------------------------
// PM (process manager) server request numbers — `m_type` values for messages
// addressed to the PM server (slice 4.5).
//
// Like the VM/DS/SEF/SCHED ranges these are *server IPC requests*, not kernel
// calls. SCHED's `0xF00` block is the last one below the IPC `NOTIFY_MESSAGE`
// marker (`0x1000`), so PM takes the free gap between the kernel-call range
// (`0x600..0x618`) and VM (`0xC00`). Numbering is minix.rs-specific — MINIX 3
// carries its own PM call numbers in `include/minix/callnr.h`, and none of
// them was adopted. The numbers below are the ABI: the musl fork's wrappers
// (Phase 5 on) are built against them through the generated `callnr.h`.
// ---------------------------------------------------------------------------

/// Base for PM server request `m_type` values.
pub const PM_RQ_BASE: i32 = 0x700;

/// Client → PM: return the caller's process id. No request payload — the
/// kernel-stamped `m_source` names the caller. Reply: `m_type` *is* the pid
/// (MINIX convention: the result is the pid, >= 0; errors are negative, e.g.
/// `ESRCH` for a caller unknown to PM's mproc table), with the parent's pid
/// at [`PM_GETPID_PPID_OFF`] (i32) so `getppid` needs no second call.
pub const PM_GETPID: i32 = PM_RQ_BASE;

/// Offset of the parent's pid in a [`PM_GETPID`] **reply** (i32).
pub const PM_GETPID_PPID_OFF: usize = 0;

/// User → PM: `fork()`. No request payload — the kernel-stamped `m_source` names
/// the parent. PM allocates a child slot, drives `SYS_FORK` + `VM_FORK` +
/// `SCHEDULING_START` + [`VFS_PM_FORK`] + `SYS_PRIVCTL(PRIVCTL_SET_USER)`, then
/// replies to **both** halves of the shared blocked SENDREC: the child receives
/// `m_type = 0`, the parent receives `m_type = child_pid` (MINIX
/// fork-returns-twice). On failure the parent's reply carries a negative errno
/// (`EAGAIN` if PM's process table is full). (slice 4.6b; VFS is told since
/// slice 7.1, so the child has its parent's descriptors before it can run)
pub const PM_FORK: i32 = PM_RQ_BASE + 1;

/// User → PM: `exit(status)`. Exit status at [`PM_EXIT_STATUS_OFF`] (i32). PM
/// tears the caller down (`SCHEDULING_STOP` + `SYS_EXIT`) and either wakes a
/// parent that is waiting for it or leaves a zombie for the parent's next
/// [`PM_WAIT`]. The caller is dead after `SYS_EXIT`, so PM sends **no** reply.
/// (slice 4.6b)
pub const PM_EXIT: i32 = PM_RQ_BASE + 2;

/// Offset of the exit status in a [`PM_EXIT`] request (i32).
pub const PM_EXIT_STATUS_OFF: usize = 0;

/// User → PM: `waitpid(pid, &status, options)`. `m_source` names the parent.
/// (slice 4.6b; the pid and the options are pre-Phase-7 chunk 8's.)
///
/// | request offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..4` | i32 | [`PM_WAIT_PID_OFF`] | which child |
/// | `4..8` | i32 | [`PM_WAIT_OPTIONS_OFF`] | `PM_WAIT_W*` bits |
///
/// **The pid.** A pid above 0 waits for that child alone, and is `ECHILD` if it
/// is not a child of the caller. `-1` and `0` both mean *any* child: there are no
/// process groups, so every child is in the caller's. That makes a zeroed
/// payload — the whole request before chunk 8 — mean what it always did. A pid
/// below `-1` names a process group, none exists, and it is `ECHILD`. So is a
/// caller with no children at all.
///
/// **The options.** [`PM_WAIT_WNOHANG`]: when a matching child is alive and none
/// is a zombie, PM replies at once with `m_type` 0 instead of suspending the
/// caller. [`PM_WAIT_WUNTRACED`] and [`PM_WAIT_WCONTINUED`] are accepted and do
/// nothing, since nothing ever stops. Any other bit is `EINVAL`.
///
/// If a matching zombie exists PM reaps it and replies immediately; otherwise,
/// with a matching live child and no `WNOHANG`, PM suspends the caller (no
/// reply) until a child it is waiting for terminates — the death of another
/// child does not wake it.
///
/// Reply: `m_type` *is* the reaped child's pid (> 0), 0 for the `WNOHANG` case
/// above, or a negative errno (`ECHILD`, `EINVAL`). With a pid, the encoded
/// status is at [`PM_WAIT_STATUS_OFF`] (i32), in the layout the C `W*` macros
/// read: `(status & 0xff) << 8` for a child that exited, and the terminating
/// signal's number in the low seven bits for one that was killed.
pub const PM_WAIT: i32 = PM_RQ_BASE + 3;

/// Offset of the awaited pid in a [`PM_WAIT`] request (i32): above 0 for one
/// child, `-1` or `0` for any.
pub const PM_WAIT_PID_OFF: usize = 0;
/// Offset of the option bits in a [`PM_WAIT`] request (i32): an OR of
/// [`PM_WAIT_WNOHANG`], [`PM_WAIT_WUNTRACED`] and [`PM_WAIT_WCONTINUED`].
pub const PM_WAIT_OPTIONS_OFF: usize = 4;
/// Offset of the encoded status in a [`PM_WAIT`] **reply** (i32). A separate
/// message from the request, so sharing byte 0 with [`PM_WAIT_PID_OFF`] aliases
/// nothing.
pub const PM_WAIT_STATUS_OFF: usize = 0;

/// [`PM_WAIT`] option: do not block. With a matching live child and no zombie
/// the reply is 0. The value is POSIX `WNOHANG` as Linux and musl number it.
pub const PM_WAIT_WNOHANG: i32 = 1;
/// [`PM_WAIT`] option: also report stopped children. Accepted and ignored —
/// nothing stops. The value is musl's `WUNTRACED`.
pub const PM_WAIT_WUNTRACED: i32 = 2;
/// [`PM_WAIT`] option: also report continued children. Accepted and ignored.
/// The value is musl's `WCONTINUED`.
pub const PM_WAIT_WCONTINUED: i32 = 8;

/// User → PM: `execve()`. The caller names its own target inline, at
/// [`PM_EXEC_PATH_OFF`]`..+`[`PM_EXEC_PATH_MAX`], NUL-padded. An all-NUL field is
/// `EINVAL`; a field with no NUL anywhere is `ENAMETOOLONG`, never a truncation
/// that could resolve somewhere else.
///
/// **A leading `/` is the discriminator** (slice 5.9): an absolute path names a
/// file in the root filesystem, and anything else names a boot-image module. One
/// field rather than a path plus a form flag, because two fields can disagree —
/// and it is already the FS band's rule, where `walk::parse_path` answers
/// `EINVAL` to a relative path since minix.rs has no working directory. Module
/// names and paths are disjoint namespaces, so nothing that resolves a *path*
/// can ever name a boot-image module.
///
/// For a path, PM asks VFS to stage the file ([`VFS_EXEC_STAGE`]) and then hands
/// the kernel the resulting grant; for a module name it forwards the name as it
/// has since 4.7. Either way the process is named for the **basename**, which is
/// why the kernel's [`EXEC_NAME_LEN`] field does not have to grow.
///
/// **The argument block** (pre-Phase-7 chunk 8). The caller lays out, in its own
/// memory, `argc` NUL-terminated argument strings followed by `envc`
/// NUL-terminated environment strings — bytes only, no pointers — and names the
/// block here:
///
/// | request offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..64` | bytes | [`PM_EXEC_PATH_OFF`] | the path or module name |
/// | `64..72` | u64 | [`PM_EXEC_ARGS_ADDR_OFF`] | the block's address in the caller |
/// | `72..80` | u64 | [`PM_EXEC_ARGS_LEN_OFF`] | the block's length in bytes |
/// | `80..84` | i32 | [`PM_EXEC_ARGC_OFF`] | number of argument strings |
/// | `84..88` | i32 | [`PM_EXEC_ENVC_OFF`] | number of environment strings |
///
/// PM forwards the four fields to the kernel in `SYS_EXEC` and never reads the
/// block; the kernel copies it out of the caller's old address space and builds
/// `argv` and `envp` over it. **A zero length is the call as it was before chunk
/// 8** — those bytes were unused and every sender zeroed them — and gives
/// `argc` 1, `argv[0]` the basename and an empty `envp`; the address and the two
/// counts are then ignored. With a block, `argv[0]` is the caller's first
/// string, as POSIX has it, and the process name is still the basename.
///
/// A block is refused, with the caller left running on its old image, as:
///
/// * `EINVAL` — `argc` below 1, a negative `envc`, a block whose count of NUL
///   bytes is not `argc + envc`, or one whose last byte is not NUL;
/// * `E2BIG` — a block longer than [`PM_EXEC_ARGS_MAX`], refused without being
///   read, or a frame (the strings, both pointer vectors and the auxv) that does
///   not fit the one page the initial stack frame is bounded by;
/// * `EFAULT` — a block that is not mapped in the caller.
///
/// PM sends **no** reply on success: the caller does not return from this
/// call, it starts again at the new image's entry point — once PM has told VFS
/// ([`VFS_PM_EXEC`]) and VM ([`VM_EXEC`]) and released the hold the kernel left
/// it under (slice 7.1). On failure the reply `m_type` carries a negative errno
/// and the caller continues in its old image — so a failed exec is also the
/// rollback proof.
///
/// Slice 4.7 had no payload at all (PM hardcoded `"worker"`); 5.6 moved the
/// choice to the caller as a 16-byte module name; 5.9 widened that field to a
/// path; chunk 8 added the argument block. (slice 5.9, pre-Phase-7 chunk 8)
pub const PM_EXEC: i32 = PM_RQ_BASE + 4;

/// Offset of the target's path or module name in a [`PM_EXEC`] payload.
pub const PM_EXEC_PATH_OFF: usize = 0;

/// Width of that field, NUL-padded — so the longest path that can travel is
/// `PM_EXEC_PATH_MAX - 1` bytes.
///
/// Equal to [`FS_PATH_MAX`] deliberately: the path's next hop is
/// [`VFS_EXEC_STAGE`] and then `FS_LOOKUP`, both of which carry it inline in a
/// field of exactly that width, so a path that fits here fits the whole way down
/// and PM never has to refuse one the filesystem would have accepted.
pub const PM_EXEC_PATH_MAX: usize = FS_PATH_MAX;

/// Offset of the argument block's address, in the caller's own address space,
/// in a [`PM_EXEC`] payload (u64). Read only when the length is nonzero.
///
/// A raw address rather than a grant, as [`VFS_PATH_OFF`] is: the caller is an
/// ordinary user process with no grant table. There is no owner field beside it
/// — the block is read in the address space of the kernel-stamped `m_source`
/// and nowhere else.
pub const PM_EXEC_ARGS_ADDR_OFF: usize = 64;
/// Offset of the argument block's length in bytes in a [`PM_EXEC`] payload
/// (u64). Zero means no block; at most [`PM_EXEC_ARGS_MAX`].
pub const PM_EXEC_ARGS_LEN_OFF: usize = 72;
/// Offset of `argc` in a [`PM_EXEC`] payload (i32): how many of the block's
/// strings, from its start, are arguments. At least 1 when there is a block.
pub const PM_EXEC_ARGC_OFF: usize = 80;
/// Offset of `envc` in a [`PM_EXEC`] payload (i32): how many strings after the
/// arguments are environment strings. Never negative.
pub const PM_EXEC_ENVC_OFF: usize = 84;

/// Longest argument block a [`PM_EXEC`] may name, in bytes: one page. A longer
/// one is `E2BIG` before a byte of it is read.
///
/// It bounds what the kernel will copy, not what will fit: the frame built from
/// the block — strings, `argv`, `envp` and the auxv together — has its own
/// one-page ceiling, so a block near this size is `E2BIG` for that reason
/// instead.
pub const PM_EXEC_ARGS_MAX: usize = 4096;

/// VFS → PM: the slice-5.2 grant demo. Carries a grant id in-band, which is how
/// grant ids really travel — slice 5.3's [`CDEV_WRITE`] `{minor, grant_id, len,
/// offset}` is the same shape, and takes its granter from `m_source` for the same
/// reason this does. (DS cannot carry a grant id at all: `DS_PUBLISH`
/// deliberately registers the kernel-stamped `m_source` and ignores the payload,
/// which is precisely its anti-spoof property.)
///
/// Payload: grant id in `0..4` (i32), granted length in `4..8` (i32), a second
/// grant id in `8..12` (i32) that deliberately claims `CPF_WRITE` over the same
/// read-only buffer for PM's denial probe, and the granter's raw buffer address
/// in `16..24` (u64) for the ungranted `SYS_COPY` comparison.
///
/// The **granter is not in the payload**: PM takes it from the kernel-stamped
/// `m_source`, the same anti-spoof property `DS_PUBLISH` relies on. It matters
/// here because PM holds `SYS_COPY` / `SYS_SAFECOPY` and its clients do not — a
/// caller-supplied granter endpoint would let any PM client aim a privileged
/// copy at a third party's address space through PM (a confused deputy). PM
/// additionally serves this request only when `m_source` is VFS: any other
/// sender is answered `EPERM` (pre-Phase-7 chunk 8; until then it was dropped,
/// which left a `SENDREC` caller blocked for ever).
///
/// VFS sends it with `ipc_send`, so VFS blocks until PM's loop picks it up and
/// the demo is self-synchronizing; PM sends VFS no reply. **Demo-only** — it
/// outlived the real grant consumer it was to retire for (CDEV, slice 5.3).
pub const PM_GRANT_TEST: i32 = PM_RQ_BASE + 5;

/// User → PM: `kill(pid, sig)` (pre-Phase-7 chunk 8). Target pid at
/// [`PM_KILL_PID_OFF`] (i32), signal number at [`PM_KILL_SIG_OFF`] (i32).
///
/// Reply: `m_type` is `OK` or a negative errno —
///
/// * `EINVAL` — a signal number outside `0..NSIG` (`signal::NSIG`);
/// * `ESRCH` — a pid of 0 or below (a process group, or "everyone": no such
///   group exists), a pid PM does not know, or a zombie;
/// * `EPERM` — the target is a boot server or `init`.
///
/// Signal 0 is the probe: `OK` if the pid names a live process, and nothing is
/// delivered. There is **no permission check between user processes** — there
/// are no uids yet — so any user process may signal any other.
///
/// There are no handlers, so every signal takes its default disposition, with
/// one departure. `SIGCHLD`, `SIGURG`, `SIGWINCH` and `SIGCONT` are ignored, as
/// POSIX defaults them; `SIGSTOP`, `SIGTSTP`, `SIGTTIN` and `SIGTTOU` are
/// **ignored too**, because nothing can stop and terminating on a stop signal
/// would be wrong. An ignored signal replies `OK`. Every other signal
/// terminates the target: PM tears it down itself, as [`PM_EXIT`] does, records
/// the signal in the status its parent's [`PM_WAIT`] collects, and then replies
/// `OK`.
///
/// **No reply to a caller that killed itself**: it is dead, exactly as after a
/// [`PM_EXIT`].
pub const PM_KILL: i32 = PM_RQ_BASE + 6;

/// Offset of the target pid in a [`PM_KILL`] request (i32).
pub const PM_KILL_PID_OFF: usize = 0;
/// Offset of the signal number in a [`PM_KILL`] request (i32, `0..NSIG`; 0
/// probes).
pub const PM_KILL_SIG_OFF: usize = 4;

/// Number of PM server requests defined so far. Locks the PM server's
/// dispatch coverage the way `NR_DS_REQUESTS` locks the DS server.
pub const NR_PM_MSGS: usize = 7;

// The PM range sits strictly above the kernel-call range and strictly below
// VFS's (and therefore every other) server request range and the NOTIFY marker.
const _: () = assert!(PM_RQ_BASE > KERNEL_CALL + (NR_KERN_CALLS as i32 - 1));
const _: () = assert!(PM_RQ_BASE + (NR_PM_MSGS as i32 - 1) < VFS_RQ_BASE);
const _: () = assert!(PM_RQ_BASE + (NR_PM_MSGS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

// The `PM_EXEC` path fills its own field and fits the 96-byte payload. It shares
// `FS_PATH_MAX` with the FS band, so a path PM accepts survives every hop down to
// `FS_LOOKUP` without being re-framed or truncated.
const _: () = assert!(PM_EXEC_PATH_OFF + PM_EXEC_PATH_MAX <= 96);
const _: () = assert!(PM_EXEC_PATH_MAX == FS_PATH_MAX);
// A module name still has to fit the kernel's `SYS_EXEC` field, and so does a
// path's basename — PM refuses a longer one rather than truncating it.
const _: () = assert!(EXEC_NAME_LEN <= PM_EXEC_PATH_MAX);

// The argument-block fields (chunk 8) start at or after the end of the path
// field — bytes no sender used before — and are ordered, disjoint, inside the
// payload, and naturally aligned within the message (payload at byte 8).
const _: () = assert!(PM_EXEC_PATH_OFF + PM_EXEC_PATH_MAX <= PM_EXEC_ARGS_ADDR_OFF);
const _: () = assert!(PM_EXEC_ARGS_ADDR_OFF + 8 <= PM_EXEC_ARGS_LEN_OFF);
const _: () = assert!(PM_EXEC_ARGS_LEN_OFF + 8 <= PM_EXEC_ARGC_OFF);
const _: () = assert!(PM_EXEC_ARGC_OFF + 4 <= PM_EXEC_ENVC_OFF);
const _: () = assert!(PM_EXEC_ENVC_OFF + 4 <= 96);
const _: () = assert!((8 + PM_EXEC_ARGS_ADDR_OFF).is_multiple_of(8));
const _: () = assert!((8 + PM_EXEC_ARGS_LEN_OFF).is_multiple_of(8));
const _: () = assert!((8 + PM_EXEC_ARGC_OFF).is_multiple_of(4));
const _: () = assert!((8 + PM_EXEC_ENVC_OFF).is_multiple_of(4));
// PM forwards the four fields to `SYS_EXEC` as they are, so the two calls must
// agree on each one's width: the gaps between them are the same.
const _: () =
    assert!(PM_EXEC_ARGS_LEN_OFF - PM_EXEC_ARGS_ADDR_OFF == EXEC_ARGS_LEN_OFF - EXEC_ARGS_ADDR_OFF);
const _: () =
    assert!(PM_EXEC_ARGC_OFF - PM_EXEC_ARGS_ADDR_OFF == EXEC_ARGC_OFF - EXEC_ARGS_ADDR_OFF);
const _: () =
    assert!(PM_EXEC_ENVC_OFF - PM_EXEC_ARGS_ADDR_OFF == EXEC_ENVC_OFF - EXEC_ARGS_ADDR_OFF);
// One page, and a positive i32 so a length can be compared without a cast trap.
const _: () = assert!(PM_EXEC_ARGS_MAX == 4096);

// The small PM payloads: each field fits the 96-byte payload, and the two
// fields of a `PM_WAIT` and of a `PM_KILL` request do not overlap.
const _: () = assert!(PM_GETPID_PPID_OFF + 4 <= 96);
const _: () = assert!(PM_EXIT_STATUS_OFF + 4 <= 96);
const _: () = assert!(PM_WAIT_PID_OFF + 4 <= PM_WAIT_OPTIONS_OFF);
const _: () = assert!(PM_WAIT_OPTIONS_OFF + 4 <= 96);
const _: () = assert!(PM_WAIT_STATUS_OFF + 4 <= 96);
const _: () = assert!(PM_KILL_PID_OFF + 4 <= PM_KILL_SIG_OFF);
const _: () = assert!(PM_KILL_SIG_OFF + 4 <= 96);
// The wait options are distinct single bits, so they can be OR-ed and masked.
const _: () = assert!(PM_WAIT_WNOHANG.count_ones() == 1);
const _: () = assert!(PM_WAIT_WUNTRACED.count_ones() == 1);
const _: () = assert!(PM_WAIT_WCONTINUED.count_ones() == 1);
const _: () = assert!(PM_WAIT_WNOHANG & PM_WAIT_WUNTRACED == 0);
const _: () = assert!(PM_WAIT_WNOHANG & PM_WAIT_WCONTINUED == 0);
const _: () = assert!(PM_WAIT_WUNTRACED & PM_WAIT_WCONTINUED == 0);

// ---------------------------------------------------------------------------
// VFS (virtual file system) request numbers — `m_type` values for messages
// addressed to VFS, the POSIX file-descriptor layer (slice 5.4).
//
// Like the PM/FS/CDEV/VM/DS/SEF/SCHED ranges these are *server IPC requests*,
// not kernel calls. `0x800` was reserved for VFS when the CDEV band claimed
// `0xB00`, keeping the bands in numeric order between PM (`0x700`) and CDEV.
// With the FS band claiming `0x900` in slice 5.8 the `0x700..0xC00` span is now
// **fully allocated** — PM, VFS, FS, BDEV, CDEV — so a new band needs a new home
// rather than a reserved slot. Numbering is minix.rs-specific — MINIX 3 carries
// VFS's call numbers in `include/minix/callnr.h` as POSIX syscall numbers, a
// layer minix.rs does not have (a libc wrapper builds the server request
// directly).
//
// Unlike the CDEV band, the payload carries a **raw buffer address**, not a
// grant id: VFS's client is an ordinary user process with no grant table and no
// server-grade privilege. VFS is the one that grants — it issues a `CPF_MAGIC`
// grant naming the *caller's* buffer with the driver as grantee, so the bytes
// move in a single copy from the caller straight into the driver and VFS never
// touches them. The **granter of that magic grant is the kernel-stamped
// `m_source`, never a payload field**: VFS holds `SYS_PROC`, so a caller-supplied
// owner would let any VFS client aim a privileged cross-address-space copy at a
// third party (the confused-deputy rule the CDEV band's comment states, applied
// to the granting side).
// ---------------------------------------------------------------------------

/// Base for VFS server request `m_type` values.
pub const VFS_RQ_BASE: i32 = 0x800;

/// User → VFS: `write(fd, buf, len)`.
///
/// Payload: the file descriptor in [`VFS_FD_OFF`]`..+4` (i32), the byte count in
/// [`VFS_LEN_OFF`]`..+4` (i32), and the buffer's address *in the caller's own
/// address space* in [`VFS_BUF_OFF`]`..+8` (u64).
///
/// Reply `m_type` is the **number of bytes written** (`>= 0`; `0` is legal), or a
/// negative errno — identical to [`CDEV_WRITE`]'s contract, and exactly what
/// musl's `write()` returns. `EBADF` for a descriptor that is not open, or
/// that was opened `O_RDONLY` (slice 7.1 — judged before the length and the
/// buffer), `EINVAL` for a negative length, `EFAULT` for a buffer outside the
/// caller's user-address range.
///
/// A short write from the underlying driver is **not** visible here: [`CDEV_MAX_IO`]
/// is a driver staging detail, so VFS re-sends `CDEV_WRITE` with `offset` advanced
/// until the buffer is out and reports the total. A partial transfer that then
/// fails still reports the bytes already written — POSIX's rule that a partial
/// success beats an error.
pub const VFS_WRITE: i32 = VFS_RQ_BASE;

/// User → VFS: `open(path, flags)`.
///
/// Payload: the path buffer's address *in the caller's own address space* in
/// [`VFS_PATH_OFF`]`..+8` (u64), its length in [`VFS_PATH_LEN_OFF`]`..+4` (i32),
/// and the open flags in [`VFS_FLAGS_OFF`]`..+4` (i32, [`crate::fcntl`]'s
/// values). VFS reads the path bytes out with `SYS_COPY`; a user process has no
/// grant table to describe them with.
///
/// Reply `m_type` is the **new descriptor** (`>= 0`), or a negative errno:
/// `ENOENT` for a path that does not exist and `O_CREAT` was not given,
/// `EISDIR` for a directory (there is no `O_DIRECTORY` and nothing that could
/// read one), `ENOTDIR` for an intermediate component that is not a directory,
/// `ENAMETOOLONG` past [`FS_PATH_MAX`], `EINVAL` for a relative or empty path
/// or a flag bit outside [`crate::fcntl::O_KNOWN`], `EMFILE` when the caller's
/// descriptor row is full, `ENFILE` when VFS's open-file table is, `ENODEV`
/// when no filesystem is mounted.
///
/// The flags field arrived with slice 5.10b: `O_CREAT` names a file that does
/// not exist yet (dispatched to [`FS_CREATE`] after a lookup answers `ENOENT`),
/// and `O_TRUNC` discards an existing file's contents (dispatched to
/// [`FS_TRUNC`]) — both acted on by VFS, not by the FS server's [`FS_LOOKUP`]
/// path.
///
/// **The access mode is kept, and enforced** (slice 7.1): the open file
/// records `O_RDONLY` / `O_WRONLY` / `O_RDWR`, a [`VFS_READ`] through a
/// write-only descriptor and a [`VFS_WRITE`] through a read-only one are
/// `EBADF`, and `F_GETFL` reports it. Until then every descriptor was readable
/// and writable alike. This is the descriptor honouring what its opener asked
/// for, not a permission check: `open` itself still refuses nobody.
///
/// **The lowest free descriptor is returned, counted from 0** — POSIX's rule,
/// and what makes the `fs.fd` boot probe (open, open, close both, re-open)
/// mean anything. From 0 since slice 7.1, so that `close(1)` followed by an
/// `open` lands on 1.
///
/// **[`crate::fcntl::O_CLOEXEC`]** (slice 7.1) sets the new descriptor's
/// close-on-exec flag, on a device node as on a file: [`VFS_PM_EXEC`] closes
/// the descriptor when its process takes a new image.
pub const VFS_OPEN: i32 = VFS_RQ_BASE + 1;

/// User → VFS: `read(fd, buf, len)`.
///
/// Payload is **[`VFS_WRITE`]'s, field for field** — descriptor, byte count,
/// buffer address — because the two requests differ only in which way the bytes
/// travel. One set of offsets, one parser, one validator.
///
/// Reply `m_type` is the **number of bytes read** (`>= 0`), or a negative errno.
/// `0` is end of file, not an error: no size is cached anywhere along the path, so
/// this is the only way a client learns where a file ends. The open file's
/// offset advances by the count returned — for every descriptor that
/// references it, since slice 7.1. `EBADF` for a descriptor that is not open,
/// or that was opened `O_WRONLY` (judged before the length and the buffer).
///
/// A short read is possible and legal — `FS_MAX_IO` bounds one FS transfer — and
/// unlike [`VFS_WRITE`], VFS does **not** loop to hide it. `read()` is allowed to
/// return less than asked for; `write()` is not, which is the whole asymmetry.
pub const VFS_READ: i32 = VFS_RQ_BASE + 2;

/// User → VFS: `close(fd)`.
///
/// Payload: the descriptor in [`VFS_FD_OFF`]`..+4` (i32). Reply `m_type` is `OK`
/// or `EBADF`.
///
/// Closing a descriptor frees its slot for the next [`VFS_OPEN`], which is what
/// makes "the lowest free descriptor" observable at all, and drops its
/// reference to the open file — which stays open for as long as another
/// descriptor (a [`VFS_DUP`], a forked child's copy) references it. Nothing
/// else happens: MFS keeps no per-open state, so there is no FS-side request
/// to send.
pub const VFS_CLOSE: i32 = VFS_RQ_BASE + 3;

/// PM → VFS: read a whole executable into VFS's staging buffer and grant it
/// back (slice 5.9, decision D6).
///
/// Payload: the path inline at [`VFS_EXEC_PATH_OFF`], NUL-padded to
/// [`FS_PATH_MAX`]. **Inline, unlike [`VFS_OPEN`]'s pointer-and-length**, and the
/// reason is the client: PM already holds the path inline in the `PM_EXEC` it is
/// serving, so passing it by value costs no `SYS_COPY` — and it deletes the
/// confused-deputy question outright, because there is no source process for a
/// caller to misname.
///
/// Reply `m_type` is the **file's byte count** (`>= 0`, the band's rule since
/// slice 5.4), with the grant id at [`VFS_EXEC_GRANT_OFF`] in the reply payload.
/// The grant is a **direct** one over VFS's own staging buffer carrying
/// `CPF_READ`, whose grantee is the kernel-stamped `m_source` — there is no
/// payload field for the grantee and there must never be one.
///
/// Errors: `EPERM` for any caller but PM (nothing else has business asking VFS to
/// stage an image), `EINVAL` for a relative or empty path, `ENAMETOOLONG` for a
/// field with no NUL, `ENOENT` / `ENOTDIR` from the lookup, `EISDIR` for a
/// directory, `ENOMEM` for a file larger than [`VFS_EXEC_MAX`], `ENODEV` when
/// nothing is mounted, and `EIO` for a stream that ended early.
///
/// **Nothing releases the grant, and nothing needs to.** Each request re-grants
/// the same buffer, which bumps the sequence and kills the previous id; PM
/// serialises exec, so there is never a second staged image alive at once.
pub const VFS_EXEC_STAGE: i32 = VFS_RQ_BASE + 4;

/// EL0 → VFS: reposition a descriptor's file offset (`lseek`).
///
/// Payload: the descriptor in [`VFS_FD_OFF`]`..+4` (i32), the whence in
/// [`VFS_WHENCE_OFF`]`..+4` (i32, [`crate::fcntl`]'s `SEEK_SET` / `SEEK_CUR` /
/// `SEEK_END`, Linux's 0/1/2), and the offset in [`VFS_OFFSET_OFF`]`..+8` (i64).
///
/// Reply: `m_type = OK` and the **new position** in [`VFS_POS_OFF`]`..+8` (u64).
/// The position does not ride in `m_type` because it can exceed `i32` — the
/// asymmetry with [`VFS_READ`]'s count is deliberate. Errors are in `m_type`,
/// with the position unchanged:
///
/// - `EBADF` — the descriptor is not open;
/// - `ESPIPE` — the descriptor is not a file (the console and every `/dev` node);
/// - `EINVAL` — whence is `SEEK_END` (**until a stat request has a consumer**:
///   VFS knows no file size), or is none of the three, or the result would be
///   negative or overflow `i64`.
///
/// Seeking past end of file is legal: VFS knows no size to refuse it with. A
/// later read there returns 0 and a later write leaves a hole.
pub const VFS_LSEEK: i32 = VFS_RQ_BASE + 5;

/// PM → VFS: a process is gone; close every descriptor in its row.
///
/// Payload: the exiting endpoint in [`VFS_PM_EXIT_PROC_OFF`]`..+4` (i32). Reply
/// `m_type = OK`. **PM-only**: VFS checks the kernel-stamped `m_source` (as it
/// does for [`VFS_EXEC_STAGE`]) and answers `EPERM` to anyone else. VFS
/// **empties** that process's row (slice 7.1) — every descriptor closed, the
/// standard three included, each dropping its reference to its open file — so
/// a recycled proc number never inherits a dead process's descriptors, and a
/// file the process held the last reference to is closed. Until slice 7.1 the
/// row was reset to the default (0/1/2 on the console) instead; the next
/// process to take the proc number now gets its row from [`VFS_PM_FORK`]. Not
/// used by C; its header row exists because the band's member-count test
/// requires one.
pub const VFS_PM_EXIT: i32 = VFS_RQ_BASE + 6;

/// User → VFS: `dup2` and `dup3` — duplicate a descriptor onto a **named**
/// target (slice 7.1). Plain `dup(fd)` is not this request: it is
/// [`VFS_FCNTL`] with [`F_DUPFD`](crate::fcntl::F_DUPFD) and argument 0, which
/// is POSIX's definition of it (and `F_DUPFD_CLOEXEC` for a close-on-exec
/// copy).
///
/// | request offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..4` | i32 | [`VFS_FD_OFF`] | the descriptor to duplicate |
/// | `4..8` | i32 | [`VFS_DUP_NEWFD_OFF`] | the target; always a descriptor number |
/// | `8..12` | i32 | [`VFS_DUP_FLAGS_OFF`] | `0` or [`crate::fcntl::O_CLOEXEC`] |
///
/// Reply `m_type`: the **new descriptor** (`>= 0`), or a negative errno.
///
/// The new descriptor references **the same open file** as the old one — one
/// offset and one access mode, shared — and its close-on-exec flag is the
/// request's, never the old descriptor's.
///
/// **The target is always named, and no value of it is special.** `EBADF` for
/// a target outside the descriptor row — **every negative value included, `-1`
/// too**: C's `dup2(fd, -1)` arrives as exactly that and must fail, so there
/// is no in-band "lowest free". **`EINVAL` when the target equals the
/// source**, which is `dup3`'s rule — `dup2(fd, fd)` never reaches VFS, because
/// the C library answers it itself after an `F_GETFD`. A target that is open
/// is closed first, silently, in the same request.
///
/// **Errno precedence**, first fault wins: `EINVAL` (a flag bit other than
/// `O_CLOEXEC`), `EBADF` (the source is not open), `EBADF` (the target is out
/// of range), `EINVAL` (the target is the source). **Never `EMFILE`**: the
/// request names its descriptor and searches for none, so a full row does not
/// stop it — `EMFILE` is `F_DUPFD`'s.
pub const VFS_DUP: i32 = VFS_RQ_BASE + 7;

/// User → VFS: `fcntl(fd, cmd, arg)` (slice 7.1).
///
/// | request offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..4` | i32 | [`VFS_FD_OFF`] | the descriptor |
/// | `4..8` | i32 | [`VFS_FCNTL_CMD_OFF`] | the command |
/// | `8..16` | u64 | [`VFS_FCNTL_ARG_OFF`] | its argument |
///
/// Reply `m_type`: the command's result (`>= 0`), or a negative errno.
///
/// The commands are [`crate::fcntl`]'s, with musl's values:
///
/// * [`F_DUPFD`](crate::fcntl::F_DUPFD) and
///   [`F_DUPFD_CLOEXEC`](crate::fcntl::F_DUPFD_CLOEXEC) — a new reference to the
///   same open file at the lowest free descriptor **at or above** the argument;
///   the second sets the new descriptor's close-on-exec flag, the first leaves
///   it clear. The result is the new descriptor. `EINVAL` for an argument
///   outside the descriptor row, `EMFILE` when none at or above it is free.
/// * [`F_GETFD`](crate::fcntl::F_GETFD) — the result is the descriptor's flags:
///   [`FD_CLOEXEC`](crate::fcntl::FD_CLOEXEC) or 0.
/// * [`F_SETFD`](crate::fcntl::F_SETFD) — sets them from the argument; any bit
///   but `FD_CLOEXEC` is `EINVAL`. The result is `OK`.
/// * [`F_GETFL`](crate::fcntl::F_GETFL) — the result is the open file's access
///   mode (`O_RDONLY` / `O_WRONLY` / `O_RDWR`).
///
/// Every other command is `EINVAL`, **`F_SETFL` included**: there is no status
/// flag yet that it could change.
///
/// **Errno precedence:** `EBADF` for a descriptor that is not open comes before
/// the command is judged, so an unknown command on a closed descriptor is
/// `EBADF`.
pub const VFS_FCNTL: i32 = VFS_RQ_BASE + 8;

/// PM → VFS: a process has forked; give the child its parent's descriptors
/// (slice 7.1).
///
/// | request offset | type | constant | meaning |
/// |---|---|---|---|
/// | `0..4` | i32 | [`VFS_PM_FORK_PARENT_OFF`] | the parent's endpoint |
/// | `4..8` | i32 | [`VFS_PM_FORK_CHILD_OFF`] | the child's endpoint |
///
/// Reply `m_type`: `OK` or a negative errno.
///
/// **PM-only**: VFS checks the kernel-stamped `m_source`, as it does for
/// [`VFS_PM_EXIT`], and answers `EPERM` to anyone else.
///
/// VFS closes whatever the child's row holds — the boot default, or a previous
/// occupant's leftovers if an exit never arrived — then copies the parent's
/// row into it, descriptor for descriptor with each one's close-on-exec flag,
/// and counts one more reference on every open file copied. Parent and child
/// then **share** each open file, offset included. A read the child's slot had
/// parked is dropped with the old row.
///
/// `EINVAL` if either endpoint names a process VFS keeps no row for, or if the
/// two are the same process; **nothing changes on a refusal**.
///
/// PM sends it while the child is still frozen, so the child cannot issue a
/// request against a row not yet filled, and treats a refusal as a failed
/// fork. Not used by C; its header row exists because the band's member-count
/// test requires one.
pub const VFS_PM_FORK: i32 = VFS_RQ_BASE + 9;

/// PM → VFS: a process has a new image; close its close-on-exec descriptors
/// (slice 7.1).
///
/// Payload: the endpoint in [`VFS_PM_EXEC_PROC_OFF`]`..+4` (i32). Reply
/// `m_type`: `OK` or a negative errno.
///
/// **PM-only**: VFS checks the kernel-stamped `m_source`, as it does for
/// [`VFS_PM_EXIT`], and answers `EPERM` to anyone else.
///
/// VFS closes every descriptor in that process's row whose close-on-exec flag
/// is set — by [`crate::fcntl::O_CLOEXEC`] at open, by [`VFS_DUP`]'s flags or by
/// `F_SETFD` — and leaves the rest as they were. `EINVAL` for an endpoint that
/// names a process VFS keeps no row for.
///
/// PM sends it **after the exec can no longer fail and before the new image
/// runs**: a successful `SYS_EXEC` leaves the process frozen until PM releases
/// it, and this request goes in between. Not used by C; its header row exists
/// because the band's member-count test requires one.
pub const VFS_PM_EXEC: i32 = VFS_RQ_BASE + 10;

/// Number of VFS server requests defined so far. Locks VFS's dispatch coverage
/// the way `NR_DS_REQUESTS` locks the DS server. (7 → 11 in slice 7.1.)
pub const NR_VFS_MSGS: usize = 11;

/// Offset of the file descriptor in a `VFS_WRITE` / `VFS_READ` / `VFS_CLOSE`
/// payload (i32).
pub const VFS_FD_OFF: usize = 0;
/// Offset of the requested byte count in a `VFS_WRITE` / `VFS_READ` payload (i32).
pub const VFS_LEN_OFF: usize = 4;
/// Offset of the caller's buffer address in a `VFS_WRITE` / `VFS_READ` payload
/// (u64, so 8-aligned relative to the message base — the payload itself starts at
/// message offset 8, and 8 + 8 is a multiple of 8; the same reasoning
/// [`CDEV_OFFSET_OFF`] documents).
pub const VFS_BUF_OFF: usize = 8;

/// Offset of the inline path in a [`VFS_EXEC_STAGE`] payload ([`FS_PATH_MAX`]
/// NUL-padded bytes). A separate message again, so byte 0 is free.
pub const VFS_EXEC_PATH_OFF: usize = 0;
/// Offset of the grant id in a [`VFS_EXEC_STAGE`] **reply** (i32).
pub const VFS_EXEC_GRANT_OFF: usize = 0;

/// Largest executable VFS will stage for a [`VFS_EXEC_STAGE`].
///
/// 512 KiB — a cap on a `.bss` buffer VFS carries for the whole run, so it is
/// sized against the largest thing that has to fit rather than against what would
/// be convenient. What has to fit is the **installed** file, and since
/// phase-7-prep chunk 7 that is the **stripped** one: `kernel/build.rs` links
/// each C program unstripped, writes a copy through `llvm-strip --strip-all`,
/// and installs the copy, so the symbol tables nothing reads at run time no
/// longer count against this buffer. It is tuned to the **musl flavour**, not
/// the SDK's much smaller files: no CI job installs the SDK, so the musl
/// flavour is what `qemu-smoke` actually builds. `kernel/build.rs` asserts that
/// every C program's installed bytes fit and names this constant when one does
/// not, the `ROOTFS_IMAGE_BLOCKS` precedent.
///
/// Measured for that chunk (2026-12-21, `nightly-2026-12-13`, in bytes; `cu` is
/// a 37-applet multi-call coreutils stand-in written for the measurement):
///
/// | Program           | Unstripped | Stripped |
/// | ----------------- | ---------- | -------- |
/// | `hello`           | 236,472    | 128,536  |
/// | `fileio`          | 266,048    | 152,872  |
/// | `cu`              | 374,056    | 236,208  |
/// | `cu`, SDK flavour | 187,320    | 140,808  |
///
/// So the largest program in sight is 45% of the cap, and the cap is a bound
/// with room in it rather than the stopgap it was. It was 256 KiB until
/// phase-7-prep chunk 2, when a toolchain bump alone — the new nightly's
/// `compiler_builtins`, 6,296 bytes larger once linked — took the then-installed
/// unstripped `fileio` from 259,752 bytes to 266,048 and past it; doubling kept
/// the build green until chunk 7 decided between stripping, a larger buffer and
/// a streaming loader. It chose stripping. The **streaming loader stays
/// deferred**, and its trigger is named: a stripped program within sight of
/// this ceiling. Raising the number instead costs VFS `.bss` for the whole run.
///
/// Sits beside [`CDEV_MAX_IO`] / [`BDEV_MAX_IO`] / [`FS_MAX_IO`] as the fourth
/// transfer cap in this file, and is the only one that is not a staging chunk: a
/// short stage is useless, because an ELF cannot be loaded in pieces by a loader
/// that has no filesystem.
pub const VFS_EXEC_MAX: usize = 512 * 1024;

/// Offset of the caller's path-buffer address in a `VFS_OPEN` payload (u64, and
/// 8-aligned within the message for the reason [`VFS_BUF_OFF`] gives).
///
/// `VFS_OPEN` is a different message from `VFS_WRITE`, so sharing byte 0 with
/// [`VFS_FD_OFF`] is not an overlap — the FS band's `FS_SUPER_MINOR_OFF` /
/// `FS_SUPER_ROOT_OFF` pair does the same thing.
pub const VFS_PATH_OFF: usize = 0;
/// Offset of the path's length in a `VFS_OPEN` payload (i32).
pub const VFS_PATH_LEN_OFF: usize = 8;
/// Offset of the open flags in a `VFS_OPEN` payload (i32).
///
/// Values are [`crate::fcntl`]'s, which are musl's. A new *field* on an existing
/// request rather than a new request, so [`NR_VFS_MSGS`] does not move.
pub const VFS_FLAGS_OFF: usize = 12;

/// Offset of the whence in a [`VFS_LSEEK`] request (i32).
pub const VFS_WHENCE_OFF: usize = 4;
/// Offset of the offset in a [`VFS_LSEEK`] request (i64, and 8-aligned within
/// the message for the reason [`VFS_BUF_OFF`] gives).
pub const VFS_OFFSET_OFF: usize = 8;
/// Offset of the new position in a [`VFS_LSEEK`] **reply** (u64).
pub const VFS_POS_OFF: usize = 0;
/// Offset of the exiting endpoint in a [`VFS_PM_EXIT`] request (i32).
pub const VFS_PM_EXIT_PROC_OFF: usize = 0;

/// Offset of the target descriptor in a [`VFS_DUP`] request (i32): the
/// descriptor the copy must land on. Always a descriptor number — a value
/// outside the row, `-1` included, is `EBADF`.
pub const VFS_DUP_NEWFD_OFF: usize = 4;
/// Offset of the flags in a [`VFS_DUP`] request (i32): `0` or
/// [`crate::fcntl::O_CLOEXEC`].
pub const VFS_DUP_FLAGS_OFF: usize = 8;
/// Offset of the command in a [`VFS_FCNTL`] request (i32, [`crate::fcntl`]'s
/// `F_*` values).
pub const VFS_FCNTL_CMD_OFF: usize = 4;
/// Offset of the argument in a [`VFS_FCNTL`] request (u64, and 8-aligned within
/// the message for the reason [`VFS_BUF_OFF`] gives). Eight bytes wide because
/// C's `fcntl` passes an `unsigned long`; the commands defined so far read an
/// integer out of it.
pub const VFS_FCNTL_ARG_OFF: usize = 8;
/// Offset of the parent's endpoint in a [`VFS_PM_FORK`] request (i32).
pub const VFS_PM_FORK_PARENT_OFF: usize = 0;
/// Offset of the child's endpoint in a [`VFS_PM_FORK`] request (i32).
pub const VFS_PM_FORK_CHILD_OFF: usize = 4;
/// Offset of the exec'd process's endpoint in a [`VFS_PM_EXEC`] request (i32).
pub const VFS_PM_EXEC_PROC_OFF: usize = 0;

// The VFS range sits strictly above the PM range and strictly below FS's (and
// therefore every other server request range) and the NOTIFY marker.
const _: () = assert!(VFS_RQ_BASE > PM_RQ_BASE + (NR_PM_MSGS as i32 - 1));
const _: () = assert!(VFS_RQ_BASE + (NR_VFS_MSGS as i32 - 1) < FS_RQ_BASE);
const _: () = assert!(VFS_RQ_BASE + (NR_VFS_MSGS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

// The `VFS_WRITE` / `VFS_READ` payload fields are ordered, non-overlapping, and
// fit the 96-byte payload. `VFS_BUF_OFF` is 8 wide (u64); the rest are 4 (i32).
const _: () = assert!(VFS_FD_OFF + 4 <= VFS_LEN_OFF);
const _: () = assert!(VFS_LEN_OFF + 4 <= VFS_BUF_OFF);
const _: () = assert!(VFS_BUF_OFF + 8 <= 96);
// The u64 buffer address must be 8-aligned within the message, whose payload
// starts at byte 8.
const _: () = assert!((8 + VFS_BUF_OFF).is_multiple_of(8));

// The `VFS_OPEN` payload, likewise. A separate message, so it may reuse byte 0.
const _: () = assert!(VFS_PATH_OFF + 8 <= VFS_PATH_LEN_OFF);
const _: () = assert!(VFS_PATH_LEN_OFF + 4 <= VFS_FLAGS_OFF);
const _: () = assert!(VFS_FLAGS_OFF + 4 <= 96);
const _: () = assert!((8 + VFS_PATH_OFF).is_multiple_of(8));

// The `VFS_LSEEK` request: fd (shared `VFS_FD_OFF`), whence, then an 8-wide offset.
// The reply's position and `VFS_PM_EXIT`'s endpoint are separate messages.
const _: () = assert!(VFS_FD_OFF + 4 <= VFS_WHENCE_OFF);
const _: () = assert!(VFS_WHENCE_OFF + 4 <= VFS_OFFSET_OFF);
const _: () = assert!(VFS_OFFSET_OFF + 8 <= 96);
const _: () = assert!((8 + VFS_OFFSET_OFF).is_multiple_of(8));
const _: () = assert!(VFS_POS_OFF + 8 <= 96);
const _: () = assert!((8 + VFS_POS_OFF).is_multiple_of(8));
const _: () = assert!(VFS_PM_EXIT_PROC_OFF + 4 <= 96);

// The `VFS_DUP` request (slice 7.1): fd (shared `VFS_FD_OFF`), target, flags —
// three i32s, ordered, disjoint, inside the payload and 4-aligned within the
// message (payload at byte 8).
const _: () = assert!(VFS_FD_OFF + 4 <= VFS_DUP_NEWFD_OFF);
const _: () = assert!(VFS_DUP_NEWFD_OFF + 4 <= VFS_DUP_FLAGS_OFF);
const _: () = assert!(VFS_DUP_FLAGS_OFF + 4 <= 96);
const _: () = assert!((8 + VFS_DUP_NEWFD_OFF).is_multiple_of(4));
const _: () = assert!((8 + VFS_DUP_FLAGS_OFF).is_multiple_of(4));

// The `VFS_FCNTL` request: fd (shared `VFS_FD_OFF`), command, then an 8-wide
// argument, 8-aligned within the message.
const _: () = assert!(VFS_FD_OFF + 4 <= VFS_FCNTL_CMD_OFF);
const _: () = assert!(VFS_FCNTL_CMD_OFF + 4 <= VFS_FCNTL_ARG_OFF);
const _: () = assert!(VFS_FCNTL_ARG_OFF + 8 <= 96);
const _: () = assert!((8 + VFS_FCNTL_CMD_OFF).is_multiple_of(4));
const _: () = assert!((8 + VFS_FCNTL_ARG_OFF).is_multiple_of(8));

// PM's two notifications: `VFS_PM_FORK`'s two endpoints do not overlap, and
// `VFS_PM_EXEC`'s one is a separate message, so it may reuse byte 0.
const _: () = assert!(VFS_PM_FORK_PARENT_OFF + 4 <= VFS_PM_FORK_CHILD_OFF);
const _: () = assert!(VFS_PM_FORK_CHILD_OFF + 4 <= 96);
const _: () = assert!((8 + VFS_PM_FORK_PARENT_OFF).is_multiple_of(4));
const _: () = assert!((8 + VFS_PM_FORK_CHILD_OFF).is_multiple_of(4));
const _: () = assert!(VFS_PM_EXEC_PROC_OFF + 4 <= 96);
const _: () = assert!((8 + VFS_PM_EXEC_PROC_OFF).is_multiple_of(4));

// The `VFS_EXEC_STAGE` request's inline path and its reply's grant id each fill
// their own message, so both may start at byte 0.
const _: () = assert!(VFS_EXEC_PATH_OFF + FS_PATH_MAX <= 96);
const _: () = assert!(VFS_EXEC_GRANT_OFF + 4 <= 96);
// A staged image's byte count must round-trip through the i32 reply `m_type`, or
// it would land in the negative, errno-shaped band and read as a failure...
const _: () = assert!(VFS_EXEC_MAX <= i32::MAX as usize);
// ...and the kernel must be willing to map what VFS is willing to stage, or a
// file inside this cap could still be refused with `EINVAL` by `do_exec`.
const _: () = assert!(VFS_EXEC_MAX <= crate::execimage::MAX_IMAGE_BYTES);

// ---------------------------------------------------------------------------
// FS (file system) request numbers — `m_type` values for messages addressed to a
// file-system server, MFS being the first and only one (slice 5.8).
//
// Like the PM/VFS/BDEV/CDEV/VM/DS/SEF/SCHED ranges these are *server IPC
// requests*, not kernel calls. `0x900` was reserved for this band when VFS took
// `0x800` and BDEV `0xA00`, so it slots in between them and the numeric ordering
// the whole scheme rests on is preserved. Numbering is minix.rs-specific — MINIX
// 3 carries its VFS↔FS protocol in `include/minix/vfsif.h` with a far larger
// request set (PUTNODE, STAT, GETDENTS, the whole write path), none of which
// minix.rs inherits: this band is exactly the requests MFS's clients have
// needed so far — READSUPER, LOOKUP, READ, WRITE, CREATE, TRUNC — on the
// precedent `CDEV_READ` set from 5.3 to 5.11: a request without a consumer is
// better absent than stubbed, and gets defined the moment one exists.
//
// Two shapes travel here, and the split is deliberate:
//
// **The path travels inline** ([`FS_PATH_OFF`], NUL-padded to [`FS_PATH_MAX`]),
// not by grant. It is control plane, not the data path D4 provisioned grants
// for — the same call the `PM_EXEC` name and the `DS_PUBLISH` key already make.
// It costs the FS server no staging buffer, which is its scarcest resource (one
// page of stack, all of it already spoken for by the block buffer), and it
// deletes the confused-deputy question outright, because there is no granter to
// name. The cost is the cap: a path longer than [`FS_PATH_MAX`] is
// `ENAMETOOLONG`, refused by VFS before it reaches the wire.
//
// **The data travels by grant** ([`FS_GRANT_OFF`]), and as everywhere else in
// this file there is **no granter field and no grant-offset field** — the server
// takes the granter from the kernel-stamped `m_source` (the confused-deputy rule
// the CDEV band's comment states in full), and VFS issues a fresh grant over the
// remaining tail each round rather than advancing an offset.
// ---------------------------------------------------------------------------

/// Base for file-system server request `m_type` values.
pub const FS_RQ_BASE: i32 = 0x900;

/// VFS → FS: mount a block-device minor and report the geometry of what is on it.
///
/// Payload: the block-device minor in [`FS_SUPER_MINOR_OFF`]`..+4` (i32).
///
/// Reply `m_type` is `OK` or a negative errno (`EINVAL` for a device that holds
/// no filesystem this build reads, `EIO` for a device that could not be read).
/// On success the reply payload carries the root inode number in
/// [`FS_SUPER_ROOT_OFF`]`..+4` (i32), the filesystem's block size in
/// [`FS_SUPER_BLOCK_SIZE_OFF`]`..+4` (i32), and its size in blocks in
/// [`FS_SUPER_BLOCKS_OFF`]`..+4` (i32).
///
/// Those three are what make the reply worth having: a client that only wanted
/// "did it mount" would take the `m_type`. They are the numbers a boot marker can
/// cross-check against the *device*'s independently derived geometry.
pub const FS_READSUPER: i32 = FS_RQ_BASE;

/// VFS → FS: resolve an absolute path to an inode.
///
/// Payload: the path in [`FS_PATH_OFF`]`..+`[`FS_PATH_MAX`], NUL-**padded** (not
/// merely NUL-terminated: the server reads the whole fixed field and stops at the
/// first NUL, so trailing bytes cannot leak between requests).
///
/// Reply `m_type` is `OK` or a negative errno — `ENOENT` for a component that
/// does not exist, `ENOTDIR` for an intermediate component that is not a
/// directory, `ENAMETOOLONG` for a path that fills the field with no NUL,
/// `EINVAL` for a relative path, `ENODEV` if nothing is mounted. On success the
/// reply carries the inode number in [`FS_INO_OFF`]`..+4` (i32), the inode's mode
/// in [`FS_MODE_OFF`]`..+4` (i32, widened from MinixFS's `u16`), and its size in
/// [`FS_SIZE_OFF`]`..+4` (i32).
///
/// Mode and size ride along so there is **no separate stat request**: the two
/// facts a client needs before reading — is this a directory, and how big is it —
/// are exactly what a lookup already had to decode.
pub const FS_LOOKUP: i32 = FS_RQ_BASE + 1;

/// VFS → FS: read from an inode into the client's granted buffer.
///
/// Payload: the inode number in [`FS_INO_OFF`]`..+4` (i32), the grant id in
/// [`FS_GRANT_OFF`]`..+4` (i32), the byte count in [`FS_LEN_OFF`]`..+4` (i32), and
/// the file offset in [`FS_POS_OFF`]`..+8` (u64). The grant must carry `CPF_WRITE`
/// and name the FS server as its grantee.
///
/// Reply `m_type` is the **number of bytes read** (`>= 0`), or a negative errno.
/// `0` means end of file — not an error, and the only way a client learns where
/// the file ends, since no size is cached anywhere along the path.
///
/// **A request longer than [`FS_MAX_IO`] is clamped — a short read, not
/// `EINVAL`.** This is the deliberate departure from [`BDEV_READ`] and back
/// towards [`CDEV_WRITE`], and both halves of the reasoning matter. BDEV refuses
/// because its client is a *filesystem*, which cannot interpret half a block, so
/// clamping there would push a pointless retry loop into every FS caller. Here
/// the client is VFS, whose entire job is hiding staging details from POSIX — and
/// a short `read()` is what `read()` means. A file read is also short at EOF
/// regardless, so a client that could not cope with a short read could not use
/// this request at all.
pub const FS_READ: i32 = FS_RQ_BASE + 2;

/// VFS → FS server: write bytes into a file.
///
/// **Payload is [`FS_READ`]'s, field for field** — inode, grant id, byte count,
/// position — because it is the same question in the other direction, and one
/// wire codec and one clamp serve both. The reply `m_type` is the byte count
/// written (`>= 0`), or a negative errno.
///
/// **A short write is normal here, not an error.** The FS server clamps every
/// request to the end of the block containing `pos`, so one call moves at most
/// [`FS_MAX_IO`] and usually less; VFS loops. That is [`CDEV_WRITE`]'s stance and
/// deliberately *not* [`BDEV_READ`]'s refuse-or-nothing — BDEV refuses because
/// its client is a filesystem that cannot interpret a fraction of a block, while
/// this request's client is VFS, whose whole job is hiding staging from POSIX.
///
/// The grant must carry `CPF_READ` (where [`FS_READ`]'s carries `CPF_WRITE`). The
/// kernel checks that in `verify_grant`; no server re-implements it. There is no
/// granter field and no grant-offset field: the granter is the kernel-stamped
/// `m_source`, and VFS issues a fresh grant over exactly the round's bytes.
pub const FS_WRITE: i32 = FS_RQ_BASE + 3;

/// VFS → FS server: create a regular file.
///
/// **Payload is [`FS_LOOKUP`]'s, field for field** — the path inline at
/// [`FS_PATH_OFF`], NUL-padded to [`FS_PATH_MAX`] — and **so is the reply**:
/// [`FS_INO_OFF`] / [`FS_MODE_OFF`] / [`FS_SIZE_OFF`], with `m_type = OK`. One
/// wire codec serves both, and VFS classifies either answer through the same
/// function. That is [`FS_WRITE`]-reuses-[`FS_READ`] applied to the control
/// plane.
///
/// The FS server resolves the parent itself, because the band's rule since slice
/// 5.8 is that the control plane travels inline and a create is a path operation.
/// Splitting the path in VFS and sending `{parent_ino, name}` would put path
/// syntax in two servers and cost an extra `FS_LOOKUP`.
///
/// **There is no mode field.** There is no uid, no gid and no permission logic
/// anywhere in the tree, so a mode would be a value nothing reads — and a field
/// with one legal value is worse than no field. The server creates
/// `I_REGULAR | 0o644` with `nlinks = 1`. `open(2)`'s `mode_t` argument is
/// dropped by VFS until a permission model exists.
///
/// **An existing name is `EEXIST`**, not the existing inode: VFS only sends this
/// after a lookup answered `ENOENT`, so the strict answer costs nothing and is
/// what `O_EXCL` will need. Returning the existing inode would make "created" and
/// "found" indistinguishable on the wire and hide a duplicate-entry bug behind a
/// success. `ENOENT` when the parent is missing, `ENOTDIR` when it is a file,
/// `ENOSPC` when there is no free inode or the directory cannot grow.
pub const FS_CREATE: i32 = FS_RQ_BASE + 4;

/// VFS → FS server: discard a regular file's contents.
///
/// Payload: the inode number at [`FS_INO_OFF`]`..+4` (i32). Reply `m_type` is
/// `OK`, with no payload.
///
/// **It truncates to zero and has no length field.** `O_TRUNC` is the only
/// client, and there is no `ftruncate()` anywhere in the tree — no VFS request,
/// no musl wrapper — so a length field would ship five unreachable behaviours
/// (shrink-to-N, extend, no-op, past-EOF, negative) to serve one reachable one.
/// It is a request of its own rather than a flag on [`FS_CREATE`] because VFS
/// must be able to truncate a file that already exists, which is precisely what
/// `O_TRUNC` means.
///
/// `EISDIR` for a directory and `EINVAL` for any other non-regular inode — the
/// same guards, with the same wording, `FS_WRITE` applies.
pub const FS_TRUNC: i32 = FS_RQ_BASE + 5;

/// Number of file-system requests defined so far. Locks an FS server's dispatch
/// coverage the way `NR_DS_REQUESTS` locks the DS server.
pub const NR_FS_MSGS: usize = 6;

/// Offset of the block-device minor in an `FS_READSUPER` payload (i32).
pub const FS_SUPER_MINOR_OFF: usize = 0;
/// Offset of the root inode number in an `FS_READSUPER` **reply** (i32).
pub const FS_SUPER_ROOT_OFF: usize = 0;
/// Offset of the filesystem block size in an `FS_READSUPER` **reply** (i32).
pub const FS_SUPER_BLOCK_SIZE_OFF: usize = 4;
/// Offset of the filesystem size in blocks in an `FS_READSUPER` **reply** (i32).
pub const FS_SUPER_BLOCKS_OFF: usize = 8;

/// Offset of the path in an `FS_LOOKUP` payload ([`FS_PATH_MAX`] NUL-padded bytes).
pub const FS_PATH_OFF: usize = 0;

/// Offset of the inode number — in an `FS_LOOKUP` **reply** and in an `FS_READ`
/// **request** (i32). One constant because it is one field: the number `FS_LOOKUP`
/// hands out is the number `FS_READ` takes back.
pub const FS_INO_OFF: usize = 0;
/// Offset of the inode's mode in an `FS_LOOKUP` reply (i32, widened from `u16`).
pub const FS_MODE_OFF: usize = 4;
/// Offset of the inode's size in an `FS_LOOKUP` reply (i32).
pub const FS_SIZE_OFF: usize = 8;

/// Offset of the grant id in an `FS_READ` payload (i32).
pub const FS_GRANT_OFF: usize = 4;
/// Offset of the requested byte count in an `FS_READ` payload (i32).
pub const FS_LEN_OFF: usize = 8;
/// Offset of the file position in an `FS_READ` payload (u64, so 8-aligned
/// relative to the message base — the payload itself starts at message offset 8,
/// hence 16 rather than 12; the same reasoning [`CDEV_OFFSET_OFF`] documents).
pub const FS_POS_OFF: usize = 16;

/// Width of the inline path field in an [`FS_LOOKUP`] payload.
///
/// The path is NUL-**padded** into it, so the longest path that can travel is
/// `FS_PATH_MAX - 1` bytes: a field with no NUL anywhere is `ENAMETOOLONG` rather
/// than a silently truncated path that could resolve to a different file. VFS
/// applies the same cap before building the request, so a client hears the errno
/// without a round trip.
pub const FS_PATH_MAX: usize = 64;

/// Largest byte count an FS server moves in one [`FS_READ`]. One block, the
/// staging buffer a server on a one-page stack can afford. A longer request is
/// **clamped** (a short read), not refused.
pub const FS_MAX_IO: usize = BDEV_BLOCK_SIZE;

// The FS range sits strictly above the VFS range and strictly below BDEV's (and
// therefore every other server request range) and the NOTIFY marker.
const _: () = assert!(FS_RQ_BASE > VFS_RQ_BASE + (NR_VFS_MSGS as i32 - 1));
const _: () = assert!(FS_RQ_BASE + (NR_FS_MSGS as i32 - 1) < BDEV_RQ_BASE);
const _: () = assert!(FS_RQ_BASE + (NR_FS_MSGS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

// The `FS_READSUPER` request and reply fields fit the 96-byte payload. Request
// and reply are separate messages, so `FS_SUPER_MINOR_OFF` and
// `FS_SUPER_ROOT_OFF` sharing offset 0 is not an overlap.
const _: () = assert!(FS_SUPER_MINOR_OFF + 4 <= 96);
const _: () = assert!(FS_SUPER_ROOT_OFF + 4 <= FS_SUPER_BLOCK_SIZE_OFF);
const _: () = assert!(FS_SUPER_BLOCK_SIZE_OFF + 4 <= FS_SUPER_BLOCKS_OFF);
const _: () = assert!(FS_SUPER_BLOCKS_OFF + 4 <= 96);

// The `FS_LOOKUP` path fills its own field and fits the payload; its reply's
// three i32s are ordered and disjoint.
const _: () = assert!(FS_PATH_OFF + FS_PATH_MAX <= 96);
const _: () = assert!(FS_INO_OFF + 4 <= FS_MODE_OFF);
const _: () = assert!(FS_MODE_OFF + 4 <= FS_SIZE_OFF);
const _: () = assert!(FS_SIZE_OFF + 4 <= 96);

// The `FS_READ` payload fields are ordered, non-overlapping, and fit the 96-byte
// payload. `FS_POS_OFF` is 8 wide (u64); the rest are 4 (i32).
const _: () = assert!(FS_INO_OFF + 4 <= FS_GRANT_OFF);
const _: () = assert!(FS_GRANT_OFF + 4 <= FS_LEN_OFF);
const _: () = assert!(FS_LEN_OFF + 4 <= FS_POS_OFF);
const _: () = assert!(FS_POS_OFF + 8 <= 96);
// The u64 file position must be 8-aligned within the message, whose payload
// starts at byte 8.
const _: () = assert!((8 + FS_POS_OFF).is_multiple_of(8));

// A full-size transfer must round-trip through the i32 reply `m_type`, or the
// count would land in the negative, errno-shaped band and read as a failure.
const _: () = assert!(FS_MAX_IO <= i32::MAX as usize);
const _: () = assert!(FS_PATH_MAX > 0);

// ---------------------------------------------------------------------------
// BDEV (block device) request numbers — `m_type` values for messages addressed
// to a block-device driver. The band dates from slice 5.7, whose `memory`
// ramdisk was its first driver (retired in pre-Phase-7 chunk 9); `virtio-blk`
// is the driver now.
//
// Like the PM/VFS/FS/CDEV/VM/DS/SEF/SCHED ranges these are *server IPC
// requests*, not kernel calls. `0xA00` keeps the bands in numeric order between
// the FS band (`0x900`, claimed in slice 5.8) and CDEV (`0xB00`). Numbering is
// minix.rs-specific — MINIX 3 carries `BDEV_*` in
// `include/minix/com.h` with its own values, which minix.rs does not inherit
// because its device protocol is narrower (no `BDEV_REPLY` message class and no
// request id; a driver replies to the SENDREC).
//
// The payload carries a **grant id**, not a buffer address — a driver's client
// lives in a different address space, so the bytes move via `SYS_SAFECOPY`. As in
// the CDEV band the **granter is deliberately not a payload field**: the driver
// takes it from the kernel-stamped `m_source`, because a caller-supplied granter
// would turn any grant-holding driver into a confused deputy. There is no
// grant-*offset* field either — every client through slice 5.9 grants a buffer
// whose block starts at offset 0, and a field nothing sets is a field nothing
// validates.
// ---------------------------------------------------------------------------

/// Base for block-device driver request `m_type` values.
pub const BDEV_RQ_BASE: i32 = 0xA00;

/// Client → block driver: read one block into the client's granted buffer.
///
/// Payload: minor number in [`BDEV_MINOR_OFF`]`..+4` (i32), grant id in
/// [`BDEV_GRANT_OFF`]`..+4` (i32), byte count in [`BDEV_LEN_OFF`]`..+4` (i32), and
/// the block number in [`BDEV_BLOCK_OFF`]`..+8` (u64). The grant must carry
/// `CPF_WRITE` and name the driver as its grantee; the driver pushes the bytes
/// with `SYS_SAFECOPY(SAFECOPY_TO, m_source, …)`.
///
/// Reply `m_type` is the **number of bytes read** (`>= 0`; `0` is legal), or a
/// negative errno.
///
/// **A request longer than [`BDEV_MAX_IO`] is `EINVAL`, not a short read** — a
/// deliberate departure from [`CDEV_WRITE`]'s clamp. A short *write* is a POSIX
/// contract every client already loops over; a short *block read* is useless,
/// because a filesystem cannot interpret half a block, so clamping here would
/// push a retry loop into every FS caller for no gain. An out-of-range `block` is
/// `EINVAL` for the same reason: a block device's size is known to its client
/// (MFS reads it from the superblock's `s_zones`), so asking past the end is a
/// caller bug rather than a media condition. `EIO` is the answer when the request
/// was well-formed and the *device* failed (`virtio-blk`, since slice 6.3).
pub const BDEV_READ: i32 = BDEV_RQ_BASE;

/// Client → block driver: write one block. Payload is [`BDEV_READ`]'s, with the
/// grant carrying `CPF_READ` instead.
///
/// **A real store as of slice 5.10a.** From slice 5.7 until then it was defined
/// and answered `EROFS` — deliberately not folded into the unknown-`m_type`
/// `ENOSYS` arm, because that would have made "this driver has never heard of
/// writes" and "this driver knows about writes and refuses them" indistinguishable
/// to a client. Defining the request that early is precisely what made turning it
/// real a one-arm change inside the driver rather than a new call number past the
/// slice-5.6 ABI freeze: the geometry validation, the dispatch arm and the denial
/// probes were already there, and 5.10a replaced the refusal with a
/// `SAFECOPY_FROM`.
///
/// A driver may of course still answer `EROFS` — a read-only medium is a real
/// thing — but no driver here does, and no client may assume it.
pub const BDEV_WRITE: i32 = BDEV_RQ_BASE + 1;

/// Number of block-device requests defined so far. Locks a driver's dispatch
/// coverage the way `NR_DS_REQUESTS` locks the DS server.
pub const NR_BDEV_MSGS: usize = 2;

/// Offset of the device minor number in a `BDEV_READ` / `BDEV_WRITE` payload (i32).
pub const BDEV_MINOR_OFF: usize = 0;
/// Offset of the grant id in a `BDEV_READ` / `BDEV_WRITE` payload (i32).
pub const BDEV_GRANT_OFF: usize = 4;
/// Offset of the requested byte count in a `BDEV_READ` / `BDEV_WRITE` payload (i32).
pub const BDEV_LEN_OFF: usize = 8;
/// Offset of the block number in a `BDEV_READ` / `BDEV_WRITE` payload (u64, so
/// 8-aligned relative to the message base — the payload itself starts at message
/// offset 8, hence 16 rather than 12; the same reasoning [`CDEV_OFFSET_OFF`]
/// documents).
pub const BDEV_BLOCK_OFF: usize = 16;

/// Block size of every minix.rs block device, and MinixFS v3's. Equal to
/// `USER_PAGE_SIZE` so a driver can serve a block straight out of one mapped
/// frame (`virtio-blk`'s bounce page is one).
pub const BDEV_BLOCK_SIZE: usize = 4096;

/// Largest byte count a block driver moves in one request. Equal to
/// [`BDEV_BLOCK_SIZE`]: one request is one block. A longer request is `EINVAL`
/// (see [`BDEV_READ`]), *not* clamped the way [`CDEV_MAX_IO`] is.
pub const BDEV_MAX_IO: usize = BDEV_BLOCK_SIZE;

/// The root minor: on *every* block driver, minor 0 is "the root filesystem this
/// driver serves" (phase decision H6), so a client names the root device the
/// same way whichever driver backs it. On `virtio-blk` it is the GPT partition
/// of the minix.rs root type.
///
/// The value is 0 and has been since slice 5.7, when the name for it was
/// `BDEV_MINOR_RAMDISK` (the `memory` driver's only minor) and this constant
/// was an alias of that one. The ramdisk root and its name were retired in
/// pre-Phase-7 chunk 9; the value did not move.
pub const BDEV_MINOR_ROOT: i32 = 0;

/// The whole-disk minor: on a driver whose device carries a partition table,
/// minor 1 is the entire device, block 0 being its first 4096 bytes (slice 6.4,
/// spec P6). Partition *n* (counted from 1) follows at minor `1 + n`. A driver
/// with no minor for a number answers `ENXIO`. Additive: no existing value
/// moves. Not emitted into the C headers, like the minor above — no C names a
/// block minor.
pub const BDEV_MINOR_WHOLE_DISK: i32 = 1;

/// The minor **no** block driver serves: what a probe names when it needs a
/// device that does not exist, on whichever driver it is talking to. Every
/// driver answers it `ENXIO`.
///
/// `i32::MAX`, and not a small literal, because a small one exists as soon as
/// a driver's table reaches it: MFS's denial battery used minor 7, which was
/// "no such device" on `memory` and became GPT partition 6 on `virtio-blk` in
/// slice 6.4 — refused only for as long as the disk had fewer partitions. This
/// value is well-formed (a minor is non-negative, as in MINIX), so a driver
/// refuses it for being absent and not for being malformed, and it is past any
/// table a driver can hold: each driver that has a table const-asserts that
/// (`virtio-blk`'s `part.rs`), and `server-rt`'s `bdev` asserts it is not the
/// root. Additive: no existing value moves. Not emitted into the C headers.
pub const BDEV_MINOR_NONE: i32 = i32::MAX;

// The BDEV range sits strictly above the FS range and strictly below CDEV's (and
// therefore every other server request range) and the NOTIFY marker.
const _: () = assert!(BDEV_RQ_BASE > FS_RQ_BASE + (NR_FS_MSGS as i32 - 1));
const _: () = assert!(BDEV_RQ_BASE + (NR_BDEV_MSGS as i32 - 1) < CDEV_RQ_BASE);
const _: () = assert!(BDEV_RQ_BASE + (NR_BDEV_MSGS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

// The payload fields are ordered, non-overlapping, and fit the 96-byte payload.
// `BDEV_BLOCK_OFF` is 8 wide (u64); the rest are 4 (i32).
const _: () = assert!(BDEV_MINOR_OFF + 4 <= BDEV_GRANT_OFF);
const _: () = assert!(BDEV_GRANT_OFF + 4 <= BDEV_LEN_OFF);
const _: () = assert!(BDEV_LEN_OFF + 4 <= BDEV_BLOCK_OFF);
const _: () = assert!(BDEV_BLOCK_OFF + 8 <= 96);
// The u64 block number must be 8-aligned within the message, whose payload starts
// at byte 8.
const _: () = assert!((8 + BDEV_BLOCK_OFF).is_multiple_of(8));

// One block is one page: a driver serves a block by safecopying out of a single
// mapped frame, and MFS's block size is const-asserted equal to this.
const _: () = assert!(BDEV_BLOCK_SIZE == crate::message::USER_PAGE_SIZE as usize);
// A full-size transfer must round-trip through the i32 reply `m_type`, or the
// count would land in the negative, errno-shaped band and read as a failure.
const _: () = assert!(BDEV_MAX_IO <= i32::MAX as usize);

// ---------------------------------------------------------------------------
// CDEV (character device) request numbers — `m_type` values for messages
// addressed to a character-device driver, TTY being the first (slice 5.3).
//
// Like the PM/VFS/FS/BDEV/VM/DS/SEF/SCHED ranges these are *server IPC
// requests*, not kernel calls. `0xB00` keeps the bands in numeric order between
// BDEV (`0xA00`, claimed in slice 5.7) and VM (`0xC00`). With the FS band taking
// `0x900` in slice 5.8, `0x700..0xC00` is now fully allocated — PM, VFS, FS,
// BDEV, CDEV. Numbering is minix.rs-specific — MINIX 3
// carries `CDEV_*` in `include/minix/com.h` with its own values, which minix.rs
// does not inherit because its device protocol is narrower (no `CDEV_REPLY`
// message class; a driver replies to the SENDREC).
//
// The payload carries a **grant id**, not a buffer address: a driver's client
// lives in a different address space, so the bytes move via `SYS_SAFECOPY`. The
// **granter is deliberately not a payload field** — the driver takes it from the
// kernel-stamped `m_source`. A caller-supplied granter endpoint would turn any
// grant-holding driver into a confused deputy, aiming a privileged cross-address-
// space copy wherever its caller pointed; this is the same anti-spoof rule
// `DS_PUBLISH` relies on, and it binds every grant-id-carrying request in the
// CDEV, BDEV, and FS bands.
// ---------------------------------------------------------------------------

/// Base for character-device driver request `m_type` values.
pub const CDEV_RQ_BASE: i32 = 0xB00;

/// Client → character driver: write bytes to a device minor.
///
/// Payload: minor number in [`CDEV_MINOR_OFF`]`..+4` (i32), grant id in
/// [`CDEV_GRANT_OFF`]`..+4` (i32), byte count in [`CDEV_LEN_OFF`]`..+4` (i32), and
/// the offset within the granted range in [`CDEV_OFFSET_OFF`]`..+8` (u64). Bytes
/// `12..16` are **deliberate padding, not a free field**: the u64 has to be
/// 8-aligned relative to the message base, and the payload itself starts at
/// message offset 8 — the reasoning [`CDEV_OFFSET_OFF`] documents. The
/// grant must carry `CPF_READ` and name the driver as its grantee; the driver
/// reads the bytes with `SYS_SAFECOPY(SAFECOPY_FROM, m_source, …)`.
///
/// Reply `m_type` is the **number of bytes written** (`>= 0`; `0` is legal), or a
/// negative errno. This is the client's contract, not a per-driver one: **a
/// driver MAY answer short**, and the client re-sends with `offset` advanced
/// until the request is out. That is POSIX `write()`'s contract, and it is what
/// lets a driver stage through a fixed buffer with no allocator — TTY clamps to
/// [`CDEV_MAX_IO`] for exactly that reason, but a driver with nothing to stage
/// need not clamp at all (the memory driver's `/dev/null`/`/dev/zero`, slice
/// 5.11, never do).
///
/// [`CDEV_READ`] is the same payload with the copy running the other way.
pub const CDEV_WRITE: i32 = CDEV_RQ_BASE;

/// Client → character driver: read bytes from a device minor (slice 5.11).
///
/// Payload: [`CDEV_WRITE`]'s, field for field — minor, grant id, byte count, and
/// the offset within the granted range. The grant must carry `CPF_WRITE` and name
/// the driver as its grantee; the driver fills the bytes with
/// `SYS_SAFECOPY(SAFECOPY_TO, m_source, …)`. There is no granter field and there
/// must never be one — the rule the whole band lives by.
///
/// Reply `m_type` is the **number of bytes read** (`>= 0`), or a negative errno.
/// **`0` is EOF, and a short read is legal.** That is POSIX `read()`'s contract
/// and the one VFS already assumes for `FS_READ`: VFS sends one request and
/// reports the count, with no retry loop. `/dev/null` answers `0` on every read;
/// `/dev/zero` never answers `0` for a positive count.
///
/// **A driver never withholds the reply** (slice 6.5). Its client is VFS, and a
/// VFS left blocked in the `SENDREC` serves nobody else. A driver whose input
/// arrives later — the console — therefore answers at once even with nothing to
/// give, and the answer is **`EAGAIN`: nothing is buffered, and the driver will
/// `NOTIFY` the caller's endpoint once when input arrives.** The caller then asks
/// again with an ordinary `CDEV_READ`; the notification means "ask again", not
/// "this read is ready", so the retry may itself be answered `EAGAIN`. The driver
/// remembers one endpoint to notify, the last to be refused. `0` is still EOF,
/// and such a driver never sends it for a non-zero count; a zero-length read
/// answers `0` whether or not anything is buffered. A driver that can never
/// answer `EAGAIN` (the memory driver) owes nobody a notification.
///
/// No value moved for this: `EAGAIN` was already in `error.rs`, and the band's
/// only clients are in this repository. VFS parks the read instead of relaying
/// the errno, so a `read()` on a console descriptor never returns it.
///
/// This request existed only as a plan note until 5.11 — the 5.3 text said
/// `/dev/null` and `/dev/zero` would be "new minors, not new requests", which is
/// true of null and of *writing* zero and false of *reading* it. TTY has served
/// it since slice 6.5, when the PL011's receive interrupt gave it input.
pub const CDEV_READ: i32 = CDEV_RQ_BASE + 1;

/// Number of character-device requests defined so far. Locks a driver's
/// dispatch coverage the way `NR_DS_REQUESTS` locks the DS server.
pub const NR_CDEV_MSGS: usize = 2;

/// Offset of the device minor number in a CDEV request payload (`CDEV_WRITE`
/// and `CDEV_READ` share it) (i32).
pub const CDEV_MINOR_OFF: usize = 0;
/// Offset of the grant id in a CDEV request payload (`CDEV_WRITE` and
/// `CDEV_READ` share it) (i32).
pub const CDEV_GRANT_OFF: usize = 4;
/// Offset of the requested byte count in a CDEV request payload (`CDEV_WRITE`
/// and `CDEV_READ` share it) (i32).
pub const CDEV_LEN_OFF: usize = 8;
/// Offset of the byte offset within the granted range in a CDEV request payload
/// (`CDEV_WRITE` and `CDEV_READ` share it) (u64, so 8-aligned relative to the
/// message base — the payload itself starts at message offset 8, hence 16
/// rather than 12).
pub const CDEV_OFFSET_OFF: usize = 16;

/// The console minor: TTY's UART, and TTY's only minor — any other is `ENXIO`
/// there.
///
/// **Minors are a per-driver namespace.** This is TTY's 0; a block driver's
/// root is [`BDEV_MINOR_ROOT`] 0; [`CDEV_MINOR_NULL`] and [`CDEV_MINOR_ZERO`]
/// are CDEV minors *of the memory driver*. The driver addressed and the request
/// band, never the minor value, tell minors apart — so nothing asserts
/// `CDEV_MINOR_*` against `BDEV_MINOR_*`, and a numeric collision would be
/// fine.
pub const CDEV_MINOR_CONSOLE: i32 = 0;

/// `/dev/null`, served by the memory driver (slice 5.11). MINIX 3's `NULL_DEV`
/// from `include/minix/dmap.h`: every read answers `0`, every write discards.
pub const CDEV_MINOR_NULL: i32 = 3;

/// `/dev/zero`, served by the memory driver (slice 5.11). MINIX 3's `ZERO_DEV`:
/// a read fills the whole request with zeroes, a write discards.
pub const CDEV_MINOR_ZERO: i32 = 5;

/// `/dev/hvc0`: the virtio console driver's one port, and its only minor — any
/// other is `ENXIO` there (slice 6.6).
///
/// **Not the TTY console's minor, although both are 0.** Minors are a
/// per-driver namespace (see [`CDEV_MINOR_CONSOLE`]): this is `vcon`'s 0, that
/// is TTY's, and the driver a descriptor names — never the minor value — is
/// what tells them apart. It has its own name so that no reader takes one for
/// the other. **Not** emitted in the generated C headers: no C program opens
/// the node.
pub const CDEV_MINOR_HVC0: i32 = 0;

/// The virtio keyboard driver's one device, and its only minor — any other is
/// `ENXIO` there (slice 6.8).
///
/// **Not the TTY console's minor nor the virtio console's, although all three
/// are 0.** Minors are a per-driver namespace (see [`CDEV_MINOR_CONSOLE`]):
/// this is `vinput`'s 0, and the driver a request is sent to — never the minor
/// value — is what tells them apart. A `CDEV_READ` on it answers whole
/// [`crate::input::KeyEvent`] records rather than text, and only to TTY; there
/// is no device node for it. **Not** emitted in the generated C headers: no C
/// program can reach it.
pub const CDEV_MINOR_KBD: i32 = 0;

/// The paths VFS's device-node table answers with these minors (slice 5.11).
///
/// Here rather than in VFS so the battery's probes and VFS's table cannot drift: VFS
/// matches these byte-for-byte ahead of the FS lookup (there is no `/dev` on
/// the image and no device inode — the deliberate simplification D11 names), and
/// the battery opens them by the same constants. **Not** emitted in the generated C
/// headers: a C program spells `"/dev/null"` itself.
pub const DEV_CONSOLE_PATH: &str = "/dev/console";
/// See [`DEV_CONSOLE_PATH`].
pub const DEV_NULL_PATH: &str = "/dev/null";
/// See [`DEV_CONSOLE_PATH`].
pub const DEV_ZERO_PATH: &str = "/dev/zero";
/// The virtio console's port (slice 6.6), minor [`CDEV_MINOR_HVC0`] of the
/// virtio console driver. See [`DEV_CONSOLE_PATH`]; like the others it is not
/// emitted in the generated C headers.
pub const DEV_HVC0_PATH: &str = "/dev/hvc0";

/// The count TTY clamps a `CDEV_WRITE` to before staging it through its fixed
/// buffer — the largest a *staging* driver moves in one request, sized for a
/// buffer in a driver's `main` frame on a one-page stack. Not every driver
/// clamps to it: a driver with nothing to stage may answer the whole request in
/// one round (see [`CDEV_WRITE`]).
pub const CDEV_MAX_IO: usize = 256;

// The CDEV range sits strictly above the BDEV range and strictly below VM's (and
// therefore every other server request range) and the NOTIFY marker.
const _: () = assert!(CDEV_RQ_BASE > BDEV_RQ_BASE + (NR_BDEV_MSGS as i32 - 1));
const _: () = assert!(CDEV_RQ_BASE + (NR_CDEV_MSGS as i32 - 1) < VM_RQ_BASE);
const _: () = assert!(CDEV_RQ_BASE + (NR_CDEV_MSGS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

// The CDEV request payload fields (`CDEV_WRITE` and `CDEV_READ` share it) are
// ordered, non-overlapping, and fit the 96-byte payload. `CDEV_OFFSET_OFF` is
// 8 wide (u64); the rest are 4 (i32).
const _: () = assert!(CDEV_MINOR_OFF + 4 <= CDEV_GRANT_OFF);
const _: () = assert!(CDEV_GRANT_OFF + 4 <= CDEV_LEN_OFF);
const _: () = assert!(CDEV_LEN_OFF + 4 <= CDEV_OFFSET_OFF);
const _: () = assert!(CDEV_OFFSET_OFF + 8 <= 96);
// A short write must be expressible in the i32 reply `m_type`.
const _: () = assert!(CDEV_MAX_IO <= i32::MAX as usize);

// ---------------------------------------------------------------------------
// VM server request numbers — `m_type` values for messages addressed to VM.
//
// These are *server IPC requests*, not kernel calls, so they live in their own
// range distinct from `KERNEL_CALL` (`0x600`). The kernel originates
// `VM_PAGEFAULT` on a faulting process's behalf (slice 3.4); later slices add
// `VM_BRK` / `VM_MMAP` / `VM_MUNMAP`. Numbering is minix.rs-specific (MINIX 3's VM request set
// differs because its frame allocator lives in VM, not the kernel).
// ---------------------------------------------------------------------------

/// Base for VM server request `m_type` values.
pub const VM_RQ_BASE: i32 = 0xC00;

/// Kernel → VM: a process page-faulted. `m_source` identifies the faulting
/// process; the payload carries the fault address (`0..8`, u64) and fault
/// flags (`8..12`, u32). VM resolves it via `SYS_VMCTL(VMCTL_PT_MAP)` +
/// `SYS_VMCTL(VMCTL_CLEAR_PAGEFAULT)`.
pub const VM_PAGEFAULT: i32 = VM_RQ_BASE;

/// EL0 → VM: set the caller's program break to `new_break` (payload `0..8`,
/// u64). VM grows or creates the caller's heap region to `[origin, new_break)`,
/// where origin is the per-process heap origin `VM_EXEC` records; pages fault in
/// lazily on first touch (no eager mapping). The reply carries `m_type = OK` and
/// the resulting break in payload `0..8`, or a negative error in `m_type`.
/// (slice 3.5)
///
/// - **`new_break == 0` is a query**: VM replies `OK` with the current break —
///   the exact break last set, or the heap origin if the process never set one —
///   and changes nothing. (musl's `brk(0)` needs this.)
/// - The reply carries the **exact** break requested, not its page-aligned
///   rounding; the heap region's end stays page-aligned internally.
/// - A refused request changes nothing.
pub const VM_BRK: i32 = VM_RQ_BASE + 1;

/// EL0 → VM: anonymous mmap. The caller requests `len` bytes (payload `0..8`,
/// u64); VM page-aligns the length, picks a free VA from the caller's mmap bump
/// arena, records an `Mmap` region, and replies with the chosen base address in
/// payload `0..8` and `m_type = OK`. Like `mmap(NULL, len, …)`: VM chooses the
/// address. Pages fault in lazily on first touch (no eager mapping). On failure
/// the negative error is in `m_type` (`EINVAL` for a zero or overflowing
/// length, `ENOMEM` when no region slot is free). (slice 3.6)
pub const VM_MMAP: i32 = VM_RQ_BASE + 2;

/// EL0 → VM: unmap a prior mmap. The caller passes the base address (payload
/// `0..8`, u64) and length (payload `8..16`, u64). VM page-aligns the range,
/// drops the matching `Mmap` region, and unmaps each backing page via
/// `SYS_VMCTL(VMCTL_PT_UNMAP)` (a never-faulted page returns a harmless
/// `EINVAL` from the kernel, which VM ignores). The reply carries
/// `m_type = OK`, or `EINVAL` in `m_type` if no `Mmap` region matches the base
/// address. (slice 3.6)
pub const VM_MUNMAP: i32 = VM_RQ_BASE + 3;

/// PM → VM: clone a parent's memory region set into a freshly forked child.
/// The kernel already copied the child's page tables (`SYS_FORK`); this copies
/// VM's own bookkeeping so the child's later brk/mmap/fault lookups see the
/// inherited heap/mmap regions. Payload: parent endpoint (`0..4`, i32), child
/// endpoint (`4..8`, i32). Reply `m_type = OK`, or `EINVAL` in `m_type` if
/// either endpoint maps to an out-of-range proc number. (slice 4.6b)
pub const VM_FORK: i32 = VM_RQ_BASE + 4;

/// PM → VM: a process has exec'd; reset its memory bookkeeping around the new
/// image. Payload: target endpoint ([`VM_EXEC_PROC_OFF`], `0..4`, i32) and the
/// loader's page-aligned image end ([`VM_EXEC_IMAGE_END_OFF`], `8..16`, u64).
/// Reply `m_type = OK`, or `EINVAL` if the endpoint maps to an out-of-range proc
/// number.
///
/// VM drops every region the proc's *previous* image accumulated and records
/// `image_end` as the origin for its heap, with the mmap arena a fixed gap
/// above. Before this request existed VM was never told an exec had happened at
/// all, so an exec'd process kept regions describing an address space the kernel
/// had already torn down — benign only because nothing yet asked VM about a
/// proc that had exec'd twice.
///
/// Sent **after** `SYS_EXEC`, which is the point of no return, so a failure here
/// cannot roll anything back and PM treats it as a diagnostic rather than an
/// error — and, since slice 7.1, **before** PM releases the process the kernel
/// left frozen, so the new image never runs against the old image's regions.
/// Doing the bookkeeping first would mean unwinding it on every failed
/// exec, and the battery's exec denials fire hundreds of those every boot
/// (one refusal alone is sent 256 times).
pub const VM_EXEC: i32 = VM_RQ_BASE + 5;

/// `VM_EXEC` payload: target endpoint (i32).
pub const VM_EXEC_PROC_OFF: usize = 0;

/// `VM_EXEC` payload: the loader's page-aligned image end (u64).
///
/// `4..8` is left as padding so the u64 lands 8-byte aligned, matching
/// [`EXEC_LEN_OFF`] and the BDEV/CDEV offset fields.
pub const VM_EXEC_IMAGE_END_OFF: usize = 8;

// The `VM_EXEC` payload fields are ordered, non-overlapping, and fit the 96-byte
// payload.
const _: () = assert!(VM_EXEC_PROC_OFF + 4 <= VM_EXEC_IMAGE_END_OFF);
const _: () = assert!(VM_EXEC_IMAGE_END_OFF + 8 <= 96);

// ---------------------------------------------------------------------------
// DS (Data Store) server request numbers — `m_type` values for messages
// addressed to the DS server.
//
// DS is a name→endpoint registry: every server publishes its own endpoint at
// init (slice 4.2) so others can look each other up without hard-coding boot
// proc numbers. These are *server IPC requests* like the VM range, so they live
// in their own range, distinct from `KERNEL_CALL` (`0x600`), the VM request
// range (`VM_RQ_BASE = 0xC00`), and the SEF control range (`SEF_RQ_BASE =
// 0xD00`), and stay below the IPC `NOTIFY_MESSAGE` marker (`0x1000`) so neither
// a server's `m_type` dispatcher nor the SEF classifier can ever misroute.
//
// The key (a NUL-padded server name) travels inline in the request payload
// (`0..SYS_GETINFO_NAME_LEN`); no grants / cross-AS copy are needed because the
// kernel copies the whole 96-byte payload on delivery. An endpoint value rides
// in payload `16..20` (i32, native-endian) only on `DS_RETRIEVE` replies;
// `DS_PUBLISH` registers the caller's kernel-stamped `m_source` (a process can
// only publish itself), so no endpoint is sent in a publish request. Numbering
// is minix.rs-specific.
// ---------------------------------------------------------------------------

/// Base for DS server request `m_type` values.
pub const DS_RQ_BASE: i32 = 0xE00;

/// Server → DS: publish the *caller's own* endpoint under the key in payload
/// `0..SYS_GETINFO_NAME_LEN`. DS records the caller's kernel-stamped `m_source`,
/// not a value from the payload, so a process can only publish itself and can
/// never spoof another server's endpoint. Re-publishing the same key updates the
/// stored endpoint. Reply `m_type = OK`, or `EINVAL` (empty key) / `ENOMEM`
/// (registry full).
pub const DS_PUBLISH: i32 = DS_RQ_BASE;

/// Client → DS: look up the endpoint for the key in payload `0..NAME_LEN`.
/// Reply `m_type = OK` with the endpoint in payload `16..20` (i32), or
/// `ESRCH` if the key is not registered.
pub const DS_RETRIEVE: i32 = DS_RQ_BASE + 1;

/// Client → DS: test whether the key in payload `0..NAME_LEN` is registered.
/// Reply `m_type = OK` with a status in payload `16..20` (i32: 1 = present,
/// 0 = absent) — absence is a status, not an error, so a `CHECK` never aborts
/// the caller's SENDREC.
pub const DS_CHECK: i32 = DS_RQ_BASE + 2;

/// Number of DS server requests defined so far. Locks the dispatch-match
/// coverage in the DS server the way `NR_VMCTL_SUBCALLS` locks `do_vmctl`.
pub const NR_DS_REQUESTS: usize = 3;

// The DS range sits strictly above the SEF range (0xD00..0xD01) so a server's
// `m_type` dispatcher and the SEF classifier can never collide, and stays
// below the NOTIFY marker.
const _: () = assert!(DS_RQ_BASE > SEF_RQ_BASE + (NR_SEF_MSGS as i32 - 1));
const _: () = assert!(DS_RQ_BASE + (NR_DS_REQUESTS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

// ---------------------------------------------------------------------------
// SEF (System Event Framework) control message numbers — `m_type` values the
// server runtime (`server-rt`) intercepts before handing traffic to a server.
//
// These live in their own range distinct from `KERNEL_CALL` (`0x600`) and the
// VM request range (`VM_RQ_BASE = 0xC00`), and stay below the IPC
// `NOTIFY_MESSAGE` marker (`0x1000`), so neither a server's `m_type`
// dispatcher nor the SEF classifier can ever misroute. Numbering is
// minix.rs-specific (MINIX 3 carries these inside `lib/libsys/sef.c` request
// types rather than `com.h`).
//
// The RS heartbeat ("ping") deliberately gets NO number here: it is delivered
// as a NOTIFY, so it arrives with `m_type == NOTIFY_MESSAGE` and is keyed on
// `m_source == RS` instead (see `server-rt`'s `classify`). Do not add a
// `SEF_PING` — there is no payload room in a NOTIFY to carry one anyway.
// ---------------------------------------------------------------------------

/// Base for SEF control message `m_type` values.
pub const SEF_RQ_BASE: i32 = 0xD00;

/// RS → server: run the registered fresh-init callback. (Re-init / live-update
/// variants are deferred past Phase 4.)
pub const SEF_INIT: i32 = SEF_RQ_BASE;

/// PM/RS → server: deliver a signal. The signal number is in payload `0..4`
/// (i32, native-endian); `server-rt` dispatches it to the registered signal
/// handler.
pub const SEF_SIGNAL: i32 = SEF_RQ_BASE + 1;

/// Number of SEF control messages defined so far. Locks the classifier's
/// coverage in `server-rt` the way `NR_VMCTL_SUBCALLS` locks `do_vmctl`.
pub const NR_SEF_MSGS: usize = 2;

// The SEF range sits strictly above the VM request range (0xC00..0xC05) so a
// server's `m_type` dispatcher and the SEF classifier can never collide. The
// bound names the band's highest request, so adding one moves it: the generated
// C header's mirror of this guard reads `SEF_RQ_BASE > VM_EXEC`.
const _: () = assert!(SEF_RQ_BASE > VM_RQ_BASE + 5);
const _: () = assert!(SEF_RQ_BASE < crate::ipc_const::NOTIFY_MESSAGE);

// ---------------------------------------------------------------------------
// SCHED (scheduler) server request numbers — `m_type` values for messages
// addressed to the user-space SCHED server (slice 4.3).
//
// `SCHEDULING_NO_QUANTUM` is kernel-originated: when a SCHED-scheduled proc
// exhausts its quantum, the kernel sends it (with `m_source` = the preempted
// proc, so SCHED knows which proc to reschedule), exactly as it originates
// `VM_PAGEFAULT` for a faulter. The other three are PM/RS → SCHED requests
// (claim/release/renice a managed proc). Like the VM/DS ranges these are
// *server IPC requests*, not kernel calls, so they live in their own range
// distinct from `KERNEL_CALL` (`0x600`), VM (`0xC00`), SEF (`0xD00`), and DS
// (`0xE00`), and stay below the IPC `NOTIFY_MESSAGE` marker (`0x1000`) so the
// SEF classifier (which returns `Application` for them) can never misroute.
// Numbering is minix.rs-specific (MINIX 3 carries `SCHEDULING_*` in `com.h`).
// ---------------------------------------------------------------------------

/// Base for SCHED server request `m_type` values.
pub const SCHED_RQ_BASE: i32 = 0xF00;

/// Kernel → SCHED: the proc identified by `m_source` used up its full quantum.
/// SCHED applies its policy and re-admits the proc via `SYS_SCHEDULE`. Carries
/// no payload — `m_source` is the whole request.
pub const SCHEDULING_NO_QUANTUM: i32 = SCHED_RQ_BASE;

/// PM/RS → SCHED: start scheduling a proc. The target endpoint is in payload
/// `0..4` (i32), the initial priority in `4..8` (i32), and the quantum (ms) in
/// `8..12` (i32). SCHED claims the target via `SYS_SCHEDCTL` and assigns the
/// initial priority/quantum via `SYS_SCHEDULE`. (Driven by PM/RS from slice 4.5+.)
pub const SCHEDULING_START: i32 = SCHED_RQ_BASE + 1;

/// PM/RS → SCHED: stop scheduling the target (payload `0..4`, i32). SCHED hands
/// it back to the kernel scheduler via `SYS_SCHEDCTL(SCHEDCTL_FLAG_KERNEL)`.
pub const SCHEDULING_STOP: i32 = SCHED_RQ_BASE + 2;

/// PM/RS → SCHED: change the target's nice value. Target endpoint in payload
/// `0..4` (i32), new priority in `4..8` (i32). SCHED records it and applies it
/// via `SYS_SCHEDULE`.
pub const SCHEDULING_SET_NICE: i32 = SCHED_RQ_BASE + 3;

/// Number of SCHED server requests defined so far. Locks the dispatch-match
/// coverage in the SCHED server the way `NR_DS_REQUESTS` locks the DS server.
pub const NR_SCHED_MSGS: usize = 4;

// The SCHED range sits strictly above the DS range (0xE00..0xE02) and below the
// NOTIFY marker, so neither a server's `m_type` dispatcher nor the SEF
// classifier can ever collide with it.
const _: () = assert!(SCHED_RQ_BASE > DS_RQ_BASE + (NR_DS_REQUESTS as i32 - 1));
const _: () =
    assert!(SCHED_RQ_BASE + (NR_SCHED_MSGS as i32 - 1) < crate::ipc_const::NOTIFY_MESSAGE);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_contiguous_from_base() {
        let calls = [
            SYS_GETINFO,
            SYS_PRIVCTL,
            SYS_FORK,
            SYS_EXEC,
            SYS_EXIT,
            SYS_COPY,
            SYS_SAFECOPY,
            SYS_IRQCTL,
            SYS_VMCTL,
            SYS_SCHEDULE,
            SYS_SETALARM,
            SYS_TIMES,
            SYS_DIAGCTL,
            SYS_SETGRANT,
            SYS_SCHEDCTL,
            SYS_KILL,
            SYS_GETKSIG,
            SYS_ENDKSIG,
            SYS_DEVIO,
        ];
        for (i, call) in calls.iter().enumerate() {
            assert_eq!(*call, KERNEL_CALL + i as i32);
        }
        assert_eq!(calls.len(), NR_KERN_CALLS);
    }

    #[test]
    fn kernel_call_base_matches_minix3() {
        assert_eq!(KERNEL_CALL, 0x600);
    }

    #[test]
    fn sys_exec_payload_offsets_are_ordered_and_disjoint() {
        // Every field the request defines, in declaration order, with its width.
        // The `fields.len()` assertion is the point: slice 5.9 added three,
        // pre-Phase-7 chunk 8 added the four of the argument block, and the next
        // must be a *visible* edit rather than a quiet one — this payload is past
        // the slice-5.6 ABI freeze.
        //
        // `image_end` is the one **reply** field (`EXEC_IMAGE_END_OFF`). It is in
        // the table because the argument block was placed after it on purpose:
        // listing it is what makes a request field moved onto `40..48` a failure.
        let fields = [
            ("target", 0usize, 4usize),
            ("name", 4, EXEC_NAME_LEN),
            ("src", EXEC_SRC_OFF, 4),
            ("granter", EXEC_GRANTER_OFF, 4),
            ("grant", EXEC_GRANT_OFF, 4),
            ("len", EXEC_LEN_OFF, 8),
            ("image_end (reply)", EXEC_IMAGE_END_OFF, 8),
            ("args_addr", EXEC_ARGS_ADDR_OFF, 8),
            ("args_len", EXEC_ARGS_LEN_OFF, 8),
            ("argc", EXEC_ARGC_OFF, 4),
            ("envc", EXEC_ENVC_OFF, 4),
        ];
        assert_eq!(fields.len(), 11, "a SYS_EXEC payload field was added");
        assert_ordered_and_disjoint(&fields);

        // The u64 fields must be 8-aligned *within the message*, whose payload
        // starts at byte 8.
        for off in [EXEC_LEN_OFF, EXEC_ARGS_ADDR_OFF, EXEC_ARGS_LEN_OFF] {
            assert_eq!((8 + off) % 8, 0);
        }
    }

    #[test]
    fn the_sys_exec_argument_block_sits_in_the_bytes_that_were_free() {
        // Pre-Phase-7 chunk 8. The literals are the record: `48..72` was unused
        // by every sender, and PM forwards `PM_EXEC`'s four fields into it.
        assert_eq!(EXEC_ARGS_ADDR_OFF, 48);
        assert_eq!(EXEC_ARGS_LEN_OFF, 56);
        assert_eq!(EXEC_ARGC_OFF, 64);
        assert_eq!(EXEC_ENVC_OFF, 68);
        // At or after the end of the reply's image-end field. `min` rather than
        // `<=`: an all-constant `assert!` trips `assertions_on_constants`.
        let reply_end = EXEC_IMAGE_END_OFF + 8;
        assert_eq!(reply_end.min(EXEC_ARGS_ADDR_OFF), reply_end);
        let end = EXEC_ENVC_OFF + 4;
        assert_eq!(end, 72);
        assert_eq!(end.min(96), end);
        // The same four fields, the same widths, as the `PM_EXEC` they are
        // forwarded from — only the base differs.
        for (pm, sys) in [
            (PM_EXEC_ARGS_ADDR_OFF, EXEC_ARGS_ADDR_OFF),
            (PM_EXEC_ARGS_LEN_OFF, EXEC_ARGS_LEN_OFF),
            (PM_EXEC_ARGC_OFF, EXEC_ARGC_OFF),
            (PM_EXEC_ENVC_OFF, EXEC_ENVC_OFF),
        ] {
            assert_eq!(pm - PM_EXEC_ARGS_ADDR_OFF, sys - EXEC_ARGS_ADDR_OFF);
        }
    }

    #[test]
    fn the_exec_source_selector_reserves_zero() {
        // A zeroed payload must not name a form. Same convention as
        // `SAFECOPY_FROM`/`SAFECOPY_TO`, `VMCTL_*` and `PRIVCTL_*`, and the reason
        // `do_exec` validates the selector before it looks at anything else.
        assert_eq!(EXEC_SRC_NAME, 1);
        assert_eq!(EXEC_SRC_GRANT, 2);
        assert_ne!(EXEC_SRC_NAME, EXEC_SRC_GRANT);
        for sel in [EXEC_SRC_NAME, EXEC_SRC_GRANT] {
            assert_ne!(sel, 0);
        }
    }

    #[test]
    fn get_whoami_is_frozen_at_twelve() {
        // NOT a MINIX 3 value, despite what this test used to claim (and be
        // named): modern MINIX 3 numbers `GET_WHOAMI` 19, in `include/minix/com.h`.
        // 12 is minix.rs's own, and it is frozen past slice 5.6 — `server-rt`'s
        // `sef_startup`, every server's `sef ready` marker, and the musl fork's
        // generated `minixrs/callnr.h` all depend on it.
        assert_eq!(GET_WHOAMI, 12);
    }

    #[test]
    fn the_retired_getinfo_selector_stays_64_and_stays_unused() {
        // 64 was `GET_RAMDISK` until pre-Phase-7 chunk 9. The number is pinned
        // so that "retired" keeps meaning 64 — move this constant and every
        // `!= RETIRED_GETINFO_SELECTOR` guard would be guarding another number
        // while a new selector took the old one.
        assert_eq!(RETIRED_GETINFO_SELECTOR, 64);
        // Clear of the `0..=31` block reserved for selectors that mirror a
        // MINIX 3 number, so no import lands on it; `GET_WHOAMI` is inside it.
        assert_eq!(RETIRED_GETINFO_SELECTOR.min(32), 32);
        assert_eq!(GET_WHOAMI.min(31), GET_WHOAMI);
        assert_ne!(GET_WHOAMI, RETIRED_GETINFO_SELECTOR);
        // No live selector is the retired one. A collision would answer a
        // binary built against the old ABI with another reply's shape where it
        // expects a VA and a length.
        for (name, nr) in [
            ("GET_WHOAMI", GET_WHOAMI),
            ("GET_VIRTIO_MMIO", GET_VIRTIO_MMIO),
            ("GET_DMA", GET_DMA),
            ("GET_FRAMEBUFFER", GET_FRAMEBUFFER),
            ("GET_SCANOUT", GET_SCANOUT),
        ] {
            assert_ne!(nr, RETIRED_GETINFO_SELECTOR, "{name} reuses the retired 64");
        }
        // The live minix.rs-specific selectors start directly above it.
        assert_eq!(GET_VIRTIO_MMIO, RETIRED_GETINFO_SELECTOR + 1);
    }

    #[test]
    fn virtio_getinfo_selectors_are_distinct_and_laid_out() {
        assert_eq!(GET_VIRTIO_MMIO, 65);
        assert_eq!(GET_DMA, 66);
        assert_ne!(GET_VIRTIO_MMIO, RETIRED_GETINFO_SELECTOR);
        assert_ne!(GET_DMA, GET_VIRTIO_MMIO);
        assert_ne!(GET_DMA, RETIRED_GETINFO_SELECTOR);
        assert_ne!(GET_VIRTIO_MMIO, GET_WHOAMI);
        assert_ne!(GET_DMA, GET_WHOAMI);
        assert_eq!(GET_VIRTIO_MMIO.min(32), 32);
        assert_eq!(GET_DMA.min(32), 32);
        assert_eq!(
            [
                GETINFO_VIRTIO_VA_OFF,
                GETINFO_VIRTIO_INTID_OFF,
                GETINFO_VIRTIO_SLOT_OFF,
                GETINFO_VIRTIO_ACCESS_OFF,
            ],
            [0, 8, 12, 16]
        );
        // The reply field by field: (name, offset, width in bytes). Slice 6.10
        // grew it by `access`; a fifth field must be a visible edit.
        let fields = [
            ("va", GETINFO_VIRTIO_VA_OFF, 8usize),
            ("intid", GETINFO_VIRTIO_INTID_OFF, 4),
            ("slot", GETINFO_VIRTIO_SLOT_OFF, 4),
            ("access", GETINFO_VIRTIO_ACCESS_OFF, 4),
        ];
        assert_eq!(fields.len(), 4, "a GET_VIRTIO_MMIO reply field was added");
        assert_ordered_and_disjoint(&fields);
        assert_eq!((8 + GETINFO_VIRTIO_ACCESS_OFF) % 4, 0);
        assert_eq!(
            [GETINFO_DMA_VA_OFF, GETINFO_DMA_PA_OFF, GETINFO_DMA_LEN_OFF],
            [0, 8, 16]
        );
        assert_eq!((8 + GETINFO_VIRTIO_VA_OFF) % 8, 0);
        assert_eq!((8 + GETINFO_DMA_LEN_OFF) % 8, 0);
    }

    #[test]
    fn every_getinfo_selector_is_pairwise_distinct() {
        // All five share one kernel call and one `match`, so any collision
        // routes one driver's question into another's answer. Swept pairwise so
        // the next selector is one row here rather than `n` new `assert_ne!`s.
        // The retired 64 (`GET_RAMDISK` until pre-Phase-7 chunk 9) keeps its
        // row: the table had six rows with it live and has six with it retired,
        // so a new selector cannot take the number without failing here.
        let selectors = [
            ("GET_WHOAMI", GET_WHOAMI),
            ("the retired 64", RETIRED_GETINFO_SELECTOR),
            ("GET_VIRTIO_MMIO", GET_VIRTIO_MMIO),
            ("GET_DMA", GET_DMA),
            ("GET_FRAMEBUFFER", GET_FRAMEBUFFER),
            ("GET_SCANOUT", GET_SCANOUT),
        ];
        for (i, &(a, a_nr)) in selectors.iter().enumerate() {
            for &(b, b_nr) in &selectors[i + 1..] {
                assert_ne!(a_nr, b_nr, "{a} collides with {b}");
            }
            // Only `GET_WHOAMI` sits in the `0..=31` MINIX-mirrored block.
            assert_eq!(a_nr > 31, a != "GET_WHOAMI", "{a} is in the wrong block");
        }
    }

    #[test]
    fn framebuffer_getinfo_selector_is_distinct_and_laid_out() {
        assert_eq!(GET_FRAMEBUFFER, 67);
        assert_ne!(GET_FRAMEBUFFER, GET_DMA);
        assert_ne!(GET_FRAMEBUFFER, GET_VIRTIO_MMIO);
        assert_ne!(GET_FRAMEBUFFER, RETIRED_GETINFO_SELECTOR);
        assert_ne!(GET_FRAMEBUFFER, GET_WHOAMI);
        assert_eq!(GET_FRAMEBUFFER.min(32), 32);

        // F4's table, field by field: (name, offset, width in bytes).
        let fields = [
            ("va", GETINFO_FB_VA_OFF, 8_usize),
            ("width", GETINFO_FB_WIDTH_OFF, 4),
            ("height", GETINFO_FB_HEIGHT_OFF, 4),
            ("pitch", GETINFO_FB_PITCH_OFF, 4),
            ("red shift", GETINFO_FB_RED_SHIFT_OFF, 1),
            ("green shift", GETINFO_FB_GREEN_SHIFT_OFF, 1),
            ("blue shift", GETINFO_FB_BLUE_SHIFT_OFF, 1),
            ("bpp", GETINFO_FB_BPP_OFF, 1),
            // Slice 6.10 (G5): which source the framebuffer is.
            ("source", GETINFO_FB_SOURCE_OFF, 1),
        ];
        assert_eq!(
            fields.map(|(_, off, _)| off),
            [0, 8, 12, 16, 20, 21, 22, 23, 24]
        );
        let mut next = 0;
        for (name, off, width) in fields {
            // Ordered and disjoint — and, as F4 draws it, with no padding.
            assert_eq!(
                off, next,
                "{name} does not start where the last field ended"
            );
            // Naturally aligned within the message, whose payload starts at
            // byte 8.
            assert_eq!((8 + off) % width, 0, "{name} is misaligned");
            next = off.checked_add(width).expect("offset overflows");
        }
        assert_eq!(next, 25);
        assert!(next <= 96, "the reply runs past the payload");
    }

    #[test]
    fn scanout_getinfo_selector_is_distinct_and_laid_out() {
        assert_eq!(GET_SCANOUT, 68);
        assert_ne!(GET_SCANOUT, GET_FRAMEBUFFER);
        assert_ne!(GET_SCANOUT, GET_DMA);
        assert_ne!(GET_SCANOUT, GET_VIRTIO_MMIO);
        assert_ne!(GET_SCANOUT, RETIRED_GETINFO_SELECTOR);
        assert_ne!(GET_SCANOUT, GET_WHOAMI);
        assert_eq!(GET_SCANOUT.min(32), 32);

        // G5's reply, field by field: (name, offset, width in bytes).
        let fields = [
            ("pa", GETINFO_SCANOUT_PA_OFF, 8_usize),
            ("width", GETINFO_SCANOUT_WIDTH_OFF, 4),
            ("height", GETINFO_SCANOUT_HEIGHT_OFF, 4),
            ("pitch", GETINFO_SCANOUT_PITCH_OFF, 4),
            ("red shift", GETINFO_SCANOUT_RED_SHIFT_OFF, 1),
            ("green shift", GETINFO_SCANOUT_GREEN_SHIFT_OFF, 1),
            ("blue shift", GETINFO_SCANOUT_BLUE_SHIFT_OFF, 1),
            ("bpp", GETINFO_SCANOUT_BPP_OFF, 1),
        ];
        assert_eq!(
            fields.map(|(_, off, _)| off),
            [0, 8, 12, 16, 20, 21, 22, 23]
        );
        let mut next = 0;
        for (name, off, width) in fields {
            assert_eq!(
                off, next,
                "{name} does not start where the last field ended"
            );
            assert_eq!((8 + off) % width, 0, "{name} is misaligned");
            next = off.checked_add(width).expect("offset overflows");
        }
        assert_eq!(next, 24);
        assert!(next <= 96, "the reply runs past the payload");
    }

    #[test]
    fn vmctl_subcalls_are_contiguous_from_one() {
        // Subcall 0 is reserved as "invalid" (a zeroed payload). The six
        // real subcalls are 1..=6 and distinct; `NR_VMCTL_SUBCALLS` locks
        // the dispatch coverage in `system::do_vmctl`.
        let subcalls = [
            VMCTL_PT_MAP,
            VMCTL_PT_UNMAP,
            VMCTL_CLEAR_PAGEFAULT,
            VMCTL_GET_PAGEFAULT,
            VMCTL_VMINHIBIT_SET,
            VMCTL_VMINHIBIT_CLEAR,
        ];
        for (i, sc) in subcalls.iter().enumerate() {
            assert_eq!(*sc, 1 + i as i32);
        }
        assert_eq!(subcalls.len(), NR_VMCTL_SUBCALLS);
    }

    #[test]
    fn diagctl_subcodes_are_contiguous_from_one() {
        // Subcode 0 is reserved as "invalid" (a zeroed payload), matching the
        // VMCTL/PRIVCTL convention. Only DIAG is implemented in Phase 5; the
        // rest are reserved so a later minix.rs code cannot reuse their wire
        // values and diverge from MINIX 3's numbering.
        let codes = [
            DIAGCTL_CODE_DIAG,
            DIAGCTL_CODE_STACKTRACE,
            DIAGCTL_CODE_REGISTER,
            DIAGCTL_CODE_UNREGISTER,
        ];
        for (i, code) in codes.iter().enumerate() {
            assert_eq!(*code, 1 + i as i32);
        }
    }

    #[test]
    fn diag_text_fills_the_rest_of_the_payload() {
        let payload_len = crate::message::Message {
            m_source: 0,
            m_type: 0,
            payload: [0; 96],
        }
        .payload
        .len();
        assert_eq!(DIAG_TEXT_OFF + DIAG_TEXT_MAX, payload_len);
        // The text starts 8-aligned relative to the message base (payload is
        // at offset 8), so a future typed accessor can overlay u64 fields.
        assert_eq!((8 + DIAG_TEXT_OFF) % 8, 0);
        assert_eq!(DIAG_TEXT_MAX, 88);
    }

    #[test]
    fn vm_pagefault_distinct_from_kernel_calls_and_notify() {
        // VM requests must not collide with the KERNEL_CALL range, the IPC
        // NOTIFY_MESSAGE marker, or any SYS_* number — a server dispatcher
        // keys on m_type and a collision would misroute.
        assert_eq!(VM_PAGEFAULT, VM_RQ_BASE);
        assert!(VM_PAGEFAULT > KERNEL_CALL + NR_KERN_CALLS as i32);
        assert_ne!(VM_PAGEFAULT, crate::ipc_const::NOTIFY_MESSAGE);
    }

    #[test]
    fn vm_brk_follows_pagefault_in_request_range() {
        // VM_BRK is the second VM server request, contiguous after VM_PAGEFAULT.
        // It must stay distinct from the page-fault request, the KERNEL_CALL
        // range, and the NOTIFY marker so VM's m_type dispatcher can't misroute.
        assert_eq!(VM_BRK, VM_RQ_BASE + 1);
        assert_ne!(VM_BRK, VM_PAGEFAULT);
        assert!(VM_BRK > KERNEL_CALL + NR_KERN_CALLS as i32);
        assert_ne!(VM_BRK, crate::ipc_const::NOTIFY_MESSAGE);
    }

    #[test]
    fn vm_mmap_follows_brk_in_request_range() {
        // VM_MMAP is the third VM server request, contiguous after VM_BRK.
        assert_eq!(VM_MMAP, VM_RQ_BASE + 2);
        assert_ne!(VM_MMAP, VM_PAGEFAULT);
        assert_ne!(VM_MMAP, VM_BRK);
        assert!(VM_MMAP > KERNEL_CALL + NR_KERN_CALLS as i32);
        assert_ne!(VM_MMAP, crate::ipc_const::NOTIFY_MESSAGE);
    }

    #[test]
    fn vm_munmap_follows_mmap_in_request_range() {
        // VM_MUNMAP is the fourth VM server request, contiguous after VM_MMAP.
        // Each VM request must stay distinct from the others, the KERNEL_CALL
        // range, and the NOTIFY marker so VM's m_type dispatcher can't misroute.
        assert_eq!(VM_MUNMAP, VM_RQ_BASE + 3);
        assert_ne!(VM_MUNMAP, VM_MMAP);
        assert_ne!(VM_MUNMAP, VM_BRK);
        assert_ne!(VM_MUNMAP, VM_PAGEFAULT);
        assert!(VM_MUNMAP > KERNEL_CALL + NR_KERN_CALLS as i32);
        assert_ne!(VM_MUNMAP, crate::ipc_const::NOTIFY_MESSAGE);
    }

    #[test]
    fn vm_fork_follows_munmap_in_request_range() {
        // VM_FORK is the fifth VM server request, contiguous after VM_MUNMAP.
        assert_eq!(VM_FORK, VM_RQ_BASE + 4);
        assert_ne!(VM_FORK, VM_MUNMAP);
        assert_ne!(VM_FORK, VM_MMAP);
        assert_ne!(VM_FORK, VM_BRK);
        assert_ne!(VM_FORK, VM_PAGEFAULT);
        assert!(VM_FORK > KERNEL_CALL + NR_KERN_CALLS as i32);
        // (The VM_FORK < SEF_RQ_BASE ordering is locked by a module-level
        // const-assert, so it needs no runtime assertion here.)
        assert_ne!(VM_FORK, crate::ipc_const::NOTIFY_MESSAGE);
    }

    #[test]
    fn vm_exec_is_the_sixth_vm_request() {
        assert_eq!(VM_EXEC, VM_RQ_BASE + 5);
        assert_ne!(VM_EXEC, VM_FORK);
        assert_ne!(VM_EXEC, VM_MUNMAP);
        assert_ne!(VM_EXEC, VM_MMAP);
        assert_ne!(VM_EXEC, VM_BRK);
        assert_ne!(VM_EXEC, VM_PAGEFAULT);
        assert!(VM_EXEC > KERNEL_CALL + NR_KERN_CALLS as i32);
        assert_ne!(VM_EXEC, crate::ipc_const::NOTIFY_MESSAGE);
    }

    #[test]
    fn the_vm_exec_payload_fields_do_not_overlap() {
        // proc endpoint is 4 wide (i32); image_end is 8 (u64) and 8-byte
        // aligned, so 4..8 is padding — the same shape EXEC_LEN_OFF uses.
        assert_eq!(VM_EXEC_PROC_OFF, 0);
        assert_eq!(VM_EXEC_IMAGE_END_OFF, 8);
        // `min` rather than `<=`: an all-constant `assert!` trips clippy's
        // `assertions_on_constants`, which CI runs as `-D warnings`.
        let proc_end = VM_EXEC_PROC_OFF + 4;
        assert_eq!(proc_end.min(VM_EXEC_IMAGE_END_OFF), proc_end);
        let payload_end = VM_EXEC_IMAGE_END_OFF + 8;
        assert_eq!(payload_end.min(96), payload_end);
        assert_eq!(VM_EXEC_IMAGE_END_OFF % 8, 0);
    }

    #[test]
    fn exec_image_end_is_reply_only_and_aliases_no_request_field() {
        // The request's fields are `0..40` (through EXEC_LEN_OFF) and, since
        // pre-Phase-7 chunk 8, the argument block's from EXEC_ARGS_ADDR_OFF (48).
        // A reply-only field in the gap between them cannot alias anything a
        // caller wrote, so a handler that reads a request field after composing
        // the reply reads its own value.
        assert_eq!(EXEC_IMAGE_END_OFF, 40);
        // `min` rather than `<=`: an all-constant `assert!` trips clippy's
        // `assertions_on_constants`, which CI runs as `-D warnings`.
        let request_end = EXEC_LEN_OFF + 8;
        assert_eq!(request_end.min(EXEC_IMAGE_END_OFF), request_end);
        let reply_end = EXEC_IMAGE_END_OFF + 8;
        assert_eq!(reply_end.min(EXEC_ARGS_ADDR_OFF), reply_end);
        assert_eq!(reply_end.min(96), reply_end);
        assert_eq!(EXEC_IMAGE_END_OFF % 8, 0);
    }

    #[test]
    fn ds_requests_contiguous_from_base() {
        // DS requests are contiguous from DS_RQ_BASE; NR_DS_REQUESTS locks the
        // DS server's dispatch coverage.
        let reqs = [DS_PUBLISH, DS_RETRIEVE, DS_CHECK];
        for (i, r) in reqs.iter().enumerate() {
            assert_eq!(*r, DS_RQ_BASE + i as i32);
        }
        assert_eq!(reqs.len(), NR_DS_REQUESTS);
    }

    #[test]
    fn ds_requests_distinct_from_other_ranges() {
        // Each DS request must stay distinct from the VM request range, the SEF
        // control range, and the KERNEL_CALL range, and below NOTIFY_MESSAGE —
        // so a server's m_type dispatcher and the SEF classifier never collide.
        for r in [DS_PUBLISH, DS_RETRIEVE, DS_CHECK] {
            for vm in [VM_PAGEFAULT, VM_BRK, VM_MMAP, VM_MUNMAP, VM_FORK] {
                assert_ne!(r, vm);
            }
            for vfs in [
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
            ] {
                assert_ne!(r, vfs);
            }
            assert_ne!(r, FS_READSUPER);
            assert_ne!(r, FS_LOOKUP);
            assert_ne!(r, FS_READ);
            assert_ne!(r, FS_WRITE);
            assert_ne!(r, FS_CREATE);
            assert_ne!(r, FS_TRUNC);
            assert_ne!(r, BDEV_READ);
            assert_ne!(r, BDEV_WRITE);
            assert_ne!(r, CDEV_WRITE);
            assert_ne!(r, CDEV_READ);
            assert_ne!(r, SEF_INIT);
            assert_ne!(r, SEF_SIGNAL);
            assert!(r > SEF_RQ_BASE + (NR_SEF_MSGS as i32 - 1));
            assert!(r > KERNEL_CALL + NR_KERN_CALLS as i32);
            assert_ne!(r, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(r < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn sef_msgs_contiguous_from_base() {
        // SEF control messages are contiguous from SEF_RQ_BASE; NR_SEF_MSGS
        // locks `server-rt`'s classifier coverage.
        let msgs = [SEF_INIT, SEF_SIGNAL];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, SEF_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_SEF_MSGS);
    }

    #[test]
    fn sched_msgs_contiguous_from_base() {
        // SCHED requests are contiguous from SCHED_RQ_BASE; NR_SCHED_MSGS locks
        // the SCHED server's dispatch coverage.
        let msgs = [
            SCHEDULING_NO_QUANTUM,
            SCHEDULING_START,
            SCHEDULING_STOP,
            SCHEDULING_SET_NICE,
        ];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, SCHED_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_SCHED_MSGS);
    }

    #[test]
    fn sched_msgs_distinct_from_other_ranges() {
        // Each SCHED request must stay distinct from the VM/DS/SEF request
        // ranges and the KERNEL_CALL range, and below NOTIFY_MESSAGE — so a
        // server's m_type dispatcher and the SEF classifier never collide.
        for m in [
            SCHEDULING_NO_QUANTUM,
            SCHEDULING_START,
            SCHEDULING_STOP,
            SCHEDULING_SET_NICE,
        ] {
            for other in [
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
                FS_READSUPER,
                FS_LOOKUP,
                FS_READ,
                FS_WRITE,
                FS_CREATE,
                FS_TRUNC,
                BDEV_READ,
                BDEV_WRITE,
                CDEV_WRITE,
                CDEV_READ,
                VM_PAGEFAULT,
                VM_BRK,
                VM_MMAP,
                VM_MUNMAP,
                VM_FORK,
                DS_PUBLISH,
                DS_RETRIEVE,
                DS_CHECK,
                SEF_INIT,
                SEF_SIGNAL,
            ] {
                assert_ne!(m, other);
            }
            assert!(m > DS_RQ_BASE + (NR_DS_REQUESTS as i32 - 1));
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn endksig_is_last_kernel_call() {
        // The slice-4.5 signal trio extends the Phase-4 call set; the count
        // must cover it.
        assert_eq!(SYS_KILL, KERNEL_CALL + 15);
        assert_eq!(SYS_GETKSIG, KERNEL_CALL + 16);
        assert_eq!(SYS_ENDKSIG, KERNEL_CALL + 17);
        // Slice 6.10 grew the set by one, after the trio; the count follows.
        assert_eq!(SYS_DEVIO, KERNEL_CALL + 18);
        assert_eq!(NR_KERN_CALLS, 19);
    }

    #[test]
    fn devio_payload_is_laid_out_and_ops_are_fixed() {
        // G3's table, field by field: (name, offset, width in bytes).
        let fields = [
            ("op", DEVIO_OP_OFF, 4usize),
            ("width", DEVIO_WIDTH_OFF, 4),
            ("offset", DEVIO_OFFSET_OFF, 4),
            ("value", DEVIO_VALUE_OFF, 4),
        ];
        assert_eq!(fields.len(), 4, "a SYS_DEVIO request field was added");
        assert_ordered_and_disjoint(&fields);
        assert_eq!(
            [
                DEVIO_OP_OFF,
                DEVIO_WIDTH_OFF,
                DEVIO_OFFSET_OFF,
                DEVIO_VALUE_OFF
            ],
            [0, 4, 8, 12]
        );
        assert_eq!(DEVIO_REPLY_VALUE_OFF, 0);
        assert_ordered_and_disjoint(&[("reply value", DEVIO_REPLY_VALUE_OFF, 4)]);
        for off in [
            DEVIO_OP_OFF,
            DEVIO_WIDTH_OFF,
            DEVIO_OFFSET_OFF,
            DEVIO_VALUE_OFF,
            DEVIO_REPLY_VALUE_OFF,
        ] {
            assert_eq!((8 + off) % 4, 0, "offset {off} is not u32-aligned");
        }
        assert_eq!(DEVIO_READ, 0);
        assert_eq!(DEVIO_WRITE, 1);
    }

    #[test]
    fn safecopy_directions_are_contiguous_from_one() {
        // Selector 0 is reserved as "invalid" (a zeroed payload), the VMCTL
        // convention — `do_safecopy` must reject it rather than defaulting to
        // a direction.
        assert_eq!(SAFECOPY_FROM, 1);
        assert_eq!(SAFECOPY_TO, 2);
        assert_ne!(SAFECOPY_FROM, SAFECOPY_TO);
    }

    #[test]
    fn privctl_set_user_is_nonzero() {
        // Subcode 0 is reserved as "invalid" (a zeroed payload), the VMCTL
        // convention.
        assert_eq!(PRIVCTL_SET_USER, 1);
    }

    #[test]
    fn pm_msgs_contiguous_from_base() {
        // PM requests are contiguous from PM_RQ_BASE; NR_PM_MSGS locks the PM
        // server's dispatch coverage.
        let msgs = [
            PM_GETPID,
            PM_FORK,
            PM_EXIT,
            PM_WAIT,
            PM_EXEC,
            PM_GRANT_TEST,
            PM_KILL,
        ];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, PM_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_PM_MSGS);
        // The whole PM range stays below VFS's (and therefore every other
        // server request range and the NOTIFY marker).
        assert!(PM_RQ_BASE + (NR_PM_MSGS as i32 - 1) < VFS_RQ_BASE);
    }

    #[test]
    fn pm_msgs_distinct_from_other_ranges() {
        // Each PM request must stay distinct from the VM/DS/SEF/SCHED request
        // ranges and the KERNEL_CALL range, and below NOTIFY_MESSAGE — so a
        // server's m_type dispatcher and the SEF classifier never collide.
        for m in [
            PM_GETPID,
            PM_FORK,
            PM_EXIT,
            PM_WAIT,
            PM_EXEC,
            PM_GRANT_TEST,
            PM_KILL,
        ] {
            for other in [
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
                FS_READSUPER,
                FS_LOOKUP,
                FS_READ,
                FS_WRITE,
                FS_CREATE,
                FS_TRUNC,
                BDEV_READ,
                BDEV_WRITE,
                CDEV_WRITE,
                CDEV_READ,
                VM_PAGEFAULT,
                VM_BRK,
                VM_MMAP,
                VM_MUNMAP,
                VM_FORK,
                DS_PUBLISH,
                DS_RETRIEVE,
                DS_CHECK,
                SEF_INIT,
                SEF_SIGNAL,
                SCHEDULING_NO_QUANTUM,
                SCHEDULING_START,
                SCHEDULING_STOP,
                SCHEDULING_SET_NICE,
            ] {
                assert_ne!(m, other);
            }
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32 - 1);
            assert!(m < VFS_RQ_BASE);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn vfs_msgs_contiguous_from_base() {
        // VFS requests are contiguous from VFS_RQ_BASE; NR_VFS_MSGS locks the
        // VFS server's dispatch coverage.
        let msgs = [
            VFS_WRITE,
            VFS_OPEN,
            VFS_READ,
            VFS_CLOSE,
            VFS_EXEC_STAGE,
            VFS_LSEEK,
            VFS_PM_EXIT,
            VFS_DUP,
            VFS_FCNTL,
            VFS_PM_FORK,
            VFS_PM_EXEC,
        ];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, VFS_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_VFS_MSGS);
        assert_eq!(VFS_RQ_BASE, 0x800);
    }

    #[test]
    fn vfs_lseek_and_pm_exit_are_the_two_new_requests() {
        // Pre-Phase-6 chunk 5's two, which took the band from 5 to 7. The count
        // has moved on since and is pinned by the test below.
        assert_eq!(VFS_LSEEK, 0x805);
        assert_eq!(VFS_PM_EXIT, 0x806);
        // lseek: request fd/whence/offset, reply position at byte 0.
        assert_eq!(VFS_WHENCE_OFF, 4);
        assert_eq!(VFS_OFFSET_OFF, 8);
        assert_eq!(VFS_POS_OFF, 0);
        assert_eq!(VFS_PM_EXIT_PROC_OFF, 0);
    }

    #[test]
    fn vfs_dup_fcntl_pm_fork_and_pm_exec_are_the_four_new_requests() {
        // Slice 7.1, the deliberate additive ABI change: four numbers in the
        // next free slots, and nothing that existed moved.
        assert_eq!(VFS_DUP, 0x807);
        assert_eq!(VFS_FCNTL, 0x808);
        assert_eq!(VFS_PM_FORK, 0x809);
        assert_eq!(VFS_PM_EXEC, 0x80A);
        assert_eq!(NR_VFS_MSGS, 11);
        for (name, got, want) in [
            ("VFS_WRITE", VFS_WRITE, 0x800),
            ("VFS_OPEN", VFS_OPEN, 0x801),
            ("VFS_READ", VFS_READ, 0x802),
            ("VFS_CLOSE", VFS_CLOSE, 0x803),
            ("VFS_EXEC_STAGE", VFS_EXEC_STAGE, 0x804),
            ("VFS_LSEEK", VFS_LSEEK, 0x805),
            ("VFS_PM_EXIT", VFS_PM_EXIT, 0x806),
        ] {
            assert_eq!(got, want, "{name} moved");
        }
        // Nor did any offset that existed: the new requests reuse `VFS_FD_OFF`
        // for their descriptor and add fields beside it.
        for (name, got, want) in [
            ("VFS_FD_OFF", VFS_FD_OFF, 0),
            ("VFS_LEN_OFF", VFS_LEN_OFF, 4),
            ("VFS_BUF_OFF", VFS_BUF_OFF, 8),
            ("VFS_PATH_OFF", VFS_PATH_OFF, 0),
            ("VFS_PATH_LEN_OFF", VFS_PATH_LEN_OFF, 8),
            ("VFS_FLAGS_OFF", VFS_FLAGS_OFF, 12),
            ("VFS_WHENCE_OFF", VFS_WHENCE_OFF, 4),
            ("VFS_OFFSET_OFF", VFS_OFFSET_OFF, 8),
            ("VFS_POS_OFF", VFS_POS_OFF, 0),
            ("VFS_PM_EXIT_PROC_OFF", VFS_PM_EXIT_PROC_OFF, 0),
            ("VFS_EXEC_PATH_OFF", VFS_EXEC_PATH_OFF, 0),
            ("VFS_EXEC_GRANT_OFF", VFS_EXEC_GRANT_OFF, 0),
        ] {
            assert_eq!(got, want, "{name} moved");
        }
    }

    #[test]
    fn vfs_dup_payload_offsets_are_ordered_and_disjoint() {
        // One request for `dup2` and `dup3`: the descriptor, the target (always
        // a descriptor number) and the flags. C in the musl fork builds
        // it by hand, so the length assertion makes a fourth field a visible
        // edit.
        let fields = [
            ("fd", VFS_FD_OFF, 4usize),
            ("newfd", VFS_DUP_NEWFD_OFF, 4),
            ("flags", VFS_DUP_FLAGS_OFF, 4),
        ];
        assert_eq!(fields.len(), 3, "a VFS_DUP payload field was added");
        assert_eq!(VFS_FD_OFF, 0, "the first field must start the payload");
        assert_ordered_and_disjoint(&fields);
        // The literals, so a moved field fails here by name.
        assert_eq!(VFS_DUP_NEWFD_OFF, 4);
        assert_eq!(VFS_DUP_FLAGS_OFF, 8);
        for (_, off, _) in fields {
            assert_eq!((8 + off) % 4, 0, "offset {off} is not i32-aligned");
        }
    }

    #[test]
    fn vfs_fcntl_payload_offsets_are_ordered_and_disjoint() {
        let fields = [
            ("fd", VFS_FD_OFF, 4usize),
            ("cmd", VFS_FCNTL_CMD_OFF, 4),
            ("arg", VFS_FCNTL_ARG_OFF, 8),
        ];
        assert_eq!(fields.len(), 3, "a VFS_FCNTL payload field was added");
        assert_eq!(VFS_FD_OFF, 0, "the first field must start the payload");
        assert_ordered_and_disjoint(&fields);
        assert_eq!(VFS_FCNTL_CMD_OFF, 4);
        assert_eq!(VFS_FCNTL_ARG_OFF, 8);
        assert_eq!((8 + VFS_FCNTL_CMD_OFF) % 4, 0);
        // The u64 argument must be 8-aligned *within the message*, whose
        // payload starts at byte 8.
        assert_eq!((8 + VFS_FCNTL_ARG_OFF) % 8, 0);
    }

    #[test]
    fn vfs_pm_fork_and_pm_exec_payload_offsets_are_ordered_and_disjoint() {
        // PM's two notifications. Endpoints, as `VFS_PM_EXIT` carries one, and
        // no C builds either: PM is Rust.
        let fork = [
            ("parent", VFS_PM_FORK_PARENT_OFF, 4usize),
            ("child", VFS_PM_FORK_CHILD_OFF, 4),
        ];
        let exec = [("proc", VFS_PM_EXEC_PROC_OFF, 4usize)];
        assert_eq!(fork.len(), 2, "a VFS_PM_FORK payload field was added");
        assert_eq!(exec.len(), 1, "a VFS_PM_EXEC payload field was added");
        assert_ordered_and_disjoint(&fork);
        assert_ordered_and_disjoint(&exec);
        assert_eq!(VFS_PM_FORK_PARENT_OFF, 0);
        assert_eq!(VFS_PM_FORK_CHILD_OFF, 4);
        assert_eq!(VFS_PM_EXEC_PROC_OFF, 0);
        // The exec notification names its process where the exit one does.
        assert_eq!(VFS_PM_EXEC_PROC_OFF, VFS_PM_EXIT_PROC_OFF);
        for off in [
            VFS_PM_FORK_PARENT_OFF,
            VFS_PM_FORK_CHILD_OFF,
            VFS_PM_EXEC_PROC_OFF,
        ] {
            assert_eq!((8 + off) % 4, 0, "offset {off} is not i32-aligned");
        }
    }

    #[test]
    fn vfs_msgs_distinct_from_other_ranges() {
        // Each VFS request must stay distinct from every other band and the
        // KERNEL_CALL range, and below NOTIFY_MESSAGE — so a server's m_type
        // dispatcher and the SEF classifier never collide. VFS sits between PM
        // and CDEV, which is what its two bounds assert.
        for m in [
            VFS_WRITE,
            VFS_OPEN,
            VFS_READ,
            VFS_CLOSE,
            VFS_EXEC_STAGE,
            VFS_LSEEK,
            VFS_PM_EXIT,
            VFS_DUP,
            VFS_FCNTL,
            VFS_PM_FORK,
            VFS_PM_EXEC,
        ] {
            for other in [
                PM_GETPID,
                PM_FORK,
                PM_EXIT,
                PM_WAIT,
                PM_EXEC,
                PM_GRANT_TEST,
                PM_KILL,
                FS_READSUPER,
                FS_LOOKUP,
                FS_READ,
                FS_WRITE,
                FS_CREATE,
                FS_TRUNC,
                BDEV_READ,
                BDEV_WRITE,
                CDEV_WRITE,
                CDEV_READ,
                VM_PAGEFAULT,
                VM_BRK,
                VM_MMAP,
                VM_MUNMAP,
                VM_FORK,
                DS_PUBLISH,
                DS_RETRIEVE,
                DS_CHECK,
                SEF_INIT,
                SEF_SIGNAL,
                SCHEDULING_NO_QUANTUM,
                SCHEDULING_START,
                SCHEDULING_STOP,
                SCHEDULING_SET_NICE,
            ] {
                assert_ne!(m, other);
            }
            assert!(m > PM_RQ_BASE + (NR_PM_MSGS as i32 - 1));
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32 - 1);
            assert!(m < FS_RQ_BASE);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn vfs_write_payload_offsets_are_ordered_and_disjoint() {
        // Every field the request defines, in declaration order, with its width:
        // the i32 fields are 4 bytes, the u64 buffer address is 8.
        //
        // Unlike `CDEV_WRITE` this payload carries a raw buffer address rather
        // than a grant id — VFS's client is an ordinary user process with no
        // grant table. VFS makes the grant itself, naming the caller's buffer,
        // and takes the owner from the kernel-stamped `m_source`. There is
        // deliberately no owner/granter field here for the same reason there is
        // none in `CDEV_WRITE`: VFS holds `SYS_PROC`, so a caller-supplied owner
        // would aim a privileged cross-address-space copy at a third party.
        let fields = [
            ("fd", VFS_FD_OFF, 4),
            ("len", VFS_LEN_OFF, 4),
            ("buf", VFS_BUF_OFF, 8),
        ];
        assert_eq!(fields.len(), 3, "a VFS_WRITE payload field was added");
        assert_eq!(VFS_FD_OFF, 0, "the first field must start the payload");

        for pair in fields.windows(2) {
            let (name, off, width) = pair[0];
            let (next_name, next_off, _) = pair[1];
            assert!(
                off + width <= next_off,
                "{name} ({off}..{}) overlaps {next_name} at {next_off}",
                off + width,
            );
        }
        let (last_name, last_off, last_width) = fields[fields.len() - 1];
        assert!(
            last_off + last_width <= 96,
            "{last_name} runs past the 96-byte payload",
        );

        // The u64 field must be 8-aligned *within the message*, whose payload
        // starts at byte 8 — so an even multiple of 8 here.
        assert_eq!((8 + VFS_BUF_OFF) % 8, 0);
    }

    #[test]
    fn vfs_open_payload_offsets_are_ordered_and_disjoint() {
        // Like `VFS_WRITE`, this payload carries a **raw buffer address** rather
        // than a grant id — VFS's client is an ordinary user process with no
        // grant table. Unlike `VFS_WRITE`, VFS reads these bytes itself, with
        // `SYS_COPY` out of the kernel-stamped `m_source`. There is deliberately
        // no source-process field here for the sharpest form of the 5.2 rule:
        // `SYS_COPY` has *no* per-target authorization at all, so a
        // payload-supplied source would let any client read any process's memory
        // through VFS.
        //
        // Slice 5.10b added `flags` in [`VFS_FLAGS_OFF`]`..+4` (i32,
        // `crate::fcntl`'s bits) for `O_CREAT` / `O_TRUNC`. Through 5.10a every
        // descriptor was readable and writable alike; the length assertion
        // below is what makes adding a fourth field a visible change rather
        // than a quiet one.
        let fields = [
            ("path", VFS_PATH_OFF, 8),
            ("path_len", VFS_PATH_LEN_OFF, 4),
            ("flags", VFS_FLAGS_OFF, 4),
        ];
        assert_eq!(fields.len(), 3, "a VFS_OPEN payload field was added");
        assert_eq!(VFS_PATH_OFF, 0, "the first field must start the payload");
        assert_ordered_and_disjoint(&fields);

        // The u64 field must be 8-aligned *within the message*, whose payload
        // starts at byte 8 — so an even multiple of 8 here.
        assert_eq!((8 + VFS_PATH_OFF) % 8, 0);
    }

    #[test]
    fn vfs_exec_stage_payload_offsets_are_ordered_and_disjoint() {
        // One field each way, and that is the record: the path travels **inline**
        // rather than as a pointer, because the client is PM — which already
        // holds it inline in the `PM_EXEC` it is serving — so passing it by value
        // costs no `SYS_COPY` and there is no source process for a caller to
        // misname. There is deliberately no grantee field in the reply either:
        // VFS grants the staged bytes to the kernel-stamped `m_source`.
        let request = [("path", VFS_EXEC_PATH_OFF, FS_PATH_MAX)];
        let reply = [("grant", VFS_EXEC_GRANT_OFF, 4usize)];
        assert_eq!(request.len(), 1, "a VFS_EXEC_STAGE request field was added");
        assert_eq!(reply.len(), 1, "a VFS_EXEC_STAGE reply field was added");
        assert_ordered_and_disjoint(&request);
        assert_ordered_and_disjoint(&reply);
        assert_eq!(VFS_EXEC_PATH_OFF, 0);
        assert_eq!(VFS_EXEC_GRANT_OFF, 0, "the FS band's reuse-byte-0 shape");
    }

    #[test]
    fn the_exec_staging_cap_clears_the_musl_fileio() {
        // Sized against the flavour CI actually builds: the musl files are
        // several times the SDK's, and no CI job installs an SDK — so a cap
        // tuned to the smaller number would pass locally and fail
        // `qemu-smoke`. `kernel/build.rs` asserts the installed bytes fit; this
        // is the standing headroom claim beside it.
        //
        // 512 KiB since phase-7-prep chunk 2: under nightly-2026-12-13 the
        // musl `fileio` links at 266,048 bytes, past the 256 KiB this was, and
        // that unstripped file was what was installed then. Since chunk 7 the
        // installed file is the stripped one, 152,872 bytes; the cap clears
        // both, so it holds the linked file too should stripping ever go.
        assert_eq!(VFS_EXEC_MAX, 512 * 1024);
        assert_eq!(VFS_EXEC_MAX.max(266_048), VFS_EXEC_MAX);
        assert_eq!(VFS_EXEC_MAX.max(152_872), VFS_EXEC_MAX);

        // The count comes back as the reply `m_type`, so it must stay positive
        // in an i32; and the kernel must be willing to map what VFS will stage,
        // or a file inside this cap could still be refused by `do_exec`.
        assert_eq!(VFS_EXEC_MAX.min(i32::MAX as usize), VFS_EXEC_MAX);
        assert_eq!(
            VFS_EXEC_MAX.min(crate::execimage::MAX_IMAGE_BYTES),
            VFS_EXEC_MAX
        );
    }

    #[test]
    fn the_pm_exec_field_carries_a_whole_path() {
        // Slice 5.9 widened it from a 16-byte module name. It matches the FS
        // band's width so a path PM accepts survives every hop down to
        // `FS_LOOKUP` unrefrained, and `EXEC_NAME_LEN` still fits inside it
        // because `argv[0]` is the path's *basename*, not the path.
        assert_eq!(PM_EXEC_PATH_OFF, 0);
        assert_eq!(PM_EXEC_PATH_MAX, FS_PATH_MAX);
        assert_eq!(EXEC_NAME_LEN.min(PM_EXEC_PATH_MAX), EXEC_NAME_LEN);
        let end = PM_EXEC_PATH_OFF + PM_EXEC_PATH_MAX;
        assert_eq!(end.min(96), end);
    }

    #[test]
    fn pm_exec_payload_offsets_are_ordered_and_disjoint() {
        // Pre-Phase-7 chunk 8 added the argument block in payload bytes `64..88`,
        // which no sender used and every sender zeroed — so a zero length is the
        // old call. Every field the request defines, in declaration order, with
        // its width; the length assertion makes a sixth a visible edit, since C
        // in the musl fork builds this request by hand.
        let fields = [
            ("path", PM_EXEC_PATH_OFF, PM_EXEC_PATH_MAX),
            ("args_addr", PM_EXEC_ARGS_ADDR_OFF, 8),
            ("args_len", PM_EXEC_ARGS_LEN_OFF, 8),
            ("argc", PM_EXEC_ARGC_OFF, 4),
            ("envc", PM_EXEC_ENVC_OFF, 4),
        ];
        assert_eq!(fields.len(), 5, "a PM_EXEC payload field was added");
        assert_eq!(
            PM_EXEC_PATH_OFF, 0,
            "the first field must start the payload"
        );
        assert_ordered_and_disjoint(&fields);

        // The literals, so a moved field fails here by name.
        assert_eq!(PM_EXEC_ARGS_ADDR_OFF, 64);
        assert_eq!(PM_EXEC_ARGS_LEN_OFF, 72);
        assert_eq!(PM_EXEC_ARGC_OFF, 80);
        assert_eq!(PM_EXEC_ENVC_OFF, 84);
        assert_eq!(PM_EXEC_ARGS_MAX, 4096);
        assert_eq!(PM_EXEC_ENVC_OFF + 4, 88);

        // The block starts at or after the end of the path field.
        let path_end = PM_EXEC_PATH_OFF + PM_EXEC_PATH_MAX;
        assert_eq!(path_end.min(PM_EXEC_ARGS_ADDR_OFF), path_end);

        // The u64 fields must be 8-aligned *within the message*, whose payload
        // starts at byte 8; the i32s 4-aligned.
        for off in [PM_EXEC_ARGS_ADDR_OFF, PM_EXEC_ARGS_LEN_OFF] {
            assert_eq!((8 + off) % 8, 0);
        }
        for off in [PM_EXEC_ARGC_OFF, PM_EXEC_ENVC_OFF] {
            assert_eq!((8 + off) % 4, 0);
        }
    }

    #[test]
    fn pm_kill_is_the_one_new_request() {
        // Pre-Phase-7 chunk 8, the deliberate additive ABI change: one number in
        // the next free slot, and nothing that existed moved.
        assert_eq!(PM_KILL, 0x706);
        assert_eq!(NR_PM_MSGS, 7);
        for (name, got, want) in [
            ("PM_GETPID", PM_GETPID, 0x700),
            ("PM_FORK", PM_FORK, 0x701),
            ("PM_EXIT", PM_EXIT, 0x702),
            ("PM_WAIT", PM_WAIT, 0x703),
            ("PM_EXEC", PM_EXEC, 0x704),
            ("PM_GRANT_TEST", PM_GRANT_TEST, 0x705),
        ] {
            assert_eq!(got, want, "{name} moved");
        }

        let fields = [
            ("pid", PM_KILL_PID_OFF, 4usize),
            ("sig", PM_KILL_SIG_OFF, 4),
        ];
        assert_eq!(fields.len(), 2, "a PM_KILL payload field was added");
        assert_ordered_and_disjoint(&fields);
        assert_eq!(PM_KILL_PID_OFF, 0);
        assert_eq!(PM_KILL_SIG_OFF, 4);
    }

    #[test]
    fn pm_wait_takes_a_pid_and_options() {
        let request = [
            ("pid", PM_WAIT_PID_OFF, 4usize),
            ("options", PM_WAIT_OPTIONS_OFF, 4),
        ];
        let reply = [("status", PM_WAIT_STATUS_OFF, 4usize)];
        assert_eq!(request.len(), 2, "a PM_WAIT request field was added");
        assert_eq!(reply.len(), 1, "a PM_WAIT reply field was added");
        assert_ordered_and_disjoint(&request);
        assert_ordered_and_disjoint(&reply);
        assert_eq!(PM_WAIT_PID_OFF, 0);
        assert_eq!(PM_WAIT_OPTIONS_OFF, 4);
        assert_eq!(PM_WAIT_STATUS_OFF, 0);

        // The option bits are musl's `WNOHANG` / `WUNTRACED` / `WCONTINUED`, so
        // the shim passes `waitpid`'s options through untranslated.
        assert_eq!(PM_WAIT_WNOHANG, 1);
        assert_eq!(PM_WAIT_WUNTRACED, 2);
        assert_eq!(PM_WAIT_WCONTINUED, 8);
        let bits = [PM_WAIT_WNOHANG, PM_WAIT_WUNTRACED, PM_WAIT_WCONTINUED];
        for (i, a) in bits.iter().enumerate() {
            assert_eq!(a.count_ones(), 1);
            for b in &bits[i + 1..] {
                assert_eq!(a & b, 0);
            }
        }
    }

    #[test]
    fn the_named_pm_reply_and_exit_offsets_are_where_they_always_were() {
        // Names for offsets that until chunk 8 existed only in doc comments (and,
        // for the exit status, hand-spelled in the musl fork). Naming them moved
        // nothing: both are byte 0.
        assert_eq!(PM_GETPID_PPID_OFF, 0);
        assert_eq!(PM_EXIT_STATUS_OFF, 0);
        for (name, off) in [("ppid", PM_GETPID_PPID_OFF), ("status", PM_EXIT_STATUS_OFF)] {
            assert!(off + 4 <= 96, "{name} runs past the payload");
        }
    }

    #[test]
    fn vfs_read_reuses_the_write_payload_verbatim() {
        // Not a tautology: it is the record of a decision. `read` and `write`
        // differ only in which way the bytes travel, so they share one set of
        // offsets, one parser, and one validator — and this test is what turns
        // "give read its own offsets" into a failure rather than a quiet
        // divergence that only shows up as a mis-parsed request at run time.
        assert_eq!(VFS_READ, VFS_RQ_BASE + 2);
        for (name, off) in [
            ("fd", VFS_FD_OFF),
            ("len", VFS_LEN_OFF),
            ("buf", VFS_BUF_OFF),
        ] {
            assert!(off + 4 <= 96, "{name} runs past the payload");
        }
        // `VFS_CLOSE` takes only the descriptor, at the same offset again.
        assert_eq!(VFS_FD_OFF, 0);
    }

    #[test]
    fn cdev_msgs_contiguous_from_base() {
        // CDEV requests are contiguous from CDEV_RQ_BASE; NR_CDEV_MSGS locks a
        // character driver's dispatch coverage. Slice 5.11 grew this from one
        // request to two.
        let msgs = [CDEV_WRITE, CDEV_READ];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, CDEV_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_CDEV_MSGS);
    }

    #[test]
    fn cdev_msgs_distinct_from_other_ranges() {
        // Each CDEV request must stay distinct from every other band and the
        // KERNEL_CALL range, and below NOTIFY_MESSAGE — so a driver's m_type
        // dispatcher and the SEF classifier never collide.
        for m in [CDEV_WRITE, CDEV_READ] {
            for other in [
                PM_GETPID,
                PM_FORK,
                PM_EXIT,
                PM_WAIT,
                PM_EXEC,
                PM_GRANT_TEST,
                PM_KILL,
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
                FS_READSUPER,
                FS_LOOKUP,
                FS_READ,
                FS_WRITE,
                FS_CREATE,
                FS_TRUNC,
                BDEV_READ,
                BDEV_WRITE,
                VM_PAGEFAULT,
                VM_BRK,
                VM_MMAP,
                VM_MUNMAP,
                VM_FORK,
                DS_PUBLISH,
                DS_RETRIEVE,
                DS_CHECK,
                SEF_INIT,
                SEF_SIGNAL,
                SCHEDULING_NO_QUANTUM,
                SCHEDULING_START,
                SCHEDULING_STOP,
                SCHEDULING_SET_NICE,
            ] {
                assert_ne!(m, other);
            }
            assert!(m > BDEV_RQ_BASE + (NR_BDEV_MSGS as i32 - 1));
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32 - 1);
            assert!(m < VM_RQ_BASE);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn the_server_band_space_below_vm_is_fully_allocated() {
        // The successor to `cdev_band_sits_at_0xb00_leaving_one_band_free`, whose
        // premise — that `0x900` was still free — slice 5.8 made false by putting
        // the FS band there.
        //
        // Every `0x100`-aligned slot from PM's base up to VM's now belongs to a
        // named band, in ascending numeric order. That is the record: a new band
        // has no reserved slot to take, so it must either find a home outside this
        // span or move one of these — and either way this test is what says so out
        // loud rather than leaving it to be rediscovered.
        let bands = [
            ("PM", PM_RQ_BASE),
            ("VFS", VFS_RQ_BASE),
            ("FS", FS_RQ_BASE),
            ("BDEV", BDEV_RQ_BASE),
            ("CDEV", CDEV_RQ_BASE),
        ];
        assert_eq!(PM_RQ_BASE, 0x700);
        assert_eq!(CDEV_RQ_BASE, 0xB00);
        assert_eq!(VM_RQ_BASE, 0xC00);

        // Contiguous, ascending, and exactly tiling `0x700..0xC00`.
        for (i, (name, base)) in bands.iter().enumerate() {
            assert_eq!(
                *base,
                PM_RQ_BASE + (i as i32) * 0x100,
                "the {name} band is not the {i}th slot from PM's base"
            );
        }
        assert_eq!(
            bands.last().unwrap().1 + 0x100,
            VM_RQ_BASE,
            "a gap or an overlap opened between the CDEV band and VM's"
        );
    }

    #[test]
    fn fs_msgs_contiguous_from_base() {
        // FS requests are contiguous from FS_RQ_BASE; NR_FS_MSGS locks an FS
        // server's dispatch coverage.
        let msgs = [
            FS_READSUPER,
            FS_LOOKUP,
            FS_READ,
            FS_WRITE,
            FS_CREATE,
            FS_TRUNC,
        ];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, FS_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_FS_MSGS);
        assert_eq!(FS_RQ_BASE, 0x900);
    }

    #[test]
    fn fs_msgs_distinct_from_other_ranges() {
        // Each FS request must stay distinct from every other band and the
        // KERNEL_CALL range, and below NOTIFY_MESSAGE — so a server's m_type
        // dispatcher and the SEF classifier never collide. FS sits between VFS
        // and BDEV, which is what its two bounds assert.
        for m in [
            FS_READSUPER,
            FS_LOOKUP,
            FS_READ,
            FS_WRITE,
            FS_CREATE,
            FS_TRUNC,
        ] {
            for other in [
                PM_GETPID,
                PM_FORK,
                PM_EXIT,
                PM_WAIT,
                PM_EXEC,
                PM_GRANT_TEST,
                PM_KILL,
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
                BDEV_READ,
                BDEV_WRITE,
                CDEV_WRITE,
                CDEV_READ,
                VM_PAGEFAULT,
                VM_BRK,
                VM_MMAP,
                VM_MUNMAP,
                VM_FORK,
                DS_PUBLISH,
                DS_RETRIEVE,
                DS_CHECK,
                SEF_INIT,
                SEF_SIGNAL,
                SCHEDULING_NO_QUANTUM,
                SCHEDULING_START,
                SCHEDULING_STOP,
                SCHEDULING_SET_NICE,
            ] {
                assert_ne!(m, other);
            }
            assert!(m > VFS_RQ_BASE + (NR_VFS_MSGS as i32 - 1));
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32 - 1);
            assert!(m < BDEV_RQ_BASE);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn fs_readsuper_payload_offsets_are_ordered_and_disjoint() {
        // The request is one field; the *reply* is three, and they are what make
        // the request worth more than its `m_type`. Request and reply are separate
        // messages, which is why `minor` and `root` may share offset 0.
        let request = [("minor", FS_SUPER_MINOR_OFF, 4)];
        assert_eq!(request.len(), 1, "an FS_READSUPER payload field was added");
        assert_eq!(
            FS_SUPER_MINOR_OFF, 0,
            "the first field must start the payload"
        );

        let reply = [
            ("root", FS_SUPER_ROOT_OFF, 4),
            ("block_size", FS_SUPER_BLOCK_SIZE_OFF, 4),
            ("blocks", FS_SUPER_BLOCKS_OFF, 4),
        ];
        assert_eq!(reply.len(), 3, "an FS_READSUPER reply field was added");
        assert_ordered_and_disjoint(&reply);
    }

    #[test]
    fn fs_lookup_payload_offsets_are_ordered_and_disjoint() {
        // The path travels INLINE, NUL-padded to FS_PATH_MAX — not by grant.
        // It is control plane rather than the data path grants were provisioned
        // for (the `PM_EXEC` name and the `DS_PUBLISH` key make the same call), it
        // costs the FS server no staging buffer, and there being no granter is
        // what deletes the confused-deputy question outright. This list is the
        // record of that: turning the path into a grant means editing it, and the
        // length assertion is what makes such a change visible.
        let request = [("path", FS_PATH_OFF, FS_PATH_MAX)];
        assert_eq!(request.len(), 1, "an FS_LOOKUP payload field was added");
        assert_eq!(FS_PATH_OFF, 0, "the first field must start the payload");
        assert_ordered_and_disjoint(&request);

        let reply = [
            ("ino", FS_INO_OFF, 4),
            ("mode", FS_MODE_OFF, 4),
            ("size", FS_SIZE_OFF, 4),
        ];
        assert_eq!(reply.len(), 3, "an FS_LOOKUP reply field was added");
        assert_ordered_and_disjoint(&reply);
    }

    #[test]
    fn fs_read_payload_offsets_are_ordered_and_disjoint() {
        // Every field the request defines, in declaration order, with its width:
        // i32 fields are 4 bytes, the u64 file position is 8.
        //
        // There is deliberately NO granter field — the server takes the granter
        // from the kernel-stamped `m_source`, because a payload granter would let
        // a client aim the server's privileged `SYS_SAFECOPY` at a third party's
        // address space (a confused deputy). And no grant-*offset* field either:
        // VFS issues a fresh grant over the remaining tail each round, which is
        // what makes the offset unnecessary rather than merely unused.
        let fields = [
            ("ino", FS_INO_OFF, 4),
            ("grant", FS_GRANT_OFF, 4),
            ("len", FS_LEN_OFF, 4),
            ("pos", FS_POS_OFF, 8),
        ];
        assert_eq!(fields.len(), 4, "an FS_READ payload field was added");
        assert_eq!(FS_INO_OFF, 0, "the first field must start the payload");
        assert_ordered_and_disjoint(&fields);

        // The u64 field must be 8-aligned *within the message*, whose payload
        // starts at byte 8 — so an even multiple of 8 here.
        assert_eq!((8 + FS_POS_OFF) % 8, 0);
    }

    #[test]
    fn fs_write_reuses_the_read_payload_offsets() {
        // W1: the same four fields at the same offsets. Not a coincidence to be
        // re-derived — the number `FS_LOOKUP` hands out is the number both
        // `FS_READ` and `FS_WRITE` take back, and one clamp/parse serves both.
        assert_eq!(FS_WRITE, FS_RQ_BASE + 3);
        assert_eq!(FS_INO_OFF, 0);
        assert_eq!(FS_GRANT_OFF, 4);
        assert_eq!(FS_LEN_OFF, 8);
        assert_eq!(FS_POS_OFF, 16);
        // The four fields are ordered, non-overlapping, and fit the 96-byte payload.
        let fields = [
            (FS_INO_OFF, 4),
            (FS_GRANT_OFF, 4),
            (FS_LEN_OFF, 4),
            (FS_POS_OFF, 8),
        ];
        assert_eq!(fields.len(), 4, "an FS_WRITE payload field was added");
        let mut end = 0usize;
        for (off, width) in fields {
            assert!(off >= end);
            end = off + width;
        }
        assert!(end <= 96);
    }

    #[test]
    fn the_fs_transfer_and_path_limits_fit_their_wire_fields() {
        // One FS_READ moves at most one block — the staging buffer a server on a
        // one-page stack can afford — and the reply `m_type` carries that count as
        // an i32, so it must round-trip or it would land in the negative,
        // errno-shaped band and read as a failure.
        assert_eq!(FS_MAX_IO, BDEV_BLOCK_SIZE);
        assert_eq!(i32::try_from(FS_MAX_IO), Ok(4096));
        // ...and the path must fit its own inline field with room for the rest of
        // the payload, which is what makes the inline choice viable at all.
        assert_eq!(FS_PATH_MAX, 64);
        assert_eq!(
            (FS_PATH_OFF + FS_PATH_MAX).min(96),
            FS_PATH_OFF + FS_PATH_MAX
        );
    }

    /// Assert a `(name, offset, width)` field list is ordered, non-overlapping,
    /// and inside the 96-byte payload.
    ///
    /// Factored out because slice 5.8 added four more of these lists at once; the
    /// older per-request tests keep their inlined copies rather than churning
    /// them, since the assertion text is what a failure prints.
    fn assert_ordered_and_disjoint(fields: &[(&str, usize, usize)]) {
        for pair in fields.windows(2) {
            let (name, off, width) = pair[0];
            let (next_name, next_off, _) = pair[1];
            assert!(
                off + width <= next_off,
                "{name} ({off}..{}) overlaps {next_name} at {next_off}",
                off + width,
            );
        }
        let (last_name, last_off, last_width) = fields[fields.len() - 1];
        assert!(
            last_off + last_width <= 96,
            "{last_name} runs past the 96-byte payload",
        );
    }

    #[test]
    fn bdev_msgs_contiguous_from_base() {
        // BDEV requests are contiguous from BDEV_RQ_BASE; NR_BDEV_MSGS locks a
        // block driver's dispatch coverage.
        let msgs = [BDEV_READ, BDEV_WRITE];
        for (i, m) in msgs.iter().enumerate() {
            assert_eq!(*m, BDEV_RQ_BASE + i as i32);
        }
        assert_eq!(msgs.len(), NR_BDEV_MSGS);
        assert_eq!(BDEV_RQ_BASE, 0xA00);
    }

    #[test]
    fn bdev_msgs_distinct_from_other_ranges() {
        // Each BDEV request must stay distinct from every other band and the
        // KERNEL_CALL range, and below NOTIFY_MESSAGE — so a driver's m_type
        // dispatcher and the SEF classifier never collide. BDEV sits between VFS
        // and CDEV, which is what its two bounds assert.
        for m in [BDEV_READ, BDEV_WRITE] {
            for other in [
                PM_GETPID,
                PM_FORK,
                PM_EXIT,
                PM_WAIT,
                PM_EXEC,
                PM_GRANT_TEST,
                PM_KILL,
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
                FS_READSUPER,
                FS_LOOKUP,
                FS_READ,
                FS_WRITE,
                FS_CREATE,
                FS_TRUNC,
                CDEV_WRITE,
                CDEV_READ,
                VM_PAGEFAULT,
                VM_BRK,
                VM_MMAP,
                VM_MUNMAP,
                VM_FORK,
                DS_PUBLISH,
                DS_RETRIEVE,
                DS_CHECK,
                SEF_INIT,
                SEF_SIGNAL,
                SCHEDULING_NO_QUANTUM,
                SCHEDULING_START,
                SCHEDULING_STOP,
                SCHEDULING_SET_NICE,
            ] {
                assert_ne!(m, other);
            }
            assert!(m > FS_RQ_BASE + (NR_FS_MSGS as i32 - 1));
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32 - 1);
            assert!(m < CDEV_RQ_BASE);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }

    #[test]
    fn bdev_read_payload_offsets_are_ordered_and_disjoint() {
        // Every field the request defines, in declaration order, with its width:
        // i32 fields are 4 bytes, the u64 block number is 8.
        //
        // There is deliberately NO granter field — the driver takes the granter
        // from the kernel-stamped `m_source`, because a payload granter would let
        // a client aim the driver's privileged `SYS_SAFECOPY` at a third party's
        // address space (a confused deputy). And no grant-*offset* field either:
        // every client through slice 5.9 grants a buffer whose block starts at
        // offset 0, so an offset would be a field nothing sets and nothing
        // validates. This list is the record of both — adding a field means
        // editing it, and the length assertion below is what makes that a visible
        // change rather than a quiet one.
        let fields = [
            ("minor", BDEV_MINOR_OFF, 4),
            ("grant", BDEV_GRANT_OFF, 4),
            ("len", BDEV_LEN_OFF, 4),
            ("block", BDEV_BLOCK_OFF, 8),
        ];
        assert_eq!(fields.len(), 4, "a BDEV_READ payload field was added");
        assert_eq!(BDEV_MINOR_OFF, 0, "the first field must start the payload");

        for pair in fields.windows(2) {
            let (name, off, width) = pair[0];
            let (next_name, next_off, _) = pair[1];
            assert!(
                off + width <= next_off,
                "{name} ({off}..{}) overlaps {next_name} at {next_off}",
                off + width,
            );
        }
        let (last_name, last_off, last_width) = fields[fields.len() - 1];
        assert!(
            last_off + last_width <= 96,
            "{last_name} runs past the 96-byte payload",
        );

        // The u64 field must be 8-aligned *within the message*, whose payload
        // starts at byte 8 — so an even multiple of 8 here.
        assert_eq!((8 + BDEV_BLOCK_OFF) % 8, 0);
    }

    #[test]
    fn bdev_block_size_is_one_page_and_is_the_whole_transfer_unit() {
        // One block is one page: a driver serves a block out of a single
        // mapped frame. `BDEV_MAX_IO == BDEV_BLOCK_SIZE` is what makes an
        // over-long request a *malformed* request (EINVAL) rather than a short
        // read — there is nothing between a block and a clamp to report.
        assert_eq!(BDEV_BLOCK_SIZE, 4096);
        assert_eq!(BDEV_BLOCK_SIZE, crate::message::USER_PAGE_SIZE as usize);
        assert_eq!(BDEV_MAX_IO, BDEV_BLOCK_SIZE);
        // The reply `m_type` carries the byte count as an i32.
        assert_eq!(i32::try_from(BDEV_MAX_IO), Ok(4096));
        // H6: the root is minor 0 on every block driver — the value the
        // retired `BDEV_MINOR_RAMDISK` had, which this was once an alias of.
        assert_eq!(BDEV_MINOR_ROOT, 0);
        // Slice 6.4: the whole disk is the minor right after the root, and is
        // not the root.
        assert_eq!(BDEV_MINOR_WHOLE_DISK, 1);
        assert_ne!(BDEV_MINOR_WHOLE_DISK, BDEV_MINOR_ROOT);
        // The minor nobody serves: well-formed (non-negative), neither of the
        // two above, and as far from any driver's table as an i32 goes — a GPT
        // has at most 128 entries, so `virtio-blk`'s table ends at minor 129.
        assert_eq!(BDEV_MINOR_NONE, i32::MAX);
        assert_ne!(BDEV_MINOR_NONE, BDEV_MINOR_ROOT);
        assert_ne!(BDEV_MINOR_NONE, BDEV_MINOR_WHOLE_DISK);
        // Root, whole disk, 128 partitions: a GPT disk's minors are 0..=129.
        // Through a closure, so the comparison is not one clippy folds
        // (`assertions_on_constants`, `unnecessary_min_or_max`).
        let past_a_gpt_table = |minor: i32| minor > 1 + 128;
        assert!(past_a_gpt_table(BDEV_MINOR_NONE));
        assert!(!past_a_gpt_table(BDEV_MINOR_WHOLE_DISK));
    }

    #[test]
    fn cdev_write_payload_offsets_are_ordered_and_disjoint() {
        // Every field the request defines, in declaration order, with its width:
        // i32 fields are 4 bytes, the u64 offset field is 8.
        //
        // There is deliberately NO granter field. The driver takes the granter
        // from the kernel-stamped `m_source`; a payload granter would let a client
        // aim the driver's privileged `SYS_SAFECOPY` at a third party's address
        // space (a confused deputy). This list is the record of that — adding a
        // field means editing it, and the length assertion below is what makes
        // "adding a granter" a visible change rather than a quiet one.
        let fields = [
            ("minor", CDEV_MINOR_OFF, 4),
            ("grant", CDEV_GRANT_OFF, 4),
            ("len", CDEV_LEN_OFF, 4),
            ("offset", CDEV_OFFSET_OFF, 8),
        ];
        assert_eq!(fields.len(), 4, "a CDEV_WRITE payload field was added");
        assert_eq!(CDEV_MINOR_OFF, 0, "the first field must start the payload");

        for pair in fields.windows(2) {
            let (name, off, width) = pair[0];
            let (next_name, next_off, _) = pair[1];
            assert!(
                off + width <= next_off,
                "{name} ({off}..{}) overlaps {next_name} at {next_off}",
                off + width,
            );
        }
        let (last_name, last_off, last_width) = fields[fields.len() - 1];
        assert!(
            last_off + last_width <= 96,
            "{last_name} runs past the 96-byte payload",
        );

        // The u64 field must be 8-aligned *within the message*, whose payload
        // starts at byte 8 — so an even multiple of 8 here.
        assert_eq!((8 + CDEV_OFFSET_OFF) % 8, 0);
    }

    #[test]
    fn cdev_max_io_fits_the_reply() {
        // The reply `m_type` carries the byte count as an i32, so a full-size
        // transfer must round-trip through i32 — a count that overflowed would
        // land in the negative, errno-shaped band and read as a failure.
        assert_eq!(i32::try_from(CDEV_MAX_IO), Ok(256));
        assert_eq!(CDEV_MAX_IO, 256);
    }

    #[test]
    fn cdev_minors_take_minix3s_values_and_are_distinct() {
        // TTY's console is 0. The memory driver's two character minors take
        // MINIX 3's `NULL_DEV` / `ZERO_DEV` values from `include/minix/dmap.h`
        // (slice 5.11, Z3). Minors are a per-driver namespace, so only the
        // memory driver's own pair has to be distinct — nothing here compares
        // them with a `BDEV_MINOR_*`, and a collision there would be fine.
        assert_eq!(CDEV_MINOR_CONSOLE, 0);
        assert_eq!(CDEV_MINOR_NULL, 3);
        assert_eq!(CDEV_MINOR_ZERO, 5);
        assert_ne!(CDEV_MINOR_NULL, CDEV_MINOR_ZERO);
        // The virtio console driver's only minor (slice 6.6). Equal to the TTY
        // console's and meant to be: a different driver, a different namespace.
        assert_eq!(CDEV_MINOR_HVC0, 0);
        // The virtio keyboard driver's only minor (slice 6.8). A third driver's
        // 0: equal to both of the others and, again, meant to be.
        assert_eq!(CDEV_MINOR_KBD, 0);
    }

    #[test]
    fn device_node_paths_are_absolute_and_distinct() {
        // VFS's device-node table matches these byte-for-byte and the battery opens
        // them by the same constants, which is why they live here rather than
        // in either crate.
        let paths = [
            DEV_CONSOLE_PATH,
            DEV_NULL_PATH,
            DEV_ZERO_PATH,
            DEV_HVC0_PATH,
        ];
        for (i, p) in paths.iter().enumerate() {
            assert!(p.starts_with("/dev/"), "{p}");
            assert!(p.len() < FS_PATH_MAX, "{p} would be ENAMETOOLONG");
            for q in &paths[i + 1..] {
                assert_ne!(p, q);
            }
        }
        assert_eq!(DEV_HVC0_PATH, "/dev/hvc0");
    }

    #[test]
    fn sef_msgs_distinct_from_vm_kernel_and_notify_ranges() {
        // Each SEF control message must stay distinct from the VM request
        // range, the KERNEL_CALL range, and the NOTIFY marker — and below
        // NOTIFY_MESSAGE — so a server's m_type dispatcher and the SEF
        // classifier can never collide. (The base-vs-VM-range ordering is
        // additionally locked by a module-level const-assert.)
        for m in [SEF_INIT, SEF_SIGNAL] {
            for vfs in [
                VFS_WRITE,
                VFS_OPEN,
                VFS_READ,
                VFS_CLOSE,
                VFS_EXEC_STAGE,
                VFS_LSEEK,
                VFS_PM_EXIT,
                VFS_DUP,
                VFS_FCNTL,
                VFS_PM_FORK,
                VFS_PM_EXEC,
            ] {
                assert_ne!(m, vfs);
            }
            assert_ne!(m, FS_READSUPER);
            assert_ne!(m, FS_LOOKUP);
            assert_ne!(m, FS_READ);
            assert_ne!(m, FS_WRITE);
            assert_ne!(m, FS_CREATE);
            assert_ne!(m, FS_TRUNC);
            assert_ne!(m, BDEV_READ);
            assert_ne!(m, BDEV_WRITE);
            assert_ne!(m, CDEV_WRITE);
            assert_ne!(m, CDEV_READ);
            assert_ne!(m, VM_PAGEFAULT);
            assert_ne!(m, VM_BRK);
            assert_ne!(m, VM_MMAP);
            assert_ne!(m, VM_MUNMAP);
            assert_ne!(m, VM_FORK);
            assert!(m > KERNEL_CALL + NR_KERN_CALLS as i32);
            assert_ne!(m, crate::ipc_const::NOTIFY_MESSAGE);
            assert!(m < crate::ipc_const::NOTIFY_MESSAGE);
        }
    }
}

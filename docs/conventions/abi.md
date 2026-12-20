# ABI Conventions

Rules for `kernel-shared` and the cross-repo ABI it defines: message types, the `NR_SERVED_PROCS`
capacity ceiling, the errno bands, the generated C headers, the request-band allocation, the grant
ABI, the address-only `uspace` ABI, and the D8 freeze. For kernel-internal implementation details
(IPC primitives, scheduling, page tables) see [kernel.md](./kernel.md); for how servers and drivers
consume these bands over IPC see [servers-and-drivers.md](./servers-and-drivers.md).

## `kernel-shared`: the single ABI crate

- `Message` types are defined in `kernel-shared` and shared across all crates — never duplicate a
  message layout in a consuming crate.
- `kernel-shared` carries **zero `unsafe`** — keep it that way (geiger measures per-package).
  Byte-level ABI helpers (e.g. `GrantEntry::from_ne_bytes`) decode field-by-field, and tests tie the
  codec to the real layout via `offset_of!` rather than reading the struct's memory image.
- `kernel-shared` is unconditionally `no_std` (no `cfg_attr(not(test))`), but a `#[cfg(test)]`
  module may declare `extern crate std;` locally when fixed-size arrays are impractical — libtest
  links std anyway.

## `NR_SERVED_PROCS`: the one capacity ceiling

`kernel-shared::com::NR_SERVED_PROCS` is the exclusive proc-nr ceiling the user-space servers track.
All three per-process server tables derive their size from it — PM `mproc`, VM `ClientRegions`,
SCHED `policy` — and each carries a `const _: () = assert!(… >= NR_SERVED_PROCS)` guard so an
under-sized local edit fails at compile time. Never reintroduce an independent capacity literal.

## Errno bands (D7)

`kernel-shared/src/error.rs` has two bands, and nothing may land outside them:

- **POSIX block, magnitudes `1..=40`** — classic book-era MINIX values, identical to Linux/musl's
  (the point: musl's stock `bits/errno.h` and `syscall_ret.c`'s `r > -4096UL` work unmodified).
- **MINIX-specific IPC band, magnitudes `>= 200`** — modern MINIX 3 `sys/sys/errno.h` values.
- The **`41..=199` gap is forbidden** — that range is where musl defines errnos minix.rs has not
  adopted.

Constants are stored **negated**. An `errnos!` macro takes the positive magnitude and emits both the
`pub const` and `pub const ALL: &[(&str, i32)]` — `ALL` is the single source of truth for the header
generator, the `const _` band/distinctness guards, and the host tests. **Add an errno by adding one
line to the `errnos!` invocation, never by hand-editing a second list.**

(slice 5.0 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

## Generated C headers

`tools/gen-c-headers` (package `minixrs-gen-c-headers`) prints `include/minixrs/{ipc,com,callnr,
errno}.h` from the live Rust constants. The headers are a **build artifact under `target/` and are
never committed** — drift is impossible by construction, and CI asserts nothing was written into the
tree.

Preserve these when extending the generator:

- Generated C uses **C11 keywords only** (`_Static_assert`, `_Alignas` on the struct's **first
  member** — C11 forbids `_Alignas` on a type declaration — and `_Alignof`) — never GNU attributes.
- `minixrs/ipc.h` **includes nothing**; `offsetof` comes from `__builtin_offsetof` under the private
  name `_MINIXRS_OFFSETOF`, because Apple's clang redirects `<stddef.h>` to the system header for
  any `*-musl` triple, which would break the hermetic `-nostdlibinc -ffreestanding` CI check.
- Every process gets **both** `<NAME>_PROC_NR` and `<NAME>_EP` — they differ for kernel tasks (e.g.
  `SYSTEM_PROC_NR` is −2, `SYSTEM_EP` is 32766) — and the header `_Static_assert`s the C decode
  macro against the Rust-computed endpoints.
- `minixrs/errno.h` **asserts but never defines** the POSIX block, behind `#ifdef
  MINIXRS_ABI_CHECK_POSIX_ERRNO` — CI has no musl sysroot and a host `<errno.h>` disagrees.

**Adding a request number means editing `tools/gen-c-headers/src/callnr_h.rs` too.** Unlike
`error.rs`'s `ALL`, the per-band `members` lists in `bands()` are **hand-maintained**, so bumping an
`NR_*_MSGS` constant without adding the row leaves it silently absent from the generated header —
the `c-headers` CI gate still passes, because it compiles a header that simply never mentions it.
Run `cargo test -p minixrs-gen-c-headers` after any band change, not just `cargo gen-c-headers` —
the crate's own `every_band_member_list_matches_its_count` test is what catches this.

(slice 5.0 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

## Request-band allocation

Each server's request numbers live in a dedicated 0x100-wide band below `NOTIFY_MESSAGE`:

| Band  | Base    |
| ----- | ------- |
| PM    | `0x700` |
| VFS   | `0x800` |
| FS    | `0x900` |
| BDEV  | `0xA00` |
| CDEV  | `0xB00` |
| VM    | `0xC00` |
| SEF   | `0xD00` |
| DS    | `0xE00` |
| SCHED | `0xF00` |

Only **ascending order** is load-bearing — `callnr_h.rs`'s `bands_are_in_ascending_numeric_order`
test enforces it, not the specific gaps between bands. `0x700..0xC00` is now **fully allocated**
(PM/VFS/FS/BDEV/CDEV); a tenth band needs a home outside that span. The BDEV/FS pairing was recorded
backwards in four in-tree comments across slices 5.3–5.6 before being corrected in 5.7 — verify a
band number against the constant's own definition, not against a neighboring comment.

(slices 4.5, 4.3, 5.7, 5.4, 5.3, 5.8 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md) and
[phase-4-servers.md](../plans/phase-4-servers.md))

Phase-4 pinned several exact call numbers and payload shapes within these bands:

- `SCHED_RQ_BASE = 0xF00` is clear of VM `0xC00`, SEF `0xD00`, and DS `0xE00`, and sits below
  `NOTIFY_MESSAGE` (slice 4.3 — see [phase-4-servers.md](../plans/phase-4-servers.md)).
- `PM_GETPID` replies with `m_type` = pid and ppid in payload `0..4` — MINIX's result-is-pid
  convention, so errors are negative and PM's own pid 0 is indistinguishable from `OK` by design
  (slice 4.5 — see [phase-4-servers.md](../plans/phase-4-servers.md)).
- `PM_FORK`/`PM_EXIT`/`PM_WAIT` are `PM_RQ_BASE + 1..3` (slice 4.6b — see
  [phase-4-servers.md](../plans/phase-4-servers.md)).
- `VM_FORK` is `VM_RQ_BASE + 4 = 0xC04` (slice 4.6b — see
  [phase-4-servers.md](../plans/phase-4-servers.md)).
- `PM_EXEC` is `PM_RQ_BASE + 4 = 0x704`, bumping `NR_PM_MSGS` 4→5 (slice 4.7 — see
  [phase-4-servers.md](../plans/phase-4-servers.md)).
- `EXEC_NAME_LEN` (16, in `callnr.rs`) must stay `<= PROC_NAME_LEN`, since the kernel MINIX-renames
  the exec target's proc to it (slice 4.7 — see [phase-4-servers.md](../plans/phase-4-servers.md)).
- `SYS_SETALARM`'s payload is a relative `delta` in ticks `0..8` (0 cancels), replying with the
  previous time-left; it needs no new `kernel-shared` constants, reusing `NOTIFY_MESSAGE` + `CLOCK`
  (slice 4.4 — see [phase-4-servers.md](../plans/phase-4-servers.md)).

Pre-Phase-6 chunk 5 added two more, in the one deliberate ABI bump that the freeze below allows:

- `VFS_LSEEK` is `VFS_RQ_BASE + 5 = 0x805` and `VFS_PM_EXIT` is `VFS_RQ_BASE + 6 = 0x806`, bumping
  `NR_VFS_MSGS` 5→7. `VFS_LSEEK`'s payload is the fd (`VFS_FD_OFF`), the whence (`VFS_WHENCE_OFF`,
  4, i32) and an 8-aligned i64 offset (`VFS_OFFSET_OFF`, 8); the reply carries the new position at
  `VFS_POS_OFF` (0, u64). Whence is `fcntl.rs`'s `SEEK_SET`/`SEEK_CUR`/`SEEK_END` (Linux's 0/1/2);
  `SEEK_END` answers `EINVAL` until an FS-band size request has a consumer. `VFS_PM_EXIT` is
  **PM-only** (`EPERM` otherwise, off the kernel-stamped `m_source`), carries the exiting endpoint
  at `VFS_PM_EXIT_PROC_OFF` (0, i32), and is not used by C — its header row exists because the
  band's member-count test demands one.
- `VM_BRK`'s argument `0` is now a **query** (current break, nothing changed), and the reply carries
  the exact break requested rather than its page rounding. That is a semantic change to a frozen
  call, not a new number. `VM_FORK` and `VM_EXEC` are PM-only, and VM answers `ENOSYS` to a request
  it does not know instead of dropping it.
- **Not emitted into the generated C headers:** `FS_PATH_MAX` and the `VM_BRK`/`VM_MMAP`/`VM_MUNMAP`
  payload offsets. The musl shim hand-spells them (`minixrs_internal.h`, with the existing
  `PM_EXIT_STATUS_OFF` as precedent), so a change to either is a two-repo edit that no CI gate
  catches. Emitting them from `callnr_h.rs` is an optional follow-up.

(pre-Phase-6 chunk 5 — see
[the design](../superpowers/specs/2026-10-28-musl-syscall-surface-design.md))

Slice 6.5 gave one reply value on the CDEV band a defined meaning, and moved nothing:

- **`CDEV_READ` answering `EAGAIN` means "nothing is buffered, and the driver will `NOTIFY` the
  caller's endpoint once when input arrives".** The caller asks again with an ordinary `CDEV_READ`.
  `0` is still EOF, and a zero-length read still answers `0`. The contract's home is `CDEV_READ`'s
  doc comment in `callnr.rs`; what it obliges a driver and VFS to do is in
  [`servers-and-drivers.md`](./servers-and-drivers.md#a-character-driver-never-withholds-a-cdev_read-reply).
- **The D8 ruling is "additive" (6.5's R10, under phase decision H12).** No `Message` layout, call
  number, endpoint or errno *value* changed: `EAGAIN` (11) was already in `error.rs` and the
  generated `errno.h`, no request was added (`NR_CDEV_MSGS` is unmoved), and the slice's whole
  change to `kernel-shared` is that doc comment. So this was not an ABI-bump PR and the musl fork
  did not move.
- **Why a new meaning on a frozen band is not a bump here:** the CDEV band's only clients are VFS
  and, from 6.8, TTY — both in this repository — and VFS parks the read instead of relaying the
  errno, so a C `read()` on a console descriptor never returns `EAGAIN` because of it. If C in the
  musl fork ever speaks CDEV directly, that is the day this needs a coordinated note in both
  repositories; still no value would move.

(slice 6.5 — see [the design](../superpowers/specs/2026-11-23-tty-rx-design.md))

Slice 6.6 added a second character device and, again, moved nothing:

- **Two new names in `kernel-shared`'s `callnr.rs`: `DEV_HVC0_PATH` (`"/dev/hvc0"`) and
  `CDEV_MINOR_HVC0` (0).** The minor is 0 in `virtio-console`'s own namespace — equal to
  `CDEV_MINOR_CONSOLE`, which is TTY's, and meant to be: minors are per driver, and the constant has
  its own name so that no reader takes one for the other.
- **Neither is emitted into the generated C headers** (6.6's C13). No C program opens the node —
  init is Rust — and a constant nobody consumes is better absent than frozen. The headers were
  diffed before and after the change and are byte-identical, so the musl fork did not move. Adding
  them later is two `define`s and still additive.
- **No `Message` layout, call number, endpoint or errno value changed.** `virtio-console` answers
  `CDEV_READ` and `CDEV_WRITE` as they were already defined, `EAGAIN` contract included, and
  `NR_CDEV_MSGS` is unmoved.

(slice 6.6 — see [the design](../superpowers/specs/2026-11-24-virtio-console-design.md))

Slice 6.8 added a keyboard driver and a second kind of CDEV client, and moved nothing either:

- **A third minor 0, `CDEV_MINOR_KBD`, and a new module, `kernel-shared`'s `input.rs`**: the 4-byte
  `KeyEvent` record (`code` as a little-endian `u16`, `value`, one zero pad byte) and the Linux
  evdev constants it is written in. The record crosses IPC between two Rust drivers in this
  repository — `virtio-input` and TTY — and there is no device node for the minor.
- **None of it is emitted into the generated C headers** (6.8's K16), so the record's layout is not
  frozen by D8: changing it is one PR across two crates. The headers were diffed against
  `origin/main` and are byte-identical.
- **`CDEV_READ` gained a caller, not a meaning.** TTY sends it to `virtio-input` under the `EAGAIN`
  contract 6.5 defined; what comes back is whole key records rather than text, which is a fact about
  that driver's minor and not about the request.

(slice 6.8 — see [the design](../superpowers/specs/2026-11-27-virtio-input-design.md))

## Grant ABI (D4)

`kernel-shared/src/grant.rs` defines the cross-address-space copy ABI: a flat `#[repr(C)]`
`GrantEntry` (flags/seq/who_to/who_from/addr/len, 32 bytes, layout pinned by `offset_of!` asserts
because the kernel decodes it from raw bytes), MINIX's CPF flag values, and **`GRANT_SHIFT = 20`**
id packing (`grant_id`/`grant_idx`/`grant_seq`).

For the revocation model (a granter keeps its table in its own address space and the kernel re-reads
it on every call), `verify_grant`'s check order, and the confused-deputy rule for a server that
relays grants on clients' behalf, see [kernel.md](./kernel.md).

(slice 5.2 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

## `uspace`: the address-only ABI

`kernel-shared/src/uspace.rs` is an **address** ABI, not a message one — the device, ramdisk, DMA
and framebuffer window bases and sizes, the virtio register page's VA, the framebuffer's VA, and the
DMA cookie. It is deliberately **not** emitted in the generated C headers.

(slice 5.3 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md); the framebuffer window is slice
6.7's)

## `SYS_GETINFO` selectors held back from C

`GET_WHOAMI` (12) describes any process and is emitted. The five driver-gated selectors —
`GET_RAMDISK` (64, `memory` only), `GET_VIRTIO_MMIO` (65) and `GET_DMA` (66) (the five virtio driver
slots), `GET_FRAMEBUFFER` (67, TTY only) and `GET_SCANOUT` (68, `vgpu` only, slice 6.10) — are
**deliberately not emitted**: a selector a Rust driver alone can call would freeze its value under
D8 for no reader, so renumbering stays free for as long as no C ever calls one. Each is named in a
"deliberately not emitted" test in `tools/gen-c-headers/src/callnr_h.rs`, and their payload offsets
(`GETINFO_*_OFF`) are named constants with layout asserts in `callnr.rs`. A new selector that C
could call is a different matter: it is additive but must be emitted and tested.

**Adding a driver-gated selector grows three tripwires, in the commit that adds it** — slice 6.7's
`GET_FRAMEBUFFER` is the worked example, and a tripwire the adding branch does not grow reads as
coverage without being any:

- `callnr.rs`'s `const _` asserts — the selector is above 31 and unequal to each of the others — and
  the ordered/disjoint/aligned asserts over its `GETINFO_*_OFF` constants;
- `callnr.rs`'s `every_getinfo_selector_is_pairwise_distinct`, a table with one row per selector,
  swept pairwise (new in 6.7, so the next selector is one row rather than a set of `assert_ne!`s),
  beside a per-selector layout test that walks the reply field by field;
- the gen-c-headers list in `no_virtio_selectors_are_emitted_yet`, which names the selector **and
  every one of its offset constants** — nine names for `GET_FRAMEBUFFER`, nine for `GET_SCANOUT`.
  The test's name is historical: it holds 6.2's virtio selectors, 6.7's framebuffer one and 6.10's
  scanout one.

**A reply that grows a field grows the same tripwires** — its new `GETINFO_*_OFF` constant gets its
layout asserts and its row in the per-selector layout test, and joins the not-emitted list. Slice
6.10 grew two: `GET_VIRTIO_MMIO`'s `access` (u32 at 16, `GETINFO_VIRTIO_ACCESS_OFF`: 0 MMIO, 1
devio, `virtio::Access`'s wire value) and `GET_FRAMEBUFFER`'s `source` (u8 at 24,
`GETINFO_FB_SOURCE_OFF`: 0 firmware, 1 GPU surface). Both are appended after the existing fields, so
no offset moved and a reader of the old reply reads the same bytes.

`GET_FRAMEBUFFER`'s reply is one `u64`, three `u32`s and five `u8`s, 25 bytes with no padding: the
mapping's VA, width, height, pitch, the three channel shifts as bit offsets, bits per pixel, and
since slice 6.10 the source. No mask sizes are on the wire, since only 8-bit channels are accepted.
`GET_SCANOUT`'s reply is the same geometry with the surface's physical address in place of the VA,
24 bytes, and no source byte (it answers only for a GPU surface). Under D8 it is **additive** (phase
decision H12): no `Message` layout, call number, endpoint or errno moved, nothing was added to the
generated headers (the test above is what holds that), and the musl fork did not move. The kernel's
side of the selector — its two gates — is in [`kernel.md`](./kernel.md#the-framebuffer-window).

The five virtio process names and `NR_BOOT_PROCS` (now 16, since slice 6.10's `vgpu`) **are**
emitted into `com.h`, which lists every boot process; the array length there is computed from
`NR_TASKS + NR_BOOT_PROCS`, so the next boot slot fails the build until its name is added. A new
name is additive under D8; `NR_BOOT_PROCS`'s *value* does move (11 → 15 in 6.2, 15 → 16 in 6.10),
which is safe only because the musl fork reads none of `NR_BOOT_PROCS`, `NR_KERN_CALLS` or any
`SYS_*` value (checked in 6.10) — so it needs only regenerated headers, since generated headers are
never committed. A slice that makes the fork read one of them owes an ABI bump.

(slice 6.2 — see [the design](../superpowers/specs/2026-11-09-driver-rt-design.md); slice 6.7 — see
[the design](../superpowers/specs/2026-11-26-framebuffer-console-design.md); slice 6.10 — see
[the design](../superpowers/specs/2026-12-06-virtio-gpu-design.md))

## `SYS_DEVIO`: a kernel call is emitted, its payload is not

`SYS_DEVIO` (`KERNEL_CALL + 18` = `0x612`, slice 6.10) is the first kernel call added since Phase 4:
`NR_KERN_CALLS` 18 → 19, still under `NR_SYS_CALLS` = 32, the mask's size. Like every `SYS_*`, its
number **is** emitted into `callnr.h`, and `NR_KERN_CALLS` with it; the payload constants
(`DEVIO_READ`, `DEVIO_WRITE`, `DEVIO_*_OFF`) are **not** — no C caller exists — and
`the_devio_payload_is_not_emitted_yet` in `tools/gen-c-headers/src/callnr_h.rs` names all seven. The
tripwires a new kernel call grows, in the commit that adds it: `callnr.rs`'s `NR_KERN_CALLS` value
and its doc; `kernel_calls()` in gen-c-headers (a fixed-length array, so a missing row is a compile
error) and `the_kernel_call_list_is_complete_and_contiguous`; the `NR_KERN_CALLS == 19` const assert
in `kernel/src/system/mod.rs`'s dispatch, which fails the build until the new arm is added; and the
payload's ordered/aligned `const _` asserts.

**D8:** additive. No existing value moved; the generated headers differ from the base by `SYS_DEVIO`
and `NR_KERN_CALLS` only. **`NR_KERN_CALLS` does change value**, which is safe only because the musl
fork reads neither it nor `KERNEL_CALL` nor any `SYS_*` kernel-call value — checked for 6.10 against
`origin/minixrs` at `ff8769aa` (the forks volume; GitHub code search does not index the fork). The
next kernel call repeats that check; if the fork ever reads one, adding a call becomes a deliberate
ABI-bump question.

## D8: the ABI freeze

Past slice 5.6, `Message` layout, call numbers, endpoints, and errnos change **only** via a
deliberate ABI-bump PR touching both repos — there is C in another repository (the musl fork)
depending on all four.

Since the musl fork's port branch is **force-pushed** on rebase, a fork rebase and the
`external/musl` submodule bump must land in the **same PR** as any ABI change here, or this repo
pins an orphaned commit.

(slice 5.6 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

### Crate versions and the ABI

`minixrs-kernel-shared` is published, and the crate *is* the ABI, so its version is the ABI's
version. The five published crates share one version ([`RELEASING.md`](../../RELEASING.md)), which
gives the rule for all of them:

- **A deliberate ABI change is at least a minor version** — never a patch. Under `0.x` semver a
  minor bump is the breaking one, so a registry user pinned to `0.2` cannot be handed a moved call
  number.
- **Additive names are a minor version too.** A new call number in a free slot breaks no caller, but
  it is a new ABI surface, and a patch release is for a fix.
- **`0.2.0` is the ABI as frozen at slice 5.6 plus the additive names of every slice since, through
  Phase 6** — the block- and file-system bands of 5.7 and 5.8 as much as Phase 6's. The next
  deliberate change — the process calls of `phase-7-prep.md`'s chunk 8 — is `0.3.0`, published by
  Phase 7's own close-out.

The registry trails `main` between releases by design: a release is cut at each phase close. An
ABI-bump PR therefore does **not** bump the crate version itself; it adds a line to
[`CHANGELOG.md`](../../CHANGELOG.md)'s unreleased section, so the release that follows knows it is
at least a minor one.

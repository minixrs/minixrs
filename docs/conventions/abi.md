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

`kernel-shared::com::NR_SERVED_PROCS` is the exclusive proc-nr ceiling the user-space servers track:
**64** since slice 7.2 (32 before it), which makes the fork pool slots 20 to 63 — 44 of them. Four
servers derive per-process tables from it — PM's `mproc`, VM's `ClientRegions`, SCHED's `policy`,
and VFS's descriptor rows (`fd.rs`) and park slots (`park.rs`). VM's, SCHED's and VFS's two each
carry a `const _: () = assert!(… >= NR_SERVED_PROCS)` guard, so an under-sized local edit fails at
compile time; PM's needs none, because `NR_MPROCS` *is* the constant (`pub const NR_MPROCS: usize =
NR_SERVED_PROCS`, with `assert!(FORK_POOL_BASE < NR_MPROCS)` beside it). Never reintroduce an
independent capacity literal, and derive anything that scales with it (VFS's console filp starts
with `3 × NR_SERVED_PROCS` references) from the constant.

**It is not ABI, and raising it is not an ABI change.** The constant is deliberately absent from the
generated C headers (`tools/gen-c-headers/src/com_h.rs`) — 7.2's raise left them byte-identical —
and nothing in `kernel/` is sized by it: the kernel's table is `NR_PROCS`. The pool's *base* is
`NR_BOOT_PROCS + NR_STUB_PROCS`, not a function of the ceiling, so a raise moves no forked child's
proc number and no marker that names a slot.

**A raise is paid in images and in proofs, and the guards see neither.** A table whose empty entry
is not all zeroes is `.data` (VM's doubled to seven pages), and the eager user stacks at the ceiling
are 4 MiB. And a proof that leaned on the old capacity can stop proving anything without failing
([`testing-and-markers.md`](./testing-and-markers.md#mutation-testing) has the case). The pool's
size is pinned in one place, beside the marker that spells it: the battery's `const _: () =
assert!(FORK_POOL == 44)` (`userland/battery/src/main.rs`), which stops the build when the ceiling
moves; its `proc.cap ok slots=44` is the boot's check that every table really reaches the last slot.
No test holds the image and stack figures above — they are what slice 7.2 measured at 64.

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
- `PM_GETPID` replies with `m_type` = pid and ppid at `PM_GETPID_PPID_OFF` (payload `0..4`; the name
  is pre-Phase-7 chunk 8's, the byte is where it always was) — MINIX's result-is-pid convention, so
  errors are negative and PM's own pid 0 is indistinguishable from `OK` by design (slice 4.5 — see
  [phase-4-servers.md](../plans/phase-4-servers.md)).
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
  payload offsets. The musl shim hand-spells them (`minixrs_internal.h`), so a change to either is a
  two-repo edit that no CI gate catches. Emitting them from `callnr_h.rs` is an optional follow-up.
  (`PM_EXIT_STATUS_OFF` was the precedent for hand-spelling, and stopped being one in pre-Phase-7
  chunk 8: the generated `callnr.h` emits it, and that chunk's fork commit, which `external/musl`
  now pins, deleted the fork's hand-spelled copy.)

(pre-Phase-6 chunk 5 — see
[the design](../superpowers/specs/2026-10-28-musl-syscall-surface-design.md))

Pre-Phase-7 chunk 8 made the second deliberate change — the process calls, **additive throughout**:
one new number, new payload fields in bytes no sender used and every sender zeroed, and names for
offsets that existed only in doc comments. No existing value moved.

- **`PM_KILL` is `PM_RQ_BASE + 6 = 0x706`, bumping `NR_PM_MSGS` 6→7.** Payload: the pid at
  `PM_KILL_PID_OFF` (0, i32) and the signal at `PM_KILL_SIG_OFF` (4, i32, `0..NSIG`; 0 probes).
  Reply: `m_type` `OK` or `EINVAL` / `ESRCH` / `EPERM`; none to a caller that killed itself.
- **`PM_EXEC` names an argument block** — `argc` NUL-terminated argument strings followed by `envc`
  NUL-terminated environment strings, bytes only, no pointers — by **raw address in the caller**, as
  `VFS_OPEN` names its path (a user process has no grant table):

  | Payload  | Constant                | Type  | Meaning                           |
  | -------- | ----------------------- | ----- | --------------------------------- |
  | `0..64`  | `PM_EXEC_PATH_OFF`      | bytes | the path or module name           |
  | `64..72` | `PM_EXEC_ARGS_ADDR_OFF` | u64   | the block's address in the caller |
  | `72..80` | `PM_EXEC_ARGS_LEN_OFF`  | u64   | its length in bytes; 0 = no block |
  | `80..84` | `PM_EXEC_ARGC_OFF`      | i32   | number of argument strings        |
  | `84..88` | `PM_EXEC_ENVC_OFF`      | i32   | number of environment strings     |

  **A zero length is the request as it was**: `argc` 1, `argv[0]` the basename, an empty `envp`, the
  other three fields ignored. `PM_EXEC_ARGS_MAX` (4096, one page) bounds the block; a longer one is
  `E2BIG` unread. It bounds what the kernel will copy, not what fits: the frame built from the block
  has its own one-page ceiling (`execstack::INITIAL_STACK_MAX`), so a block near that size is
  `E2BIG` for that reason instead. The other refusals are `EINVAL` (`argc < 1`, `envc < 0`, a NUL
  count that is not `argc + envc`, a last byte that is not NUL) and `EFAULT` (not mapped).
- **`PM_WAIT` reads a pid and option bits** from a payload it used to ignore: `PM_WAIT_PID_OFF` (0,
  i32; above 0 one child, `-1` or `0` any) and `PM_WAIT_OPTIONS_OFF` (4, i32). The bits are
  `PM_WAIT_WNOHANG` (1), `PM_WAIT_WUNTRACED` (2) and `PM_WAIT_WCONTINUED` (8) — **musl's values**,
  so the shim passes `waitpid`'s options through untranslated; any other bit is `EINVAL`. A zeroed
  payload still means any child, blocking. The reply's `m_type` is the reaped pid (always above 0),
  0 for `WNOHANG` with nothing to reap, or a negative errno, with the status at `PM_WAIT_STATUS_OFF`
  (0, i32) — a separate message from the request, so sharing byte 0 aliases nothing. The status is
  in the layout the C `W*` macros read: `(code & 0xff) << 8` for an exit, the signal's number in the
  low seven bits for a death.
- **`SYS_EXEC` carries the same four fields** in its own free bytes: `EXEC_ARGS_ADDR_OFF` (48),
  `EXEC_ARGS_LEN_OFF` (56), `EXEC_ARGC_OFF` (64), `EXEC_ENVC_OFF` (68) — after the one reply field
  (`EXEC_IMAGE_END_OFF`, `40..48`), which is listed in the offsets tripwire for that reason. Const
  asserts hold the gaps between the four equal in both calls, because PM forwards them as they came.
- **What is emitted to C and what is not.** Emitted into `callnr.h`: `PM_KILL` in the band's row,
  and every PM name above — `PM_GETPID_PPID_OFF`, `PM_EXIT_STATUS_OFF`, the three `PM_WAIT_*_OFF`,
  the three `PM_WAIT_W*` bits, the four `PM_EXEC_ARGS_*`/`ARGC`/`ENVC` offsets, `PM_EXEC_ARGS_MAX`,
  `PM_KILL_PID_OFF` and `PM_KILL_SIG_OFF` — because C in the fork fills those requests in by hand.
  **Not emitted: every `SYS_EXEC` payload offset**, the four new ones included (only `EXEC_NAME_LEN`
  ever has been): PM alone may call `SYS_EXEC`, PM is Rust, and a constant no C reads is better
  absent than frozen. `the_sys_exec_payload_offsets_are_not_emitted` in
  `tools/gen-c-headers/src/callnr_h.rs` names all nine.
- **Signal numbers are musl's, and are not emitted.** `kernel-shared::signal` names the signals the
  kernel and PM raise and the ones PM's disposition table tells apart — `SIGABRT` (6), `SIGKILL`
  (9), `SIGSEGV` (11), `SIGTERM` (15), `SIGCHLD` (17), `SIGCONT` (18), `SIGSTOP` (19), `SIGTSTP`
  (20), `SIGTTIN` (21), `SIGTTOU` (22), `SIGURG` (23), `SIGWINCH` (28); chunk 8 added nine of the
  twelve. The values are the ones musl's aarch64 `<signal.h>` gives them, because a C `kill(pid,
  SIGTERM)` puts musl's number on the wire untranslated — and for the job-control signals that is
  *not* modern MINIX 3's number (`SIGCHLD` is 20 there). musl's header stays authoritative: the
  generated headers emit no signal number, and the fork's shim pins the same numbers, and the three
  wait bits, with `_Static_assert`s so the two cannot drift silently. Adding a signal here is a line
  in `signal.rs`, its place in `ALL_NAMED`, and an assert in the fork.
- **`kernel-shared::wstatus`** (`decode`, `WaitStatus`) is a new public module and no part of the
  wire: a reader of the status word for Rust parents. It reaches no C header.

(pre-Phase-7 chunk 8 — see [the design](../superpowers/specs/2026-12-23-processes-from-c-design.md))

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

Slice 7.1 (2026-12-26) made the next deliberate change — the descriptor calls, **additive**: four
new numbers in free slots of the VFS band and new values in `fcntl.rs`. No existing value moved.

- **Four requests, `VFS_RQ_BASE + 7..=10`, bumping `NR_VFS_MSGS` 7→11.**

  | Number  | Request       | Payload                                                                                                                                                | Reply `m_type`                    |
  | ------- | ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------- |
  | `0x807` | `VFS_DUP`     | `VFS_FD_OFF` (0, i32) the source; `VFS_DUP_NEWFD_OFF` (4, i32) the target, always a descriptor number; `VFS_DUP_FLAGS_OFF` (8, i32) `0` or `O_CLOEXEC` | the new descriptor, or an errno   |
  | `0x808` | `VFS_FCNTL`   | `VFS_FD_OFF` (0, i32); `VFS_FCNTL_CMD_OFF` (4, i32); `VFS_FCNTL_ARG_OFF` (8, u64, 8-aligned)                                                           | the command's result, or an errno |
  | `0x809` | `VFS_PM_FORK` | `VFS_PM_FORK_PARENT_OFF` (0, i32) and `VFS_PM_FORK_CHILD_OFF` (4, i32), endpoints                                                                      | `OK` or an errno                  |
  | `0x80A` | `VFS_PM_EXEC` | `VFS_PM_EXEC_PROC_OFF` (0, i32), an endpoint                                                                                                           | `OK` or an errno                  |

  `VFS_DUP` is `dup2` and `dup3`, and **always names its target**: a target outside the row is
  `EBADF`, every negative value included, and a target equal to the source is `EINVAL` (`dup3`'s
  rule — `dup2(fd, fd)` is the C library's to answer). **Plain `dup` is `VFS_FCNTL` with `F_DUPFD`
  and argument 0**, POSIX's definition of it. (The slice first gave `VFS_DUP` a target of `-1`
  meaning "the lowest free descriptor"; review removed it before anything was released, because musl
  issues `dup2(fd, -1)` as `SYS_dup3(fd, -1, 0)` and C requires `EBADF` there. **A payload field
  that carries a caller's own argument has no spare value for a sentinel** — every value of it is
  something a C program can pass.) `VFS_FCNTL` serves `F_DUPFD`, `F_DUPFD_CLOEXEC`, `F_GETFD`,
  `F_SETFD` and `F_GETFL`, and answers `EINVAL` to every other command, `F_SETFL` included.
  `VFS_PM_FORK` and `VFS_PM_EXEC` are **PM-only** (`EPERM` otherwise, off the kernel-stamped
  `m_source`), like `VFS_PM_EXIT`. Each request's errnos and their precedence are in its doc comment
  in `callnr.rs`, which is their one home.
- **New values in `kernel-shared::fcntl`, all musl's aarch64 numbers:** `O_CLOEXEC` (`0o2000000`),
  which joins `O_KNOWN`; the commands `F_DUPFD` (0), `F_GETFD` (1), `F_SETFD` (2), `F_GETFL` (3) and
  `F_DUPFD_CLOEXEC` (1030); and `FD_CLOEXEC` (1). They are musl's because the shim passes `openat`'s
  flags, `dup3`'s flags and `fcntl`'s command through untranslated. `O_KNOWN`'s own value changes
  with the new bit; that is a derived mask no C header emits, and the freeze's "no value moves" is
  read as not covering it (the slice's ruling 2).
- **What is emitted to C and what is not.** Emitted into `callnr.h`: the four request numbers — the
  band's member-count test demands a row each — and the four offsets C fills in by hand,
  `VFS_DUP_NEWFD_OFF`, `VFS_DUP_FLAGS_OFF`, `VFS_FCNTL_CMD_OFF` and `VFS_FCNTL_ARG_OFF` (both
  requests carry their descriptor at the existing `VFS_FD_OFF`). **Not emitted: the PM-only payload
  offsets** — `VFS_PM_FORK_PARENT_OFF`, `VFS_PM_FORK_CHILD_OFF`, `VFS_PM_EXEC_PROC_OFF`, as
  `VFS_PM_EXIT_PROC_OFF` never was: PM is Rust, and a constant no C reads is better absent than
  frozen. **Nor `O_CLOEXEC`, `O_KNOWN`, any `F_*` or `FD_CLOEXEC`**: musl's `<fcntl.h>` owns them,
  as it owns every other open flag, and a second definition would be a redefinition. `fcntl.rs` pins
  each by a literal `const _`, and the fork's shim is to `_Static_assert` the same numbers.
  `the_pm_only_vfs_payload_offsets_are_not_emitted` in `tools/gen-c-headers/src/callnr_h.rs` names
  all of them.
- **Behaviour that changed on existing numbers, without a value moving.** `VFS_OPEN` accepts
  `O_CLOEXEC`, where it answered `EINVAL` for the bit, and **records the access mode**: a `VFS_READ`
  through a write-only descriptor and a `VFS_WRITE` through a read-only one are now `EBADF`, judged
  before the length. A full open-file table is a new refusal of `VFS_OPEN`, `ENFILE`. `VFS_PM_EXIT`
  empties the row instead of resetting it to three console descriptors, and a forked process starts
  with its parent's descriptors instead of that default. And a successful **`SYS_EXEC` no longer
  makes its target runnable** — it leaves it frozen for the caller to release with
  `SYS_PRIVCTL(PRIVCTL_SET_USER)` ([`kernel.md`](./kernel.md#exec--the-kernel-call)); PM is the one
  caller of both and no C reaches either. A C program sees the VFS ones without being relinked:
  `open(…, O_CLOEXEC)` succeeds where it failed, a `read` through a write-only descriptor fails
  where it worked, and a forked child has its parent's files.
- **The D8 ruling is "additive" (7.1's X10).** No `Message` layout, call number, endpoint or errno
  value changed; `EMFILE` and `ENFILE` were already in `error.rs`. It is an ABI-bump PR all the
  same, because C on the other side has to follow: the fork needs cases for `SYS_dup`, `SYS_dup3`
  and `SYS_fcntl`.
- **The hand-off.** The fork's half is
  [`2026-12-26-descriptor-model-musl.md`](../superpowers/plans/2026-12-26-descriptor-model-musl.md)
  and the SDK sysroot's is
  [`2026-12-26-descriptor-model-tooling.md`](../superpowers/plans/2026-12-26-descriptor-model-tooling.md),
  under [the rule below](#the-forks-half-is-a-hand-off-not-an-edit). The fork's commit is
  `2fb2a93a`, which `external/musl` pins from the same PR through its merge `1d83e6ab` on the port
  branch; until that bump the branch was red on exactly what needs the new C — `/bin/fds` from its
  second step on — and the SDK flavour stays red until the tooling half is executed.

(slice 7.1 — see [the design](../superpowers/specs/2026-12-26-descriptor-model-design.md))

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

`kernel-shared/src/uspace.rs` is an **address** ABI, not a message one — the device, DMA and
framebuffer window bases and sizes (and, privately, the retired slot at 2 GiB that was the ramdisk
window's: see [kernel.md](./kernel.md#the-retired-ramdisk-window-and-selector-64)), the virtio
register page's VA, the framebuffer's VA, and the DMA cookie. It is deliberately **not** emitted in
the generated C headers.

(slice 5.3 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md); the framebuffer window is slice
6.7's)

## `SYS_GETINFO` selectors held back from C

`GET_WHOAMI` (12) describes any process and is emitted. The four driver-gated selectors —
`GET_VIRTIO_MMIO` (65) and `GET_DMA` (66) (the five virtio driver slots), `GET_FRAMEBUFFER` (67, TTY
only) and `GET_SCANOUT` (68, `vgpu` only, slice 6.10) — are **deliberately not emitted**: a selector
a Rust driver alone can call would freeze its value under D8 for no reader, so renumbering stays
free for as long as no C ever calls one. Each is named in a "deliberately not emitted" test in
`tools/gen-c-headers/src/callnr_h.rs`, and their payload offsets (`GETINFO_*_OFF`) are named
constants with layout asserts in `callnr.rs`. A new selector that C could call is a different
matter: it is additive but must be emitted and tested.

**64 is retired, not free.** It was `GET_RAMDISK` (`memory` only) until pre-Phase-7 chunk 9 retired
the ramdisk root — a deliberate, source-incompatible removal made in one repository because the name
was never emitted (the generated headers were byte-identical before and after). `callnr.rs` keeps
the number as a private constant asserted unequal to every live selector; the kernel answers it
`EINVAL`. The same chunk removed `GETINFO_RAMDISK_VA_OFF` / `_LEN_OFF`, `BDEV_MINOR_RAMDISK`
(`BDEV_MINOR_ROOT` is 0 in its own right), `uspace::RAMDISK_WINDOW_BASE` / `_SIZE` / `RAMDISK_VA`
and `com::ROOTFS_MODULE_NAME`. `gen-c-headers`' `the_retired_ramdisk_names_never_reach_the_header`
keeps them out of C.

**Adding a driver-gated selector grows three tripwires, in the commit that adds it** — slice 6.7's
`GET_FRAMEBUFFER` is the worked example, and a tripwire the adding branch does not grow reads as
coverage without being any:

- `callnr.rs`'s `const _` asserts — the selector is above 31 and unequal to each of the others and
  to `RETIRED_GETINFO_SELECTOR` — and the ordered/disjoint/aligned asserts over its `GETINFO_*_OFF`
  constants;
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

### The fork's half is a hand-off, not an edit

**Nothing in the fork is edited from a minixrs session** (pre-Phase-7 chunk 8's ruling; the same
holds for the tooling repo). An ABI change that needs C on the other side goes in this order:

1. this branch lands the ABI names first, so `cargo gen-c-headers` emits them;
2. the fork's edits are written here as a **dated hand-off plan**,
   `docs/superpowers/plans/YYYY-MM-DD-<topic>-musl.md` — the wire as the generated header names it,
   the edits, the verification, the commit — and nothing in `external/musl` is touched
   ([chunk 8's](../superpowers/plans/2026-12-23-processes-from-c-musl.md) is the model;
   [slice 7.1's](../superpowers/plans/2026-12-26-descriptor-model-musl.md) is the second);
3. a **separate session in the fork's own checkout** executes it against this branch's generated
   headers and signs its own commit; the user pushes it;
4. this branch bumps the `external/musl` submodule to that commit **in the same PR** as the ABI
   change, rebuilds with `tools/build-musl.sh --force` (the stamp keys on the musl SHA and the
   toolchain, so a header-only ABI change does not invalidate it), and only then boots the C proof.

The hand-off names its **branch point as the commit `external/musl` pins**, not the fork's port
branch: the pin can be ahead of that branch when an earlier bump has not been merged there (7.1's
was). Once the fork merges its half, **re-pin to the merge on the port branch** in the same PR, so
the pin does not hang on a feature branch that will be deleted; rebuild and boot once more on it.

Until step 4 the branch is red on whatever needs the new C: a program built against the old pin
compiles — the libc calls exist and answer `ENOSYS` — and fails at run time. Write the program so
that failure is a line and an exit status, not a hang.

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
  deliberate change is `0.3.0`, published by Phase 7's own close-out, and **the process calls of
  `phase-7-prep.md`'s chunk 8 are its first content**: `PM_KILL`, the `PM_EXEC` argument block,
  `PM_WAIT`'s pid and options, the named PM offsets, and the additive `wstatus` module — recorded
  under `CHANGELOG.md`'s Unreleased heading, with no crate version bumped by that PR. Slice 7.1's
  descriptor calls (above) are recorded there the same way.

The registry trails `main` between releases by design: a release is cut at each phase close. An
ABI-bump PR therefore does **not** bump the crate version itself; it adds a line to
[`CHANGELOG.md`](../../CHANGELOG.md)'s unreleased section, so the release that follows knows it is
at least a minor one.

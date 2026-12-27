# Changelog

One entry per crates.io release of the five library crates — `minixrs-kernel-shared`, `minixrs-ipc`,
`minixrs-server-rt`, `minixrs-driver-rt` and the `minixrs` facade — which share one version. An
entry says what the release is and points at the tracker that holds the detail; it does not restate
it. [`RELEASING.md`](RELEASING.md) has the process and
[`docs/conventions/abi.md`](docs/conventions/abi.md#crate-versions-and-the-abi) what a version means
for the ABI.

## Unreleased

Three deliberate ABI changes so far — two additive, one a removal — which make the next release at
least a minor one, a source-level change to `execstack` that travels with the first, and two
additive names off the frozen surface:

- **`minixrs-kernel-shared`: the descriptor calls (slice 7.1), additive.** Four new VFS requests
  (`NR_VFS_MSGS` 7 → 11): `VFS_DUP` (`0x807`), one request for `dup2` and `dup3` that always names
  its target (one outside the descriptor row is `EBADF`, `-1` included), with `VFS_DUP_NEWFD_OFF`
  and `VFS_DUP_FLAGS_OFF`; `VFS_FCNTL` (`0x808`), with `VFS_FCNTL_CMD_OFF` and `VFS_FCNTL_ARG_OFF`,
  whose `F_DUPFD` with argument 0 is plain `dup`; and two that only PM may send, `VFS_PM_FORK`
  (`0x809`) and `VFS_PM_EXEC` (`0x80A`), with `VFS_PM_FORK_PARENT_OFF`, `VFS_PM_FORK_CHILD_OFF` and
  `VFS_PM_EXEC_PROC_OFF`. `fcntl` gains `O_CLOEXEC`, which joins `O_KNOWN` as a flag bit `VFS_OPEN`
  accepts, the commands `F_DUPFD`, `F_GETFD`, `F_SETFD`, `F_GETFL` and `F_DUPFD_CLOEXEC`, and
  `FD_CLOEXEC` — musl's aarch64 values. Emitted into `callnr.h`: the four numbers and the `VFS_DUP`
  and `VFS_FCNTL` offsets. Not emitted: the PM-only offsets, and every `fcntl` value, which musl's
  `<fcntl.h>` owns. No existing value moved. **What existing numbers now mean, as their doc comments
  say:** `VFS_OPEN` records the access mode, so a `VFS_READ` or `VFS_WRITE` against it is `EBADF`,
  and a full open-file table is `ENFILE`; `VFS_PM_EXIT` empties a descriptor row where it reset it,
  and a forked process starts with its parent's descriptors; and a successful `SYS_EXEC` leaves its
  target frozen until its caller releases it with `SYS_PRIVCTL(PRIVCTL_SET_USER)`, where it used to
  make it runnable. `rootfs` gains `ROOTFS_FDS_PATH`, the C proof `/bin/fds`. The C library's half —
  `dup`, `dup3` and `fcntl` in the musl fork — is a separate commit, the fork's `2fb2a93a`, which
  `external/musl` pins (through the merge `1d83e6ab`) and this change is released with. Design:
  [the spec](docs/superpowers/specs/2026-12-26-descriptor-model-design.md).

- **`minixrs-kernel-shared`: the ramdisk root's names are removed (pre-Phase-7 chunk 9), not
  source-compatible.** The ramdisk root is retired — the root filesystem is the disk's — and every
  name that existed to serve it is gone: `callnr::GET_RAMDISK`, `callnr::GETINFO_RAMDISK_VA_OFF`,
  `callnr::GETINFO_RAMDISK_LEN_OFF`, `callnr::BDEV_MINOR_RAMDISK`, `uspace::RAMDISK_WINDOW_BASE`,
  `uspace::RAMDISK_WINDOW_SIZE`, `uspace::RAMDISK_VA` and `com::ROOTFS_MODULE_NAME`. Code naming any
  of them no longer compiles. `callnr::BDEV_MINOR_ROOT` is still 0, now as its own literal. **The
  number and the address are retired, not freed:** `SYS_GETINFO` selector 64 is answered `EINVAL`
  and is asserted unequal to every live selector, and the L1 slot at `0x8000_0000` stays empty with
  every live window asserted out of it, so no existing value moved — no selector, endpoint, proc
  number, window base, errno or message offset. None of the removed names was ever in a generated C
  header, and the headers are byte-identical before and after, which is why this ABI change touches
  one repository. `minixrs-server-rt`'s `bdev::validate_read` stays, with no caller in the tree.
  Design: [the spec](docs/superpowers/specs/2026-12-25-ramdisk-retirement-design.md).

- **`minixrs-kernel-shared`: the process calls (pre-Phase-7 chunk 8), additive.** A new request,
  `PM_KILL` (`0x706`, `NR_PM_MSGS` 6 → 7), with its pid and signal offsets. `PM_EXEC` gains an
  argument block — address, length, `argc`, `envc` — in payload bytes `64..88`, which no sender used
  and every sender zeroed, so a zero length is the request as it was; `PM_EXEC_ARGS_MAX` bounds the
  block. `PM_WAIT` reads a pid and option bits (`PM_WAIT_WNOHANG`, `PM_WAIT_WUNTRACED`,
  `PM_WAIT_WCONTINUED`) from a payload it used to ignore, and a zeroed one still means any child.
  Offsets that existed only in doc comments get names (`PM_GETPID_PPID_OFF`, `PM_EXIT_STATUS_OFF`,
  `PM_WAIT_STATUS_OFF`), and all of these are emitted into `callnr.h`. `SYS_EXEC` carries the same
  block in its own free bytes `48..72`, and `signal` names nine more numbers; neither reaches a C
  header. No existing value moved. Design:
  [the spec](docs/superpowers/specs/2026-12-23-processes-from-c-design.md).
- **`minixrs-kernel-shared`: `execstack` builds a frame with arguments (pre-Phase-7 chunk 8), not
  source-compatible.** `INITIAL_STACK_MAX` is 4096, one page, where it was 256. New:
  `plan_initial_stack` and `finish_initial_stack`, which lay out and then validate a frame around an
  argument block, with `FrameLayout` and `FrameError`. `build_initial_stack`, the frame without a
  block, writes the bytes it always did but returns `Result<InitialStack, FrameError>` where it
  returned an `Option`, and `InitialStack` gains the public fields `argc` and `envc`. None of this
  is `Message`, a call number, an endpoint or an errno, and none of it reaches a C header; the
  kernel is its one caller. `rootfs` gains `ROOTFS_SPAWN_PATH`.
- **`minixrs-kernel-shared`** gains `wstatus::decode` and `wstatus::WaitStatus` (pre-Phase-7 chunk
  8): a reader for the status word `PM_WAIT` returns, telling an exit code from a terminating
  signal. The word's layout is the one `callnr::PM_WAIT` documents, and no part of it moved; the
  reader is a convenience for Rust parents (`init` and the boot's proof battery use it) and reaches
  no C header — a C program reads the same word with musl's `W*` macros.
- **`minixrs-kernel-shared`** gains `execstack::BATTERY_PASS` (pre-Phase-7 chunk 6): the exit status
  by which the boot's proof battery tells `init` it ran to its end. It is a test-only sentinel
  between two userland programs, like `EXEC_STACK_PROBE_PASS` beside it — no part of `Message`, the
  call numbers, the endpoints or the errnos, and in no generated C header. Detail:
  [`phase-7-prep.md`](docs/plans/phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles).

## 0.2.0

The system as Phase 6 shipped it: the first release since Phase 3, and breaking in all five crates.

- **`minixrs-kernel-shared`** is the ABI frozen at slice 5.6 (decision D8) plus the additive names
  of every slice since, through Phase 6. New since `0.1.0`: the errno renumber, grants, the
  file-system, block- and character-device request bands, and the IRQ, virtio, input and framebuffer
  shapes. Phases 4 to 6: [`phase-4-servers.md`](docs/plans/phase-4-servers.md),
  [`phase-5-musl-fs.md`](docs/plans/phase-5-musl-fs.md),
  [`phase-6-virtio.md`](docs/plans/phase-6-virtio.md).
- **`minixrs-driver-rt`** is a driver runtime where `0.1.0` was a placeholder: virtio transports,
  split virtqueues, typed DMA handles, IRQ lines, a GPT parser.
- **`minixrs-server-rt`** was one file; it is now the SEF loop with the kernel-call wrappers, DS
  naming, the grant pool, the block-device request validator and the character-device request codec.
- **`minixrs-ipc`** adds `SENDNB` and `NOTIFY` to `0.1.0`'s three primitives.
- All five declare `rust-version = "1.88"`, build their docs.rs pages for `aarch64-unknown-none`,
  and name `https://minix.rs` as their homepage.

## 0.1.0

The first release, cut inside Phase 3 to claim the names.

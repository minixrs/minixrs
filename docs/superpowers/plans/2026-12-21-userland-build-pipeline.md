# Pre-Phase-7 chunk 7: the userland build pipeline — plan

Chunk 7 of [`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-7-userland-build-pipeline). The
spec is
[`2026-12-21-userland-build-pipeline-design.md`](../specs/2026-12-21-userland-build-pipeline-design.md),
approved 2026-12-21; its decisions are `U1`–`U9`. This file is the plan and the ledger.

## Global constraints

- No ABI change: `Message`, call numbers, endpoints and errnos are untouched (D8). `VFS_EXEC_MAX`
  keeps its value. No musl-fork change.
- Every new `.rs` / `.S` file begins with the SPDX and copyright header.
- Nothing is ever written inside `$MINIXRS_SDK`.
- Mutations follow the scratchpad-snapshot discipline of
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing); the tree is
  proved clean by `grep -rn MUTATION`, never by a restore command's exit status.
- Boots that verify against the marker files are musl-flavour (`MINIXRS_SDK=/nonexistent`), fed and
  typed. One boot at a time; nothing is edited while a boot or a mutation run is live.
- A count or a size in a marker or a document is recounted from the constant, the file or the log,
  never copied from this plan or the spec.
- Each task ends in its own signed, signed-off commit, made with an explicit pathspec. Nothing is
  pushed.

## Review focus

- **One flavour per build** (U1): the decision is made once, before any program is built; a usable
  SDK that fails still panics and never demotes; the `worker` fallback covers every row. Pinned by
  the three builds (musl, SDK, sysroot-absent) and their warnings.
- **Source order and staleness** (U1, U2): sources are sorted, so a link is reproducible; a new,
  removed or edited `.c` or `.h` re-runs the build; a stale `.o` from a deleted source is never
  linked (the link line is built from this run's list, not from the directory's objects).
- **The installed bytes are the stripped bytes** (U4): brand gate, ceiling check and manifest all
  take the same buffer. Pinned by the exec'd `len=` against the `.stripped` file's size.
- **The strip keeps what the loader needs** (U4): the three `PT_LOAD`s, the note, `AT_PHDR`'s mapped
  program headers. Pinned by `llvm-readobj --program-headers` before and after, and by the boot.
- **The cargo message scan** (U6): the match must not take an `.rmeta`, a `compiler_builtins` build
  script artifact, or a path from a *different* nested build's target; no match is a panic.
  Diagnostics from a failing nested build must still reach the terminal.
- **Every holder of 256 / 128 / 1048576 / 75776** (U7): constants, const assertions, host-test
  fixtures, ten marker files and their commentary, conventions, the book. Pinned by grep and by the
  boots.
- **The leak probe is not vacuous** (U7): `free < ROOTFS_LEAK_PROBES` on the built image in every
  flavour, the fallback included, where the image is emptiest.
- **The rotation with five** (U9): the round's fork and reap counts, the fork-slot markers (each
  required line among the first six of its kind on every boot), `exit_is_expected` for a
  `may_be_worker` target, first-occurrence ownership of existing markers, the host tests that
  destructure `ROTATION`.
- **Arithmetic**: the disk's sector count, the PASS totals, the fork slots, the image budget —
  recomputed by hand.

## Tasks

1. **The pipeline** (U1–U6). `kernel/build.rs`: the `C_PROGRAMS` table, directory sources, the
   object loop, `userland/c-program.ld` replacing the two scripts, the stripped copy, the ceiling
   over stripped bytes, the builtins rlib from cargo's report. Two programs still. Proof: the musl
   and SDK builds and a sysroot-absent build (`worker` under both names); installed sizes equal the
   `.stripped` files'; a fed, typed musl disk boot passes `check-boot-log.sh disk` with `len=` at
   the stripped sizes.
2. **The image** (U7). `ROOTFS_IMAGE_BLOCKS` 512, `ROOTFS_NINODES` 256; every const assertion,
   fixture, marker literal and commentary that follows. Proof: `cargo test` for `kernel-shared`,
   `mkfs-mfs`, `mfs`, `mkimage`, `virtio-blk`, `battery`; disk, reboot and ramdisk boots pass;
   `diff-backends.sh` clean.
3. **`args`** (U9). `userland/args/{main.c,print.c,print.h}`, `ROOTFS_ARGS_PATH`, the table row, the
   fifth `ROTATION` entry and its host tests, the marker files. Proof: both `args` lines and the
   recomputed rotation and fork markers on a fed, typed boot of each backend; the SDK build lists
   three names.
4. **The definition of done.** The four boots in the musl flavour with both screen verdicts and both
   captures, `diff-backends.sh`, a fed, typed SDK-flavour disk boot; every mutation of the spec's
   §3, each observed and reverted; the budget reading against the merge base; every run-locally gate
   of [`ci.md`](../../conventions/ci.md).
5. **Documentation, trackers, the sweep** (spec §4), then the whole-branch review by a fresh
   reviewer and its fix rounds.

## Ledger

## Rulings

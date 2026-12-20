# Pre-Phase-7 chunk 6: the proof battery out of `init`; the default boot idles — plan

Chunk 6 of
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles).
The spec is [`2026-12-20-battery-split-design.md`](../specs/2026-12-20-battery-split-design.md),
approved 2026-12-20; its decisions are `B1`–`B12`. This file is the plan and the ledger.

## Global constraints

- No ABI change: `Message`, call numbers, endpoints and errnos are untouched (D8). No new syscall,
  no new PM or VFS request.
- Every new `.rs` / `.S` file begins with the SPDX and copyright header.
- Mutations follow the scratchpad-snapshot discipline of
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing); the tree is
  proved clean by `grep -rn MUTATION`, never by a restore command's exit status.
- Boots that verify against the marker files are musl-flavour (`MINIXRS_SDK=/nonexistent`), fed and
  typed. One boot at a time; nothing is edited while a boot or a mutation run is live.
- A count in a marker or a document is recounted from the constant or the file, never copied from
  this plan or the spec.
- Each task ends in its own signed, signed-off commit, made with an explicit pathspec. Nothing is
  pushed.

## Review focus

- **A forked child that forks** (B3): PM's `handle_fork` / `handle_wait` / `handle_exit` for a
  parent in the fork pool; VM's fork of an exec'd image; the battery's 16-page exec stack against
  the frames `init` ran on. Pinned by Task 1's boot.
- **`init`'s wait is keyed on the battery's pid** (B4): a stubs-on boot hands it stub D's zombie
  first. Pinned by the hand-run stubs-on full boot.
- **The status sentinel** (B4): status 0 must read as `battery FAIL`, never as a pass. Pinned by the
  exit-0 mutation.
- **The round's reap count** (B7): four forks, four reaps of the round's own, with a proof child
  reaped in between absorbed and not counted; a failed fork must not leave the round waiting for a
  child that was never made. Pinned by `rotation ok rounds=3 n=12` on fed boots (the proof children
  come back mid-rotation or after it, by the feeder's clock).
- **`kbd wait` is printed only when the `read(0)` child is the one left** (B8), and the dumper needs
  both gate lines, in either order. Pinned by the delayed-typing boot.
- **First-occurrence ownership**: no new process may print an existing marker's text early — above
  all `[diag vfs] pm-exit reset closed=1`, which is `fileio`'s. The battery and `init` close what
  they open. Pinned by that line's position in the log.
- **The trace head carve-outs** (B12): each required `SYS_FORK` / `SYS_EXEC` / `SYS_EXIT` line is
  among the first six of its kind on every boot, fed or not.
- **`cons.beside ok` with a finite rotation**: a file read must still follow the `read(0)` child's
  park. Pinned by the fed boots; say what orders it.
- **The stubs pair is derived** (B2): a line in `stubs.expected` that a default boot also prints, or
  a common line a default boot cannot print, is a defect either way.
- **Feature plumbing** (B1): kernel and PM in lockstep in both configurations; `idle-probe` gone
  from every manifest, `cfg`, script and document.
- **Arithmetic**: the PASS totals, the fork slots, the timeouts and `timeout-minutes`, recomputed by
  hand.

## Tasks

1. **Spike: a forked child forks** (B3). No commit of code. Stub-free, fed: a throwaway `init` that
   forks and execs today's battery code as a module. Proof: today's proof lines appear; record the
   fork slots, the battery's largest stack frame, and anything PM or VM needed. A defect found here
   is fixed in its own commit with its root cause in the ledger.
2. **The split** (B3–B8, B12). `git mv` of `init`'s `main.rs` to `userland/battery`, the new small
   `init`, the workspace member, `kernel/build.rs`'s module list, the rounds, the end sequence, the
   renamed text, `feed-console.sh` and `screendump.sh` (copies, gates, stages 6–7), the moved host
   tests. `idle-probe` arms dropped from the moved file as they are met. Proof: `cargo test -p
   minixrs-battery -p minixrs-init`; a stub-free fed, typed boot prints every renamed line,
   `rotation ok`, `kbd wait`, `init: battery ok`, and the dumper exits 0.
3. **Stubs off by default; `idle-probe` deleted** (B1, B9). Kernel and PM manifests, `build.rs`, the
   kernel's feature, CI's clippy step. Proof: default and `--features boot-stubs` both build and
   lint; a default boot prints no `[as] stub`; a stubs-on boot does.
4. **The marker files and the checker** (B2, B6, B9, B12). Rename in all eight files; derive
   `tests/qemu-boot.stubs.{expected,forbidden}`; `check-boot-log.sh stubs`; `[idle] wake ok` and the
   new lines required, the new `FAIL` lines forbidden. Proof: the nothing-lost set diff;
   `derive-fail-markers.sh` prints nothing; disk, ramdisk, reboot and stubs logs pass;
   `diff-backends.sh` clean.
5. **The budget and CI** (B11, B2). Measure the fed, typed disk and ramdisk boots and the merge
   base; set the local figure, the four CI timeouts and `timeout-minutes`; add the stubs boot to
   `qemu-smoke`. Proof: the readings, in the ledger.
6. **The definition of done.** Both full boots, `diff-backends.sh`, the reboot, the stubs boot, both
   screen verdicts, both captures, the hand-run stubs-on full boot, the delayed-typing boot, the IPC
   rate after `battery ok`; every mutation of the spec's §3, each observed and reverted.
7. **Documentation, trackers, the sweep** (spec §4), then the whole-branch review by a fresh
   reviewer and its fix rounds.

## Ledger

## Rulings

# Pre-Phase-7 chunk 4: the marker-file pass, and the per-tick byte off the console — plan

Chunk 4 of
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-4-marker-file-pass-and-the-per-tick-byte-off-the-console).
The spec is [`2026-12-19-marker-pass-design.md`](../specs/2026-12-19-marker-pass-design.md),
approved 2026-12-19; its decisions are `M1`–`M7`. This file is the plan and the ledger.

## Global constraints

- No ABI change: `Message`, call numbers, endpoints and errnos are untouched (D8). M7 changes where
  five assembler constants come from, not their values.
- No existing marker's text changes (M6). Markers are added; comments are corrected.
- Every new `.rs` / `.S` file begins with the SPDX and copyright header.
- Mutations follow the scratchpad-snapshot discipline of
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing); the tree is
  proved clean by `grep -rn MUTATION`, never by a restore command's exit status.
- Boots that verify against the marker files are musl-flavour (`MINIXRS_SDK=/nonexistent`), fed and
  typed.
- Each task ends in its own signed, signed-off commit. Nothing is pushed.

## Review focus

- **The derivation script's false hits and misses.** A `FAIL` in a comment or an identifier must not
  be reported; a literal split across `concat!` or built from a `const` would be missed — say which
  exist. Pinned by `--self-test`.
- **Substring collisions among the new forbidden lines** (M2): no new line may be a substring a
  healthy boot prints (`mount FAIL` inside `fs.mount FAIL` is the shape). Pinned by both full boots.
- **A family legitimate on one backend** — the `ramdisk` boot is the no-root fallback and prints
  `FAIL` lines by design. Pinned by the `ramdisk` boot and `diff-backends.sh`.
- **`tick-trace` off really is no byte**: no other `putc` of a bare byte in the kernel. Pinned by
  the no-stray-byte check over both full logs.
- **`fbcheck`'s placement with tolerance removed**: what may lie between two rows is exactly blanks
  and a line end, with kernel lines taken out; the typed row is placed like any other. Pinned by the
  host tests, each formerly "tolerated" case now "refused".
- **The `-D` defines reach only `user_stub.S`, and a missing one fails the build** (M7).
- **Arithmetic**: the PASS totals in `testing-and-markers.md`, recounted from the files.

## Tasks

1. **The derivation script** (M1). `tools/derive-fail-markers.sh` with `--self-test`. Proof: the
   self-test; a run on the tree reports the 27 families of the spec's table and no false hit.
2. **The marker files** (M2, M3). The reported families into the forbidden files; `[dma] vnet` into
   the common expected file. Proof: the script reports nothing; one mutation per speaker (`memory`,
   MFS, VFS, PM, `init`) observed failing `check-boot-log.sh` on its new line; a mutation
   suppressing `[dma] vnet` observed `MISSING`.
3. **`tick-trace`** (M4). The feature in `kernel/Cargo.toml`; the `cfg` in `clock.rs`. Proof: a
   stub-free boot's log holds no stray byte; a `--features tick-trace` boot's does.
4. **`fbcheck` without tolerance** (M5). `check.rs`, `lib.rs`, `cli.rs`, `main.rs`, `qmp.rs` docs,
   `screendump.sh`. Proof: `cargo test -p minixrs-fbcheck`; clippy.
5. **Stub endpoints from `com.rs`** (M7). `kernel/build.rs`, `user_stub.S`. Proof: the default
   boot's stub markers; a deleted define fails the build.
6. **The definition of done.** Both full boots, `diff-backends.sh`, the reboot, both screen
   verdicts, the no-stray-byte check; screen mutation 7 and the lost-letter mutation.
7. **Documentation, trackers, the sweep** (spec §4), then the whole-branch review by a fresh
   reviewer and its fix rounds.

## Ledger

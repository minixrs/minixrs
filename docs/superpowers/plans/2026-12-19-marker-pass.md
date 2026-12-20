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
   self-test; a run on the tree reports the uncovered families (29, not the spec's 27 — ledger) and
   no false hit.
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

- **Task 1.** The script finds **29** families, not the spec's 27. PM's `grant.test FAIL` was hidden
  from the spec's sweep by VFS's line of the same words (the M2 collision, found in the spec's own
  count). `[diag tty] virtio FAIL` comes from the rule that a library crate's lines belong to every
  crate that links it; TTY calls none of `adopt`. Ruling 1.
- **Task 1.** A *family* is the text through the word `FAIL`; the literal cut at its first field is
  a *variant* (74 of them uncovered, in 29 families). Fragments assembled by a helper are followed
  to their call sites rather than listed, or the script could never exit 0. Test-only code is
  skipped. Not run on Linux: no gawk, mawk or Docker on the machine. Ruling 2.
- **Task 2.** All 29 are common: each is the failure arm of a check both backends run. The spec's M2
  allowed a per-backend placement; none was needed, and both full boots confirm it.
- **Task 3.** No other bare-byte write exists: `Uart::putc` has two callers, both inside the
  `write_str` implementation. The spec's "no stray byte" check became a count of letters inside
  `bigprog`'s dot runs — 382 with `tick-trace` in 45 s, 0 without, 0 in both full boots — because a
  general "every byte belongs to a line" parser would have been `fbcheck`'s rule written twice.
  Ruling 3.
- **Task 4.** `--was-typed` is now an operand-count usage error (exit 64), not a named refusal.
  `check_files` and `dump_and_check` lose their `typed` parameter. A stray byte right after the `fb
  ok` line on a full, unscrolled screen reads as `scrolled=yes` — the existing "head of a scrolled
  top row" blind spot, reachable before by any non-letter and now by a letter too; pinned by a test
  and listed in `check.rs`. Rulings 4 and 5. 165 host tests became 154.
- **Task 5.** `ANY` stays a literal in `user_stub.S`: it is a sentinel no boot slot moves. The file
  carries an `#error` so a missing define is one message.
- **Task 6.** Both full boots 271 of 271, the reboot 7 of 7, `diff-backends.sh` clean, both screen
  verdicts on both boots, both captures `ok`. Screen mutation 7 and the lost-letter mutation both
  fail the script; the pre-chunk checker passes the lost-letter dump. The other screen mutations
  were not re-booted (spec §3 said so).
- **Task 7.** The docs task ran while the boots did and edited comments in `feed-console.sh`, which
  those boots were executing. No fed line went missing in either boot; noted because it was luck of
  the editor's write, not design. Two remainder bullets were added to `phase-6-virtio.md`'s
  open-debt list with no owner named. Ruling 6.
- **Review round.** Two fresh reviewers had the branch diff, the spec and the Review focus: one the
  code and marker files, one the documentation. No blocker from either. Fixed: the spec had not been
  corrected (27 families, an unbuilt log check, 6.7's debt 7 as paid in full) and now has a §7;
  6.9's debt 10 was struck though the `[dma]` line does not carry the INTID the debt names — the
  remainder is recorded; the consolidated debt bullet struck the part-paid 6.7 debt 7; the script's
  header did not list three things it misses (a `#[cfg(test)]` on a non-item swallows the live code
  behind it; a `FAIL` split across `concat!` pieces; libraries outside the walked trees), and its
  default root was the caller's repository, now the script's own. Left as found: four bare
  `is_err()` asserts in `fbcheck`'s flipped tests, each beside an `is_ok()` control (ruling 7); the
  `#error` naming `ENDPOINT_A` and `ENDPOINT_PM`, which no instruction uses — the spec says five,
  and the `.equ`s were as unused. The reviewer's own pass over both saved full-boot logs found,
  after `fb ok`, only printable bytes and line ends in the console stream, and 1,636 unrecognised
  lines in the `tick-trace` log; it also assembled `user_stub.S` both ways and found the four stubs'
  sections byte-identical.

## Rulings

| # | Ruling                                                                                       | By        | If wrong                                                                                         |
| - | -------------------------------------------------------------------------------------------- | --------- | ------------------------------------------------------------------------------------------------ |
| — | M1–M7, the spec's table                                                                      | user      | as the spec says                                                                                 |
| 1 | `[diag tty] virtio FAIL` is forbidden though TTY cannot print it                             | this plan | One marker line to delete, and the script's library rule to narrow                               |
| 2 | The script follows helper-assembled fragments and skips test-only code                       | subagent  | A fragment shape it does not know is silently a miss; its header lists the shapes                |
| 3 | "No stray byte" is proved by the dot-run count and the screen check, not a log parser        | this plan | A stray byte that never lands in a dot run or on a checked screen row goes unseen                |
| 4 | `--was-typed` and the lib's `typed` parameters are removed, not kept as no-ops               | subagent  | An outside caller breaks at once; none exists in the repo                                        |
| 5 | The stray-byte-before-the-banner reading (`scrolled=yes`) is pinned, not fixed               | subagent  | A false `scrolled=yes` from a log with junk right after `fb ok`; the fix is anchoring the stream |
| 6 | Two residual debts are recorded with no owner                                                | subagent  | They are read by nobody until someone names one; a line each                                     |
| 7 | The script's `#[cfg(test)]` skip is documented, not fixed; four test asserts stay `is_err()` | this plan | A `FAIL` behind a test-gated field or arm is missed silently until the skip is taught to stop    |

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

- **Task 1** (in `fa4de07`, `961a4dd`). The moved file ran unchanged under a small `init`: slots 20
  / 21 / 22 / 23, largest frame 1,808 bytes of the 64 KiB exec stack, and **no change to PM, VM or
  the kernel**. The move is its own commit so that `git log --follow` reaches the old history.
- **Task 2** (`961a4dd`). As the spec, with the rulings below. `dev.null ok n=35` became `n=33`.
- **Review of Tasks 1–2** (fresh reviewer, read-only). One finding the spec could not keep: PM's
  kill path does not wake a waiting parent, so B4's "`battery FAIL status=` otherwise" is silence
  for a kill under the wait. PM was not changed (chunk 8's scope names it); the spec's B4 and the
  comments were. Fixed in `1c3ae59`: `init`'s unprinted verdict for `0x4500`, `exec stack FAIL
  code=69` for a refused exec, an abandoned round losing `exec stack ok` and still printing `kbd
  wait`, `screendump.sh` polling to its ceiling on a screen that can no longer scroll.
- **Task 3** (`bc557d6`). Both `default` lists emptied. A bare flip failed 7 of PM's host tests,
  which use a seeded stub as their user process; ruling 7.
- **Task 4** (`93a7240`). Ten marker files. The stubs pair derived: eleven lines (the spec guessed
  ten; `[pf] proc=D far=` is the eleventh). The nothing-lost comparison: five old lines not carried
  — four fork-cycle lines recomputed, `dev.null n=35`. No head constant moved. One code change rode
  with it, two call sites passing constants so `derive-fail-markers.sh` could follow them.
- **Task 5** (`2c21c4e`). Readings in the tracker. The method changed (ruling 9).
- **Task 6** (no code). The record is the tracker's table. Rows 1, 4 and 9 did not go as predicted;
  row 4 produced three new required lines (`22ef175`), 269 → 272.
- **Task 7** (`86e66d1`, and the commit that adds this ledger).
- **Whole-branch review** (two fresh reviewers, one on the code diff and one on the documents, each
  given the diff and not the summary). Fixed in two commits.
  - *Code, `dec6d32`.* The reap loop's decision became a pure function, `classify`, with a host test
    for the case `1c3ae59` had fixed and nothing pinned — the first worker reaped by a round that is
    not its own still gets its verdict; the assert that claimed to pin it was tautological and is
    gone. **A defect:** `finish` could exit `BATTERY_PASS` after an abandoned round when no proof
    child was left, against its own doc; it now exits `ENDED_EARLY` (`end_status`, host-tested;
    ruling 14). `rotation_ok_line` got a derived buffer length and a max-value case. Each of the
    three new tests was watched failing against a broken version of what it pins. Comments made
    true: PM's orphan note, the trace heads' margins and which slots later rounds reuse in the
    common expected file, the stubs file's count of recomputed lines, three lines for a refused exec
    of the first worker, `screendump.sh`'s "nothing writes".
  - *Documents, the commit that adds this entry.* The spec rewritten to say what was built, with a
    §7 of corrections. Four rules given one home each, the other sites turned into pointers: what an
    unfed or untyped boot loses (Markers); the timeouts and readings (`ci.md`, and
    `build-and-boot.md` for the local figure); the typed look's gate (The typed look); the stubs
    boot (its command in `build-and-boot.md`, what its pair proves under Markers, what it does not
    cover under Prologue ordering). The fork-cycle bullet now says ten lines and gives each head's
    margin. Smaller corrections in the book (nineteen modules, three exec-only; the demo stubs out
    from under the battery) and the conventions.
  - *The flavour matrix*, which the tracker called mandatory and only the musl row of which had been
    run: SDK 272 of 272; musl 272 of 272 with the whole standing set re-taken (reboot 7, ramdisk
    272, stubs 125, the backend comparison, both screen verdicts, both captures); `worker` fallback
    256 of 272 — the sixteen C lines `ci.md` predicts and nothing else, every line this chunk added
    still printed, no forbidden line. No defect; ruling 3 is what makes the third row pass. The
    table is in the tracker.
- **A third, outside read** (Grok, read-only, at `99e4210`): no defect in the battery, `init`, PM's
  seeding or the feature plumbing; six wording findings, each checked against the source and fixed.
  The budget text called chunk 5's inferred 29 s a time the runner printed (it is a 22 s byte
  fraction plus an offset from another boot); the at-rest rate was written 17 calls a second where
  the samples give 14 to 20; the feeder settles once, not before each write; two of
  `screendump.sh`'s failure messages named the wrong look or said the rest line never appeared when
  it had; the reboot pair's header claimed a panic is always caught, where one after `persist gen=1`
  passes; and ruling 18's cost left out the un-resized script ceilings.

## Rulings

Made past the spec, each with what it costs if wrong. The spec's own table (B1–B11) stands beside
these.

1. **A kill under a waiting parent is left as silence** — PM is chunk 8's. *If wrong:* a faulting
   battery shows as `MISSING battery ok` with no line saying why; the fix is about ten lines in
   `drain_ksigs`.
2. **`BATTERY_PASS` (0x42) lives in `kernel-shared::execstack`** — a new public name in a published
   crate, off the frozen surface and out of the generated headers. *If wrong:* it ships in `0.3.0`;
   the alternative is two constants tied by a test.
3. **The rotation accepts `0x5A` from `hello` and `fileio`**, since a build with no C toolchain
   packs `worker` under their names; and the three exit-0 programs make a child killed *before* the
   wait pass the status check. *If wrong:* a wrong exit from a C program passes; their own console
   lines are the proof they ran.
4. **A child whose exec is refused exits `0x45`** instead of spinning, in both programs, and is
   reported by itself and by its parent: two lines for the battery under `init` or for a rotation
   child, and **three** for the rotation's first `worker`, whose `exec stack FAIL no-exec` stands
   between them. *If wrong:* two or three forbidden lines for one failure.
5. **`kbd wait` is withheld after an abandoned round**, and printed when the `/dev/hvc0` fork was
   refused. *If wrong:* a boot with a failed `wait` never finishes — beside a `rotation FAIL`.
6. **`screendump.sh` fails at once** on two unscrolled looks after `init: battery ok`. *If wrong:* a
   slow last repaint fails a good boot.
7. **PM's stub seeding is a runtime flag set from the feature**, not a `cfg`, so its host tests run
   in both configurations. *If wrong:* a dead loop in the stub-free PM; one `cfg` to revert.
8. **The stubs pair is eleven lines, the boot 90 s, unfed** (B2 said 180 s). `[idle] wake ok` is
   forbidden there. *If wrong:* a stubs-on boot that hangs after D's exit passes CI.
9. **The budget is read in wall-clock seconds**, and CI's timeouts are 180 / 90 / 180 / 90 s with
   `timeout-minutes` 60 — 7x and 11x local, set with no reading from the runner. *If too low:* red
   runs with the tail of the markers missing; *if too high:* minutes per run.
10. **Three slot lines were added so mutation 4 bites.** *If wrong:* a change to the fork order owes
    three more recomputed lines.
11. **Rest is not gated.** A PID 1 that spins passes every check (mutation 6). *If wrong:* a busy
    loop at the end of the boot reaches `main`; a CI step comparing the last `[ipc N]` closes it.
12. **`ROOTFS_*_TEXT` still says "by init"** and `fbcheck`'s fixtures still say `minix.rs init:` —
    their lengths are in markers and tests. *If wrong:* cosmetic.
13. **`README.md`'s `timeout 8` was left alone.** *If wrong:* a first-time reader sees no kernel
    output.
14. **After an abandoned round the battery never exits `BATTERY_PASS`** (whole-branch review). With
    no proof child left to wait for it exits `ENDED_EARLY` and `init` prints `battery FAIL
    status=0x100`; with the `read(0)` child alive it stays blocked, as before. No new line says
    "abandoned": the round's own `rotation FAIL … wait` has already failed the boot. *If wrong:* a
    boot that already carries a forbidden line carries a second one; and if a failed `wait` is ever
    legitimate, the battery reports a failure it could have survived.
15. **The trace heads stay at six with no margin for forks** (whole-branch review). Six forks are
    asserted and `FORK_TRACE_HEAD` is 6; the first worker's exit can be the sixth of a stubs-on boot
    and `EXIT_TRACE_HEAD` is 6. The rule is written down, in the common expected file and under
    Markers, instead of the constants being raised. *If wrong:* the next fork added before the
    rotation makes `child_nr=25` `MISSING`, and one more child able to exit before the first worker
    does can lose `SYS_EXIT … nr=23` on a stubs-on boot; the fix is one constant each.
16. **PM's orphan handling was documented, not changed.** A battery that ends early leaves the
    abandoned round's children as zombies nobody reaps, each holding a fork slot. *If wrong:* a
    failed boot also leaks up to four slots — on a boot that is already red. Chunk 8 lists
    reparenting out of scope and leaves it to chunk 10.
17. **The book keeps its walk-through of the typing script's stages.** The one-home pass turned the
    book's lists of host-helped lines and its restatement of the gate in the drivers chapter into
    pointers, and left the build chapter's stage-by-stage description, which describes how the
    script works. *If wrong:* one description in the book that can drift from The typed look;
    shorten it to a pointer.
18. **The tool scripts' headers and `ci.yml`'s comments still quote "about 25 s" and the timeouts.**
    They are the scripts' own records of why their defaults are what they are; only the conventions
    were deduplicated. *If wrong:* five more places to edit when the budget moves. The ceilings are
    code too, and were not re-sized: `SCREENDUMP_CEILING` defaults to 1300 s and
    `FEED_CONSOLE_CEILING` to 1800 s, so a hand run whose guest never prints the awaited line waits
    21 or 30 minutes (CI's `timeout` ends both sooner).

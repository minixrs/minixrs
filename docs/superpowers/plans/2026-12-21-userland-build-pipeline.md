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
  required line inside its trace's head on every boot — six forks, six execs, seven exits since Task
  3 raised `EXIT_TRACE_HEAD`), `exit_is_expected` for a `may_be_worker` target, first-occurrence
  ownership of existing markers, the host tests that destructure `ROTATION`.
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

Every number here was read from a built file or a boot log of this branch, on one dev machine, QEMU
11.0.3, `nightly-2026-12-13`, on 2026-12-21 and 2026-12-22. Sizes are in bytes.

**Task 1 — the pipeline (`c4b2b97`).** `C_PROGRAMS`, directory sources, the object loop,
`userland/c-program.ld`, the stripped install, the ceiling over installed bytes, the builtins rlib
from cargo's report; two programs still.

- Installed and linked sizes, musl: `hello` 128,536 of 236,472, `fileio` 152,872 of 266,048. A fed,
  typed musl disk boot passed with `len=` at the stripped sizes.
- The flavour decision, the warnings and the fallback were proved by the three builds. `c_sources`
  runs in every flavour, the fallback included (ruling 11).
- **A failing nested build's diagnostics reach the terminal** — observed, not argued: a type error
  injected into `worker` surfaced as rustc's own `error[E0308]` and then the build script's
  `building minixrs-worker (server ELF) failed`; the file was restored from a scratchpad snapshot.
- `HelloFlavor` kept its name (ruling 14).

**Task 2 — the image (`380ac1b`).** 512 blocks and 256 inodes, and what follows.

- The inode table is four blocks (4..=7), the first data zone 8 (was 6), the tail block 511. The
  disk is 77,824 sectors, 38 MiB; the root partition still starts at LBA 71680 and is 4096 sectors;
  the backup GPT is at 77791..=77823.
- Free zones in the built image, before `args` existed: 412 musl, 463 SDK, 476 fallback; 181 free
  inodes. All under the 512 probes, so the leak probe is not vacuous in any flavour.
- The kernel ELF grew by exactly the image's 1 MiB: 4,254,384 to 5,302,960.
- **`mkfs-mfs`'s `TooBig` test broke for a real reason**: its two 600 KB files fit a 2 MiB image. It
  now sizes them from the constant (ruling 9). The spec did not foresee it.
- `fileio`'s `PAST_EOF` had to move (ruling 6), and `driver-rt`'s and `virtio-blk`'s GPT fixtures
  model the real disk, so they moved with it (ruling 7).

**Task 3 — `args` (`174264b`).** Two source files, the third table row, the fifth rotation entry.

- Installed and linked: musl 128,280 of 235,984; SDK 37,904 of 50,176. With it the musl image has
  379 free zones and 180 free inodes (recounted from the tip's `rootfs.img`). The fallback's has 472
  and 180 (recounted in the fix round below); the SDK's was not recounted after `args`.
- `rotation ok rounds=3 n=15`; fork slots 20 (the battery), 21–22 (the proof children), 23–27 (the
  round's five): eight of twelve at the widest point. Marker totals from the files: 150 expected and
  113 forbidden common, 8 and 5 per backend, so 276 for each full boot; 7 for the reboot; 125 for
  the stubs boot.
- **The first line arrived in pieces.** On the program's first boots another process's text stood
  between `argv[0]=args` and its newline in five runs of six: musl's stdout is line buffered here,
  `printf` sent the newline as a second iovec, and the fork's `writev` is one `VFS_WRITE` per iovec.
  `args` now makes stdout fully buffered and flushes once (ruling 4).
- **One traced `SYS_EXEC name=args` line a boot, not three.** The battery's exec and the first
  round's five fill `EXEC_TRACE_HEAD` (6) exactly; rounds two and three are past it (ruling 3).
- **`EXIT_TRACE_HEAD` 6 → 7** (ruling 2), a kernel constant the spec did not name.
- The kernel ELF on the tip is 5,302,944.

**Task 4 — the definition of done (no commit).** Musl flavour unless said.

| Boot                                | Checks                           | `battery ok` at          |
| ----------------------------------- | -------------------------------- | ------------------------ |
| disk, fed and typed (four boots)    | 276 of 276                       | 24.9, 25.0, 25.4, 24.6 s |
| ramdisk, fed and typed              | 276 of 276                       | 24.7 s                   |
| reboot                              | 7 of 7                           | —                        |
| stubs (`--features boot-stubs`)     | 125 of 125                       | —                        |
| SDK flavour, disk, fed and typed    | 276 of 276                       | 22.5 s                   |
| stubs-on full boot, hand-run, 600 s | `disk`: 275 of 276; `stubs`: 125 | 421.3 s                  |
| merge base `32db592`, disk (three)  | 272 of 272                       | 24.6, 24.6, 24.6 s       |

The stubs-on full boot's one failing `disk` check is `MISSING [idle] wake ok`, as documented for a
boot with the stubs on; the same boot read 364.6 s on 2026-12-20, with four programs in the
rotation. The budget did not move and no timeout changed. The `fs.leak` phase went from about 0.05 s
(256 probes) to about 0.11 s (512), by the host's arrival times. Both screen verdicts passed at look
1 on the boots that were typed. The sysroot-absent fallback was **built** (its warning lists three
names) and not booted in this task; the fix round below booted it.

The first worker's exit — the line `EXIT_TRACE_HEAD` was raised for — was the second traced exit of
every default boot read (behind `bigprog`'s) and the fourth of the stubs-on full boot (behind stub
D's, the `/dev/hvc0` child's and `bigprog`'s). The seventh-at-worst case was not observed.

| # | Mutation                                                 | Observed                                                                                                                                                                                                             |
| - | -------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1 | `print.c`: one table entry 13 → 14                       | only `MISSING minix.rs args: two-file ok sum=350`; the log has `sum=357` three times                                                                                                                                 |
| 2 | a 600 KiB initialised array in `args`, musl              | build panic: `args installs at 742680 bytes stripped (850448 bytes unstripped), past VFS's staging buffer, callnr::VFS_EXEC_MAX (524288)` — the wording of that day; reworded and re-observed in the fix round below |
| 3 | the same, SDK flavour                                    | build panic: `652304 bytes stripped (664640 bytes unstripped)` (that day's wording too); nothing written under the SDK prefix                                                                                        |
| 4 | strip with `--remove-section=.note.minixrs.ident`        | build panic: `hello: missing/bad minixrs brand: MissingBrand` — the first row, so not per program                                                                                                                    |
| 5 | the cargo message match broken                           | build panic: `the nested build of minixrs-vm reported no single compiler_builtins rlib`; no fallback                                                                                                                 |
| 6 | a bogus `target/args/zzz.o` left in the output directory | **nothing moves**, by design: the link line is this run's sources                                                                                                                                                    |
| 7 | a new `userland/args/extra.c`                            | the build re-runs and the symbol is in the ELF; gone again when the file is removed                                                                                                                                  |
| 8 | a decoy rlib sorting last in the builtins directory      | the link still took the reported `63b47abd…` rlib                                                                                                                                                                    |

Every run-locally gate of `ci.md` exited 0 on the tip: `cargo fmt`, clippy on the workspace, MFS's
server, the kernel and the kernel with `boot-stubs`, `cargo doc` for the five published crates,
`cargo test --workspace --exclude minixrs-kernel` (1678 passed), `check-dco`, `dprint check`,
`check-md-links`, `derive-fail-markers`, the scripts' self-tests and the `c-headers` check.

**Task 5 — documentation, trackers, the sweep.** The spec was amended with what implementation found
(its §7), and its operative paragraphs rewritten. The sweep found three kinds of stale text the
earlier tasks had left: sizes of the installed C programs quoted as the linked ones (`~200 KB`,
`~236 KB`, `~46 KB`) in conventions, the book, four code comments and the marker commentary; the two
C programs named where there are now three; and the fallback bullet's count of missing lines.
`tools/check-netdump.py`'s self-test has 20 cases where `ci.md` said 19 — not this branch's doing,
corrected in passing. Not written anywhere, because no log of this branch holds it: the ESP's free
cluster count.

**The whole-branch review and its fix round (2026-12-22; `fcfacf2`, `fix(prep): whole-branch review,
code (chunk 7)`, and `docs(prep): whole-branch review, documents (chunk 7)`).** A fresh reviewer,
given the diff, found no blocker. What it found, and what was done:

- **Row 3 of the three-boot matrix had been built and not booted, on a branch that rewrote the
  fallback.** Booted now: `target/musl-sysroot/.stamp` moved aside, the build's warning ``no C
  toolchain for the C programs (hello, fileio, args); packing `worker` under each name``, then a
  fed, typed disk boot. `check-boot-log.sh disk`: 276 checked, **18 `MISSING`, 0 `FORBIDDEN`** —
  `hello`'s five, `fileio`'s ten, `args`'s two and `[diag vfs] pm-exit reset closed=1`, exactly the
  list in [`ci.md`](../../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage), which had been
  counted from the marker file and is now an observation. `len=14904` (the `worker` ELF's size) on
  the `name=hello`, `name=fileio` and `name=args` `src=grant` lines; `rotation ok rounds=3 n=15`;
  `fs.leak ok n=512` with 472 free zones and 180 free inodes in the image; `battery ok` at 25.2 s;
  the dumper exited 0 with both verdicts at look 1. The stamp was put back with `mv` (same 120
  bytes, same mtime, same SHA-1) and the musl build after it installed 128,536 / 152,872 / 128,280.
  No code defect and no document contradicted.
- **Comments the branch had falsified.** `do_exec.rs` and `do_fork.rs` each said its trace had "the
  same cadence" as `do_exit`'s, whose head became 7; both now say what is true and carry the note
  `do_exit.rs` already had — the head is exactly full, and what raises it. The book and the
  battery's doc comment said the trace records the rotation's fork order and shows slot recycling as
  fork/exec/exit triples; with heads of 6, 6 and 7 it shows forks into 20–25, execs of 20 and 23–27,
  and no fork or exec of rounds two and three. They now say so, and name what does prove recycling:
  the `ok` line, since fifteen forks cannot succeed in a pool of twelve slots unless slots come
  back. (In all seven logs read — four musl disk, one ramdisk, the SDK's and the fallback's — the
  sixth and seventh traced exits are `nr=25` and `nr=23` a second time.)
- **Stale live text:** the ramdisk pre-map's "255 leaked frames" in `kernel.md` (511, as the code
  comment says); "`worker` as `hello`" in the marker commentary, `external/README.md` and `ci.yml`'s
  comment (every C program's name); "two musl programs" (three); "the plan's disk" in two
  `virtio-blk` test comments; "DS first" in the book, the marker commentary and `build.rs`'s own
  comment, where the array's first row is `vm`.
- **`kernel/build.rs`:** rulings 16–18; the brand gate's comment said one thing twice; the ceiling's
  panic said "bytes stripped" of the unstripped fallback and now reads `<name> installs at <n> bytes
  (stripped from <m> bytes)` or ``(the `worker` fallback, installed as built)``; the builtins scan's
  doc comment names the JSON-escaped characters it does not unescape.
- **Carried, not fixed** (ruling 19): the SDK's image base.

| # | Mutation of the fix round                                             | Observed                                                                                                                                              |
| - | --------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1 | a garbage `userland/args/._junk.c`                                    | the build re-runs and succeeds, `args` still 128,280; with the dotfile skip disabled the same file is `clang failed to compile …/._junk.c`            |
| 2 | the `args` row renamed `release`                                      | build panic: ``the `C_PROGRAMS` row named `release` cannot be built: its output directory is `target/release/` …``, before any program is built       |
| 3 | a 600 KiB initialised array in `args`, musl (mutation 2 above, again) | build panic: ``args installs at 742680 bytes (stripped from 850448 bytes), past VFS's staging buffer, `callnr::VFS_EXEC_MAX` (524288)``               |
| 4 | none — the agreement check of ruling 18, on real builds               | eighteen nested builds agreed in the default build and again with `--features boot-stubs` (PM built with the feature); a disagreement was not induced |

## Rulings

Made on the user's behalf beyond the spec's R1–R6. R7 is in the spec's table; the rest were made
during implementation.

| #  | Ruling                                                                                                          | Why                                                                                                                              | If wrong                                                                                                                       |
| -- | --------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| 1  | `args` is a fifth `ROTATION` entry (R7; the chat design said "exec'd once")                                     | One code path for every exec'd program; three execs through the whole chain                                                      | Remove one array entry and recompute the same markers                                                                          |
| 2  | `EXIT_TRACE_HEAD` 6 → 7, a kernel constant                                                                      | `args` is a fourth child that can exit ahead of the first worker, whose exit is required; worst case by argument, never observed | One constant and two comments back; every boot prints one more `SYS_EXIT` line meanwhile                                       |
| 3  | `EXEC_TRACE_HEAD` stays 6, with zero margin                                                                     | The battery's exec and the round's five fill it exactly, on every boot, because a round is reaped before the next                | The next exec added ahead of the round's last loses a required line until the constant is raised; the alternative was 7 now    |
| 4  | `args` calls `setvbuf(stdout, NULL, _IOFBF, 0)`                                                                 | Its first line left as two writes and another process's text landed between them in five boots of six                            | The program no longer shows musl's default buffering; delete the call and accept a split line                                  |
| 5  | `args` has no `FAIL` line; the `sum=350` marker is the check                                                    | A comparison in `main.c` would put the table's content in both files                                                             | A wrong sum is a `MISSING` line, not a `FORBIDDEN` one — the same failing boot, a less direct message                          |
| 6  | `fileio`'s `PAST_EOF` is `1 << 21`                                                                              | It must be past the end of any file the image can hold, and the image doubled                                                    | One literal; the probe would have read inside a possible file                                                                  |
| 7  | `driver-rt`'s `gpt.rs` and `virtio-blk`'s fixtures moved to the new disk size                                   | They model the real disk, and a fixture of the old one would pass while describing nothing                                       | Fixture literals only                                                                                                          |
| 8  | MFS's layout test takes the two constants as its inputs; the expected layout stays literal                      | It then describes the image the build makes, not a copy of its numbers                                                           | A resize fails the test until its literals are recomputed by hand — which is the intent                                        |
| 9  | `mkfs-mfs`'s `TooBig` test sizes its files as three fifths of the image                                         | Two 600 KB files fit 2 MiB, so the test had stopped testing                                                                      | One test                                                                                                                       |
| 10 | The `worker` fallback is installed unstripped                                                                   | Cargo built it; nothing here links it, and it is 15 KB                                                                           | The fallback's installed bytes are not what `llvm-strip` would leave — no marker reads the difference                          |
| 11 | `c_sources` runs in every flavour, so an empty program directory panics even with no C toolchain                | The directory is watched and a misspelt row is refused whichever toolchain is present                                            | A fallback build needs the sources present; one call to move                                                                   |
| 12 | `-I userland/<name>` is on the SDK call too                                                                     | Both flavours must build the same program; `args` has a header                                                                   | One flag added back to a command whose absences are its point — the tooling rule says to question it                           |
| 13 | Two different `compiler_builtins` rlibs in one nested build's report is a panic                                 | It is not a choice a build script should make                                                                                    | A build that legitimately reports two fails until the match is taught which                                                    |
| 14 | `HelloFlavor` keeps its name                                                                                    | A rename touches `ci.md`'s table and every reader's memory for no behaviour                                                      | A rename later; the name says `hello` and means every C program                                                                |
| 15 | `worker`'s `ARGV0_NAMES` gained `args`                                                                          | The fallback execs `worker` under that name, and an unknown name prints the forbidden `stack FAIL`                               | One array entry; every new row owes the same                                                                                   |
| 16 | A `C_PROGRAMS` name that is a directory cargo or the build owns under `target/` is a build panic (review round) | `target/<name>/` is the documented output directory, and a row named `release` or `musl-sysroot` would write into someone else's | A program wanting a listed name is refused until the list or the name changes; `musl-build` was added beyond the review's list |
| 17 | `c_sources` skips file names beginning with `.` (review round)                                                  | An AppleDouble `._main.c` or an editor's temporary ends in `.c` and is not C                                                     | A source deliberately named `.x.c` is silently not built — and a directory holding only such files panics as empty             |
| 18 | Nested builds that report different `compiler_builtins` rlibs are a build panic (review round)                  | "Every build reports the same file" was asserted in a comment and the last report kept; now the link's rlib is every server's    | A toolchain or feature set that legitimately gives two crates two rlibs fails the build until the check is taught which        |
| 19 | The SDK's image base is carried, not fixed (review round)                                                       | The SDK boot passes; re-deriving the chapter needs the installed SDK's driver read, which is tooling's                           | The book and `build_c_sdk`'s comment stay wrong about the SDK until chunk 8's hand-off — a reader is misled, no boot is        |

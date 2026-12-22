# Pre-Phase-7 chunk 7 — the userland build pipeline

**Status:** approved 2026-12-21 (the design and rulings R1–R6, in chat); amended 2026-12-22 with
what implementation found ([§7](#7-corrections-found-in-implementation)). **Phase file:**
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-7-userland-build-pipeline). **Branch:**
`chore/phase-7-prep-chunk-7`.

**Goal:** adding a C program is a directory and one table row, a program may have several source
files, and what is installed on the root filesystem is small enough that a multi-call coreutils fits
the exec ceiling with room to spare.

## 1. What exists, and what this chunk changes

Read in the source on 2026-12-21 at `32db592`.

**Two programs, by name.** `kernel/build.rs` calls `build_c_program(workspace, "hello")` and `(…,
"fileio")`, matches on the pair to pick one flavour, reports both names in its warnings, loops over
a two-element array for the brand and ceiling checks, and hands `build_rootfs` two byte slices. Each
program is exactly `userland/<name>/<name>.c`; the musl flavour compiles that one file and links one
object.

**Two linker scripts that are one.** `hello.ld` and `fileio.ld` are identical from `OUTPUT_FORMAT`
down (checked with `diff`); only the header comments differ.

**What is installed is unstripped.** Measured today, musl flavour, `nightly-2026-12-13`, linked in a
scratch directory with the flags `build_c_musl` uses; `cu` is a 37-applet multi-call stand-in
written for this measurement (`ls -l`, `grep` on `regcomp`, `sort`, `date`, `printf %f`, `xargs`…):

| Program           | Unstripped | `llvm-strip --strip-all` |
| ----------------- | ---------- | ------------------------ |
| `hello`           | 236,472    | 128,536                  |
| `fileio`          | 266,048    | 152,872                  |
| `cu`              | 374,056    | 236,208                  |
| `cu`, SDK flavour | 187,320    | 140,808                  |

A stripped image keeps `.note.minixrs.ident` (it is in the read-only `PT_LOAD`) and all three
`PT_LOAD`s. The stripped multi-call binary is 45% of `VFS_EXEC_MAX` (512 KiB); 37 applets cost about
108 KB more than `hello` alone, against roughly 130 KB each as separate binaries.

**The image is 1 MiB and 128 inodes**, fixed. `RAMDISK_WINDOW_SIZE` (4 MiB) and MFS's
single-indirect file limit bound it from above while the ramdisk root exists.

**`find_compiler_builtins` guesses.** It globs the nested build directory and takes the rlib whose
hash sorts last. Two sit there today (2026-10-01's and 2026-12-13's); the right one sorts last by
luck. The nested cargo names the file it used: `--message-format=json` prints a `compiler-artifact`
message for `compiler_builtins` with its `filenames`, fresh or not (checked today).

**What changes.** One table of C programs; sources by directory; one shared linker script; a
stripped copy installed and the unstripped one kept; the builtins rlib taken from cargo's own
report; the image at 2 MiB and 256 inodes; a third program, `args`, of two source files, on the root
filesystem and in the battery's rotation.

## 2. Decisions

### U1 — programs are a table in `kernel/build.rs`; sources are the directory (R4)

`const C_PROGRAMS: &[CProgram]`, each row a `name` and an `install` path (a `kernel_shared::rootfs`
constant). A program's sources are every `*.c` directly in `userland/<name>/`, sorted by file name;
the directory is watched with `rerun-if-changed`, and it is on the include path (`-I`) so a program
may carry its own headers. No `*.c` there is a panic naming the directory.

Everything that named `hello` and `fileio` iterates the table: the flavour decision (still made
once, by presence, before any program is built), the SDK and `worker` warnings (which list the
table's names), the brand gate, the ceiling check, and `build_rootfs`, which takes the built list.
The `worker` fallback packs `worker` under every row's install path.

*Rejected:* a checked-in manifest file. `build.rs` has no parser for one, a TOML crate would be the
lockfile's second third-party package, and a build script has nowhere to host-test a hand-rolled
parser.

### U2 — multi-file builds: an object per source, one link

Musl flavour: each source compiles to `target/<name>/<stem>.o`, and one `rust-lld` line takes them
all, in sorted order, where the single object stood. SDK flavour: still **one** driver call, with
every source on it. Nothing else about either command changes.

### U3 — one linker script, `userland/c-program.ld`

`hello.ld` and `fileio.ld` are deleted for one shared script (the body they already share, with a
header that names no program). The musl flavour is its only user. `build-and-boot.md`'s `_end` rule
moves to the one file.

### U4 — the installed ELF is stripped; the linked one is kept (R1)

Each flavour links to `target/<name>/<name>` as today — unstripped, for `llvm-nm` and
`llvm-objdump`. `build.rs` then writes `target/<name>/<name>.stripped` with the pinned toolchain's
`llvm-strip --strip-all` (`rustlib_bin`, as `rust-lld` is found; `llvm-tools` is already a pinned
component) and it is **those** bytes that are brand-checked, measured against the ceiling and
installed. One strip tool for both flavours, so the SDK prefix is still never written to and the two
flavours' installed files differ only by toolchain.

`VFS_EXEC_MAX` stays 512 KiB and stops being a stopgap: its doc comment records the measurement and
that it bounds the **installed** (stripped) file. The streaming loader stays deferred, with a named
trigger: a stripped program within sight of the ceiling.

*Rejected:* raising the stage buffer (a `.bss` cost in VFS for the whole run, to hold symbol tables
nothing reads); the streaming loader now (the measurement says nothing needs it yet).

### U5 — an oversized program fails the build, naming the ceiling

The existing assertion, now over every row and over the stripped bytes; its message names the
program, both sizes and `callnr::VFS_EXEC_MAX`. It is proved by mutation, not by a standing fixture.

A program whose *memory* image passes `MAX_IMAGE_BYTES` (a large `.bss`) is still refused at exec,
at boot (R6): only the file's size is checked at build.

### U6 — the builtins rlib comes from cargo's report

`build_server` runs its nested build with `--message-format=json-render-diagnostics`, so human
diagnostics still reach the terminal, and scans stdout for the `compiler-artifact` message whose
target name is `compiler_builtins`, taking the `.rlib` among its `filenames`. The path from the last
nested build is what `build_c_musl` links. No message, or a path that is not a file, is a panic; the
directory glob is deleted. Parsed by string search on the one line — no JSON crate.

### U7 — the image is 512 blocks (2 MiB) and 256 inodes, still fixed (R2, R3)

`ROOTFS_IMAGE_BLOCKS` 256 → 512 and `ROOTFS_NINODES` 128 → 256, in one move, so the layout fixtures
and the size markers change once. The image stays a constant rather than sized from its contents,
for the reason its doc comment gives: a content-sized image would make every size marker differ by
flavour.

Budget, stripped musl: `hello` 129 KB + `fileio` 153 KB + `args` 128 KB (128,280 bytes as built) + a
multi-call coreutils 236–400 KB + a shell ~250 KB + the fixtures ~80 KB ≈ 1.0–1.2 MiB of 2 MiB.

What follows from the two constants, all in this PR: the disk grows 1 MiB (`capacity=`), every
`blocks=256` and `len=1048576 pages=256` marker, mkfs's layout tests, the battery's
`ROOTFS_LEAK_PROBES == 256` assertion (the probe count follows the block count: 512 failing writes),
and anything else found by grepping the old numbers. Three things that grep found: `fileio`'s
past-end-of-file seek (`1 << 20`, now `1 << 21`), the GPT fixtures of `driver-rt` and `virtio-blk`,
which model the real disk, and mkfs's `TooBig` test, whose two 600 KB files fit a 2 MiB image and
are now sized from the constant. The inode table grows from two blocks to four, so every zone number
in the image moves by two — and no marker moves for it, because none carries a zone or inode number.

*Rejected:* 4 MiB (the ramdisk window's limit, with nothing left over, and four times the leak
probe); sizing from the manifest.

### U8 — the root filesystem stays one level deep (R5)

`split_path` is unchanged. Phase 7's layout is `/bin` and `/etc` (`/dev` is not on disk); lifting
the rule is one function and its tests when a slice needs it.

### U9 — the third program is `args`, and it joins the rotation

`userland/args/`: `main.c`, `print.c`, `print.h`. `main` prints its argument vector through a
function in `print.c`, and a second line whose number can only come from both files — `print.c`
holds a table, `main.c` holds the multiplier:

```text
minix.rs args: argc=1 argv[0]=args
minix.rs args: two-file ok sum=350
```

The program compares the sum with nothing — a comparison would put the table's content in `main.c`
too — so it has no `FAIL` line: the marker asserts the whole number, and a wrong sum is that marker
going missing. It makes stdout fully buffered before it prints (`setvbuf(stdout, NULL, _IOFBF, 0)`)
and flushes once, so both lines leave in one write: line buffered, `printf` sent the first line's
newline as a second write and another process's text landed between the two.

Installed at `/bin/args` (`ROOTFS_ARGS_PATH`), exits 0, and is the battery's **fifth** `ROTATION`
entry (`may_be_worker: true`), so it is exec'd three times through the whole exec-from-FS chain like
`hello`. The rotation's children go from 12 to 15, its `ok` line and the fork-slot markers are
recomputed, and the live processes at the widest point go from 7 to 8 of 12 fork slots. Chunk 8 has
a ready program for its three-argument proof.

**The kernel's trace heads.** The fork-cycle markers are printed only inside each trace's head, and
a fifth child of the round moves two of the three. `EXEC_TRACE_HEAD` stays 6 and is now exactly
full: the battery's exec and the first round's five. So a boot traces **one** `SYS_EXEC … name=args`
line, the first round's, not three. `EXIT_TRACE_HEAD` goes **6 → 7**: the first worker's exit is a
required line, and `args` is a fourth child of the round that can exit ahead of it, with the
`/dev/hvc0` proof child and, on a stubs boot, stub D. That is a worst case by construction; it was
not observed.

*Rejected:* a one-off fork outside the rotation — a second code path for the same thing.

## 3. Verification

| Behaviour                                     | Proof                                                                                                                                                                                 |
| --------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Both flavours build every row                 | `MINIXRS_SDK=/nonexistent cargo kernel-aarch64` and the SDK build; the SDK warning lists three names                                                                                  |
| A two-file program links and runs             | `minix.rs args: two-file ok sum=350` required in `tests/qemu-boot.expected`; mutation: change one of `print.c`'s table entries → the sum moves and the line is `MISSING`              |
| `args` came off the filesystem, three times   | `name=args src=grant entry=` and `[ksys SYS_EXEC] target=27 name=args`, traced once (the first round's); the three execs by the rotation's `ok` line at `n=15`                        |
| The installed file is the stripped one        | the exec'd `len=` in the boot log equals `target/<name>/<name>.stripped`'s size, for each program; `llvm-readobj --sections` shows no `.symtab`; the unstripped file still has one    |
| The brand survives the strip                  | the pack-time `scan_brand` runs on the stripped bytes; mutation: strip with `--remove-section=.note.minixrs.ident` → build panics, naming the table's first row (`hello`)             |
| An oversized program fails the build          | mutation: a 600 KB initialised array in `args` → the build panics naming `VFS_EXEC_MAX`, in both flavours                                                                             |
| The builtins rlib is the one cargo used       | with two rlibs in the directory the build links the reported one (print the path once, by hand); mutation: break the message match → panic, not a guess                               |
| The image is 512 blocks / 256 inodes          | mkfs and mkimage host tests; `blocks=512` in the mount, driver and partition markers; `capacity=` on the disk boots                                                                   |
| The leak probe still exhausts a pre-fix image | `build.rs`'s `free < ROOTFS_LEAK_PROBES` assertion, unchanged in form                                                                                                                 |
| Nothing regressed                             | the four boots of the definition of done in the musl flavour, the screen check on both full boots, `diff-backends.sh`, and a fed, typed SDK-flavour disk boot (the three-boot matrix) |
| The boot budget                               | last required marker in wall-clock seconds, this branch against the merge base the same day, as `ci.md` prescribes                                                                    |

## 4. Documentation owed in the same PR

- [`phase-7-prep.md`](../../plans/phase-7-prep.md): chunk 7's record (what was measured, what was
  decided), the Capacity table's `VFS_EXEC_MAX` and image rows, the carried exec-ceiling item, and
  the box; [`plan.md`](../../plan.md)'s box.
- [`build-and-boot.md`](../../conventions/build-and-boot.md): the C-program paragraphs (table,
  directory sources, the shared script, stripped and unstripped outputs, sizes), `capacity=`.
- [`servers-and-drivers.md`](../../conventions/servers-and-drivers.md) and
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md): wherever the rotation's four
  programs, `n=12`, the image size or the two C programs are named.
- [`ci.md`](../../conventions/ci.md): the budget reading, if it moved.
- `book/`: every chapter naming the rotation, the C programs, the image size or the exec ceiling,
  read end to end.
- The marker files' commentary, all ten.

## 5. Rulings to check

| #  | Ruling                                                                                                         | If wrong                                              |
| -- | -------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------- |
| R1 | Strip the installed ELFs; `VFS_EXEC_MAX` stays 512 KiB; no streaming loader                                    | One constant to raise later; no ABI change now        |
| R2 | The image is a fixed 512 blocks                                                                                | One constant plus the marker literals                 |
| R3 | 256 inodes, in the same move                                                                                   | A second fixture move in a Phase 7 slice              |
| R4 | A table in `build.rs`, sources by directory                                                                    | A small refactor to a manifest file                   |
| R5 | The rootfs stays one level deep                                                                                | One function and its tests                            |
| R6 | A `.bss`-heavy image past `MAX_IMAGE_BYTES` is refused at boot, not at build                                   | Found at the first boot of such a program             |
| R7 | `args` is the third program and a fifth rotation entry (not in the chat design: the design said "exec'd once") | Remove one array entry and recompute the same markers |

## 6. Out of scope

A Rust `std` port; dynamic linking; a deeper rootfs tree; hard links in `mkfs-mfs`; the streaming
exec loader; the ramdisk ruling (chunk 9); arguments to `exec` (chunk 8).

## 7. Corrections found in implementation

Added 2026-12-22. Each is also written into the paragraph it corrects, above; this list is what
changed between the approved text and the code. The plan's ledger has the readings and the rulings.

- **`args` is 128,280 bytes stripped** in the musl flavour, not "~125 KB" (U7's budget).
- **No marker moved for the inode-table shift.** The table went from two blocks to four and every
  zone number moved; no marker carries a zone or an inode number (U7).
- **`mkfs-mfs`'s `TooBig` test broke for a real reason**, which the list of what follows from the
  two constants did not have: its two 600 KB files fit the larger image (U7). So did `fileio`'s
  past-end-of-file seek and two crates' GPT fixtures.
- **One traced `SYS_EXEC … name=args` line a boot, not three.** `EXEC_TRACE_HEAD` is six calls and
  the battery's exec with the first round's five fill it (U9, §3).
- **A kernel constant changed**, which the spec did not name: `EXIT_TRACE_HEAD` 6 → 7 (U9). The
  worst case it covers is argued from construction and was not observed in any boot.
- **`args` sets its own buffering**, and has no `FAIL` line (U9).
- **§3's two-file mutation was "change an entry", not "drop the table entry"**: 13 → 14 gave
  `sum=357`.
- **§3's brand mutation names `hello`.** The strip is one function for every row, so a strip that
  loses the note fails on the table's first program; the gate cannot be shown per program that way.

# Pre-Phase-7 chunk 4 — the marker-file pass, and the per-tick byte off the console

**Status:** approved 2026-12-19. **Phase file:**
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-4-marker-file-pass-and-the-per-tick-byte-off-the-console).
**Branch:** `chore/phase-7-prep-chunk-4`.

**Goal:** pay four marker debts in one PR, before chunk 6 moves a hundred markers out of `init`, so
that move is checked by files that are already honest: forbid the `FAIL` lines nothing forbids,
require `[dma] vnet`, take the kernel's per-tick byte off the serial line, and tie `user_stub.S`'s
endpoints to `com.rs`.

**Debts paid** (by [the Phase 6 list](../../plans/phase-6-virtio.md#open-debts-at-phase-6s-close)'s
slice-and-number): 6.4 debt 6; 6.9 debt 10; 6.7 debt 7 (in part — §7) and debt 12; 6.8 debts 12 and
20; 6.10's `user_stub.S` debt.

## 1. What exists, and what this chunk changes

Read in the source on 2026-12-19 at `b1c30dc`.

**Unforbidden `FAIL` lines.** A sweep of every `"…FAIL` string literal under `servers/`, `drivers/`,
`fs/`, `userland/init` and `kernel/src`, cut at its first `{` and matched with `grep -F` against the
three forbidden files a full boot reads, finds **27 families printed by code and forbidden nowhere**
— 29 by the script this design then built; §7 has the two it missed — (the phase file said "about
thirty"):

| Crate            | Families | Unforbidden | Which                                                                                                         |
| ---------------- | -------: | ----------: | ------------------------------------------------------------------------------------------------------------- |
| `servers/pm`     |        6 |           5 | `copy`, `exec.vm`, `grant.deny`, `magic`, `vfs.ds`                                                            |
| `servers/vfs`    |       13 |           9 | `cdev.deny`, `cdev.ds`, `cdev.short`, `cdev.write`, `exec.stage`, `fs.deny`, `fs.ds`, `fs.mount`, `mem.ds`    |
| `fs/mfs`         |        8 |           6 | `bdev.deny`, `bdev.ds`, `bdev.tail`, `fs.indirect`, `fs.selfcheck`, `mount`                                   |
| `drivers/memory` |        1 |           1 | `ramdisk`                                                                                                     |
| `userland/init`  |       17 |           6 | `exec.deny`, `fs.fd`, `fs.read`, `open.deny`, `vfs.deny`, `vfs.long`                                          |
| every other      |       24 |           0 | `vm`, `tty`, the five virtio drivers and the kernel are fully covered; `ds`, `rs` and `sched` print no `FAIL` |

The sweep differs from the phase file's list in three places, each to be settled by reading the code
during the build rather than here: it finds PM's `magic`, and VFS's `cdev.ds` and `mem.ds`, which
the phase file does not name; and it places `fs.indirect` and `fs.selfcheck` in MFS, not VFS. It
also returns two false hits a script must not emit — a doc comment in `virtio-input` and the
identifier `KBD_FAIL` in `init`.

**`[dma] vnet`.** The kernel prints `[dma] <name> va=… pages=… pa=…` for every driver
(`kernel/src/arch/aarch64/userland.rs`). The expected files require the line for `vblk` (per
backend), `vcon`, `vinput` and `vgpu`, and not for `vnet`.

**The tick byte.** `clock::tick` writes the running process's first name byte (or `?`) to the UART
on every tick that finds a process running, unconditionally. The phase file says the trace samplers
read it. **They do not**: nothing in `tools/`, `tests/`, `.github/` or the kernel reads the byte as
evidence. What exists because of it is all tolerance:

- `tools/fbcheck/src/check.rs` (3,859 lines) places screen rows in the log allowing up to
  `MAX_STRAY` = 120 letters-or-`?` inside a row and any number between rows, and exempts the typed
  row from the cap (`--typed`, `--was-typed`); the verdict line reports `stray=` and `worst=`;
- `tools/screendump.sh` passes `--was-typed` on every stage-7 look for that exemption alone;
- `tests/qemu-boot.expected` keeps console-line markers short "because the log interleaves raw
  kernel tick bytes";
- `check-boot-log.sh`, `feed-console.sh` and `screendump.sh` use `grep -a` partly because of it.

No expected marker asserts a tick byte or a run of them, and none asserts `[noq …]`.

**`user_stub.S`.** Five `.equ` endpoints (`ENDPOINT_A` 16, `ENDPOINT_B` 17, `ENDPOINT_PM` 0,
`ENDPOINT_VM` 7, `ENDPOINT_SYS` 0x7FFE) are literals with a comment naming the `com.rs` constant.
`kernel/build.rs` assembles the file with clang (so it is preprocessed) and already has
`minixrs-kernel-shared` as a build-dependency.

## 2. Decisions

### M1 — the forbidden list is derived by a script, and the script is a tool, not a gate

`tools/derive-fail-markers.sh` walks the source trees above, extracts each string literal containing
`FAIL` from non-comment code, cuts it at the first format field, prefixes it the way its crate
prints it (`[diag <name>] ` for a `diag_fmt`/`diag_print` caller, verbatim for `init`'s `minix.rs
init: …` literals and the kernel's), and prints every family that no `.forbidden` file holds as a
substring. Exit 0 with nothing to report, 1 otherwise; `--self-test` feeds it a fixture tree with
one covered family, one uncovered, one comment and one identifier.

The reported families are added **by hand**, each under a comment naming its source, because
placement is a reading, not a derivation: a family goes in the common file unless one backend prints
it legitimately (M2).

*Rejected:* generating the forbidden files (a generated file cannot carry the per-line reasoning the
existing ones do, and backend placement needs a human); making the script a blocking CI step in this
PR (chunk 6 is about to move most of `init`'s literals — gate it after that move, if at all).

### M2 — every new line is prefixed, and a backend's own lines stay out of the common file

Each family is written with its full prefix — `[diag mfs] mount FAIL`, never `mount FAIL`, which
`[diag vfs] fs.mount FAIL` would also satisfy and which would hide which server spoke. Before a
family goes in the common file its print sites are read for a path a healthy `ramdisk` (no-root
fallback) or `disk` boot takes; one that is legitimate on a backend goes in the *other* backend's
forbidden file only. The check on this reading is mechanical: both full boots must still pass.

### M3 — `[dma] vnet va=0xc0000000 pages=16` is required of every full boot

Common expected file, beside the card's other six lines; the prefix stops before the
firmware-dependent `pa=`, as the other four drivers' do.

### M4 — the tick byte goes behind a kernel feature, `tick-trace`, off by default

`clock::tick`'s `putc` is compiled only under `#[cfg(feature = "tick-trace")]`. The default boot,
both CI boots and the reboot print no byte outside a whole line. The feature exists for a hand-run
debugging boot that wants to watch preemption; no marker file, script or CI job sets it, and a log
made with it is expected to fail the screen check (M5).

No replacement evidence is added. The byte proved "a tick found this process running", and the boot
already cannot reach its later markers without ticks: alarms fire from `tick`, the stubs are
preempted by quantum expiry, and init's rotation depends on both.

*Rejected:* deleting the print (it is a real debugging aid and costs one `cfg`); a `[diag]` line or
counter per tick (a line per 10 ms is the same flood in a wider form; a counter needs a reader that
does not exist); a head-traced `[tick n] proc=…` marker (it would prove nothing the alarm and
fork-cycle markers do not, and adds a timing-dependent `proc=` field).

### M5 — `fbcheck` allows no stray byte, and loses the machinery that allowed them

With no tick byte there is no legitimate stray byte, so the tolerance is removed rather than
lowered: a screen row must be in the console stream byte for byte, and what lies between rows must
be exactly blanks and a line end. Deleted with it: `MAX_STRAY`, the typed-row exemption, the
`--was-typed` flag, and the `stray=` / `worst=` verdict fields. `--typed` stays — it still requires
the typed row on the screen, exactly. `screendump.sh` drops `--was-typed` from stage 7.

This closes, rather than narrows, the "lost letters" entries of "What a pass does not prove": a
letter missing inside, at the start or at the end of a row now fails. The last-row prefix, the
scrolled top row's head, the frozen screen and the `[word]` false failure are unchanged.

*Rejected:* `MAX_STRAY` = 0 with the code kept (hundreds of lines and a dozen tests describing a
behaviour that can no longer occur, and a constant inviting someone to raise it); keeping
`--was-typed` as an accepted no-op (a flag that does nothing reads as one that does).

### M6 — existing short markers are not lengthened here

The comments that give tick bytes as the reason for short substrings are corrected to say what is
still true (TTY's EL0 stores can be preempted mid-line by a kernel trace line). No existing marker's
text changes. Lengthening them is chunk 6's opportunity, since it rewrites those lines anyway.

### M7 — `user_stub.S`'s endpoints are generated from `com.rs`

`kernel/build.rs` computes the five endpoints from `kernel_shared::com` (`boot_endpoint` of
`STUB_A_PROC_NR`, `STUB_B_PROC_NR`, `PM_PROC_NR`, `VM_PROC_NR`, and `SYSTEM`) and passes them to
clang as `-DENDPOINT_A=…` and so on, for `user_stub.S` only. The five `.equ` lines are deleted, so
an assembly without the defines fails rather than falling back to a stale number. The call numbers
(`PM_FORK`, `VM_BRK`, …) are frozen by D8 and stay literal.

*Rejected:* build-time asserts against the literals (catches the drift but still makes the next boot
slot a two-file edit); generating the call numbers too (out of the debt's scope, and D8 already pins
them).

## 3. Verification

| Behaviour                                  | Proof                                                                                                                                                                                                  |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| The derivation script finds what it should | `--self-test`; run on the tree before the marker edits it reports the uncovered families (29, §7), after them nothing                                                                                  |
| Each new forbidden line can fail a boot    | one mutation per speaker — `memory`, MFS, VFS, PM, `init` — that makes it print a newly forbidden line; `check-boot-log.sh` observed reporting that line. Stub-free where the marker allows            |
| No new line is legitimate on a backend     | both full boots pass `check-boot-log.sh`; `diff-backends.sh` clean                                                                                                                                     |
| `[dma] vnet` is required                   | a mutation suppressing the line for `vnet`; observed `MISSING`                                                                                                                                         |
| The default boot prints no tick byte       | replaced in implementation (§7): a count of letters inside `bigprog`'s dot runs — none in either full-boot log, hundreds in a `tick-trace` log — and the screen check, which now allows no stray byte  |
| `tick-trace` still works                   | one hand-run stub-free boot with the feature; the bytes are there                                                                                                                                      |
| `fbcheck` refuses a stray or lost byte     | host tests: each "tolerated" test becomes a "refused" one; `cargo test -p minixrs-fbcheck`                                                                                                             |
| The screen check still passes, and bites   | both full boots give `typed=yes` and `scrolled=yes`; 6.7's mutation 7 (a scroll that repaints nothing) re-run and still failing; a new mutation dropping one echoed letter fails where it used to pass |
| Stub endpoints follow `com.rs`             | the default boot's stub A–D markers pass; deleting one `-D` fails the build                                                                                                                            |
| Nothing else moved                         | the reboot passes `check-boot-log.sh reboot`; every run-locally gate of [`ci.md`](../../conventions/ci.md)                                                                                             |

The mutations of `testing-and-markers.md` that the byte's removal touches are the screen ones (6.7's
1–8, 6.8's typed-row ones). Mutation 7 and the lost-letter one are re-run; the rest are judged by
`fbcheck`'s host tests, and the record says so rather than claiming eight boots.

## 4. Documentation owed in the same PR

- [`testing-and-markers.md`](../../conventions/testing-and-markers.md): the re-derivation recipe
  (M1); the PASS totals recounted from the files; `[dma] vnet` required; "The screen check"
  rewritten where it describes stray bytes, the cap, the typed-row exemption and `--was-typed`;
  "What the serial log really is" loses its tick-byte bullets; "Reading the verdict" loses two
  fields.
- [`build-and-boot.md`](../../conventions/build-and-boot.md) and
  [`kernel.md`](../../conventions/kernel.md): the `tick-trace` feature; why `grep -a` is still used.
- `book/src/build.md` and `book/src/drivers/overview.md`: every tick-byte passage (some fifteen),
  re-read end to end.
- Script headers and marker-file comments that cite tick bytes.
- `phase-6-virtio.md`: the debts struck or annotated with this chunk's name; `phase-7-prep.md` and
  `docs/plan.md`: chunk 4's box, and a short record (the family count, the mutations, the rulings).

## 5. Rulings to check

| #  | Ruling                                                                       | If wrong                                                                                                                     |
| -- | ---------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| M1 | The derivation script is a documented tool, not a CI gate                    | A new unforbidden `FAIL` lands unnoticed until someone runs it; making it a gate later is one workflow step                  |
| M2 | New lines carry full prefixes; backend-legitimate ones go per backend        | A misplaced line fails a healthy boot — seen at once, fixed by moving one line                                               |
| M4 | The byte is feature-gated, with no replacement evidence                      | A default boot no longer shows preemption directly; a head-traced line is a small kernel PR plus one marker                  |
| M5 | The stray tolerance, the exemption, `--was-typed` and two fields are deleted | Any stray UART byte in a console row now fails the screen check; restoring tolerance is a revert of roughly a thousand lines |
| M6 | Existing short markers stay short                                            | They remain weaker than they could be; no regression, and chunk 6 rewrites them                                              |
| M7 | Endpoints generated by `-D`; call numbers stay literal                       | A build-script define is less visible than an `.equ`; reverting to literals with asserts is a ten-line change                |

## 6. Out of scope

Moving any marker out of `init` (chunk 6); reading CI's logs (chunk 5); making `check-boot-log.sh`
tolerant of anything; the screen check's remaining blind spots; x86_64.

## 7. Corrections found in implementation

- **29 families, not 27** (§1). The sweep behind §1's table matched bare text, so PM's `grant.test
  FAIL` counted as covered by `[diag vfs] grant.test FAIL` — the M2 collision, in this document's
  own count. PM's row is 6 of 6. The script also reports `[diag tty] virtio FAIL`: `driver-rt`'s
  `adopt` lines attributed to TTY, which links the crate and calls none of `adopt`. It is forbidden
  all the same, so the script can report nothing. And the script reads all four forbidden files, the
  reboot's included, not the three a full boot reads.
- **No family needed a per-backend file** (M2). All 29 are common.
- **The "every byte belongs to a line" check was not built** (§3). It would have been `fbcheck`'s
  placement rule written a second time. The proof is the dot-run count — 382 letters in 45 s with
  `tick-trace`, none without, none in either full boot — plus `Uart::putc` having no caller outside
  `write_str`, plus both screen checks passing with no allowance.
- **6.7's debt 7 is paid in part, not in full.** Lost letters now fail; its other entries stand, and
  `fbcheck` gained one stated limit: a stray byte directly after the `fb ok` line on a full,
  unscrolled screen reads as `scrolled=yes`.
- **6.9's debt 10 is paid for the line it names, not for the INTID.** `[dma] vnet` carries `va=` and
  `pages=`; since 6.10 a devio driver's INTID is printed nowhere, so a wrong one is still caught
  only by `rx ok` going missing.
- **`--was-typed` is an operand-count usage error**, not a named refusal (M5), and the library's
  `typed` parameters went with it.

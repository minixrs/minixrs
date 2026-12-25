# Pre-Phase-7 chunk 9: the ramdisk root retires — plan

**Spec:**
[`../specs/2026-12-25-ramdisk-retirement-design.md`](../specs/2026-12-25-ramdisk-retirement-design.md)
(approved 2026-12-25).\
**Branch:** `chore/phase-7-prep-chunk-9`.

## Global constraints

- Every commit signed and `--signoff`ed; nothing is pushed without approval.
- The fork and the tooling repo are not edited from this session. This chunk owes them nothing
  unless task 0's header comparison says otherwise, in which case the chunk stops.
- **Every commit boots.** The order below exists for that: the ramdisk boot leaves CI before MFS
  stops falling back, and MFS stops before `memory` and the kernel stop serving.
- The kernel has no host tests; QEMU is its proof. One QEMU at a time; sweeps exclude `target/` and
  `external/`.
- Never run a `userland/` C program on the host; never print the shell environment.
- Boots use the in-tree musl (`MINIXRS_SDK=/nonexistent`): the SDK flavour is red until chunk 8's
  tooling hand-off runs.
- A mutation boot is fed, not typed.
- The spec wins over this plan; a contradiction is corrected here and recorded in the ledger.

## Review focus

| Attack                                                                                          | Pinned by                                                   |
| ----------------------------------------------------------------------------------------------- | ----------------------------------------------------------- |
| A line required by two marker files, or dropped from all of them, in the move                   | task 1's count: lines before = lines after, per file listed |
| The `ramfb` set passing a `gpu` log, or the reverse                                             | task 1's cross-check, both ways                             |
| A `gpu` boot that silently lost its disk root now that `disk.forbidden` is folded into common   | the folded forbidden lines; task 3's `rootless` run         |
| MFS mounting through a `vblk` that refused                                                      | `root::select` host tests; mutation                         |
| A refused `vblk` keeping its grant over the block buffer                                        | the revoke stays; code review                               |
| Selector 64 answered as something else, or reused                                               | the const assertion; mutation in task 5                     |
| A window constant above 2 GiB moving because the ramdisk row went                               | `uspace` host tests unchanged in value                      |
| The generated C headers changing                                                                | byte comparison against task 0's copy, tasks 5 and 7        |
| `memory` answering a BDEV request with success                                                  | code review; the request falls to the unknown-type arm      |
| A count-the-windows or count-the-selectors tripwire not shrunk, or shrunk without its assertion | task 5 edits each; task 7's sweep                           |
| A comment saying "falls back", "two backends", "the ramdisk boot", "ten marker files"           | task 6's sweep over `book/ docs/conventions tests/ tools/`  |
| CI's step reading an artifact name that no longer exists                                        | task 2 greps the workflow for every renamed file            |

## Tasks

Each ends in its own commit and is reviewed against the spec before the next starts.

0. **Baseline.** Generate the C headers and keep a copy outside the tree. Boot `gpu` (today's
   `disk`) and `ramfb`, fed and typed, and keep both logs. List every required marker that prints a
   frame count, an image or archive size, or a proc number that could move when the `rootfs` module
   leaves. Read what MFS, VFS and `init` print today when the mount fails (`MINIXRS_ROOT=nodisk`
   with the fallback forced off is not available yet, so read the code). No commit; findings to the
   ledger.
1. **Marker sets and modes** (spec R8), no behaviour change. The nine display-machine lines of spec
   §1 move out of the common pair into a new `gpu` pair; a new `ramfb` pair is written from task 0's
   log. `check-boot-log.sh` takes `gpu` (common + `disk` + `gpu`), `ramfb` (common + `disk` +
   `ramfb`), `ramdisk` (common + `ramdisk` + `gpu`, until task 2), `reboot` and `stubs`, and refuses
   `disk` by name. The stubs mode reads whatever of the moved forbidden lines it read before.
   `derive-fail-markers.sh`, CI's calls and the conventions' commands follow the rename. *Proof:*
   the `gpu` log passes `gpu`, the `ramfb` log passes `ramfb`, each fails the other on exactly those
   nine lines; a ramdisk boot still passes; the non-comment line count over all files is unchanged
   but for the `ramfb` pair's own.
2. **CI's third boot** (spec R7, R11). The ramdisk boot becomes the `ramfb` boot;
   `diff-backends.sh`, its self-test step and `qemu-boot.ramdisk.*` are deleted and the `ramdisk`
   mode refused; the `disk` pair folds into common, so the files are five pairs again; artifacts
   renamed; the boot-scope filter and `ci.md` follow. *Proof:* the step's commands run locally in
   order, all four boots; the workflow grepped for every renamed file; `actionlint` if installed.
3. **MFS stops falling back** (spec R4, R5). Host tests first: `root::select` returns the disk or a
   refusal carrying what was learned. `root_device` prints `bdev.root FAIL vblk=absent` or
   `bdev.root FAIL vblk rc=<n>`, revokes the grant, and takes the existing degraded path (a `Blocks`
   with `GRANT_INVALID`, so the mount fails and the server answers `ENODEV`) unless task 0 found a
   better precedent. The `GET_RAMDISK` refusal probe leaves MFS's battery and the marker that counts
   it is re-pinned. `qemu-run.sh`: `rootless`, `ramdisk` refused. The line is forbidden in common.
   *Proof:* host tests; `gpu` boot green; `rootless` and `nodisk` hand-run, logs kept for the
   tracker; mutation — `select` accepting a refusal — observed on `rootless`.
4. **`memory` loses its BDEV half** (spec R2). `bdev.rs` deleted, `main.rs` cut to the character
   path, `[diag memory] ramdisk ok` and its `FAIL` leave the marker files. *Proof:* `gpu` boot with
   `/dev/null` and `/dev/zero` markers unchanged.
5. **The kernel and the names** (spec R1, R3, R6). `build.rs` stops packing `rootfs`; the ramdisk
   arm and `fill_ramdisk` go; `kernel-shared` loses the names, keeps 64 and the 2 GiB slot retired
   with assertions, `BDEV_MINOR_ROOT` a literal; `rootfs.rs` prose and its window assertion;
   `gen-c-headers`' test renamed for what it now asserts; `server-rt` and VFS comments.
   `CHANGELOG.md` Unreleased. Markers that moved (task 0's list) re-pinned from a measured boot.
   *Proof:* workspace tests; headers byte-identical; `gpu`, reboot, `ramfb`, stubs boots; mutation —
   selector 64 re-admitted — observed; kernel image size before and after.
6. **Documentation.** Book chapters (`drivers/overview`, `servers/overview`, `boot/overview`,
   `build`, `architecture/overview`, `reference/syscalls`, `roadmap`), the conventions that name a
   backend or a marker file, `phase-7-prep.md` (chunk box, record, R10's correction),
   `phase-6-virtio.md`'s open-debt list, `plan.md`. Each touched book chapter read end to end.
7. **Definition of done.** Every gate of spec §5, the flavour rows, the sweep for stale claims, then
   a fresh whole-branch review given the diff as a file.

## Ledger

| Task | Commit     | Outcome                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| ---- | ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1    | `17bb4267` | Done; no behaviour change. Seven expected and two forbidden lines left the common pair for a new `gpu` pair; a new `ramfb` pair holds four expected and six forbidden. **Proof**, on the task-0 logs: `gpu0.log` passes `gpu` 296/296; `ramfb0.log` passes `ramfb` 297/297; `ramfb0.log` fails `gpu` on exactly spec §1's nine (seven `MISSING`, two `FORBIDDEN`); `gpu0.log` fails `ramfb` on nine too — `MISSING` `[fb] ok … usable=0`, `[devmap] vnet va=0x40001000 pa=0xa003000 intid=72`, `[diag vgpu] no device`; `FORBIDDEN` `[fb] gpu`, `drv=vgpu`, `access=devio`, `[diag vgpu] virtio ok` / `scanout ok` / `flush ok`. A fresh `MINIXRS_ROOT=ramdisk` boot passes `ramdisk` 296/296 and `diff-backends.sh` against `gpu0.log`; `derive-fail-markers.sh` exit 0, 117 families, none uncovered. Non-comment marker lines 328 → 338, the ten of the `ramfb` pair. **Beyond R8's list, and why:** `ramfb` also *requires* `[virtio] slot=24 … drv=vnet` (otherwise nothing on that machine requires the probe's assignment; it is a prefix of the default machine's line, so it does not tell the machines apart) and *forbids* `drv=vgpu` and `access=devio` (what does). **Plan corrected by the facts:** "each fails the other on exactly those nine lines" holds for a ramfb log under `gpu`; a gpu log under `ramfb` fails on the ramfb pair's own nine. The stubs mode reads `gpu.forbidden` beside the common file, so it forbids what it did (136 checks on an earlier stubs log).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| 2    | `d31867b5` | Done. CI's third boot is `MINIXRS_FB=ramfb MINIXRS_ROOT=disk`, 180 s, fed, typed, screen-checked, capture checked; `diff-backends.sh`, its step and `qemu-boot.ramdisk.*` deleted; `disk` pair folded into common; `ramdisk` refused by name. Five pairs: 160 + 127 common, 7 + 2 `gpu`, 4 + 6 `ramfb`, 3 + 4 reboot, 11 + 1 stubs (325 lines: 338 less the ramdisk pair's 13). **Proof**, the step's four boots run locally in its order (in-tree musl, 60 s each): `gpu` 296/296, `reboot` 7/7 (`persist gen=1`), `ramfb` 297/297 (`persist gen=0`: a fresh image), `stubs` 141/141; both screen verdicts at look 1, 25 s in, on both full boots; `check-netdump.py` `ok tx=1 rx=1` on both captures, the ramfb one over the mapped transport, so that step is kept unchanged. The task-1 ramdisk log now fails `gpu` on four `MISSING` and four `FORBIDDEN` — the folded lines. `derive-fail-markers.sh` exit 0; `actionlint` reports only the four SC2094 notes the base has; the workflow names no deleted file. **Fresh image:** the runner rebuilds `target/disk.img` on any `MINIXRS_ROOT=disk` boot without `MINIXRS_VBLK_IMAGE`, so the ramfb boot is fresh by construction — and, unlike the ramdisk boot it replaces, it overwrites the image the reboot needs, so the existing order (reboot second) became load-bearing; the workflow says so. **Decided here:** the first boot's files keep the name `disk` (R11 renames only `ramdisk` → `ramfb`) although its check is `gpu`; the install step also asks QEMU for `ramfb` by name; the common `[diag mfs] bdev.ds ok name=` line stays beside the folded `name=vblk ep=` that subsumes it; the stubs kind grew 136 → 141 by the fold's five forbidden lines. **Spec/plan corrected by the facts:** R11's and the plan's "the boot-scope filter loses the deleted script" has nothing to do — `tools/boot-relevant.sh` lists what is safe to skip and never named it. **Left true-for-now** for tasks 3–6: every sentence naming `MINIXRS_ROOT=ramdisk` as a runner mode, MFS's fallback, `memory`'s ramdisk and the `[ramdisk]` / `[diag memory] ramdisk ok` markers; `fs/mfs/src/main.rs:1628` still names `diff-backends.sh` (Rust was out of scope); the book. |

## Rulings

Decisions made during the run on the user's behalf, each with what it costs if wrong.

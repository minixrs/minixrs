# Pre-Phase-7 chunk 9 — the ramdisk root retires; a firmware-framebuffer boot takes its place

**Status:** draft 2026-12-25, awaiting approval. **Phase file:**
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-9-the-ramdisk-ruling-h7-and-the-firmware-framebuffer-boot).
**Branch:** `chore/phase-7-prep-chunk-9`.

**Goal:** Phase 7 grows one root filesystem, not two. The ramdisk root and everything that exists
only to serve it leave the tree, and the CI boot it occupied becomes a boot of the machine that has
none: `MINIXRS_FB=ramfb`, the firmware framebuffer.

**The rulings this spec carries out** (the user's, 2026-12-25):

1. **Retire the ramdisk root, and spend the freed boot on `ramfb`.**
2. **Delete `memory`'s block-device half; the no-device state gets no standing boot.** 6.4 debt 2
   closes by ruling: the state is held by `root::select`'s host tests and a hand-run boot recorded
   in the tracker.

**Debts paid** (by [the Phase 6 list](../../plans/phase-6-virtio.md#open-debts-at-phase-6s-close)'s
slice-and-number): 6.10's "no CI boot covers the firmware framebuffer path". **Closed by ruling:**
6.4 debt 2, and H7. **Not paid, though the phase file says so:** 6.7 debts 2, 5 and 13
([R10](#r10-what-the-ramfb-boot-pays-and-what-it-does-not)).

## 1. What exists

Read in the source on 2026-12-25 at `d0c74787`.

**Two drivers can serve the root.** `fs/mfs/src/root.rs` prefers `vblk` and falls back to `memory`
on a DS miss or on any reply but `0` to a zero-length read. The kernel packs the 2 MiB root image
into the boot archive as the `rootfs` module, copies it into 512 frames mapped at
`uspace::RAMDISK_VA` in `memory`'s address space (`kernel/src/arch/aarch64/userland.rs`), and
answers `SYS_GETINFO(GET_RAMDISK)` to that driver alone. `kernel/build.rs` writes the same bytes to
`rootfs.img`, which `tools/mkimage` puts in the disk's root partition.

**CI boots four times:** disk (180 s), a reboot of that image (90 s), `MINIXRS_ROOT=ramdisk` (180 s
— the same disk without its root partition, so `vblk` answers `ENXIO` and MFS falls back), and the
demo stubs (90 s). `tools/diff-backends.sh` compares the first and third logs.

**The marker files are five pairs:** common, `disk`, `ramdisk`, `reboot`, `stubs`. The common pair
requires the default machine's display — `[fb] gpu …`, the two `access=devio` lines, `vgpu`'s three
— and forbids `[devmap] vnet` and `[diag vgpu] no device`.

**A `ramfb` boot works today and no CI boot runs it.** Measured on `d0c74787` (in-tree musl, fed and
typed, 60 s): the screen check passes at look 1, 28 s in, typed and scrolled. Against the disk set
the log misses exactly seven lines (`[fb] gpu …`, `vnet`'s and `vgpu`'s `access=devio`, `[dma]
vgpu`, `vgpu`'s `virtio ok` / `scanout ok` / `flush ok`) and hits exactly two forbidden ones
(`[devmap] vnet`, `[diag vgpu] no device`). It prints `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0
usable=0 pa=0x4c7a0000`. So this machine differs from the default in two ways, not one: the display,
and `vnet` reached through a device mapping instead of `SYS_DEVIO`.

## 2. Decisions

### R1. What leaves

- The `rootfs` module in the boot archive. `kernel/build.rs` still builds the image and still writes
  `rootfs.img`; it stops packing it.
- The kernel's ramdisk arm in `userland.rs` (the 512-frame copy and map, the `[ramdisk]` marker),
  `fill_ramdisk` in `do_getinfo.rs`.
- `drivers/memory/src/bdev.rs`, and in `main.rs` the geometry query, the self-check (`[diag memory]
  ramdisk ok`), `do_read` and `do_write`.
- MFS's fallback, and its probe that `GET_RAMDISK` is refused to it.
- `tools/diff-backends.sh`, `tests/qemu-boot.ramdisk.{expected,forbidden}`, CI's ramdisk boot,
  `MINIXRS_ROOT=ramdisk`.

### R2. `memory` stays, as a character driver

It serves `/dev/null` and `/dev/zero` and nothing else. It publishes to DS as before, no longer
calls `SYS_GETINFO`, and answers a BDEV request as it answers any request type it does not know.

### R3. The ABI names go; the number and the address stay retired

`kernel-shared` loses `GET_RAMDISK`, `GETINFO_RAMDISK_VA_OFF`, `GETINFO_RAMDISK_LEN_OFF`,
`BDEV_MINOR_RAMDISK`, `uspace::RAMDISK_WINDOW_BASE` / `_SIZE` / `RAMDISK_VA`, and
`com::ROOTFS_MODULE_NAME`.

- **Selector 64 is retired, not freed.** A comment and a `const` assertion against every live
  selector keep it from being reused; the kernel answers it as it answers any unknown request.
- **The 2 GiB slot is retired, not freed.** The address map's table keeps the row, marked unused, so
  the windows above it do not move.
- **`BDEV_MINOR_ROOT` stays 0**, as its own literal rather than an alias.

**This is a deliberate ABI change made in one repository**, and D8 asks for two. It is one because
none of these names was ever emitted into the C headers — `GET_RAMDISK`'s absence is asserted by
`gen-c-headers`' own test — so the fork has nothing to change. The plan's first task proves that
instead of assuming it: the generated headers are byte-identical before and after the chunk. If they
are not, the chunk stops and the fork gets a hand-off.

It is source-incompatible for the published crate. It joins chunk 8's change under the unreleased
`0.3.0` in `CHANGELOG.md`.

*Rejected: keep the names, documented as retired.* A constant that compiles reads as live; three of
this project's recorded defects are a comment that outlived its code.

### R4. No root is a failure MFS names, not a fallback

`root::select` returns the disk or a refusal. On a DS miss or a refusing `vblk` MFS prints one line,
`[diag mfs] bdev.root FAIL vblk=absent` or `… vblk rc=<n>`, and does not mount. The line is
forbidden in every marker set. What MFS does after printing it — and what VFS and `init` then print
— follows whatever MFS's existing initialisation failures do; the plan's first task reads that and
the tracker records the two hand-run boots' logs.

### R5. `MINIXRS_ROOT` is `disk`, `rootless` or `nodisk`

`rootless` is today's `ramdisk` under an honest name: the disk without its root partition, hand-run,
ending in R4's line with `rc=-6`. `nodisk` is unchanged and ends in `vblk=absent`. `ramdisk` is
refused with a message naming this chunk.

### R6. `rootfs.rs` keeps the header and the tail label

`vblk`'s `root ok blocks=512 tail=1` still reads both. The module's prose is rewritten around the
one consumer it has left, and the assertion that the image fits the ramdisk window goes; the
partition's size in `tools/mkimage` is what bounds the image now, and the plan checks that a bound
exists there before deleting this one.

### R7. The third CI boot is the firmware framebuffer's

`MINIXRS_FB=ramfb MINIXRS_ROOT=disk`, fed, typed and screen-checked exactly as the first boot is,
with the same 180 s timeout and its own capture, so the job's time does not move. It boots a fresh
image, as the ramdisk boot did, not the one the first boot wrote.

### R8. The marker sets are named for the machine

`tools/check-boot-log.sh <gpu|ramfb|reboot|stubs>`; `disk` and `ramdisk` are refused by name. Still
five pairs.

- **Common** gains what `disk` held — every full boot has a disk root now — and loses the nine
  display-machine lines of §1.
- **`gpu`** requires those seven and forbids those two.
- **`ramfb`** requires `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0 usable=0` (not the `pa=`, which
  is the firmware's to choose), `[devmap] vnet`, `[diag vgpu] no device`, and forbids `[fb] gpu` and
  `vgpu`'s three success lines.

No line is in two files. Each set is proved against the other machine's log: a `gpu` log fails the
`ramfb` check and a `ramfb` log fails the `gpu` check, each on exactly the lines above.

*Rejected: keep the name `disk`.* `disk` against `ramfb` names two different things, and the mode
name is typed in every verification.

### R9. What is lost, stated

- **D3's proof.** Nothing now shows MFS behaving identically over two block drivers. Phase 6 showed
  it for eight slices; the cost of being wrong is one revert while the code is fresh.
- **`vblk`'s refusal path has no standing boot** — `root FAIL no root partition`, `ENXIO` to every
  request, `bdev.minor absent`. Hand-run under `rootless`.
- **`memory`'s BDEV paths and the kernel copy loop's tail-label proof**, with the code they proved.

### R10. What the `ramfb` boot pays, and what it does not

It pays 6.10's item: the firmware framebuffer's device mapping, `[fb] ok`, and TTY drawing with no
GPU get a boot that runs on every PR. It also gives `vnet`'s device-mapped transport a boot, which
nothing asked for.

It does **not** pay 6.7 debt 2 or 13. QEMU reports the framebuffer as its own memory-map kind, so
`usable=0`: the carve is called and removes nothing, as mutation 6 of that slice found. Both stay
open with their owner — whoever first boots on a machine that reports it as usable RAM. Debt 5 (the
0x400 bytes past the framebuffer) has no owner and is unchanged. The phase file's sentence is
corrected.

### R11. CI

Four boots, the same four timeouts, `timeout-minutes` unchanged. The step loses the
`diff-backends.sh` call and its self-test; artifacts are renamed `ramdisk` → `ramfb`. The boot-scope
filter loses the deleted script.

## 3. What moves that nobody asked to move

The kernel image loses 2 MiB and the boot frees 512 frames, so every marker that prints a free-frame
count or an image size is re-pinned from a measured boot, in the task that moves it. The plan lists
them before any code changes.

## 4. Out of scope

Limine (chunk 11). Any change to what the root contains. A host test of `memory`'s character half
beyond what exists. x86_64.

## 5. Verification

- **Host:** fmt, both clippies, the workspace tests, rustdoc of the published crates, DCO, dprint,
  links — and the generated C headers byte-identical to `d0c74787`'s (R3).
- **Boots, each fed and typed:** `gpu` full, the reboot, `ramfb` full, the stubs set, a stubs-on
  full boot. `tools/derive-fail-markers.sh` with nothing uncovered.
- **Hand-run:** `rootless` and `nodisk`, each ending in R4's line, no kernel panic, logs quoted in
  the tracker.
- **Mutations:** each marker set against the other machine's log (R8); `-device ramfb` dropped from
  the `ramfb` boot; `root::select` made to accept a refusal; selector 64 re-admitted in the kernel.
- **Flavours:** rows 2 and 3 of the matrix. Row 1 is red until chunk 8's tooling hand-off runs, and
  is recorded as that.

## 6. Tasks, in outline

The plan is written after approval. The order that keeps every commit bootable: (0) baseline and
measurements; (1) marker sets and `check-boot-log.sh` modes, no behaviour change; (2) CI's third
boot becomes `ramfb`, `diff-backends.sh` goes; (3) MFS stops falling back, `MINIXRS_ROOT` modes; (4)
`memory` loses its BDEV half; (5) the kernel stops packing, mapping and answering, and
`kernel-shared` loses the names; (6) book, conventions, trackers, changelog; (7) definition of done,
then a fresh whole-branch review.

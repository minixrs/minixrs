# Pre-Phase-7 chunk 9 — the ramdisk root retires; a firmware-framebuffer boot takes its place

**Status:** approved 2026-12-25; amended the same day with what implementation found — the decisions
below read as built, and [§7](#7-corrections-found-in-implementation) lists what changed. **Phase
file:**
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
6.4 debt 2, and H7. **Not paid, though the phase file said so until this chunk corrected it:** 6.7
debts 2, 5 and 13 ([R10](#r10-what-the-ramfb-boot-pays-and-what-it-does-not)).

## 1. What existed

Read in the source on 2026-12-25 at `d0c74787`, before any of this was built; the present tense
below is that commit's.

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
calls `SYS_GETINFO`, and answers a BDEV request as it answers any request type it does not know:
`ENOSYS`. No marker was added for its start; `[diag memory] sef ready`, VFS's `mem.ds ok` and
`mem.deny ok`, and the battery's `dev.zero` and `dev.null` lines each fail a boot whose driver did
not start.

`server-rt::bdev::validate_read`, whose one caller was this driver's block half, is not in the list
below and stays: it is a published crate's API, held by its unit tests.

### R3. The ABI names go; the number and the address stay retired

`kernel-shared` loses `GET_RAMDISK`, `GETINFO_RAMDISK_VA_OFF`, `GETINFO_RAMDISK_LEN_OFF`,
`BDEV_MINOR_RAMDISK`, `uspace::RAMDISK_WINDOW_BASE` / `_SIZE` / `RAMDISK_VA`, and
`com::ROOTFS_MODULE_NAME`.

- **Selector 64 is retired, not freed.** `callnr.rs` keeps the number as a private constant, with a
  `const` assertion against every live selector and a row in the selectors' pairwise-distinct test,
  so it cannot be reused. The kernel has no arm for it and answers `EINVAL`, as for any selector it
  does not know. Nothing probes that answer ([§5](#5-verification)).
- **The 2 GiB slot is retired, not freed** — the whole L1 slot, not only the 4 MiB the window used.
  `uspace.rs` keeps it as a private constant that stands where the window stood in the disjointness
  assertions, and the address map's table keeps the row, marked unused. The windows above it did not
  move.
- **`BDEV_MINOR_ROOT` stays 0**, as its own literal rather than an alias.

**This is a deliberate ABI change made in one repository**, and D8 asks for two. It is one because
none of these names was ever emitted into the C headers — their absence is asserted by
`gen-c-headers`' own test, renamed `the_retired_ramdisk_names_never_reach_the_header` — so the fork
has nothing to change. That was proved, not assumed: the generated headers were copied out before
any change and `diff -r` against that copy was empty after the last code task.

It is source-incompatible for the published crate. It joins chunk 8's change under the unreleased
`0.3.0` in `CHANGELOG.md`.

*Rejected: keep the names, documented as retired.* A constant that compiles reads as live; three of
this project's recorded defects are a comment that outlived its code.

### R4. No root is a failure MFS names, not a fallback

`root::select` returns the disk's endpoint or a `Refusal`. On a DS miss or a refusing `vblk` MFS
prints one line, `[diag mfs] bdev.root FAIL vblk=absent` or `… vblk rc=<n>`, and does not mount. The
line is forbidden in the common file and in the reboot's.

After it MFS takes the path its initialisation failures already took. It revokes the grant a
refusing `vblk` was issued and keeps a `Blocks` that names `endpoint::NONE` and no grant — in both
cases, so the refused driver is sent nothing more and the two states print alike from there. Its
device probes still run against that token and each prints its own `FAIL`: the `bdev.root` line is
the first of fourteen `[diag mfs]` failure lines, near the start of the cascade and not the last
line of the log. Every FS request is answered `ENODEV` but one: `FS_READSUPER` re-reads the
superblock and answers `EIO`, and VFS sends it again before each open, so **what a client sees is
`EIO`**. The tracker quotes the two hand-run boots.

### R5. `MINIXRS_ROOT` is `disk`, `rootless` or `nodisk`

`rootless` is what `ramdisk` was, under an honest name: the disk without its root partition,
hand-run, printing R4's line with `rc=-6`. `nodisk` attaches what it did and prints `vblk=absent`.
`ramdisk` is refused with a message naming this chunk, exit 64, before anything is built.

### R6. `rootfs.rs` keeps the header and the tail label

`vblk`'s `root ok blocks=512 tail=1` still reads both. The module's prose is rewritten around the
one consumer it has left, and the assertion that the image fits the ramdisk window goes; the
partition's size in `tools/mkimage` is what bounds the image now. That bound was confirmed before
the assertion was deleted: `build_image` refuses a root image that is not exactly
`ROOTFS_IMAGE_BYTES` long (`Error::RootLength`), and `layout::ROOT_SECTORS` is derived from the same
constant.

### R7. The third CI boot is the firmware framebuffer's

`MINIXRS_FB=ramfb MINIXRS_ROOT=disk`, fed, typed and screen-checked exactly as the first boot is,
with the same 180 s timeout and its own capture, so the job's time does not move. It boots a fresh
image, as the ramdisk boot did, not the one the first boot wrote — by construction, since the runner
rebuilds `target/disk.img` on any disk boot that names no image. That rebuild **overwrites the image
the reboot needs**, which the ramdisk boot (it wrote another file) did not, so the reboot's place,
second, is load-bearing and the workflow says so.

### R8. The marker sets are named for the machine

`tools/check-boot-log.sh <gpu|ramfb|reboot|stubs>`; `disk` and `ramdisk` are refused by name. Still
five pairs.

- **Common** gains what `disk` held — every full boot has a disk root now — and loses the nine
  display-machine lines of §1.
- **`gpu`** requires those seven and forbids those two.
- **`ramfb`** requires four lines: `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0 usable=0` (not the
  `pa=`, which is the firmware's to choose), `[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet`,
  `[devmap] vnet va=0x40001000 pa=0xa003000 intid=72` and `[diag vgpu] no device`. It forbids six:
  `[fb] gpu`, `drv=vgpu`, `access=devio`, and `vgpu`'s three success lines. The probe line is there
  because nothing else on that machine requires the card's assignment — it is a prefix of the
  default machine's line, so it does not tell the machines apart; `drv=vgpu` and `access=devio` do.
- **The stubs mode** reads the `gpu` forbidden file beside the common one and its own, so it goes on
  forbidding the two lines that moved out of the common file; the fold of the disk root's lines into
  the common file added five to what it forbids.

No line is in two files. Each set is proved against the other machine's log: a `ramfb` log fails the
`gpu` check on the `gpu` pair's nine — seven missing, two forbidden — and a `gpu` log fails the
`ramfb` check on three missing and six forbidden. (The fourth required line of the `ramfb` pair is
the prefix both machines print.)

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
`diff-backends.sh` call and its self-test; artifacts are renamed `ramdisk` → `ramfb`. The first
boot's files keep the name `disk` (`qemu-disk.log`, `fb-disk.*`, `net-disk.pcap`) though its check
is `gpu`. The install step, which already required QEMU to offer `virtio-gpu-device`, requires
`ramfb` by name too. The boot-scope filter needed no edit: `tools/boot-relevant.sh` lists what is
safe to skip and never named the deleted script.

## 3. What moves that nobody asked to move

The kernel ELF loses 2 MiB and 2,048 bytes (5,308,448 → 3,209,248) and the boot archive 2 MiB and 32
(3,805,968 → 1,708,784). The boot allocates 514 fewer frames, not 512: every `ttbr0_pa` printed
after `memory`'s fell by `0x202000`, and the two beyond the image are what one L2 and one L3 table
for the slot cost (inferred from the count, not traced). **No required marker printed a frame count
or an image size, so nothing was re-pinned**: against the log of the commit before, the only
differences outside the samplers are the two deleted lines and the `ttbr0_pa=` values, which no file
pins. The one count that did move is MFS's own, `bdev.deny ok n=10` → `n=9`, when its probe of the
`GET_RAMDISK` gate left its battery.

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
  **The last moves nothing and has no proof:** no process asks for 64, so no boot marker can notice
  it answered, and the kernel has no host tests. What holds the number is the `const` assertion in
  `kernel-shared` against its reuse, and review. A start-up probe requiring `EINVAL` for it would be
  the proof; it was not added.
- **Flavours:** rows 2 and 3 of the matrix. Row 1 is red until chunk 8's tooling hand-off runs, and
  is recorded as that.

## 6. Tasks, in outline

The plan is written after approval. The order that keeps every commit bootable: (0) baseline and
measurements; (1) marker sets and `check-boot-log.sh` modes, no behaviour change; (2) CI's third
boot becomes `ramfb`, `diff-backends.sh` goes; (3) MFS stops falling back, `MINIXRS_ROOT` modes; (4)
`memory` loses its BDEV half; (5) the kernel stops packing, mapping and answering, and
`kernel-shared` loses the names; (6) book, conventions, trackers, changelog; (7) definition of done,
then a fresh whole-branch review.

## 7. Corrections found in implementation

The decisions above have been rewritten to say what was built; this is the list of what moved. The
plan's ledger has the detail and the rulings.

- **A client sees `EIO`, not `ENODEV`** (R4). The first draft said only that MFS "does not mount"
  and the plan that "the server answers `ENODEV`". That holds for every FS request but
  `FS_READSUPER`, which re-reads the superblock and answers `EIO`, and VFS retries it before each
  open. The no-root `Blocks` names `endpoint::NONE`, not the refusing driver. MFS's device probes
  still run, so a boot with no root prints fourteen `[diag mfs]` failure lines and R4's is the first
  of them — the draft's "ending in R4's line" (R5) was wrong.
- **The `ramfb` pair goes beyond the draft's list** (R8). It also requires `[virtio] slot=24
  pa=0xa003000 id=1 ver=2 drv=vnet` and forbids `drv=vgpu` and `access=devio`. So the two sets do
  not fail each other "on exactly the lines above": a `gpu` log fails `ramfb` on three missing and
  six forbidden, and a `ramfb` log fails `gpu` on seven and two. The stubs mode reads the `gpu`
  forbidden file too, which the draft did not say.
- **The reboot's place became load-bearing** (R7). The `ramfb` boot rebuilds `target/disk.img`.
- **CI** (R11). The boot-scope filter never named the deleted script, so there was nothing to
  remove. The first boot keeps `disk` in its artifact names. The install step asks QEMU for `ramfb`
  by name.
- **Nothing was re-pinned** (§3). No required marker printed a frame count or a size. The boot frees
  514 frames, not 512. The sizes are in §3.
- **The selector-64 mutation moved nothing** (§5). No process asks for 64 and the kernel has no host
  tests.
- **More is retired, and one thing is kept, than R3 said.** The whole L1 slot at 2 GiB is retired,
  not only the window's 4 MiB. Selector 64's answer is `EINVAL`, and `memory`'s to a BDEV request
  `ENOSYS`, where the draft said "as any unknown request". `server-rt::bdev::validate_read` is kept
  with no caller (R2).

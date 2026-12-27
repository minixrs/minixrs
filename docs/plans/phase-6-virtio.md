# Phase 6: VirtIO Drivers — design + slice plan

Produced by the chunk-4 design session ([`phase-6-prep.md`](phase-6-prep.md)), 2026-09-30. Every
design decision below is **locked** (decided with rationale, alternatives recorded); the slice list
is the working decomposition. Decisions are labelled `H1…H12` — distinct from Phase 5's `D1…D13`,
chunk 2's `V1…V14` and chunk 3's `I1…I14`, all of which stay in force and are cited by their own
labels.

> **Status convention.** A slice's status is a GFM checkbox — `- [ ]` not started, `- [x]` done —
> checked by the PR that does the work, in that same PR. The first unchecked box in plan order is
> the next slice. Full rule: [`docs/conventions/git-and-prs.md`](../conventions/git-and-prs.md).

**Milestone:** a QEMU **window** boot. Firmware, Limine and the kernel load from one GPT virtio
disk; MFS mounts the MinixFS partition on that same disk through virtio-blk, under real completion
interrupts; init execs `/bin/hello` from it; console output is rendered on the framebuffer; and a
key typed into the window travels virtio-keyboard → TTY → `CDEV_READ` → `read(0)`. virtio-console
and virtio-net each pass a round-trip proof. The serial console keeps working throughout — it is the
CI path and every boot marker stays on it.

This is wider than the five crate-path boxes [`../plan.md`](../plan.md) carried before this session:
the framebuffer console and the keyboard driver were added here, and all of it sits inside the
milestone bar rather than after it.

## Status

- [x] **6.1** — `SYS_IRQCTL` + the kernel idle path + `HARDWARE` NOTIFY
- [x] **6.2** — `driver-rt`: virtio-mmio transport, virtqueues, DMA window, reserved driver slots
- [x] **6.3** — `virtio-blk` behind BDEV + root backend selection
- [x] **6.4** — `tools/mkimage`: one GPT disk, partitions as minors — **sub-milestone: disk root**
- [x] **6.5** — TTY RX: PL011 receive interrupt + `CDEV_READ` + a VFS that does not block on it
- [x] **6.6** — `virtio-console` as a second CDEV backend
- [x] **6.7** — framebuffer console: Limine framebuffer → TTY
- [x] **6.8** — `virtio-input` keyboard driver — **sub-milestone: non-headless boot**
- [x] **6.9** — `virtio-net`, packet I/O only — **milestone**
- [x] **6.10** — `virtio-gpu` under the same TTY renderer — closes Phase 6

**Phase 6 is complete** (slice 6.10). What it leaves open is gathered in one list,
[Open debts at Phase 6's close](#open-debts-at-phase-6s-close), which is where Phase 7 starts.

---

## Where Phase 5 left the ground

Facts the design rests on, each verified against `main` at session time.

- **`SYS_IRQCTL` is an `ENOSYS` stub** (`kernel/src/system/stubs.rs`); its design is complete and
  reviewed in
  [`2026-09-29-sys-irqctl-design.md`](../superpowers/specs/2026-09-29-sys-irqctl-design.md). The
  kernel has no idle path and takes IRQs only from EL0 (I11).
- **The four virtio crates were placeholders** (6.2 filled `driver-rt` and `virtio-blk`).
  `drivers/driver-rt/src/lib.rs` was 4 lines; `drivers/virtio-{blk,console,net}/src/main.rs` were 5
  lines each. All four were workspace members. There was no `virtio-input` crate (6.8 added
  `drivers/virtio-input`), and no `virtio-gpu` crate (6.10 added `drivers/virtio-gpu`).
- **No proc slot existed for a new driver.** Boot slots `0..=10` were all assigned (`PM` … `INIT`),
  the demo stubs held `11..=14`, and PM's `FORK_POOL_BASE` was `NR_BOOT_PROCS + NR_STUB_PROCS` = 15
  (6.2 moved them: [H1](#h1-four-driver-boot-slots-reserved-together-in-62)). `PFS_PROC_NR` (8) has
  a slot and no ELF. RS is a heartbeat monitor: it cannot fork, exec, or grant a privilege, so it
  cannot start a driver.
- **Nothing gives a process a physical address.** `mm::frame` exposes `alloc_frame` / `free_frame` —
  one frame at a time, no contiguous allocation — and no kernel call reports the PA behind a user
  VA. A virtqueue needs both.
- **Device memory is boot-pre-mapped, and only that.** `load_boot_server` maps the PL011 page into
  TTY at `TTY_UART_VA` and the ramdisk into `memory` at `RAMDISK_VA`; `do_vmctl`'s `pt_map` answers
  `device: false` permanently (D1). `kernel-shared::uspace` documents that a kernel-owned window
  placed **above** the device window needs no VM edit, because `USER_REGION_LIMIT` derives from the
  lowest one.
- **`SYS_GETINFO` already carries per-driver boot facts**: `GET_RAMDISK` (64) reports `(va, len)` to
  `MEM_PROC_NR` alone. That is the precedent H2, H3 and H9 extend.
- **MFS and VFS find the block driver through DS**, under the name `memory`, and fall back to
  `boot_endpoint(MEM_PROC_NR)` when the lookup fails. Neither names a device number.
- **Every request band below `NOTIFY_MESSAGE` (`0x1000`) is taken**: PM `0x700`, VFS `0x800`, FS
  `0x900`, BDEV `0xA00`, CDEV `0xB00`, VM `0xC00`, SEF `0xD00`, DS `0xE00`, SCHED `0xF00`.
- **The kernel parses no command line**, and `tools/limine.conf` passes none.
- **`tools/qemu-run.sh` boots headless from a directory**: `-drive
  file=fat:rw:…,format=raw,if=virtio` plus `-display none`. On `-M virt`, `if=virtio` is
  virtio-blk-**pci** — the firmware reads it, and nothing in minix.rs does. There is no
  `tools/mkimage`.
- **The Limine request block has no framebuffer request** — base revision, HHDM, memmap, paging
  mode, stack size and kernel address only.
- **`NR_IRQ` is 8 per process**; QEMU `virt` has 32 virtio-mmio transport slots at `0x0A00_0000 +
  n * 0x200`, SPI `16 + n`, INTID `48 + n` (I9).
- **`CDEV_READ` exists and TTY refuses it** from its unknown-request arm (5.11); VFS already routes
  a console `read()` there.
- **The qemu-smoke boot budget is 600 s**, raised twice during the Phase 5 stretch slices; see
  [Boot budget](#boot-budget).

Three things the design depends on that are **not** verified, because only running the slice can
verify them. Each is a measure-first step of the slice named, in the manner of I11's two
measurements:

1. **Which transport address a pinned bus name denotes** (6.2). Where a device lands is a
   command-line choice, not a measurement — H2 pins every device with `bus=virtio-mmio-bus.N` — but
   the mapping from `N` to `0x0A00_0000 + slot * 0x200` is read off the kernel's boot probe, not
   assumed. 6.2 attaches **two** devices on buses meant to be in different pages and confirms they
   are, so the check covers the case one device cannot show. **Extended by 6.8 (2026-11-27, QEMU
   11.0.3):** bus 16 is slot 16, the first slot of the third page, `pa=0xa002000`. Three buses are
   now observed; bus 24 is still inferred. **Extended by 6.9 (2026-12-05, QEMU 11.0.3):** bus 24 is
   slot 24, the first slot of the fourth page, `pa=0xa003000`. All four buses are observed.
   **Extended by 6.10 (2026-12-06, QEMU 11.0.3):** bus 25 is slot 25, the second slot of the fourth
   page, `pa=0xa003200` — the first bus observed that is not the first slot of its page.
2. **Whether edk2 boots from a modern virtio-mmio disk** (6.4). H4 forces version 2; the firmware
   has to read the ESP from the same device. **Measured by 6.4 (2026-11-21, QEMU 11.0.3, Homebrew's
   edk2): it does**, and the driver brings the same device up afterwards — see 6.4's figures below.
   CI's firmware build was not measured until pre-Phase-7 chunk 5 read it: it does there too.
3. **Whether the ramfb framebuffer reaches the kernel** (6.7) — that Limine reports it and that it
   survives `ExitBootServices`. How it is then mapped is not a measurement: H9 decides it.
   **Measured by 6.7 (2026-11-26, QEMU 11.0.3, Homebrew's edk2): it does.** Limine reports one
   framebuffer, 800×600, pitch 3200, 32 bpp RGB with 8-bit channels at shifts r16/g8/b0; the memory
   map lists its range as kind 7 (`FRAMEBUFFER`), not usable; and a store through it after
   `ExitBootServices` shows in a `screendump`. CI's firmware build has not been measured.

## Locked design decisions

### H1. Four driver boot slots, reserved together in 6.2

`VBLK_PROC_NR` 11, `VCON_PROC_NR` 12, `VINPUT_PROC_NR` 13, `VNET_PROC_NR` 14 are appended after
`INIT`. `NR_BOOT_PROCS` goes 11 → 15, the stubs move to `15..=18`, and the fork pool base to 19,
leaving 13 fork slots under `NR_SERVED_PROCS = 32`. Each slot gets its `BootEntry` row, priv slot
and `ipc_to` wiring in 6.2; a later slice only adds the crate, its `user.ld`, the `kernel/build.rs`
row and its markers. **6.10 added a fifth, unreserved:** `VGPU_PROC_NR` 15, so `NR_BOOT_PROCS` is
16, the stubs are `16..=19`, the fork pool base is 20 (12 fork slots), `N_IMAGE` is 21 and
`USER_PRIV_ID` 21 with the stub priv ids at 22–25 — every stub and fork-pool marker moved by one in
the commit that added the slot (6.10's G1). This is the shape Phase 4 left for Phase 5 — VFS, MEM,
TTY and MFS all had wired slots before they had ELFs.

Reserving all four at once means the stub markers (`[as] stub A nr=11` …) and every
fork-pool-derived number in `tests/qemu-boot.expected` change **once**. The constant names above are
final; 6.2 adopted them.

**This overturned a written contract, and 6.2 amended it where it was written.** `com.rs` had
reserved `11..=14` for the stubs "regardless of the `boot-stubs` feature" and kept `FORK_POOL_BASE`
at 15 so that feature never renumbers a forked child; PM's `mproc.rs` documented the base as 15; and
`proc/table.rs` asserted `N_IMAGE == 16`, which 6.2 made 20 and 6.10 21. The property the contract
protects survives — with the stubs on or off, the pool stays where it is (19 after 6.2, 20 after
6.10) — and the numbers in all three places were rewritten each time.

**A boot process's priv id is its `IMAGE` index, which H1 did not count.** The four new rows take
priv ids `16..=19`, which had been the stubs' dedicated ids, so `install_stub_privs` would have
overwritten the driver slots' privileges at boot. 6.2 moved the stub priv ids above `USER_PRIV_ID`
(`N_IMAGE`, then 20) to `USER_PRIV_ID + 1..=4`, and two compile-time asserts pin the order. The
collision is invisible stub-free and shows as a hang, not a `FAIL`, on the default boot. Any later
image row moves `USER_PRIV_ID` and is caught by the asserts — as 6.10's `vgpu` row did (priv id 20;
`USER_PRIV_ID` 21; stubs 22–25). One thing the asserts do not cover is the stubs' own endpoints in
`user_stub.S`. Through 6.10 they were literals in the file with nothing tying them to `com.rs`, and
6.10 moved them by hand; since pre-Phase-7 chunk 4 `kernel/build.rs` computes them from `com.rs` and
passes them to the assembler as `-D` defines, and the file refuses to assemble without them (the
debt is struck in the [open-debt list](#open-debts-at-phase-6s-close)).

*Rejected:* a slot per slice (four rounds of marker churn); RS-started drivers (MINIX-authentic, but
needs RS fork/exec, dynamic `SYS_PRIVCTL` allow-lists and VM-mediated device mapping before the
first register read); reusing the unloaded PFS slot (the name lies until Phase 7 forces the renumber
anyway). A `virtio-gpu` slot was **not** reserved: 6.10 was optional work when this was decided, and
paid for its own — slot 15, above.

### H2. The kernel probes the virtio-mmio slots at boot — amends I4 and I9

Before loading the boot servers the kernel reads `MagicValue`, `Version` and `DeviceID` from each of
the 32 transport slots through the HHDM. For each boot driver that declares a `DeviceID`, it maps
the page containing the matching slot into that driver's device window, puts that slot's one INTID
on its `Priv::irqs` allow-list, and reports `(va, intid)` through a new `SYS_GETINFO` selector gated
on the caller's proc number, as `GET_RAMDISK` is.

This amends chunk 3. I4 had the kernel map a set of slots and the driver probe them; I9 made finding
the device "slice 6.2's problem". With five virtio devices that arithmetic fails: a driver that may
probe any slot needs every slot's SPI allowed, and 32 exceeds `NR_IRQ = 8`. Probing in the kernel
keeps I4's actual rule — **the allow-list follows the mapping** — and makes the list exactly one
entry long. The cost is three register reads of virtio knowledge in the kernel; feature negotiation
and everything else stay in `driver-rt`.

**A page holding two present devices is mapped to nobody; its drivers reach their registers through
the kernel** (as amended by 6.10's G2). Slots are `0x200` apart, so eight share a 4 KiB page and H2
maps whole pages: a driver mapped a page holding a second device would be handed that device's
registers. So `assign` gives an assigned device alone in its page **`Access::Mmio`** — the kernel
maps it the page — and one whose page holds **any second present device**, whether or not a driver
claims it (a stray `virtio-rng-device` counts), **`Access::Devio`**: no page is mapped to anyone,
the INTID and DMA run are given as for MMIO, and the driver makes each register access with the
`SYS_DEVIO` kernel call, which admits only offsets inside the caller's own 0x200-byte slot
(`virtio::devio_check`). The probe prints `access=devio` on such a device's line. The per-driver
register boundary is then real as **bug containment** — a driver cannot be handed a neighbour's
registers by mistake — and since 6.10 it is the slot, not the page, so it holds whatever the command
line does. `qemu-run.sh` still attaches every virtio device with an explicit `bus=virtio-mmio-bus.N`
and gives the disk, the console and the keyboard pages of their own (buses 0, 8, 16), because devio
costs a kernel call per register access; the network card (bus 24) and the GPU (bus 25) share the
fourth page and are both devio. It is not isolation: with no IOMMU a driver's device can DMA
anywhere (debt 10).

(As first written, and as built by 6.2–6.9, the probe **refused** such a page — neither device
assigned, a `[virtio] refuse` line per device. That held while every device had a page; 6.10's GPU
was the fifth device for four pages, and refusal would have cost it or its neighbour. The refusal
verdict and its line are gone, and the line is forbidden so a stale kernel is caught.)

A device that is absent is not an error: the driver is told so and idles. A **block** driver then
publishes nothing to DS, which is what makes H5 work — MFS reads the miss as "no disk". That is not
a rule for every driver: `vcon` (6.6, C4) publishes whether or not it has a device and answers
`ENXIO` without one, because nothing selects between consoles and a miss would carry no meaning.

*Rejected:* driver-side probing with every slot mapped; `VMCTL_MAP_PHYS` with a per-driver PA
whitelist (D1's deferred alternative — still deferred, until a driver is started after boot).

### H3. DMA memory is a third kernel-owned window

A virtqueue's descriptor table, rings and data buffers must be at guest-physical addresses the
driver knows. The kernel gives each virtio driver a run of **physically contiguous** frames, maps it
`RW_DATA` at a fixed VA in a new window above the ramdisk window, and reports `(va, pa, len)`
through `SYS_GETINFO`.

The run is **not** a loop of `alloc_frame`. That call takes the free list first and one frame at a
time, so successive calls are contiguous only by accident — not once anything has been freed, and
not across the end of a Limine region. The kernel instead **reserves one bump run per driver at
boot, before the first `free_frame`**, from a single usable region, and asserts the run is
contiguous. A new `mm::frame` entry point does this; nothing frees it. The run confines a *buggy*
driver's buffers, not a hostile one's descriptors: the device DMAs to whatever physical address the
driver writes (debt 10).

**One request in flight per driver.** A BDEV transfer is at most one 4096-byte block
(`BDEV_MAX_IO`), so virtio-blk's bounce buffer is one page; the device's 512-byte sectors are the
driver's translation (eight sectors per block), not a second block size anywhere above it. The run
is sized for the queue structures plus that one buffer, and a deeper queue is a later optimisation
with no consumer.

Drivers **bounce**: a BDEV or CDEV request's payload moves between the client's grant and a DMA
buffer with `SYS_SAFECOPY`, exactly as `memory` moves it to and from the ramdisk today. The device
never sees a client's pages.

*Rejected:* a VM `alloc_contig` plus a `umap`-style kernel call (MINIX-authentic, but two new calls
and a PA disclosed on request rather than at boot); pinning and mapping the client's granted pages
for zero-copy I/O (a real optimisation with no consumer that needs it).

### H4. Modern virtio-mmio only

Version 2 of the MMIO register layout, which QEMU provides under `-global
virtio-mmio.force-legacy=false`. `VIRTIO_F_VERSION_1` is required; queues are split virtqueues; no
indirect descriptors, no `EVENT_IDX`, no packed rings. A version-1 transport is refused with a
`[diag]` line naming the flag that was forgotten — the define-and-refuse rule in
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#define-and-refuse-never-fold-into-enosys).

*Rejected:* supporting QEMU's legacy default, which is a second register layout and a second queue
setup path for a transport no current device needs.

### H5. The root backend is chosen by what is attached

*Superseded by
[pre-Phase-7 chunk 9](./phase-7-prep.md#chunk-9-the-ramdisk-ruling-h7-and-the-firmware-framebuffer-boot):
the ramdisk root is retired, MFS mounts through `vblk` or not at all, and the boot named below is
`MINIXRS_ROOT=rootless`, hand-run. The text is kept as Phase 6 decided it.*

virtio-blk publishes itself to DS **whenever H2 found it a device**, in `init_fresh` and before
anything that can block; whether the device carries a minix.rs root is decided afterwards. A driver
with a device but no root answers `ENXIO` to every BDEV request, on every minor. MFS asks DS for the
virtio name first, **probes it with one zero-length `BDEV_READ`**, and takes the `memory` name when
the lookup misses or the probe is refused. So what is attached is the selector: with a virtio disk
carrying a root the root is on it, and otherwise the root is the ramdisk. Since 6.4 "otherwise" has
two forms. A disk **without a root** — the machine boots from it, the driver declines it, the probe
is refused — is the `MINIXRS_ROOT=ramdisk` boot CI runs. **No virtio-mmio disk at all** — the lookup
misses — was 6.3's second CI boot and can no longer be one, because a machine with no disk has
nothing to load a kernel from; it is reached by hand, with the boot disk on a transport only the
firmware reads (`MINIXRS_ROOT=nodisk`). No kernel command line, no compile-time feature, no ABI
change.

*Amended by 6.3 (its decision B1).* This paragraph first read "publishes itself to DS only when …
the device carries a minix.rs root". That cannot be built: the root check is two device reads, each
of which blocks in `RECEIVE` for a completion interrupt, and `init_fresh` — the only place a publish
can precede MFS's lookup in the DS chain — must not block. Publishing after the check lets MFS look
the name up before it exists and fall back on a healthy disk, depending on scheduling. The publish
therefore says "a device is here" and the probe asks "is it a root"; the answer to the second is
synchronous, because a `SENDREC` to a driver still in its root check simply waits.

**The selection lives in MFS alone.** VFS also looks up `memory` in DS, but as the **character**
peer behind `/dev/null` and `/dev/zero` (5.11), not as a block device. Pointing that lookup at
virtio-blk would send those nodes to the block driver. VFS's lookup does not change.

**"Carries a minix.rs root" is the image-header check `memory` already performs** — the 32-byte
header in block 0's boot area and the tail label in the reserved last zone — run against **minor 0
as H6 defines it**, not against the raw device. In 6.3 minor 0 was the whole raw image, so the check
read LBA 0. Since 6.4 minor 0 is the partition the GPT lookup selected, so the same check reads that
partition's first and last blocks — after the driver has accepted the partition table, found exactly
one partition of the root type, checked its alignment and declined a read-only device (6.4's P7).
Run against LBA 0 of a GPT disk it would find the protective MBR, decide the disk is not a root, and
fall back — which the marker files would catch, but which the design must not invite. A raw,
whole-disk MinixFS image is consequently no longer a root: it reads `root FAIL gpt signature`.

The risk is a silent fallback that reports a broken virtio driver as a healthy ramdisk boot. It is
closed by the marker files, not by the code: the disk boot's expected set **requires** a root line
naming the virtio backend, so a fallback fails that boot.

*Rejected:* a `root=` key on the Limine command line (the kernel parses none, and the answer would
have to travel to MFS through a new payload field); a cargo feature (a flag day per build, and two
kernels to keep green).

### H6. One GPT disk, built by a host Rust tool

`tools/mkimage` is a host crate in the `tools/gen-c-headers` / `tools/mkfs-mfs` mould, not the shell
script [`../plan.md`](../plan.md) originally named: it has to run identically on macOS and the
ubuntu runner, and `parted` / `mtools` / `hdiutil` are what `qemu-run.sh` was written to avoid. It
writes a GPT, a FAT32 ESP holding Limine, its config and the kernel, and a MinixFS partition. The
partition's bytes are `rootfs.img` — the image `kernel/build.rs` already produces with the
`mkfs-mfs` library and packs into the boot archive — copied in byte for byte: the tool takes the
file and does not call that library itself, so the disk's root and the ramdisk's are one image by
construction (6.4's P2).

**Minor 0 is the root filesystem, on every block driver.** MFS mounts and serves the filesystem
through minor 0 alone and answers `ENXIO` to a `FS_READSUPER` for any other minor; VFS mounts with
minor 0. Rather than change both, minor 0 is *defined* as "the root filesystem this driver serves":
the whole ramdisk on `memory` (as today), the whole raw image on virtio-blk in 6.3, and since 6.4
the partition **virtio-blk** finds by its **partition type GUID** — never by index. The whole disk
is minor 1 and GPT partition *n* is minor `1 + n`. `BDEV_MINOR_RAMDISK` gains a `BDEV_MINOR_ROOT`
alias with the same value, so new code says what it means and no existing value moves. MFS's FS-band
handlers and VFS are unchanged, which is D3's promise; the one request for another minor is the
`bdev.minor` boot probe 6.4 added to MFS's prologue (its P6), a read of block 0 of minor 1 that
exists so the minor table is run by a boot and not by host tests alone. (MFS's denial battery also
names a minor — `BDEV_MINOR_NONE`, the one no driver serves — but that is a request for a device
that does not exist, on purpose.)

The GPT parser is a host-tested module of `driver-rt`; the type GUID is a minix.rs-specific constant
in `kernel-shared`, shared with `tools/mkimage`. Any crate the tool pulls in is BSD/MIT/Apache and
passes `cargo deny` (as built it pulls in none: the GPT and FAT32 writers are hand-written).

*Rejected:* two drives — a `fat:rw:` directory for the firmware and a raw MinixFS disk for the root
— which is where 6.3 starts and deliberately not where the phase ends: the milestone is a machine
that boots from its disk. Also rejected: MINIX-shaped minors (0 = whole disk) with VFS passing the
root's minor in `FS_READSUPER` — more honest numbering, but MFS and VFS both change in 6.4, which
D3's "unchanged MFS" exists to avoid.

### H7. The ramdisk stays for the whole phase

D3's contract and the prep tracker's sequencing rule both hold to the end of Phase 6: the `rootfs`
blob is packed, `memory` serves it, and the ramdisk root stays green as the second backend. Since
6.4 the boot that keeps it green is the rootless-disk **fallback** boot rather than a boot with no
disk: the firmware needs a disk to read the kernel from, so every boot now attaches one. Whether to
stop packing the blob is still a Phase 7 decision.

### H8. Keyboard to TTY is notify-then-pull

The keyboard is its own driver process (`virtio-input`), not part of TTY. When it has events it
`NOTIFY`s TTY; TTY pulls them with the existing `CDEV_READ`, which the driver answers from its
buffer without ever blocking. No new request number. The driver delivers raw key codes and TTY owns
the keymap and line discipline — so a second keyboard source is a second driver, not a second
keymap.

Both edges have to be opened in `ipc_to`, each with its reverse reply edge; the 5.4 lesson is that
every entry costs a pair of bits.

*As built by 6.8.* Neither edge needed opening: since 6.2 every boot server is `SRV_T` with `ipc_to`
over every active slot, so `vinput` → TTY and TTY → `vinput` were already there, and nothing under
`kernel/src` changed. "Raw key codes" became a 4-byte `KeyEvent` record on Linux evdev codes. Two
things this decision did not say were added: the driver answers **TTY and nobody else** (`EPERM` to
every other endpoint), and its waiter is seeded with TTY's endpoint, so the first key notifies
without TTY having asked. See
[6.8](#slice-68-virtio-input-keyboard--sub-milestone-non-headless-boot).

*Rejected:* a new push message on the CDEV band (a request number whose only purpose is to avoid a
`NOTIFY`); the keyboard inside TTY (MINIX's own shape, and no new slot — declined in this session in
favour of one driver per device).

### H9. The framebuffer comes from Limine, and TTY owns it

The kernel adds a Limine framebuffer request; QEMU supplies the device with `-device ramfb`, which
edk2 exposes as GOP. The kernel pre-maps the framebuffer into TTY in its own window and reports
base, width, height, pitch and pixel format through `SYS_GETINFO`. TTY writes every console byte to
the UART **and** to the framebuffer, so no serial marker moves and CI — which keeps `-display none`
but still gets a framebuffer — runs the same code path a window boot does.

**Since 6.10 the framebuffer has a second source**, and it is the default one (6.10's G5, G12). The
runner attaches a `virtio-gpu-device` instead of `ramfb`; edk2 does not drive it, so Limine reports
no framebuffer, and the kernel — having accepted none and assigned a GPU — allocates the **GPU
surface** itself (469 contiguous frames, at `ramfb`'s measured mode), records it as the accepted
framebuffer with `source = GPU`, maps it into TTY at the same `FB_VA`, and reports it through the
same selector (which gained a `source` byte). TTY draws on it with the unchanged renderer and
`NOTIFY`s the GPU driver, which scans it out. `ramfb` remains a hand-run fallback
(`MINIXRS_FB=ramfb`); Limine's framebuffer, when there is one, always wins.

The text renderer is a host-tested library half of `drivers/tty`, in the `fs/mfs` lib/bin shape. The
font is a bitmap font under a BSD or MIT licence, vendored with its attribution recorded — Spleen
(BSD-2-Clause) is the working choice. Kernel messages and `[diag]` lines stay serial-only: the
screen shows what user space writes to fd 1 and 2, which is what a console is.

**The mapping class follows from `map_page_in`'s invariant**, which asserts that a device mapping is
not usable RAM and a normal mapping is. A firmware framebuffer outside the frame allocator's usable
regions can only be mapped **device**. If Limine reports one that overlaps a usable region, the
kernel first **removes that range from the allocator** — otherwise a normal mapping would pass the
assert and teardown would `free_frame` the screen — and then maps it device. Either way a firmware
framebuffer is a device mapping. **The GPU surface is the other case**: it is RAM the kernel took
from the allocator, so the same invariant makes it a **normal** mapping (6.10's G5), and nothing
keeps teardown from freeing it but TTY never exiting (a debt, with the DMA runs'). The renderer is
written for the stricter of the two — aligned stores only, never an unaligned or merged access,
which Device memory faults or mishandles — and is correct on both.

*Rejected:* virtio-gpu as the milestone path (nothing visible until virtqueues work, and a whole
driver between TTY and its first pixel — it was 6.10 instead, built under the renderer 6.7 had
already proved); a kernel log tap onto the screen.

### H10. virtio-net gets no request band in Phase 6

Every band below `NOTIFY_MESSAGE` is allocated and there is no network stack to be a client. 6.9's
proof is driver-local. A band is allocated by the slice that brings the first consumer, as a
deliberate ABI decision about where it lives.

*Rejected:* opening a band above `0x1000` now for a protocol nothing speaks.

### H11. The transport is a trait

`driver-rt` separates the transport (register access, feature negotiation, queue setup, notify,
interrupt acknowledge) from the virtqueue and from each device. 6.10 added the second
implementation, `DevioTransport` (the same register layout reached through `SYS_DEVIO`), and an
`AnyTransport` enum `adopt` hands every driver, so no driver names its transport; Phase 8's PCI
transport is the third. Nothing else is done for x86_64 in this phase.

### H12. D8 ruling: all of this is additive

New endpoints after `INIT`, new `SYS_GETINFO` selectors, new `/dev` nodes, the `IRQ_*` constants of
I2: none moves a value the generated C headers already emit for an existing name, so none is an ABI
bump and the musl fork needs only regenerated headers. `NR_BOOT_PROCS` **does** change value and is
emitted into `com.h`; no C reads it.

This is a ruling. **If it is wrong** — if some C in the fork depends on `NR_BOOT_PROCS` or on a stub
endpoint — the cost is a coordinated fork bump and submodule bump in 6.2's PR. 6.2 checks the fork
for both before relying on it.

6.10 extended it to the phase's one new kernel call: `SYS_DEVIO` (`KERNEL_CALL + 18`) is emitted
into `callnr.h` and `NR_KERN_CALLS` goes 18 → 19 — additive, no existing value moved — and the fork
reads none of `NR_KERN_CALLS`, `NR_BOOT_PROCS`, `KERNEL_CALL` or any `SYS_*` kernel-call value
(checked at 6.10's Task 0 against the fork's `minixrs` branch at `ff8769aa`).

### Standing rules carried in, not re-decided

- **No polling driver** (I12). Every driver blocks in `receive` between requests; a driver that
  spins on a used ring passes under TCG and proves nothing.
- **Mask before EOI; quiesce the device, then `IRQ_ENABLE`** (I7, I12). I12 was first written as
  drain, acknowledge at the device, `IRQ_ENABLE`. A virtio-mmio line is level-triggered on
  `InterruptStatus`, so for virtio the acknowledgement precedes the used-ring walk: a completion
  landing between the last pop and a late acknowledgement would be acked away and the re-arm would
  find the line low. `driver-rt`'s crate documentation is the one place the virtio order is written.
  This rule used to say the drain-first order still fitted the PL011; 6.5 found the same race there
  — a byte landing between the last `RXFE` test and a later `UARTICR` write — and TTY's receive loop
  acknowledges first as well (6.5's R4). I12's text now states the one order.
- **A block driver does not depend on the filesystem format**
  ([`servers-and-drivers.md`](../conventions/servers-and-drivers.md#block-drivers)). virtio-blk's
  "is this a minix.rs root" check in H5 is the device-level image header `memory` already verifies,
  not a superblock read.
- **Counts in markers are recomputed from constants**, never copied from a design document
  ([`testing-and-markers.md`](../conventions/testing-and-markers.md#markers)).

---

## Slice decomposition

Ordering rationale: **interrupts first**, because every driver after it is interrupt-driven and
I11's idle path is a precondition of the first one that blocks. **Transport second**, proved against
a device that then becomes the first real driver. **Disk before console**, because the disk root is
the phase's riskiest path and the ramdisk covers for it until it is green. **Serial input before the
framebuffer and keyboard**, because 6.5 settles how VFS waits on a console, and the keyboard reuses
the answer. **Net last**: it has no consumer and nothing waits on it.

Each slice gets its own `docs/superpowers/specs/` design and `docs/superpowers/plans/` plan; this
file links to them as they land and does not restate them.

### Slice 6.1: `SYS_IRQCTL` + the kernel idle path + `HARDWARE` NOTIFY

**Design:**
[`2026-09-29-sys-irqctl-design.md`](../superpowers/specs/2026-09-29-sys-irqctl-design.md), decisions
`I1…I14`. H2 amends I4 and I9 for slices 6.2 onward; 6.1 itself is unaffected — its one allow-list
entry is INTID 33 on TTY.

**Scope:** as the design's §1 table. The idle path (I11) may land as its own PR ahead of the call if
its two measurements say the empty run queue is reachable today — the 5.10a / 5.10b precedent for
splitting a slice whose halves prove different things.

**Proof:** `[diag tty] irq ok` after two interrupt rounds; `do_irq: unexpected INTID` forbidden; the
four mutations of I13, each observed and reverted. Under the opt-in `idle-probe` feature (I14),
`[idle] wake ok` plus I14's two idle-path mutations.

**Measured (2026-11-08):** the empty run queue is unreachable in today's boot, and `wfi` returns
with `PSTATE.I` set. So 6.1 is one PR, not split.

**Plan:** [`2026-11-08-sys-irqctl.md`](../superpowers/plans/2026-11-08-sys-irqctl.md). **Status:
done** (checked in the Status list above).

**Debt carried: CI does not exercise the idle path.** It is proved only under `idle-probe`, which CI
does not build. Correct it when the default boot first idles, at the latest Phase 7's shell: promote
`[idle] wake ok` to a required marker and delete `idle-probe`. Details in I14.

**Debt carried: three items from 6.1's execution.**

- ~~`deliver_irq`'s immediate-delivery path (owner `RECEIVE`-blocked when the line fires) is
  verified by reading only.~~ **Paid by 6.3:** virtio-blk's completions take it whenever the driver
  is already blocked in its source-filtered `RECEIVE` when the line fires — measured for the two
  root-check completions (2 immediate, 0 deferred) — and 6.3's mutation 7 disables it and hangs the
  disk boot at the root check while the ramdisk boot and TTY's `irq ok` are unmoved. A completion
  landing between `notify` and the driver's receive takes the deferred arm instead, which is equally
  correct.
- ~~6.5 must retire or rescope TTY's post-proof `irq FAIL extra` guard, since RX interrupts will
  legitimately arrive after the TX proof.~~ **Paid by 6.5:** the guard and its `extra_reported`
  field are deleted. The proof's last round now sets the receive masks and the same object
  (`IrqService`) services the line from then on; what the guard caught — a line that keeps firing
  with nothing to service — is rescoped to 64 **consecutive** notifications that drain no byte,
  which print the forbidden `[diag tty] rx FAIL storm` and leave the line masked. The threshold is a
  guess (6.5's ruling R5), held by host tests on the counter, not by a boot.
- `Priv::irqs` is never cleared on exit or exec, contradicting I4 ("the allow-list follows the
  mapping"). Unreachable today: only `USER_PRIV_ID` is assigned at runtime and no device owner
  execs. The slice that reuses dedicated slots must clear `irqs` on exit and at exec's point of no
  return.

### Slice 6.2: `driver-rt` — transport, virtqueues, DMA, driver slots

**Goal:** everything a virtio driver stands on, proved by one device answering.

**Scope:** H1's four slots; H2's boot probe and `SYS_GETINFO` selector; H3's DMA window; H4's
transport and split virtqueue in `driver-rt` behind H11's trait, with the queue arithmetic
host-tested; the `IrqLine` type (claim in `new`, `rearm()` for `IRQ_ENABLE`) moved into `driver-rt`,
and TTY migrated onto it. That migration owes the three things I12 lists: the dependency and its
`Cargo.toml` comment, the convention line in `servers-and-drivers.md`, and the
`drivers/driver-rt/src` watch entry in `kernel/build.rs`. H1's three amended texts (`com.rs`,
`mproc.rs`, `table.rs`'s `N_IMAGE` assert). `qemu-run.sh` gains a virtio-blk-device on a raw image,
pinned to its bus per H2, and the `force-legacy=false` global. `virtio-blk` is loaded as the first
consumer but serves nothing yet.

**Measure first:** unverified fact 1, with a second device attached for the measurement; H12's check
of the fork.

**Proof:** virtio-blk reports the negotiated feature bits and the disk's capacity read from device
configuration space, matching the image's size; a version-1 transport produces the refusal line; two
devices pinned into one page produce the probe's refusal line (as built; 6.10 replaced that refusal
with `SYS_DEVIO`, and a host test of `assign` now holds that two devices in one page are both
devio); the stub and fork-pool markers carry their new numbers.

**Design:** [`2026-11-09-driver-rt-design.md`](../superpowers/specs/2026-11-09-driver-rt-design.md),
decisions `T1…T14`; the findings beyond H1…H12 (the stub priv ids, the any-second-device sharing
rule) are listed in its §8. **Plan:**
[`2026-11-09-driver-rt.md`](../superpowers/plans/2026-11-09-driver-rt.md). **Status: done** (checked
in the Status list above).

**Measured (2026-11-21, QEMU 11.0.3):** `bus=virtio-mmio-bus.N` is transport slot `N` at
`0x0A00_0000 + N * 0x200` (buses 0 and 8 observed, in different pages, with no reversal; bus 16
observed by 6.8; bus 24 inferred), so `BUS_VBLK = 0`. The HHDM reaches all 32 transports with no
fault. edk2 boots Limine from the `fat:rw:` drive with the blank disk attached and no `bootindex`;
the kernel banner arrives in about 7–8 s either way. An empty transport reads magic `0x74726976`,
`Version 2` and `DeviceID 0` under `force-legacy=false`; without that flag every slot reads `Version
1`. The musl fork reads none of `NR_BOOT_PROCS`, `STUB_*`, `NR_STUB` or `FORK_POOL` (H12 stands).
The default boot passes 148 marker checks. Full figures: the design's §5 T14 and §6.

**Amendments to phase text.** H1 gains the priv-id consequence, H2's shared-page rule is "any second
present device" (not "more than one driver's device"), and the acknowledge-before-walk order for
virtio is in the standing rules — each rewritten where it is stated above. One finding touched a
later slice: all four transport pages are taken by the four pinned devices (buses 0, 8, 16, 24), so
6.10's `virtio-gpu` had no page of its own. **6.10 shared one**: the GPU is on bus 25 in the network
card's page, and H2 was amended so that a shared page is mapped to nobody and both its drivers reach
their registers through a new kernel call, `SYS_DEVIO`, bounded by the 0x200-byte slot (6.10's G2,
G3). The alternatives this finding named — a narrower granule (none exists), dropping a device, the
PCI transport (Phase 8) — were not needed.

**Debts carried: the DMA run's lifetime, and what 6.2 left for its consumers.**

1. **A virtio driver cannot exit or exec** (owner: whichever slice first lets one exit or restart —
   no Phase 6 slice does). `do_exit` and `do_exec` halt the kernel, and `VMCTL_PT_UNMAP` answers
   `EPERM` inside an assigned driver's DMA window, because the run is ordinary RAM and teardown
   would free it while the device may still write to it. Pay with a device-reset path (`Status`
   written 0 before the run is freed), which removes the three guards. The same slice owns `do_fork`
   of an assigned driver, which would share the register page with a child that holds no assignment
   (unreachable today), and the 6.1 item that `Priv::irqs` is never cleared.
2. ~~**Sub-word config access** (owner: 6.8 — 6.6's `virtio-console` takes no feature that makes a
   configuration field valid and reads none, so the debt passed it by). `config_read_raw` performs
   aligned 32-bit reads, valid only for 32- and 64-bit fields; virtio requires matching widths for
   narrower ones, so typed reads are needed.~~ **Paid by 6.8, for 8-bit fields:** `Transport` has a
   byte-wide raw read and write, and `driver-rt` has `config_read_u8`, `config_write_u8` and
   `config_write_then_read_u8` over them. `vinput`'s kind check and its device name go through them,
   and the name in its `virtio ok` marker is the boot's proof that they read the right bytes. There
   is still no 16-bit accessor, by ruling: no driver has a `u16` field to touch, and the first that
   does adds a pair of methods.
3. **Queue depth** (owner: the first slice that allocates a network band — re-pointed by 6.9, which
   carried it past by ruling, its spec's N3). `VirtQueue`'s bookkeeping arrays are fixed at
   `QUEUE_SIZE` (8); a deeper receive queue needs a const generic. Eight receive buffers are ample
   for a link with one frame each way, and the const generic has no consumer until something can
   flood the receive queue — a network stack.
4. ~~**No "device broken" signal** (owner: 6.3).~~ **Paid by 6.3:** `pop_used` returns `Result<_,
   QueueFault>` (`BadId`, `NotInFlight`, `Runaway`), a fault is sticky, and the driver answers one
   with `virtio FAIL step=io` and `EIO` from then on.
5. ~~**`VirtQueue<'a>` holds `&mut [u8]` over memory the device writes** (owner: 6.3), and
   `VirtQueue::add` / `Transport::queue_enable` are safe functions taking raw physical addresses.~~
   **Paid by 6.3** with the typed handle: `driver-rt`'s `dma.rs` has one `unsafe` constructor
   (`DmaRegion::new`, over the kernel's `GET_DMA` report), the queue's memory is split off it as a
   `QueueMem` no buffer handle can overlap, every `DmaBuf` is carved from the remainder with bounds
   checked, and the queue and transport take handles — no reference into device-written memory
   exists and no physical address is typed by a driver.
6. ~~**`notify` has no barrier of its own** (owner: 6.3).~~ **Paid by 6.3:** `notify` issues its own
   `SeqCst` fence before the `QueueNotify` write. Verified by reading only — removing it moves
   nothing under TCG (6.3's mutation 9).
7. ~~**The local iteration timeout** (owner: 6.3, which adds a second boot).~~ **Paid by 6.3** by
   measurement: 300 s stays. See 6.3's figures below.
8. ~~**`[dma] vblk` does not assert `pa=`** (owner: 6.3).~~ **Paid by 6.3:** `root ok blocks=256
   tail=1` is two blocks the device wrote through the run's physical address and the driver read
   through its virtual one, so a `pa` that named other memory fails the root check.
9. **A wrong register page and a missing `VERSION_1` are caught only indirectly** (owner: 6.4, which
   first requests an optional feature). On QEMU an empty slot reads good magic, so the `DeviceID`
   check is what refuses a page one off; and a driver that omits `VERSION_1` is *not* refused by
   QEMU, so only the exact `features=` marker text and the host tests catch it. **Recorded by 6.4,
   not paid:** its mutation 8 omitted `VERSION_1` with optional features requested — the driver
   printed `virtio ok features=0x200 …`, QEMU kept the device fully working, and three host tests
   failed (two in `driver-rt`, one in `virtio-blk`). The marker text is now `features=0x100000200`.
   No new guard was added; the debt stands as described.
10. **No IOMMU: a virtio driver is in the TCB for memory integrity** (owner: Phase 8, or whichever
    platform gains an IOMMU). A queue enabled with `DRIVER_OK` carries raw physical addresses the
    device DMAs to, so the one-page register mapping, the one-entry allow-list and the 64 KiB DMA
    window contain a buggy driver, not a hostile one. The five driver rows get every kernel call,
    and every other `SRV_T` image row every call but 6.10's `SYS_DEVIO` (`kernel/src/proc/table.rs`)
    — the same statement from the other side. Pay with an IOMMU (or an SMMU stage-2 per driver) and
    descriptor addresses the kernel validates or translates.

### Slice 6.3: `virtio-blk` behind BDEV + root backend selection

**Goal:** D3's promise — virtio-blk under an unchanged MFS.

**Scope:** `BDEV_READ` / `BDEV_WRITE` served from the request queue, completion by interrupt; the
bounce path of H3; `EIO` for a device-reported failure, the errno
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#block-drivers) reserved for it;
H5's DS-name selection (as built: the name plus a zero-length probe the driver answers — B1), **in
MFS only** — VFS's `memory` lookup is the `/dev/null` / `/dev/zero` peer and does not move. The disk
is a **raw, whole-disk** MinixFS image — the bytes `build_rootfs` already produces — written to a
file under `target/`. No partitions yet: minor 0 is the whole image (H6), so H5's root check reads
LBA 0.

**Proof:** the full MFS battery — read, `fs.write ok`, create/truncate, the `/etc/holey` hole probe
— is **byte-identical** on the two backends apart from the one line naming the backend (as built and
measured: `[diag mfs]` and `[diag vfs]`, each compared as that server's first-occurrence stream, are
identical apart from the `bdev.ds ok name=` line; the raw interleaved logs are not byte-comparable).
Two boots, with and without the disk, each with a marker file that requires its own backend. A
mutation that drops the `IRQ_ENABLE` hangs the disk boot at its second request.

**Design:**
[`2026-11-21-virtio-blk-design.md`](../superpowers/specs/2026-11-21-virtio-blk-design.md), decisions
`B1…B11`. **Plan:** [`2026-11-21-virtio-blk.md`](../superpowers/plans/2026-11-21-virtio-blk.md),
whose ledger records every ruling made during the run. **Status: done** (checked in the Status list
above).

**Measured (2026-11-21, QEMU 11.0.3, 300 s local boots).** At the merge base both of two boots pass
148 checks, the last required marker at 48.1% and 55.7% of the log, the IPC counter at 32.3 M and
31.9 M. On the branch the disk boot passes 157 checks and the ramdisk boot 152; the last required
marker lands at 66.8% of the disk log and 48.1% of the ramdisk log (measured before the
`bdev.partial` probe, which adds three BDEV requests — read block 0, the partial write, read the
tail back — and so four device transfers on `vblk`, where the partial write is a read and a write).
The local 300 s and CI's 600 s per boot both stay; CI's job `timeout-minutes` goes 50 → 65 for the
second boot. `[diag mfs]` and `[diag vfs]`, compared as each server's first-occurrence stream, are
identical on the two backends apart from the `bdev.ds ok name=` line (`tools/diff-backends.sh`).
Both completion interrupts counted for the driver (proc 11) — the root check's two, on a 90 s disk
boot — were delivered immediately, none deferred. That run counted only those two; a completion
landing before the driver's receive would be deferred, which is equally correct.

**Refusal boots.** A blank disk: `root FAIL label`, then MFS's `bdev.root vblk rc=-6
fallback=memory` and a fully working ramdisk root; that log fails both backends' marker sets, as it
should. The root image attached `readonly=on`: bring-up, the root check, the mount and every read
pass, and each write fails with `EIO` (`bdev.partial FAIL write rc=-5`) without the device being
marked broken; the image is unchanged afterwards.

**Mutations.** Nine, each applied, booted and reverted; the full table is in the design's §3. Seven
moved as predicted. Dropping `notify`'s fence and acknowledging after the walk each moved nothing
under TCG, as expected. **Skipping the read in a partial write moved nothing at first** — no host
test and no marker reached it — so the slice added the `bdev.partial` boot probe, and the mutation
now gives `bdev.partial FAIL clobbered` on the disk boot.

**Amendments to phase text.** H5's first paragraph is rewritten above (publish on a device, probe
for a root). 6.1's `deliver_irq` debt and 6.2's debts 4–8 are marked paid where they are listed.

**Debts carried.**

1. ~~**`VIRTIO_BLK_F_RO` is not negotiated** (owner: 6.4, the first slice to request an optional
   feature — 6.2's debt 9 already sends it there). A read-only disk mounts as a root and fails at
   the first write instead of being declined or mounted read-only.~~ **Paid by 6.4, and held by a
   hand-run boot only:** the driver requests the feature and declines a read-only disk as a root
   (`root FAIL readonly`); MFS falls back. 6.4's mutation 5 removes the gate and the old behaviour
   returns — in a `readonly=on` boot run by hand. Under that mutation no host test fails, and no CI
   boot attaches a disk `readonly=on`, so nothing that runs unasked would notice the gate gone. That
   gap is 6.4's debt 9.
2. **The interrupt orderings are proved by reading only** (owner: whichever slice first boots under
   a non-TCG accelerator or a multi-queue device). Acknowledge-before-walk and the fence before
   `QueueNotify` cannot be made to fail under TCG.
3. **`fs.trunc ok n=0` cannot see a dropped truncate** (owner: the next slice that touches `init`'s
   write battery). With every device status read as success on a read-only disk it still passes; it
   should read the file back.
4. **A hang in the root check has one signature** (owner: none — recorded so the next reader does
   not hunt for a difference). A lost re-arm and a lost immediate delivery both show `virtio ok`
   followed by silence from `vblk` and MFS.
5. **One request in flight, completed synchronously** (owner: the slice that first needs throughput
   — none in Phase 6). The driver does not return to its main loop while a request is outstanding,
   so a second client waits in `SENDREC`.
6. **`vblk` is a DS name any server could publish** (owner: Phase 8, with the rest of the DS trust
   model). MFS trusts whoever answers the name and the zero-length probe. Not reachable from user
   processes, whose IPC mask excludes DS.
7. **The no-root fallback has no standing boot** (owner: 6.4, which builds disk images with a host
   tool and can attach a rootless one cheaply). CI boots a good disk and no disk; the third state, a
   disk without a root, was booted once by hand. Deleting the driver's no-root `ENXIO` arm, or a
   root check that accepts a bad label, leaves both CI boots and `diff-backends.sh` green — mutation
   5 was observed only on the blank-disk boot. `root::select` is host-tested; the driver's gate,
   MFS's revoke-and-regrant and the `bdev.root vblk … fallback=memory` line are not. **Partly paid
   by 6.4.** *Covered:* the `ENXIO` gate and the fallback line. The ramdisk boot CI is configured to
   run is now the rootless-disk fallback boot; answering `0` in place of the gate's `ENXIO` (6.4's
   mutation 4) fails that boot's marker set (observed locally, stub-free), and since 6.4's review
   round the gate is a pure function, `part::locate`, that three host tests hold. The fallback line
   is required by the ramdisk marker file. *Still owed* (6.4's debt 10): a root check that accepts a
   bad label still passes every CI boot, because the rootless disk is refused at `no root partition`
   before any label is read — `root FAIL label` was seen only under the hand-run mutations 1, 2 and
   10b; and no mutation was run against MFS's revoke of the declined driver's grant. *Given up in
   exchange:* the standing boot of the *no-device* state, which is 6.4's debt 2.

The two write-back orderings [`phase-6-prep.md`](phase-6-prep.md) carries from Phase 5 are **not**
discharged by this slice or by 6.4's persistence proof. `lseek` itself landed in pre-Phase-6 chunk 5
and does not reach them (they need a failure injected between two steps of one FS operation, not a
seek), and no slice here adds that. They stay owed on that tracker.

### Slice 6.4: `tools/mkimage` — one GPT disk — sub-milestone: disk root

**Goal:** the machine boots from its disk.

**Scope:** H6 — the host tool, the GPT module in `driver-rt`, the minor layout in virtio-blk (minor
0 the GUID-selected root partition, 1 the whole disk, `1 + n` partition *n*), and H5's root check
moved onto that partition. `qemu-run.sh` attaches the one image as a virtio-blk-device and drops the
`fat:rw:` directory.

**Flush.** virtio-blk negotiates `VIRTIO_BLK_F_FLUSH` and issues `VIRTIO_BLK_T_FLUSH` before
replying to a `BDEV_WRITE` — as built, after every device write that succeeded, and not after a
zero-length write, a refused grant or a failed device write — write-through, with no new BDEV
request. A device that does not offer the feature is used read-write anyway, with a `[diag]` line
saying so.

**Measure first:** unverified fact 2 — measured, and edk2 can (below), so no second attachment was
needed. CI's firmware was not measured within the slice (debt 7; since read, and it can). If it
cannot boot from a modern virtio-mmio disk, the fallback is a second, firmware-only attachment of
the **same** image file — recorded as a deviation, not adopted quietly.

**Proof:** no `fat:rw:` in the QEMU command line; `/bin/hello` exec'd from the MinixFS partition; a
write to the root survives into a second boot of the same image, which the ramdisk could never show;
the GPT disk's boot reports a root minor whose first block is not LBA 0.

The persistence proof shows that writes **reach the device**, and nothing more. It cannot prove the
flush: with a raw image, QEMU's writes land in the host page cache at once, so a second boot sees
them with or without a guest flush, and `cache=writethrough` would only hide the difference. The
flush is evidenced by its completion status in one `[diag]` line (`flush ok n=1`), and dropping it
is recorded as a mutation that moves that one line and nothing else — the reboot still passes — with
the honest record [`testing-and-markers.md`](../conventions/testing-and-markers.md#mutation-testing)
asks for, rather than claimed as covered.

**Design:**
[`2026-11-21-mkimage-gpt-disk-design.md`](../superpowers/specs/2026-11-21-mkimage-gpt-disk-design.md),
decisions `P1…P11`. **Plan:**
[`2026-11-21-mkimage-gpt-disk.md`](../superpowers/plans/2026-11-21-mkimage-gpt-disk.md), whose
ledger records every ruling made during the run. **Status: done** (checked in the Status list
above).

**Measured (2026-11-21 and 2026-11-22, QEMU 11.0.3, Homebrew edk2-stable202408, macOS on Apple
Silicon).**

- *Unverified fact 2.* edk2 boots from a modern (version 2) virtio-mmio disk: it loads Limine from
  `VenHw(837DCA9E-…,0000000A00000000)`, the kernel boots, and `vblk` then brings the same device up.
  The driver's reset recovers the device from whatever state the firmware left it in.
- *The image.* edk2 and Limine read `mkimage`'s FAT32 and GPT on the first image built. macOS's
  `fsck_msdos -n` finds the ESP clean, and `gpt -r show` and `hdiutil imageinfo` read the partition
  table. The image is 38 797 312 bytes (75 776 sectors) and about 7.4 MiB on disk, written sparsely;
  the ESP has two FATs of 540 sectors, its first data sector at 1112, and 68 520 clusters against
  the FAT32 bound of 65 525.
- *The runner.* A nested cargo inside the cargo runner completes in about a second with no wait on
  the build lock, so the tool is built in the shared target directory. (Measured before `mkimage`
  existed, as a `cargo build` of another host crate from a stand-in runner; the real `cargo run -p
  minixrs-mkimage` has run inside every boot since.)
- *What QEMU offers.* The accepted feature word is `0x100000200` (`VERSION_1 | FLUSH`) for a
  writable raw drive and `0x100000220` (`+ RO`) with `readonly=on`.
- *The boots.* The disk and ramdisk boots each pass 165 marker checks, the reboot passes its 7, and
  `tools/diff-backends.sh` passes across the two full boots with its three allowances. Booting one
  image repeatedly prints `persist gen=1`, then `gen=2`, then `gen=3`. In a 120 s reboot of a used
  image every write-battery probe up to `fs.hole ok` printed `ok` and none printed `FAIL`; `fs.leak`
  and later were not reached in that time. That is an observation, not an assertion (debt 4).
- *The budget.* Measured in the musl flavour, the one CI builds (`MINIXRS_SDK=/nonexistent`), and
  compared in seconds because the logs differ in length. The last required marker (`[diag vfs]
  pm-exit reset closed=1` on both boots) is about **396 s** into a disk boot (88.03% of a 450 s log)
  and about **393 s** on a second reading (65.57% of a 600 s log), and about **260 s** into a
  ramdisk boot (57.87% of a 450 s log, read once). Under 600 s that is 1.5x for the disk boot, so
  CI's two full boots went **600 → 1200 s**: 3.03x for the disk boot, 4.6x for the ramdisk boot. The
  reboot gets **180 s**: its one line lands about 34 s of local wall clock after `cargo run` starts
  (the kernel banner at about 6 s), 45 s passed locally twice, and the line prints before any C
  program runs, so the flavour does not move it. The job's `timeout-minutes` went **65 → 90**
  (1200 + 180 + 1200 s is 43 minutes, plus the 45 of build headroom, rounded up from 88). The
  documented local timeout for a marker-file verification became **600 s, in the musl flavour** —
  1.5x, the factor 300 s had at 6.3. Stub-free boots still reach every 6.4 marker in the first 0.33%
  of a 60–75 s log. *As first written:* the slice set 900 s, 80 minutes and a local 450 s from boots
  that turned out to be SDK-flavour — every boot before the review round ran with the SDK installed
  and `MINIXRS_SDK` unset — which put the marker at 82.0–82.7% of a 300 s disk log across three
  boots of the final code (82.00%, 82.71%, 82.68% — about 246–248 s) and 59.30% of the ramdisk log
  (about 178 s), against 66.8% / 48.1% for 6.3 (whose flavour could not be re-checked); readings
  across the slice's tasks ranged 68.4%–82.7% (disk) and 47.7%–59.3% (ramdisk). 900 s read as 3.63x
  on those and is 2.27x on the musl readings, so all three numbers were corrected within the slice,
  before the branch ran on CI. [`ci.md`](../conventions/ci.md) has the full statement. The runner's
  own TCG factor was unmeasured until pre-Phase-7 chunk 5 read it (debt 13).
- *The driver's stack.* The 20 480-byte partition-table buffer is a `.bss` static; the largest frame
  in the built driver is `main`'s, 10 080 bytes of the 64 KiB stack.

**Recorded boots.** Each run once by hand; none is a CI boot. What each printed is in the design's
[*Observed* table](../superpowers/specs/2026-11-21-mkimage-gpt-disk-design.md#3-verification) and is
not restated here. In outline: `MINIXRS_ROOT=nodisk`, the disk attached `readonly=on` and 6.3's raw
`rootfs.img` came out as predicted. A damaged primary GPT did not: on a **writable** disk edk2
repairs the primary header or entry array from the backup *before the kernel runs*, so the driver
prints `root ok`, and its refusals of a damaged table are reachable only on a read-only disk (debt
3).

**Mutations.** Eleven were planned and fifteen rows were run (rows 7 and 10 split, and one added for
the probe's `0xEE` check), every boot stub-free, the tree proved clean afterwards. The table —
predicted beside observed — is in the design's
[§3](../superpowers/specs/2026-11-21-mkimage-gpt-disk-design.md#3-verification), with what the
whole-branch review round added under it. Six predictions (five mutation rows and the damaged-table
boot) were wrong or too loose and are listed there. Two results a later reader should know without
opening it: skipping the flush at its call site moves only `flush ok n=1`, and a `flush()` that
reports a bad status as success moves nothing anywhere (debt 1); and dropping the no-root `ENXIO`
gate — 6.3's mutation 5, which no CI boot could see — now fails the ramdisk boot's marker set
(observed locally, stub-free); that boot is one CI is configured to run.

**Amendments to phase text.** H5's selector sentence and its paragraph on where the root check
reads, H6's account of where the root partition's bytes come from, and H7's "no-disk boot" are
rewritten where they are stated above. H6's minor paragraph no longer says MFS sends every BDEV
request as minor 0 and is "literally unchanged": MFS mounts and serves through minor 0 alone, its
FS-band handlers and VFS are unchanged, and its prologue gained the one `bdev.minor` request for
minor 1. The **Flush** paragraph above says when a flush is issued as built, not "every
`BDEV_WRITE`". Unverified fact 2 is marked measured. 6.2's debt 9 is marked recorded, not paid;
6.3's debt 1 is marked paid with what holds it, and 6.3's debt 7 **partly** paid, each where it is
listed.

**Debts carried.**

1. **The flush is evidenced by one line** (owner: whichever slice first has a device whose flush can
   fail, or a backing store that is not a raw file). Dropping the flush moves only `flush ok n=1`; a
   `flush()` in `main.rs` that treats a bad status as success is caught by no host test and no boot,
   because QEMU's flush cannot be made to fail. The same seam hides the other half of the rule. "Not
   issued for a zero-length write or a refused grant" (the plan's Review Focus 6) rests on early
   returns in `main.rs` that no host test and no marker covers: three of `blk::flush_after`'s host
   tests exercise arms production never reaches, because `do_write` always passes `Some(wrote)` and
   a non-empty plan — the zero-length write, the refused grant and the failed read-before-write have
   all returned before the call.
2. **The no-device state has no standing boot** (owner: none in Phase 6; Phase 7, when the ramdisk
   question of H7 is decided). `[diag vblk] no device` and MFS's DS miss are reached only by a
   hand-run `MINIXRS_ROOT=nodisk`. This is what paying the covered part of 6.3's debt 7 cost.
3. **The firmware writes to the boot disk** (owner: none — recorded so the next reader does not hunt
   for it). edk2 repairs a damaged primary GPT on a writable disk, so "the image is unchanged
   afterwards" must allow for it, and the driver's primary-only GPT refusals are reachable only on a
   read-only disk.
4. **The reboot is checked against 7 lines** (owner: a slice that makes init's write battery
   idempotent on a used image). A panic in a reboot is caught only by `persist gen=1` going missing,
   and the battery's behaviour on a used image is observed, not asserted.
5. **Two gaps in the GPT parser** (owner: a slice that mounts a second partition). It does not
   require `FirstUsableLBA` to lie past the entry array, and it does not detect overlapping
   partitions.
6. ~~**Several `FAIL` lines are not forbidden** (owner: the next marker-file pass). Under mutation 4
   `mount FAIL`, `bdev.tail FAIL`, `bdev.deny FAIL`, `[diag vfs] fs.mount FAIL`, `fs.read FAIL`,
   `exec.stage FAIL`, `fs.deny FAIL` and `exec.deny FAIL` all printed and none is in the common
   forbidden file. The mutation is still caught several times over, by missing `ok` lines and by
   other forbidden hits.~~ **Paid by pre-Phase-7 chunk 4** (2026-12-19):
   `tools/derive-fail-markers.sh` derives every `FAIL` family code can print and reports those no
   forbidden file covers. It found 29 — these eight among them — and all 29 are in the common
   forbidden file, each with its speaker's full prefix; the script now reports nothing. It is a tool
   and not a CI gate, so the next unforbidden line is found when somebody runs it
   ([`testing-and-markers.md`](../conventions/testing-and-markers.md#markers)).
7. ~~**CI's firmware has not been measured** (owner: the first CI run of this branch, which is the
   measurement). Debian's `QEMU_EFI.fd` booting from a version-2 virtio-mmio disk and reading
   `mkimage`'s FAT32 and GPT, the 1200 s / 180 s budgets against the runner's TCG, whether the
   pre-built `mkimage` is seen as fresh by the nested cargo on Linux, and whether the runner's QEMU
   still needs `ipxe-qemu` are all untested until then.~~ **Read by pre-Phase-7 chunk 5**
   (2026-12-20): the runner's firmware boots the disk and reads both tables, the budgets hold at
   about four times the disk boot and six times the reboot. Whether the nested cargo sees the
   pre-built `mkimage` as fresh a log cannot show — it runs with `-q` — and the cost if it does not
   is the second that step takes. The readings are under [Boot budget](#boot-budget); `ipxe-qemu` is
   6.9's debt 6.
8. ~~**An unresolved rustdoc link** (owner: any slice touching `kernel-shared`).
   `kernel-shared/src/execstack.rs:135` links to `sp`, which rustdoc cannot resolve. It predates
   this slice and was only noticed by it.~~ **Paid by pre-Phase-7 chunk 1** (2026-12-12): the link
   names `Self::sp`.
9. **The read-only gate is held by a hand-run boot** (owner: the first slice that gives `find_root`
   a host-test seam, or CI a boot with drive options). Deleting it (mutation 5) fails no host test —
   `bringup::read_only`, the decision, is tested; the three lines of `main.rs` that act on it are
   not — and no CI boot attaches a disk `readonly=on`. This is the unpaid edge of 6.3's debt 1.
10. **What is left of 6.3's debt 7** (owner: a slice that can build a third image kind — a root-type
    partition holding no root image — or that gives `find_root` a seam; and, for the revoke, the
    next slice that edits MFS's `root_device`). Two things. A root check that accepts a bad label
    passes every CI boot: `blk::check_head` and `check_tail` are host-tested, but their call sites
    in `find_root` are reached on a refusal only by a disk that has a root-type partition with the
    wrong bytes in it, and CI boots none. And MFS's revoke of the grant it issued to a driver that
    declined runs on every fallback boot with nothing that would notice it missing; no mutation was
    run against it.
11. **Every server can rewrite the boot disk** (owner: Phase 8, with the rest of the trust model —
    6.2's debt 10 and 6.3's debt 6 are its neighbours). Every `SRV_T` row of the boot image is given
    `ipc_to` over all active priv slots (`populate_priv` in `kernel/src/proc/table.rs`), so PM, VFS,
    RS, `memory`, TTY, DS, MFS, VM, SCHED and the driver rows can each send `vblk` a `BDEV_WRITE`;
    no user process can (`USER_IPC_TO` is PM, VFS and VM). That was true in 6.3, but there the only
    thing behind `vblk` was the root image: the ESP sat on a PCI drive minix.rs could not see. Since
    6.4 every minor is read-write (the design's ruling 7), so any of those servers can overwrite the
    kernel and Limine on the ESP (minor 2), and the partition table and its backup (minor 1) — and
    unlike a write to the ramdisk, that survives a reboot. Nothing does; nothing but the IPC mask
    stops one.
12. ~~**Two contradictions outside this slice, noticed and not fixed** (owner: the next
    documentation pass). `book/src/servers/overview.md` says at one point that the exec target is
    hardcoded as `worker`, and further down the same chapter that init names the binary and
    alternates between two; and [`phase-6-prep.md`](phase-6-prep.md) still lists the `qemu-smoke`
    budget as 600 s. A third, in [`servers-and-drivers.md`](../conventions/servers-and-drivers.md):
    the nested build is described as shared across "the 9 crates", and the boot archive has held
    thirteen ELFs for some time.~~ **Paid by pre-Phase-7 chunk 1** (2026-12-12): the book's
    `PM_EXEC` paragraph describes the path and the module name, the budget row reads 1200 s, and the
    crate counts say how to count — `servers-and-drivers.md`'s own sentence included, which the
    first pass missed (it read "the 16 crates" against an array of 17) and PR review caught.
13. **The budget was derived from the wrong flavour — paid within the slice, except for the runner's
    own factor** (owner of what remains: whoever reads the timing of this branch's first CI run —
    before merge, not after). The first 900 s and local 450 s were set from boots whose `hello` was
    the SDK's 47 KB, because an installed SDK is used when `MINIXRS_SDK` is unset; CI builds the 234
    KB in-tree-musl one. *Paid:* the disk boot was re-measured in the musl flavour twice (about 396
    s and about 393 s to the last required marker) and the timeouts raised to match — CI's two full
    boots to 1200 s (3.03x), `timeout-minutes` to 90, the local verification to 600 s in the musl
    flavour (1.5x). *Still owed:* the runner's real TCG factor, which nothing has measured — no 6.4
    code has run on CI. Pay by reading the last required marker's position in the first CI disk-boot
    log: if it is thin, raise the two full boots and `timeout-minutes` together; if there is far
    more than 3x to spare, lower them, since each full boot burns its whole timeout and 1200 s costs
    every booting run 10 minutes over 900 s. The ramdisk boot has one musl reading, not two. 6.3's
    own 66.8% / 48.1% were not re-checked for flavour and may be the same mistake. **Paid by
    pre-Phase-7 chunk 5** (2026-12-20), after the merge and not before it: the runner's disk boot
    reaches its last required marker about 300 s into its 1200 s, a factor of 4.0, and the boot gets
    there sooner on the runner than on the dev machine, not later. Neither "thin" nor "far more than
    3x": no timeout moved ([Boot budget](#boot-budget)).

6.3's debt 3 (`fs.trunc ok n=0` cannot see a dropped truncate) is **not** paid here, by ruling: the
persistence probe sits beside the write battery and does not change it.

### Slice 6.5: TTY RX — PL011 receive interrupt + `CDEV_READ`

**Goal:** the console can be read.

**Scope:** the steady-state loop of I12 in TTY against the PL011 receive interrupt, feeding an input
buffer; a `CDEV_READ` arm. And the part the prep tracker undersold as "one new arm in TTY": a
`CDEV_READ` that arrives with nothing buffered leaves VFS blocked in `SENDREC` for as long as TTY
withholds the reply, which stalls every other file operation in the system. This slice owes VFS a
way to park a read and reply later. That design is the slice's own; what is locked here is only that
**VFS does not block on a console**, and that 6.6 and 6.8 reuse whatever 6.5 builds.

It also owes two prose edits, because both still say the opposite: the console paragraph in
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md) ("Phase 6 adds one TTY arm and
touches VFS not at all") and its copy in `book/src/drivers/overview.md` ("Phase 6 changes TTY and
nothing else"). Each is replaced, not appended to.

**Proof:** bytes piped to QEMU's stdin come back from `read(0)`; a second process's file read
completes **while** a console read is parked.

**Design:** [`2026-11-23-tty-rx-design.md`](../superpowers/specs/2026-11-23-tty-rx-design.md),
decisions `R1…R12`. **Plan:** [`2026-11-23-tty-rx.md`](../superpowers/plans/2026-11-23-tty-rx.md),
whose ledger records every ruling made during the run. **Status: done** (checked in the Status list
above). Both prose edits owed above are made: each paragraph was replaced.

**What it settled.** A character driver never withholds a `CDEV_READ` reply: with nothing buffered
it answers `EAGAIN`, records the caller, and sends it one `NOTIFY` when input arrives (R1). VFS
neither relays that answer nor waits on it: it parks the raw request — no reply, no grant held — and
on the driver's notification retries its parked reads oldest first with a fresh grant each, stopping
at the first `EAGAIN` (R2; since 6.6 the walk covers only the notifying driver's readers). No
`Message` layout, call number, endpoint or errno value moved (R10); the generated C headers were
diffed against `origin/main` and are byte-identical. **The kernel did change, by one guard** (R9): a
pending notification is no longer delivered as the reply to a `SENDREC`, which the design assumed
and the kernel did not do — see the finding under *Measured*. The working rules are in
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#a-character-driver-never-withholds-a-cdev_read-reply)
and [`kernel.md`](../conventions/kernel.md#a-pending-notification-is-never-the-reply-to-a-sendrec).

**What 6.6 and 6.8 inherit (R12).** 6.6 implements the driver side of R1 in `virtio-console`, adds
`/dev/hvc0` to VFS's device table, widens VFS's notifier check from the one `tty` endpoint to the
set of character drivers that can say `EAGAIN`, and makes the retry walk **per driver**, which
`park.rs` needs an in-order step (`oldest_after`) for. (As first written this said "`park.rs` does
not change" and stopped at the notifier check; 6.6 found that a walk which asks the oldest reader's
driver, whoever notified, hangs once two drivers have readers parked — corrected 2026-11-24, see
[6.6](#slice-66-virtio-console-as-a-second-cdev-backend).) 6.8 makes TTY a *client* of the same
contract against `virtio-input` — on that driver's `NOTIFY`, TTY sends `CDEV_READ` until it hears
`EAGAIN`, pushes through the keymap into the ring its own interrupt already fills, and notifies its
waiter as it does today. That is H8's notify-then-pull, and it is the same three lines in both
directions. 6.8 also inherits the shape that exposed 6.5's kernel defect — TTY will `SENDREC` a
driver that notifies it — and relies on the kernel rule for it; its notification arm goes where
TTY's loop today drops any `NOTIFY_MESSAGE` that is not from `HARDWARE`, ahead of the request
dispatch and its `ENOSYS` arm. Echo arrives with 6.8 — as built, for keyboard input only (its K10) —
and canonical mode with Phase 7, both in `drivers/tty`'s `input.rs`.

**Measured (2026-11-23, QEMU 11, Homebrew's edk2, macOS on Apple Silicon).**

- *The UART as the firmware leaves it.* `UARTLCR_H = 0x70` — the FIFO is **enabled** — and
  `UARTIFLS = 0x12`, receive trigger at half. One byte fed on its own still raised the line: one
  notification, one byte, `UARTRIS = 0x30` with the receive-timeout bit clear, so QEMU raises RX on
  the first byte whatever the trigger level says. Three bytes written together arrived in one
  notification, and 36 written together were drained in one — more than the 16-deep FIFO, because
  QEMU refills it as the loop empties it. `IRQ_ENABLE` answered `OK` each time with the `UARTICR`
  write placed before the drain.
- *EOF on stdin.* With `< /dev/null` QEMU carries on and the boot is unchanged, so the feeder exits
  once it has written instead of holding its stdout open.
- *Bytes on stdin from time zero.* Five of them never reached TTY: the firmware or Limine consumes
  what is on stdin before the kernel starts. The feeder's gate on a log line is therefore
  load-bearing, not only what makes the proof causal.
- *The path, once.* With two throwaway probes in place the first boot to exercise the park and the
  retry printed `cons.park`, then `rx got n=5`, then `stdin got=hello`.
- *The fed boots.* Four fed stub-free boots each printed `cons.park` (log line 622), `cons.beside
  ok` (625) and `stdin ok n=15` (between lines 925 and 984), with no `FAIL`; an unfed one printed
  the first two and no `stdin ok`. Those were boots of the code before the kernel fix below, and so
  were passes by timing; after it, four more fed stub-free boots each printed `cdev.short ok n=256`,
  `cons.notify ok`, `cons.park`, `cons.beside ok` and `stdin ok n=15`, with no `FAIL`. The marker
  files as committed hold 174 checks for each full boot (113 + 48 common, 8 + 5 per backend) and 7
  for the reboot. The recorded musl-flavour set on the final code (`efc8d22`):
  - the fed disk boot passes `check-boot-log.sh disk` on all 174 checks;
  - the fed ramdisk boot passes `check-boot-log.sh ramdisk` on all 174;
  - the unfed reboot of the disk boot's image passes its 7, and its log shows `cons.notify ok`,
    `cons.park` and `cons.beside ok` with no `stdin ok` — the reader parked for the whole boot;
  - `diff-backends.sh` is clean across the pair; the feeder started writing 27 s into the disk boot
    and 23 s into the ramdisk one.
- *The budget, and the defect it found.* A boot of the merge base on this machine put the last
  required marker (`[diag vfs] pm-exit reset closed=1`) at 64.71% of a 600 s disk log. As first
  built the slice moved it: 76.62% of the fed disk log and 50.59% of the ramdisk one, a whole
  rotation turn later, because the `wait()` that reaped the console-read child left its turn with no
  child of its own reaped and the rotation ran one child deeper for the rest of the boot. init now
  waits once more in that turn, and the boots recorded with that fix read **64.94%** (about 390 s)
  and **42.73%** (about 256 s) — back at the baseline, no timeout moved. Those two figures predate
  the kernel fix and the notify probe; on the final code (`efc8d22`):
  - **63.20%** of the fed disk log, about 379 s;
  - **41.41%** of the fed ramdisk log, about 248 s.

  So the slice does not move the budget and no timeout changes.
- *The fork-cycle markers moved a slot.* init's first fork is now the console-read child, so the
  rotation's first `worker` runs in slot 20, not 19 (slot 21 since 6.6, which forks a second such
  child); `tests/qemu-boot.expected` says why that is fixed on a fed and an unfed boot alike.
- *A kernel defect, found twice.* The privilege wiring needed nothing — INTID 33 was already on
  TTY's allow-list, TTY could already notify VFS, VFS could already withhold a reply — and the spec
  concluded from that that the kernel would not change. It was wrong. `mini_receive` handed a
  pending notification to a caller in the receive half of a `SENDREC`; MINIX 3's `proc.c` guards
  that check with `MF_REPLY_PEND` ("pending notifications, except for SENDREC") and the translation
  had dropped the guard. It was latent until this slice, the first in which a server `SENDREC`s a
  process that also notifies it. A notification latched at VFS from TTY came back as the "reply" to
  VFS's next `CDEV_WRITE` or `CDEV_READ`: the write was cut short, the parked reader was never
  woken, and TTY's real reply arrived later as a stray message that VFS and TTY answered `ENOSYS` to
  each other — 32,525 rounds in one boot, counted with a diagnostic-only probe. The fresh
  whole-branch review found it by reading the kernel; the mutation run hit it independently at row 4
  and reproduced it on the unmutated tree, where 2 of 4 fed stub-free boots printed no `stdin ok`
  and no `FAIL` anywhere. So every pass recorded before the fix was a pass by timing.
- *The fix and its proof.* The guard is restored in `kernel/src/ipc/receive.rs`. The proof was
  written first: TTY notifies its first client — VFS — before replying to that client's first
  request, so VFS's second prologue request meets a latched notification on every boot. Without the
  guard `[diag vfs] cdev.short FAIL rc=4096` printed in place of `cdev.short ok n=256` (observed);
  with it `cdev.short ok n=256` prints, and so does a new required line, `[diag vfs] cons.notify ok`
  — VFS's first notification from the console driver, received by its ordinary `RECEIVE` loop, on
  every boot, fed or not. The proof is free of *input* timing and not of scheduling: it works
  because TTY and VFS share a priority band (debt 17, and
  [`kernel.md`](../conventions/kernel.md#a-pending-notification-is-never-the-reply-to-a-sendrec)).
- *The flag behind the guard could go stale, in two ways, and now cannot matter.* Once
  `MF_REPLY_PEND` withheld notifications at receive time, a flag left set became a starved process.
  The commit review found the first way: a `SENDREC` whose receive half is refused left it set, and
  `do_sendrec` now clears it (the one reachable refusal is `ELOCKED`, after a send half that
  blocked). The re-review of the fix found the second and larger one: **every successful `exec` left
  it set**, because the caller is restarted with no reply ever delivered. Nothing broke — an exec'd
  process is `USR_T`, `SENDREC`-only and never notified — but the first server or driver started by
  fork and exec would have stopped receiving notifications. `do_exec` now clears the flag, and a
  plain `RECEIVE` clears it at entry, which is MINIX 3's own backstop (`do_sync_ipc`, `case
  RECEIVE`) and had been dropped in translation with the guard. With that last clear a stale flag
  from any path lasts no longer than its process's next plain `RECEIVE`. None of the three clears
  has a boot or a mutation that proves it; they are verified by reading (debt 14).
- *From the same review.* A wake-up `ipc_notify` that fails now keeps the waiter and prints `[diag
  tty] rx FAIL notify rc=…` once (forbidden) — it used to be discarded with the waiter already
  forgotten. `tools/feed-console.sh` parses `FEED_CONSOLE_CEILING` base 10 (`08` was an arithmetic
  error). TTY drops any `NOTIFY_MESSAGE` that is not from `HARDWARE` instead of answering it.
- *Mutations.* Sixteen rows, run on the fixed kernel after eight clean fed boots; the spec's §3
  table has each one, and this is what the classes showed.
  - *Confirmed, as predicted.* Remove the kernel guard: `cdev.short FAIL rc=4096`, and `cons.notify
    ok` moves to the real wake-up. Remove TTY's probe: `cons.notify ok` moves to real input and is
    absent unfed. TTY withholds its reply: the whole system freezes about 637 lines in. VFS relays
    `EAGAIN`: `stdin FAIL n=0 first=none rc=-11`. No wake-up `NOTIFY`, or the notification dropped
    without a retry: `stdin ok` absent, the rest unmoved. The storm guard disabled: three
    `irq::tests` fail. A forced `NOTIFY` failure: `rx FAIL notify rc=-1` once, reader still served.
  - *Four that behaved differently.* **4a**, a notification reaching VFS's dispatch, was not
    absorbed: a sustained `ENOSYS` ping-pong with TTY, VFS's console `SENDREC`s answering `ELOCKED`,
    userland output down from 8,489 lines to 54, and no `FAIL` line (debt 9). **5**, no `IRQ_ENABLE`
    after the drain, **passed** — the feeder wrote the probe in one piece, which is one interrupt —
    so the feeder now writes two chunks 3 s apart, and with it the mutation loses `stdin ok`. **7**
    (consume before the copy's result) and **8** (`do_pm_exit` does not free) were each predicted to
    fail a host test and failed none, with no marker moved: the tests pin the ring's and the table's
    operations, not the calls in the two `main.rs` files (debts 11 and 12).
  - *Nothing moves.* Skipping the drain leaves bytes stuck in silence, not a storm, so `rx FAIL
    storm` has host coverage only. Draining before acknowledging moves nothing. Removing
    `do_sendrec`'s clear-on-error moves nothing. Removing init's second `wait()` passes all 174
    checks and shows only as a budget of 73.30% against 62.72% (debts 13 to 16).

**Debt carried from 6.5.**

1. ~~**`EIO` covers only a refused claim** (owner: 6.6, which writes the second driver against this
   contract, or the first slice that sees a reader hang).~~ **Paid by 6.6**, in TTY and in `vcon`: a
   stopped line answers `EIO` before its buffer is looked at and wakes its waiter once, and a failed
   proof round now enters `Stopped` (it did not before). Held by host tests and reading — no boot
   reaches it (6.6's debt 5). As 6.5 recorded it: a failed TX proof, `rx FAIL storm` and `rx FAIL
   enable` also end reception, and a read of the empty ring still answers `EAGAIN`, so a reader
   stays parked for good — each behind a forbidden marker that already fails the boot. The fix is
   about five lines: answer `EIO` from the stopped phase and send the waiter one wake-up `NOTIFY`.
2. **No proof child under `idle-probe`** (owner: whoever pays 6.1's idle debt and deletes the
   feature). `idle_park` waits until no child is left and a parked child never exits, so the fork is
   `cfg`'d out and that hand-run configuration does not exercise receive.
3. **`cons.beside ok` is ordered, not synchronised** (owner: none unless it flakes). init forks the
   reader before its first file read and `fileio` reads `/etc/motd` every fourth rotation turn for
   ever, but nothing makes init wait for the child to park. A sync point would have to be visible to
   VFS, which this slice deliberately did not add.
4. ~~**CI's fed boots are unmeasured** (owner: this branch's first CI run, which is the
   measurement). `ci.yml` feeds the disk and ramdisk boots with `FEED_CONSOLE_CEILING=1300`; none of
   it has run on the runner's bash, QEMU or firmware. `actionlint` reports shellcheck's
   informational SC2094 on the read-and-write of one log file, which is the design.~~ **Paid by
   pre-Phase-7 chunk 5** (2026-12-20): eight fed full boots across four merged runs each printed
   `cons.other ok`, `hvc0 ok n=17` and `stdin ok n=15`, the feeder writing 22 to 31 s into the boot
   ([Boot budget](#boot-budget)).
5. **No echo and no line discipline** (owner: 6.8 for echo, Phase 7 for canonical mode). A `read()`
   returns raw bytes as received; typing at a hand-run boot shows nothing. **Paid by 6.8 for the
   keyboard; the serial half is re-owned.** TTY writes each keyboard byte its ring accepted back to
   the console when it is printable ASCII or `\n` (6.8's K10), so typing into a window boot shows
   what was typed. Input on the serial line is still not echoed, and typing at a `-serial stdio`
   hand boot still shows nothing: that half now belongs to the slice that makes the framebuffer the
   primary console and serial the secondary, after Phase 8 (6.8's K17 and its debt 1). Canonical
   mode is still Phase 7's.
6. **One waiter, last asker wins** (owner: the slice that gives TTY a second CDEV client). A second
   endpoint asking while a waiter is recorded replaces it, and the first is never notified.
   Unreachable while VFS is TTY's only CDEV client; pinned by a host test. The fix is a two-slot set
   in TTY's `main.rs`, no protocol change. **Untouched by 6.8, which did not need it:** that slice
   made TTY a client of `vinput`, not the other way round, so VFS is still TTY's only caller; and
   `vinput`, which uses the same `Waiter`, admits one caller by rule (`EPERM` to anyone but TTY).
7. **The storm threshold is a guess** (owner: whoever first sees a false `rx FAIL storm`). 64
   consecutive empty notifications; too low gives a false failure on a noisy line.
8. **The feeder has a ceiling and no stall detection** (owner: none unless a hung boot is seen to
   leave one behind). It polls until `FEED_CONSOLE_CEILING`, 1800 s by default, whatever the boot is
   doing.
9. **Two servers that both answer unknown messages can answer each other for ever, and nothing stops
   them** (owner: 6.8, which builds the second `SENDREC`-and-notify pair, or the first slice that
   sees a stray `ENOSYS` exchange in a trace). The hazard is stated once, under
   [Always reply](../conventions/servers-and-drivers.md#always-reply). Deliberately not hardened in
   6.5, and on a weaker footing than first recorded: the kernel defect above was thought the only
   way in, and mutation 4a showed it is **one slip in VFS's notification arm away** (the re-review
   found one further theoretical path, through `ELOCKED`, that no current process pair reaches). The
   fix — a reply-shaped message is never answered — changes every server's unknown-message arm and
   is its own change. Until then the cost of that slip is a boot that degrades silently: console
   calls answering `ELOCKED`, userland output collapsing, and no `FAIL` line. **Narrowed for the
   TTY↔`vinput` pair by 6.8, not paid.** TTY drops, and never answers, any message from `vinput`
   that is not a notification, ahead of its request dispatch (6.8's K8); `vinput` is never TTY's
   client, so nothing it sends outside a reply can be a request. That takes one side of one pair out
   of the exchange. Every other pair is as exposed as before, the reply-shaped-messages change is
   still unmade, and its owner is now only the first slice that sees a stray `ENOSYS` exchange in a
   trace.
10. **The kernel rule's only proof is a probe in TTY's production loop** (owner: whoever gives the
    kernel a test that can provoke the interleaving some other way). One spurious notification per
    boot; removing it is a flag and six lines and leaves `mini_receive`'s guard with no boot proof.
11. **The consume-after-copy order in TTY's `do_read` is unproved** (owner: the first slice that can
    make `SYS_SAFECOPY` refuse a console read with bytes buffered, or 6.6, which writes the same
    step in a second driver). **Paid by 6.6 for `vcon` only**: its proof child's read into an
    unmapped buffer fails the boot if `vcon` consumes before its copy returns. TTY's `do_read` is
    exactly as unproved as it was; the recipe for it is 6.6's debt 4. `peek` and `consume` are
    host-tested as ring operations; consuming before the copy's result is known fails no test and
    moves no marker.
12. **`do_pm_exit`'s free of a parked read is unproved** (owner: the slice that first kills a
    process blocked in VFS). `ParkTable::free` is host-tested; deleting the call fails no test and
    moves no marker, because no boot kills a parked reader. `evict_stale` stands behind it.
13. **init's wait-again is guarded only by a hand-measured budget** (owner: whoever next re-measures
    the boot budget, or gives the rotation a depth marker). Without the second `wait()` every check
    passes and the last required marker moves from 62.72% to 73.30% of the disk log — a regression
    only [`ci.md`](../conventions/ci.md)'s boot-timing reading would catch.
14. **`MF_REPLY_PEND`'s clears off the delivery path are verified by reading only** (owner: the
    slice that first starts a server or driver by fork and exec, or whoever gives the kernel a test
    that can fail a receive half). Re-read by a fresh reviewer in pre-Phase-7 chunk 1 — every set
    and clear site enumerated, no defect — which is the re-review the slice's ledger owed; it is
    still reading, not a boot. `do_sendrec`'s clear-on-error moves nothing when removed; the `exec`
    and plain-`RECEIVE` clears have no boot that would miss them.
15. **R4's acknowledge-before-drain order rests on reasoning under QEMU** (owner: the first run on
    hardware, or on a UART model that holds its level). Reversing the order moves nothing.
16. **`rx FAIL storm` is host-tested only** (owner: none unless a storm is seen). QEMU drops the
    line on the `UARTICR` write, so skipping the drain produces stuck bytes, not a storm, and no
    boot has seen the marker print.
17. **The kernel rule's probe depends on TTY and VFS sharing a priority band** (owner: whoever
    changes a boot server's priority or quantum). The guard is exercised only if TTY reaches
    `RECEIVE` before VFS's next `SENDREC`; rank VFS above TTY and `cdev.short ok` prints with the
    guard or without it, on every boot, with nothing to say the proof has gone. Re-run "remove the
    guard" after any such change and expect `cdev.short FAIL rc=4096`.
18. **The feeder's 3 s gap is a guess** (owner: this branch's first CI run, with debt 4). If both
    chunks of the probe land in one drain the re-arm goes unproved and the boot still passes. **Read
    by pre-Phase-7 chunk 5** (2026-12-20), **and still open: a log cannot show it.** No line is
    printed at the serial probe's first chunk, and the trace samples one call in a hundred, so the
    runner's logs hold nothing that separates one drain from two. What they do hold is `hvc0`'s
    half, which is 6.6's debt 2. Owner now: whoever gives TTY a line at a drain that leaves a read
    short.

### Slice 6.6: `virtio-console` as a second CDEV backend

**Goal:** a second character device, served by a virtio driver.

**Scope:** the driver on slot 12, one port, no multiport feature; a `/dev/hvc0` node in VFS's device
table. fd 0, 1 and 2 stay on TTY.

**Proof:** a write to `/dev/hvc0` appears on a second QEMU chardev, and bytes fed to that chardev
come back through a read of the node — while a reader parked on the serial console stays parked and
is not in the way.

**Design:**
[`2026-11-24-virtio-console-design.md`](../superpowers/specs/2026-11-24-virtio-console-design.md),
decisions `C1…C14`. **Plan:**
[`2026-11-24-virtio-console.md`](../superpowers/plans/2026-11-24-virtio-console.md), whose ledger
records every ruling made during the run. **Status: done** (checked in the Status list above).

**What it settled.** `drivers/virtio-console` is a real driver, packed for proc slot 12 directly
after `vblk` (`vcon < vfs` is the one link it adds to the packing chain) and attached to **every**
boot: `tools/qemu-run.sh` puts a `virtio-serial-device` with one `virtconsole` port on
`virtio-mmio-bus.8`, its host side a `pipe` chardev over the FIFO pair `target/hvc0.{in,out}`
(`MINIXRS_HVC0` moves it). The driver negotiates no optional feature and reads no device
configuration (C3); it has two queues on two pages of its DMA run and one buffer each way on two
more (C5). Receive has no ring: the one receive buffer is either *posted* to the device or *held*
with bytes a reader has not taken, reads are served straight from it, and while it is held the host
is made to wait, so nothing is dropped (C6). Transmit is one chain in flight, waited for in a
receive filtered to `HARDWARE` (C7). One handler serves both queues on every interrupt (C8). `vcon`
publishes to DS unconditionally and answers `ENXIO` to every CDEV request when it has no working
device (C4); a device that breaks later answers `EIO` and wakes its recorded waiter (C9).

In VFS, `/dev/hvc0` is the fourth device node and `CharDriver::Vcon` the third character driver, and
**the retry walk is per driver** (C10): on a driver's notification VFS takes the parked reads oldest
first, passes over every one whose descriptor resolves to another driver, asks the notifier for its
own, and ends at the first `EAGAIN` the notifier gives. The decision is a pure step function in a
new `servers/vfs/src/retry.rs` (`CharPeers`, `step`, `Walk`); `park.rs` gained `oldest_after(seq)`
so a walk can leave an entry where it is. R12 had said `park.rs` would not change and that widening
the notifier check was the whole of VFS's part; with two drivers that design hangs — a reader parked
on TTY ahead of one parked on `vcon` turns every `vcon` notification into a question to TTY, an
`EAGAIN`, and a return. The 6.5 section above and the 6.5 spec's R12 are corrected.

R1's pure half — `Waiter`, `read_plan`, `read_len` and the validators, now parameterised by the
driver's one minor — moved from `drivers/tty/src/cdev.rs` to `driver-rt::cdev`, and both drivers
call it. `read_plan`'s third argument is now "input can still arrive".

No `Message` layout, call number, endpoint or errno value moved (C13). `DEV_HVC0_PATH` and
`CDEV_MINOR_HVC0` (0 — the driver's own namespace, not the console's) are new names in
`kernel-shared` and are deliberately not emitted into the generated C headers, which were diffed
before and after Task 2 and are identical. Nothing under `kernel/src` changed. The working rules are
in
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#a-second-backend-on-the-cdev-band);
how the driver works is in [the book](../../book/src/drivers/overview.md#virtio-console).

**Debts this slice paid.**

- **6.5's debt 1, in both drivers.** A character driver whose device has stopped answers `EIO` and
  sends its recorded waiter one `NOTIFY`, so a reader already parked is retried and hears the `EIO`.
  `vcon` was written that way; TTY was changed to match: `IrqService::can_receive` turns `false` for
  good on any of the four ways its line stops (`irq FAIL bits`, `irq FAIL enable`, `rx FAIL storm`,
  `rx FAIL enable`), and `main` wakes the waiter on that one transition. Two things the spec had not
  seen came with it. A failed proof round did **not** stop TTY's line before this slice — it printed
  its `FAIL` and stayed in `Proof`, and could go on to print `irq ok` — so it now enters `Stopped`.
  And `read_plan` puts a stopped device *before* its buffer, so bytes still in TTY's ring when the
  line stops are no longer readable.
- **6.5's debt 11, for `vcon` only.** init's second proof child issues one read of `/dev/hvc0` into
  an address that is in the user range and not mapped. With nothing fed it parks; when the first
  bytes arrive VFS's retry reaches the driver with bytes held, the kernel refuses the copy, and the
  child hears `EFAULT` — and then has to read all 17 bytes of the probe, the refused chunk included.
  A `vcon` that consumed before its copy returned comes up short and `hvc0 ok` is absent. **TTY's
  `do_read` has no such proof and its copy of the debt stands** (debt 4 below).

**6.2's debt 2 moves to 6.8.** It named "6.6 or 6.8, the first driver with 8- or 16-bit config
fields". This driver takes none of the three features that make a console configuration field valid,
so it has no field it may read (C3).

**Measured (2026-11-24, QEMU 11.0.3, Homebrew's edk2, macOS on Apple Silicon).**

- *The pipe with nobody on it.* With `-chardev pipe` over two FIFOs and no process on either, QEMU
  starts and the boot is unchanged. A guest write with no reader on the host side completes, with
  one transmit interrupt, and the bytes sit in the pipe.
- *What the firmware does with the port.* edk2 binds the console and writes to it: 808 bytes reached
  the host side before the kernel banner — `BdsDxe: loading Boot0001 …` and Limine's menu text, one
  cursor escape per character. The guest's own line lands at offset 808, straight after. So a reader
  of `target/hvc0.out` must look for its line among other output. The firmware leaves the device
  **reset**: `Status` is 0 at kernel entry. Bytes written to `target/hvc0.in` while the firmware is
  still running are lost.
- *The kernel's lines.* With no ELF in slot 12 the probe printed `[virtio] slot=8 pa=0xa001000 id=3
  ver=2 skip=no-module for=vcon` and no `[dma] vcon` line. With the driver packed: `[virtio] slot=8
  pa=0xa001000 id=3 ver=2 drv=vcon`, `[devmap] vcon va=0x40001000 pa=0xa001000 intid=56` and `[dma]
  vcon va=0xc0000000 pages=16`.
- *The device.* `QueueNumMax` is 1024 for both queues, clamped to `driver-rt`'s 8. Queue 0 receives
  and queue 1 transmits. A 600-byte host write arrived as used elements of 256, 256 and 88 bytes —
  one per re-post of the one buffer. **Bytes written while the buffer is held are kept** and
  delivered at the re-post (4.6 s later in the measurement). Nothing contradicted C5–C7, and C2's
  four acceptance conditions hold on this machine.
- *The driver's verdict.* `[diag vcon] virtio ok features=0x100000000 rxq=8 txq=8 slot=8`, and
  `[diag vfs] vcon.ds ok ep=12`.
- *The pipe is not emptied when QEMU exits.* On macOS about 826 bytes of an unread boot — the
  firmware's 808 and the guest's 18-byte line — were still in `target/hvc0.out` after QEMU had
  exited and no process held it. A fed boot started after an unfed one found that **old** line at
  once, wrote its answer into a machine still in its firmware, and lost it: no `hvc0 ok`, and by the
  feeder's coupling no `stdin ok`. The feeder now empties both FIFOs when it starts (debt 1).
- *The first chunk can beat the read.* With the stubs on, the feeder's first chunk — written the
  moment the guest's line was seen — reached the driver before the child's unmapped read had been
  issued, so the read was refused directly and never parked. The boot passed, but the retry of a
  parked raw request into an unmapped buffer went unexercised. The feeder now waits `SETTLE` (3)
  seconds first (debt 2).
- *The markers' order.* Three fed stub-free boots and one fed full disk boot: always `[diag vfs]
  cons.other ok`, then `minix.rs init: hvc0 ok n=17`, then `minix.rs init: stdin ok n=15`. An unfed
  stub-free boot printed none of the three and no `FAIL`. The spec's §3 table and the plan had `hvc0
  ok` first; VFS prints `cons.other ok` at the first chunk's walk, when the answer behind the
  passed-over serial reader is the `EFAULT`.
- *The marker count.* The files as committed hold 190 checks for each full boot (122 expected and 55
  forbidden in the common pair, 8 and 5 per backend) and still 7 for the reboot: nine expected and
  seven forbidden lines were added to the common pair.
- *The fork-cycle markers moved a slot again.* init's first two forks are its proof children, so the
  `read(0)` child holds slot 19, the `/dev/hvc0` child slot 20, and the rotation's first `worker`
  runs in slot 21; the common expected file gained a third `SYS_FORK … child_nr=21` line.
- *One fed full boot from Task 5.* A fed full disk boot of the musl flavour passed all 190 checks,
  the feeder reporting the guest's line 26 s after it started, `hvc0` fed at 32 s and the serial
  probe at 36 s.
- *A defect this slice introduced, and found.* With the boot stubs on, PM's four grant lines
  (`grant.test ok`, `copy ok`, `magic ok`, `grant.deny ok`) were missing on 3 boots of 3. VFS's
  `grant_test` is its one `ipc_send` to PM. The fourth DS lookup added ahead of it gave stub D time
  to fault first; PM then blocked in its `VFS_PM_EXIT` `SENDREC` to VFS, the kernel refused VFS's
  send, and VFS discarded the result. Tasks 2 to 4 were verified on stub-free boots only and never
  saw it. `grant_test` now runs before the lookups and prints `[diag vfs] grant.test FAIL send rc=…`
  (forbidden) if the send is refused; the rule it left is under
  [Prologue ordering](../conventions/servers-and-drivers.md#prologue-ordering).

- *The recorded boots* (final code `5a55b7d`, the musl flavour CI builds, 600 s for the two full
  boots and 180 s for the reboot, on the development machine):
  - the fed disk boot and the fed ramdisk boot each pass all **190** checks;
  - the unfed reboot of the image the disk boot left passes its seven;
  - `diff-backends.sh` is clean across the pair;
  - the feeder saw the guest's `hvc0` line 23 s into the disk boot and 18 s into the ramdisk one,
    and wrote the serial probe at 34 s and 28 s;
  - the generated C headers are byte-identical to `origin/main`.

  An earlier set, one commit before the review round, passed the same checks; a first set was
  discarded because it had been booted in the SDK flavour, which is not a marker verification.
- *The budget.* The last required marker (`[diag vfs] pm-exit reset closed=1`) sits at **57.51%** of
  the fed disk log (about 345 s) and **36.46%** of the fed ramdisk log (about 219 s); the earlier
  set read 55.38% and 37.65%. **The merge base, booted the same day in the same checkout, reads
  54.91%** (about 329 s) for the fed disk boot. So the slice moves the disk reading by between half
  a point and two and a half, which is the spread between its own two runs, and no timeout changes.
  Both are well under 6.5's recorded 63.20%: the machine reads lower than it did then, for the merge
  base too, so that figure is not a baseline to compare against. In every log the marker's first
  occurrence follows fileio's own `malloc ok`, so it is not the vacuous form Task 5 found. A first
  attempt at the baseline, from a `git worktree`, was thrown away: its build packed the 15 KB
  fallback in place of the C programs and the marker never printed.

- *The mutations* — fourteen, each applied, booted fed and stub-free (14 with the stubs on),
  observed and reverted; a clean baseline printed `cons.park`, `cons.beside ok`, `cons.other ok`,
  `hvc0 ok n=17`, `stdin ok n=15` in that order. As predicted: 2 (no re-post), 5 (no transmit notify
  — the boot stops at 640 lines behind VFS), 7 and 8 (VFS drops `vcon`'s notification; the walk
  stops at the first `EAGAIN` — `cons.other ok`, `hvc0 ok` and `stdin ok` all go, with two `retry`
  host tests failing each), 9 (the row names TTY — `minix.rs hvc0 out` appears on the serial log),
  11 (ack after the walks — nothing moves), 13 (one-piece feed makes mutation 2 pass, which is why
  the feed is two chunks) and 14 (`grant_test` after the lookups — `grant.test FAIL send rc=-208`
  and PM's four lines gone). **Not as predicted:**
  - **10, the archive row moved after `vfs`, moved nothing.** `vcon.ds ok ep=12` still printed: the
    lookup is VFS's fourth blocking call and `vcon` has published by then. So `vcon.ds ok` does not
    police the packing order, as the spec's §3 and `kernel/build.rs` had claimed; both are
    corrected. A wrong lookup key does print `vcon.ds FAIL rc=-3 fallback=12` with everything else
    passing, so the fallback itself is sound.
  - **12, the stopped-device wake-up, is caught only in the shared helper.** Dropping the wake at
    either driver's call site left every host test green and every marker unmoved. TTY had no tested
    helper for the decision at all; it now shares `driver-rt::cdev::wake_due` with `vcon`. The call
    sites remain proved by reading only (debt 5).
  - **1, advance before the copy, removes `hvc0 ok` — but by hanging, not by a short count.** The
    refused read consumes the first chunk and the child waits for ever; no `hvc0 FAIL` line is
    printed in either form tried. The proof holds; the probe cannot say "bytes were lost".
  - **3, no re-arm, hangs the first write**, and is indistinguishable from 5 in the serial log; only
    the feeder's stderr tells them apart (in 3 the host did see the guest's line).
  - **4 and 6 also remove `cons.other ok`**, which the walk that the `NOTIFY` triggers prints; the
    spec's "everything before it unmoved" had the order wrong.

**Rulings made during the run** — the spec's §5 table has the fifteen it started with; these are the
ledger's, each with what it costs if it was wrong.

- *A stopped device answers `EIO` before its buffer is looked at* (Task 1). Bytes left in TTY's ring
  when its line stops are unreadable. If wrong: swap two arms of `read_plan`, and `vcon` then has to
  serve a held buffer from a broken device.
- *A failed proof round moves TTY to `Stopped`* (Task 1). If wrong: one line in `proof_round`.
- *During TTY's delivery proof `can_receive` is true* (Task 1): a read then parks, and is woken by
  the first byte or by the proof failing.
- *The step function lives in a new `retry.rs`; `cdev_endpoint` left `main.rs` and is
  `CharPeers::endpoint`* (Task 2), so the driver-to-endpoint match and the notifier check are
  host-tested. If wrong: local to VFS.
- *`cons.other ok` needs a real `CDEV_READ` answer behind the pass-over* (Task 2); an `EBADF` step
  or a grant errno does not count. If wrong: one line.
- *The layout refuses a run shorter than four whole pages, and `Rx::advance` by more than is held is
  a fault that changes nothing* (Task 3).
- *`DmaBuf::prefix`, a narrowing-only handle in `driver-rt`, is how a write chains exactly its
  bytes* (Task 4). The alternative was carrying the remainder region in the layout.
- *A read whose copy succeeded and whose re-post then failed replies the count, not `EIO`* (Task 4):
  the caller has the bytes; the next request hears `EIO`.
- *The `ENXIO` gate is consulted before the request is parsed, and a zero-length write to a broken
  device is `0`* (Task 4).
- *`[diag vcon] no device` is forbidden in the common file* (Task 4): no boot the set is applied to
  attaches no console. Two expected lines beyond the spec's table — `[as] vcon nr=12` and `[devmap]
  vcon … intid=56` — and `[diag vcon] ds FAIL` forbidden.
- *C14.3 was measured on the real driver's first boot, not with a throwaway probe* (Task 0). A
  contradiction of C5–C7 would have cost a rewrite of `port.rs`; none appeared.
- *The grant-test fix is an ordering fix, not a retry* (Task 5; debt 3).
- *The feeder discards whatever is in the FIFOs when it starts, reads `target/hvc0.out` through a
  background `cat` whose end-of-file means "QEMU gone", and waits `SETTLE` before its first chunk*
  (Task 5; debts 1 and 2). Each is a knob in the script.
- *The proof child closes `/dev/hvc0` on every path before its verdict* (Task 5), a sixth step
  `step=close`. Exiting with the descriptor open printed `[diag vfs] pm-exit reset closed=1` early —
  at 3.6% of a fed disk log instead of about 63% — and left `fileio`'s marker vacuous. If wrong: one
  call.

**Debt carried from 6.6.**

1. **Unfed boots accumulate unread bytes in `target/hvc0.out`** (owner: whoever first sees a boot
   stall behind a full pipe, or makes the runner drain it). macOS keeps about 826 bytes per unread
   boot after QEMU exits; only a feeder's start-up drain empties the pipe, and a full pipe — some 80
   unfed boots with no fed one between, by the ledger's estimate — is untested. The same drain is
   why a feeder started against an already-running boot can throw the guest's line away and then
   never feed: start it with the boot.
2. **`SETTLE` and `GAP` are guesses** (owner: this branch's first CI run, with 6.5's debts 4 and
   18). If both chunks of the `hvc0` probe land in one interrupt, the re-post and re-arm go
   unproved; if the child's read is not parked `SETTLE` seconds after its line, the retry of a
   parked request into an unmapped buffer goes unexercised. The boot passes either way and nothing
   in the log says so. Making "parked when the bytes arrive" deterministic needs a VFS-side marker
   the feeder can gate on — a park on `vcon` specifically, since `cons.park` is printed once per
   boot and the serial reader takes it. **Read by pre-Phase-7 chunk 5** (2026-12-20): **`GAP` is
   answered for `hvc0`** — in all eight runner boots `cons.other ok`, printed at the first chunk's
   walk, comes 206 000 to 297 000 IPCs before `hvc0 ok`, 2.8 to 4.1 s at the runner's rate, so the
   line was printed at the first chunk and not the second. By the marker file's own account of that
   line, that means the read was parked when the first chunk came and the chunks came apart: **both
   guesses held in these eight boots, by inference** ([Boot budget](#boot-budget)). **What stays
   open** is that no line says so: a boot where the first chunk beats the read still passes, with
   the two lines adjacent. The marker above is still what it needs.
3. **VFS's `grant_test` fix is an ordering fix, not a retry** (owner: whoever next adds a blocking
   call to VFS's prologue, or changes when the boot stubs first fault). A stub that faulted before
   VFS's first instruction after `sef_startup` would still win the race. The forbidden `[diag vfs]
   grant.test FAIL` line now names the cause instead of leaving four markers missing in silence.
4. **TTY's consume-after-copy order is still unproved** (6.5's debt 11, the TTY half; owner: the
   slice that next touches TTY's `do_read`). The recipe is this slice's: one `read(0)` into an
   unmapped address in the first proof child, before its real reads, expecting `EFAULT` and then the
   whole probe. Deliberately not applied here — it would have re-shaped 6.5's proof in the slice
   after it settled.
5. **The stopped-device path has no boot and no mutation, in either driver** (owner: none unless a
   device is seen to stop). `EIO` from a stopped device and the wake-up of its waiter are held by
   host tests on `read_plan`, on TTY's `Phase::after` and on `vcon`'s `wake_due`, and by reading the
   call sites in the two `main.rs` files and `irq.rs`. Every trigger is already behind a forbidden
   marker, and QEMU cannot be made to produce one.
6. **A device that never completes a transmit hangs `vcon` with VFS behind it** (owner: whoever
   gives a user-space driver an alarm). The stated cost of every waited request in this tree; RS
   pings no driver, and the symptom is silence.
7. **The pipe chardev is measured on one machine** (owner: this branch's first CI run). C2's four
   conditions hold on macOS with QEMU 11.0.3; the runner's QEMU, firmware and FIFOs are unmeasured,
   and both of CI's full boots share the default FIFO pair, which is safe only because they run one
   after the other. **Read by pre-Phase-7 chunk 5** (2026-12-20): on the runner's QEMU 8.2.2 the
   pipe carries the guest's line out and the feeder's answer in, on every one of eight full boots,
   two to a job on the one pair. **Left open, because the artifact does not carry
   `target/hvc0.out`:** how many bytes the runner's firmware writes to the port, and whether Linux
   leaves unread bytes in the FIFO after QEMU exits. Neither has an owner unless a fed boot loses
   `hvc0 ok` there.
8. **One waiter, last asker wins, now in two drivers** (6.5's debt 6; owner unchanged). `vcon` uses
   the same `driver-rt::cdev::Waiter`. Unreachable while VFS is each driver's only CDEV client.
   **Untouched by 6.8:** VFS is still the only caller of both, and the third driver to hold a
   `Waiter`, `vinput`, cannot be asked by a second endpoint at all.
9. **Neither proof child runs under `idle-probe`** (6.5's debt 2, extended; owner unchanged).
10. ~~**`cookie_ok` and `reply` are copied into `virtio-console`** (owner: 6.8, the third virtio
    driver). A few lines each, duplicated on purpose so that this slice edited neither `virtio-blk`
    nor `driver-rt` for them.~~ **Paid by 6.8** (its K5): `cookie_ok` lives in `driver-rt`'s
    `dma.rs` and `reply` in a new `reply.rs`, and all three virtio drivers call them. TTY, which is
    not a virtio driver, keeps its own `reply`.
11. **A device that returns zero-length used elements for ever spins `vcon`'s receive walk** (owner:
    whoever hardens the driver against a hostile host). Each one is re-posted inside the handler;
    nothing caps the re-posts per interrupt.
12. **A feed cut short can leave bytes in `target/hvc0.in`** that reach the next *unfed* local boot,
    whose `/dev/hvc0` child may then print `hvc0 FAIL` (owner: with debt 1). Only fed boots drain.
13. ~~**PM discards the result of its `VFS_PM_EXIT` send** (owner: whoever next touches PM's exit
    path). With `grant_test` first, a process that dies while VFS is blocked sending to PM gets its
    exit SENDREC refused instead, and VFS never resets that descriptor row. Harmless for a boot
    stub, which holds none.~~ **Paid by slice 7.1** (`0261cbed`, 2026-12-26): `terminate` reads the
    answer and prints `[diag pm] vfs.exit FAIL e=… rc=…`, forbidden, for anything but `OK`; the
    zombie and the wake follow all the same. The refusal itself can still happen in that window — it
    now says so, and the row it leaves is overwritten by the slot's next fork (`VFS_PM_FORK`). The
    fork rollback that tells VFS of a child it has already filled a row for reads its answer the
    same way (`7a2cf7a9`).
14. **`kernel/src/proc/table.rs` still says only `vblk` has a boot module** (owner: the next slice
    that touches the kernel). Left alone to keep `kernel/src` unchanged by this slice. **Paid by
    6.7**, which corrected the comment in the commit that added the kernel's framebuffer code.
15. **`vcon.ds ok` does not police `vcon < vfs`** (mutation 10; owner: none unless the lookup moves
    earlier in VFS's prologue). The order is kept by convention.
16. **The `hvc0` probe reports lost bytes as a hang** (mutation 1; owner: whoever gives the feeder
    or the child a timeout).

### Slice 6.7: framebuffer console

**Scope:** H9 — the Limine request, the framebuffer window, the `SYS_GETINFO` selector, the renderer
library, the vendored font and its licence note. `qemu-run.sh` gains `-device ramfb` always and a
windowed mode that drops `-display none`.

**Measure first:** unverified fact 3.

**Proof:** a QMP `screendump` of the running guest matches an image the host renders from the same
text with the same renderer library — a mechanical check that pixels reached the display, not a
marker TTY prints about itself.

**Design:**
[`2026-11-26-framebuffer-console-design.md`](../superpowers/specs/2026-11-26-framebuffer-console-design.md),
decisions `F1…F13`. **Plan:**
[`2026-11-26-framebuffer-console.md`](../superpowers/plans/2026-11-26-framebuffer-console.md), whose
ledger records every ruling made during the run. **Status: done** (checked in the Status list
above).

**Unverified fact 3: it holds** (measured 2026-11-26, QEMU 11.0.3, Homebrew's edk2, before any
design-dependent code). Limine reports one framebuffer — 800×600, pitch 3200, 32 bpp, RGB, 8-bit
channels at r16/g8/b0 — the memory map calls its range kind 7 (`FRAMEBUFFER`), and it survives
`ExitBootServices`: a block stored through the HHDM afterwards is in a `screendump`. CI's firmware
(`qemu-efi-aarch64`) was unmeasured until pre-Phase-7 chunk 5 read it (debt 10).

**What it settled.** The kernel asks Limine for a framebuffer and decides **once**, at boot, whether
TTY may have it. The decision is the pure `kernel-shared::framebuffer::validate` (F2): 32 bpp, RGB,
8-bit channels at distinct byte-aligned shifts, a non-zero size, a pitch that covers the width, a
page-aligned direct-map address, `pitch * height` inside the window, and — added by the review — a
page-rounded end that does not pass 2^48. The accepted record lives in one static
(`kernel/src/arch/aarch64/framebuffer.rs`) that three consumers read, so they cannot disagree: the
frame allocator's seed, which subtracts the framebuffer's page-rounded range from every usable entry
with `kernel-shared::memrange::subtract` (F5) and is why **the framebuffer is read before the
allocator is seeded**; `load_boot_server`'s TTY arm, which maps `ceil(pitch * height / 4096)` pages
`Prot::DEVICE_RW` at `FB_VA`, the base of a **fourth kernel-owned window** at 4 GiB (F3); and
`SYS_GETINFO(GET_FRAMEBUFFER)`, selector 67, gated to TTY and answering `ENOENT` when there is no
framebuffer (F4). The kernel prints one `[fb] ok|none|FAIL` line and never draws.

`drivers/tty` is now a library and a binary (F6). The library — `font`, `grid`, `paint`, `reply` —
is pure, `forbid(unsafe_code)` and host-tested, with no feature gate; the binary is the only half
that touches a device. TTY asks for the framebuffer once, **re-validates the reply instead of
trusting it** (`reply::accept`), clears the screen and prints one `[diag tty] fb ok|none|FAIL` line
before its banner, which `main` now writes (F9). Every console byte goes through one
`console_write`: **the UART first, then the screen**. Kernel output and `[diag]` lines stay on the
serial line only. The framebuffer is touched by one aligned volatile `u32` store and nothing else —
never a read, a slice or a bulk copy (H9) — and a scroll shifts the text grid and **repaints only
the cells whose byte changed**, found from a shadow of what was painted (`paint::Shown`, F8): a full
repaint on every scroll cost the console a factor of 6.3 in steady-state throughput against no
painting, the changed-cells repaint 1.47 (300 s stub-free boots ending at `[ipc]` 11.29 M, 1.79 M
and 7.69 M). The font is Spleen 8×16, the upstream release file byte for byte — PSF version 1, not
the PSF2 the spec first named — with its BSD-2-Clause licence beside it (F7). There is no cursor, no
colour and no escape-sequence terminal.

`tools/qemu-run.sh` attaches `-device ramfb` and a QMP socket to **every** boot (F1);
`MINIXRS_DISPLAY=window` opens a window, `MINIXRS_QMP` moves the socket, and a socket path of 104
bytes or more is refused. The proof is `tools/fbcheck` with `tools/screendump.sh` (F10, F11): a QMP
`screendump` of the running guest is decoded cell by cell with the renderer library, re-rendered,
and required to be **one unbroken stretch of the console's text in the boot's own serial log** —
every row where the row above leaves off — on a screen that **has scrolled**. CI runs it beside both
full boots and it blocks. The check reached that form in three steps, the last forced by the
mutation run below; what it still does not see is debt 7.

Budget: the last required marker sits at 65.02% of a 600 s local disk log and 41.53% of the ramdisk
one, against 6.5's recorded 63.20% / 41.41% for the previous merge base (not re-measured back to
back). No timeout moved. `stop`/`screendump`/`cont` beside a fed boot disturbed nothing: 197 of 197
marker checks on both backends.

No `Message` layout, call number, endpoint or errno value moved (H12): `GET_FRAMEBUFFER` is additive
and, like its three driver-gated neighbours, not emitted into the generated C headers. Three lines
joined the common expected markers and four the forbidden ones. The working rules are in
[`kernel.md`](../conventions/kernel.md#the-framebuffer-window),
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#ttys-screen-a-library-half-and-stores-only)
and [`testing-and-markers.md`](../conventions/testing-and-markers.md#the-screen-check); how it works
is in [the book](../../book/src/drivers/overview.md#the-screen).

**Debts this slice paid.** 6.6's debt 14: `kernel/src/proc/table.rs` no longer says only `vblk` has
a boot module.

**Mutations.** All eight were applied, booted stub-free and fed for 180 s with the screen check
beside the boot, and reverted.

| # | Mutation                                    | Observed                                                                                                                                                                                               |
| - | ------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1 | `console_write` skips the framebuffer       | the screen check only: `only 0 non-blank rows`                                                                                                                                                         |
| 2 | the store lands at `x + 1`                  | in the bin's `Surface`: the screen check only (a cell that is not a glyph); in the lib's `paint_cell`: 21 `paint::tests` fail                                                                          |
| 3 | the window is mapped one page short         | `[pf] proc=t far=0x1001d4000 flags=0x1 -> VM` during `clear`; `fb ok` and the banner missing; the boot stalls near `[ipc 1700]`; **no forbidden marker fires**. The honest form also gives `pages=468` |
| 4 | `GET_FRAMEBUFFER`'s gate names another proc | `[diag tty] fb none rc=-1`: expected missing, forbidden hit, screen check fails                                                                                                                        |
| 5 | red and blue shifts swapped                 | nothing moves — grey is channel-symmetric (debt 1)                                                                                                                                                     |
| 6 | the carve skipped                           | nothing moves on QEMU — `usable=0` either way (debt 2)                                                                                                                                                 |
| 7 | a scroll repaints nothing                   | caught on a scrolled screen: `screen row 36 is not in the serial log's console text…`. **Passed the script as first built**                                                                            |
| 8 | `-device ramfb` dropped                     | `[fb] none`, `[diag tty] fb none rc=-2`: three expected missing, two forbidden hit, screen check fails cleanly                                                                                         |

**Not as predicted:**

- **7 passed, and that is why the screen check was rebuilt.** In the default boot the script's gate
  line (`minix.rs init: stdin ok`) appears with 22 of the screen's 37 rows drawn, and the script
  took the first dump that passed — so CI never judged a scrolled screen, and rows looked up one at
  a time said nothing about where they were. A pass now requires `scrolled=yes` and every row is
  anchored to the one above it.
- **1 and 2 are caught by the screen check and by nothing else.** A TTY that draws nothing, or draws
  every glyph a pixel to the right, passes all 197 marker checks.
- **3 stalls the whole boot with no forbidden marker** and reads like a starved boot; the `[pf]
  proc=t far=0x1001…` line is the discriminator (debt 6).

**Debt carried from 6.7.**

1. **A red/blue swap is invisible** (mutation 5; owner: whoever adds colour to the console). The
   console draws grey, whose channels are equal, so neither a marker nor the screen check can tell a
   wrong channel order from a right one.
2. **The carve has never been executed by a boot** (mutation 6; owner: whoever first boots on a
   machine whose memory map reports the framebuffer as usable RAM). QEMU reports it as its own kind,
   so `usable=0` and `memrange::subtract` removes nothing. The arithmetic is host-tested; the call
   in `init_from_limine_memmap` is held by reading.
3. ~~**`GET_FRAMEBUFFER`'s `EPERM` gate is unprobed in the too-wide direction** (owner: the next
   slice that adds a driver, which can add 67 to its own deny battery). TTY's `getinfo.deny` asks
   for the two virtio selectors only and no other process asks for 67, so a gate opened to a second
   process moves no marker. The too-narrow direction is mutation 4. **Passed over by 6.8**, which
   added a driver and gave it no `getinfo.deny` battery; the owner is now 6.9.~~ **Paid by 6.9:**
   `vnet` asks for 67 at start-up and requires `EPERM` (`[diag vnet] getinfo.deny ok n=1`,
   required); the gate opened to every virtio driver printed `[diag vnet] getinfo.deny FAIL case=0
   rc=0` (6.9's mutation 8). A gate opened to some other single process still moves nothing.
4. **The framebuffer's range is not checked against the memory map's non-usable kinds** (found by
   the review; owner: whoever ports to real hardware, or the x86_64 port). `validate` bounds the
   range by the window and by 2^48, and the carve handles usable RAM; nothing refuses a framebuffer
   that overlaps the kernel image, a module or bootloader-reclaimable memory. It would be mapped
   into TTY as device memory.
5. **The last mapped page holds 0x400 bytes that are not the framebuffer's** (owner: none unless the
   slack is ever found to matter). 1 920 000 bytes is 468.75 pages; the 469th runs into
   firmware-reserved memory, mapped device into TTY. TTY bounds every store by the screen's size in
   pixels. The alternative is to map `floor` pages and lose a row of pixels.
6. **A fault in a framebuffer store is silent and stalls the boot** (mutation 3; owner: whoever
   gives VM or RS a way to report a boot driver's death). TTY has no `ipc_to` path that turns a
   device-VA fault into a message; it stops in its start-up clear, everything behind it stalls, no
   forbidden marker fires, and the log looks starved. `testing-and-markers.md` names the `[pf]
   proc=t` line to look for.
7. **What the screen check does not see** (owner: 6.8, which puts interactive text on the console,
   or whoever stops the kernel printing tick bytes on the console's line). Letters lost from a row —
   up to 120 inside it, and any number at the very start or end of a line, so a line of nothing but
   letters can be a blank row; the end of the last non-blank row, matched as a prefix; the head of a
   scrolled screen's top row, and a wrapped line that begins there; a frozen screen, which is still
   an unbroken stretch. And as false *failures*: console text holding `[word]` or `[word `, a tab,
   an unprintable byte or a bare `\r`, and a line ending in a blank with tick bytes after it. **Paid
   in part by 6.8, for one row.** `--typed` compares the row a keyboard produced with the caller's
   own string, cell for cell, from the pixels alone, so a letter lost from *that* row fails the
   check. Everything else in this list stands, the kernel still prints its tick bytes, and the
   payment has a price of its own: the typed row is placed in the log with no cap on the tick bytes
   inside it (6.8's debt 12). **Paid in part by pre-Phase-7 chunk 4** (2026-12-19), for every row:
   the per-tick byte is behind the kernel's `tick-trace` feature, off by default, and `fbcheck`
   passes over no byte, so a letter lost from any row — inside it, at its start or at its end —
   fails the check, and the false failure of a line ending in a blank with tick bytes after it is
   gone with the bytes. *Still owed*, unchanged: the end of the last non-blank row; the head of a
   scrolled screen's top row and a wrapped line that begins there (to which the checker's list now
   adds that a full screen with a byte before the console's first line reads as scrolled); a frozen
   screen; and the false failures on `[word]`, a tab, an unprintable byte and a bare `\r`.
8. **CI's `finish_screen` decides by `kill -0` on a pid** (owner: whoever next edits that step). A
   script that has just exited and whose pid has been reused would be signalled, or its real status
   lost. One runner, one job, seconds between the two — but it is a pid, not a handle.
9. **A second concurrent boot steals the default QMP socket** (owner: with 6.6's debt 7). The runner
   removes a stale socket at `target/qmp.sock` before it starts; a boot already running there loses
   its socket to the newcomer. `MINIXRS_QMP` exists for this and nothing enforces it.
10. **CI's QEMU and firmware are unmeasured** (owner: this branch's first CI run). Whether Limine
    reports a framebuffer under `qemu-efi-aarch64`, in what mode — another default moves three
    expected markers together — and how large `worst=` gets on a slower host against the cap of 120.
    **The last question was closed unmeasured by pre-Phase-7 chunk 4** (2026-12-19): the cap and the
    `worst=` field are deleted with the tick byte they counted. ~~The firmware questions stand.~~
    **Paid by pre-Phase-7 chunk 5** (2026-12-20). QEMU 8.2.2 and `qemu-efi-aarch64`
    `2024.02-2ubuntu0.10`; since 6.10 the question is the GPU's, and every runner boot prints `[fb]
    gpu w=800 h=600`, so that firmware leaves the device alone and Limine reports no framebuffer.
    The three runs that still had the field read `worst=5` early and `worst=10` scrolled, against
    the cap of 120 ([Boot budget](#boot-budget)).
11. **The renderer's host tests under Miri are untimed** (owner: this branch's first CI run).
    `minixrs-tty` was already on the advisory Miri job's list, and several new tests paint whole
    800×600 images. **Measured in 6.8: they did not finish.** With the keymap's sweeps bounded the
    rest of the library half passes Miri; these tests ran for more than 2300 s locally without
    ending, and CI's advisory job was cancelled at six hours on `main`. **Paid in 6.8 (`e2ea66e`);
    see its debt 17.**
12. ~~**Tick bytes inside console lines can break `grep -F` markers** (pre-existing; owner: whoever
    takes the per-tick byte off the serial line or makes the checker tolerant). Measured here for
    the first time: a tick byte lands inside 0.13% of console lines with no painting and 0.09% with
    the changed-cells repaint. `check-boot-log.sh` allows for none.~~ **Paid by pre-Phase-7 chunk
    4** (2026-12-19): `clock::tick`'s byte is compiled only under the kernel's `tick-trace` feature,
    which no checked boot sets, so a default boot's log holds none. The checker is no more tolerant
    than it was, and one exposure of the same shape is left and was never this debt's: a kernel
    trace line can still begin in the middle of a console line and split a console-line marker.
13. **The `MAX_REGIONS` panic message is wrong when the carve caused the split** (owner: with debt
    2). It says Limine reported too many usable regions; a framebuffer in the middle of the
    sixteenth would be the real cause.
14. ~~**`cargo doc -D warnings` fails in `kernel-shared`** (owner: whoever adds a doc gate). One
    redundant explicit link is new in `framebuffer.rs` and one is old in `execstack.rs`. No CI job
    builds the docs.~~ **Paid by pre-Phase-7 chunk 1** (2026-12-12): it passes for the five library
    crates (a third error, in `driver-rt`'s `mmio.rs`, was fixed with it). No CI job built the docs
    until pre-Phase-7 chunk 3 added the gate (2026-12-19).

### Slice 6.8: `virtio-input` keyboard — sub-milestone: non-headless boot

**Goal:** a key pressed on a virtio keyboard becomes a byte from `read(0)` and a character on the
screen.

**Scope:** the driver on slot 13 against a `virtio-keyboard-device`, attached to every boot on bus
16; H8's notify-then-pull into TTY, which becomes a CDEV *client* for it; a US keymap in TTY's
library half; echo of keyboard input. As it turned out the slice also carries byte-wide
configuration access in `driver-rt` (6.2's debt 2), one home for two helpers every virtio driver had
copied (6.6's debt 10), a VFS prologue probe that nobody but TTY may read the keyboard, and a screen
check that types as well as looks.

**Proof:** a line typed with QMP `send-key` — `Minix.rs kbd!` and return, fourteen keys — comes back
as those fourteen bytes from `read(0)` in init's first proof child (`minix.rs init: kbd ok n=14`),
by way of the driver (`[diag vinput] key ok code=42`) and TTY's pull (`[diag tty] kbd ok n=`); and
its echo is on the screen: a `screendump` taken as the return key lands holds one row that is
`Minix.rs kbd!` exactly, read from the pixels (`fbcheck: … typed=yes`). CI runs both beside both
full boots, and the screen step now needs `typed=yes` as well as `scrolled=yes`. In windowed mode
typing does the same; that half cannot be automated and is a dated hand check (K14).

**Design:**
[`2026-11-27-virtio-input-design.md`](../superpowers/specs/2026-11-27-virtio-input-design.md),
decisions `K1…K17`; what the built slice does differently from the approved text is its §7.
**Plan:** [`2026-11-27-virtio-input.md`](../superpowers/plans/2026-11-27-virtio-input.md), whose
ledger records every measurement and ruling made during the run. **Status: done** (checked in the
Status list above).

**What it settled.** `drivers/virtio-input` is the third virtio driver: DS name `vinput`, packed for
proc slot 13 directly after `vcon`, and attached to **every** boot — `tools/qemu-run.sh` puts one
`virtio-keyboard-device` on `virtio-mmio-bus.16` unconditionally (K1), so there is no keyboard-less
machine to keep green, and under `MINIXRS_DISPLAY=window` it is the machine's only keyboard. The
crate has `virtio-console`'s shape (K2): `main.rs` owns every device and IPC touch, `bringup.rs` and
`events.rs` are pure and host-tested, and it publishes to DS whether or not it has a device. It
negotiates no feature and uses `eventq` alone; `statusq`, which would carry LED state, is never
configured (K3). Eight 8-byte event buffers share one page of its DMA run and are all posted before
`DRIVER_OK`. Before that it asks the device what it is (K4): a mouse and a tablet are `DeviceID` 18
as well, so a keyboard is "an `EV_KEY` bitmap, no `EV_REL`, no `EV_ABS`", read out of configuration
space a byte at a time, and anything else is `virtio FAIL step=kind`. Each `EV_KEY` event becomes
one 4-byte `KeyEvent` record on Linux evdev codes, in a 64-record ring that drops the newest when it
is full; every other event is discarded, and the buffer goes straight back to the device either way
(K6). The records are served over the existing `CDEV_READ`, whole records only, on `CDEV_MINOR_KBD`
— **to TTY and to nobody else**: a request from any other endpoint is `EPERM` before anything about
it is looked at, and the waiter is seeded with TTY's endpoint, so the first key notifies without TTY
having asked. A `CDEV_WRITE` is `EINVAL`. The first `EV_KEY` event of a boot that decodes to a
record prints `[diag vinput] key ok code=…` (K11).

TTY is now a client of the contract it serves (K7, K8). It names the keyboard by its boot endpoint,
not through DS. On `vinput`'s notification it grants its staging buffer, `SENDREC`s a `CDEV_READ`,
revokes the grant, and goes round again until it hears `EAGAIN` — with no cap, because stopping
anywhere else leaves the driver owing no notification and the keyboard dead. The records go through
`minixrs_tty::keymap` (K9: US QWERTY, both Shifts, both Ctrls, a Caps Lock toggle; no arrows, no
function keys, no auto-repeat) into the ring the PL011 already fills, and the reader is woken
exactly as after a serial interrupt. A message from `vinput` that is not a notification is dropped
and never answered. **Echo is the keyboard's alone** (K10): a keyboard byte the ring *accepted* is
written to the console if it is printable ASCII or `\n`, one write per pull; nothing else is echoed,
and the PL011 receive path was not edited.

**Serial stays the primary console, and that is temporary** (K17). The serial line carries every
boot marker and the boot sequence until x86_64 lands (Phase 8); after that the framebuffer becomes
the primary console and serial the secondary — a reversal deferred because it is hard to debug
before both architectures boot. 6.8 does not start it and adds nothing to the PL011 path that it
would have to undo. The slice that makes the reversal inherits three things, all in debt 1: serial
echo, the unpaid half of 6.5's debt 5; `CDEV_READ`'s `EIO` rule, which still follows the serial line
alone; and the keyboard proof's place behind the serial probe.

The proofs are two, and the second changed the dumper's job. init's `read(0)` child, having printed
`stdin ok`, reads fd 0 a second time for the keyboard's line and prints `kbd ok n=14` (K12); there
is **no prompt**, because nothing that child writes can be relied on to sit beside an echo that
arrives later. On the host, `tools/fbcheck` gained `type` — one QMP `send-key` per character — and
`--typed <row>`, which requires one decoded row of a dump to be the given text exactly, and
`tools/screendump.sh` became one sequence on the one QMP socket: it types the probe and then looks
(K13). Three decisions in it were forced by measurement, below. **The typing is gated on init's own
`fs.hole ok`**, the start of the one stretch of a stubs-on boot in which the console is silent, and
so **the typed look needs a stubs-on boot**. **The pace is slow on purpose** — 100 ms down, 400 ms
apart — because its only real bound is a lower one. And **the row named as typed is exempt from the
checker's 120-stray cap**, on the typed look (`--typed`) and on every look after it while the row is
still on the screen (`--was-typed`). (Phase 7 prep's chunk 4 has since deleted the cap, the
exemption and `--was-typed`: every row is now placed byte for byte — debt 12 below.) It follows that
the three keyboard markers depend on the dumper, not on the feeder: a boot checked against the
marker files needs both scripts beside it.

No `Message` layout, call number, endpoint or errno value moved (K16): `CDEV_MINOR_KBD`, `KeyEvent`
and the evdev constants are Rust-only, and the generated C headers were diffed against `origin/main`
and are byte-identical. No code under `kernel/src` changed — one comment did, the boot table's note
on which driver slots have a module (`proc/table.rs`); `kernel/build.rs` gained the archive row and
one link in the packing chain, `vinput < vfs`, for VFS's probe. The marker files hold **213** checks
for each full boot (134 expected and 66 forbidden in the common pair, 8 and 5 per backend) and still
7 for the reboot: nine expected and seven forbidden lines were added to the common pair. The working
rules are in
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#tty-is-a-cdev-client-of-the-keyboard)
and [`testing-and-markers.md`](../conventions/testing-and-markers.md#the-typed-look); how the driver
and TTY's keyboard arm work is in [the book](../../book/src/drivers/overview.md#virtio-input).

**Debts this slice paid.**

- **6.2's debt 2, for 8-bit fields.** `driver-rt`'s transport reads and writes configuration space a
  byte wide. The driver's `virtio ok` marker carries the device's name for exactly this reason: the
  name comes out right only if the selector bytes were written and `size` and the string read one
  byte wide at the right offsets.
- **6.5's debt 5, for the keyboard.** What is typed on the keyboard is echoed. Its serial half is
  re-owned by the primary/secondary reversal (K17; debt 1 below).
- **6.6's debt 10.** `cookie_ok` and `reply` have one home in `driver-rt`; `virtio-blk` and
  `virtio-console` switched to it in a behaviour-preserving commit of its own.
- **6.7's debt 7, in part.** One row of the screen — the typed one — is now compared exactly, from
  the pixels, with no allowance for lost letters. Every other blind spot listed there stands.

Each is marked where it is listed above, as are three debts this slice touched without paying: 6.5's
debt 9 (narrowed for the TTY↔`vinput` pair), and 6.5's debt 6 with its copy in 6.6's debt 8
(untouched, and why).

**Measured (2026-11-27, QEMU 11.0.3, Homebrew's edk2, macOS on Apple Silicon).**

- *Where the keyboard lands.* `-device virtio-keyboard-device,bus=virtio-mmio-bus.16` is transport
  slot 16, alone in the third page. With no ELF in slot 13 the probe printed `[virtio] slot=16
  pa=0xa002000 id=18 ver=2 skip=no-module for=vinput`, and the rest of the boot was unchanged. With
  the driver packed: `[virtio] slot=16 pa=0xa002000 id=18 ver=2 drv=vinput`, `[devmap] vinput
  va=0x40001000 pa=0xa002000 intid=64` and `[dma] vinput va=0xc0000000 pages=16`.
- *What the firmware does with it.* Nothing that shows: `Status` is 0 at hand-over, so edk2 does not
  leave the keyboard bound.
- *The device.* `QueueNumMax` is 1024 for both queues, clamped to `driver-rt`'s 8, and leaving
  `statusq` unconfigured is tolerated. `ID_NAME` is `QEMU Virtio Keyboard` (`size` 21: the twenty
  characters and a NUL); the `EV_KEY` bitmap is 29 bytes; `EV_REL` and `EV_ABS` report `size` 0. The
  verdict line is `[diag vinput] virtio ok features=0x100000000 evq=8 slot=16
  name=QEMU_Virtio_Keyboard`.
- *A selector write to a live device is a configuration change.* Before `DRIVER_OK` the two selector
  writes leave `ConfigGeneration` at 0 and `InterruptStatus` at 0. One selector write after it moved
  the generation 0 → 1 and raised the line with `InterruptStatus = 0x3`. That is why every
  configuration read sits between `FEATURES_OK` and `DRIVER_OK`, and it is now a rule in
  [`servers-and-drivers.md`](../conventions/servers-and-drivers.md).
- *The shape of a key.* One key edge is two used elements of 8 bytes, an `EV_KEY` and then an
  `EV_SYN`; a press and its release arrive in separate interrupts; `value = 2` (repeat) never
  appears.
- *What the device does when it has no buffer.* It drops the **whole report, silently**. Seven keys
  and their `EV_SYN` in one report filled the eight buffers and arrived; eight keys and theirs —
  nine events — never did. A keyboard sends one key per report, and twenty keys sent with no gap
  between them all arrived.
- *TTY.* Typed over QMP on live boots, Shift and Caps Lock gave the right bytes, and echo stopped at
  exactly 256 unread bytes — the input ring's capacity, with nobody reading. `main`'s frame is 21
  728 bytes of the 64 KiB stack, from 21 376.
- *How `send-key` paces.* A second command inside the first's hold time is queued, not lost. With
  the stubs on the driver is serviced once per 50 ms scheduling round — an interrupt's `NOTIFY` does
  not preempt — so no round may bring more than eight buffers' worth of events. A key every 49 ms
  (20 ms down, 20 apart) lost nothing in 90 keys; every 38 ms lost one key in 21 and a Shift; faster
  lost most of them. The floor moves with the host: on a QEMU throttled tenfold even 100 ms down and
  100 apart lost keys. A lost key prints no `FAIL` — the child comes up a byte short and `kbd ok` is
  absent.
- *Two clocks.* `stdin ok` is on the feeder's wall clock and init's prologue on the guest's. On the
  development machine `stdin ok` came 2.6 s after init's `persist gen=0` with 40 s of silence behind
  it; slowed tenfold it came *before* `fs.fd ok`, `open.deny ok` and the three `dev.*` lines. So
  nothing written at `stdin ok` stays next to a later echo, which is what removed the prompt and
  moved the gate.
- *The quiet stretch.* From `fs.hole ok` to `fs.leak ok` init is the console's only writer and
  writes nothing: 59 to 76 s in the default disk and ramdisk boots, with 27 of the screen's 37 rows
  written when it begins. After the boot's last required marker the demo rotation prints for the
  rest of the boot, and a stub-free boot has no quiet stretch at all.
- *Tick bytes in the typed row.* The echo reaches the serial line a character per round with about
  five of the kernel's tick bytes behind it, and goes on collecting them until the next key. The
  thirteen-character row held 70 at a key every 79 ms, **415 at the default pace** of a key every
  half second, and 1400 at one every 1.7 s, against the 120 the checker allows inside a row.
- *The markers.* `key ok code=42` — `KEY_LEFTSHIFT`, since the probe begins with a capital and
  `send-key` presses the modifier first. `[diag tty] kbd ok n=` read 4 or 8 in these boots, the
  Shift press alone or with the letter's, and 12 and 16 in the recorded boots on a loaded host
  (below), which is why it is asserted as a prefix.

**Recorded boots (2026-11-28, tree `f2d13ad`, fed, stubs on, the musl flavour).** They were not run
the way CI runs them, and the difference is the host's. The machine was loaded for the whole night —
load average between 7.5 and 11.7 at every reading taken during a recorded boot — and the first two
attempts, under fixed timeouts, starved: a 600 s disk boot of the merge base and a 1200 s disk boot
of the branch each ended with 27 markers missing, contiguous to the end of the boot, and were
discarded. The boots below therefore ran with **no fixed timeout**: the harness ended each one 20 s
after the last required marker was in the log and the dumper had exited, under a limit of 4200 s
where `ci.yml` has 1200, with `SCREENDUMP_CEILING` at 4300 where it has 1300, and 400 s for the
reboot where it has 180.

**These boots, and the gates listed below the table, are of `f2d13ad`, which is not the branch's
last code.** `d44a6f6` restructured `vinput`'s `do_read` afterwards — peek, copy, then consume moved
into `events::deliver` — with no boot re-run, and the whole-branch review's follow-up commit touched
TTY's pull after that. So one fed disk boot was re-run on `0322e8c`, the last code commit, on the
same loaded host and by the same harness: all 213 marker checks pass, `typed=yes` at look 1,
`scrolled=yes` at look 67, the dumper's exit 0, 3247 s of wall clock to the last marker; and the
local gates were re-run there (`cargo test --workspace`: 1550 passed, 0 failed). The ramdisk boot
and the reboot were not re-run on it. That re-measure also found TTY's `main` frame 32 bytes
smaller, 21 696.

| Boot                            | `check-boot-log.sh`                      | Screen                                                                                                                                                      | Wall to the last marker |
| ------------------------------- | ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------: |
| disk                            | passed all 213 marker checks (`disk`)    | `typed=yes` at look 1; `fbcheck: ok 800x600 100x37 rows=36 wraps=12 stray=6 worst=10 scrolled=yes` at look 96; dumper exit 0                                |                  3029 s |
| disk, an earlier boot           | passed all 213 marker checks (`disk`)    | `typed=yes` at look 1; then the dumper, left at its default ceiling, gave up after 1300 s and 55 looks, none failed, before the screen had scrolled; exit 1 |                  2716 s |
| ramdisk                         | passed all 213 marker checks (`ramdisk`) | `typed=yes` at look 1; `fbcheck: ok 800x600 100x37 rows=37 wraps=8 stray=4 worst=10 scrolled=yes` at look 46; dumper exit 0                                 |                  1616 s |
| reboot of the earlier disk boot | passed all 7 marker checks (`reboot`)    | not screen-checked; neither fed nor typed at                                                                                                                |                       — |

`tools/diff-backends.sh` passes across the ramdisk boot and either disk boot. The earlier disk
boot's dumper failure is read as the host's and not the slice's: the merge base's own disk boot,
taken the same night with the higher ceiling, first passed a scrolled look 1484 s into its dumper —
past the default ceiling too. In the branch's boots the first scrolled screen passed 59% (disk) and
61% (ramdisk) of the way to the last required marker; in the base's, 54% and 57%. `minix.rs init:
kbd ok` followed `fs.hole ok` by 11 to 21 s in the three boots, by the dumper's clock and the
harness's, about 7 s of it the typing. The base's disk boot had one screen look refused and forgiven
before the one that passed (`screen row 33 is not in the serial log's console text, even allowing
120 tick bytes inside it`); none of the branch's looks failed.

Every gate [`ci.md`](../conventions/ci.md) lists as run-locally passed on `f2d13ad`: `cargo fmt`,
clippy for the workspace, the MFS server and both kernel feature sets, `cargo test --workspace`
(1539 passed, 0 failed, 1 ignored), the generated C headers byte-identical to `origin/main`, `cargo
deny`, `cargo audit`, `dprint check`, the link check (709 links, none broken), DCO (28 of 28 commits
signed off, with good signatures) and `actionlint` (the four by-design `SC2094` notes `main` has).
What Miri did and did not finish is debt 17.

**Mutations (2026-11-28).** All fourteen were applied one at a time to `f2d13ad`, observed and
reverted. The spec listed ten; four were added for the plan's Review Focus items 1, 5, 12 and 13.
Unless a row says otherwise the boot is stub-free and fed, with the probe typed at the dumper's pace
once `stdin ok` was in the log. The control — the same boot, unmutated — prints `[diag vinput] key
ok code=42`, `[diag tty] kbd ok n=4` and `minix.rs init: kbd ok n=14`.

| #  | Mutation                                                                                       | Predicted (spec §3)                                                             | Observed                                                                                                                                                                                                                                                                                                             |
| -- | ---------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1  | `vinput` never re-posts an event buffer                                                        | the probe stalls inside its first shifted character; `kbd ok n=14` absent       | init's `kbd ok n=14` absent; `key ok code=42` and `[diag tty] kbd ok n=4` present; no `FAIL` line                                                                                                                                                                                                                    |
| 2  | `vinput` never re-arms its line after an interrupt                                             | the same                                                                        | the same as 1                                                                                                                                                                                                                                                                                                        |
| 3  | `vinput`'s waiter is not seeded with TTY                                                       | `[diag tty] kbd ok` absent                                                      | `[diag tty] kbd ok` and init's `kbd ok` absent; `key ok code=42` present                                                                                                                                                                                                                                             |
| 4  | TTY's pull stops after its first successful read                                               | the keyboard goes quiet; `kbd ok n=14` absent                                   | init's `kbd ok n=14` absent; `[diag tty] kbd ok n=4` present; no `kbd FAIL`                                                                                                                                                                                                                                          |
| 5  | TTY's keyboard arm does not wake its waiter                                                    | `kbd ok n=14` absent, `[diag tty] kbd ok` present                               | init's `kbd ok n=14` absent; `[diag tty] kbd ok n=4` present                                                                                                                                                                                                                                                         |
| 6  | the keymap ignores Shift                                                                       | `kbd FAIL`                                                                      | `minix.rs init: kbd FAIL n=14 first=6d` — the spelling that had only been reasoned when its marker was written, now booted                                                                                                                                                                                           |
| 7  | the echo's `console_write` removed; a **stubs-on** fed disk boot with the real dumper          | `typed=yes` absent, `kbd ok n=14` present                                       | three looks answer `fbcheck: FAIL typed row not on screen: "Minix.rs kbd!" (the screen is otherwise right: …)`, then `screendump: FAIL 3 looks did not show the typed row`, dumper exit 1; all three serial keyboard lines present                                                                                   |
| 8  | `vinput`'s source gate (`may_read`) disabled                                                   | `kbd.deny FAIL`                                                                 | `[diag vfs] kbd.deny FAIL rc=-11` — **and** `[diag tty] kbd ok` and init's `kbd ok` absent: VFS's probe was answered `EAGAIN`, which made VFS the recorded waiter in TTY's place, so the first key notified VFS and the keyboard was dead for TTY. K6's "last asker wins" hazard, in a boot; more than was predicted |
| 9  | the keyboard-kind check disabled; unfed, a `virtio-mouse-device` on bus 16 by a throwaway edit | `virtio ok` where `virtio FAIL step=kind` is due                                | control: `[diag vinput] virtio FAIL step=kind why=rel-axes key=43 rel=2 abs=0`; mutated: `[diag vinput] virtio ok features=0x100000000 evq=8 slot=16 name=QEMU_Virtio_Mouse`                                                                                                                                         |
| 10 | TTY's arm narrowed, so a non-notification from `vinput` falls through and is answered          | nothing moves (no such message is sent)                                         | **nothing moves**: all three lines print as in the control. `vinput` never sends TTY one, and no host test drives TTY's loop (debt 21)                                                                                                                                                                               |
| 11 | `vinput`'s `do_read` consumes the records before the safecopy                                  | not listed; Review Focus 1 names `events.rs`'s peek/consume tests and a reading | **nothing moved at Task 9**: the driver's 82 host tests pass and the boot prints all three lines — no boot can make that copy fail, and the tests hold the ring, not `do_read`'s order (debt 14)                                                                                                                     |
| 12 | `vinput` acknowledges the interrupt after the used-ring walk                                   | not listed; Review Focus 5 holds the order by reading                           | **nothing moves**: the window is one walk wide, and fourteen keys half a second apart never land in it (debt 21)                                                                                                                                                                                                     |
| 13 | TTY's `accept_keyboard` echoes a byte the ring refused; host tests                             | not listed; Review Focus 12: a host test of the echo rule                       | three of `minixrs-tty`'s tests fail: `input::tests::a_dropped_echoable_byte_after_accepted_silent_ones_is_not_echoed`, `input::tests::a_full_ring_echoes_nothing_and_counts_nothing_as_arrived`, `input::tests::a_ring_with_room_for_k_of_n_takes_and_echoes_exactly_the_first_k`                                    |
| 14 | `fbcheck`'s `has_row` matches a substring instead of the whole row; host tests                 | not listed; Review Focus 13: `fbcheck`'s tests                                  | four of `minixrs-fbcheck`'s tests fail: `check::tests::a_row_with_one_letter_extra_is_not_the_row`, `check::tests::the_text_at_a_column_offset_is_not_the_row`, `check::tests::trailing_blanks_are_not_part_of_a_row`, `tests::a_typed_row_is_matched_exactly`                                                       |

Three things the runs showed beside the table. `[diag tty] kbd ok n=` read 4 on every stub-free
boot; with the stubs on, on the loaded host, it read 4 in the recorded disk boot, 12 in the earlier
one and in the ramdisk boot, and 16 in mutation 7's — up to four key edges queued before TTY first
asked, where the boots measured earlier had shown one or two — so the prefix assertion is the right
one. Mutation 3's first boot was lost to the feeder, not to the mutation, and was run again (debt
20). And mutation 8 is the first boot to show why the driver answers TTY alone: with one waiter
slot, any second caller that is told `EAGAIN` takes the keyboard away.

**The window boot, by hand (K14) — 2026-11-29, at `8282cb0`, by the user.** Two
`MINIXRS_DISPLAY=window` disk boots, keys typed into the QEMU window. *Fed* (serial and `hvc0` given
their input by `tools/feed-console.sh`): `Minix.rs kbd!` and return typed after `fs.hole ok`; the
characters echoed in the window as they were typed, and serial showed `[diag tty] kbd ok n=4` and
`minix.rs init: kbd ok n=14`. *Unfed* (nothing on serial): the typed characters echoed, and serial
showed `[diag tty] kbd ok n=4` then `minix.rs init: stdin FAIL n=16 first=66` — the proof child was
still waiting for the serial probe and got the keyboard's bytes instead, which is what
[`build-and-boot.md`](../conventions/build-and-boot.md) had said from reasoning alone. Echo past 256
unread bytes was not tried.

**Rulings made during the run** — the spec's §5 table has twenty-three, four of them added when Task
6's measurements corrected K12 and K13 and one at the whole-branch review; these are the ledger's,
each with what it costs if it was wrong.

- *The device's behaviour was measured on the real driver's first boot, not with a throwaway probe,
  and the typing gap and the quiet stretch on the first boot that could type* (Task 0). The cost was
  paid: K12 and K13 were rewritten late in the slice.
- *The generation is sampled after the selector writes; a lone `config_write_u8` has no generation
  check; there is no 16-bit accessor* (Task 1). If wrong: nothing breaks for the first; for the
  second, nothing today — no driver calls it on its own — and a later caller that needs a write
  checked against a concurrent change has to use the combined write-then-read; the next driver with
  a `u16` field adds a pair of methods.
- *`KeyEvent::decode` is infallible and carries an unknown `value` unchanged* (Task 2). If wrong:
  one `Option` and its callers.
- *A read too short for one record is `EINVAL` before the device is consulted; a used element of the
  wrong length is a fault whatever its event type; an `EV_KEY` value above 255 is discarded, not
  truncated; a mouse is refused as `rel-axes`* (Task 3). If wrong: swap two checks in the read plan;
  a device that returns another length for an event the driver would have discarded anyway ends the
  keyboard for the boot (`ev len=`), and tolerating it is one arm in `decode_used`; a device for
  which a value above 255 means something loses those events without a line, and carrying it needs a
  wider record; a device that fails two of the kind checks is logged with the less telling `why=`,
  three lines to reorder in `bringup.rs`.
- *`vinput < vfs` joins the archive order; an unknown request from TTY is `ENOSYS` before `ENXIO`;
  `CDEV_WRITE` is a flat `EINVAL`, unvalidated; the `virtio ok` marker asserts the device's name;
  the driver prints no line for dropped records* (Task 4). If wrong: drop the probe; swap two arms —
  TTY asking a device-less `vinput` something it does not serve hears "unknown request" where "no
  device" was wanted; a write to a wrong minor or to a broken keyboard reads `EINVAL` where a driver
  that serves writes says `ENXIO` or `EIO`, one arm to change, and nothing writes to the keyboard;
  one marker line moves when QEMU renames the device (debt 11); lost keys behind a stalled TTY are
  invisible in the log (debt 5).
- *The pure halves of Tasks 5 and 6 were run early and in parallel*, since they touch only
  `drivers/tty`'s pure files and `tools/fbcheck`. If wrong: a pure half written before its device
  half fixes an interface the device half then has to bend to, and two tasks in one worktree can
  take each other's edits; neither happened — the crates are disjoint, and Task 5's device half used
  `input.rs`'s helpers as written.
- *With Ctrl held a key yields its control code or nothing; in `fbcheck` a lone `--` ends the flags,
  and Tab is not typeable* (the pure halves of Tasks 5 and 6). If wrong: a few lines in one branch
  of the keymap; a caller that passed a literal `--` as a value would have it read as the
  terminator, and none did; a probe with a tab in it is refused before any key is sent, one more row
  in the qcode table.
- *`[diag tty] kbd ok n=` counts the first pull's record bytes; any pull fault ends the keyboard for
  the boot, with one of five `kbd FAIL` spellings* (Task 5). If wrong: the line proves that a pull
  returned records and not how many — init's `kbd ok n=14` is what holds the count; a transient
  error is permanent, and the fix is a re-prime (debt 4); the spellings are text only, since the
  marker files forbid their common prefix, but the book, the conventions and the spec each list the
  five.
- *The gate is `fs.hole ok`; there is no prompt; the three keyboard markers depend on the dumper; CI
  greps the verdict text as well as the exit status* (Tasks 6 and 7). If wrong: a console line added
  inside that stretch, or a much shorter leak battery, breaks the typed row (debt 7); the row proves
  the echo and not a prompt-then-echo, and a prompt needs a handshake between init and the typist; a
  fed boot without `screendump.sh` beside it fails exactly those three lines with nothing wrong in
  the guest (debt 10); a change to `fbcheck`'s verdict wording fails CI's screen step on a boot
  whose check passed, two patterns in `ci.yml` to edit.
- *The pace as first built — 35 ms down and 35 apart, under the 120-stray cap — was refused*: about
  1.6x of margin on each side, measured on one machine, and CI's runner is slower. It was replaced
  by exempting the typed row from the cap and typing ten times slower. If wrong: that one row is
  placed in the log by order alone (debt 12).
- *The recorded boots ran with no fixed timeout, and the budget was read in wall seconds* (Task 8).
  If wrong: nothing here says the boots fit CI's timeouts on CI's runner (debt 16), and a slowdown
  smaller than the spread between two boots of one tree is invisible (debt 22).
- *The earlier disk boot's dumper, which ran out its default ceiling before the screen scrolled, is
  the host's* (Task 8). If wrong: a slice-caused delay of the first scroll is hidden; the base's own
  disk boot first scrolled past that ceiling too, 1484 s into its dumper.
- *The keymap's whole-range sweeps visit 261 codes under Miri* (Task 8). If wrong: a defect confined
  to key codes above 255 is unseen by Miri; `cargo test` still sweeps all 65 536.
- *The reboot checked is of the earlier disk boot's image, not of the one whose screen passed; no
  `ci.yml` timeout was moved* (Task 8). If wrong: nothing for the first — both are disk boots of
  `f2d13ad`; for the second, this branch's first CI run times out in a full boot or at the dumper's
  ceiling, and the timeout is raised then, on the runner's own figures (debt 16).
- *Four mutations were added to the spec's ten; the stub-free ones were typed by the harness, not by
  the dumper; each was reverted with `git checkout` on a clean, committed tree* (Task 9). If wrong:
  nothing for the first two; the third would have lost a concurrent uncommitted edit, and there was
  none.
- *The trackers were committed before Tasks 8 and 9, with four placeholders; K2's and K8's spec
  paragraphs were rewritten in place; one kernel comment was corrected; `fbcheck`'s fixtures still
  type a row with a prompt in it* (Task 10). If wrong: the slice's box is checked while the window
  boot's hand check is owed; §7 has what K2 and K8 first said; four comment lines; a reader takes
  the fixture for the probe.
- *6.7's Miri failure was fixed in this slice rather than in a PR of its own; the six slow paint
  tests are ignored under Miri, not shrunk; the `miri` job's 120 minutes is a guess taken from a
  loaded laptop; `cargo miri test -p minixrs-virtio-input`'s leaks are recorded, not fixed; the
  fixed-timeout budget fraction is still owed* (after Task 9; `d44a6f6`, `e2ea66e`). If wrong: one
  commit to move to another branch; undefined behaviour reachable only through those six tests is
  unseen by Miri — that half forbids `unsafe`, so it could only come from a dependency — and
  shrinking the painted image instead changes what the tests assert; the advisory job is cancelled
  at two hours and blocks nothing; 28 leak reports from a test helper would bury a real one in that
  crate, and whoever adds it to the job's list gets a failing job first (debt 17); a slowdown
  smaller than about 12% reaches `main` unmeasured (debt 22).
- *`vinput`'s interrupt walk of the used ring has no iteration bound and gets none* (the
  whole-branch review, 2026-11-28; spec §5, beside K8's row for TTY's walk). A device that completes
  buffers as fast as they are re-posted keeps `vinput` in the walk and out of `receive`; QEMU's
  keyboard cannot do it. If wrong: a hostile or broken device stalls the driver and, if TTY is
  inside a pull at the time, the console with it; the remedy is a cap plus a self-notify to resume
  (debt 13).
- *Three smaller decisions of the review's fix round* (the ledger's last entry). The book and the
  conventions say a failed revoke is reported on whichever turn it happens, which is what the
  follow-up code commit makes true and not what `4b2d5b2` did; the architecture chapter was
  corrected only where it speaks of drivers, file systems, interrupts and grants; and a keyboard
  drop that suppresses TTY's `rx overflow` line is recorded, not fixed. If wrong: the two documents
  overstate if that commit does not land; a reader of the architecture chapter still meets stale
  statements beside corrected ones (debt 24); a boot that loses serial input after losing keyboard
  input says nothing about either (debt 23).

**Debt carried from 6.8.**

1. **Three arrangements are serial-primary** (owner: the slice that makes the framebuffer the
   primary console and serial the secondary, after Phase 8 — K17). `CDEV_READ`'s `EIO` follows the
   PL011 line alone, so a boot whose serial line is dead refuses reads even with a working keyboard;
   the fix is a keyboard-live flag folded into `can_receive`. The keyboard proof runs only after the
   serial probe has been fed — init's child reads the keyboard's line after `stdin ok` — so an unfed
   boot proves nothing about the keyboard. And serial input is not echoed (the unpaid half of 6.5's
   debt 5). If the reversal never comes, each is a small follow-up.
2. **Nothing reads the console after the proof** (owner: Phase 7's shell). The proof child exits
   once it has its fourteen bytes, so in a window boot typing is echoed until 256 unread bytes fill
   TTY's ring and is then dropped without a trace on the screen.
3. **A US layout, and no more keys than the main block** (owner: Phase 7, with the line discipline).
   No arrows, function keys, Alt, Meta or keypad; no auto-repeat — QEMU sends none and no user-space
   driver holds an alarm to make one; and control bytes, `\r` and Backspace are not echoed, so
   Backspace shows nothing.
4. **A pull fault kills the keyboard for the boot** (owner: whoever first sees a `kbd FAIL` on a
   device that still works). A refused grant, any errno but `EAGAIN`, or a count that is not whole
   records ends TTY's walk short of `EAGAIN`, which leaves `vinput` owing no notification. One
   forbidden line says so; nothing re-primes the waiter.
5. **`vinput` says nothing when its ring drops a record** (owner: Phase 7's shell, the first
   standing reader, or whoever first sees a stuck modifier). The count is kept and printed nowhere.
   A dropped *release* leaves a modifier held in TTY's keymap until that key is pressed again; it
   takes 64 unread records with TTY pulling on every notification.
6. **Eight buffers, serviced once a round** (owner: with queue depth — 6.2's debt 3, now the first
   slice that allocates a network band, re-pointed by 6.9, which passed it by — or whoever makes an
   interrupt's `NOTIFY` preempt). A report of more than seven keys can never be delivered, and
   events are dropped by the device, silently, whenever more than eight arrive between two walks —
   which with the stubs on is one 50 ms round. A person typing does not reach it; a host script
   does, and so does a starved QEMU.
7. **The typed look is tied to init's prologue order, and needs the stubs on** (owner: whoever next
   edits init's write battery or the demo stubs; Phase 7's shell can replace the gate with a real
   prompt). It types between `fs.hole ok` and `fs.leak ok`. A console line added inside that
   stretch, or a much shorter leak battery, breaks the typed row; and neither a stub-free fed boot
   nor a screen mutation run stub-free can use the dumper's typed stage.
8. **`statusq` is never configured** (owner: none unless a device is seen to require it). No LED
   state reaches the keyboard, Caps Lock's included.
9. **The window boot is proved by hand, once** (K14; owner: none — QMP `send-key` enters at the same
   input layer a window's key events do, so there is nothing further to automate). A window-only
   input regression is invisible to CI.
10. **The screen check now drives the boot it used to observe** (owner: whoever next splits
    `fbcheck` or the dumper). `fbcheck`, whose name says framebuffer, sends keys; a typing fault
    fails the screen step rather than a feeder step; and a boot checked against the marker files
    needs `screendump.sh` beside it as well as the feeder.
11. **Two markers pin QEMU's behaviour** (owner: the first QEMU upgrade that moves one). `virtio ok
    … name=QEMU_Virtio_Keyboard` moves if QEMU renames the device, and `key ok code=42` if
    `send-key` stops pressing the modifier before the letter.
12. ~~**The typed row is placed in the log by order alone** (owner: with 6.7's debts 7 and 12 —
    whoever takes the per-tick byte off the serial line). `--typed` and `--was-typed` lift the cap
    on tick bytes for a row that is exactly the named text. A wrong placement of that row needs its
    exact letters, in order, elsewhere in the console stream with nothing but letters and `?`
    between them; and `--was-typed` requires nothing of the screen at all.~~ **Paid by pre-Phase-7
    chunk 4** (2026-12-19): with no tick byte there is no cap to lift. The exemption and
    `--was-typed` are deleted (the flag is now a usage error), and the typed row is placed in the
    log like every other row, byte for byte.
13. **TTY's refusal to answer `vinput` has no boot behind it, and its pull has no cap** (owner: with
    6.5's debt 9, and whoever hardens a driver against a hostile host). No message that is not a
    notification is ever sent, so the drop is held by reading — mutation 10 moved nothing (debt 21);
    and a device flooding events keeps TTY in its walk for as long as it does. **`vinput`'s own walk
    has none either** (a ruling of the whole-branch review): `on_interrupt` pops the used ring until
    it is empty, so a device that completes buffers as fast as they are re-posted keeps the driver
    out of `receive` — and TTY, if it is inside a pull's `SENDREC`, waiting with it. QEMU's keyboard
    cannot do it. The remedy is the same for both walks: a cap, and a self-notify to resume.
14. **`vinput`'s failure paths are host-tested and read, not booted — and one of them was not even
    host-tested** (owner: with 6.6's debts 4 and 5). A copy the kernel refuses must consume nothing,
    and a broken device must answer `EIO` and wake TTY; TTY never passes a bad grant and QEMU never
    breaks the queue, so no boot reaches either. Mutation 11 found the gap in the first: with
    `do_read` consuming *before* the copy, all 82 of the driver's host tests passed and the boot
    printed every keyboard line. The tests hold `events.rs`'s peek and consume; the order `main.rs`
    calls them in was held by reading alone, which is the call-site-against-helper distinction
    [`testing-and-markers.md`](../conventions/testing-and-markers.md#mutation-testing) draws. **Paid
    for the copy's order, in this slice** (`d44a6f6`): peek, copy, then consume is now one function,
    `events.rs`'s `deliver`, which `do_read` calls with `sys_safecopy` as the copy; with the consume
    moved ahead of the copy inside it,
    `a_refused_copy_consumes_nothing_and_the_next_delivery_repeats_it` fails (85 of 86 pass). What
    stays owed is the broken-device half, and that `do_read` calls `deliver` at all.
15. **The kind check is held by host tests and a hand-run boot** (owner: a slice that gives CI a
    boot with device options — 6.4's debt 9 is its neighbour). No CI boot attaches a mouse on
    bus 16. And a combined device — keys *and* an axis — is refused outright.
16. **CI's runner is unmeasured for all of it** (owner: this branch's first CI run). Its QEMU's
    device name and `QueueNumMax`, its firmware's treatment of the keyboard, the length of the quiet
    stretch, and above all whether 100 ms down and 400 apart is slow enough on a host whose boots
    take twice as long. **Read by pre-Phase-7 chunk 5** (2026-12-20): the name is
    `QEMU_Virtio_Keyboard` there too, the firmware leaves the keyboard usable, the quiet stretch is
    about 55 s in the disk boot and 41 s in the ramdisk one, and all eight boots report `kbd ok
    n=14` — no key lost, on a host whose boots are not slower at all ([Boot budget](#boot-budget)).
    **Left open: `QueueNumMax`**, which no driver prints; owner none, since every queue is clamped
    to 8.
17. **`cargo miri test -p minixrs-tty` did not finish — paid here; the runner's time and
    `virtio-input`'s Miri leaks are still owed** (owner: this branch's first CI run for the first,
    whoever adds `minixrs-virtio-input` to the `miri` job's list for the second; with 6.7's debt
    11). Two things stood in its way and this slice removed the one it added. The keymap's tests
    swept all 65 536 key codes in every modifier state, which Miri could not get through; under
    `cfg(miri)` they now visit 261 codes — the first 256 and five from the rest of the range — and
    pass, and with them the library half passes Miri when the renderer's tests are left out (`--skip
    paint::`: 83 tests, 1527 s on the loaded host). The binary half passes too (47 tests). What is
    left is 6.7's: its whole-screen paint tests ran for more than 2300 s without finishing here, and
    CI's advisory `miri` job was cancelled at six hours on `main`'s run of `db91602`.
    `minixrs-virtio-input` is not on that list: its tested half is safe code. **Paid here**
    (`e2ea66e`): the six paint tests that take more than 0.1 s natively are `#[cfg_attr(miri,
    ignore)]`d, `cargo miri test -p minixrs-tty` then finishes (125 passed and 6 ignored in the
    library half, 47 in the binary half, 4630 s of wall clock on the loaded host), and the `miri`
    job has `timeout-minutes: 120`. Still owed: the runner's own time, which this branch's first CI
    run measures, and — found on the way — `cargo miri test -p minixrs-virtio-input` passes its 86
    tests and then fails on 28 leaks from the `Pages` test helper in `bringup.rs`, which no CI job
    runs. **The runner's time was read by pre-Phase-7 chunk 5** (2026-12-20): the `cargo miri test`
    step took 1389, 1128, 1044 and 789 s on four merged runs, 13 to 23 minutes against the 120
    allowed ([Boot budget](#boot-budget)). The leaks are still owed, to the same owner.
18. **`vinput` is named by boot endpoint and has one consumer** (owner: with 6.2's debt 1, the slice
    that first lets a driver restart; and whoever adds a second consumer, such as a display server).
    TTY and VFS's probe both skip DS, which is right only while no driver can exit; a second reader
    needs the `EPERM` gate widened and the waiter made a set — mutation 8 showed what one waiter
    slot does with two askers.
19. **No marker polices `vinput < vfs`** (owner: none unless the probe moves; 6.6's debt 15 is the
    same for `vcon`). Packed after VFS, the driver would only keep VFS waiting in its probe until it
    reached its receive loop.
20. ~~**A tick byte can split the feeder's gate, and the boot then loses `stdin ok`** (pre-existing,
    since 6.6; owner: with 6.7's debt 12 — whoever takes the per-tick byte off the serial line or
    makes the host scripts tolerant of it). `tools/feed-console.sh` waits for `minix.rs init: hvc0
    ok` with `grep -F`. One stub-free fed boot logged `minix.trs init: hvc0 ok n=17`; the feeder
    never matched, never wrote the serial probe, and the boot lost `stdin ok` and, since 6.8, the
    keyboard's three lines behind it. About one boot in fourteen during Task 9. The boot is healthy
    and `check-boot-log.sh` fails it; run it again.~~ **Paid by pre-Phase-7 chunk 4** (2026-12-19),
    for the cause recorded: the byte that split the line is no longer printed by a default boot. The
    host scripts were not made tolerant — the feeder's gate is still a `grep -F` of a console line —
    so a kernel trace line beginning inside that line would lose the same four lines; that has not
    been observed.
21. **Two orderings have no mutation that moves anything** (mutations 10 and 12; owner: with debt 13
    and 6.5's debt 9 for the first, and whoever gives `driver-rt` a device model that can raise an
    interrupt mid-walk for the second). TTY answering a non-notification from `vinput` changes
    nothing, because none is ever sent and no host test drives TTY's loop. `vinput` acknowledging
    the interrupt *after* its walk changes nothing either: the event that would be lost has to
    arrive inside one walk of the ring, and fourteen keys half a second apart never do. Both orders
    are held by reading against `driver-rt`'s crate documentation.
22. ~~**The budget reading `ci.md` prescribes was not taken** (owner: this branch, on a quiet host,
    or its first CI run).~~ **Paid by 6.9**, whose Task 5 took it on a quiet host: two fixed 600 s
    boots, branch and merge base, per backend — [Boot budget](#boot-budget) has the figures. It
    needs two fixed-timeout boots, the branch's and the merge base's, and the last required marker's
    byte position in each. The host starved both attempts, so what [Boot budget](#boot-budget)
    records is wall seconds from boots that ran to completion — good enough to say nothing moved by
    more than the spread between two boots of one tree, about 12%, and no better.
23. **A keyboard byte dropped first suppresses `[diag tty] rx overflow` for the boot** (owner: the
    slice that gives the console a standing reader — Phase 7's shell — or the next slice to edit
    TTY's input path). The line is printed by the serial drain alone, and only when the ring's drop
    count reads exactly 1 (`drivers/tty/src/irq.rs`). The keyboard path, `accept_keyboard`, counts
    its drops in the same counter and prints nothing. So in a boot where the first byte to find the
    ring full came from the keyboard, the count is already past 1 when a serial byte is first
    dropped, and the forbidden line that would say so never prints. No recorded boot fills the ring;
    a window boot typed at for 256 bytes with nobody reading does (debt 2). Found at the
    whole-branch review and not fixed there, because the fix is on the PL011 path (K17).
24. ~~**The book still holds statements that were stale before this slice** (owner: a book sweep, to
    be scheduled by the user). The whole-branch review corrected what 6.8 falsified and, in the
    introduction, the architecture chapter and the source mapping, the lines about drivers, file
    systems, interrupt routing and grants. It left, as the review listed them:
    `book/src/drivers/overview.md`'s sentence on who holds `SYS_SAFECOPY` (in "There is no granter
    field"); `book/src/reference/syscalls.md`, which marks `SYS_COPY`, `SYS_SAFECOPY` and
    `SYS_SETGRANT` as stubs; `book/src/reference/minix3-mapping.md`'s rows for VFS I/O, for `fs/mfs`
    and `fs/pfs` as stubs and for disk-image tooling, and its "not yet realized" sentence on grants,
    BDEV/CDEV and `REQ_*`; `book/src/roadmap.md` on grants ("exist as stubs today") and on file
    systems ("planned", VFS "skeletal"); `book/src/servers/overview.md`'s opening, "as they stand at
    the end of Phase 4"; and `book/src/introduction.md`'s Status paragraph, which has Phase 5 as
    next. To these the fix round adds the rest of `book/src/architecture/overview.md`: its "end of
    Phase 4" framing, the "State at Phase 4" table with VFS as skeletal, the diagram's skeletal VFS,
    musl as "planned, Phase 5" in three places, and a "Userland" row that names only `init` and
    `worker`.~~ **Paid by pre-Phase-7 chunk 1** (2026-12-12), what 6.10 had left of it.

### Slice 6.9: `virtio-net`, packet I/O only — milestone

**Goal:** a network card driver that sends a frame and receives one, with both directions proved
from outside the guest.

**Scope:** the driver on slot 14 against a `virtio-net-device`, attached to every boot on bus 24; a
receive and a transmit queue; the MAC from configuration space. No band (H10), no stack — so
**nothing asks the driver to transmit**. The TX proof's frame is built and sent by the driver
itself, once, at boot: a broadcast frame from its own MAC. A slice that finds itself adding a
request so a client can trigger a send has outgrown H10. As it turned out the slice also carries the
first probe of `GET_FRAMEBUFFER`'s gate in its too-wide direction (6.7's debt 3), a host-side packet
capture and its checker, and the removal of a NIC nobody knew every boot had.

**Proof:** the driver's boot frame — an ARP request for slirp's gateway — and slirp's reply are both
found, in that order, in the pcap QEMU's `filter-dump` writes beside the boot, by
`tools/check-netdump.py` (`netdump: ok tx=1 rx=1`), which CI runs on both full boots; and the reply,
injected from the host's side, is reported by the driver in `[diag vnet] rx ok len=64 type=0x0806
n=1`. The milestone itself is a window boot with every device live, recorded by hand (below).

**Design:**
[`2026-12-05-virtio-net-design.md`](../superpowers/specs/2026-12-05-virtio-net-design.md), decisions
`N1…N15`; what the built slice does differently from the approved text is its §7. **Plan:**
[`2026-12-05-virtio-net.md`](../superpowers/plans/2026-12-05-virtio-net.md), whose ledger records
every measurement and ruling made during the run. **Status: done** (checked in the Status list
above) — the milestone window boot is still the user's to run (below).

**What it settled.** `drivers/virtio-net` is the fourth virtio driver: DS name `vnet`, packed for
proc slot 14 directly after `vinput` with one link, `ds < vnet`, and attached to **every** boot —
`tools/qemu-run.sh` puts one `virtio-net-device` on `virtio-mmio-bus.24` with the fixed MAC
`52:54:00:12:34:56`, on a `-netdev user` (slirp) backend with `restrict=on` and `ipv6=off`, and a
`filter-dump` writing every frame to `target/net.pcap` or wherever `MINIXRS_NETDUMP` says (N1). The
crate has `virtio-input`'s shape (N2): `main.rs` owns every device and IPC touch, `bringup.rs` and
`frames.rs` are pure and host-tested, and it publishes to DS whether or not it has a device. It
negotiates `VIRTIO_NET_F_MAC` alone, so the word is `0x100000020` (N3); reads the MAC a byte at a
time between `FEATURES_OK` and `DRIVER_OK` (N4); and lays out seven pages of its sixteen — the two
queues, eight 1526-byte receive buffers two to a page, one transmit buffer — posting every receive
buffer before `DRIVER_OK`. It sends **one** frame, after `DRIVER_OK`, the claim and its deny probe:
a 42-byte ARP request, "who has `10.0.2.2`, tell `10.0.2.15`", broadcast from its MAC behind a
zeroed 12-byte header (N5) — the one frame slirp answers, so the receive half needs no host
injector. Receiving, it decodes each used buffer's length and ethertype, prints `rx ok` for the
first four frames and counts the rest, and re-posts the buffer at once (N6). There is no band, so
**every request is answered `ENOSYS`**, and a notification not from `HARDWARE` is dropped (N7). Its
`getinfo.deny` battery asks for `GET_FRAMEBUFFER` once and requires `EPERM` (N8).

The host half is `tools/check-netdump.py` (N9), dependency-free Python like the link checker: it
reads a classic pcap in either byte order and time resolution, requires the boot frame byte for byte
against a frame written out by hand, and after it an ARP reply to the card's MAC from `10.0.2.2`. CI
gives each boot its own capture (`net-disk.pcap`, `net-reboot.pcap`, `net-ramdisk.pcap`), checks the
two full boots' in a step of its own after the backend comparison, uploads all three, runs the
checker's 19-case `--self-test` in `fmt` beside the link checker's, and asks the runner's QEMU for
slirp by name before any boot (`-M none -netdev help`). It is steps inside `qemu-smoke`, so the gate
count stays eleven. `minixrs-virtio-net` joined the `miri` job's list: its test helper frees the
pages it takes, so Miri's leak check passes (54 tests, 7.5 s locally).

**One finding reached past the slice.** QEMU gives `-M virt` a default `virtio-net-pci`, on an
unrestricted slirp, **only when the command line names no network**: `info network` shows it on a
boot without this slice's arguments and not with them. Every boot before 6.9 carried that NIC,
unused and unseen, and none does now. It was the last known reason for CI's `ipxe-qemu` (debt 6).

No `Message` layout, call number, endpoint or errno value moved (N14): the virtio-net constants live
in the driver's `bringup.rs`, and the generated C headers are byte-identical to `origin/main`. No
code under `kernel/src` changed — one comment did, `proc/table.rs`'s note on which driver slots have
a module; `kernel/build.rs` gained the archive row. The marker files hold **224** checks for each
full boot (140 expected and 71 forbidden in the common pair, 8 and 5 per backend) and still 7 for
the reboot: six expected lines — `[as] vnet nr=14`, the probe's `[virtio] slot=24 … drv=vnet`,
`virtio ok`, `getinfo.deny ok n=1`, `tx ok len=42`, `rx ok len=64 type=0x0806 n=1` — and five
forbidden were added to the common pair. The working rules are in
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md#a-driver-with-no-band-answers-every-request-enosys),
[`build-and-boot.md`](../conventions/build-and-boot.md#the-network-card) and
[`testing-and-markers.md`](../conventions/testing-and-markers.md#the-network-capture); how the
driver works is in [the book](../../book/src/drivers/overview.md#virtio-net).

**Debts this slice paid.**

- **6.7's debt 3.** `GET_FRAMEBUFFER`'s gate is probed in its too-wide direction on every boot, by
  `vnet`; mutation 8 opened the gate to every virtio driver and the line moved.
- **6.8's debt 22.** The budget reading `ci.md` prescribes was taken, on a quiet host (below).

Each is marked where it is listed above, as are two debts this slice passed by and re-pointed: 6.2's
debt 3 (queue depth) and 6.8's debt 6 (eight buffers serviced once a round), both now owned by the
first slice that allocates a network band.

**Measured (2026-12-05, QEMU 11.0.3, Homebrew's edk2 `edk2-stable202408`, macOS on Apple Silicon).**

- *Where the card lands, and what the firmware does with it* (Task 0, no driver yet, through the
  runner's pass-through arguments). `-device virtio-net-device,bus=virtio-mmio-bus.24` is transport
  slot 24, alone in the fourth page: `[virtio] slot=24 pa=0xa003000 id=1 ver=2 skip=no-module
  for=vnet`. The firmware does nothing with it that reaches the wire or moves the boot — its
  pre-kernel output identical with and without the card, no frame in the capture (no DHCP, no PXE,
  no HTTP boot), the later markers at the same log positions (`[diag vinput] virtio ok` at byte 8836
  against 8678) — so no boot-order fix was needed. With the driver packed: `[virtio] slot=24
  pa=0xa003000 id=1 ver=2 drv=vnet`, `[devmap] vnet va=0x40001000 pa=0xa003000 intid=72` and `[dma]
  vnet va=0xc0000000 pages=16`.
- *The capture* (Task 0). `filter-dump` writes a classic pcap header at start-up — magic `a1b2c3d4`
  little-endian, version 2.4, snaplen 65 536, link type 1 (Ethernet) — and nothing more until a
  frame passes. `-netdev user,…,restrict=on` is accepted.
- *The device* (Task 2). `QueueNumMax` is 1024 on both queues, clamped to 8. The offer under slirp
  is `0x10130bf8024` — no `CSUM`, `GUEST_CSUM` or TSO, which QEMU masks for a backend without a
  virtio-net header. `Status` is 0 when the driver starts. The verdict line is `[diag vnet] virtio
  ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56`.
- *slirp* (Task 2). With `restrict=on` it answers the ARP request from `52:55:0a:00:02:02`, 64 bytes
  — the 42-byte reply zero-padded, no FCS — 15 to 240 µs after the request; the request is captured
  at 42 bytes. **With IPv6 on it is not silent**, against the spec's question 6: a 600 s disk boot
  showed a 110-byte Router Advertisement (`52:56:00:00:00:02 > 33:33:00:00:00:01`) about 438 s in,
  reported as `rx ok len=110 type=0x86dd n=2`. None in 60 s boots. `ipv6=off` was added (spec §7),
  and the recorded 600 s boots below hold only the request and the reply.
- *The order of the two lines.* `rx ok` prints before `tx ok` on every boot: the reply is in
  `receiveq1` before the guest takes its first interrupt, and the handler walks `receiveq1` first.
  One interrupt carries both completions (mutation 3, below).
- *The runner's QEMU, by reading* (Task 4). `qemu-system-aarch64 -netdev help` exits 1 with "No
  machine specified" and lists nothing; `-M none -netdev help` lists the backends — the form CI's
  guard uses.

**Recorded boots (2026-12-05, tree `ed01dfd`, the musl flavour, fed and typed, 600 s each, one at a
time on a quiet host).** Load average 1.3–2.6 on 14 cores; final IPC counters 54–55 M in all four
full boots (the two below and the merge base's two), so none starved.

| Boot                        | `check-boot-log.sh`                      | Screen                               | Capture                                  |
| --------------------------- | ---------------------------------------- | ------------------------------------ | ---------------------------------------- |
| disk                        | passed all 224 marker checks (`disk`)    | `typed=yes` look 1, `scrolled=yes` 9 | `netdump: ok tx=1 rx=1`; request + reply |
| reboot of that disk's image | passed all 7 marker checks (`reboot`)    | not screen-checked                   | request + reply (not checked by CI)      |
| ramdisk                     | passed all 224 marker checks (`ramdisk`) | `typed=yes` look 1, `scrolled=yes` 8 | `netdump: ok tx=1 rx=1`; request + reply |

`tools/diff-backends.sh` passes across the two full boots. The disk boot's capture holds exactly the
request (42 bytes) and the reply (64 bytes, 34 µs later), and no full boot's log has a `type=0x86dd`
line: `ipv6=off` holds over a whole boot. Every gate [`ci.md`](../conventions/ci.md) lists as
run-locally passed there: `cargo fmt`, `dprint check`, both self-tests (links 15/15, captures
19/19), the link check (715 links, none broken), clippy in all four forms, `cargo test` (1604
passed, 1 ignored), `cargo miri test` over the job's nine crates (922 passed, 6 ignored, 11 min 38
s), header generation and syntax checks, the generated headers `diff -r`-identical to the merge
base's, `cargo audit`, `cargo deny`, `tools/check-dco.sh` (11 of 11 signed off), `shellcheck` and
`actionlint` (the four `SC2094` notes `main` has).

**Mutations (2026-12-05).** All nine of the spec, plus a variant, applied one at a time to
`6acecfd`, each on a stub-free 60 s boot with its own capture, reverted by snapshot and restore, and
the tree verified clean after each; a clean boot after the last shows the five `vnet` lines and
`netdump: ok tx=1 rx=1`, and the 54 host tests pass.

| #  | Mutation                                   | Predicted (spec §3)                      | Observed                                                                                                                             |
| -- | ------------------------------------------ | ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| 1  | RX buffers not chained before `DRIVER_OK`  | `rx ok` absent; reply still captured     | no `rx ok`; `netdump: ok tx=1 rx=1`; `virtio ok … rxq=8` unchanged — `rxq=` is the queue's size, not buffers posted                  |
| 2  | an RX buffer not re-posted                 | nothing moves                            | **nothing moves**: one frame arrives and seven buffers remain; 54 tests pass                                                         |
| 3  | the line not re-armed                      | the second completion's line absent      | **nothing moves** (contradicts): both completions arrive in the first interrupt, so no boot proves the re-arm (debt 1)               |
| 4  | `MAC` not requested, at the call site      | `features=0x100000000`, `mac=` unchanged | **moved differently** (contradicts): `virtio FAIL step=features why=no-mac accepted=0x100000000`, capture empty                      |
| 4b | as 4, with the refusal bypassed too        | (the spec's 4)                           | `virtio ok features=0x100000000 … mac=52:54:00:12:34:56`; the card works — QEMU's MAC field reads right without `MAC`                |
| 5  | the boot frame's Ethernet source zeroed    | `netdump: FAIL`; reply absent            | **moved, reply present** (contradicts): `netdump: FAIL tx: no boot frame`; slirp replies to `00:…:00`; `rx ok` still prints (debt 2) |
| 6  | the 12-byte header not written (call site) | `netdump: FAIL`                          | `netdump: FAIL tx:`; a junk 802.3 frame, no `rx ok`; `tx ok len=42` prints and 54 tests pass (debt 3)                                |
| 7  | `decode_rx` does not strip the header      | `len` 12 longer, wrong `type`            | `rx ok len=76 type=0x5254 n=1`; 5 host tests fail                                                                                    |
| 8  | kernel: `GET_FRAMEBUFFER` open to virtio   | `getinfo.deny FAIL`                      | `[diag vnet] getinfo.deny FAIL case=0 rc=0`; TTY's battery unchanged                                                                 |
| 9  | the `rx ok` cap removed                    | host test fails; boot unchanged          | 2 host tests fail; boot unchanged (one frame)                                                                                        |

Three predictions were wrong, and the spec's §7 says so. *3:* QEMU hands the request to slirp, slirp
answers at once, and the reply is in `receiveq1` before the guest takes the interrupt — one
`on_interrupt` walks both queues, and with the re-arm gone no second interrupt is needed. A probe
proves as many events as it causes, and this one causes one. *4:* the prediction ignored
`vnet_features`' refusal; 4b confirms its sub-claim, that QEMU's configuration space holds the MAC
whether or not `MAC` is negotiated. *5:* slirp answers whatever source the request carries, and the
driver reports the answer because the device delivered it — no control queue, so nothing filters
(read from its behaviour, not checked in QEMU's source) — and `decode_rx` does not read the
destination. Only the capture check catches it. Beside the table: a tick byte sometimes lands before
a `[diag vnet]` line (`v[diag vnet] virtio ok …`), which the substring checks do not mind.

**The milestone boot, by hand (N11) — pending, the user's (Task 7).** A `MINIXRS_DISPLAY=window`
disk boot typed at in the window, to be recorded here, dated, with the console on the framebuffer,
the typed line read back from `read(0)` (`kbd ok`), `vcon`'s and `vnet`'s round trips and the
capture's `netdump: ok`. It has not been run and nothing here claims it; the slice's box is checked
with it owed, as 6.8's was with its own hand check (K14).

**Rulings made during the run** — the spec's §5 has ten; these are the ledger's, each with what it
costs if it was wrong.

- *The device was measured with no driver at Task 0, not with N13's stub driver; questions 3, 4 and
  6 were answered on the real driver's first boot* (the plan). If wrong: a QEMU behaviour
  contradicting N3 or N5 surfaces at Task 2 and costs a rewrite of `bringup.rs` or `frames.rs`.
  Question 6 did contradict the spec, and cost one netdev option, not a rewrite.
- *A card without `MAC` is refused on the word `negotiate` accepted, so it briefly has
  `FEATURES_OK`; the two queues are sized independently; the transmit buffer is 1526 bytes and only
  its first 54 are posted; `decode_rx` ignores the header's `flags` and `num_buffers`* (Task 1). If
  wrong: a reorder in bring-up; a one-line equality check; posting the whole buffer sends 1514 bytes
  — visible in the capture; a device that sets `num_buffers ≠ 1` without `MRG_RXBUF` goes unnoticed.
- *The checker allows a boot frame padded to 60 bytes and no more; `rx=` counts every frame to the
  MAC, while the pass needs the reply after the request; the reply's `htype`/`ptype`/`hlen`/`plen`
  and the gateway's MAC are not checked; a missing capture is `FAIL` exit 1, only a bad command line
  exit 2* (Task 3). If wrong: a capture that records the frame longer fails a good boot, one line;
  `rx=` differs from the driver's `n=`, cosmetic; a malformed reply passes the host check; nothing.
- *The receive buffer map lives in `frames.rs`; the line is re-armed after both walks, receive then
  transmit; the deny probe runs whatever bring-up did, and the boot frame after it; a posting
  failure is `tx FAIL` and leaves the device working; a sixth required line, `[as] vnet nr=14`, and
  not `[devmap]` / `[dma] vnet`; a symlink at the capture path is refused; `qemu-run.sh` committed
  before the driver* (Task 2). If wrong: a reorder in `on_interrupt`; two deterministic lines to add
  (debt 10); nothing for the rest.
- *`ipv6=off` on the netdev* (Task 2, the coordinator's; spec §7). If wrong: drop the option; the
  Router Advertisement returns, nothing required moves, and the report cap loses its only boot-time
  exercise, which the host tests still hold.
- *The guard is `-M none -netdev help`; the capture check is a step of its own; the checker's
  self-test shares the link checker's step; `fmt` is counted as four blocking checks; the captures
  are relative, beside the logs* (Task 4). If wrong: under `bash -e` a link self-test failure hides
  the capture self-test, so split the step; the rest is cosmetic.
- *The merge base was built in a worktree, against `build-and-boot.md`'s advice, with the sysroot
  and Limine copied in* (Task 5). Its boots passing all 213 of their markers with `hello` at its
  musl size is the evidence the build was whole. If wrong: the base figures are from a different
  build than `main`'s, and the reading is retaken in the main checkout.
- *Mutations were reverted by snapshot and restore, overriding the plan's `git checkout`; a variant,
  4b, was added* (Task 6). If wrong: nothing; the rule is `testing-and-markers.md`'s.
- *`ipxe-qemu` stays, unproved, with its comments corrected* (Task 8, the coordinator's). If wrong:
  every CI run installs a package it does not need (debt 6; pre-Phase-7 chunk 5's PR takes it out).
- *The trackers and docs were written with the milestone boot pending; the book's Phase 6 / Phase 7
  status lines were left for 6.10 (N12, 6.8's debt 24), but every other book statement 6.9 made
  false was corrected — introduction, roadmap, architecture, IPC, MINIX 3 mapping, build, boot;
  `.gitignore` gained the screen check's `fb-*.ppm`, `.verdict` and `.rc` as well as `net-*.pcap`*
  (Task 8). If wrong: the box is checked before the hand check, as 6.8's was; a reader of the
  introduction meets current drivers beside a stale phase status; two ignore lines to drop.

**Debt carried from 6.9.**

1. **No boot proves the re-arm** (mutation 3; owner: the first slice that receives more than one
   frame in a boot — the one that allocates a network band — or whoever gives `driver-rt` a device
   model that can complete a buffer after the walk). The boot causes one interrupt and both
   completions ride it, so with the re-arm deleted nothing moved. The order is held by reading
   against `driver-rt`'s crate documentation, as 6.8's mutation 12 was.
2. **`rx ok` does not say the frame was for this card** (mutation 5; owner: the slice that allocates
   a network band — a stack must filter, or negotiate `CTRL_RX` and set the filter). The device
   delivers every frame and `decode_rx` reads no destination, so a reply to any address prints the
   line. That the device is promiscuous is read from its behaviour, not checked in QEMU's source.
   Only the capture check pins the source.
3. **The transmit header's write at the call site has no host test** (mutation 6; owner: whoever
   next edits `send_boot_frame`, or the band slice when it replaces it). The tests hold `boot_frame`
   and not the write in `main.rs`; with the header left out `tx ok len=42` still printed and 54
   tests passed. The capture check catches it, in CI.
4. **Queue depth** — 6.2's debt 3, carried by ruling (N3) and re-pointed above to the first slice
   that allocates a network band.
5. **Eight buffers, serviced once a round** — 6.8's debt 6, re-pointed above likewise. Eight receive
   buffers drop frames whenever more than eight arrive between two walks; one frame each way never
   does.
6. **`ipxe-qemu` is kept with no known reason** (owner: a CI run made without it on purpose — the
   user's to schedule; until then, whoever next edits `ci.yml`'s install step). Its two attributions
   — the virtio-blk-PCI ESP drive (gone at 6.4) and the default `virtio-net-pci` (gone at 6.9) — no
   longer hold. Whether the runner's QEMU wants `efi-virtio.rom` for anything else is unmeasured.
   **Scheduled by pre-Phase-7 chunk 5** (2026-12-20): that chunk's PR takes the package out of the
   install step, so its own CI run is the run made without it. If a boot there dies with QEMU naming
   `efi-virtio.rom`, the package goes back with the reason written beside it. **Paid** (2026-12-20,
   run 50653810681, on `55e6dd7`: apt lists `ipxe-qemu` only among the recommended packages it was
   told to skip, all three boots end at their timeouts, both full boots pass their 271 marker checks
   and the reboot its 7, both screen verdicts and both captures pass, and no log names
   `efi-virtio.rom`. The disk boot's last marker is at 24.00 % of its log and the ramdisk boot's at
   14.49 %, inside the four runs read before it). The package is not needed and stays out.
7. **CI's runner is unmeasured for all of it** (owner: this branch's first CI run). Its QEMU's slirp
   (the guard), `filter-dump`'s capture and link type, `QueueNumMax` and the offered features, the
   reply's length and timing, whether `ipv6=off` silences slirp there, the firmware's treatment of
   the card, and the boot budget with the card on. **Read by pre-Phase-7 chunk 5** (2026-12-20): the
   guard passes, the capture has the same format and link type, the reply is 64 bytes some 15 to 22
   µs after the request, slirp sends nothing over IPv6, and the budget is debt 13 of 6.4. **One
   answer differs from the dev machine's: the runner's firmware uses the card**, sending two IPv6
   frames from its MAC before the kernel starts ([Boot budget](#boot-budget)). **Left open:
   `QueueNumMax` and the raw feature offer**, which no driver prints; owner none unless a
   negotiated-features marker moves.
8. **Neither queue walk has an iteration cap** (N6; owner: with 6.8's debt 13 — whoever hardens a
   driver against a hostile device). A device that completes receive buffers as fast as they are
   re-posted keeps `vnet` out of `receive`. Nothing waits on `vnet`, so the cost is the driver
   alone; the remedy is 6.8's, a cap and a self-notify.
9. **The two hand-written boot frames are not cross-checked** (owner: whoever next changes the boot
   frame). `frames.rs`'s test checks `boot_frame` against `BOOT_TX_QEMU_MAC`, and `check-netdump.py`
   checks the capture against `BOOT_FRAME_QEMU_MAC`; no test holds the two equal, so changing one
   fails nothing on the other's side.
10. ~~**`[devmap] vnet` and `[dma] vnet` are printed and not required** (Task 2's ruling; owner: the
    next marker-file pass). `vblk`'s, `vcon`'s and `vinput`'s are required; a wrong page or INTID
    for `vnet` would surface only as a failed bring-up or a silent card.~~ **Paid by pre-Phase-7
    chunk 4** (2026-12-19), for what 6.10 left of it: `[dma] vnet va=0xc0000000 pages=16` is in the
    common expected file, and a kernel that suppressed the line for `vnet` was reported `MISSING`.
    (`[devmap] vnet` has been forbidden, not required, since 6.10 moved the card to devio.) **Not
    paid:** the INTID. The `[dma]` line carries `va=` and `pages=` only, and since 6.10 no line
    prints a devio driver's INTID, so a wrong one for `vnet` still shows only as `rx ok` going
    missing.

### Slice 6.10: `virtio-gpu` — closes Phase 6

**Goal:** a `virtio-gpu-device` driver that scans out a surface TTY draws into with its existing
renderer, unchanged; the full boots switch from `ramfb` to the GPU, and 6.7's screen check, run on
them with `ramfb` gone, is the proof. Not in the milestone bar, which 6.9 met; built as the next
slice before Phase 7 by the user's ruling (2026-12-05, 6.9's N12). **Phase 6 closes here.**

**Design:**
[`2026-12-06-virtio-gpu-design.md`](../superpowers/specs/2026-12-06-virtio-gpu-design.md), decisions
`G1…G16`; what the built slice does differently from the approved text is its §7. **Plan:**
[`2026-12-06-virtio-gpu.md`](../superpowers/plans/2026-12-06-virtio-gpu.md), whose ledger records
every measurement and ruling made during the run. **Status: done** (checked in the Status list
above); the window boot by hand (the plan's Task 7) passed, below.

**What it built.** 6.2's finding that all four transport pages were taken was answered by sharing
one: the GPU is on bus 25, in the network card's page, and **H2 is amended** (rewritten above) — a
page holding two present devices is mapped to nobody, and both drivers reach their registers through
a new kernel call, `SYS_DEVIO` (`KERNEL_CALL + 18`, `NR_KERN_CALLS` 19), bounded by the caller's
0x200-byte slot and gated to the virtio driver rows (G2, G3). `driver-rt` grew `DevioTransport`
beside `MmioTransport` and an `AnyTransport` that `adopt` chooses from `GET_VIRTIO_MMIO`'s new
`access` field; `vnet` moved onto devio with nothing changed above `adopt` but a type name, and
6.9's proofs were its re-proof (G4). The GPU took **boot slot 15**, moving the stubs to 16–19 and
the fork pool to 20 (G1, H1 above). With no firmware framebuffer accepted and a GPU assigned, the
kernel allocates the **GPU surface** — 469 contiguous frames at `ramfb`'s measured mode — and maps
it into TTY **normal**, not device (G5, H9 above); `GET_FRAMEBUFFER` grew a `source` byte and a new
selector, `GET_SCANOUT` (68), tells `vgpu` the surface's physical address. `vgpu` brings the device
up on `VERSION_1` alone and one control queue, scans resource 1 out, and on each `NOTIFY` TTY sends
after a write that changed the grid posts a transfer-and-flush pair, coalesced to one in flight and
one owed (G6–G9). It does not publish to DS. `qemu-run.sh` attaches the GPU on every boot and
`ramfb` only for a hand-run `MINIXRS_FB=ramfb` (G12). The book's Phase 6 and Phase 7 status lines
are corrected (G16; 6.8's debt 24, in part).

**Measured** (QEMU 11.0.3, Homebrew edk2; the ledger has each figure's task): bus 25 is slot 25,
`pa=0xa003200`, `DeviceID` 16; edk2 does not drive the GPU, so Limine reports no framebuffer; before
the first `SET_SCANOUT` a `screendump` succeeds as an 800×600 "display output is not active"
placeholder, which `fbcheck` refuses; `GET_DISPLAY_INFO` reports scanout 0 enabled at 800×600; the
device offers `0x10130000002` and `QueueNumMax` is 1024 on both queues; the musl fork reads none of
`NR_KERN_CALLS`, `NR_BOOT_PROCS`, `KERNEL_CALL` or any `SYS_*` value (H12 above). With two displays
attached, QMP `screendump` dumps the first graphic console on the command line — why the two are
never attached together. Stubs-on fed, typed boots with `ramfb` absent passed **241** marker checks
on each full boot, `netdump: ok tx=1 rx=1` on each, and the screen check with `typed=yes` and
`scrolled=yes` on each — the slice's proof, on the GPU; the reboot 7 of 7; `diff-backends.sh` PASS.

**Mutations** (spec §3, all eight observed): a `devio_check` with no upper bound gives `deny FAIL`;
`R8G8B8X8` moves `fmt=` and not the screen check (grey is symmetric); a `DEVICE_RW` surface panics
`map_page_in` at boot; a shared page mapped as MMIO drops `access=devio`, prints the forbidden
`[devmap] vnet` and `deny FAIL`. TTY never notifying fails the screen check at its typed look. Three
moved nothing a boot can see — listed below as blind spots. All other gates of `ci.md` pass at the
branch head; the headers differ from the merge base by exactly the five additive names.

**The window boot, by hand (Task 7) — 2026-12-07, at `ced625e`, by the user.** A
`MINIXRS_DISPLAY=window` disk boot, fed: the console on the GPU in the window, zoomed to fit and
sharp, already scrolled, and current with the serial log (both end at `stdin ok n=15`, where init
waits for the typed probe); `flush ok n=1`, `deny ok n=2`. The one key that reached the guest was a
lone Shift (`key ok code=42`, `[diag tty] kbd ok n=4`; most likely the host's screenshot shortcut),
so nothing was echoed, and the typed line, `vcon`'s round trip and the capture were not exercised by
hand — the recorded fed, typed boots above prove those. Passed by the user on what it showed.

**Amendments to phase text.** H1 gains the fifth slot; H2's operative paragraph is rewritten (devio,
not refusal); H9 gains the second source and its normal mapping; H11 its second transport; H12 the
kernel call; 6.2's finding is answered where it is stated. Each is rewritten where it stands, not
bannered. 6.2's debt 10 restates the kernel-call mask.

**Debts this slice paid, or moved.**

- **6.8's debt 24, in part.** The introduction's and the roadmap's phase status lines say Phase 6 is
  complete and Phase 7 next; `reference/syscalls.md` no longer marks `SYS_COPY`, `SYS_SAFECOPY` and
  `SYS_SETGRANT` as stubs, nor grants as planned; and the drivers chapter's sentence on who holds
  `SYS_SAFECOPY` is corrected. The rest of the debt's list stands.
- **6.9's debt 10, changed shape.** `[devmap] vnet` is no longer printed on the default machine and
  is forbidden; `[dma] vnet` was still printed and not required. (Phase 7 prep's chunk 4 has since
  required it; see the debt list below.)
- **6.7's debt 2 grew.** The carve was never executed by a boot; since 6.10 no CI boot reaches the
  firmware framebuffer path at all (below).

## Open debts at Phase 6's close

Every debt the phase's slices left open, in one place, so Phase 7 starts from a single list (6.10's
G16). Each is named by the slice and number it was recorded under, where its full text and history
are; this list restates only the gist and the owner. A debt marked paid where it is listed is not
here. Items that name "this branch's first CI run" were owed to the merged run of each slice's own
branch; the tracker records no reading of any of them, so they are listed as still owed.

6.10's mutation-observed blind spots (its Task 6) are in, and lead the list:

- **6.10 — the coalescing debt is invisible to a boot.** A notify dropped during a flush moves no
  marker and not the screen check (a stale screen is a valid earlier stretch of the log); only
  `flush.rs`'s host tests hold it.
- **6.10 — a skipped `SET_SCANOUT` is caught only by the screen check.** `scanout ok` and `flush ok`
  still print, because QEMU answers `RESOURCE_FLUSH` on an unscanned resource with OK.
- **6.10 — the `dsb st` before a devio write is held by reading only**; TCG does not reorder. Owed
  to Phase 8's hardware bring-up. (The HHDM cacheable-alias debt it was paired with is paid:
  pre-Phase-7 chunk 11.)

**Phase 7 — userland.**

- ~~**6.1** — `[idle] wake ok` is proved only under `idle-probe`; once the default boot idles (at
  the latest Phase 7's shell), make it required and delete the feature. With it **6.5 debt 2 / 6.6
  debt 9**: neither proof child runs under `idle-probe`.~~ **Paid by pre-Phase-7 chunk 6**
  (2026-12-20): the demo stubs are off by default and the proofs' rotation ends, so the default boot
  idles; `[idle] wake ok` is required of both full boots, `idle-probe` is deleted, and both proof
  children run in the boot that idles. The line proves the idle path, not that the boot comes to
  rest
  ([the chunk's record](phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles)).
- ~~**6.4 debt 2** — the no-device state has no standing boot. Owner: Phase 7, with H7's ramdisk
  question.~~ **Closed by ruling in pre-Phase-7 chunk 9** (the user's, 2026-12-25), not paid: the
  ramdisk root is retired, the no-device state is now a failure MFS names (`bdev.root FAIL
  vblk=absent`) and it gets **no standing boot**. It is held by `root::select`'s host tests and by
  one hand-run `MINIXRS_ROOT=nodisk` boot, quoted in
  [the chunk's record](phase-7-prep.md#chunk-9-the-ramdisk-ruling-h7-and-the-firmware-framebuffer-boot).
  The same chunk left `vblk`'s refusal of a disk with no root partition without a standing boot too
  (it was CI's third boot until then); that is recorded there as a loss, hand-run under
  `MINIXRS_ROOT=rootless`.
- **6.5 debt 5** — no line discipline (canonical mode). Owner: Phase 7. (The echo half was paid by
  6.8; serial echo is in 6.8 debt 1.)
- **6.8 debt 2** — nothing reads the console after the proof; echo stops at 256 unread bytes. Owner:
  Phase 7's shell. **Paid in part by pre-Phase-7 chunk 6** (2026-12-20): `init` reads and discards
  the console once the battery has exited, so the echo no longer stops — on a boot whose battery
  finishes, which takes the feeder and the dumper. On any other boot the debt is as written, and
  nothing yet *uses* what is typed.
- **6.8 debt 3** — a US layout, the main block only, no auto-repeat. Owner: Phase 7, with the line
  discipline.
- **6.8 debt 5** — `vinput` says nothing when its ring drops a record. Owner: Phase 7's shell, or
  whoever first sees a stuck modifier.
- ~~**6.8 debt 7** — the typed look is tied to init's prologue order and needs the stubs on. Owner:
  whoever next edits init's write battery or the stubs; Phase 7's prompt can replace the gate.~~
  **Paid by pre-Phase-7 chunk 6** (2026-12-20): the dumper types once the battery's `kbd wait` and
  `stdin ok` are both in the log, a point the guest cannot leave until the keys arrive; it passes
  beside the default, stub-free boot.
- **6.8 debt 23** — a keyboard byte dropped first suppresses `[diag tty] rx overflow`. Owner: Phase
  7's shell, or the next slice to edit TTY's input path.

**Phase 8 — x86_64, the PCI transport, the trust model, real hardware.**

- **6.2 debt 10** — no IOMMU: a virtio driver is in the TCB for memory integrity (and since 6.10
  `vgpu` is handed a physical address outright). Owner: Phase 8, or a platform with an IOMMU.
- **6.3 debt 6** — `vblk` is a DS name any server could publish. Owner: Phase 8, with the DS trust
  model.
- **6.4 debt 11** — every server can rewrite the boot disk. Owner: Phase 8, with the trust model.
- ~~**6.10: the kernel touches device registers through the cacheable HHDM alias** — `SYS_DEVIO`'s
  accesses, like the PL011's and the GIC's before them. Harmless under QEMU; a hardware port must
  give the kernel Device mappings for all three. Owner: Phase 8, or the first non-QEMU target.~~
  **Paid by pre-Phase-7 chunk 11:** Limine's base revision 6 maps no device, so the kernel maps all
  three itself, as Device memory (`kmmio.rs`).
- **6.7 debt 4** — a firmware framebuffer's range is not checked against the memory map's non-usable
  kinds. Owner: whoever ports to real hardware, or the x86_64 port.
- **6.3 debt 2 / 6.5 debt 15** — the interrupt orderings (acknowledge before the walk or the drain,
  the fence before `QueueNotify`) cannot fail under TCG and are held by reading. Owner: the first
  run under a non-TCG accelerator or on hardware, or a multi-queue device.
- **6.8 debt 1** — three serial-primary arrangements (serial echo, `EIO` by the serial line alone,
  the keyboard proof behind the serial probe). Owner: the slice that makes the framebuffer primary,
  after Phase 8 (K17).

**The slice that lets a driver exit or restart** (a device-reset path).

- **6.2 debt 1** — a virtio driver cannot exit or exec; `do_fork` of an assigned driver; and **6.1's
  `Priv::irqs`**, never cleared on exit or exec.
- **6.10: the GPU surface is mapped normal into TTY**, so a teardown of TTY would free its frames
  while the GPU scans them out; nothing guards it as the DMA runs are guarded. Pay with 6.2 debt 1.
- **6.8 debt 18** — `vinput` is named by boot endpoint and has one consumer (and since 6.10 `vgpu`
  is notified by boot endpoint and published nowhere), right only while no driver can restart.
- **6.6 debt 6** — a device that never completes a transmit hangs `vcon` with VFS behind it. Owner:
  whoever gives a user-space driver an alarm.

**The first slice that allocates a network band.**

- **6.2 debt 3 (6.9 debt 4)** — queue depth is fixed at 8.
- **6.8 debt 6 (6.9 debt 5)** — eight buffers, serviced once a round; or whoever makes an
  interrupt's `NOTIFY` preempt.
- **6.9 debt 1** — no boot proves `vnet`'s re-arm.
- **6.9 debt 2** — `rx ok` does not say the frame was for this card.
- **6.9 debt 3** — the transmit header's write at the call site has no host test (or whoever next
  edits `send_boot_frame`).

**Whoever hardens a driver against a hostile device or peer.**

- **6.5 debt 9** — two servers that both answer unknown messages can answer each other for ever
  (narrowed for TTY↔`vinput` by 6.8). Owner: the first slice that sees a stray `ENOSYS` exchange.
- **6.6 debt 11** — zero-length used elements for ever spin `vcon`'s receive walk.
- **6.8 debt 13** — TTY's refusal to answer `vinput` has no boot behind it; neither TTY's pull nor
  `vinput`'s walk has a cap. **6.9 debt 8** — nor do `vnet`'s two walks.
- **6.8 debt 21** — two orderings have no mutation that moves anything.

**CI's runner, unmeasured** (owner: as written, each branch's first CI run; see above).

Pre-Phase-7 chunk 5 read four merged runs (2026-12-20; the figures are under
[Boot budget](#boot-budget)). Paid there: 6.4 debts 7 and 13, 6.5 debt 4, 6.7 debts 10 and 11, the
runner's Miri time of 6.8 debt 17, and 6.10's question — the runner's firmware leaves the GPU alone
and `screendump` reads its scanout. What is left is in two parts. **What a log cannot show:**

- **6.5 debt 18** — whether the serial probe's two chunks land in two drains. Nothing is printed at
  the first. Owner: whoever gives TTY a line at a drain that leaves a read short.
- **6.6 debt 2, what is left of it** — `SETTLE` and `GAP` held in all eight boots read, by inference
  from the IPC counter; no line says so, and a boot where they do not hold still passes. Owner: as
  written, a VFS-side park marker on `vcon`.
- **6.6 debt 7, the remainder** — what the runner's firmware writes to the port and what Linux
  leaves in a FIFO; the artifact has no `target/hvc0.out`. Owner: none unless a fed boot loses `hvc0
  ok` on CI.
- **6.8 debt 16 and 6.9 debt 7, `QueueNumMax` and the raw feature offer** — no driver prints either.
  Owner: none; every queue is clamped to 8.
- **6.8 debt 17, the remainder** — `virtio-input`'s 28 Miri leaks, owned by whoever adds it to the
  `miri` list.
- **6.4 debt 7, one clause** — whether the nested cargo sees the pre-built `mkimage` as fresh: it
  runs with `-q`. Owner: none; the cost is about a second.

**6.9 debt 6 is paid too**, by a fifth run: chunk 5's own PR took `ipxe-qemu` out of the install
step and its `qemu-smoke` (run 50653810681) passed without it.

**What a log can show, and none of the five does:**

- **A run with no musl sysroot cached** — all four runs read restored it; the job took 44 of its 90
  minutes. Owner: whoever next sees the job near its limit, or the first run after a musl bump,
  whose job log answers it.

**Marker files and the screen check.**

- ~~**6.4 debt 6** — several `FAIL` lines are not forbidden. Owner: the next marker-file pass.~~
  **Paid by pre-Phase-7 chunk 4** (2026-12-19): 29 families derived from source by
  `tools/derive-fail-markers.sh` and forbidden, each with its speaker's prefix.
- ~~**6.9 debt 10** — `[dma] vnet` is printed and not required. Owner: the next marker-file pass.~~
  **Paid by pre-Phase-7 chunk 4** (2026-12-19): required of every full boot.
- **6.9 debt 10, what is left** — no line prints a devio driver's INTID (`vnet`'s, `vgpu`'s), so a
  wrong one shows only as a silent device. Owner: none named.
- **6.8 debt 11** — two markers pin QEMU's behaviour (the keyboard's name, `key ok code=42`). Owner:
  the first QEMU upgrade that moves one.
- **6.6 debt 15 / 6.8 debt 19** — no marker polices `vcon < vfs` or `vinput < vfs`. Owner: none
  unless the probes move.
- **6.7 debt 7** — what the screen check does not see (paid for the typed row by 6.8). **Paid in
  part by pre-Phase-7 chunk 4** (2026-12-19): letters lost from a row now fail; the next bullet has
  what is left.
- ~~**6.8 debt 12** — the typed row is placed in the log by order alone. **6.7 debt 12 / 6.8 debt
  20** — tick bytes inside console lines break `grep -F` markers and can split the feeder's gate.
  Owner of all three: whoever takes the per-tick byte off the serial line.~~ **Paid by pre-Phase-7
  chunk 4** (2026-12-19), which put the byte behind the kernel's `tick-trace` feature (off by
  default) and removed `fbcheck`'s allowance for it: all three in full as recorded.
- **6.7 debt 7, what is left** — the screen check still does not see the end of the last non-blank
  row, the head of a scrolled screen's top row (nor that a full screen with a byte before the
  console's first line reads as scrolled), or a frozen screen, and still falsely refuses console
  text holding `[word]`, a tab, an unprintable byte or a bare `\r`. Owner: none named since chunk 4
  — both of the debt's named owners have been and gone.
- **What is left beside 6.7 debt 12 / 6.8 debt 20** — a kernel trace line can still begin inside a
  console line, so a console-line marker and the feeder's `grep -F` gate can still be split by one;
  neither script was made tolerant, and no such split has been observed. Owner: none named; the
  existing console-line markers were left short for this reason.
- **6.7 debt 1** — a red/blue swap is invisible on the grey console (since 6.10 `vgpu`'s `fmt=`
  names the format it gave the device, which is the GPU half). Owner: whoever adds colour.
- **6.7 debt 8** — CI's `finish_screen` decides by `kill -0` on a pid. **6.7 debt 9** — a second
  concurrent boot steals the default QMP socket. Owner: whoever next edits that step / with 6.6
  debt 7.
- **6.8 debt 10** — the screen check drives the boot it observes. Owner: whoever next splits
  `fbcheck` or the dumper.
- **6.8 debt 9** — the window boot is proved by hand, once per slice that changes it (owner: none):
  6.8's on 2026-11-29 and 6.10's own on 2026-12-07 (the plan's Task 7, recorded in the slice above).
  No standing boot repeats either.

**The firmware framebuffer path.**

- ~~**6.10: no CI boot covers the firmware framebuffer path.** Since `ramfb` is attached only by
  `MINIXRS_FB=ramfb`, 6.7's device mapping, `[fb] ok`, F5's carve call and TTY drawing with no
  notify are reached by no checked boot (the spec's G12 row). Owner: a fourth CI boot, or whoever
  next touches that path.~~ **Paid by pre-Phase-7 chunk 9** (2026-12-25): CI's third boot is
  `MINIXRS_FB=ramfb`, fed, typed, screen-checked and capture-checked, against a marker pair of its
  own (`tests/qemu-boot.ramfb.*`). The device mapping, `[fb] ok … usable=0`, the call to the carve
  and TTY drawing with no GPU to notify run on every PR. The three debts this item was listed "with"
  are **not** paid by that boot and follow as their own lines.
- **6.7 debt 2** — the carve has never *removed* a page in any boot. QEMU reports the framebuffer as
  a memory-map kind of its own, so the `ramfb` boot calls the carve and prints `usable=0`. Owner, as
  written: whoever first boots on a machine whose memory map reports the framebuffer as usable RAM.
- **6.7 debt 13** — the `MAX_REGIONS` panic message is wrong when the carve caused the split.
  Unreachable while the carve removes nothing. Owner: with 6.7 debt 2.
- **6.7 debt 5** — the last mapped page of a firmware framebuffer holds 0x400 bytes that are not the
  framebuffer's. Unchanged by the `ramfb` boot, which maps that page on every PR. Owner: none unless
  the slack is ever found to matter.
- **The refused-firmware-framebuffer-beside-a-GPU path** (`[fb] FAIL` then `[fb] gpu`, 6.10's spec
  §7) is reached by no boot. Owner: none named.
- **6.7 debt 6** — a fault in a framebuffer store is silent and stalls the boot. Owner: whoever
  gives VM or RS a way to report a boot driver's death.

**6.10's own.**

- ~~**`user_stub.S` hard-codes the stubs' endpoints**, and nothing ties them to `com.rs`; a future
  boot slot that forgets them fails only at boot. Owner: the next slice that adds a boot slot or
  touches the stubs.~~ **Paid by pre-Phase-7 chunk 4** (2026-12-19): `kernel/build.rs` computes the
  five endpoints from `com.rs` and passes them as `-D` defines, the `.equ` literals are gone, and a
  missing define stops the build at an `#error`. The call numbers in the file stay literal (D8).
- **DS's margin is three keys**: `CAP` 16, 13 in use (12 publishers and DS's own), with `vgpu`
  deliberately out of it. Owner: the next slice that adds a publisher, which grows `CAP` or rules
  again.
- **No boot proves a mapped driver is refused `SYS_DEVIO`** (G10): one `EPERM` is held by a host
  test of `devio_check`, not a boot line. Owner: whoever adds one battery line to `vblk`.

**Proofs held by reading, a hand-run boot, or a host test only.**

- **6.2 debt 9** — a wrong register page and a missing `VERSION_1` are caught only indirectly
  (recorded by 6.4, not paid; no owner since).
- **6.3 debt 3** — `fs.trunc ok n=0` cannot see a dropped truncate. Owner: the next slice that
  touches the battery's write probes (`userland/battery` since pre-Phase-7 chunk 6, which moved them
  unchanged).
- **6.4 debt 1** — the flush is evidenced by one line. Owner: the first device whose flush can fail.
- **6.4 debt 4** — the reboot is checked against 7 lines. Owner: a slice that makes the battery's
  write probes idempotent on a used image. Looked at by pre-Phase-7 chunk 6 (2026-12-20) and **not
  paid**: with no `unlink` the battery cannot restore the image, and probes that accept their own
  leftovers prove less. It waits on Phase 7's namespace writes.
- **6.4 debt 5** — two gaps in the GPT parser. Owner: a slice that mounts a second partition.
- **6.4 debt 9 / 6.8 debt 15** — the read-only gate and `vinput`'s kind check are held by hand-run
  boots. Owner: a slice that gives CI a boot with device or drive options, or `find_root` a seam.
- **6.4 debt 10** — what is left of 6.3 debt 7 (a root check accepting a bad label; MFS's revoke).
  Owner: a slice that builds a third image kind, or the next edit of MFS's `root_device`. **Not paid
  by pre-Phase-7 chunk 9, and wider since it** (2026-12-25): that chunk was the next edit of
  `root_device`. It kept the revoke and ran no mutation against it, and with the rootless boot out
  of CI the revoke, the driver's no-root `ENXIO` gate (`part::locate`, host-tested) and `root FAIL
  no root partition` are run by no checked boot at all — the part of 6.3 debt 7 that 6.4 had paid.
  Owner: a slice that gives CI a boot with a refusing disk, or `root_device` a host-testable seam.
- **6.5 debt 10** — the kernel's notification-is-never-a-reply rule is proved only by a probe in
  TTY's loop. **6.5 debt 17** — that probe depends on TTY and VFS sharing a priority band.
- **6.5 debt 11 / 6.6 debt 4** — TTY's consume-after-copy order is unproved. Owner: the slice that
  next touches TTY's `do_read`.
- **6.5 debt 12** — `do_pm_exit`'s free of a parked read. Owner: the slice that first kills a
  process blocked in VFS.
- **6.5 debt 13** — the wait-again (the battery's, in its rotation and at its end, since pre-Phase-7
  chunk 6) is guarded by a hand-measured budget.
- **6.5 debt 14** — `MF_REPLY_PEND`'s clears off the delivery path. Owner: the slice that first
  starts a server by fork and exec.
- **6.5 debt 16** — `rx FAIL storm` is host-tested only. **6.5 debt 7** — its threshold is a guess.
- **6.6 debt 5 / 6.8 debt 14** — the stopped-device path (`EIO`, the waiter's wake-up) has no boot
  and no mutation, in `vcon`, TTY or `vinput`.
- **6.8 debt 4** — a pull fault kills the keyboard for the boot.
- **6.6 debt 16** — the `hvc0` probe reports lost bytes as a hang. Owner: whoever gives the feeder
  or the child a timeout.

**Recorded so the next reader does not hunt; owner none unless it bites.**

- **6.3 debt 4** (a root-check hang has one signature), **6.3 debt 5** (one request in flight —
  owner: the first slice that needs throughput), **6.4 debt 3** (the firmware writes the boot disk),
  **6.5 debt 3** (`cons.beside ok` is ordered, not synchronised), **6.5 debt 6 / 6.6 debt 8** (one
  waiter, last asker wins — owner: the slice that gives TTY a second CDEV client), **6.5 debt 8**
  (the feeder has no stall detection), **6.6 debts 1 and 12** (bytes left in the `hvc0` FIFOs),
  **6.6 debt 3** (VFS's `grant_test` fix is an ordering fix), **6.6 debt 13** (PM discards its
  `VFS_PM_EXIT` result — owner: whoever next touches PM's exit path), **6.8 debt 8** (`statusq` is
  never configured), **6.9 debt 9** (the two hand-written boot frames are not cross-checked).

**Documentation.**

- ~~**No doc gate.** `cargo doc -D warnings` passes for the five library crates since pre-Phase-7
  chunk 1 and no CI job runs it. Owner: pre-Phase-7 chunk 3 (the release), or Phase 9.~~ **Paid by
  pre-Phase-7 chunk 3** (2026-12-19): a blocking step of the `clippy` job, for the five published
  crates. Rustdoc for the unpublished crates is still Phase 9's.

**Found by pre-Phase-7 chunk 1's two fresh reviews** (2026-12-12, of `efc8d22` and of `5a55b7d`, the
reviews 6.5's and 6.6's ledgers left owed). Neither found a blocker or a major defect. Each line
below is a reviewer's reading of the code, not a boot, and none is fixed.

- **A refused receive half leaves the caller queued** (`kernel/src/ipc/mod.rs`, the `ELOCKED` arm of
  `do_sendrec`). When the send half queues and the receive half is then refused as a deadlock, the
  caller returns `ELOCKED` while still `RTS_SENDING` on the destination's queue; the comment there
  says only that it is owed no reply. MINIX 3 behaves the same. Owner: with 6.5 debt 14.
- **The feeder's `SPLIT` and `GAP` are pinned by nothing.** The host test holds the probe's two
  spellings; a `SPLIT` of 0 or a `GAP` of 0 would restore a one-chunk probe with every marker
  passing, and a TTY whose first drain came more than `GAP` late would take both chunks at once.
  Owner: with 6.5 debts 4 and 18.
- **The feeder's pid-file claim has four gaps:** it is skipped when `target/` does not exist yet
  (the first boot of a clean tree); a feeder killed with `SIGKILL` leaves its `cat` reading the
  FIFO; a retired feeder's cleanup can remove the new feeder's claim; and the recycled-pid guard
  matches any command line that contains the script's name. Owner: with 6.6 debt 7.
- **Three comments say more than the code does:** `do_ipc`'s plain-`RECEIVE` clear cites `exec` as
  the case it exists for, and `exec` now clears the flag itself; "VFS's fourth blocking call" in
  `kernel/build.rs` and `tests/qemu-boot.expected` is its fourth DS lookup and its sixth blocking
  call; and `virtio-console`'s "nothing here will retry it" overlooks that a later input interrupt
  retries a waiter left recorded. Owner: whoever next edits each file.

---

## Boot budget

Each slice that adds device I/O measures before it raises anything, the way
[`ci.md`](../conventions/ci.md) prescribes: the last required marker's byte position as a fraction
of a fixed-timeout log, against the same number at the merge base. Two pressures are new in this
phase. H5 means **two boots** per CI run from 6.3 on, and the smoke job's wall clock is per boot.
And real completion interrupts under TCG are slower than the ramdisk's `memcpy`. If two full boots
do not fit, the answer to reach for first is a shorter marker set for the second backend, not a
larger timeout. *6.3's outcome:* they fit — the per-boot timeout did not move, and the disk boot's
last marker lands at about two thirds of the local log. *6.4's outcome:* three boots per run — the
disk boot, a short reboot of the image it wrote, the rootless-disk fallback boot — and the per-boot
timeout did move, 600 → 1200 s for the two full boots: with a flush after every write the disk
boot's last marker lands about 396 s into a local musl-flavour boot and the ramdisk boot's about 260
s in. A shorter marker set for the second backend was not the answer this time, because the slower
boot is the first backend's. The reboot is the short one, 180 s against its own seven-line set. *As
first written,* the raise was to 900 s, from two figures (82.7% and 59.3% of a 300 s log) that the
slice's review round found to be SDK-flavour boots; re-measured in the flavour CI builds, 900 s was
2.27x rather than the 3.63x it was chosen for, and the slice corrected it to 1200 s (3.03x) before
its first CI run. That run was the measurement of the runner's own factor (6.4's debt 13), and
nobody read it until pre-Phase-7 chunk 5 (below).

*6.8's outcome:* typing adds about seven seconds of wall clock **beside** the boot, not inside it,
and no timeout moved. During the slice the fed disk boot's last required marker read 55.41% of a 600
s log, then 66.08% an hour after a reading of 55.10% — and a control boot of the commit before,
taken in that same hour, read 65.99%, so the spread is the host's and not the slice's.

The reading against the merge base is **weaker than the one prescribed above**. The host was loaded
all through the slice's recorded boots and both fixed-timeout boots starved, so there is no
byte-position fraction of a fixed-timeout log to compare. What was taken instead is wall seconds to
`[diag vfs] pm-exit reset closed=1`, in boots that ran until that line, one boot at a time, the
merge base (`db91602`) in a worktree of its own:

| Backend | Branch (`f2d13ad`) | Merge base (`db91602`) |
| ------- | -----------------: | ---------------------: |
| disk    |     2716 s, 3029 s |                 2729 s |
| ramdisk |             1616 s |                 1768 s |

The branch's two disk boots are 313 s apart and the base's falls between them; the branch's ramdisk
boot is the faster of that pair. So the branch sits inside the spread of two boots of one tree, and
nothing shows the slice moving the budget — which is all this says. The prescribed reading, two 600
s boots on a quiet host, is owed (6.8's debt 22). No `ci.yml` timeout needed to move on this
evidence: the full boots keep 1200 s, the feeder's and the dumper's ceilings 1300 s, the typing is
fourteen keys at 500 ms, and the job's three boots are 1200 + 180 + 1200 = 2580 s under
`timeout-minutes: 90`.

*6.9's outcome:* the network card adds a driver, two queues and one frame each way, and the firmware
does nothing with it — and **the prescribed reading was taken**, which pays 6.8's debt 22. On a
quiet host (load average 1.3–2.6, final IPC counters 54–55 M in every boot), the last required
marker, `[diag vfs] pm-exit reset closed=1`, as a fraction of a fixed 600 s fed, typed, musl-flavour
log, branch and merge base back to back (the base, `80abd60`, built in a worktree of its own with
the sysroot and Limine copied in; `hello` 234 280 bytes in both):

| Backend | Branch (`ed01dfd`) | Merge base (`80abd60`) |
| ------- | -----------------: | ---------------------: |
| disk    |            57.54 % |                65.49 % |
| ramdisk |            36.38 % |                42.85 % |

The branch is not slower. Its lead of six to eight points is inside the ~12 % spread 6.8 recorded
between two boots of one tree, so it shows nothing either way; a plausible and unproved cause is the
hidden default `virtio-net-pci` the merge base still carries and the branch does not. No timeout
moved: the disk boot's last marker is about 345 s in, against CI's 1200 s. The runner's own figures
were 6.4's debt 13 and 6.9's debt 7, read below.

*6.10's outcome:* the GPU adds a driver whose every register access is a kernel call, a 1.9 MB copy
per coalesced flush, and `vnet`'s register accesses moved onto kernel calls too (G15). The
prescribed reading against the merge base follows.

Measured against merge base `42c5162` (its own worktree; four boots back to back on one host):

| Backend |  Branch | Merge base |
| ------- | ------: | ---------: |
| disk    | 55.23 % |    55.39 % |
| ramdisk | 43.00 % |    38.54 % |

The disk boot did not move, so G15's trigger is not met and no timeout changes (about 331 s against
CI's 1200 s). The ramdisk reads 4.5 points slower, inside the ~12 % spread — a second disk boot of
the branch read 65.46 %, ten points off its first. The whole-surface flush is the plausible cost if
it is real; CI's ramdisk timing is where it would show.

### The runner, read

*Pre-Phase-7 chunk 5, 2026-12-20.* Every figure above is a dev machine's. These are the runner's,
read from the job logs and `qemu-boot-log` artifacts of four merged runs. Nothing was re-run; the
scripts that did the reading are not in the tree.

| Run         | Tree               | What it is                           |
| ----------- | ------------------ | ------------------------------------ |
| 47779429663 | `e868b5d` (PR #80) | 6.10: the first with every device    |
| 47853284193 | `36eadf6` (`main`) | PR #80's merge                       |
| 50559852353 | `b1c30dc` (`main`) | pre-Phase-7 chunk 3's merge          |
| 50637008201 | `b695d0f` (PR #86) | chunk 4: the first with no tick byte |

**The machine.** `ubuntu-24.04-arm`, image `20261129.199.1` for the first two runs and
`20261213.212.1` for the last two. QEMU **8.2.2** (`1:8.2.2+ds-0ubuntu1.20`), three major versions
behind the dev machine's 11.0.3. Firmware `qemu-efi-aarch64` `2024.02-2ubuntu0.10`, which announces
itself in each log as `UEFI firmware (version 2024.02-2ubuntu0.10 …)`. `ipxe-qemu`
`1.21.1+git-20220113.fbbdc3926-0ubuntu2`. `hello` is 234 632 bytes in the first two runs' `SYS_EXEC`
lines and 236 752 in the last two (chunk 2's toolchain refresh lies between): the musl flavour in
all four.

**The budget (6.4 debt 13).** The last required marker, by the prescribed reading — its byte
position as a fraction of the log, times the boot's timeout. It is `[diag vfs] pm-exit reset
closed=1` in both full boots and `minix.rs init: persist gen=1` in the reboot:

| Run       |            Disk |         Ramdisk |         Reboot |
| --------- | --------------: | --------------: | -------------: |
| `e868b5d` | 24.44 % (293 s) | 14.50 % (174 s) | 12.11 % (22 s) |
| `36eadf6` | 24.11 % (289 s) | 14.52 % (174 s) | 12.26 % (22 s) |
| `b1c30dc` | 23.85 % (286 s) | 14.47 % (174 s) | 12.07 % (22 s) |
| `b695d0f` | 24.03 % (288 s) | 14.49 % (174 s) | 12.02 % (22 s) |

The fraction reads about ten seconds early, because the firmware's first seconds write few bytes. A
second reading goes by the clock: `screendump.sh` reports `fs.hole ok` 86 to 88 s into the disk boot
and 57 to 58 s into the ramdisk one, and the kernel's IPC counter advances 70 000 to 75 000 a second
there (4.1 M between `stdin ok` at 31 s and `fs.hole ok` at 88 s). Counted forward from `fs.hole ok`
at that rate, the last marker is at about **300 s** in the disk boot and about **184 s** in the
ramdisk one. On the later figures the budgets are **4.0x** for the disk boot, **6.5x** for the
ramdisk boot. The reboot's 22 s is the fraction's figure and reads early too, by an amount its own
log cannot give: the reboot is not screen-checked, so nothing puts a clock beside it. Its counter is
about 1.5 M at `persist gen=1`, some 21 s of guest run at the full boots' rate; a full boot's
counter starts about 8 s after the boot does (88 s at `fs.hole ok`, less 5.8 M calls at that rate).
Carrying that 8 s over — an inference from another boot — puts the line at about **29 s**, and the
factor at about **6x** on either figure. For scale only: 6.4 recorded about 34 s of wall clock for
that line on the dev machine, on that slice's tree.

Three things follow.

- **The boot is not slower on the runner; its markers arrive sooner.** The 6.10 branch, four commits
  before `e868b5d`, read 55.23 % of a 600 s disk log locally, about 331 s, and 43.00 % of the
  ramdisk one, about 258 s; a second local disk boot read 65.46 %, about 393 s. The runner's 293 s
  and 174 s are 0.89 (or 0.75) and 0.67 of those. Every budget in this phase was set on the opposite
  assumption. The cause is not known: the runner's IPC counter is *slower* than the dev machine's
  (84 to 87 M over 1200 s, against 54 to 55 M over 600 s locally, a figure from 6.9's tree), so it
  is not simply a faster host and the gain is in the boot's device-bound stretches, on another QEMU
  and another host — not measured further.
- **The runner is steady.** Four runs over two weeks span 0.6 points for the disk boot and 0.05 for
  the ramdisk one — and they are three different trees — against the ten points two boots of one
  tree have differed by on the dev machine. A budget comparison is better taken from two CI
  artifacts than from two local boots.
- **No timeout moves** — a ruling, since debt 13 offered both directions. 4.0x is neither thin nor
  "far more than 3x", and pre-Phase-7 chunk 6 changes what a boot does; it re-reads these numbers on
  its own first run. The cost of holding: each booting run still spends 43 minutes in boots that
  have proved everything in their first five.

The job took 44 minutes of its `timeout-minutes: 90` in all four runs: the boot step is 2580 s to
the second, the kernel build 21 to 28 s, the QEMU install 17 to 27 s. All four restored the musl
sysroot from its cache and compiled the kernel from source; a run that has to build musl was not
read.

**The firmware and the image (6.4 debt 7).** Debian's `QEMU_EFI.fd` boots from the version-2
virtio-mmio disk and reads `mkimage`'s GPT and FAT32: `BdsDxe: loading Boot0001 "UEFI Misc Device"`,
then Limine, then the kernel, in every boot. The pre-built `mkimage` is fresh to the nested cargo:
no boot log holds a `Compiling minixrs-mkimage` line — which proves less than it seems, since the
nested cargo runs with `-q` and would print none. What each log does show is the outer `cargo run`
compiling the kernel crate inside the boot's timeout, in about 2 s.

**The fed boots (6.5 debts 4 and 18, 6.6 debts 2 and 7).** All eight full boots printed `cons.other
ok`, `hvc0 ok n=17` and `stdin ok n=15`, in that order, with no `FAIL` but the ramdisk boot's one
allowed fallback line. The feeder's own report, in the job log: the guest's `hvc0` line seen 21 s
into each disk boot and 16 to 17 s into each ramdisk one, `hvc0` fed at 27 s and 22 to 23 s, the
serial probe at 30 to 31 s and 27 to 28 s, against 34 s and 28 s for that probe on the dev machine
in 6.6's recorded boots. So the runner's bash, its QEMU's `pipe` chardev over two FIFOs and its
firmware carry the bytes both ways, twice a job on the default pair.

Whether a probe's two chunks arrive apart is read from the IPC counter. VFS prints `cons.other ok`
at the walk of `hvc0`'s first chunk and init prints `hvc0 ok` after the second; between them the
counter moves 206 000 to 229 000 in the four disk boots and 275 000 to 297 000 in the ramdisk ones —
2.8 to 4.1 s at that rate, where the feeder's `GAP` is 3. Had the first chunk beaten the read, the
marker file says, the line would print at the second chunk's walk, directly before `hvc0 ok`. So in
these boots the read was parked when the first chunk came and the chunks came apart: `SETTLE` and
`GAP` both do what they are for — an inference from a sampled counter, not a line that says so. The
serial probe has no line at its first chunk, and the trace is one call in a hundred: **a log cannot
show whether TTY drained it twice** (6.5 debt 18, open). Nor can it show what the firmware wrote to
the port, since `target/hvc0.out` is not in the artifact (6.6 debt 7's remainder).

**The screen and the keyboard (6.7 debt 10, 6.8 debt 16, 6.10).** Every boot prints `[fb] gpu w=800
h=600 pitch=3200 r=16 g=8 b=0 pages=469`: the runner's firmware leaves the GPU alone as Homebrew's
does, Limine reports no framebuffer, and the kernel allocates the surface. `screendump` over the
unix QMP socket works on QEMU 8.2.2. Each verdict is `typed=yes` at look 1 and `scrolled=yes` at
look 8 or 9 (163 to 175 s) in the disk boot and look 6 (114 to 115 s) in the ramdisk one. The
keyboard is `name=QEMU_Virtio_Keyboard`; the typing starts at `fs.hole ok` and ends 7 to 8 s later;
and all eight boots report `kbd ok n=14`, so a key every half second loses none there. The quiet
stretch from `fs.hole ok` to `fs.leak ok` is about 55 s in the disk boot and 41 s in the ramdisk
one, by the counter (59 to 76 s locally). The three runs that still printed them read `stray=2
worst=5` before the scroll and `stray=6 worst=10` after, against the cap of 120 chunk 4 has since
deleted.

**The network (6.9 debt 7).** The install step's slirp guard passes: on 8.2.2 `-M none -netdev help`
lists `user`. `filter-dump` writes what it writes on macOS — classic pcap, little-endian, version
2.4, snaplen 65 536, link type 1 — and `check-netdump.py` prints `netdump: ok tx=1 rx=1` for both
full boots of every run. The reply is 64 bytes from `52:55:0a:00:02:02`, 15 to 22 µs after the
request by the capture's clock, and the driver's line is `rx ok len=64 type=0x0806 n=1` and no
other: `ipv6=off` silences slirp there too.

**The runner's firmware uses the card, which the dev machine's does not.** All twelve captures — the
reboots' too — hold four frames, not two. The first two are from the card's own MAC, 0.1 to 0.9 s
apart, the later of them 3.8 to 5.1 s before the driver's ARP request: an MLD listener report (86
bytes) and a neighbour solicitation from `::` for `fe80::5054:ff:fe12:3456` (78 bytes), which is
duplicate address detection. The driver logs one transmit, so the sender is taken to be the firmware
— Debian's edk2 carries a network stack — bringing IPv6 up on the NIC before the kernel starts; the
capture shares no clock with the log, so that is an inference. Slirp, with `ipv6=off`, answers
neither. Nothing fails: the checker counts boot frames and the replies after them, and its self-test
already has a case with other frames around the pair; the driver resets the device and reports the
same `virtio ok features=0x100000020`. It is recorded because a later check that counted *every*
frame from the card's MAC, or assumed the device untouched at kernel entry, would pass locally and
fail on CI.

`QueueNumMax` and the raw feature offer are printed by no driver, for any device: a log cannot show
them (the remainder of 6.8 debt 16 and 6.9 debt 7).

**Miri (6.7 debt 11, 6.8 debt 17).** The advisory job's `cargo miri test` step took **1389, 1128,
1044 and 789 s** on the four runs — 13 to 23 minutes, against `timeout-minutes: 120` and the 6265 s
the dev machine's readings added up to. `minixrs-tty`'s library half is 128 passed and 6 ignored
there. The limit is five to nine times what the job needs; it stays, by the same ruling as the boot
timeouts, since an advisory job's limit costs nothing until it is hit.

## Non-goals for Phase 6

- **No TCP/IP, no sockets, no network band** (H10).
- **No driver started after boot**, so no RS-driven `SYS_PRIVCTL` allow-lists and no
  `VMCTL_MAP_PHYS`.
- **No PCI transport and no x86_64** — Phase 8.
- **No shell, no job control, no pipes** — Phase 7. 6.5 and 6.8 deliver input to `read(0)` and stop.
- **No graphics beyond a text console.** No cursor addressing beyond what the renderer needs, no
  escape-sequence terminal.
- **No removal of the ramdisk** (H7).
- **No legacy virtio, indirect descriptors, `EVENT_IDX` or packed rings** (H4).

Pre-Phase-6 chunks 5 (musl syscall surface) and 6 (SDK flavor CI coverage) are independent of every
slice here and may land between any two of them; chunk 2's tooling hand-off is likewise outstanding
and tracked in [`phase-6-prep.md`](phase-6-prep.md).

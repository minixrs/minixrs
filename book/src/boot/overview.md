# Boot

This chapter follows minix.rs from firmware to the first user process, as it boots today on aarch64
under QEMU. The x86_64 path is design intent, part of the planned port (see
[Roadmap](../roadmap.md)).

## Bootloader: Limine

minix.rs boots via the [Limine](https://github.com/limine-bootloader/limine) boot protocol
(BSD-licensed, so it fits the project's BSD-3-Clause-only rule). Limine handles firmware
initialization and the mode transition, and hands the kernel a clean 64-bit environment: 4-level
translation tables already set up, RAM mapped through a Higher-Half Direct Map (HHDM), and a valid
stack. It maps no device: the kernel maps the few it touches itself, as its first act
([The kernel's device mappings](../memory/overview.md#the-kernels-device-mappings)).

The loader is a pinned release — v12.12.0, in `external/limine/Makefile`, which checks the download
against a SHA-256 before extracting it — and the kernel asks it for **base revision 6** of the
protocol, the only one Limine 11 and later support on aarch64. The base revision fixes what the
kernel may assume at entry; the kernel prints the one it was granted and panics on any other, so a
loader that predates revision 6 says so instead of misbehaving. (Which Limine 11 or 12 it is, the
kernel cannot tell; the Makefile's hash check of the extracted binary is what holds that.)

The kernel communicates with Limine through request structs placed in a `.limine_requests` ELF
section. Limine scans the kernel binary for these (identified by magic IDs), fills in response
pointers, and jumps to the entry point. The kernel consumes, among others, the **memory-map**
request (usable / reserved regions, which seed the frame allocator), the **HHDM** request (the
direct-map base offset) and, since slice 6.7, the **framebuffer** request (the screen, if the
machine has one — see [The boot framebuffer](#the-boot-framebuffer)). Limine support lives in
`kernel/src/arch/aarch64/limine.rs`.

## Boot flow (aarch64)

```text
edk2 / UEFI firmware  (QEMU virt)
  │
  ▼
Limine  (external/limine/dist/BOOTAA64.EFI)
  │  reads tools/limine.conf from the FAT EFI System Partition
  │  loads the kernel ELF, sets up 4-level tables + HHDM, fills Limine responses
  ▼
_start  (kernel/src/arch/aarch64/entry.S)
  │  CPU at EL1, MMU on, interrupts masked, FP/SIMD off, SP = Limine-allocated stack
  │  zero the frame pointer, enable FP/SIMD (CPACR_EL1.FPEN), switch to SP_EL1, branch to
  │  kmain()
  ▼
kmain()  (kernel/src/main.rs)
  │  1. kmmio::init() — map the PL011, the GIC and the virtio-mmio slots as Device pages at
  │     their HHDM addresses; resolve the UART base there; arch::init()
  │  2. print "minix.rs booting on aarch64", "[limine] base revision 6 el=1" (or panic on any
  │     other revision or level) and the HHDM offset
  │  3. proc::init() — clear the process/privilege tables; dump them
  │  4. framebuffer::init() — read and validate Limine's framebuffer; allocates nothing
  │  5. mm::set_hhdm_offset() + mm::init_from_limine_memmap(hole) — seed the frame allocator
  │     around the framebuffer; then print [fb] ok or [fb] FAIL, if Limine reported one
  │  6. gic::init() + enable the virtual-timer PPI + timer::init(100 Hz)
  │  7. arch::userland_bootstrap() — probe virtio-mmio; with no framebuffer accepted, allocate the
  │     GPU surface ([fb] gpu) or print [fb] none; load the boot image (and, with boot-stubs, install the demo stubs)
  │  8. proc::sched::run() — first ERET into EL0
  ▼
User processes run  (scheduler picks the highest-priority runnable proc)
```

There is no hand-ordered "start DS, then RS, then PM, …" sequence in the kernel:
`userland_bootstrap` loads every boot module and marks it runnable, and the scheduler takes over
from there. Servers rendezvous at run time — each publishes its endpoint to DS at startup and looks
the others up by name (see [Servers](../servers/overview.md)). That does not make the order
irrelevant: nothing guarantees a publish precedes the lookup that needs it, and it holds only
because of the order the modules are packed in, which is therefore load-bearing — see
[Boot modules](#boot-modules).

### CPU state at kernel entry

When Limine branches to `_start` on aarch64:

- Exception level **EL1**, MMU **enabled** with Limine's translation tables. (Base revision 6
  permits entry at EL2 where the firmware runs the loader there on a core with VHE; QEMU `virt` as
  the runner starts it has no EL2, and the kernel panics at any level but EL1.)
- Interrupts **masked** (all `DAIF` bits set).
- **FP/SIMD disabled** (`CPACR_EL1` = 0). The kernel is built with NEON and saves `q0`–`q31` on
  every trap, so `_start` sets `FPEN` = `0b11` — both levels — before any Rust runs.
- `SP` points to a valid Limine-allocated stack.
- RAM is reachable at `phys + hhdm_offset`: the memory-map regions that are usable,
  bootloader-reclaimable, the kernel and its modules, a framebuffer, ACPI, or "reserved, mapped".
  **No device is**, and neither is anything else below RAM.
- `MAIR_EL1` index 0 is Normal write-back and index 1 is the framebuffer's type; the other six are
  unused and read as Device-nGnRnE.

## The boot framebuffer

Since slice 6.7 the kernel asks Limine for a framebuffer (the framebuffer request, revision 0) and,
if it likes the answer, gives the screen to the TTY driver. The kernel never draws on it. It decides
once, at boot, and three later steps act on the one record of that decision
(`kernel/src/arch/aarch64/framebuffer.rs`): the frame allocator's seed, which keeps the
framebuffer's pages out of the allocator; the boot loader's TTY arm, which maps them into TTY; and
`SYS_GETINFO(GET_FRAMEBUFFER)`, which tells TTY the geometry. Because all three read one copy, the
range kept out, the range mapped and the geometry reported cannot disagree.

No resolution is requested, in the kernel or in `limine.conf`: the kernel takes whatever mode the
firmware set. Under QEMU with `ramfb` that is its default with edk2 — 800×600, 32 bits per pixel —
as measured on QEMU 11.0.3. Only the **first** framebuffer Limine lists is looked at.

**Since slice 6.10 the firmware's framebuffer is the exception, not the rule.** The runner's default
display is a virtio GPU, which edk2 does not drive, so Limine reports no framebuffer at all; `ramfb`
is attached only by a `MINIXRS_FB=ramfb` boot, which CI runs as its third (see
[The display](#the-display)). When the kernel accepted no firmware framebuffer — none was reported,
or the one reported was refused — and its [virtio probe](#the-virtio-probe) assigned a GPU, it
provides the screen itself: the **GPU surface**, 469 contiguous frames reserved like a DMA run, at
one fixed mode, 800×600 with the channel shifts and pitch `ramfb` was measured at. It is recorded as
the accepted framebuffer with its *source* set to GPU, so the same three steps act on it — except
that it needs no carving (it was taken from the allocator, not hidden from it) and is mapped into
TTY as normal memory rather than device memory, because it is RAM. The GPU driver is told its
physical address and shows it; see [`virtio-gpu`](../drivers/overview.md#virtio-gpu). A firmware
framebuffer, when there is one, still wins.

### What the kernel accepts

`limine::framebuffer()` copies the fields out of Limine's response and hands them to a pure
function, `kernel-shared::framebuffer::validate`, which is host-tested because the kernel crate
cannot be. The conditions are checked in this order and the first that fails names the refusal:

| Token       | Condition                                                                                    |
| ----------- | -------------------------------------------------------------------------------------------- |
| `bpp`       | 32 bits per pixel                                                                            |
| `model`     | the RGB memory model                                                                         |
| `mask-size` | each of the three colour masks is 8 bits wide                                                |
| `shift`     | each mask's shift is 0, 8, 16 or 24, and the three are distinct                              |
| `size`      | width and height are non-zero                                                                |
| `pitch`     | the pitch is at least `width * 4` and a multiple of 4                                        |
| `address`   | the address lies in the higher-half direct map, and its page-rounded end does not pass 2^48  |
| `align`     | the physical address is page-aligned                                                         |
| `window`    | `pitch * height` fits [the framebuffer window](../memory/overview.md#the-framebuffer-window) |

Every product and sum is checked for overflow. The 2^48 bound (`PA_LIMIT`) is the reach of a page
descriptor: it holds 48 bits of physical address and the kernel's mapper masks the rest away, so a
framebuffer page above that would be mapped at a different address with no assert firing. Two more
tokens belong to the reading rather than the judging: `pointer`, when a non-empty response carries a
null array or a null first entry, and `address` again when there is no HHDM response to tell a
direct-map address by. One pixel format is accepted because one is all the renderer has: 24 or 16
bits per pixel would need unaligned or merged stores, which a device mapping does not tolerate.

The kernel prints one line for the firmware's answer when Limine reported a framebuffer, and one for
the GPU surface or its absence when the firmware's was not accepted:

```text
[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0 usable=0 pa=0x...
[fb] FAIL <token>
[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469 pa=0x...
[fb] none
```

The default boot prints only `[fb] gpu …`; a `MINIXRS_FB=ramfb` boot prints only `[fb] ok …`; a
refused firmware framebuffer beside a GPU prints `[fb] FAIL <token>` and then `[fb] gpu …`, which no
recorded boot has reached.

`r=`, `g=` and `b=` are the channel shifts (16, 8, 0 is XRGB8888). `usable=` is the number of pages
that had to be
[carved out of the frame allocator](../memory/overview.md#carving-the-framebuffer-out-of-the-allocator)
— zero wherever the firmware's memory map reports the framebuffer as its own kind, as QEMU's does.
`pa=` is last because it follows the firmware's memory map, so the boot-marker file can assert
everything before it. `[fb] FAIL` is a framebuffer Limine reported and the kernel refused; `[fb]
none` is no firmware framebuffer accepted and no GPU to provide one. With no screen of either kind
nothing is mapped, `GET_FRAMEBUFFER` answers `ENOENT`, and TTY runs
[serial-only](../drivers/overview.md#asking-for-it). The runner attaches a display to every boot, so
both lines are forbidden markers. Each machine's marker pair then holds its own display:
`tests/qemu-boot.gpu.expected` requires `[fb] gpu …`, and the `ramfb` pair requires `[fb] ok …
usable=0` and forbids `[fb] gpu`, so a boot that came up on the wrong display fails its check.

### Why it comes before the allocator

The framebuffer is read and validated **before** the frame allocator is seeded, and nothing between
the two allocates — the read only follows Limine's pointers and records the result. The allocator is
then seeded *around* the accepted range. Done in the other order, a frame already handed out could
turn out to be part of the screen. The `[fb] ok` line is printed after the seed rather than at the
decision, because it reports how many pages the seed removed. The GPU surface is the opposite case:
it is allocated *from* the seeded allocator, after the virtio probe — the only thing that can say
whether there is a GPU — and before the first frame is ever freed.

The mapping itself happens later, when `userland_bootstrap` loads TTY, and prints its own line:

```text
[devmap] tty fb va=0x100000000 pages=469 pa=0x...
```

`pages=` is `ceil(pitch * height / 4096)`: 1 920 000 bytes is 468.75 pages.

## The embedded boot image (MXBI)

minix.rs does not ask the bootloader to locate server binaries on disk. Instead, `kernel/build.rs`
compiles every boot server for the EL0 user target, packs the resulting ELFs into a single **MXBI
archive**, and the kernel embeds that archive in its own `.rodata` via `include_bytes!`
(`kernel/src/boot_image/mod.rs`). Limine reports the kernel image — archive included — under
`EXECUTABLE_AND_MODULES`, so those bytes are never visible to the frame allocator.

### Archive format

All multi-byte fields are little-endian (`kernel/build.rs::pack_mxbi` ↔ `boot_image/mod.rs`):

```text
16-byte header:   magic "MXBI" (u32 = 0x4942_584D), version (u32 = 1),
                  entry_count (u32), total_size (u32)
entry_count × 32-byte records:  { proc_nr:i32, offset:u32, len:u32, name:[u8;20] }
then the ELF payloads back-to-back, each at its recorded offset
```

`BootImage` (`boot_image/mod.rs`) is a zero-copy view: `BootImage::iter` drives the loader (one
`load_boot_server` call per module), and `BootImage::module_by_name` lets `SYS_EXEC` resolve a
target binary — the mechanism `init`'s exec of `battery` rides on, and the battery's execs of
`worker` and `bigprog` after it.

### Boot modules

The archive holds eighteen modules, every one a branded ELF (`kernel/build.rs`'s `servers` array).
Fifteen have non-negative proc numbers and are loaded into a process slot at boot; the other three —
`battery` (the proof battery `init` starts), `worker` and `bigprog` (a fixture for the user VA map)
— are tagged with the sentinel `EXEC_ONLY_PROC_NR = -1`, so the loader skips them — they have no
boot slot and exist only to be resolved by name at `exec` time. The root filesystem image is not in
the archive: the build writes it to a file that goes into [the disk image](#the-disk-image). The
array's order is the order the boot log's `[as]` lines appear in, and it is load-bearing: `vm` first
(it takes ASID 1), then DS so every later publish lands, then each server before its first client's
lookup (`ds < tty < memory < vblk < mfs < vfs < pm`, `vcon < vfs`, since slice 6.8 `vinput < vfs`,
and since slice 6.9 `ds < vnet`). `vblk` sits before `mfs` because MFS asks DS for it when it
[chooses its root device](../servers/overview.md#choosing-the-root-device), and a `vblk` that had
not yet published would read as "no virtio-mmio disk attached". `vcon` sits directly after `vblk`;
all its place has to satisfy is that it comes before `vfs`, which looks it up at start-up and, on a
miss, falls back to the boot endpoint and says so.

`vinput`, the keyboard driver, sits directly after `vcon`, and its link to `vfs` is of a different
kind: nobody looks it up. TTY, its one client, is packed *before* it, names it by boot endpoint and
sends it nothing until the driver's first `NOTIFY`, so there is no `vinput < tty` link. What needs
the order is one request in VFS's start-up, the
[`kbd.deny` probe](../servers/overview.md#the-start-up-batteries) — a blocking `SENDREC` to the
driver's boot endpoint, with no DS lookup in front of it and so no fallback line. A `vinput` that
had not yet reached its receive loop would simply keep VFS waiting until it had, so no marker
polices this row's place; like `vcon`'s, it is kept for the reason the chain exists.

`vnet`, the network card's driver (slice 6.9), sits directly after `vinput` and needs only `ds <
vnet`, for the name it publishes at start-up. It has no client: nothing looks it up and nothing
sends it a request.

`vgpu`, the GPU's driver (slice 6.10), sits directly after `vnet` and needs no order at all: it
publishes nothing to DS, and the one process that sends it anything, TTY, notifies it by boot
endpoint — a notification to a process that has not yet reached its receive loop is latched, not
lost.

| Module    | Proc nr | Loaded at boot?          |
| --------- | ------: | ------------------------ |
| `vm`      |       7 | yes                      |
| `ds`      |       5 | yes                      |
| `tty`     |       4 | yes                      |
| `memory`  |       3 | yes                      |
| `vblk`    |      11 | yes — the virtio disk    |
| `vcon`    |      12 | yes — the virtio console |
| `vinput`  |      13 | yes — the keyboard       |
| `vnet`    |      14 | yes — the network card   |
| `vgpu`    |      15 | yes — the display        |
| `mfs`     |       6 | yes                      |
| `vfs`     |       1 | yes                      |
| `sched`   |       9 | yes                      |
| `rs`      |       2 | yes                      |
| `pm`      |       0 | yes                      |
| `init`    |      10 | yes — becomes PID 1      |
| `battery` |      −1 | no — exec-only target    |
| `worker`  |      −1 | no — exec-only target    |
| `bigprog` |      −1 | no — exec-only target    |

Proc number 8 (`PFS`) is reserved in `kernel-shared/src/com.rs` for a server that does not yet
exist; since slice 6.9 it is the only boot slot without a module. A reserved slot is fully wired — a
`BootEntry` row, a privilege slot, `ipc_to` edges — and stays blocked on `RTS_NO_PRIV` until its
module arrives. Kernel tasks (`ASYNCM`, `IDLE`, `CLOCK`, `SYSTEM`, `HARDWARE`) occupy the negative
proc numbers and are internal to the kernel — they have no ELF binary. `NR_BOOT_PROCS` is 16: slots
`0..=15`.

Proc numbers 16–19, just past the boot image, are reserved for four demo stubs (A–D); PM's fork pool
starts at 20 either way. The stubs are not part of the archive: they are small EL0 programs kept as
a regression battery for the IPC primitives, SCHED delegation, and the page-fault / SIGSEGV paths
that the user programs do not exercise, and `userland_bootstrap` hand-installs them only in a kernel
built with [`--features boot-stubs`](../build.md#boot-stubs-boot-stubs-feature) — off by default
since pre-Phase-7 chunk 6, because three of them never block and a boot that has them never comes to
rest. So the default boot trace shows fifteen address-space (`[as]`) lines at start-up — fourteen
servers and drivers, and `init` — and a stubs boot nineteen, but none of the exec-only modules,
which are never loaded until an `exec` names them. The first to be named is `battery`, which `init`
[forks and execs](../servers/overview.md#init-pid-1) as its first act.

### The virtio probe

Before `userland_bootstrap` loads the first module it probes QEMU's 32 virtio-mmio transports and
reserves each assigned driver's DMA run, because the run must be carved out before the first frame
is ever freed (`device_teardown_selftest`, a few lines later, is the first caller of `free_frame`).
What the probe reads and decides is described in
[the drivers chapter](../drivers/overview.md#the-kernel-finds-the-device), and the run in
[the memory chapter](../memory/overview.md#the-dma-window).

## Disk image and QEMU

The machine boots from **one disk**. A host tool, `tools/mkimage`, writes a GPT image holding a
FAT32 EFI System Partition (Limine, its configuration and the kernel) and the MinixFS root
partition; the cargo runner (`tools/qemu-run.sh`) builds that image on every run and attaches it as
a single virtio-blk device. The firmware reads the kernel from it, and minix.rs's
[`virtio-blk` driver](../drivers/overview.md#virtio-blk) then brings the same device up and serves
the root partition from it. Nothing else on the machine holds a kernel, so a kernel banner in the
log is itself the proof that edk2 and Limine read the image. The runner attaches four other devices,
on every boot: a virtio console, which is [a second character device](#the-second-console) and has
nothing to boot from, [a display](#the-display) — a virtio GPU, or the firmware's `ramfb` —
[a keyboard](#the-keyboard), and [a network card](#the-network-card).

### The disk image

Sectors are 512 bytes. Every number below is derived in `tools/mkimage/src/layout.rs` from a handful
of inputs — the sector size, the shape of the GPT entry array, a 1 MiB alignment, the ESP's size and
`rootfs::ROOTFS_IMAGE_BYTES` — and a host test pins the literals, because the boot-marker files
carry two of them (`lba=71680` and `capacity=77824`).

| LBA         | Sectors | Holds                                                                      |
| ----------- | ------: | -------------------------------------------------------------------------- |
| 0           |       1 | protective MBR: one record of type `0xEE` covering the disk                |
| 1           |       1 | primary GPT header                                                         |
| 2–33        |      32 | primary partition entry array: 128 entries of 128 bytes                    |
| 2048–71679  |  69 632 | partition 1: the ESP, FAT32, 34 MiB                                        |
| 71680–75775 |   4 096 | partition 2: the root, exactly the 2 MiB root image (absent when rootless) |
| 77791–77822 |      32 | backup partition entry array                                               |
| 77823       |       1 | backup GPT header                                                          |

The disk is 77 824 sectors — 38 MiB, 39 845 888 bytes — rounded up to a whole mebibyte, and it is
the same size **with or without** the root partition: a rootless image leaves entry 2 unused and the
root's range zero, so the driver's `capacity=` marker reads the same on both. Both partitions start
on a 1 MiB boundary, which makes each start on a 4096-byte block boundary — a requirement for
anything the driver [serves as a minor](../drivers/overview.md#minors). Const assertions in
`layout.rs` hold the alignment, the ordering and the sizes, so a layout that broke one of them does
not compile.

**The root partition is found by its type GUID**, `10FDAC43-2E55-4E0E-8D18-2D46479E1B44`, generated
for minix.rs and defined once, as its 16 on-disk bytes, in `kernel-shared::rootfs`
(`ROOT_PARTITION_TYPE_GUID`). The tool writes it and the driver selects by it; neither depends on
the other. GPT stores a GUID mixed-endian — the first three fields little-endian, the rest as
written — and a test pins the bytes to the text form.

**The image is reproducible.** The disk GUID and both partitions' unique GUIDs are constants in the
tool, FAT timestamps are zero and the volume serial is fixed, so the same inputs give the same bytes
and two images can be compared across runs.

The root partition's bytes are not produced by the tool. `kernel/build.rs` builds the MinixFS image
and writes it to `rootfs.img` beside the kernel ELF, and `mkimage` copies that file into the
partition byte for byte — refusing one that is not exactly `ROOTFS_IMAGE_BYTES` long or does not
begin with the image label. The partition is the image's only home.

#### The ESP

The ESP is a FAT32 volume written whole and never modified, from Microsoft's FAT specification.
Three properties matter:

- **One sector per cluster, and at least 65 525 clusters.** A FAT volume's type is decided by its
  cluster count and by nothing else: below 65 525 clusters a conforming driver reads it as FAT16
  whatever the boot sector says. At one sector per cluster that bound is what sizes the ESP — 34 MiB
  gives 68 520 clusters (two FATs of 540 sectors, the first data sector at 1112) — and a const
  assertion holds it, so shrinking the ESP until it fails is a compile error rather than a volume
  the firmware misreads.
- **Long-name entries.** `limine.conf` does not fit an 8.3 name, so the tool writes VFAT long-name
  entries carrying each name's exact spelling in front of a generated short alias: the name
  upper-cased when that loses nothing (`kernel` → `KERNEL`), otherwise a basis with a numeric tail
  (`limine.conf` → `LIMINE~1.CON`). A name that is already upper-case 8.3 (`BOOTAA64.EFI`) gets a
  short entry alone. Paths are ASCII, and two paths that differ only in case are refused.
- **Contiguous allocation.** The root directory, then every other directory, then every file, each a
  run of consecutive clusters whose FAT entries name the next. The boot record (boot sector, FSInfo
  and a third signature sector) is duplicated at sectors 6–8, as a formatter does.

The runner puts three files on it:

```text
EFI/BOOT/BOOTAA64.EFI   ← Limine (external/limine/dist/BOOTAA64.EFI)
limine.conf             ← tools/limine.conf
boot/kernel             ← the freshly built kernel ELF
```

`tools/limine.conf` names the kernel and nothing else — the servers are embedded:

```text
timeout: 0
serial: yes

/minix.rs
    protocol: limine
    kernel_path: boot():/boot/kernel
```

#### `tools/mkimage`

`minixrs-mkimage` is a workspace host crate — a library and a thin binary, with `kernel-shared` as
its only dependency and no third-party crate:

```text
mkimage <out.img> [--root <rootfs.img>] <esp-path>=<host-file>...
```

Without `--root` the image has no root partition. At least one ESP file is required. The image is
built in memory (`build_image`) and written sparsely (`write_sparse` seeks over runs of zeros), so
the 38 MiB file occupies only a few MiB on a filesystem with sparse files.

**The writer and the driver's parser share no code.** `tools/mkimage/src/gpt.rs` and
`drivers/driver-rt/src/gpt.rs` each take their field offsets from the UEFI specification, and each
has its own CRC-32 (table-driven in the tool, bit-at-a-time in the driver). The tool's integration
test, `tools/mkimage/tests/image.rs`, can reach only the crate's public API and checks a built image
with readers that are not the writer: a FAT32 reader of its own that parses the boot sector, walks
the FAT chains and reassembles long names; `driver-rt`'s parser, which must find the root by type
and whose bytes must equal the input; and fields read straight from the offsets the specification
gives. edk2, which reads the same GPT and FAT32 to find Limine on every boot, is a third independent
reader.

### The QEMU command line

The runner launches QEMU (firmware auto-located, or set `QEMU_EFI_AARCH64`), and prints the exact
command line on stderr as one `qemu-run: …` line:

```sh
qemu-system-aarch64 \
    -M virt,gic-version=3 -cpu cortex-a72 -m 256M \
    -bios <edk2-aarch64-code.fd> \
    -global virtio-mmio.force-legacy=false \
    -drive file=target/disk.img,format=raw,if=none,id=vblk0 \
    -device virtio-blk-device,drive=vblk0,bus=virtio-mmio-bus.0 \
    -chardev pipe,id=hvc0,path=target/hvc0 \
    -device virtio-serial-device,bus=virtio-mmio-bus.8 \
    -device virtconsole,chardev=hvc0 \
    -device virtio-keyboard-device,bus=virtio-mmio-bus.16 \
    -netdev user,id=net0,net=10.0.2.0/24,restrict=on,ipv6=off \
    -device virtio-net-device,bus=virtio-mmio-bus.24,netdev=net0,mac=52:54:00:12:34:56 \
    -object filter-dump,id=netdump,netdev=net0,file=target/net.pcap \
    -device virtio-gpu-device,bus=virtio-mmio-bus.25,xres=800,yres=600 \
    -qmp unix:target/qmp.sock,server=on,wait=off \
    -display none -serial stdio -no-reboot
```

The one drive is a virtio-blk-**mmio** device pinned to transport slot 0, which the kernel's
[boot probe](#the-virtio-probe) finds and hands to `virtio-blk`. `force-legacy=false` makes every
mmio transport modern (version 2), the only version the drivers accept, and edk2 boots from a modern
one; a later `-global` on the command line overrides it, which is how the version-refusal boot is
produced. The `hvc0` chardev and the two device lines after it are
[the second console](#the-second-console); the `virtio-keyboard-device` line is
[the keyboard](#the-keyboard); the `-netdev`, `virtio-net-device` and `filter-dump` lines are
[the network card](#the-network-card); `virtio-gpu-device`, the QMP socket and `-display none` are
[the display](#the-display). There is no directory-as-FAT drive, and on this default command line
the runner attaches no PCI device of its own (the `nodisk` mode below is the one case where it
does). The runner does not pass `-nodefaults`, so `-M virt` still creates its default devices — but
no longer its default network card: QEMU adds a `virtio-net-pci` on an unrestricted slirp only when
the command line names no network, and every boot before slice 6.9 carried one that nothing in
minix.rs saw. The `-netdev` above removes it.

### The second console

Since slice 6.6 every boot — either machine, the reboot and the hand-run `rootless` and `nodisk`
boots included — also carries a virtio console: a `virtio-serial-device` pinned to
`virtio-mmio-bus.8`, transport slot 8, the first slot of the second register page, with a single
`virtconsole` port. `virtconsole` rather than `virtserialport` because QEMU reserves port 0 for a
console, and port 0 is the only port a driver that does not negotiate the multiport feature can see.
The kernel's probe assigns it to the
[`virtio-console` driver](../drivers/overview.md#virtio-console), which serves it as `/dev/hvc0`.
Attaching it always means there is one machine shape, not two, and the reboot proves the same driver
path as the boot before it.

Its host side is a `pipe` chardev over two FIFOs under `target/`:

| File              | Direction    | Carries                                |
| ----------------- | ------------ | -------------------------------------- |
| `target/hvc0.out` | guest → host | what is written to `/dev/hvc0`         |
| `target/hvc0.in`  | host → guest | what a read of `/dev/hvc0` will return |

QEMU appends `.in` and `.out` to the chardev's path itself, and the runner creates both with
`mkfifo` when they are missing. `MINIXRS_HVC0=<base>` moves the pair to `<base>.in` and
`<base>.out`, so that two boots run at once do not share one. A regular file in a FIFO's place is
refused (exit 73) rather than replaced. The serial log carries none of the second console's bytes.

Nobody has to be on either end. QEMU opens both FIFOs read-write, so it starts with no peer, and a
guest write with no reader completes: the bytes sit in the pipe. Two things about that pipe are
worth knowing before reading it. The firmware uses the port too — edk2 and Limine put about 800
bytes of boot text on it before the kernel starts — so a reader must look for its line among other
output. And the pipe is not reliably emptied when QEMU exits: on macOS the bytes of an unread boot
were still in `target/hvc0.out` afterwards with no process holding it, which is why
[the feeder](../build.md#feeding-the-console) discards whatever it finds there before it starts
looking, and why unread boots with no fed boot between them accumulate.

### The display

Since slice 6.7 every boot also has a display, so that CI and a boot somebody watches run the same
code: a TTY with a screen. Since slice 6.10 it is one device of two, chosen by `MINIXRS_FB`, and the
choice makes two machines:

| `MINIXRS_FB`    | Device                                                               | Checked as |
| --------------- | -------------------------------------------------------------------- | ---------- |
| `gpu` (default) | `-device virtio-gpu-device,bus=virtio-mmio-bus.25,xres=800,yres=600` | `gpu`      |
| `ramfb`         | `-device ramfb` **instead**                                          | `ramfb`    |

Each has a marker pair of its own under `tests/` and a CI boot (the `ramfb` machine's since
pre-Phase-7 chunk 9); [the build chapter](../build.md#ci) has both.

**The GPU** is pinned to transport slot 25, the second slot of the fourth register page, at physical
address `0xa003200` — beside [the network card](#the-network-card), because the four pages that give
a device a page of its own are taken. The kernel's probe assigns it to the
[`virtio-gpu` driver](../drivers/overview.md#virtio-gpu) (`vgpu`, boot slot 15), and because its
page holds two devices neither it nor the card is mapped: both reach their registers through the
kernel's [`SYS_DEVIO`](../drivers/overview.md#sys_devio-a-shared-page-is-mapped-to-nobody). The
firmware does not drive a virtio GPU, so Limine reports no framebuffer, and the kernel
[allocates the screen itself](#the-boot-framebuffer) — the GPU surface TTY draws on and `vgpu` hands
the device to scan out. `xres` and `yres` ask the device for the display size the surface has. Until
`vgpu`'s first scanout QEMU shows a placeholder of its own, "display output is not active", grey on
black.

**`ramfb`** is the display slice 6.7 was built on: a plain framebuffer the firmware sets a mode on,
Limine [reports to the kernel](#the-boot-framebuffer) and TTY draws the console on. It is not a
virtio device and sits on no virtio-mmio bus. With it attached there is no GPU, so `vgpu` prints `no
device`, the network card is alone in its page and mapped (`[devmap] vnet …`, no `access=devio`),
and the kernel prints `[fb] ok … usable=0` for the firmware's framebuffer. The two are never
attached together: QMP's `screendump` with no device named dumps the *first* graphic console on the
command line, and with the GPU ahead of `ramfb` the screen check dumped the placeholder. Any other
value is refused (exit 64). There is no longer a runner option for a machine with no display at all
— the kernel's `[fb] none` and a serial-only TTY — and a boot without one is run by hand, from the
command line the runner prints.

Whether anything *shows* the display is separate, and is chosen by `MINIXRS_DISPLAY`:

| `MINIXRS_DISPLAY` | What the runner does                                                           |
| ----------------- | ------------------------------------------------------------------------------ |
| `none` (default)  | passes `-display none`: no window. The display is still there and drawn on     |
| `window`          | passes `-display cocoa,zoom-to-fit=on` (gtk where there is no cocoa): a window |

The window shows whichever display `MINIXRS_FB` chose — by default the GPU's scanout — and scales
the guest's 800×600 screen to whatever size it is dragged to; the guest draws the same pixels either
way, so no marker and no screendump depends on it. A QEMU built with neither UI gets no `-display`
argument at all and opens its default, unscaled.

Any other value is refused (exit 64): a misspelt `window` would otherwise run as a perfectly good
headless boot and look like a display that does not work. The serial console stays on stdio either
way.

A display nobody can see still has to be inspectable, so every boot also gets a **QMP socket**:
`-qmp unix:<socket>,server=on,wait=off`. QEMU listens without waiting for a client, so a boot nobody
connects to runs exactly as before. Through it a script can stop the guest, ask for a `screendump`
and let it run again, which is what [the screen check](../build.md#the-screen-check) is built on —
and, since slice 6.8, press keys on [the keyboard](#the-keyboard) with `send-key`. QMP serves one
client at a time, so whatever types and whatever takes dumps have to be one sequence, not two
scripts.

The socket is `target/qmp.sock`; `MINIXRS_QMP=<socket>` moves it, so that two boots run at once do
not share one. The runner refuses a path of 104 bytes or more (exit 64): that is all a unix socket's
address holds on macOS, the default lives under the checkout — whose depth is not the runner's to
choose — and QEMU's own error does not name the variable to change. The limit is applied on Linux
too, so that a path which works in CI works on a laptop. A socket left behind by an earlier boot is
removed just before QEMU starts, because QEMU does not unlink it when it is killed and will not bind
over one; anything else at that path is refused (exit 73) rather than replaced. All three checks run
before the disk image is built, so a refused boot costs nothing.

### The keyboard

Since slice 6.8 every boot also has a keyboard: one `virtio-keyboard-device` pinned to
`virtio-mmio-bus.16` — transport slot 16, the first slot of the third register page, at physical
address `0xa002000`. It takes no option but its bus. The kernel's probe assigns it to the
[`virtio-input` driver](../drivers/overview.md#virtio-input) (`vinput`, boot slot 13), which hands
what is typed to TTY as key records; TTY turns them into bytes for `read(0)` and echoes them on the
console. It is attached to **every** boot — both machines, the reboot, the hand-run boots — for the
reason the console and the display are: there is no keyboard-less machine to keep working, and CI
runs the driver a boot somebody types at uses.

Nothing has to type. A boot nobody sends a key to brings the device up and never hears from it. Keys
reach the device from QEMU's own input layer, which has two ways in:

- **The window.** With `MINIXRS_DISPLAY=window` the virtio keyboard is the machine's only keyboard,
  so keys typed into the window go to it. What is typed appears on the screen, because TTY echoes
  keyboard input, and is delivered to whoever reads the console.
- **QMP.** `send-key` on [the display's socket](#the-display) enters at the same layer a window's
  key events do. `minixrs-fbcheck type` sends a string that way, one command per character, and
  [the screen check](../build.md#the-screen-check) uses it to type at both of CI's full boots.

`-serial stdio` is a different path altogether — the PL011's receive side — and is untouched: bytes
on the boot's standard input still reach `read(0)`,
[fed by a script](../build.md#feeding-the-console) or typed at the terminal, and unlike keyboard
input they are not echoed.

With the disk on bus 0, the console on bus 8 and the keyboard on bus 16, three of the four transport
pages are taken; the fourth, bus 24, is [the network card's](#the-network-card), which since slice
6.10 shares it with [the GPU](#the-display) on bus 25.

### The network card

Since slice 6.9 every boot also has a network card: one `virtio-net-device` pinned to
`virtio-mmio-bus.24` — transport slot 24, the first slot of the fourth register page, at physical
address `0xa003000`. The kernel's probe assigns it to the
[`virtio-net` driver](../drivers/overview.md#virtio-net) (`vnet`, boot slot 14), which brings it up,
sends one ARP request at boot and reports slirp's reply. Since slice 6.10 the GPU is in the same
page, so on the default machine the card's page is mapped to nobody and `vnet` reaches its registers
through `SYS_DEVIO` (`[virtio] slot=24 … access=devio`). Like the console and the keyboard it is
attached to **every** boot — both machines, the reboot, the hand-run boots — so there is no NIC-less
machine to keep working. On the `ramfb` machine it has its page to itself and is mapped. Three
arguments make it:

- **`-netdev user,…`** is slirp, QEMU's user-mode network. `restrict=on` keeps the guest off the
  host's network: slirp's own gateway answers and nothing else is reachable, so the boot stays
  hermetic. `net=10.0.2.0/24` pins slirp's defaults — the guest at `10.0.2.15`, the gateway at
  `10.0.2.2` — which are the two addresses the driver's ARP request carries. `ipv6=off` silences the
  one frame slirp otherwise sends unasked, a Router Advertisement several minutes into a boot, which
  would put a frame in the capture whose presence depends on how long the boot ran.
- **`-device virtio-net-device,…`** pins the bus and fixes the MAC, `52:54:00:12:34:56`, so the
  driver's `virtio ok … mac=` line can be checked exactly.
- **`-object filter-dump,…`** writes every frame crossing the netdev, in either direction, to a
  classic pcap file as it passes. It is the evidence from **outside** the guest that the driver's
  frame left and slirp's answer came back; `tools/check-netdump.py` reads it
  ([the build chapter](../build.md#ci) has where CI runs it).

The capture is `target/net.pcap`; `MINIXRS_NETDUMP=<file>` moves it, so that two boots run at once
do not share one. The runner removes an earlier boot's capture just before QEMU starts, so a capture
never holds two boots' frames, and refuses to start if something other than a regular file is at the
path. A healthy boot's capture holds the request and the reply, tens of microseconds apart. Under
Homebrew's edk2 those two frames are all of it: the firmware does nothing with the card. Under
Debian's edk2, which CI uses, two IPv6 frames from the card's MAC come first — a multicast listener
report and a neighbour solicitation, seconds before the request — and the capture holds four.
Neither firmware attempts a network boot, and the checker passes both.

### The root device

One block driver can serve the root filesystem, `virtio-blk`, and **what is on the attached disk
decides whether there is a root at all**. The environment variable `MINIXRS_ROOT` chooses what the
runner builds and how it attaches it:

| `MINIXRS_ROOT`   | What the runner attaches                                                | What MFS does                                             |
| ---------------- | ----------------------------------------------------------------------- | --------------------------------------------------------- |
| `disk` (default) | `target/disk.img`: ESP + root partition, on virtio-mmio                 | mounts through `virtio-blk`, minor 0 — the root partition |
| `rootless`       | `target/disk-rootless.img`: the same image, no root partition           | `bdev.root FAIL vblk rc=-6`; mounts nothing               |
| `nodisk`         | the rootless image as virtio-blk-**PCI**, which only the firmware reads | `bdev.root FAIL vblk=absent`; mounts nothing              |

Every boot CI runs is a `disk` boot. The other two are run by hand: neither has a marker pair, and
the log of either fails every check `tools/check-boot-log.sh` has, because `[diag mfs] bdev.root
FAIL` is forbidden. A machine with no disk has nothing to boot from, so the `rootless` boot still
attaches one. The driver brings it up, finds no partition of the root type and prints `root FAIL no
root partition`; MFS, having found `vblk` in DS, is answered `ENXIO` and prints the refusal.
`nodisk` is the only way to reach the state where the driver has no device — minix.rs has no PCI —
so `vblk` prints `no device`, publishes nothing, and MFS's lookup misses. What the rest of such a
boot prints is under [Choosing the root device](../servers/overview.md#choosing-the-root-device).
Any other value is an error, and `ramdisk` is refused by name: until pre-Phase-7 chunk 9 it was what
`rootless` is now, and that boot was healthy, because MFS then mounted a ramdisk root served by
`memory`.

The image is **rebuilt on every run**, by a `cargo run -q --release -p minixrs-mkimage` nested
inside the `cargo run` that started the runner. The boot writes to its root and the driver flushes
every write, so a reused image would make the second run a different test from the first. The two
flavours go to different files, so a `rootless` or `nodisk` boot does not destroy the image a `disk`
boot left behind — but every plain `disk` boot does, whichever machine it is of.

Two further variables apply to a `disk` boot only (the other two values reject them):

- `MINIXRS_VBLK_IMAGE=<file>` attaches that file **as-is**: no build, no copy, and the boot's writes
  land in it. The machine then boots *entirely* from that file — firmware, Limine and the kernel all
  come off its ESP, and the kernel ELF cargo just built is not used. A file with no ESP, such as the
  raw `rootfs.img`, gives no kernel at all, only the firmware's boot-failure output.
- `MINIXRS_VBLK_DRIVE_OPTS=<opts>` appends options to the `-drive` argument, such as `readonly=on`,
  which makes the driver print `root FAIL readonly` and leaves the boot with no root.

### Booting the same image twice

A write to the disk root survives the machine. The root image ships `/etc/boots` holding the digit
`0`; the battery prints what it reads there as `minix.rs battery: persist gen=<n>` and stores the
next digit ([the persistence probe](../servers/overview.md#the-persistence-probe)). A fresh image
prints `gen=0`. Booting the image a `disk` boot just wrote, with no rebuild, prints `gen=1`:

```sh
timeout 60 cargo run -p minixrs-kernel --target aarch64-unknown-none --release > disk.log 2>&1
MINIXRS_VBLK_IMAGE=target/disk.img timeout 60 \
    cargo run -p minixrs-kernel --target aarch64-unknown-none --release > reboot.log 2>&1
tools/check-boot-log.sh reboot reboot.log
```

The second command must run before anything rebuilds `target/disk.img`, which every plain `disk`
boot does — a `MINIXRS_FB=ramfb` one included, which is why CI's reboot is its second boot and not
its third. Run it once per disk boot: every boot of the image stores the next digit, so a second
reboot of the same image prints `gen=2` and fails the reboot set by design; take a fresh disk boot
first. The reboot is checked against its own marker pair and nothing else, because the battery's
write probes were designed against a fresh image; it needs only three early lines — the probe's and
the two that say the root is the disk's — so it is a short boot. What it shows is that writes
**reach the device**. It shows nothing about the flush: QEMU serves a raw image through the host's
page cache, so the first boot's writes are in the file whether or not the guest flushed them.

### The firmware writes to the disk too

On a **writable** disk edk2 repairs a damaged primary GPT header or primary entry array from the
backup copy — before the kernel runs (observed with Homebrew's edk2 under QEMU 11.0.3). An image
with one bit flipped in either therefore boots normally, the driver accepts it, and afterwards the
image's primary GPT sectors have been rewritten by the firmware: a write to the boot disk that no
minix.rs code made. Two consequences. The driver consults only the primary table, but its refusals
of a damaged one are reachable only on a disk the firmware cannot repair — one attached
`readonly=on`. And "the image is byte-identical afterwards" is evidence about minix.rs only where
the firmware had nothing to fix.

Because the kernel runs indefinitely once EL0 starts, always wrap a boot run in `timeout`. See
[Build & Toolchain](../build.md) for the full run recipe and the trace-forensics rules for reading a
serial log.

## MINIX 3 reference

| Aspect                | MINIX 3 file                                    |
| --------------------- | ----------------------------------------------- |
| Boot process table    | `kernel/table.c`                                |
| Kernel init           | `kernel/main.c` (`kmain`, `bsp_finish_booting`) |
| i386 entry / pre-init | `kernel/arch/i386/head.S`, `pre_init.c`         |

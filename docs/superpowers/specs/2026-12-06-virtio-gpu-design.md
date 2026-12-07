# Slice 6.10 — `virtio-gpu` under the same TTY renderer: Phase 6 closes

**Status:** approved 2026-12-06. **Phase file:**
[`phase-6-virtio.md`](../../plans/phase-6-virtio.md#slice-610-virtio-gpu--closes-phase-6). Decisions
here are labelled `G1…G16`; the phase's `H1…H12`, 6.2's `T1…T14`, 6.7's `F1…F13`, 6.8's `K1…K17` and
6.9's `N1…N15` stay in force and are cited by their own labels.

**Goal:** a `virtio-gpu-device` driver that scans out a surface TTY draws into with its existing
renderer, unchanged; the full boots switch from `ramfb` to the GPU, and 6.7's screen check, run on
them with `ramfb` gone, is the proof. Phase 6 closes in the same PR.

The phase file locks this much: the renderer is H9's, untouched; the proof is F10/F11's screen check
with `ramfb` removed from the command line; the slice pays for its own boot slot (H1); and it
inherits 6.2's finding that **all four transport pages are taken**. Two rulings the user made on
2026-12-06, before this spec was written, settle the rest of the shape:

- **The GPU's registers are reached through the kernel**, MINIX's `SYS_DEVIO` pattern, not through a
  mapped page (G2–G4). The GPU shares the fourth transport page with `vnet`, and H2 is amended so
  that a shared page is mapped to **neither** driver: both use the kernel-mediated transport.
- **The GPU is the default display.** The full boots drop `ramfb`; `ramfb` stays as a hand-run
  fallback, the way `MINIXRS_ROOT=nodisk` is (G12).

Everything else below is this slice's own design.

---

## 1. What exists, and what 6.10 changes

Verified against `main` at `42c5162`.

| Where                                    | Today                                                            | After 6.10                                                                                                              |
| ---------------------------------------- | ---------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `kernel-shared::com`                     | 15 boot procs, `vnet` (14) last; stubs 15–18; fork pool from 19  | `VGPU_PROC_NR` = 15; stubs 16–19; fork pool from 20; `NR_BOOT_PROCS` 16 (G1)                                            |
| `kernel-shared::virtio`                  | four driver rows; `assign` refuses every device in a shared page | a fifth row (`vgpu`, `VIRTIO_ID_GPU` = 16); `assign` gives a shared page's devices `Access::Devio` (G2)                 |
| `kernel-shared::callnr`                  | 18 kernel calls; `GET_FRAMEBUFFER` reply 24 bytes                | `SYS_DEVIO` (`KERNEL_CALL + 18`, G3); `GET_VIRTIO_MMIO` grows `access`; `GET_FRAMEBUFFER` grows `source`; `GET_SCANOUT` |
| `kernel/src/arch/aarch64/virtio_mmio.rs` | `[virtio] refuse … shared`; one mapped page per assignment       | devio assignments map no page and print `access=devio` (G2)                                                             |
| `kernel/src/system/`                     | no device-register call                                          | `do_devio.rs`: one register access inside the caller's own slot (G3)                                                    |
| `kernel/src/arch/aarch64/framebuffer.rs` | the firmware's framebuffer, or none                              | or a **GPU surface** the kernel allocates when there is no firmware one and a GPU was assigned (G5)                     |
| `userland.rs::load_boot_server`          | TTY's framebuffer mapped `DEVICE_RW`                             | the GPU surface mapped normal `RW` at the same `FB_VA` (G5)                                                             |
| `drivers/driver-rt`                      | `MmioTransport` only                                             | `DevioTransport` beside it, and `adopt` picks one from `GET_VIRTIO_MMIO`'s `access` (G4)                                |
| `drivers/virtio-net`                     | adopts an MMIO transport                                         | adopts whichever `adopt` hands it — on the default boot, devio (G4)                                                     |
| `drivers/virtio-gpu/`                    | —                                                                | new: `main.rs`, pure `cmds.rs` and `bringup.rs`, the `virtio-input` crate shape (G6–G9)                                 |
| `drivers/tty`                            | draws; nothing is told                                           | `NOTIFY`s `vgpu` after a `console_write` that drew on a GPU surface (G8); the renderer is not touched                   |
| `tools/qemu-run.sh`                      | `ramfb` every boot                                               | `virtio-gpu-device` on bus 25 every boot; `MINIXRS_FB=ramfb` swaps it for `ramfb` by hand (G12)                         |
| marker files, CI                         | `[fb] ok … usable=0`, `[devmap] vnet`, stub/fork-pool numbers    | the GPU lines, `vnet`'s devio lines, the renumbered stub/fork-pool lines; the screen check now judges the GPU (G13)     |
| `book/`, `docs/plan.md`                  | Phase 6 in progress                                              | Phase 6 complete; Phase 7 next (6.8's debt 24)                                                                          |

Facts the design rests on (measured 2026-12-06, QEMU 11.0.3, Homebrew edk2, against `42c5162`'s
image with `ramfb` removed and `-device virtio-gpu-device,bus=virtio-mmio-bus.25`):

- `virtio-mmio-bus.25` is transport slot 25, PA `0xa003200`, `DeviceID` 16, `Version` 2 — in the
  fourth page, beside `vnet`'s slot 24.
- **edk2 does not drive the GPU**: no GOP, so Limine reports no framebuffer (`[fb] none`) and TTY
  answers `fb none rc=-2`. A Limine framebuffer is therefore never GPU-backed, and the kernel must
  provide the scanout memory itself.

Not verified, because only running the slice can — each is a Task 0 measurement (G14):

1. That `xres=800,yres=600` on the device makes `GET_DISPLAY_INFO` report 800×600, and that a
   `screendump` after `SET_SCANOUT` of an 800×600 resource is 800×600.
2. What `screendump` does **before** the first `SET_SCANOUT` (an error, or a placeholder image) —
   F11's script must not take it as a pass or die on it.
3. The device's offered features and each queue's `QueueNumMax`.
4. That the musl fork reads neither `NR_KERN_CALLS` nor any `SYS_*` value G3 would move (the H12
   check, repeated for a new kernel call).
5. What edk2 and Limine show in a `MINIXRS_DISPLAY=window` boot with no `ramfb` (a black window
   until the first scanout is expected).

---

## 2. Decisions

### G1 — the slot: `vgpu` is boot process 15

The fifth virtio driver row, after `vnet`: `VGPU_PROC_NR` = 15, its `BootEntry`, priv slot, a
16-page DMA run (control queue, cursor queue, command buffers — the surface is not in it, G5), and a
`kernel/build.rs` archive row. The stubs move to 16–19 and the fork pool to 20; `USER_PRIV_ID` moves
with `N_IMAGE`, and 6.2's compile-time asserts on the stub priv ids catch the order. Every marker
that prints a stub or fork-pool number moves by one, in the commit that adds the slot.

**D8:** `NR_BOOT_PROCS` and the new name are emitted into `com.h`, additive (abi.md's 6.2 note: no
existing value moves, and generated headers are never committed).

*Rejected:* the GPU inside TTY (no slot, but a second device in one process, which 6.8 declined for
the keyboard).

### G2 — H2 amended: a shared page is mapped to nobody

`assign` today gives every present device in a page holding two a `SharedPage` verdict, and the
kernel prints a refusal. After 6.10 such a device, if a driver claims it, is **assigned with
`Access::Devio`**: it gets its INTID on the allow-list and its DMA run exactly as today, but **no
page is mapped** — its driver reaches its registers only through G3, which checks the slot, not the
page. A page holding one device keeps `Access::Mmio` and its mapping, so `vblk`, `vcon` and `vinput`
do not change.

H2's actual rule — the allow-list follows the device, and no driver can be handed a neighbour's
registers — holds more tightly than before: the boundary is the 0x200-byte slot. The line becomes
`[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet access=devio`; a mapped device's line is
unchanged. The `refuse` line and the `SharedPage` verdict are deleted, and with them 6.2's proof
that two devices pinned into one page produce it — replaced by G13's devio lines and a host test
that two devices in one page are both `Devio`.

The GPU goes on **bus 25, beside `vnet`**. *Rejected:* beside `vblk` (the root disk is the hot path:
every block request would pay three kernel calls); beside `vinput` (its proofs are timing-sensitive
— keys typed over QMP — and `vnet`'s are not: the capture check reads the wire, whatever transport
sent it); a sub-page granule (none exists); the PCI transport (Phase 8).

### G3 — `SYS_DEVIO`: one register access inside the caller's slot

`SYS_DEVIO` = `KERNEL_CALL + 18`; `NR_KERN_CALLS` 18 → 19 (still under `NR_SYS_CALLS` = 32). MINIX
3's call of the same name (`kernel/system/do_devio.c`) does the same for x86 ports against the
privilege's I/O table; here the table is the caller's one assignment.

| request offset | type | meaning                                  |
| -------------- | ---- | ---------------------------------------- |
| 0..4           | u32  | `DEVIO_READ` (0) or `DEVIO_WRITE` (1)    |
| 4..8           | u32  | width in bytes: 1 or 4                   |
| 8..12          | u32  | register offset within the caller's slot |
| 12..16         | u32  | value to write (ignored for a read)      |

The reply carries the value read at `0..4`. The rules are a pure, host-tested
`kernel-shared::virtio::devio_check(op, width, offset)`:

- the caller must hold an assignment with `Access::Devio` (`EPERM` otherwise — a mapped driver has
  its page and needs no second door);
- width 4: `offset % 4 == 0` and `offset < 0x200`; width 1: `0x100 <= offset < 0x200`, the device
  configuration space only, which is where virtio permits byte access (6.8, K4);
- any other op or width, or an offset outside those ranges: `EINVAL`.

The kernel performs the access through the HHDM as the probe does, volatile, at the checked width.
**Before every write it issues `dsb st`**, so that ring stores the caller made through its normal
mapping are visible to the device before a `QueueNotify` reaches it — the ordering
`Transport::notify` promises (6.2). The call is in the `k_call_mask` of the five virtio slots only.

**D8:** `SYS_*` values are emitted into `callnr.h`, so the generated header gains one name and
`NR_KERN_CALLS` grows. No existing value moves; Task 0 confirms the musl fork reads neither (G14
item 4). If it does, the slice stops and this becomes a deliberate ABI-bump question for the user.

*Rejected:* a batched call (`SYS_VDEVIO`'s shape) — bring-up is some 30 accesses once, and the
steady state is three per interrupt; a selector on `SYS_VMCTL` (a device register is not VM's
business); mapping the page read-only and trapping writes (a fault path for every notify, and reads
would still cross the slot boundary).

### G4 — `driver-rt` grows `DevioTransport`, and `adopt` chooses

`GET_VIRTIO_MMIO`'s reply grows `access` (u32 at offset 16: 0 = MMIO, 1 = devio); its `va` is 0 for
devio. `DevioTransport` implements `Transport` (H11) with each register access one `SYS_DEVIO`, and
the 8-bit config accessors as width-1 calls. `adopt` returns an `AnyTransport` enum over the two,
which implements `Transport` by delegation, so every driver stays generic and none names a
transport. `vnet` changes only where it calls `adopt`.

`vnet` on devio is 6.9's driver unchanged above the trait, and 6.9's proofs — `virtio ok … mac=`,
`tx ok`, `rx ok`, the capture check — are its re-proof. `[devmap] vnet` disappears (nothing is
mapped); `[dma] vnet` is unchanged.

### G5 — the surface: kernel-allocated RAM, mapped into TTY, scanned out by `vgpu`

When no firmware framebuffer was accepted (Limine reported none, or F2 refused the one it reported)
and the probe assigned a GPU, the kernel allocates the **GPU surface**: `ceil(pitch * height
/ 4096)` contiguous frames by `reserve_contiguous` (the DMA-run allocator: never freed, never on the
free list), at a fixed mode — `GPU_SURFACE_WIDTH` 800, `GPU_SURFACE_HEIGHT` 600, pitch 3200, `r=16
g=8 b=0`, 32 bpp, which is `ramfb`'s measured mode, so every geometry figure in the marker files and
in `fbcheck` stays. It is recorded in `framebuffer.rs` as the accepted framebuffer with `source =
Gpu`, and its range is zeroed.

`load_boot_server` maps it into TTY at `FB_VA` **normal `RW`**, not `DEVICE_RW`: it is RAM, and
`map_page_in`'s invariant (H9) forbids a device mapping of usable RAM. The renderer only ever does
aligned 32-bit volatile stores (F6), which are correct on either. The `[devmap] tty fb` line is
unchanged in shape; a firmware framebuffer is still mapped device, as before.

`GET_FRAMEBUFFER` grows `source` (u8 at offset 24: 0 = firmware, 1 = GPU). A new selector,
`GET_SCANOUT` (68), gated to `vgpu`, answers the surface's PA, width, height, pitch and format, or
`ENOENT` when there is no GPU surface (a firmware framebuffer won, G12). `vgpu` never maps the
surface: it only names its PA to the device.

The kernel's `[fb]` line: `[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469 pa=…`, printed
after the probe (the surface depends on it). `[fb] none` is printed only when neither source exists,
and stays forbidden.

*Rejected:* the surface in `vgpu`'s DMA run, mapped also into TTY (two processes' windows over one
run, and a 469-page DMA run for one driver); TTY drawing into its own memory and copying to `vgpu`
by `SAFECOPY` on every write (1.9 MB per flush through the kernel); asking the device for its
preferred mode first (the kernel maps TTY before `vgpu` runs, and a fixed mode keeps every geometry
marker).

### G6 — the crate: `virtio-input`'s shape

`drivers/virtio-gpu/` (`minixrs-virtio-gpu`, process name `vgpu`): `main.rs` the only file with a
syscall; `bringup.rs` (feature word, queue layout, the pure refusals) and `cmds.rs` (the virtio-gpu
command and response structures, encoded and decoded as bytes) host-tested; `build.rs`, `user.ld`,
branded, SPDX headers.

### G7 — bring-up: `VERSION_1` only, the control queue, one resource, one scanout

Features: `VIRTIO_F_VERSION_1` only — no `VIRGL`, `EDID`, `RESOURCE_UUID`, `RESOURCE_BLOB` or
`CONTEXT_INIT`. Queue 0 (control) is set up; queue 1 (cursor) is left disabled, which virtio
permits. Then, each command a request/response chain in the DMA run, waited for by interrupt:

1. `GET_DISPLAY_INFO` — scanout 0 must be enabled; its size is reported, not required (G14 item 1
   decides whether the device's `xres`/`yres` make it 800×600).
2. `RESOURCE_CREATE_2D` — resource 1, `B8G8R8X8_UNORM` (the in-memory byte order whose little-endian
   `u32` is `0x00RRGGBB`, i.e. `r=16 g=8 b=0`), the surface's size from `GET_SCANOUT`.
3. `RESOURCE_ATTACH_BACKING` — one memory entry: the surface's PA and length. Contiguous by G5, so
   one entry suffices.
4. `SET_SCANOUT` — scanout 0 shows resource 1, rect `0,0,800,600`.
5. One flush (G8), so whatever TTY drew before the scanout existed is shown.

Each response's type must be `OK_NODATA` (or `OK_DISPLAY_INFO` for step 1); anything else is `FAIL
<step> type=…` and the driver idles with the device left as it is.

### G8 — the flush: TTY notifies, `vgpu` transfers and flushes

After any `console_write` that drew on a `source = GPU` framebuffer, TTY sends `vgpu` one `NOTIFY`
(new `ipc_to` edge TTY → `vgpu`). `vgpu` on that notification, if nothing is in flight, posts
`TRANSFER_TO_HOST_2D` (the whole rect) and `RESOURCE_FLUSH` (the whole rect) as two chains, notifies
the device once, and waits for both. A notification arriving meanwhile sets `dirty`, and the
completion of the pair starts another if `dirty` is set. So any number of writes costs at most one
transfer in flight and one owed — the kernel's pending-notify bit coalesces the rest, the 6.8 shape
in reverse (H8).

A whole-surface transfer is 1.9 MB copied by QEMU per flush; that is the honest cost and the boot
budget measures it (G15). *Rejected:* dirty rectangles (TTY would have to report what it painted — a
request band for one consumer); TTY sending the flush as a request (`vgpu` would have to answer, and
TTY would block on a display); a timer-driven flush (a latency floor and wakeups on an idle system).

### G9 — what `vgpu` reports

- `[diag vgpu] virtio ok features=0x100000000 q0=<n> display=<w>x<h>` — once, after step 1;
- `[diag vgpu] scanout ok res=1 w=800 h=600 fmt=B8G8R8X8` — after step 4;
- `[diag vgpu] flush ok n=1` — after the first completed pair only (every later one is silent; init
  prints for ever);
- `[diag vgpu] FAIL <step> …` / `no device` / `no surface rc=…`, each once.

The format is in the line on purpose: the console's colours are grey on black, so a red/blue swap is
invisible to the screen check (section 3, mutation 5).

### G10 — the deny battery: the new selector and the new call are refused where they should be

`vgpu` runs 6.9's N8 battery shape at start: `GET_FRAMEBUFFER` → `EPERM`, and `SYS_DEVIO` at offset
`0x200` → `EINVAL` (the slot boundary) — `[diag vgpu] deny ok n=2`. `vnet`'s existing battery gains
`GET_SCANOUT` → `EPERM`, and `vblk` (a mapped driver) is not given a devio probe: one `EPERM` from a
mapped caller is asserted by a host test of `devio_check`, not a boot line.

### G11 — what a caller hears

Nothing asks `vgpu` anything. A request is answered `ENOSYS`, as `vnet`'s (N7).

### G12 — the machine: GPU every boot, `ramfb` by hand

`qemu-run.sh` attaches `-device virtio-gpu-device,bus=virtio-mmio-bus.25,xres=800,yres=600` on every
boot and drops `ramfb`. `MINIXRS_FB=ramfb` attaches `ramfb` **instead** — a hand-run fallback with
no marker pair, like `nodisk`: the firmware framebuffer wins, `vgpu` prints `no device`, and TTY
draws on `ramfb` as in 6.7 with no notification (its `source` is firmware). Any other value but
`gpu` (the default) is refused. `MINIXRS_DISPLAY=window` is unchanged and now shows the GPU's
console.

### G13 — markers

Common expected file:

- `-` `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0 usable=0`; `+` `[fb] gpu w=800 h=600 pitch=3200
  r=16 g=8 b=0 pages=469`;
- `+` `[virtio] slot=25 pa=0xa003200 id=16 ver=2 drv=vgpu access=devio`; `vnet`'s `[virtio]` line
  gains `access=devio`;
- `+` `[diag vgpu] scanout ok res=1 w=800 h=600 fmt=B8G8R8X8`, `flush ok n=1`, `deny ok n=2`;
- `[diag tty] fb ok w=800 h=600 cols=100 rows=37` and `[devmap] tty fb va=0x100000000 pages=469`
  unchanged;
- the stub and fork-pool lines renumbered (G1).

Forbidden: `+` `[diag vgpu] FAIL`, `no device`, `no surface`, and `[virtio] refuse` (the line no
longer exists; forbidding it catches a stale kernel). The reboot's seven-line set is unchanged.

### G14 — measure first

Task 0 boots the unmodified `main` image with the GPU attached and answers section 1's five
questions before any driver code, plus `QueueNumMax` and the offered feature word. A contradiction
is recorded in section 7 and, if it moves a decision, brought back before the task that depends on
it.

### G15 — the boot budget is measured, not assumed

The prescribed reading (6.9's: last required marker as a fraction of a fixed 600 s fed, typed,
musl-flavour log, branch and merge base back to back on a quiet host), recorded in the phase file.
The flush costs a 1.9 MB copy per coalesced burst and every `vnet` register access a kernel call; if
the disk boot's last marker moves past the spread 6.8 recorded, the first remedy is a dirty-row
transfer, not a timeout.

### G16 — Phase 6 closes

The PR checks 6.10's box and the phase's in `docs/plan.md` and the phase file, corrects the book's
Phase 6 and Phase 7 status lines (6.8's debt 24), and lists the phase's open debts in one place in
the phase file with their owners, so Phase 7 starts from a single list.

---

## 3. Verification

| Behaviour                                                     | Proof                                                                                  |
| ------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| A shared page's devices are both devio; a lone device is MMIO | host tests of `assign`                                                                 |
| `SYS_DEVIO`'s range and width rules                           | host tests of `devio_check`; marker `[diag vgpu] deny ok n=2`                          |
| `vnet` works over devio                                       | 6.9's `vnet` markers and `netdump: ok`, unchanged, on both full boots                  |
| The GPU is assigned to slot 15                                | marker `[virtio] slot=25 … drv=vgpu access=devio`                                      |
| The kernel allocates and maps the surface                     | markers `[fb] gpu …`, `[devmap] tty fb …`, `[diag tty] fb ok …`                        |
| Command encoding                                              | host tests of `cmds.rs` against the virtio 1.2 §5.7 layouts, byte for byte             |
| Bring-up and scanout                                          | markers `virtio ok`, `scanout ok`                                                      |
| TTY's pixels reach the display, and keep reaching it          | **6.7's screen check (`fbcheck --scrolled`) on both full boots, `ramfb` absent**       |
| `GET_SCANOUT` is refused to another driver                    | `vnet`'s `getinfo.deny ok n=2`                                                         |
| Nothing regressed                                             | all eight marker files; both full boots, the reboot, `diff-backends.sh`; both netdumps |

Mutations, each observed to move its marker or recorded as "nothing moves":

1. TTY never notifies `vgpu` → the screen shows only the bring-up flush. *Observed:* the script
   fails at the typed look (`only 1 non-blank rows`, ~107 s), not at its ceiling.
2. `vgpu` ignores `dirty` (a notify during a flush is dropped) → predicted: the screen lags and a
   later flush catches up, so likely nothing moves; recorded honestly either way.
3. `SET_SCANOUT` skipped → the dump is whatever G14 item 2 found. *Observed:* `scanout ok` and
   `flush ok n=1` still print (the line follows the step, and QEMU answers `RESOURCE_FLUSH` on an
   unscanned resource with OK); only the screen check catches it, on the placeholder.
4. `devio_check`'s upper bound removed → `deny ok` becomes `deny FAIL`.
5. `R8G8B8X8` instead of `B8G8R8X8` → `fmt=` moves; the screen check is **predicted not to move**
   (grey is symmetric), recorded beside the observed result.
6. The `dsb st` before a devio write removed → predicted nothing moves under TCG; held by reading.
7. `assign` maps a shared page as MMIO → the probe gives each driver the page; `access=devio` moves
   on both lines. *Observed:* both drivers keep working on the shared page; `deny FAIL case=1 rc=-1`
   and the forbidden `[devmap] vnet` are what catch it at boot.
8. The surface mapped `DEVICE_RW` → predicted to trip `map_page_in`'s assert at boot.

---

## 4. Documentation owed in the same PR

- `book/src/drivers/overview.md`: a `### virtio-gpu` section, the driver list, and how the surface
  and the flush work; `book/` kernel chapters: `SYS_DEVIO`, the amended probe rule, the GPU surface.
  Each touched chapter re-read end to end.
- `book/src/introduction.md`, `book/src/roadmap.md`: Phase 6 complete, Phase 7 next (G16).
- [`kernel.md`](../../conventions/kernel.md): the devio rule and the surface's mapping class.
- [`abi.md`](../../conventions/abi.md): `SYS_DEVIO`, the grown replies, `GET_SCANOUT`, the D8 note.
- [`build-and-boot.md`](../../conventions/build-and-boot.md): bus 25, `MINIXRS_FB`, the window boot.
- [`servers-and-drivers.md`](../../conventions/servers-and-drivers.md): a driver on devio; a driver
  notified by TTY.
- `tools/qemu-run.sh`'s header and bus comment; the marker files' commentary; F-series comments that
  say the framebuffer is always a device mapping.
- `docs/plan.md` and the phase file: 6.10's box, Phase 6's box, H2's operative paragraph rewritten
  (not bannered), the measurements, the open-debt list (G16).

---

## 5. Rulings to check

| #   | Ruling                                                                     | If wrong                                                                                                                     |
| --- | -------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| G1  | `vgpu` takes proc 15 and pushes the stubs and fork pool up by one          | A different slot is the same renumbering; the alternative (no slot) is the GPU inside TTY.                                   |
| G2  | The GPU shares `vnet`'s page, and `vnet` moves to devio                    | Moving the GPU to another page moves that page's driver to devio instead; `vnet` returns to MMIO by dropping one line.       |
| G3  | `SYS_DEVIO` is emitted into `callnr.h` like every other kernel call        | If the musl fork must not see it, a "not emitted" list like the `GET_*` one — but `NR_KERN_CALLS` still moves.               |
| G3  | Byte access only in configuration space                                    | A driver needing a byte register below `0x100` gets `EINVAL`; widening is one range in `devio_check`.                        |
| G5  | The kernel fixes the mode at 800×600 rather than asking the device         | A window boot shows 800×600 in a larger display; a mode from the device needs a second hand-off after `vgpu` starts.         |
| G5  | The surface is mapped normal, not device                                   | If a store pattern ever needs device semantics it would show as tearing, not a fault; reverting needs the invariant amended. |
| G8  | Whole-surface transfer per flush, no dirty rectangles                      | If the budget moves, a dirty-row range in the notify path (G15's first remedy).                                              |
| G10 | No devio probe from a mapped driver at boot; host test only                | A kernel that let a mapped driver through would pass the boot; one more battery line in `vblk` closes it.                    |
| G12 | `ramfb` becomes hand-run only; no CI boot exercises a firmware framebuffer | 6.7's device-mapping path and F5's carve lose their boot coverage; a fourth CI boot restores it.                             |
| G13 | `[virtio] refuse` is deleted, and forbidden                                | A configuration that wants a refusal (two devices, no devio driver) has to bring the verdict back.                           |

---

## 6. Out of scope

- 3D (`VIRGL`), blob resources, EDID, the cursor queue, multiple scanouts, mode setting at run time.
- Dirty-rectangle flushes (G8).
- Making `vblk`, `vcon` or `vinput` use devio; any change to the firmware framebuffer path beyond
  its `source` byte.
- Driver exit or restart (6.2's debt 1 still stands, now for five drivers).
- The PCI transport and x86_64 (Phase 8).

---

## 7. Corrections found in implementation

- **G5's condition (Task 3a):** the surface is allocated when no firmware framebuffer was
  **accepted**, not only when Limine reported none — so a refused firmware framebuffer falls back to
  the GPU, and that boot prints both `[fb] FAIL <token>` and `[fb] gpu …`. No CI boot reaches it.

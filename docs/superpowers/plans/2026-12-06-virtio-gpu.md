# Slice 6.10 — `virtio-gpu` under the same TTY renderer — Implementation Plan

**Goal:** a `virtio-gpu-device` driver on slot 15 that scans out a kernel-allocated surface TTY
draws into with its unchanged renderer, its registers reached through a new `SYS_DEVIO` kernel call
because it shares `vnet`'s transport page; the full boots switch from `ramfb` to the GPU, and 6.7's
screen check on them is the proof. Phase 6 closes in the same PR.

**Spec:** [`../specs/2026-12-06-virtio-gpu-design.md`](../specs/2026-12-06-virtio-gpu-design.md),
decisions `G1…G16`, under the phase decisions `H1…H12` of
[`../../plans/phase-6-virtio.md`](../../plans/phase-6-virtio.md), 6.2's `T1…T14`, 6.7's `F1…F13`,
6.8's `K1…K17` and 6.9's `N1…N15`. Where this plan and the spec disagree, **the spec wins** and the
plan gets corrected.

## Global Constraints

- **Branch `feature/6.10-virtio-gpu`.** Every commit `--signoff`ed and GPG-signed; never
  `--no-gpg-sign`, never `--no-verify`. **No push, no PR, no CI trigger.** Commit with an explicit
  pathspec.
- **SPDX header** first in every new `.rs` file.
- **ABI (D8):** additive only. The generated C headers are diffed against `origin/main` after Task 1
  and Task 2; the only differences allowed are `SYS_DEVIO`, `NR_KERN_CALLS` 18 → 19, the `vgpu` name
  and `NR_BOOT_PROCS` 15 → 16. If Task 0 finds the musl fork reads `NR_KERN_CALLS` or a moved value,
  **stop** and bring it to the user (G3).
- **The kernel is bare-metal only**: every kernel rule that can be pure goes in `kernel-shared` with
  host tests (`assign`, `devio_check`, the surface's geometry); `kernel/src` is proved by markers.
- **The renderer is not touched.** `drivers/tty/src/{font,grid,paint}.rs` have no diff; `reply.rs`
  only decodes the new `source` byte; `main.rs` only adds the notify.
- **`unsafe`:** new `unsafe` only in `kernel/src/system/do_devio.rs` (the volatile access) and the
  surface's mapping/zeroing in the kernel; none in `driver-rt` (`DevioTransport` is syscalls) or in
  `virtio-gpu` beyond the `driver-rt` constructors.
- **No polling** (I12): `vgpu` blocks in `receive`; every wait is an interrupt notification.
- **Overflow-safe arithmetic** for every size and offset — the surface's `pitch * height`, the devio
  offset, response lengths read from the device.
- **Boots.** `$S` is the session scratch directory. Build, then run fed with the dumper beside it as
  [`build-and-boot.md`](../../conventions/build-and-boot.md) gives the command, with per-boot
  `MINIXRS_NETDUMP`/`MINIXRS_QMP`. One boot at a time; nobody edits a `.rs` while one runs. Iterate
  stub-free, judging by the specific marker; read `check-boot-log.sh`'s whole output; apply the
  starved-boot check before believing a missing marker.
- **Mutation discipline** per
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing).
- **Markdown** wraps at 100; `~/.dprint/bin/dprint fmt` + `check` and `python3
  tools/check-md-links.py` on anything edited.

## Marker text (kernel lines' exact form is read from boots, not derived)

```text
[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet access=devio
[virtio] slot=25 pa=0xa003200 id=16 ver=2 drv=vgpu access=devio
[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469          pa= last, not asserted
[devmap] tty fb va=0x100000000 pages=469                        unchanged prefix
[diag tty] fb ok w=800 h=600 cols=100 rows=37                   unchanged
[diag vgpu] deny ok n=2
[diag vgpu] virtio ok features=0x100000000 q0=<n> display=<w>x<h>   q0/display pinned from Task 0
[diag vgpu] scanout ok res=1 w=800 h=600 fmt=B8G8R8X8
[diag vgpu] flush ok n=1
[diag vnet] getinfo.deny ok n=2
[fb] none / [virtio] refuse / [diag vgpu] FAIL / no device / no surface    forbidden
```

## Review Focus

1. **`assign`**: a page holding two present devices gives each claimed one `Access::Devio`, a lone
   device `Access::Mmio`, an unclaimed page-mate `NoDriver` — and the page-mate of a devio device is
   never mapped to anyone. `kernel-shared::virtio` tests, including a stray unclaimed device in a
   page beside a claimed one.
2. **`devio_check`**: width 4 aligned below `0x200`; width 1 only in `0x100..0x200`; `0x1FC` ok,
   `0x200` refused, `0x1FF` width 4 refused, `0xFF` width 1 refused, `u32::MAX` refused, unknown op
   and width 2 refused; a caller with `Access::Mmio` or no assignment `EPERM`. Verify each boundary
   by hand; mutation 4.
3. **The barrier**: `dsb st` precedes every devio write in `do_devio.rs`, before the volatile store,
   not after — read; mutation 6.
4. **The surface**: allocated only when Limine accepted none **and** `vgpu` was assigned; its page
   count from checked arithmetic; zeroed; mapped normal `RW` at `FB_VA`; `GET_SCANOUT` gated to
   `vgpu`, `ENOENT` when the firmware's framebuffer won. Read `framebuffer.rs` and `userland.rs`;
   mutation 8.
5. **Selector tripwires grow in the commit that adds them** (abi.md): `GET_SCANOUT`'s `const _`
   asserts and pairwise table row, its offsets in gen-c-headers' not-emitted list;
   `GET_VIRTIO_MMIO`'s and `GET_FRAMEBUFFER`'s new offsets added to their layout tests;
   `NR_KERN_CALLS`'s `== 18` assertion and the call-list test grown, not deleted.
6. **Command encoding**: every `cmds.rs` struct's size and field offsets against virtio 1.2 §5.7
   (`ctrl_hdr` 24 bytes; `resource_create_2d` 40; `attach_backing` 32 + 16 per entry; `set_scanout`
   48; `transfer_to_host_2d` 56; `resource_flush` 48; `resp_display_info` 24 + 16×24). Hand-computed
   in the test, not copied from the encoder.
7. **The flush state machine**: idle + notify → in flight; in flight + notify → dirty; completion
   with dirty → in flight again; completion without → idle; a completion while idle is a fault.
   Pure, in `bringup.rs` or its own module, host-tested; mutation 2.
8. **TTY notifies only for `source = GPU`**, after the UART and the paint, and never blocks; a
   failed notify is reported once. Read `console_write`.
9. **`vnet` over devio is 6.9's driver above `adopt`** — the diff to `drivers/virtio-net` is the
   `adopt` call and the deny battery's new row, nothing else.
10. **Renumbering**: stubs 16–19, fork pool 20, `USER_PRIV_ID`, and every marker/comment/book line
    that names the old numbers. `grep -rn` for `FORK_POOL`, `15..`, `= 19` in the touched trees.
11. **Stale claims**: "four virtio drivers", "all four transport pages", `[virtio] refuse`, "the
    framebuffer is always a device mapping", "`ramfb` on every boot", "Phase 6 in progress", "6.10 …
    stretch" across `kernel/ drivers/ tools/ tests/ book/ docs/`.

## Tasks

### Task 0: Measure first (G14)

No commit of code. Boot `main`'s image with `-device virtio-gpu-device,bus=virtio-mmio-bus.25,
xres=800,yres=600` replacing `ramfb` (a scratch copy of `qemu-run.sh` or direct QEMU), and answer:
spec §1 Q2 (`screendump` before any scanout: error or placeholder, and its size) and Q5 (window
boot: what shows before the kernel), by QMP. Q1 and Q3 (display info, offered features,
`QueueNumMax`) are answered on Task 3's first boot of the real driver, before any marker pins them —
6.9's precedent. Q4: mount the forks volume (or read `minixrs/musl-minixrs`'s `minixrs` branch via
GitHub MCP) and grep for `NR_KERN_CALLS`, `NR_BOOT_PROCS`, `KERNEL_CALL`. Results in the ledger; a
contradiction rewrites the spec before Task 1.

### Task 1: `SYS_DEVIO` and the amended probe (G2, G3)

Files: `kernel-shared/src/{virtio,callnr}.rs`, `kernel/src/system/{mod.rs,do_devio.rs}`,
`kernel/src/arch/aarch64/virtio_mmio.rs`, `kernel/src/system/do_getinfo.rs`,
`kernel/src/proc/table.rs` (k_call_mask), `tools/gen-c-headers`. Tests first: Review Focus 1, 2, 5
(the `GET_VIRTIO_MMIO` `access` field). Then the kernel. Proof: `cargo test -p
minixrs-kernel-shared`; gen-c-headers diff; a stub-free disk boot with **only `vnet`'s page shared
by a scratch second device** is not possible yet — the boot proof of this task is that the default
boot still passes `check-boot-log.sh disk` (nothing is shared yet) with `vnet` unchanged.

### Task 2: `DevioTransport`, `adopt`, `vnet` on it (G4)

Files: `drivers/driver-rt/src/{transport.rs,adopt.rs,lib.rs}` (+ a `devio.rs`),
`drivers/virtio-net/src/main.rs`. Failing check first: `vnet`'s `[virtio]` line with `access=devio`
added to the expected file, with the GPU device attached on bus 25 in `qemu-run.sh` (and `ramfb`
still there — the GPU has no driver yet, so `skip=no-module for=vgpu` needs G1's row; until Task 3
the line reads `skip=no-driver`). Proof: disk boot passes with 6.9's `vnet` lines and `netdump: ok`
over devio; `[devmap] vnet` gone.

### Task 3: the slot, the surface, the driver (G1, G5–G11)

Files: `kernel-shared/src/{com,virtio,callnr,framebuffer,uspace}.rs`, `kernel/build.rs`,
`kernel/src/proc/table.rs`, `kernel/src/arch/aarch64/framebuffer.rs`, `kernel/src/main.rs`,
`userland.rs`, `do_getinfo.rs`, `drivers/virtio-gpu/**`, `drivers/tty/src/{main,reply}.rs`,
`drivers/virtio-net/src/main.rs` (deny row), `tools/qemu-run.sh` (`ramfb` dropped, `MINIXRS_FB`),
the marker files. Tests first: Review Focus 4–7 as host tests (`cmds.rs`, the flush machine, the
surface geometry, the new selector's tripwires), observed failing against `todo!()`. Then the
expected-file lines (G13) observed failing, then the code. Answer Task 0's deferred Q1/Q3 on the
first boot and pin `q0=`/`display=`. May be split into 3a (slot + surface + selectors, proved by
`[fb] gpu` and `[diag tty] fb ok` with no scanout yet) and 3b (the driver) if 3a's review wants it.
Proof: stub-free disk and ramdisk boots pass `check-boot-log.sh`; `screendump.sh` + `fbcheck
--scrolled` passes on the GPU.

### Task 4: CI and the screen check (G12, G13)

Files: `.github/workflows/ci.yml`, `tools/screendump.sh` (only if Task 0's Q2 says the pre-scanout
dump needs handling), `docs/conventions/ci.md`. `minixrs-virtio-gpu` on the test/clippy/miri lists
as 6.9 did. Proof: `actionlint`; each changed step's shell run by hand.

### Task 5: recorded boots (spec §3, G15)

Both full boots fed and dumped with netdumps and screen verdicts; the reboot; `diff-backends.sh`;
every run-locally gate in `ci.md`; the `MINIXRS_FB=ramfb` hand boot (TTY on `ramfb`, `vgpu no
device`); the boot-budget reading against a merge-base worktree, back to back.

### Task 6: mutations (spec §3)

The eight of the spec, one at a time, predicted beside observed, reverted by snapshot and restore,
results in the ledger and the phase file.

### Task 7: the window boot, by hand

`MINIXRS_DISPLAY=window`, disk root, typed at: the console on the GPU, `kbd ok`, `vcon`'s round
trip, `netdump: ok`. The user's to run; recorded dated in the phase file. The slice may be marked
done with it owed, as 6.8's and 6.9's were.

### Task 8: documentation, trackers, Phase 6 close, the whole-branch sweep (spec §4, G16)

Everything §4 lists; H2's operative paragraph rewritten in the phase file and 6.2's spec; 6.10's and
Phase 6's boxes; the book's Phase 6/7 status lines; the phase's open-debt list; the stale-claim
sweep (Review Focus 10, 11); every touched `book/` chapter read end to end. Then the fresh
whole-branch review (diff file, spec, this Review Focus — no implementer summary) and its fix
rounds. Nothing is pushed.

## Ledger

One entry per task: its commit, what was verified, and every ruling made in it.

- **Spec approved (2026-12-06)** by the user ("Go ahead with the plan"), with the two shape rulings
  made before it: kernel-mediated registers, the GPU as the default display.
- **Plan (2026-12-06).** **Ruling:** Task 0 measures only what needs no driver (Q2, Q4, Q5); Q1 and
  Q3 are pinned at Task 3's first driver boot (6.9's precedent). *If wrong:* a display size other
  than 800×600 surfaces at Task 3 and moves G5's fixed mode or the device's `xres`/`yres` — one
  constant or one command-line option.

- **Task 0 (2026-12-06; no commit of code).** QEMU 11.0.3, Homebrew edk2, `main`'s image, `ramfb`
  replaced by `-device virtio-gpu-device,bus=virtio-mmio-bus.25,xres=800,yres=600`, no driver.
  **Q2:** `screendump` before any `SET_SCANOUT` **succeeds**, at 3 s and at 43 s, as an 800×600 PPM
  (the `xres`/`yres` size): QEMU's "display output is not active" placeholder, 684 pixels of
  `0xAAAAAA` on black — the console's own colours, in QEMU's VGA font. `fbcheck check` refuses it
  (`FAIL the cell at col=35 row=18 is not a glyph`, exit 1), so a dump caught before the scanout
  uses up one try and cannot pass; `screendump.sh` needs no change, and its gate (`stdin ok`) comes
  long after bring-up anyway. **Q5:** the same placeholder is what a window shows until the scanout
  (inferred from the dump, not looked at in a window). **Q4:** the musl fork (`origin/minixrs` at
  `ff8769aa`, read in the forks volume — GitHub code search does not index it) reads none of
  `NR_KERN_CALLS`, `NR_BOOT_PROCS`, `KERNEL_CALL` or any `SYS_*` kernel-call value; its only
  `SYS_EXIT` is in a comment. G3 stands. The slot line is `[virtio] slot=25 pa=0xa003200 id=16 ver=2
  skip=no-driver`, and the firmware still offers no framebuffer (`[fb] none`).

- **Task 1 (`af1b82f`).** `SYS_DEVIO` (`KERNEL_CALL + 18`, `NR_KERN_CALLS` 19), the pure
  `devio_check`, `Access` on every assignment, `GET_VIRTIO_MMIO`'s `access` at offset 16, the
  refusal verdict and line gone. Host tests: kernel-shared 270 passed / 13 failed against stubs,
  then 283 passed (273 at the base); gen-c-headers 59 (58). The generated headers differ from the
  base by `SYS_DEVIO 0x612` and `NR_KERN_CALLS 19` only. Clippy (workspace, kernel both feature
  sets, `mfs --features server`), `fmt`, `dprint` clean. A stubs-on fed, typed disk boot passed all
  224 marker checks, `screendump.sh` (typed, scrolled) and `netdump: ok tx=1 rx=1`, `vnet` still
  MMIO. A scratch boot with a GPU on bus 25 printed `[virtio] slot=24 … drv=vnet access=devio`, no
  `[devmap] vnet`, and `vnet` faulting at VA 0 (`[pf] proc=v far=0x0`, SIGSEGV) — Task 2's to fix;
  note that this failure prints **no** `FAIL` line, only a missing `virtio ok`. Reviewed by the
  coordinator against G2/G3: barrier before the store on both write arms, the mask, the error paths.
  **Rulings:** *the task's boot was stubs-on, not the plan's stub-free* (a stub-free boot cannot
  pass `check-boot-log.sh` — the plan was wrong; corrected here). *`devio_check` returns a typed
  `DevioReq`; the `DEVIO_*` payload constants are not emitted into C, by a new test* — if wrong, a C
  caller needs them emitted, additive. *`SYS_DEVIO` is cleared from every non-virtio `SRV_T` mask*,
  so such a caller hears `ECALLDENIED`, not `EPERM`; held by reading, no boot line — and
  `kernel.md`'s "every `SRV_T` row holds the full kernel-call mask" is now stale (Task 8).
  *Presence, not claim, decides devio:* a duplicate, module-less or driverless page-mate still makes
  its neighbour devio. *The access goes through the cacheable HHDM alias*, as the spec says — no new
  risk, since the kernel already writes the PL011 (`main.rs`) and the GIC (`gic.rs`) through it, but
  a hardware port must give the kernel Device mappings for all three; **debt** for Task 8's list,
  owner Phase 8 or the first non-QEMU target. Task 3 must update
  `the_default_machines_shared_page_makes_vnet_and_its_mate_devio` (slot 25 becomes `Assigned`).

- **Task 2 (`0ee46cb`).** `DevioTransport` (no `unsafe`; `sys_devio` in `server-rt::kcall`),
  `AnyTransport` from `adopt` by a pure `window_verdict`, the GPU attached on bus 25 with `ramfb`
  kept. Host tests: `driver-rt` 175 (171), miri 175; workspace 1627 passed; two mutations of the new
  pure code each caught. Markers written first and observed MISSING against the old code (`vnet`
  faulting at VA 0). Stubs-on fed, typed boots: disk **227** markers, ramdisk **227**, each
  `netdump: ok tx=1 rx=1` and screendump `typed=yes`, `scrolled=yes`. `vnet` over devio prints 6.9's
  lines unchanged (`virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=…`, `rx ok len=64`, `tx
  ok len=42`). Reviewed by the coordinator. **Finding:** with two displays attached, QMP
  `screendump` takes the **first graphic console in command-line order** — GPU before `ramfb` dumped
  the placeholder and failed three looks; `ramfb` now precedes it until Task 3 removes `ramfb`.
  **Rulings:** *a refused devio access prints `devio FAIL …` once and then reads 0 / drops the
  write*, not a panic (the drivers' panic handler spins silently); `devio FAIL` is forbidden. *The
  register sequences are shared by a private `Regs` trait across both transports*, so their order
  cannot drift — a larger `mmio.rs` diff, `unsafe` blocks moved unchanged. *Devio's `notify` uses a
  compiler fence*; the hardware barrier is the kernel's. *An MMIO VA that is 0 or not 0x200-aligned
  is refused at adopt.* *All four drivers changed their one `MmioTransport` type name to
  `AnyTransport`* — Review Focus 9's "only the `adopt` call" was not achievable once `Adopted`'s
  field changed type; the plan was wrong. `[devmap] vnet` and `devio FAIL` added to the forbidden
  file. Stale text for Task 8: `virtio-net/src/main.rs` (lines ~41, ~120), `servers-and-drivers.md`
  (driver-rt's `unsafe` list, "builds the `MmioTransport`", "four virtio driver procs"),
  `build-and-boot.md` (the device list), `testing-and-markers.md` (~171, the `vnet` line).

- **Task 3a (`ff2f8bb`).** The `vgpu` slot (proc 15; stubs 16–19, fork pool 20, `USER_PRIV_ID` 21),
  the fifth driver row, the GPU surface (`[fb] gpu …`, 469 pages, mapped normal `RW`),
  `GET_FRAMEBUFFER`'s `source` at 24, `GET_SCANOUT` (68) with its three tripwires grown, TTY
  decoding `source`, `vnet`'s battery `n=2`, and a **placeholder** `vgpu` that asks `GET_SCANOUT`
  and idles. Host tests: workspace 1640 passed (1627); new tests observed failing first. Generated
  headers differ from `1c3980f` by `NR_BOOT_PROCS 16`, `VGPU_PROC_NR`, `VGPU_EP` only. Stubs-on fed,
  typed boots: disk and ramdisk **233** markers each, `netdump: ok`, screendump passing. A scratch
  boot without `ramfb` printed `[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469
  pa=0x40050000`, `[devmap] tty fb va=0x100000000 pages=469`, `[diag tty] fb ok w=800 h=600 cols=100
  rows=37` and `[diag vgpu] surface ok …` with no fault. Reviewed by the coordinator. **Rulings:**
  *a placeholder ELF is packed in 3a*, since with no module the probe assigns no GPU and no surface
  can exist. *`MINIXRS_FB` waits for 3b's flip; 3a's scratch boot used a scratch runner.* *A refused
  firmware framebuffer plus a GPU allocates the surface* — the spec said "Limine reports none"; G5
  amended (spec §7). *`[dma] vgpu` is a required marker* (vnet's is not — 6.9's debt 10 stands).
  *TTY refuses an unknown `source` byte* (`fb FAIL source`). *`user_stub.S`'s hard-coded endpoints
  (found and moved; nothing ties them to `com.rs`)* — **debt**, a future slot that forgets them
  fails only at boot. *The surface's normal mapping would be freed if TTY were ever torn down* —
  **debt**, the DMA runs' (6.2's debt 1). **Coordinator's ruling for 3b:** DS holds 16 keys and (as
  first counted here, wrongly) 15 processes publish — corrected at 3b: 12 publish, 13 keys with DS's
  own; **`vgpu` will not publish** — nothing retrieves it and TTY notifies it by `boot_endpoint` —
  so the slice adds no DS key. *If wrong:* one call to restore; the margin is then two. Stale for
  Task 8: fbcheck's fixture `child_nr=19`; `book/src/drivers/overview.md` (~390), `abi.md` ("now
  15"), `kernel.md` (demo stubs, `GET_FRAMEBUFFER`), the phase file's H1; CI lists gain
  `minixrs-virtio-gpu` (Task 4).

- **Task 3b (`a90d5fd`).** The real `vgpu` (`cmds.rs`, `flush.rs`, `bringup.rs`; constants checked
  against QEMU's `include/standard-headers/linux/virtio_gpu.h` at `1774f22`), TTY's notify, the GPU
  by default and `MINIXRS_FB=ramfb` by hand, G13's markers. Host tests: 28 of 33 failed against
  `todo!()` first, then 33 passed, miri 33; workspace 1670 (1640). Markers observed MISSING against
  the 3a placeholder first. Stubs-on fed, typed boots, **`ramfb` absent**: disk and ramdisk **241**
  markers each, `netdump: ok tx=1 rx=1` each, screendump `typed=yes` and `scrolled=yes` on both —
  **the slice's proof, on the GPU**; the reboot 7 of 7; `diff-backends.sh` PASS; the dump looked at
  by eye as a PNG. **Spec §1, Q1/Q3:** `GET_DISPLAY_INFO` gives scanout 0 enabled at 800×600 and the
  dump after the scanout is 800×600; the device offers `0x10130000002` (EDID, INDIRECT_DESC,
  EVENT_IDX, VERSION_1, RING_RESET) and `QueueNumMax` is 1024 for both queues. Pinned: `virtio ok
  features=0x100000000 q0=8 display=800x600`, `scanout ok res=1 w=800 h=600 fmt=B8G8R8X8`, `flush ok
  n=1`, `deny ok n=2`. The hand `MINIXRS_FB=ramfb` boot: `[fb] ok … usable=0`, `vnet` back on MMIO
  (`[devmap] vnet` printed, its page holding one device), `[diag vgpu] no device`, TTY on `ramfb` —
  G12 as written (the coordinator's brief wrongly expected `no surface`). DS: 12 processes publish,
  13 keys of `CAP` 16. Reviewed by the coordinator: the flush machine (a notify in flight marks
  dirty; the pair's second completion re-posts; a completion while idle is a fault) and TTY's notify
  (GPU source only, after a write that changed the grid). **Rulings:** *TTY's failure line is `[diag
  tty] fb notify FAIL rc=…`, once, forbidden; it notifies only when the grid changed.* *No `ipc_to`
  edge was added* — `SRV_T` rows already reach every active slot. *Transport failures print `virtio
  FAIL step=…`, command failures G9's `FAIL <step> …`, a serving fault `FAIL io …`, all forbidden.*
  *The deny battery runs after bring-up and expects `EPERM` from devio when adopt failed*, so a
  `ramfb` boot still prints `deny ok n=2`. *`GET_SCANOUT`'s reply is checked by a pure
  `surface_verdict` (pitch must equal width × 4) before the device is touched.* *Bring-up waits by a
  receive filtered to `HARDWARE`, as `virtio-blk`'s `submit`; TTY's early notifies stay pending.*
  *The first flush is completed by the main loop.* *A flush response of the wrong type marks the
  driver broken without `FAILED`.* *`qemu-run.sh` has no display-less mode any more*; a no-display
  boot is run by hand from the printed command line. Stale for Task 8: `build-and-boot.md` (~160,
  ~567), `testing-and-markers.md` (157–168, the totals history), `ci.md` (~214), `ci.yml` (~675,
  "the ramfb screen"), `servers-and-drivers.md` (every virtio driver publishes), the book's driver
  chapter, the 6.7 block heading in `qemu-boot.expected`; CI lists (Task 4).

- **Task 4 (this commit; the coordinator's).** `minixrs-virtio-gpu` joins the `miri` job's list (its
  tests drive `driver-rt`'s DMA region over host pages, as `vnet`'s do: 33 tests, 3.5 s under Miri
  locally); the workspace-wide test, clippy and coverage jobs and the per-member geiger loop need no
  edit. The QEMU install step asks for `virtio-gpu-device` by name (`-M none -device help`), as
  6.9's asks for slirp — run by hand, `guard-ok`. `ci.yml`'s screen-check comment and `ci.md`'s Miri
  and unmeasured-on-CI paragraphs say the screen is the GPU's. `actionlint`: four SC2094 notes, all
  four present on `main`, none new. `screendump.sh` is unchanged (Task 0). **Ruling:** *a runner
  firmware that drove the GPU (a GOP) would fail loudly* — Limine would report a framebuffer, no GPU
  surface would be allocated, and `vgpu` would print the forbidden `no surface` — so no guard for it
  beyond the marker files. *If wrong:* CI's first run says so by name.

- **Tasks 5 and 6 (a subagent; no commits; coordinator-reviewed).** Boots ran at `a83089d` code; the
  confirming boot at `180a559` (docs only since). **Gates:** fmt, dprint, every clippy form, `cargo
  test --workspace` 1670 passed / 1 ignored, Miri over CI's ten crates 987 passed / 6 ignored,
  `gen-c-headers` plus the three-triple and errno checks, `cargo audit`, `cargo deny`, DCO (12
  commits), `boot-relevant` 14/14, `check-netdump --self-test` 20/20, `check-md-links` 0 broken.
  Headers differ from the merge base by exactly `SYS_DEVIO`, `NR_KERN_CALLS` 19, `NR_BOOT_PROCS` 16,
  `VGPU_PROC_NR`/`VGPU_EP`. `shellcheck` (SC1007 in `build-musl.sh`) and `actionlint` (four SC2094)
  findings are all present on `main`. **Boots** (musl, stubs on, fed, typed): disk and ramdisk 241
  checks each, `netdump: ok tx=1 rx=1`, screen `typed=yes`/`scrolled=yes`; reboot 7/7;
  `diff-backends` PASS; the `MINIXRS_FB=ramfb` hand boot as G12. **Budget** vs `42c5162` (own
  worktree, 224 checks passed there): disk 55.23 % vs 55.39 %, ramdisk 43.00 % vs 38.54 %; a second
  disk boot of the same tree read 65.46 % — inside the spread, G15 not triggered, no timeout moves.
  **Mutations:** 4, 5, 6, 7, 8 as predicted (7 moved more: one page mapped into both drivers, both
  still working, caught by `deny FAIL case=1 rc=-1`, the forbidden `[devmap] vnet` and 8 host
  tests); 2 moves nothing at the call site (a stale screen is still a valid earlier stretch of the
  log), its helper form fails 3 host tests. **Spec errors** (spec §3 corrected): mutation 1 fails at
  the *typed* look ("only 1 non-blank rows", ~107 s), not the ceiling; mutation 3 does **not**
  remove `scanout ok` (printed after the step, and QEMU answers `RESOURCE_FLUSH` OK with no scanout)
  — only the screen check catches it. **Process find:** restoring a snapshot with `cp -p` keeps the
  old mtime and cargo keeps the mutated build; one mutation-6 boot carried mutation 7 and was
  discarded and re-run. `testing-and-markers.md` gains the rule. **Rulings:** *the ramdisk's
  4.5-point slowdown is read as spread, not cost*; if wrong, the whole-surface flush is the suspect
  and CI's ramdisk timing shows it. *A skipped `SET_SCANOUT` has only the screen check as its
  guard*; no marker is added for it.

- **Task 8 (`180a559` docs by a subagent; `1ee87de`, `ad0f383` by the coordinator).** Twenty
  Markdown files: the book's drivers, boot, memory, IPC, build, syscalls, mapping, architecture,
  servers, introduction and roadmap chapters; six convention files; the trackers (6.10 checked,
  Phase 6 complete, H2 rewritten, the open-debt list at Phase 6's close). Tasks 5–6's results filled
  in. Eleven stale comments in code, tools and marker files corrected (comments only; no boot
  needed). A `git grep` sweep for four-driver, fifteen-process and ramfb-default claims finds
  nothing outside the dated planning trees. **Ruling:** *`tools/fbcheck/src/check.rs`'s fixture
  keeps `child_nr=19`* — it is a verbatim line of an earlier measured log and tests parsing, not
  today's process table. *If wrong:* a cosmetic fixture, nothing reads it as current.

- **Whole-branch review (a fresh reviewer; diff, spec and Review Focus only).** Nothing important;
  every focus item held (`devio_check`'s bounds by hand, the call-mask clearing, H2, the surface,
  the gates, `cmds.rs` against §5.7, the flush machine, the renumbering, D8). Seven nits, all fixed
  in one commit: (1) a latent bug — `vgpu`'s deny battery inferred "holds a devio assignment" from
  `adopt` succeeding, so a GPU alone in its page (MMIO, a hand machine with no `vnet`) would print
  the forbidden `deny FAIL case=1`; it now asks the kernel's `GET_VIRTIO_MMIO` again through a pure
  `devio_deny_want`, with a host test that fails under the old rule (mutated and observed), and a
  default and a `ramfb` short boot both still print `deny ok n=2`; (2) `kernel/build.rs`'s chain
  comment claimed `ds < vgpu`; (3) `userland.rs`'s priv-slot numbers (0..21, 25); (4)
  `servers-and-drivers.md`: TTY does know the source, `Screen::store` does not; (5) `reply.rs`'s
  future tense; (6) `Flush::completes_pair`'s doc; (7) `abi.md` claimed `NR_BOOT_PROCS` moves no
  value — it now says the value moves and why that is safe. **Ruling:** *the MMIO-alone vgpu case is
  proved by the host test only*; the runner cannot drop `vnet`, so no boot reaches it. *If wrong:*
  only a hand machine sees it.

- **Task 7 (2026-12-07, at `ced625e`; run by the coordinator, judged by the user).** A
  `MINIXRS_DISPLAY=window` fed disk boot. The user's capture shows the console on the GPU, zoomed to
  the window, scrolled, and current with the serial log — both end at `stdin ok n=15`, where init
  waits for `Minix.rs kbd!`. The only key the guest saw was a lone Shift (`code=42`, TTY's `kbd ok
  n=4`, one record), so no echo was expected; checked that the echo path goes through
  `console_write`, which notifies `vgpu`. **Ruling (the user's):** *recorded as passed* without the
  typed line, `vcon`'s round trip or the capture by hand — those rest on Task 5's fed, typed boots.
  *If wrong:* a window-only fault in echo-to-screen would surface at the next hand boot.

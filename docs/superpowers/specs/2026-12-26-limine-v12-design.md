# Pre-Phase-7 chunk 11 — Limine v12, and base revision 6

**Status:** approved 2026-12-26; amended the same day with what implementation found — the decisions
below read as built, and [§9](#9-corrections-found-in-implementation) lists what changed. **Phase
file:** [`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-11-limine-v9x-to-the-current-major).
**Branch:** `chore/phase-7-prep-chunk-11`.

**Goal:** the bootloader is a supported release. The pin moves from v9.6.7 to v12.12.0, and the
kernel stops depending on the two things base revision 2 gave it for free and no later revision
does: FP/SIMD already enabled at entry, and every device below 4 GiB already mapped.

**The ruling this spec carries out** (the user's, 2026-12-26): **v12.12.0 with base revision 6**,
over staying on revision 2 with v10.8.5, and over splitting the kernel work into a PR of its own.

**Debt paid:** the comment in `kernel/src/arch/aarch64/limine.rs` that has promised since Phase 1
that "Phase 2 … will move this back to 3". **Corrected in the phase file:** the chunk's premise that
staying on revision 2 under a newer Limine is "the small change" — it is not available at all
([§1](#1-what-exists)).

## 1. What exists

Read on 2026-12-26: this tree at `a275b234`, Limine at tag `v12.12.0` (`08185e5f`), and the protocol
specification at `limine-protocol` `877c2d4c` — the commit v12.12.0's own `bootstrap` builds
against.

**The pin.** `external/limine/Makefile` downloads the GitHub archive of commit `ee5d29c` — "Binary
release v9.6.7", the head of the `v9.x-binary` branch — and extracts `BOOTAA64.EFI` and `limine.h`
from it by path. `tools/qemu-run.sh` runs that Makefile only when `dist/BOOTAA64.EFI` is missing.

**What upstream did in three majors, for this boot:**

| Release | Change                                                                                 | Effect here                                                                           |
| ------- | -------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| 10.0.0  | KASLR off by default; BIOS-only changes                                                | none                                                                                  |
| 11.0.0  | **aarch64: every base revision but 6 dropped.** The loader panics on a lower one       | the kernel must ask for 6                                                             |
| 12.0.0  | **Binaries are release assets; the `-binary` branches end at v11.** Secure Boot hashes | the Makefile's fetch is rewritten                                                     |
| 12.0.0  | `interface_*_colour` options take hex                                                  | none: `tools/limine.conf` sets neither                                                |
| 12.6.0  | GPTs are validated "against the checks UEFI requires"; MBRs need `0xAA55`              | `tools/mkimage`'s table is now checked by Limine                                      |
| 12.9.5  | global options must precede the first entry                                            | none: `limine.conf` already does                                                      |
| 12.12.0 | UEFI memory is claimed from the firmware as Limine allocates, not all at start         | the memory map's shape may move ([B8](#b8-what-may-move-and-is-measured-not-assumed)) |

`timeout`, `serial`, `protocol` and `kernel_path` (now an alias of `path`) all still exist. The six
request IDs, both markers and the base-revision magic in `limine.rs` are all present, unchanged, in
the new `limine.h`. The framebuffer response has grown to revision 2 by appending; the kernel reads
revision 0's fields through a pointer and is unaffected.

**The release asset.** `limine-binary.tar.gz` at tag `v12.12.0`, sha256
`c79f417dbda8f431c6907f1306da83205fe4200130d7d5011786d290e860ff40` (downloaded and hashed; it
matches the digest GitHub records). It holds `limine-binary/BOOTAA64.EFI` and **no `limine.h`** —
the header now lives only in the `limine-protocol` repository, at `include/limine.h`.

**What revision 6 changes at `_start`**, against what the kernel assumes today:

1. **`CPACR_EL1` is 0.** The kernel target enables NEON, so compiled kernel code uses `q` registers,
   and `trap.S`/`interrupt.S` save and restore them on every entry. Both say why that works: "the
   kernel never writes `CPACR_EL1`, and FPEN arrives as `0b11` from UEFI/Limine". Under revision 6
   the first FP instruction the kernel executes traps (ESR EC `0x07`): a kernel exception if it
   falls after the vectors are installed, a silent hang if before.
2. **The `[0, 4 GiB)` direct map is gone.** From revision 3 the HHDM maps memory-map regions only,
   by type; from revision 4 that includes `RESERVED_MAPPED` and ACPI. QEMU `virt`'s devices are in
   no memory-map entry. The kernel reaches four of them at `hhdm + phys`, all through that map: the
   PL011 (`0x0900_0000`, from the first line of `kmain`), GICD and GICR (`0x0800_0000`,
   `0x080A_0000`), and the 32 virtio-mmio slots (`0x0A00_0000`, by the boot probe and by
   `SYS_DEVIO`). Each is today a **Normal write-back cacheable** mapping of device registers, which
   `docs/conventions/kernel.md` records as a known and accepted wrong ("the cacheable HHDM alias").
3. **`MAIR_EL1` is fully specified** (from revision 4): Attr0 is `0xff`, Attr1 is the framebuffer's
   type, and the other six are guaranteed unused — they read `0x00`, which is Device-nGnRnE.
4. **Entry may be at EL2** when the firmware runs Limine at EL2 on a VHE core. QEMU `virt` as
   `tools/qemu-run.sh` starts it (`-M virt,gic-version=3 -cpu cortex-a72`, no `virtualization=on`)
   has no EL2, so entry stays at EL1.
5. **`TCR_EL1` and `SCTLR_EL1` are specified field by field.** `assert_tcr_el1_ttbr0_ready` checks
   `T0SZ = 16`, `TG0 = 0` and `AS = 0`, all of which revision 6 guarantees; it reports but does not
   enforce `SH0`, which moves from Outer to Inner Shareable.

The kernel never builds a TTBR1 tree of its own: it runs for its whole life on Limine's, and
`TTBR1_EL1` is never written. Process address spaces (`AddrSpace`, TTBR0) are unaffected by all of
the above, including the device mappings drivers hold.

## 2. Decisions

### B1. Pin v12.12.0, by tag and by hash

`external/limine/Makefile` records `LIMINE_VERSION = 12.12.0` and the asset's sha256, downloads
`releases/download/v$(LIMINE_VERSION)/limine-binary.tar.gz` to a file named for the version,
verifies the hash with `shasum -a 256 -c` before extracting, and extracts `BOOTAA64.EFI`. A release
asset can be replaced upstream where a commit cannot; the hash is what makes the pin a pin.

**Rejected:** verifying upstream's GPG signature instead of, or as well as, the hash. It needs the
maintainer's key fetched from a keyserver on every CI run and proves only who signed, where the
in-tree hash proves the bytes are the ones this chunk booted. **Rejected:** building Limine from
source at the tag — it needs a cross toolchain CI does not have, to produce what upstream ships.

### B2. `limine.h` comes from `limine-protocol`, pinned to the commit the loader was built against

The Makefile fetches `include/limine.h` from `limine-protocol` at `877c2d4c…` — the commit
v12.12.0's `bootstrap` names — by raw URL, hash-checked like the tarball. It stays what it is today:
a reference copy in `dist/`, gitignored, that the Rust bindings are compared against by hand.

### B3. `qemu-run.sh` runs the Makefile on every boot

Today it fetches only when `BOOTAA64.EFI` is absent, so a tree that already holds v9's binary would
go on booting it. `make -C external/limine` is a no-op when the versioned tarball is present, so it
runs unconditionally. The kernel also refuses the wrong loader itself
([B7](#b7-the-kernel-says-which-revision-it-got-and-refuses-any-other)).

### B4. The kernel asks for base revision 6

`BASE_REVISION`'s third word becomes 6. The comment explaining revision 2 goes; the module comment
states what revision 6 guarantees and which guarantees the kernel uses.

### B5. `_start` enables FP/SIMD before any Rust runs

`entry.S` writes `CPACR_EL1.FPEN = 0b11` and an `isb` before `bl kmain`. Both levels, because the
servers and every C program use `q` registers at EL0 and the kernel's own code does at EL1. The
comments in `trap.S` and `interrupt.S` that credit Limine with the setting are rewritten to name
`entry.S`. Nothing else about the FP context changes.

**Rejected:** building the kernel without NEON and enabling `FPEN` for EL0 only. It would make the
`q` save and restore the kernel's only FP use, which is attractive, and is a target-feature change
to every kernel crate with a boot-time cost of its own — not this chunk's.

### B6. The kernel maps its own devices, at the addresses it already uses

A new `kernel/src/arch/aarch64/kmmio.rs` installs four ranges into Limine's TTBR1 tree at `hhdm +
phys`, as **4 KiB pages of Device memory**, read-write, never executable, EL1 only:

| Device      | Physical range               | Pages |
| ----------- | ---------------------------- | ----- |
| PL011       | `0x0900_0000` + 4 KiB        | 1     |
| GICD        | `0x0800_0000` + 64 KiB       | 16    |
| GICR, CPU 0 | `0x080A_0000` + 128 KiB      | 32    |
| virtio-mmio | `0x0A00_0000` + 32 × `0x200` | 4     |

The table is one `const` array, each row built from the constant its driver module already exports
(`PL011_PHYS_BASE`, `GICD_PHYS_BASE`, …), so a device moved in one place moves in both.

- **Same virtual addresses.** `uart.rs`, `gic.rs`, `virtio_mmio.rs` and `do_devio.rs` keep computing
  `hhdm + phys`; none of their code changes, only the comments that name the blanket map.
- **It runs first.** `kmain` calls it before `set_uart_base`, so it can use no allocator and print
  nothing. Its table pages come from a small static pool in `.bss` (one L1, one L2 and three L3
  tables are the most the four ranges need; the pool holds six), whose physical addresses come from
  the kernel-address response. It reads Limine's tables through the HHDM — they are in
  bootloader-reclaimable memory, which revision 6 maps and this kernel never reclaims.
- **It descends, it does not assume.** Where Limine already has a table at a level, the walker uses
  it; where the slot is empty, it installs one from the pool. A **block or page already present**
  where a device page should go is a refusal, not an overwrite.
- **The PL011 row goes first**, so that a refusal on any later row can be reported: the function
  returns a `Result`, and `kmain` panics with the row and level once the UART is up. A refusal on
  the PL011 row itself is a hang with no output, which is what any failure before the UART already
  is.
- **The MAIR index is read, never written** — the rule in `mmu.rs` stands. `init_device_attr_idx`'s
  scan moves into a function the early mapper calls too; under revision 6 it finds an unused byte
  (Device-nGnRnE) at index 1 where there is no firmware framebuffer and at index 2 where there is.
  `userland_bootstrap` still prints the forensic `[mair]` line.
- **TLB.** The walker only fills entries that were invalid, so no break-before-make is owed; it ends
  with `dsb ishst; isb` — on every return, a refusal included, since a refusal is reported through
  the PL011 page just installed — so the new entries are visible to the next instruction.

This is the part of the chunk that is new kernel mechanism. What it buys beyond the upgrade: kernel
MMIO becomes Device memory for the first time, and a stray kernel access below 4 GiB faults instead
of reading whatever is there.

**Rejected:** mapping the whole first gibibyte as Device 2 MiB blocks. One table, no L3s, and it
would cover every device `virt` has or will have — and would keep the property being retired, that
any physical address below RAM is readable from the kernel by accident. **Rejected:** a kernel-owned
TTBR1 tree. It is where this ends up (and what x86_64 will want), and it replaces the mappings the
kernel is executing from; nothing in Phase 7 needs it. **Rejected:** new virtual addresses for the
devices in a kernel MMIO window, which is cleaner and touches every device module for no change in
behaviour.

### B7. The kernel says which revision it got, and refuses any other

`kmain`'s `HHDM offset:` line is joined by one that is asserted in the common marker file:

```
[limine] base revision 6 el=1
```

read from the tag's second word (which a revision-3-or-later loader sets to the revision it used)
and from `CurrentEL`. A loader that did not grant 6, or an entry at any level but EL1, is a panic
naming what was found — after the UART is up, which it is under a v9 loader too: that loader boots
this kernel at revision 3, and `kmmio` maps the PL011 there as anywhere. The existing "base revision
unsupported" `else` arm, which prints and carries on, becomes that panic.

**Rejected:** supporting EL2 entry. It needs `CPTR_EL2` and a decision about running the kernel
under VHE, and no machine this project boots enters there.

### B8. What may move, and is measured not assumed

Task 0 boots `main` and records, and the last task re-reads on the branch:

- the memory map — entry count and types, the number of `MEMMAP_USABLE` regions against `frame.rs`'s
  `MAX_REGIONS = 16`, and total usable frames (12.12.0's lazy claiming; revision 5's
  `RESERVED_MAPPED` runtime regions);
- whether Limine accepts `tools/mkimage`'s GPT (12.6.0). If it does not, the defect is `mkimage`'s
  and is fixed there, with a host test for the field Limine rejected;
- the bytes the firmware and Limine put on the serial port before the kernel's first line, which
  `tools/feed-console.sh` waits out (about 800 today);
- the time to the kernel's first byte, against the boot budget, on both full boots;
- the framebuffer line on `ramfb` — `[fb] ok w=800 h=600 pitch=3200 r=16 g=8 b=0 usable=0` is
  asserted, and Limine now corrects some firmware geometry before reporting it.

A number that moves is recorded in the tracker with both values. A marker that moves is changed only
with the reason beside it.

### B9. The order keeps every commit bootable, and the loader is never the second variable

v9.6.7 supports revision 3, which already withholds the blanket map. So B5 and B6 are built and
proved **under the old loader**, with the kernel asking for revision 3, and only then do the pin and
the revision move together — the last code commit changes the bootloader and the number 3 to 6, and
nothing else. If Task 0 finds v9.6.7 does not grant revision 3, B5 and B6 land in the same commit as
the pin and this section is corrected.

## 3. What moves that nobody asked to move

- **Kernel device access changes memory type**, cacheable to Device, for the GIC, the PL011 and
  every `SYS_DEVIO` access. No ordering the code relies on is weakened — `do_devio` keeps its `dsb
  st` — but it is a change to every interrupt and every devio call, and the boot budget is where it
  would show.
- **`kernel.md`'s rules about the cacheable alias are rewritten**, not annotated: the devio rule,
  the probe's, and the `MAIR` rule's account of what Limine programs.
- **`[mair] device attr_idx=…`** could have printed a different index; it does not (1 on `gpu`, 2 on
  `ramfb`, before and after). It is forensic and unasserted.
- **A developer's `external/limine/dist/`** is refetched on the next boot (B3).
- **CI's "Fetch Limine bootloader (pinned commit)" step name** describes the old fetch.

## 4. Out of scope

A second bootloader; x86_64 (Phase 8 picks up this pin, and on x86 revisions 4 and 5 still exist);
EL2 entry; a kernel-owned TTBR1; removing NEON from the kernel; reclaiming bootloader memory; using
any request the kernel does not already make.

## 5. Verification

- **Host:** fmt, both clippies, the workspace tests, rustdoc, DCO, dprint, links. The kernel has no
  host tests; `kmmio`'s index arithmetic is `const`-asserted where it can be.
- **Boots, each fed and typed, at each of B9's two steps:** `gpu` full, the reboot, `ramfb` full,
  the stubs set — each full boot passing its own kind and failing the other's, both screen verdicts
  on both full boots. `ramfb` is the one that matters most: it is the boot on which Limine hands the
  kernel a framebuffer.
- **Marker:** `[limine] base revision 6 el=1` in `tests/qemu-boot.expected`.
- **Mutations**, each observed to move a marker and reverted:

  | Mutation                                   | Expected                                                    |
  | ------------------------------------------ | ----------------------------------------------------------- |
  | the `CPACR_EL1` write removed (B5)         | a kernel exception, EC `0x07`, before any server starts     |
  | the PL011 row removed (B6)                 | no kernel output at all: `minix.rs booting on aarch64` lost |
  | the GICD row removed                       | a kernel data abort at GIC init, after the banner           |
  | the virtio-mmio row removed                | a kernel data abort at the probe                            |
  | the request put back to revision 2 (B4)    | Limine's own panic; no kernel output                        |
  | v9's `BOOTAA64.EFI` under the final kernel | B7's panic, naming the revision granted                     |
  | the tarball's recorded hash altered (B1)   | `make -C external/limine` fails before extracting           |

  **No proof is available for the walker's refusal of an occupied slot** (B6): nothing on this
  machine occupies one, and the kernel has no host tests. It is held by review.
- **Measurements:** B8's list, `main` against the branch, in the tracker.

## 6. Documentation owed in the same PR

`book/src/boot/overview.md` (the entry state, the boot sequence's first step, the pin),
`book/src/memory/overview.md` ("Limine maps all physical memory" becomes what is mapped and by
whom), `book/src/build.md`, `book/src/drivers/overview.md`; `docs/conventions/kernel.md` and
`build-and-boot.md`; `phase-7-prep.md` (chunk 11 rewritten as built, and the measurements),
`phase-6-virtio.md` (6.10's debt, paid) and `plan.md` (the box, and the prep closed); the marker
files' commentary; the comments named in §3. No `CHANGELOG.md` entry: it is one per release of the
library crates, and none of the five changed.

## 7. Rulings to check

| Ruling                                                       | If wrong                                                                                  |
| ------------------------------------------------------------ | ----------------------------------------------------------------------------------------- |
| B1: sha256 pin, no GPG check                                 | add the check to the Makefile and a key import to CI; nothing else moves                  |
| B2: `limine.h` from `limine-protocol` at the loader's commit | a one-line URL change; the file is reference only                                         |
| B5: FPEN for EL1 and EL0, NEON kept in the kernel            | a target-feature change across the kernel crates and a re-measured boot                   |
| B6: exact 4 KiB device pages, not the whole low gibibyte     | each new kernel-reached device needs a table row, or it faults at first touch — visibly   |
| B6: devices stay at `hhdm + phys`                            | moving them later touches the four device modules and the table                           |
| B6: Limine's TTBR1 tree extended, not replaced               | a kernel-owned tree is a slice of its own; this code is then deleted, not reworked        |
| B6: MAIR read and reused (nGnRnE), not written to nGnRE      | a one-time `MAIR_EL1` write at entry, now legal because revision 6 names the unused bytes |
| B7: any entry level but EL1 is a panic                       | a machine entering at EL2 does not boot until EL2 support is designed                     |
| B9: revision 3 under v9 as the intermediate step             | two commits become one; the loader and the mapper are then proved together                |

## 8. Tasks, in outline

The plan is written after approval. (0) Baseline on `main`: B8's measurements, and whether v9.6.7
grants revision 3. (1) `entry.S`'s `CPACR_EL1` write; boots under v9, revision 2. (2) `kmmio.rs`,
the shared MAIR scan, and the request moved to revision 3; the four boots and B6's mutations under
v9. (3) The Makefile, `qemu-run.sh`, CI's step, the request moved to 6, B7's line and panic; the
four boots and the remaining mutations. (4) Book, conventions, trackers, changelog, comments. (5)
Definition of done, B8 re-read, then a fresh whole-branch review of the diff.

## 9. Corrections found in implementation

The decisions above have been rewritten to say what was built; this is the list of what moved. The
plan's ledger has the detail and the rulings.

- **The module is `kmmio.rs`, not `devmap.rs`.** `[devmap]` already names a device page mapped into
  a driver's address space.
- **Without the `CPACR_EL1` write the kernel does not hang silently.** The first FP instruction this
  build executes comes after the vectors are installed: the banner, B7's line and the HHDM line
  print, then a kernel exception with EC `0x07`. §1 and §5's mutation row said "no output".
- **A refusal is one panic line**, `kmmio: <window> page <pa> not mapped: <why>`.
- **Nothing in B8's list moved a marker.** The numbers are in the phase file.
- **B1 and B3 gained a second hash.** The whole-branch review found that the extracted
  `BOOTAA64.EFI` was trusted by timestamp: a loader left by another pin, newer than this pin's
  tarball, would be booted, and the kernel cannot tell two loaders that both grant revision 6 apart.
  The Makefile now checks the extracted file against its own SHA-256 on every run and re-extracts on
  a mismatch. It also uses `sha256sum` where there is one.
- **§1's table of upstream changes missed two** in the tables Limine hands over — its mappings are
  no longer global (12.9.1) and non-executable ones are `PXN` (12.9.0). Neither changes what was
  built; the phase file records the first's unmeasured cost.
- **`ci.md`, `CHANGELOG.md` and `dependabot.yml`'s comment were listed as owed and are not**:
  nothing in them was falsified.

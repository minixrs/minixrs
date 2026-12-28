# Memory Management

minix.rs splits memory management the way MINIX 3 does — *mechanism* in the kernel, *policy* in a
user-space server — but moves physical-frame ownership into the kernel. The kernel owns the frame
allocator and performs every page table write; the user-space **VM server** decides *what* should be
mapped where and drives the kernel through a single privileged kernel call (`SYS_VMCTL`).

This chapter describes the subsystem as it stands at the end of Phase 3 — a physical frame
allocator, per-process address spaces with hardware-tagged TLBs, a page-fault path that delegates to
VM, and the VM server's region tracking for `brk`, `mmap`, and `munmap` — plus the region-cloning
that PM-driven `fork` added in Phase 4.

## Memory map (aarch64 QEMU `virt`)

The QEMU `virt` machine has a fixed device layout. With `-m 256M`, RAM sits at `0x4000_0000`:

| Physical range              | Device               |
| --------------------------- | -------------------- |
| `0x0800_0000`–`0x0800_FFFF` | GICv3 distributor    |
| `0x080A_0000`–`0x080B_FFFF` | GICv3 redistributor  |
| `0x0900_0000`–`0x0900_0FFF` | PL011 UART           |
| `0x0A00_0000`+              | VirtIO MMIO devices  |
| `0x4000_0000`+              | RAM (256 MB default) |

The virtual address space splits at the canonical hole. `TTBR1_EL1` (the upper half) holds the
kernel image and Limine's direct map; `TTBR0_EL1` (the lower half) holds the current process:

```text
0xFFFF_FFFF_........   kernel image (.text / .rodata / .data / .bss, embedded boot image)
0xFFFF_0000_0000_0000   HHDM base — RAM, and the kernel's device pages, at phys + hhdm_offset
        ... non-canonical hole ...
0x0000_0001_0000_0000   framebuffer window (16 MiB)
0x0000_0000_C000_0000   DMA window (1 MiB)
0x0000_0000_8000_0000   retired L1 slot — unused
0x0000_0000_4000_0000   device window (16 MiB); the stack's top
0x0000_0000_3FFF_0000   stack base — 16 pages, one guard page beneath
0x0000_0000_3FFE_F000   USER_REGION_LIMIT — heap and mmap stop here
      image end + 16 MiB   anonymous mmap arena (bump-allocated up)
      image end            heap origin (brk grows up)
0x0000_0000_0010_0000   user load base — text/rodata/data/bss (servers, init, battery, worker)
0x0000_0000_0000_0000
```

### Translation tables

minix.rs uses a 4 KB granule with 4-level translation:

| Level | VA bits | Each entry maps |
| ----- | ------- | --------------- |
| L0    | [47:39] | 512 GB          |
| L1    | [38:30] | 1 GB            |
| L2    | [29:21] | 2 MB            |
| L3    | [20:12] | 4 KB            |

`TTBR0_EL1` holds the current process's tables and is swapped (tagged with the process's ASID) on
every context switch; `TTBR1_EL1` holds the shared kernel mapping and is never rewritten. Limine
maps RAM contiguously at `hhdm_offset`, so the kernel reaches any frame as `phys + hhdm_offset` with
no temporary mapping windows — every free frame, page table, and message buffer the kernel touches
is addressed this way.

### The kernel's device mappings

Limine maps memory, not devices. Under the base revision the kernel asks for, the direct map holds
the memory map's RAM-like regions and nothing else; a kernel access to any other physical address
faults. The kernel itself touches four device ranges, and `kernel/src/arch/aarch64/kmmio.rs` maps
them — into the `TTBR1` tree Limine handed over, at the same `phys + hhdm_offset` addresses, as 4
KiB pages of **Device** memory, read-write at EL1 only and never executable:

| Window        | Physical range         | Used by                            |
| ------------- | ---------------------- | ---------------------------------- |
| `pl011`       | `0x0900_0000`, 4 KiB   | the kernel's console output        |
| `gicd`        | `0x0800_0000`, 64 KiB  | the interrupt distributor          |
| `gicr`        | `0x080A_0000`, 128 KiB | CPU 0's redistributor, both frames |
| `virtio-mmio` | `0x0A00_0000`, 16 KiB  | the boot probe and `SYS_DEVIO`     |

`kmmio::init()` is the first statement of `kmain`, ahead of the first write to the UART. That fixes
what it can use: no allocator and no output. Intermediate tables come from a pool of six zeroed
pages in the kernel's `.bss` (on QEMU `virt` it uses four — one level-2 table and three level-3),
and a failure is kept and reported as a panic once the UART is up; the `pl011` row is first for that
reason.

The walk **fills, it never replaces**. It descends through any table Limine already has, installs a
pool page only in an invalid slot, and refuses — rather than overwrites — a block or a valid page
where a device page should go. Since no existing translation changes, no TLB invalidation is owed; a
`dsb ishst; isb` makes the new entries visible before the next instruction — on every return, a
refusal included, because the refusal is reported through the UART page just installed.

The memory type comes from the same rule drivers' device pages follow
([Device memory](../drivers/overview.md#device-memory-read-the-mair-never-write-it)): the kernel
reads `MAIR_EL1` for an index that encodes a Device type and never writes the register.

A device only a driver touches has no row here — its page is mapped into that driver's own address
space. A row is owed by anything new that kernel code reads or writes directly.

## Physical frame allocator

`kernel/src/mm/` is the kernel-side physical allocator. At boot it walks Limine's `MEMMAP_USABLE`
entries and seeds a per-region bump pointer for each (`MAX_REGIONS = 16` regions — QEMU virt and
Apple-Silicon QEMU both fit comfortably), leaving out any part of an entry that is the boot
framebuffer (see [The framebuffer window](#the-framebuffer-window)). Freed frames go onto an
intrusive free-list threaded through the frames themselves, reached via Limine's higher-half direct
map (HHDM).

Two invariants keep callers honest:

- `alloc_frame` **zeroes** every frame before handing it out, so a caller never observes residual
  state.
- `free_frame` pushes the frame back through the HHDM.

A second entry point, `reserve_contiguous(pages)`, serves device DMA — the drivers' runs and, since
slice 6.10, the GPU surface. It takes `pages` frames in one bump from a **single** region's
`next_free_pa` — never from the free list and never across a region boundary — zeroes them like
`alloc_frame`, and returns the first. Contiguity therefore holds by construction, not by the order
of earlier calls. It returns `None` for zero pages or for exhaustion, and nothing ever returns such
a run to the allocator.

Frames inside the kernel image, the embedded boot image, and — in a kernel built with `--features
boot-stubs` only — the static EL0 test-stub pages live in Limine's `EXECUTABLE_AND_MODULES` region
and are never visible to the allocator, so no explicit reservation logic is needed for them. A
firmware framebuffer is the one range the allocator is told to keep out of.

## Per-process address spaces

Each user process has its own translation table tree, rooted at a physical address recorded in
`Proc::ttbr0_pa`, and an 8-bit address-space identifier in `Proc::asid`.
`kernel/src/arch/aarch64/addrspace.rs` is the page-table API:

- `AddrSpace::new()` allocates an L0 root frame.
- `map_page(va, pa, prot)` walks the tree, allocating L1/L2/L3 tables on demand from the frame
  allocator, and writes the leaf PTE through the HHDM.
- `walk_pt(va)` resolves a VA to its PTE (or `None`).
- `destroy()` recursively frees the intermediate tables and the L0 root (leaf frames are
  caller-owned and freed elsewhere).

The free functions `map_page_in(ttbr0_pa, …)` and `unmap_page_in(ttbr0_pa, …)` do the same work
keyed by a root PA, so the kernel can mutate a process's tree without holding an `AddrSpace` value —
this is how `SYS_VMCTL` edits a *target* process's address space.

### Context switch and ASIDs

On every switch into a user process, `proc::sched::schedule_next`:

1. parks the next process's register frame for the trap return,
2. calls `switch_ttbr0_with_asid(ttbr0_pa, asid)` — which writes `TTBR0_EL1 = ttbr0_pa | ((asid as
   u64) << 48)` and issues an ASID-tagged `tlbi` — **before**
3. flushing any pending IPC message into the user buffer.

The order matters: the message flush writes through the *active* TTBR0, so the incoming process's
address space must be live first. ASIDs let the hardware keep TLB entries for multiple address
spaces without a full flush on each switch; the allocator (`asid.rs`) hands them out from
`FIRST_ASID = 1` (0 means "uninitialized") and panics on 8-bit wrap — real rollover is deferred
until process churn in Phase 4 makes it reachable.

## The page-fault path

When an EL0 process touches an unmapped page, the CPU traps to EL1 and `do_page_fault(esr, elr,
far)` runs. It classifies the abort (instruction vs data, fault status code, write-vs-read), records
the coordinates in the faulting process's `PageFaultState`, blocks the process on the
`RTS_PAGEFAULT` run-time state, and sends the VM server a `VM_PAGEFAULT` message carrying the
faulting endpoint and the fault address. Permission faults (a write to a read-only page) are not
resolvable by mapping and halt loudly.

The kernel originates that send with `mini_pf_send`, which models the faulting process as a blocked
sender on VM's caller queue — the lingering `RTS_PAGEFAULT` keeps it blocked even after the
`RTS_SENDING` half clears, until VM explicitly clears the fault. Because VM resolves the fault while
running under its own TTBR0 and the message is delivered after the switch, no cross-address-space
copy machinery is needed at this stage.

## The DMA window

A virtio device reads and writes guest-physical addresses, so a driver needs memory whose physical
address it knows and whose frames are contiguous. `kernel-shared/src/uspace.rs` declares a
kernel-owned window for it in the L1 slot at 3 GiB, above the device window at 1 GiB, so
`USER_REGION_LIMIT` — derived from the lowest kernel-owned window — does not move and VM needs no
edit:

```rust
pub const DMA_WINDOW_BASE: u64 = 0xC000_0000;   // 3 GiB — one whole L1 slot
pub const DMA_WINDOW_SIZE: u64 = 0x0010_0000;   // 1 MiB
pub const DMA_VA: u64 = DMA_WINDOW_BASE;        // page 0 of the window
pub const DMA_RUN_PAGES: u64 = 16;              // each driver's run: 64 KiB
```

The virtio probe reserves one `DMA_RUN_PAGES` run with `reserve_contiguous` for each driver it
assigns a device, before the first `free_frame`, so the runs do not fragment the region the boot
servers then bump from. A driver with no device gets no run. The run is mapped `Prot::RW_DATA` at
`DMA_VA` by the same `load_boot_server` arm that maps the register page; these are ordinary RAM
frames, so the RAM/device invariant of `map_page_in` holds without any device machinery.

**The L1 slot between the two, at 2 GiB (`0x8000_0000`), is retired and unused.** Until pre-Phase-7
chunk 9 its first 4 MiB were the ramdisk window, where the kernel mapped a copy of the root image
into the `memory` driver. Nothing is mapped there in any address space now, and nothing may be: the
whole slot is kept as a private constant in `uspace.rs`, and const assertions keep every live window
out of it, so the windows above did not move and a binary built against the old map finds nothing at
the address it knew.

Before mapping, the kernel writes `pa ^ DMA_COOKIE` into the run's first eight bytes through the
HHDM. The driver reads that word through `DMA_VA`, compares it with the physical address
`SYS_GETINFO(GET_DMA)` reported, and zeroes it — the one proof, before any request reaches the
device, that the address the driver holds and the address it will give the device name the same
memory.

The window is a convenience for finding memory the driver may use, not a fence around what its
device may touch. With no IOMMU, a driver writes raw physical addresses into its descriptors, so the
device can DMA anywhere; see
[what the boundaries do not stop](../drivers/overview.md#what-the-boundaries-do-not-stop).

Every leaf sweep frees non-device frames, which is exactly wrong for a run a device may still be
writing to. Nothing can reach one today: a virtio driver halts the kernel if it exits or execs, and
`VMCTL_PT_UNMAP` answers `EPERM` for an address in an assigned driver's DMA window (see
[the drivers chapter](../drivers/overview.md#a-virtio-driver-cannot-exit)). Removing those guards
needs a device-reset path that runs before the run is freed.

## The framebuffer window

The highest kernel-owned window holds the screen (slice 6.7). When the bootloader reports a
framebuffer the kernel accepts — [Boot](../boot/overview.md#the-boot-framebuffer) has the conditions
— or, since slice 6.10, when the kernel allocates the GPU surface in its place, its pages are mapped
into the TTY driver's address space, and no other, at the base of a window one L1 slot above the DMA
window:

```rust
pub const FB_WINDOW_BASE: u64 = 0x1_0000_0000;  // 4 GiB — one whole L1 slot
pub const FB_WINDOW_SIZE: u64 = 0x0100_0000;    // 16 MiB
pub const FB_VA: u64 = FB_WINDOW_BASE;          // page 0 of the window
```

Like the DMA window, it sits above the device window, so `USER_REGION_LIMIT` does not move and VM
needs no edit. `uspace.rs` does not rely on each window being asserted against its neighbour:
compile-time asserts check all six pairs among the three live windows and the retired 2 GiB slot, so
a new window placed between two others cannot pass by clearing only one of them, and none can be
placed in the retired slot. Sixteen mebibytes is room for 1920×1080 at 32 bits per pixel (8.3 MiB);
a framebuffer whose `pitch * height` does not fit is refused, and the machine boots without a
screen.

**Its mapping class follows its source.** `load_boot_server`'s TTY arm maps `ceil(pitch * height
/ 4096)` pages, and how depends on where they came from:

- **A firmware framebuffer is a device mapping**, `Prot::DEVICE_RW`, whatever the memory map calls
  the range: the frames are the display's and must never reach `free_frame`, which is exactly what
  the device flag [guarantees](../drivers/overview.md#protdevice-and-the-ramdevice-invariant) in
  every leaf sweep. The page count is rounded up, so the last page can run past the framebuffer's
  final byte into whatever follows it in physical memory.
- **The GPU surface is a normal mapping**, `Prot::RW_DATA` (slice 6.10). It is RAM the kernel took
  with `reserve_contiguous`, and `map_page_in` asserts that a device leaf is *not* RAM, so it could
  not be mapped device if the kernel wanted to. Its last page is the surface's own. What the device
  flag would have guaranteed it is owed instead: TTY never exits, so no sweep reaches the surface,
  but nothing would stop one freeing it while the GPU still scans it out — the same debt the DMA
  runs carry, without their guard.

Either way TTY touches the mapping only with aligned 32-bit stores and
[never reads it](../drivers/overview.md#stores-only-never-a-read), which is correct on both, and
bounds its stores by the screen's size in pixels, not by the pages mapped.

### Carving the framebuffer out of the allocator

This section is about a firmware framebuffer; the GPU surface came out of the allocator and has
nothing to carve. `map_page_in` asserts that a device leaf is **not** a frame the allocator owns. A
framebuffer the memory map reports as usable RAM would fail that assert — and mapping it as ordinary
RAM instead would pass, and then hand the screen to `free_frame` at teardown. So the kernel removes
the framebuffer's range from the allocator *before any frame is handed out*, and then maps it device
either way.

The arithmetic is one pure function in `kernel-shared`, where it can be host-tested (the kernel
crate has no tests):

```rust
pub const fn subtract(region: Range, hole: Range) -> [Option<Range>; 2]   // memrange.rs
```

Ranges are half-open `(base, end)` pairs. The result is what is left of `region` outside `hole`: the
part below the hole and the part above it, either of which may be absent — so a hole in the middle
of a region gives two regions, one over its head or tail gives one, one covering it gives none, and
one that misses it (or merely touches its edge) gives the region back whole. It only compares and
selects, so it cannot overflow.

`mm::init_from_limine_memmap(hole)` applies it to every `MEMMAP_USABLE` entry as it seeds the
allocator. The hole is the accepted framebuffer's range rounded outward to whole pages — the very
range the TTY arm later maps, taken from the same record — and the function asserts it is non-empty
and page-aligned, because `subtract` treats a malformed hole as "remove nothing" and that would
silently leave the screen's frames allocatable. An entry split in two takes two of the allocator's
sixteen region slots; running out panics, as it always has. The function returns how many pages it
removed, which the kernel prints as `usable=` on its `[fb]` line.

That order is why
[the kernel reads the framebuffer before it seeds the allocator](../boot/overview.md#boot-flow-aarch64).

On QEMU the count is zero. Its memory map reports `ramfb`'s framebuffer under a kind of its own, not
as usable RAM, so no entry overlaps the hole and the carve removes nothing. The default display is
the GPU, which has no firmware framebuffer; the one checked boot that has one is CI's
`MINIXRS_FB=ramfb` boot (since pre-Phase-7 chunk 9), which calls the carve and prints `usable=0`. So
a checked boot reaches the call, and none makes it remove a page: the arithmetic is held by
`memrange`'s host tests, and the wiring past the call — a split region, a carve that removes
something — by reading.

## `SYS_VMCTL`: kernel mechanism, VM policy

`SYS_VMCTL` (`kernel/src/system/do_vmctl.rs`) is the one privileged call through which VM drives the
kernel's paging mechanism. It is gated solely by `Priv::k_call_mask` granting `SYS_VMCTL`; VM is its
sole intended holder and is trusted to target only processes it legitimately manages (the MINIX 3
trust model). Each subcall names a *target* process by endpoint (`SELF` allowed):

| Subcall                          | Effect                                                                                                                                                                                                               |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `VMCTL_PT_MAP`                   | Allocate a fresh zeroed frame and map it at `vaddr` with the requested protection; reply with the chosen PA.                                                                                                         |
| `VMCTL_PT_UNMAP`                 | Clear the PTE at `vaddr` and free its backing frame. **Returns `EINVAL` if nothing is mapped there** (a harmless no-op for callers sweeping a range) and **`EPERM` for an address in a virtio driver's DMA window**. |
| `VMCTL_CLEAR_PAGEFAULT`          | Clear the target's recorded fault and make it runnable again.                                                                                                                                                        |
| `VMCTL_GET_PAGEFAULT`            | Read the target's recorded fault coordinates.                                                                                                                                                                        |
| `VMCTL_VMINHIBIT_SET` / `_CLEAR` | Gate scheduling of the target while VM mutates its address space.                                                                                                                                                    |

Every PTE change is followed by an ASID-tagged TLB invalidation. The kernel allocates frames (unlike
MINIX 3, where VM owns physical memory) and VM supplies only the virtual address and protection.

## VM server region tracking

The VM server (`servers/vm/`) is the first real user-space process. It runs a `RECEIVE(ANY)` loop
and dispatches on message type. It owns no heap allocator — the kernel owns frames — so it tracks
memory with a static per-process region table (`servers/vm/src/region.rs`): `[ClientRegions;
MAX_CLIENTS]`, keyed by process number, each holding up to `MAX_REGIONS = 16` regions. `MAX_CLIENTS`
is the shared `NR_SERVED_PROCS` ceiling — 64 since slice 7.2, where it was 32 — so the table covers
every process PM can fork, slots 20 to 63. An empty entry is not all zeroes, so the table is
initialised data the loader maps at boot: 408 bytes an entry, 26 112 bytes, seven pages. A region is
a half-open virtual range `[start, end)` tagged with a `Kind`:

- `Heap` — grown by `brk`, based at the page-aligned image end `VM_EXEC` recorded (the legacy
  `HEAP_BASE`, `0x0100_0000`, only for a process that never exec'd).
- `Mmap` — anonymous mappings, bump-allocated from 16 MiB above the heap's origin (the legacy
  `MMAP_BASE`, `0x0200_0000`, likewise).
- `Stack` — the initial stack the kernel mapped at image load. Every page of it is already mapped
  when VM records it, so VM never resolves a fault against it; it is there so that `fork` clones a
  region set describing the whole address space.
- `Unused` — a free slot.

The heap and the mappings share one stretch of address space below `USER_REGION_LIMIT`, and two
rules keep any two regions of a process from overlapping (slice 7.2): [`brk`](#brk) stops at a live
mapping, and [`mmap`](#mmap--munmap) places a mapping above the heap.

A page fault is satisfied **only** if its address lies inside one of the faulting process's regions:
VM consults the table, and on a hit issues `SYS_VMCTL(VMCTL_PT_MAP)` then
`SYS_VMCTL(VMCTL_CLEAR_PAGEFAULT)`. A fault outside every region is a segmentation fault: VM raises
`SYS_KILL(faulter, SIGSEGV)`, and the faulter stays blocked on `RTS_PAGEFAULT` until PM terminates
it (the minimal-signals path that made this a real kill landed in Phase 4; before that VM could only
leave the process wedged). Its parent's `wait` then reports a death by signal 11
([One way out](../servers/overview.md#one-way-out)). VM runs at EL0 with no console, so it is silent
from the server's side — the kill surfaces in the kernel signal trace.

### `brk`

`VM_BRK(new_break)` sets the caller's program break. VM grows (or first creates) the caller's `Heap`
region to `[origin, new_break)` — where origin is the page-aligned image end recorded by `VM_EXEC` —
and replies with the **exact** break requested; the region's own end stays page-aligned internally.
`VM_BRK(0)` is a query: it replies with the current break (the heap origin if none was ever set) and
changes nothing, which is what musl's `brk(0)` needs. No frames are mapped eagerly — pages fault in
lazily on first touch and are then satisfied by the region check above.

Two requests are refused with `ENOMEM`, and a refused request changes nothing — neither the region
nor the break a later query answers:

- a break whose page-aligned end would pass `USER_REGION_LIMIT`, into the stack's guard page;
- **a break that would put the heap over a live `Mmap` region** (slice 7.2). The test is the
  half-open overlap of the heap as asked for, `[origin, page-aligned end)`, with every mapping. It
  uses the page-aligned end, because the heap is whole pages and a break one byte into a page claims
  all of it; and it is strict, so a heap ending exactly where a mapping starts is granted. Until 7.2
  `brk` looked at nothing but the limit, so a heap could grow over the process's own mapping: two
  regions answered for the same pages, and a later `munmap` freed frames the heap was using.

`munmap` drops a region whole, so a break may pass over a range that has since been unmapped. A
shrink is never refused by the second rule, and needs no exemption: `mmap` puts every mapping at or
above the heap's end, so the heap as it stands overlaps none, and a lower end cannot start to. A
break below the heap's origin is `EINVAL`.

Since pre-Phase-6 chunk 5 an ordinary C process reaches VM directly: the shared user privilege
carries an `ipc_to` edge to VM (and the reverse edge for the reply). `VM_FORK` and `VM_EXEC` rewrite
another process's bookkeeping, so they are **PM-only** and answer `EPERM` to anyone else, and a
request VM does not know is answered `ENOSYS` rather than dropped, since every client reaches VM by
`SENDREC` and a dropped request would block its caller forever. `VM_PAGEFAULT` stays ungated: it is
keyed on the kernel-stamped `m_source`, so a caller can only ever map a page for itself, inside a
region VM already granted. When `VMCTL_PT_MAP` fails (out of frames, a bad address) VM raises
`SIGSEGV` on the faulter instead of clearing the fault, since the process would otherwise re-execute
the access and fault forever.

### `mmap` / `munmap`

`VM_MMAP(len)` is an anonymous mapping in the style of `mmap(NULL, len, …)`: VM page-aligns the
length, bump-allocates a base address from the caller's mmap arena, records an `Mmap` region, and
replies with the chosen base. As with the heap, frames are not mapped until first touch.

**The base is the higher of the arena's cursor and the heap's end** (slice 7.2). The arena starts 16
MiB above the heap's origin, and that gap is room, not a wall: with no live mapping `brk` has
nothing to stop at, so a heap may grow past the cursor, and a bump from the cursor alone would put
the next mapping inside it. Starting at the heap's end instead puts the mapping directly above the
heap — touching it, which `brk` allows and then refuses to grow into. The cursor advances from the
base that was used and never rewinds, not even to follow a heap that later shrinks. `mmap` does not
*refuse* on the heap's account: the cursor only moves forward, so a request refused for where the
heap is would be refused for good. The price is on the other side — a heap that has passed the
cursor cannot grow again once anything is mapped above it. A mapping that would end past
`USER_REGION_LIMIT`, or a process with no free region slot, is `ENOMEM`, and a refused request
changes nothing, the cursor included.

`VM_MUNMAP(addr, len)` drops the `Mmap` region based at `addr` and unmaps each backing page with
`SYS_VMCTL(VMCTL_PT_UNMAP)`. Pages that never faulted in were never mapped, so the kernel returns a
harmless `EINVAL` for them, which VM ignores. The match is keyed on the region's base address and
the unmap sweep is capped at the region's own end, so an over-stated length can never reach into a
neighboring region or the heap.

The arena is bump-only for now — `munmap` does not return addresses to it. Address reuse within the
arena remains future work. PM-driven `fork` (Phase 4) already clones a parent's entire region set
into the child: after the kernel copies the child's page tables via `SYS_FORK`, PM issues `VM_FORK`,
and VM copies its own `ClientRegions` bookkeeping so the child's later `brk` / `mmap` / fault
lookups see the inherited heap and mmap regions.

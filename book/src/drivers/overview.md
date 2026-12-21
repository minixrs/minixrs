# Drivers

A **driver** in minix.rs is an ordinary user-space process that happens to own a piece of hardware.
It is not a special kind of kernel module and it runs no code in the kernel — it is a
`#![no_std]`/`#![no_main]` ELF, loaded from the MXBI archive into its own address space, driving a
SEF receive loop exactly like [a server](../servers/overview.md). Its privilege is a server's too: a
boot driver's image row carries the same kernel-call mask every boot server gets — all of it but
`SYS_DEVIO`, which since slice 6.10 only the virtio drivers hold — so what confines it is its
address space and its interrupt allow-list, not a narrower set of kernel calls.

What separates a driver from a server is a piece of hardware the kernel hands it at boot and no
other process: usually a page of the device's memory-mapped registers; since slice 6.10, for a
virtio device that shares its page with another, the right to reach its own registers through the
kernel instead ([`SYS_DEVIO`](#sys_devio-a-shared-page-is-mapped-to-nobody)); and, for TTY since
slice 6.7, the screen as well. Everything interesting about this chapter follows from those.

There are seven drivers with an ELF today: **TTY** (`drivers/tty/`), the console — the serial line,
since slice 6.7 [a screen](#the-screen), and since slice 6.8 [a keyboard](#the-keyboard) it reads
through another driver; **`memory`** (`drivers/memory/`), the boot ramdisk plus, since slice 5.11,
the [`/dev/null` and `/dev/zero` character minors](#the-character-minors); since slice 6.2,
**`virtio-blk`** (`drivers/virtio-blk/`), which [brings a virtio disk up](#virtio-drivers) and,
since slice 6.3, [serves it as a block device](#virtio-blk) — since slice 6.4 the machine's GPT boot
disk, whose partitions it serves as minors when the disk carries a minix.rs root partition, and none
at all when it does not; since slice 6.6, **`virtio-console`** (`drivers/virtio-console/`), a
[second character device](#virtio-console) behind `/dev/hvc0`; since slice 6.8, **`virtio-input`**
(`drivers/virtio-input/`), [the keyboard](#virtio-input), which serves key records to TTY and to
nobody else; since slice 6.9, **`virtio-net`** (`drivers/virtio-net/`),
[the network card](#virtio-net), which has no clients at all: it sends one frame of its own at boot
and reports what it receives; and, since slice 6.10, **`virtio-gpu`** (`drivers/virtio-gpu/`),
[the display](#virtio-gpu), which shows the screen TTY draws on and serves nobody either. Five
virtio slots hold a driver: the four slice 6.2 reserved, and the GPU's, which 6.10 added.
`drivers/driver-rt` is the runtime the drivers share: the interrupt-line helper, the virtio
transport in its two forms (a mapped page, or the kernel's `SYS_DEVIO`), the typed handles on DMA
memory, the virtqueue, a GPT parser for block drivers, the pure half of the character-driver read
contract, and two small helpers every virtio driver needs.

`memory` is worth contrasting with the others up front, because it is the counter-example to the
paragraph above: **its window is ordinary RAM, not MMIO**. It owns no hardware at all. What makes it
a driver rather than a server is its *protocol* — it answers
[BDEV](#the-bdev-protocol-and-the-memory-ramdisk) requests for the ramdisk and
[CDEV](#the-cdev-protocol) requests for its null/zero minors, and knows nothing about what its
blocks contain. That is the property that lets `virtio-blk` serve the same root image underneath an
unchanged MFS: the filesystem asks whichever of the two it selected at boot for blocks, in the same
band, and cannot tell them apart.

## The device window

The kernel and user space agree on a range of virtual addresses reserved for MMIO, declared in
`kernel-shared/src/uspace.rs`:

```rust
pub const USER_DEVICE_WINDOW_BASE: u64 = 0x4000_0000;   // 1 GiB — one whole L1 slot
pub const USER_DEVICE_WINDOW_SIZE: u64 = 0x0100_0000;   // 16 MiB
pub const TTY_UART_VA: u64 = USER_DEVICE_WINDOW_BASE;   // page 0 of the window
```

That module is deliberately separate from `message.rs`, which holds every other shared constant. The
rest of `kernel-shared` describes a *message* ABI — bytes on the wire between two processes, where a
wrong value gets a request rejected. This is an *address* ABI: the kernel installs a mapping and
user code dereferences it, with no message in between, and a wrong value is a data abort.

`0x4000_0000` is chosen to be a whole L1 slot (1 GiB-aligned, so the window costs exactly one L1
entry) and to sit clear of every occupied user VA — server images at 1 MiB, server stacks at 2 MiB,
demo-stub code and stacks at 4 and 8 MiB, VM's heap origin at 16 MiB, VM's mmap arena at 32 MiB.

Two of those grow on request, and a compile-time assert on their *bases* would prove only where they
start. The heap's end is whatever `brk` last asked for, and the mmap arena is a bump allocator that
never reuses addresses — so `servers/vm/src/region.rs` bounds both with a runtime `REGION_LIMIT`
check (`ENOMEM` past it) rather than trusting the 992 MiB of slack. That matters even though nothing
is exploitable today: the window's whole purpose is to be kernel-owned in *every* address space, so
the kernel can pre-map a device page into any driver without first asking whether VM already
promised that VA to the process's heap. Page 0 is TTY's UART by convention; page 1,
`VIRTIO_MMIO_PAGE_VA`, is where a virtio driver with a register page of its own finds it — each has
its own address space, so one constant serves them all. A driver reached through `SYS_DEVIO` has
nothing mapped there.

## The boot pre-map

TTY has no way to *ask* for its register page. There is no `VMCTL_MAP_PHYS` subcall — a subcall
letting a user-space server name an arbitrary physical address would hand it the whole machine (for
the CPU's view of memory; a virtio driver's *device* has a wider reach, see
[the trust model](#what-the-boundaries-do-not-stop)) — so decision D1 rejected VM-mediated device
mapping and made each device mapping a kernel bring-up step. Slice 6.2's virtio pages are installed
by the same arm, [described below](#virtio-drivers).

The kernel installs it in `load_boot_server` (`arch/aarch64/userland.rs`), right after the ELF and
stack are in place and just before the process is enqueued:

```rust
if nr == TTY_PROC_NR {
    map_page_in(img.ttbr0_pa, TTY_UART_VA, uart::PL011_PHYS_BASE as u64, Prot::DEVICE_RW)
        .expect("TTY UART pre-map");
}
```

Two placement details matter:

- **Not in `load_exec_image`.** That helper is shared with `system::do_exec`, so a device mapping
  there would be inherited by every binary any process ever exec'd. The consequence is worth knowing
  in the other direction too: a process that exec'd would *lose* its device window.
- **No TLB maintenance.** The address space was built moments ago and has never been installed in
  TTBR0 (and a recycled ASID is always clean, because address-space teardown flushes before
  returning the ASID to the pool). Beyond that, `switch_ttbr0_with_asid` — which runs on TTY's first
  schedule — already issues `isb; tlbi aside1; dsb ish; isb`. This is the same reasoning the server
  stack mapping already relies on.

The boot log records it as `[devmap] tty va=0x40000000 pa=0x9000000 attr_idx=<n>`. The two addresses
are fixed constants and the boot-log checker asserts both; `<n>` is whichever MAIR index the scan
below settled on, which depends on what the bootloader programmed, so it is deliberately *not*
asserted.

Since slice 6.7 the same arm installs TTY's second mapping, when there is one to install, in
[a window of its own](../memory/overview.md#the-framebuffer-window) rather than in this one: the
framebuffer the bootloader reported, mapped as device memory, or — since slice 6.10, and on every
boot the runner makes by default — the **GPU surface** the kernel allocated in its place, which is
ordinary RAM and is mapped as such, because
[the invariant below](#protdevice-and-the-ramdevice-invariant) forbids a device mapping of RAM. Both
placement details above apply to it unchanged. What TTY does with it is under
[The screen](#the-screen).

## Device memory: read the MAIR, never write it

An MMIO mapping must be **Device** memory, not the Normal write-back the rest of user space uses:
the CPU must not cache a register read, must not merge two register writes into one, and must not
reorder a data-register store ahead of the flag-register poll that gates it.

On aarch64 the memory type of a page comes from its descriptor's 3-bit `AttrIndx` field, which
selects one of eight bytes in `MAIR_EL1`. The obvious move — program a byte with a Device encoding —
is the one thing the kernel must not do. Changing byte *i* retroactively changes the memory type of
**every live mapping** that uses `AttrIndx=i`, and that includes Limine's TTBR1 kernel and HHDM
mappings, whose indices this codebase has no way to enumerate. Turning the HHDM into Device memory
would be silent, unrecoverable corruption.

So `mmu::init_device_attr_idx()` **reads** `MAIR_EL1` and reuses an index that already encodes a
Device type. The observation that makes reading sufficient: an *unprogrammed* MAIR byte reads
`0x00`, and `0x00` is itself a valid MMIO encoding (Device-nGnRnE). "An index that already encodes
Device" and "an index nobody uses" therefore coincide — either way, mapping through it is correct.
Reading changes nothing, so no barrier or TLB invalidation is needed.

Only two encodings qualify. `0x04` (Device-nGnRE) is preferred; `0x00` (Device-nGnRnE) is stricter
and accepted. Device-nGRE would permit *gathering*, so two data-register stores could merge into one
and lose a character; Device-GRE would additionally permit reordering the store ahead of its poll.
On QEMU with Limine today the scan settles on index 1 — reported as `[mair] device attr_idx=1
byte=0x00`, which is forensic output and deliberately *not* a boot-log marker, since which index is
free depends on the bootloader.

## `Prot.device` and the RAM/device invariant

`Prot` — the kernel's "what may EL0 do with this page" type — carries a third flag beside `writable`
and `executable`:

```rust
pub struct Prot { pub writable: bool, pub executable: bool, pub device: bool }
```

Adding it was a compile error at every struct literal, which was the point: there were exactly two,
and both had to make a decision. `do_vmctl`'s `VMCTL_PT_MAP` answers `device: false` permanently —
VM may not mint device mappings.

The flag exists because a device leaf's physical address is **not a frame the allocator owns**, so
every path that tears down an address space must not hand it to `free_frame`. Rather than leave that
as a convention, `map_page_in` makes it a total invariant:

```rust
if prot.device { assert!(!is_usable_pa(pa), "device mapping of RAM PA {pa:#x}"); }
else           { assert!( is_usable_pa(pa), "normal mapping of non-RAM PA {pa:#x}"); }
```

Every mapped leaf is therefore provably either `(RAM ∧ ¬device)` or `(device ∧ ¬RAM)`, with no third
case — which is what makes `if !prot.device { free_frame(…) }` *sound* in each of the five leaf
sweeps (exit teardown, fork's copy loop, fork's out-of-memory unwind, `VMCTL_PT_UNMAP`, and the
exec-load error path) rather than merely plausible. `free_frame` keeps its loud out-of-range assert
for the same reason: a catch-all that silently skipped non-RAM frames would demote a forged-address
or double-free bug into an untraceable leak.

Two further consequences:

- **Fork re-maps a device leaf, it does not copy it.** MMIO is inherently shared, and copying 4 KiB
  of live device registers through the cacheable HHDM alias would read side-effecting registers into
  RAM.
- **`mm::uaccess` refuses a device leaf as copy source or destination** (`EFAULT`), closing the hole
  where a process grants a peer its own register window and the kernel then touches MMIO through a
  cacheable alias.

Because TTY never exits, the teardown path's device arm would be untested code sitting on a live
landmine — and a missing guard is a kernel panic, not a leak. So `userland_bootstrap` runs a small
unconditional selftest at boot: build a throwaway address space holding exactly one device leaf,
tear it down, and assert the result. It reports `[devmap] selftest ok freed=0 devs=1`, asserting
**both** numbers — `freed=0` proves the leaf was not freed, and `devs=1` proves it was actually seen
(a guard that skipped every leaf would report `devs=0`).

## The CDEV protocol

Character drivers answer requests in the `CDEV_RQ_BASE = 0xB00` band. Phase 5 defines two, sharing
one payload:

| Field    | Payload offset | Meaning                                                                    |
| -------- | -------------- | -------------------------------------------------------------------------- |
| minor    | `0..4` (i32)   | which of the driver's devices; `CDEV_MINOR_CONSOLE = 0` is TTY's console   |
| grant id | `4..8` (i32)   | names the client's buffer (`CPF_READ` for a write, `CPF_WRITE` for a read) |
| length   | `8..12` (i32)  | bytes requested                                                            |
| offset   | `16..24` (u64) | where in the granted range to start                                        |

Six properties of that table and its replies are load-bearing.

**There is no granter field.** The driver takes the granter from the kernel-stamped `m_source`. TTY
holds `SYS_SAFECOPY`, so a caller-supplied granter endpoint would let any client aim a privileged
cross-address-space copy at a third party's memory *through* the driver — a confused deputy. This is
the same anti-spoof property `DS_PUBLISH` relies on, and it binds every grant-id-carrying request in
the CDEV, BDEV, and FS bands.

**The reply is a byte count, not a status.** `m_type` comes back as the number of bytes transferred
(written or read; `>= 0`, zero is legal) or a negative errno — which direction depends on the
request, covered in its own paragraph below. A driver replying `OK` would be telling its client that
the whole buffer went out.

**A driver MAY answer short — never must.** The client's contract, POSIX `write()`'s, is to re-send
with `offset` advanced until the request is out; that is what lets a driver stage through a fixed
buffer in its `main` frame with no allocator at all. TTY clamps to `CDEV_MAX_IO` (256 bytes) for
exactly that reason, and `virtio-console` for the same one: its transmit buffer is that long. The
memory driver's `/dev/null` and `/dev/zero` (slice 5.11) stage nothing and never clamp — a
`CDEV_WRITE` longer than `CDEV_MAX_IO` still comes back reporting the whole count.

**`CDEV_READ` is the same payload, copy reversed** (slice 5.11). The reply is the byte count read,
`0` is EOF, and a short read is legal — POSIX `read()`'s contract and the one VFS already assumes
for `FS_READ`, so VFS sends one request and reports what came back. It existed only as a plan note
until `/dev/zero` needed it: the 5.3 text said the two devices would be "new minors, not new
requests", which is true of `/dev/null` and of writing `/dev/zero` and false of reading it. TTY has
served it since slice 6.5, when the PL011's receive interrupt gave it something to answer with (see
[TTY](#tty)).

**A read is answered at once, even when there is nothing to give** (slice 6.5). The memory driver's
minors always have an answer. A console does not — its input arrives when somebody types, or when
the host writes to it — and it may not simply hold the request until then, because its client is
VFS: a VFS blocked in a `SENDREC` to a driver serves nobody else, so one process waiting on a
keyboard would stop every file operation in the system. The next section is what a driver does
instead.

**Minors are a per-driver namespace.** TTY's console is 0; the memory driver's `/dev/null` and
`/dev/zero` are CDEV minors 3 and 5 (MINIX 3's `NULL_DEV` and `ZERO_DEV`), on the same driver as
BDEV minor 0's ramdisk — the request band, not the minor value, tells those apart. And
`virtio-console`'s one port is minor 0 too, `CDEV_MINOR_HVC0`, and so is the keyboard's,
`CDEV_MINOR_KBD`: the same number on three different drivers, each with its own name so that none is
taken for another. Which driver a request goes to is decided by the descriptor, in
[VFS](../servers/overview.md#the-descriptor-table) — except for the keyboard, which no descriptor
reaches: its one client is TTY, which names it directly ([below](#the-keyboard)).

### Notify-then-pull: a read with nothing to give

```text
caller ──CDEV_READ──► driver      nothing buffered
caller ◄──EAGAIN───── driver      …and the driver records the caller as its waiter

                      (input arrives at the driver)

caller ◄──NOTIFY───── driver      once; the waiter is then forgotten
caller ──CDEV_READ──► driver
caller ◄──── n ────── driver      n bytes, copied through the caller's grant
```

A character driver whose input arrives later answers an empty `CDEV_READ` with **`EAGAIN`**, and
with that answer takes on a debt: it records the caller's endpoint, and when input next arrives it
sends that endpoint one `NOTIFY` and forgets it. The caller then asks again with an ordinary
`CDEV_READ`. The notification means *ask again*, not *this read is ready* — it carries no data and
names no request — so the second ask may hear `EAGAIN` too, and a driver needs to remember exactly
one thing: who to notify.

Nothing can be lost between the refusal and the notification, and three things make that true. The
driver records the waiter before it replies, and it is single-threaded, so no interrupt is serviced
between the two. The caller receives the `EAGAIN` before it can receive anything else. And a
`NOTIFY` sent while the caller is busy is latched by the kernel and delivered at its next *plain*
`RECEIVE` — never as the reply to a `SENDREC` the caller has in flight, not even one addressed to
the driver that sent the notification.

That last clause is a kernel rule
([IPC](../ipc/overview.md#a-notification-is-never-the-reply-to-a-sendrec)), and this contract is the
first thing in the system to depend on it: the caller here both calls the driver and is notified by
it, so a wake-up can be waiting at the very moment the caller sends the driver its next request. If
the kernel handed that wake-up over as the request's reply, the request would appear to fail, the
wake-up would be spent, and the reader it was meant for would never be retried. The kernel did hand
it over, until the slice that introduced this contract found out; a guard in `mini_receive` now
prevents it, and the [boot log](#what-the-boot-log-proves) proves the guard on every boot.

The details that make the contract usable:

- **`0` keeps meaning EOF**, so a driver that can say `EAGAIN` never sends `0` for a non-zero
  request. A *zero-length* read answers `0` before the buffer is even looked at, and records no
  waiter.
- **A driver that cannot deliver the notification must not promise it.** Once no input can ever
  arrive the answer is `EIO`, not `EAGAIN`: for TTY when it failed to claim its interrupt line at
  boot or its line has stopped since, for `virtio-console` and `virtio-input` once the device has
  broken. A reader left waiting would hang with nothing in the log to say why.
- **A driver whose device stops wakes whoever is parked on it** (slice 6.6). A reader that was
  answered `EAGAIN` *before* the device stopped is waiting for a notification that input will never
  cause. So the driver sends its recorded waiter the one `NOTIFY` when the device stops; the
  waiter's retry then hears the `EIO`.
- **One waiter, the last to ask.** A second endpoint asking while one is recorded replaces it. Every
  reader of either console goes through VFS, and the keyboard answers nobody but TTY, so each driver
  only ever has one.
- **No value moved for this.** `EAGAIN` (11) was already an errno, and the CDEV band's only clients
  are VFS and, since slice 6.8, TTY. A C program never sees it from a console `read()`: VFS
  [parks the read](../servers/overview.md#parking-a-console-read) instead of relaying the errno.

Three drivers implement the driver side today — TTY, [`virtio-console`](#virtio-console) and
[`virtio-input`](#virtio-input) — and the decisions they share are code they share: `driver-rt`'s
[`cdev` module](#driver-rt) holds the request validator, the order a read is answered in
(`read_plan`) and the one waiter. VFS, which pulls from the first two, has to keep their
notifications apart — a `NOTIFY` from one driver says nothing about the other's input — and
[retries only the notifier's readers](../servers/overview.md#parking-a-console-read).

The contract runs in whichever direction a driver's input flows, and since slice 6.8 it runs in two.
The keyboard driver implements the driver side with TTY as the *caller*: on the keyboard's `NOTIFY`,
TTY reads until it hears `EAGAIN` and pushes what it got, through its keymap, into the same input
ring its own interrupt fills ([The keyboard](#the-keyboard)). So TTY is a driver to VFS and a client
to `virtio-input`, under one contract. The keyboard adds one thing the diagram above does not show:
its waiter is **seeded** with TTY's endpoint at start-up, so the first `NOTIFY` needs no `EAGAIN`
before it.

## Interrupts reach a driver as a `HARDWARE` notification

Slice 6.1 gives a driver its interrupt line. The mechanism has three parts, all in the kernel, and
one pattern in the driver.

**Claiming.** A driver calls `SYS_IRQCTL` with `IRQ_SETPOLICY`, naming a raw GIC INTID (an SPI, `32
<= vector < nr_intids`) and a `notify_id` in `0..=31`; the reply carries a 1-based hook id. Two
gates apply: the caller's kernel-call mask must admit `SYS_IRQCTL`, and the vector must be on the
caller's per-line allow-list (`Priv::irqs`), which the kernel fills at boot and which has no opt-out
— an empty list denies every line. TTY holds exactly one entry, INTID 33 (the PL011); each virtio
driver holds exactly one, its transport's INTID (`48 + slot`). The hook table (`NR_IRQ_HOOKS` = 16)
allows one owner per line, and a claim under the same `(owner, notify_id)` replaces that hook in
place (answering with the same hook id). The claim unmasks the line at the GIC with priority `0x80`.
A process sharing a privilege slot is refused (`EPERM`), because `int_pending` lives in the slot.
`IRQ_RMPOLICY` masks the line and frees the hook; `IRQ_ENABLE` / `IRQ_DISABLE` unmask and mask it.
`IRQ_REENABLE` (`0x001`) is defined but refused. A hook is also released, with its line masked, when
its owner exits or `exec`s — except that a virtio driver cannot do either,
[see below](#a-virtio-driver-cannot-exit).

**Delivery.** When a hooked SPI fires, `irq_dispatch` **masks the line at the distributor before the
EOI**, sets the hook's `notify_id` bit in the owner's `int_pending`, and `deliver_irq` sends a
`NOTIFY` from `HARDWARE`. The line is level-triggered; EOI on an unmasked line would re-enter
immediately, and the driver cannot have quiesced the device yet. If the owner is blocked in a plain
`RECEIVE` the message is built at once; otherwise — the owner is running, or is inside a `SENDREC`
waiting for a reply — the notification is deferred through `notify_pending` and built by the owner's
next plain `RECEIVE`. Either way the bitmap is *taken* — read and zeroed — so every line that fired
in between arrives in one message, at payload `0..4`.

**The driver pattern.** The line stays masked until the driver says otherwise, so the order inside
the receive loop is load-bearing:

```text
m = receive(ANY)
if m.m_source == boot_endpoint(HARDWARE) && m.m_type == NOTIFY_MESSAGE:
    for each set bit in payload[0..4]:
        acknowledge at the device  (PL011 UARTICR / virtio InterruptACK)
        drain the device           (RX FIFO until empty / walk the used ring)
        irqctl(IRQ_ENABLE, hook)   (only now unmask)
```

A driver identifies the interrupt by the kernel-stamped `m_source`, never by payload: a process
cannot forge `HARDWARE`, but it could set a payload bit. Re-enabling before the device is quiet
would re-enter at once.

**Acknowledge first, then drain.** Both steps come before the re-arm, and their order matters for
any source that is an *event*. If the driver drained to empty and acknowledged afterwards, an event
landing in between — a byte arriving after the last "is the FIFO empty?" test, a completion after
the last empty pop — would have its interrupt acknowledged away with the work still sitting in the
device, and the re-arm would find the line low: one keystroke stuck until the next. Acknowledged
first, a late event raises a fresh interrupt that the re-arm takes. The price is at most one
notification that finds nothing to drain, which a driver handles by re-arming and doing nothing
else. TTY's receive loop ([below](#tty)) and [the virtio loop](#the-driver-loop) both take this
order. (Slice 6.1's design wrote the drain first; the virtio drivers reversed it, and slice 6.5 did
the same for the PL011.)

The exception is a source that is a *condition* rather than an event, and TTY has one: the PL011's
transmit interrupt, which TTY raises twice at boot purely to prove that delivery and `IRQ_ENABLE`
work. There is nothing to drain, and "acknowledge" means whatever makes the device drop its line —
for that interrupt, clearing its mask bit `UARTIMSC.TXIM`, since under QEMU the raw interrupt is
re-raised by every byte anyone transmits.

**The kernel idles.** With the run queue empty, `schedule_next` no longer returns towards `eret`: it
sets an idling flag, executes `wfi`, polls the GIC through `irq_dispatch` on the kernel stack with
`PSTATE.I` still set, and tries again until a process is picked. The timer tick does only
timekeeping while idling, and a due alarm or a device interrupt is what wakes the system. The first
time the kernel leaves the idle loop it prints `[idle] wake ok`, once, and every default boot is
required to print it: the boot idles early, the first time every process is blocked behind a disk
request, and again for good once its proofs are over. Until pre-Phase-7 chunk 6 no checked boot
idled at all — the demo stubs and an endless fork rotation always left something runnable — and the
line belonged to an opt-in `idle-probe` build, since deleted. A `--features boot-stubs` boot still
never idles, and the line is forbidden there.

## VirtIO drivers

A virtio driver is the same kind of process as TTY, with three things delivered by the kernel
instead of discovered: a way to its device's registers, an interrupt line and a block of DMA memory.
Slice 6.2 built that machinery around one device, `virtio-blk`; slice 6.3 put block requests through
it; slice 6.4 made that device the disk the machine boots from; slice 6.6 added a second device and
a second driver, [`virtio-console`](#virtio-console); slice 6.8 a third,
[`virtio-input`](#virtio-input), the keyboard; slice 6.9 a fourth, [`virtio-net`](#virtio-net), the
network card, which serves no requests at all; and slice 6.10 a fifth, [`virtio-gpu`](#virtio-gpu),
the display, which serves none either. The fifth device had no register page of its own to be given,
and that is why the first of the three things comes in two forms.

### Five slots, one device each

``kernel-shared/src/com.rs`` names five driver slots, appended after ``init``: ``VBLK_PROC_NR`` 11
(``vblk``, virtio ``DeviceID`` 2), ``VCON_PROC_NR`` 12 (``vcon``, 3), ``VINPUT_PROC_NR`` 13
(``vinput``, 18), ``VNET_PROC_NR`` 14 (``vnet``, 1) and ``VGPU_PROC_NR`` 15 (``vgpu``, 16). The
first four were reserved together by slice 6.2; the fifth was added by slice 6.10, which moved
everything above it by one. ``NR_BOOT_PROCS`` is therefore 16, the demo stubs sit at 16–19 and PM's
fork pool starts at 20. Every slot has a ``BootEntry`` row, a privilege slot and an ELF. A boot
process's priv id is its ``IMAGE`` index, so the five rows take priv ids 16–20 and the stubs'
dedicated priv ids sit above the shared user slot (``USER_PRIV_ID`` = 21), at 22–25; two
compile-time asserts pin that ordering: `USER_PRIV_ID

> = N_IMAGE``in``kernel/src/proc/table.rs``, and the stub assert
> in ``kernel/src/arch/aarch64/userland.rs``(gated on``boot-stubs`).

### The kernel finds the device

Nothing in a driver probes for hardware. `userland_bootstrap` runs
`arch::aarch64::virtio_mmio::probe` before it loads any boot server. QEMU `virt` has 32 virtio-mmio
transports at `0x0A00_0000`, `0x200` apart, SPI `16 + slot` (INTID `48 + slot`); the probe reads
`MagicValue`, `Version` and `DeviceID` of each through the HHDM and hands the triples to a pure
function, `kernel-shared::virtio::assign`, which applies four rules to each *present* device
(`MagicValue` right, `DeviceID` non-zero), in order:

1. A device no driver serves (an unknown `DeviceID`) is reported and left alone.
2. A device whose driver has no module in the boot archive is reported and left alone.
3. Of the devices left, the lowest slot wins each `DeviceID`; a later one is reported and left
   alone. The winner is **assigned** to its driver.
4. An assigned device alone in its 4 KiB page is reached through a **mapped page** (`Access::Mmio`).
   One whose page holds any other present device — claimed or not, assigned or not — is reached
   through **`SYS_DEVIO`** (`Access::Devio`), and its page is mapped to nobody. Eight slots share a
   page and the kernel maps whole pages, so a mapping would hand its driver a neighbour's registers;
   that holds for a neighbour no driver claims, such as a stray `virtio-rng-device`, too.

The probe prints one line per present device:

```text
[virtio] slot=0 pa=0xa000000 id=2 ver=2 drv=vblk
[virtio] slot=1 pa=0xa000200 id=4 ver=2 skip=no-driver
[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet access=devio
```

(`skip=no-module for=<name>` and `skip=duplicate for=<name>` are the other two skips.) A mapped
device's line is as it has been since slice 6.2; a devio one ends in `access=devio`. Until slice
6.10 a page holding two devices assigned **neither**, and the probe printed a `[virtio] refuse …
shared` line for each; that verdict and its line are gone, and the line is forbidden in every marker
set so that a stale kernel is caught. The kernel does not judge `Version`: it prints it and leaves a
legacy transport's refusal to the driver, which is the one place that knows what the version means
and can name the QEMU flag that fixes it.

For that reason `tools/qemu-run.sh` passes `-global virtio-mmio.force-legacy=false` and pins every
device with `bus=virtio-mmio-bus.N`; `N` is the transport slot. The disk is on bus 0, the console on
bus 8 — slot 8, the first slot of the second page, `[virtio] slot=8 pa=0xa001000 id=3 ver=2
drv=vcon` — since slice 6.8 a `virtio-keyboard-device` on bus 16: slot 16, the first slot of the
third page, `[virtio] slot=16 pa=0xa002000 id=18 ver=2 drv=vinput`; and since slice 6.9 a
`virtio-net-device` on bus 24, the first slot of the fourth page. Those four buses are eight apart,
so each of those devices has a page of its own — which leaves no fifth page among the four. Slice
6.10's `virtio-gpu-device` is on **bus 25, beside the network card**: `[virtio] slot=25 pa=0xa003200
id=16 ver=2 drv=vgpu access=devio`. Its presence makes the network card devio too, so on the default
machine **`vnet` and `vgpu` both reach their registers through the kernel** and `vblk`, `vcon` and
`vinput` through their pages. The GPU went beside the card rather than beside the disk, whose every
block request would pay three kernel calls, or the keyboard, whose proofs are timed keystrokes; the
card's proof is a capture of the wire, which does not care how the frame got there. Like the console
and the keyboard, the network card and the GPU are attached to **every** boot, so there is no
machine without them to keep working — except a `MINIXRS_FB=ramfb` boot, run by hand, which swaps
the GPU for slice 6.7's `ramfb`; its network card is then alone in its page again and is mapped as
before.

### `SYS_DEVIO`: a shared page is mapped to nobody

A devio driver gets everything a mapped one does — its INTID on the allow-list, its DMA run — except
the page. In its place it may make one kernel call, `SYS_DEVIO` (`KERNEL_CALL + 18`, slice 6.10),
MINIX 3's port-I/O call of the same name (`kernel/system/do_devio.c`) with the privilege's I/O table
replaced by the caller's one assignment. Each call is one register access:

| request offset | meaning                                        |
| -------------- | ---------------------------------------------- |
| `0..4`         | `DEVIO_READ` (0) or `DEVIO_WRITE` (1)          |
| `4..8`         | width in bytes: 1 or 4                         |
| `8..12`        | register offset within the caller's own slot   |
| `12..16`       | value to write (ignored for a read)            |
| reply `0..4`   | value read (zero-extended for width 1), or `0` |

The rules are a pure function, `kernel-shared::virtio::devio_check`, host-tested at every boundary:

- the caller must hold an assignment with `Access::Devio`, else **`EPERM`** — a mapped driver has
  its page and needs no second door, and a process with no assignment has nothing to reach;
- width 4 needs an offset that is a multiple of 4 and below `0x200`; width 1 an offset in
  `0x100..0x200`, the device configuration space, which is the only place virtio permits a byte
  access; any other op, width or offset is **`EINVAL`**.

So the boundary is the **slot**, 0x200 bytes, not the page: the probe's rule that no driver is
handed a neighbour's registers holds more tightly for a devio driver than for a mapped one. The
kernel performs the admitted access through the HHDM, as the probe's own reads are made, volatile
and at exactly the checked width (`kernel/src/system/do_devio.rs`). **Before every write it issues
`dsb st`**: the driver filled its rings through its own Normal mapping of the DMA run, and those
stores must reach the device before a write such as `QueueNotify` does — the ordering
`Transport::notify` promises. Only the five virtio driver rows have the call in their kernel-call
mask; every other `SRV_T` row has it cleared, so anyone else hears `ECALLDENIED` before the check
runs.

The price is a kernel call per register access: bring-up is a few dozen, and the steady state a
handful per interrupt — read `InterruptStatus`, acknowledge it, notify. On the default machine that
is `vnet`'s and `vgpu`'s cost, and nobody else's.

### What the kernel hands over

For a driver the probe assigned, `load_boot_server` adds one arm beside TTY's and the ramdisk's. For
a mapped device it maps the register page `Prot::DEVICE_RW` at `VIRTIO_MMIO_PAGE_VA`; for a devio
device it maps nothing. Either way it pushes the device's INTID onto the driver's `Priv::irqs` — so
the allow-list is exactly one line long — and maps the driver's
[DMA run](../memory/overview.md#the-dma-window) at `DMA_VA`. It logs a `[devmap]` line for a mapped
device and a `[dma]` line for every assigned one. The runner attaches all five devices to every
boot, so both full boots print all of these (the hand-run `nodisk` boot puts the disk on PCI, so its
`vblk` has no device and prints neither of its two):

```text
[devmap] vblk va=0x40001000 pa=0xa000000 intid=48
[dma] vblk va=0xc0000000 pages=16 pa=0x...
[devmap] vcon va=0x40001000 pa=0xa001000 intid=56
[dma] vcon va=0xc0000000 pages=16 pa=0x...
[devmap] vinput va=0x40001000 pa=0xa002000 intid=64
[dma] vinput va=0xc0000000 pages=16 pa=0x...
[dma] vnet va=0xc0000000 pages=16 pa=0x...
[dma] vgpu va=0xc0000000 pages=16 pa=0x...
```

The drivers' virtual addresses are the same numbers because each has its own address space; `pa=`
and `intid=` are what tell the lines apart. All of them are required markers of both full boots.
There is no `[devmap] vnet` to require: since slice 6.10 the card's page is shared and never mapped,
and the line is forbidden, like the refusal line, because printing it would mean the shared page had
been mapped.

The driver learns what it was given through two more `SYS_GETINFO` selectors,
[`GET_VIRTIO_MMIO` (65) and `GET_DMA` (66)](../reference/syscalls.md#sys_getinfo-selectors). Both
answer `EPERM` to any process that is not one of the five driver slots, and a driver slot with no
device gets `ENOENT` — which is how a driver is told it has no device, not an error.
`GET_VIRTIO_MMIO`'s reply carries the register base VA, the INTID, the slot and, since slice 6.10,
the **access**: 0 for a mapped page, whose VA already includes the device's offset inside it, or 1
for devio, whose VA is 0. A driver with no device prints `no device` and answers `ENXIO` to every
request it would otherwise serve (`virtio-net` and `virtio-gpu` serve none, and answer every request
`ENOSYS` with a device or without). What it does about DS differs, because a miss means something
different to each one's client: `virtio-blk` publishes nothing, `virtio-console`, `virtio-input` and
`virtio-net` [publish regardless](#always-published), and `virtio-gpu`, which nothing looks up,
[never publishes](#virtio-gpu).

### What the boundaries do not stop

The register mapping (one page, or one 0x200-byte slot through `SYS_DEVIO`), the interrupt
allow-list (one line) and the DMA window (one 64 KiB run) stop a *buggy* driver from touching
another device, another line or another process's memory *through the CPU*. They do not stop a
hostile one. QEMU `virt` as run here has no IOMMU, and once a queue is enabled with `DRIVER_OK` the
descriptor addresses the driver writes are raw guest-physical addresses that the device will read or
write by DMA. A driver can therefore point its device at any physical page, the kernel's included —
and the GPU driver is handed one physical address outright, the surface's, which it names to its
device as the memory to scan out. A virtio driver is in the trusted computing base for memory
integrity, which fits how the image table treats it: the five driver rows get every kernel call, and
every other `SRV_T` row every call but `SYS_DEVIO` (`kernel/src/proc/table.rs`). The boundaries
contain mistakes; isolating a driver from the rest of the machine needs an IOMMU, which this
platform configuration does not offer.

The trust runs the other way too. The same table gives every `SRV_T` row an IPC mask covering every
other boot process, so each server and driver — PM, VFS, RS, `memory`, TTY, DS, MFS, VM, SCHED,
`vcon`, `vinput`, `vnet`, `vgpu` — may send `virtio-blk` a `BDEV_WRITE`; a user process may not (its
mask is PM, VFS and VM). Since slice 6.4 that reaches further than the root filesystem:
[every minor is read-write](#minors), the disk behind the driver is the one the machine boots from,
and so any of those servers could overwrite the kernel on the ESP (minor 2) or the partition table
and its backup (minor 1), and the damage would outlast a reboot. In 6.3 the same request could reach
only the root image. Nothing in the system sends such a write, and nothing but the IPC mask prevents
it.

### `driver-rt`

`drivers/driver-rt/` has eight pieces and no `std`:

- **`IrqLine`** (`irq.rs`) is a claim on one interrupt line: `new(intid, notify_id)` issues
  `IRQ_SETPOLICY`, `rearm()` issues `IRQ_ENABLE`, `fired(pending)` tests the line's bit in a
  `HARDWARE` notification. It owns nothing else; the order of draining, acknowledging and re-arming
  stays the caller's, because only the caller knows what acknowledging its device means. TTY uses it
  too.
- **The transport** (`transport.rs`, `mmio.rs`, `devio.rs`) is the `Transport` trait — status,
  features, queue setup, notify, interrupt status and acknowledge, configuration — with two
  implementations of the same virtio-mmio version-2 register layout (a PCI transport for x86_64 is a
  third, later). `MmioTransport` makes each register access a volatile load or store through the
  driver's mapped page; `DevioTransport` (slice 6.10) makes each one
  [`SYS_DEVIO`](#sys_devio-a-shared-page-is-mapped-to-nobody) call. Both implement a private `Regs`
  trait — one 32-bit access, or one byte-wide configuration access — and call the same sequence
  helpers in `mmio.rs` for everything built from several accesses (the feature words, a queue's
  programming, the configuration reads), so the order of the writes cannot drift between them; a
  host test holds every access those helpers make to `devio_check`. Each constructor checks the
  magic and refuses any version but 2. `negotiate` writes the virtio 1.x sequence once for every
  device: reset (and one read-back that the reset took), `ACKNOWLEDGE`, `DRIVER`, the feature
  exchange, `FEATURES_OK` and a read-back. `VIRTIO_F_VERSION_1` is always requested and required; a
  device that clears `FEATURES_OK` is left `FAILED`. `driver_ok` refuses to write if the device
  already shows `FAILED` or `NEEDS_RESET`; `fail` marks a device that was negotiated and then
  abandoned; `config_read` re-reads until the configuration generation is stable, a bounded number
  of times. `MmioTransport::notify` issues a full barrier before its `QueueNotify` write, so the
  store that published the available index is ordered before the device is told to look, whatever
  the caller did in between; `DevioTransport::notify` leaves the hardware barrier to the kernel,
  which issues `dsb st` before every devio write, and keeps only a compiler fence so no ring store
  moves past the call. The kernel refuses a devio call only for a defect — no devio assignment, a
  call outside the mask, an access `devio_check` does not admit — so a refusal prints `devio FAIL
  op=… width=… off=… rc=…` once (a forbidden line) and every refused access then behaves as an
  access outside the slot does on MMIO: a read answers 0, a write does nothing, and the driver fails
  its own bring-up step with its own line. A panic was rejected, because a driver's panic handler
  spins without a word. Nothing in the crate waits on a register or a ring.

  **Configuration access comes in two widths** (slice 6.8). virtio requires a driver to access a
  configuration field at the field's own width. `config_read` is built on aligned 32-bit loads, so
  it is right for 32- and 64-bit fields — `virtio-blk`'s capacity — and for nothing narrower. The
  8-bit fields go through a second pair of trait methods, `config_read_u8_raw` and
  `config_write_u8_raw`, which on MMIO are one byte-wide volatile load or store each and on devio
  one width-1 `SYS_DEVIO` each: that byte and no neighbour, and an offset outside the device's slot
  reads as 0 or writes nothing. Three functions sit on them. `config_read_u8` is `config_read`'s
  loop and bound around one byte. `config_write_u8` is a lone write with no generation check — the
  generation guards what the *device* changes under a read, and a write on its own reads nothing.
  And `config_write_then_read_u8(writes, reads)` is what a configuration space with **selector**
  fields needs, which is what `virtio-input` has: it writes every `(offset, value)` in order,
  samples `ConfigGeneration`, fills each read buffer byte by byte, and samples the generation again;
  if the two differ the whole attempt — writes included — is repeated, a bounded number of times.
  The first sample is taken *after* the writes on purpose: a device may count the driver's own
  selector write as a configuration change, and a sample taken before it would then never match.
  (QEMU's keyboard does count it, once the device is live — which is why
  [`virtio-input` asks its questions earlier](#bringing-the-keyboard-up).) There is still no 16-bit
  accessor, because no driver has a 16-bit field to touch; `virtio-console` reads no configuration
  at all.
- **Typed DMA handles** (`dma.rs`). The device reads and writes the driver's
  [DMA run](../memory/overview.md#the-dma-window) too, so no Rust reference to that memory may ever
  exist. `DmaRegion::new` is the one `unsafe` constructor: it adopts the run the kernel reported
  (refusing a null, empty or wrapping one from the numbers alone), on the caller's word that the run
  stays mapped for the life of the process, is never referenced, and is adopted only once.
  `DmaRegion::split_queue(len)` consumes the region and returns its first `len` bytes as a
  `QueueMem` — a handle that is not `Copy` and offers no way to write — plus the remainder as a new
  region; it refuses a region that has already handed out a buffer. `DmaRegion::buf(offset, len)` on
  the remainder then hands out bounds-checked `DmaBuf`s, each a virtual address, a physical address
  and a length; a `DmaBuf`'s `read_into` and `write_from` are bounds-checked volatile copies, which
  is how a driver touches a request header or a status byte without an `unsafe` block of its own.
  `DmaBuf::prefix(len)` is the first `len` bytes of a buffer as a handle of their own — what a
  descriptor names when a transfer is shorter than the buffer it is staged in; it can only narrow.
  `DmaRegion::peek` reads the run without creating a handle. A driver with two queues calls
  `split_queue` twice, on the region and then on its remainder, and so gets two queue pages no
  buffer can reach. `DmaRegion::buf` hands out any number of disjoint buffers from one page, which
  is how `virtio-input` gets eight 8-byte event buffers out of its second.
- **The split virtqueue** (`queue.rs`) is `queue_layout` / `clamp_queue_size` (pure arithmetic over
  a power-of-two size up to 32768; `clamp_queue_size` and `VirtQueue::new` cap it at `QUEUE_SIZE` =
  8 entries) and `VirtQueue`, the driver's half of the descriptor table and the available and used
  rings, built from a `QueueMem` rather than a `&mut [u8]` — the device writes that memory, so a
  unique reference was never a contract the driver could keep. `VirtQueue::add` takes `DmaBuf`s
  (device-readable ones, then device-writable ones) and `Transport::queue_enable` takes the
  `VirtQueue`, so every address the device is ever given comes out of a handle. The device is
  untrusted, and a faulty one is reported, never skipped: `pop_used` returns `Err(QueueFault)` for a
  used element naming an out-of-range chain head (`BadId`) or one that is not in flight
  (`NotInFlight`), and for a used index further ahead than the chains in flight (`Runaway`, which is
  also what a completion with nothing in flight is). A fault consumes nothing, so the next
  `pop_used` reports it again, and the driver stops using the device. The driver's own free list and
  chain lengths live outside the shared memory, so a device that scribbles on the descriptor table
  cannot make the walk loop or leave the queue.
- **The GPT parser** (`gpt.rs`, slice 6.4) is apart from the rest: pure functions over byte slices a
  block driver has already read, with no I/O, no device memory and no `unsafe`. `parse_header`
  checks the primary header at LBA 1 against the device's capacity; `check_entries` checks the entry
  array's CRC-32; `partition(n)` decodes entry *n*, **counted from 1** by slot (an all-zero type
  GUID is an unused slot, `Ok(None)`); `find_type` returns the one partition carrying a type GUID,
  `Absent`, or `Ambiguous` when more than one does. All arithmetic is `checked_*`, and its CRC-32 is
  computed a bit at a time rather than from a table, since the input is at most 16 KiB once per
  boot. It shares no code with `tools/mkimage`, which writes the tables. What each refusal means to
  a driver is under [the root check](#the-root-check).
- **The character-driver read contract** (`cdev.rs`, moved here from TTY in slice 6.6) is the pure
  half of [notify-then-pull](#notify-then-pull-a-read-with-nothing-to-give), for drivers that serve
  one minor. One private `validate` serves `validate_write(req, minor)` and `validate_read(req,
  minor)`, so the two directions cannot drift: a minor other than the driver's own → `ENXIO`,
  negative length → `EINVAL`, invalid grant id → `EINVAL`, then clamp to `CDEV_MAX_IO` (the
  four-field parse itself is `server-rt::cdev`'s). `read_plan(want, buffered, can_receive)` decides
  how a validated read is answered — `Zero`, `Stopped`, `Empty` or `Copy(n)`, in that order of
  precedence — and `Waiter` is the one endpoint owed a `NOTIFY`. No IPC, no device, no `unsafe`:
  each driver's `main` does what these decide. TTY, `virtio-console` and `virtio-input` use it — the
  keyboard wraps `read_plan` in a plan of its own that adds whole-record rounding — and the memory
  driver, which never says `EAGAIN`, does not.
- **Adopting the device** (`adopt.rs`, slice 6.9's fix round). `adopt(expected_id)` is the first
  three bring-up steps of every virtio driver, which were four nearly identical copies until then:
  `GET_VIRTIO_MMIO` (`ENOENT` is `no device`), `GET_DMA` and the kernel's stamp on the run, and the
  transport the reply's `access` names, with the `DeviceID` the caller names. Since slice 6.10 the
  pure `window_verdict` decides the transport from that reply: MMIO with a VA that is non-zero and
  0x200-aligned, or devio, whose VA is not looked at; an unknown `access`, or an MMIO answer whose
  VA no slot's mapping can have, is refused (`virtio FAIL step=getinfo access=…` / `va=…`). The
  transport comes back as an `AnyTransport` — an enum over `MmioTransport` and `DevioTransport` that
  implements `Transport` by delegation — so every driver stays generic and none names which
  transport it got. `adopt` returns it, the whole `DmaRegion`, the run as reported, the INTID and
  the slot, or prints the failing step's one line (`virtio FAIL step=getinfo|dma|transport|id …`)
  and returns `None`. It is where the crate calls its two `unsafe` constructors, `DmaRegion::new`
  and `MmioTransport::new` (a devio transport needs none: nothing is mapped), so no driver has an
  `unsafe` block for them; and it is a safe function only because it runs once per process — a
  second call is refused (`virtio FAIL step=adopt again`) before any kernel call, so no two regions
  or transports ever cover the same memory. Which line each refusal prints is the pure half,
  `AdoptFail`'s `Display`, and is host-tested; the kernel calls and register reads are proved by the
  boot.
- **Two helpers with one home** (slice 6.8). `cookie_ok` (`dma.rs`) is the check of the kernel's
  stamp on the DMA run that `adopt` makes for every virtio driver: the run's first eight bytes must
  read `pa ^ DMA_COOKIE`. `reply` (`reply.rs`) stamps `m_type`, zeroes `m_source` and sends the
  message back to a `SENDREC` caller, dropping the send's result — a caller that is no longer there
  has nothing a driver could do for it. Both were private functions in `virtio-blk` and, from slice
  6.6, copied into `virtio-console`; the third virtio driver is where the copies were replaced by
  one, and every virtio driver now calls these. TTY keeps its own `reply`.

`unsafe` is confined to `mmio.rs` (volatile register accesses, 32 bits wide and, for the 8-bit
configuration fields, one byte wide), `dma.rs` (every access to the memory the device shares) and
`adopt.rs` (the one call of each of the two `unsafe` constructors); `queue.rs` has none, because its
ring accesses go through the handle it holds, and neither have `devio.rs` (it maps nothing and makes
kernel calls), `gpt.rs`, `cdev.rs` and `reply.rs`. Because `VirtQueue::new`, `add` and
`queue_enable` take handles instead of addresses, all three are safe functions, and safe driver code
cannot aim the device at memory outside its own run through them — nor behind their backs, because
the ring memory was split off before any buffer handle existed and no `DmaBuf` can overlap it. That
is a guard against mistakes and not a new boundary:
[the trust model above](#what-the-boundaries-do-not-stop) is unchanged, and two data buffers can
still overlap each other. `irq.rs`, `devio.rs`, `reply.rs` and `adopt.rs` are the only pieces that
trap into the kernel — kernel calls and a `SEND` — and no host test reaches those traps. The rest is
host-tested against a mock transport and hand-written rings, with a second handle on the same memory
playing the device's half (the mock's configuration space has selector fields and can bump its
generation on every write, as the keyboard's does); the parser's tests build headers and entry
arrays by hand, flipping one field at a time and recomputing the CRC so each refusal is for its
stated reason.

### The driver loop

Every virtio driver's receive loop follows one order, written once in `driver-rt`'s crate
documentation: when a `HARDWARE` notification names the line (`IrqLine::fired`), read
`Transport::interrupt_status`, `interrupt_ack` exactly those bits, **then** walk the used ring with
`VirtQueue::pop_used` until it returns `Ok(None)`, and only then `IrqLine::rearm`. An `Err` from the
walk is a [`QueueFault`](#driver-rt): the driver stops using the device and does not re-arm. The
acknowledgement comes before the walk because a virtio-mmio line is level-triggered on
`InterruptStatus`: a completion landing after the last empty `pop_used` but before an
acknowledgement placed after the walk would be cleared by that acknowledgement, and the re-arm would
find the line low and lose the interrupt. Acknowledged first, any later completion re-raises the
line, and the walk, which runs afterwards, still sees everything already published.

A driver with more than one queue keeps the order and adds a walk: `virtio-console` acknowledges,
walks its receive queue to empty, walks its transmit queue to empty, and re-arms — on every
interrupt, whichever queue caused it. `virtio-net` does the same with its `receiveq1` and
`transmitq1`. `virtio-input` and `virtio-gpu` each have one queue they use and keep the order as
written.

### `virtio-blk`

`drivers/virtio-blk/` is the first consumer of `driver-rt` and the second driver on the
[BDEV band](#the-bdev-protocol-and-the-memory-ramdisk). It publishes itself under its proc name,
`vblk`. Since slice 6.4 its disk is the machine's
[boot disk](../boot/overview.md#disk-image-and-qemu): a GPT image whose ESP the firmware has already
read the kernel from, and whose partitions the driver serves as minors. Its pure half is host-tested
— block-to-sector arithmetic, the request header's bytes, what a status byte means, the shape of a
write, when a write is flushed and what a failed flush does to its reply, every root verdict and its
text (`blk.rs`); the minor table and the translation from a request to a sector (`part.rs`); the
feature bits and where the buffers sit in the DMA run (`bringup.rs`). `main.rs` does the kernel
calls, the queue and the interrupt around it.

#### Publishing, then the verdict

A client needs to know two things about this driver, and the driver learns them at different times.

**Whether there is a device** is one kernel call. The `init_fresh` callback asks `GET_VIRTIO_MMIO`
and publishes `vblk` to DS if the kernel assigned the driver a transport; with no virtio-mmio disk
attached (`ENOENT`) it publishes nothing. Nothing in that callback touches the device, so nothing in
it can block.

**Whether the device carries a minix.rs root** takes several block reads — the partition table, then
the root partition's first and last blocks — each a completion interrupt the driver blocks for.
Bring-up and the root check therefore run after `sef_startup`, before the receive loop.

The order is the point. Publishing only after the verdict would lose a race on every boot: while the
driver blocked for its first completion, MFS — packed after it in
[packing order](../boot/overview.md#boot-modules), behind `virtio-console`, `virtio-input` and
`virtio-net` — would ask DS for `vblk`, find nothing, and mount the ramdisk. Published first, the
name is there when MFS looks, and MFS's first SENDREC to the driver then blocks in the kernel until
the driver reaches its receive loop, which is after the verdict. So a DS entry for `vblk` means
"there is a disk", not "there is a root": a driver with a device and no root answers every BDEV
request `ENXIO`, and that answer is what
[MFS's selection](../servers/overview.md#choosing-the-root-device) reads.

#### Bring-up

Bring-up runs once, in eight steps, and prints exactly one verdict line. Steps 1–3 are one call,
[`driver-rt`'s `adopt`](#driver-rt), which prints their failure lines itself:

1. `GET_VIRTIO_MMIO`; `ENOENT` prints `no device`. Since the machine boots from its virtio-mmio
   disk, only the hand-run [`MINIXRS_ROOT=nodisk`](../boot/overview.md#the-root-backend) boot, whose
   disk is on PCI, prints it.
2. `GET_DMA`, then check the kernel's stamp. The kernel wrote `pa ^ DMA_COOKIE` into the run's first
   eight bytes through the HHDM; `adopt` takes the run as a `DmaRegion`, reads the word through it
   and compares it with the PA it was told. That proves the VA the driver holds and the PA it will
   hand the device are the same memory. (The stamp is zeroed in step 6, when the queue takes that
   page.)
3. `MmioTransport::new`, then `DeviceID` must be 2.
4. `negotiate`, asking for two optional features: `VIRTIO_BLK_F_FLUSH` (bit 9) and `VIRTIO_BLK_F_RO`
   (bit 5). The accepted word is `VIRTIO_F_VERSION_1` plus whichever of the two the device offers,
   and the driver keeps it: it decides [the flush](#flush-before-the-reply) and whether the disk is
   [declined as read-only](#the-root-check).
5. Read the capacity from configuration space, generation-stable.
6. Lay out queue 0 in the first page of the run, enable it, set `DRIVER_OK`, read it back.
7. Claim the INTID, then claim `INTID + 1`, which must be refused with `EPERM`: that is the proof
   the allow-list is one line long.
8. `[diag vblk] virtio ok features=0x100000200 capacity=75776 qsize=8 slot=0`.

`features=0x100000200` is `VERSION_1 | FLUSH`, what QEMU accepts for a writable raw drive; attached
`readonly=on` the same drive gives `0x100000220`. `capacity=` is the whole disk in 512-byte sectors:
75 776 is the 37 MiB image, with or without a root partition. A failing step prints `virtio FAIL
step=<step> …` and abandons the rest without resetting the device or releasing anything; a failure
in step 5 or 6 also marks the device `FAILED`. No step waits on a register or a ring. The driver
still enters its receive loop, with no root to serve. A device brought up without the flush feature
gets one more line, `flush off`, and its writes are served unflushed; QEMU offers the feature on
every drive the runner attaches, so that line is a forbidden marker on every full boot (the reboot
is checked against its own pair, which does not include the common forbidden file).

The run's page 0 is the queue, page 1 holds the 16-byte request header with the one status byte
right after it, and page 2 is the one 4096-byte bounce buffer — a BDEV block on its way to or from
the device. The transport, the queue, the interrupt line, the three buffer handles and the accepted
feature word are kept in `main`'s frame for the life of the process.

`main.rs` holds the crate's one `unsafe`: the static buffer the partition table is read into — a
`#[repr(transparent)]` `UnsafeCell` newtype with a hand-written `Sync`, borrowed once per boot. (The
two `driver-rt` constructors are called inside `adopt`.) The buffer is 20 480 bytes, five blocks,
which is why it is a static and not a local in a 64 KiB stack.

#### The root check

After a successful bring-up the driver decides, once, whether the disk carries a minix.rs root. It
prints exactly one line, and every read it makes goes through the same function a client request
does, so the interrupt path is proved before the first client and by the same code:

```text
[diag vblk] root ok blocks=256 tail=1 part=2 lba=71680
[diag vblk] root FAIL no root partition
```

In `root ok`, `blocks` is the root partition's size in 4096-byte blocks, `part` is its number in the
partition table (its slot, counted from 1) and `lba` is its first 512-byte sector. `lba=71680` is
the proof that the root's block 0 is not the disk's: a driver that dropped the partition's offset
would read the protective MBR instead of the image label.

The refusals, in the order the checks run — the first that holds is the one printed:

| Line                               | What was wrong                                                                        |
| ---------------------------------- | ------------------------------------------------------------------------------------- |
| `root FAIL geometry capacity=<c>`  | empty, not whole 4096-byte blocks, or under the table's five; decided before any read |
| `root FAIL gpt rc=<rc>`            | a read of the partition table's blocks failed                                         |
| `root FAIL gpt <why>`              | the parser refused the primary header, the entry array or an entry (below)            |
| `root FAIL gpt ambiguous`          | more than one partition carries the root type GUID                                    |
| `root FAIL no root partition`      | none does                                                                             |
| `root FAIL align`                  | the root partition does not start and end on a 4096-byte block boundary               |
| `root FAIL readonly`               | the device is read-only (`VIRTIO_BLK_F_RO` was accepted)                              |
| `root FAIL head rc=<rc>`           | the read of the root partition's first block failed                                   |
| `root FAIL label`                  | that block does not start with the image label                                        |
| `root FAIL blocks hdr=<h> dev=<d>` | the image header's block count is not the partition's                                 |
| `root FAIL tail rc=<rc>`           | the read of the root partition's last block failed                                    |
| `root FAIL tail label`             | that block does not start with the tail label                                         |

**The partition table.** The driver reads whole-disk blocks 0–4 (LBA 0–39), which hold the
protective MBR, the primary GPT header and all 128 partition entries — a device with fewer than five
blocks was already refused for its geometry, so no read names a sector past the end — and hands the
bytes to `driver-rt`'s [GPT parser](#driver-rt). The parser checks the header in a fixed order, and
`<why>` is the first check that fails: `header short`, `signature`, `revision` (must be 1.0),
`header size` (92 bytes up to one sector), `crc` (the header's CRC-32), `my lba` (must be 1), `entry
size` (must be 128), `entry count` (1 to 128), `entry lba` (the array must start at LBA 2), `usable
range` (`FirstUsableLBA ≤ LastUsableLBA <` the disk's size). Then the entry array: `entries short`,
`entries crc`. Then each used entry — an all-zero type GUID is an unused slot — whose range must not
be inverted and must lie inside the usable range: `entry range`, which condemns the whole table
rather than the one entry. (`entry index`, the parser's refusal of a partition number outside the
table, is a caller's mistake the driver does not make.) The signature is checked first, so a disk
with no GPT at all — a raw filesystem image, for instance — reads as `gpt signature` and not as a
bad checksum.

**Only the primary header and entry array are consulted.** The backup copy at the end of the disk is
never read. A disk whose primary table is damaged has no root as far as this driver is concerned,
and MFS falls back; recovering from the backup means deciding which copy to believe and writing the
repair, which is a tool's job. In practice the firmware
[does that job first](../boot/overview.md#the-firmware-writes-to-the-disk-too) on a writable disk,
so these refusals are seen only on a read-only one.

**The root is selected by type, never by position.** The driver looks for the one partition whose
type GUID is `kernel-shared`'s `ROOT_PARTITION_TYPE_GUID`. Two partitions of that type is a refusal,
not "the first one": selecting by type exists so that position does not matter, and breaking a tie
by position would bring it back.

**A read-only disk is declined, not mounted.** Nothing above the driver can mount a filesystem
read-only, so a disk that reports `VIRTIO_BLK_F_RO` is refused as a root and MFS falls back to the
ramdisk. The check comes after the table and before the labels: a disk with no acceptable table is
refused for that first.

**The label checks are the `memory` driver's**
[device-level checks](#the-driver-has-no-unsafe-block), applied to the root *partition*: its first
block must start with the image label and carry a block count equal to the partition's own, and its
last block must start with the tail label. The driver decodes no superblock and does not depend on
the filesystem format. These reads are also the first proof that the run's *data* page is the memory
the device writes by DMA; the cookie in step 2 proved that only for the run's first page.

#### Minors

A disk that passed the root check is served as a table of extents — runs of whole 4096-byte blocks
on the disk — indexed by minor:

| Minor   | Extent                                                              |
| ------- | ------------------------------------------------------------------- |
| 0       | the root partition — `BDEV_MINOR_ROOT`, selected by its type GUID   |
| 1       | the whole disk — `BDEV_MINOR_WHOLE_DISK`                            |
| `1 + n` | GPT partition *n*, its slot counted from 1, for each **used** entry |

On the boot disk that makes minor 2 the ESP, and minors 0 and 3 the same blocks. A partition whose
first sector or length is not a multiple of eight sectors has no minor at all (`ENXIO`); if that
partition is the root, the disk is refused (`root FAIL align`). Reads and writes are served alike on
every minor.

A request's block number is relative to its minor's extent. The driver decides everything about a
request before it touches the device, in one function (`MinorTable::locate`) and in this order:

1. the minor has no extent → `ENXIO`;
2. `server-rt`'s shared `bdev::validate_range`, against **that extent's** block count → `EINVAL` for
   a bad length, grant id or block — the same checks, in the same order, that `memory` runs;
3. a zero-length request → answered `0`;
4. otherwise the extent's first block is added, by `checked_add`, and the result converted to a
   sector.

The offset is added only after the range check, and the translation refuses a block outside the
extent a second time on its own, so a request can never reach past its partition into the next one.

**With no root there are no minors at all.** A driver with a device but no root answers `ENXIO` on
every minor — the whole disk included, and a zero-length request too, which is the request MFS
probes the driver with. That gate is decided first, by the same pure function that then applies the
four steps above (`part::locate`), so host tests hold it; no boot marker can, because on the
rootless boot MFS's one request for another minor goes to `memory`.

Nothing in the system mounts any minor but 0. So that the table is not code no boot runs, MFS's
prologue issues the system's one request for another minor,
[`bdev.minor`](#what-the-boot-log-proves-1): it reads block 0 of minor 1 and checks that a
protective MBR came back.

#### One request in flight

Every device transfer is one whole block, eight 512-byte sectors, through the bounce buffer; block
`b` starts at sector `8 * b`, computed with `checked_mul`. One request to the device goes like this:

1. Write the header (`type`, a reserved word, `sector`, all little-endian) and preset the status
   byte to `0xFF`, a value the specification defines no meaning for.
2. `add` the chain and `notify` the device. A read or a write is three buffers — header, data,
   status, with the data buffer device-writable for a read and device-readable for a write. A flush
   is two: header and status, no data.
3. Block in a receive **filtered to `HARDWARE`**. For each notification naming the line, follow
   [the driver loop](#the-driver-loop): read `InterruptStatus`, acknowledge exactly those bits, walk
   the used ring, re-arm.
4. Repeat 3 until the request's own chain head has come back, then read the status byte.

There is one wait loop; a read, a write and a flush all complete through it. The filter in step 3 is
what lets "one request in flight" need no queue in the driver. A second client's request stays a
blocked sender in the kernel until the main loop receives again. The wait is a blocked receive,
never a poll. A device that never completes a request hangs the driver there, with its client in
SENDREC behind it, and nothing reports it: RS's heartbeat covers DS, VM, SCHED, VFS and PM, not
drivers. The symptom is silence — from `vblk` and from everything behind MFS, so the boot's marker
set goes missing — and there is no timeout because no user-space driver holds an alarm.

An interrupt that arrives in the main loop, with nothing in flight, gets the same acknowledge, walk
and re-arm and is otherwise ignored — a configuration-change interrupt is legal. A *used element*
arriving with nothing in flight is not: the queue reports it as a fault.

On top of that, the three request shapes:

- **`BDEV_READ`**: the device fills the bounce buffer, then `SAFECOPY_TO` pushes the client's `len`
  bytes into its grant.
- **`BDEV_WRITE` of a whole block**: `SAFECOPY_FROM` pulls the client's bytes into the bounce buffer
  first, then the device write. A refused grant or an unmapped buffer is relayed and the device is
  never written.
- **`BDEV_WRITE` of part of a block**: read the block into the bounce buffer, pull the client's
  bytes over its first `len`, write it back — two device round trips, so that the rest of the block
  survives as [the protocol requires](#the-bdev-protocol-and-the-memory-ramdisk).

A zero-length request of either kind is answered `0` with no grant use and no device I/O.

#### Flush before the reply

When the device accepted `VIRTIO_BLK_F_FLUSH`, every `BDEV_WRITE` whose device write succeeded is
followed by a `VIRTIO_BLK_T_FLUSH` — request type 4, sector 0, the two-descriptor chain above —
**before the client is answered**. A client is told its write succeeded only after the device
reported its cache committed, and there is no BDEV flush request for a client to forget. A flush
that fails turns the write's reply into `EIO`. No flush follows a zero-length write, a refused
grant, a failed read-before-write or a failed device write: nothing new is in the device's cache
then.

The first successful flush of a boot prints one line, and no later one prints anything:

```text
[diag vblk] flush ok n=1
```

`n` is the driver's own count at that moment, never a running total, so the line is a stable marker.
A flush the device completes with any other status prints `flush FAIL status=<s>` every time, the
raw status byte in hexadecimal (`0xff` is the preset: the device never wrote it). A flush lost to a
[broken device](#what-a-client-hears) has no status byte and prints no line of its own; `virtio FAIL
step=io` has already said why, and the write still answers `EIO`.

**What `flush ok n=1` proves, and what it does not.** It proves that a write reached the device and
that a flush request was issued and completed with status 0. It does not prove that anything reached
stable storage: QEMU serves a raw image through the host's page cache, so a second boot of the same
image sees the first boot's writes with or without a guest flush. In one hand-run boot of slice 6.4
(without the demo stubs, which were then on by default), dropping the flush from the write path
moved this one marker and nothing else — the image still
[rebooted with its writes intact](../boot/overview.md#booting-the-same-image-twice) — and a driver
changed to treat a failed flush's status as success moved nothing at all, in a boot or in a host
test, because QEMU's flush cannot be made to fail. The decisions around the flush are host-tested;
the calls in `main.rs` that act on them, and the early returns that keep a zero-length write or a
refused grant from being flushed, are covered by that one marker and by reading; the device's side
of it is taken on its status byte.

#### What a client hears

- **`ENXIO`** for every BDEV request, on every minor, when there is no root — no device, a failed
  bring-up, or any `root FAIL` above — and for a minor that has no extent on a disk that has a root.
- **`EINVAL`** for a malformed request on a minor that exists, decided by the range checks `memory`
  shares.
- **`EIO`** when the device failed a well-formed request: a status byte other than `0` — the
  device's `IOERR` or `UNSUPP`, or the preset `0xFF` still there because the device completed the
  request without writing it — a failed flush after a write, or a broken device.
- A negative `SYS_SAFECOPY` result, **verbatim**.
- **`ENOSYS`** for any other request number.

A device is *broken* once it can no longer be believed or waited for: a `QueueFault` from the walk,
a line that cannot be re-armed, a failed receive, or a queue that refuses a chain with nothing in
flight. The driver then writes `FAILED`, prints one `virtio FAIL step=io …` line naming the cause,
leaves the line masked, and answers `EIO` to every later request.

### `virtio-console`

`drivers/virtio-console/` (slice 6.6) is the second consumer of `driver-rt` and the second driver
that can keep a reader waiting on the [CDEV band](#the-cdev-protocol). It publishes itself under its
proc name, `vcon`, and serves one device: `/dev/hvc0`, minor `CDEV_MINOR_HVC0`. Standard input,
output and error stay on TTY in every process; a program reaches this console only by opening the
node.

The device is a QEMU `virtio-serial-device` with one `virtconsole` port, attached to **every** boot
on `virtio-mmio-bus.8`. Its host side is not the terminal: it is a `pipe` chardev over two FIFOs,
`target/hvc0.out` (what the guest writes) and `target/hvc0.in` (what it reads), which is how a boot
is [fed on the second console](../build.md#feeding-the-console) without the two input streams
getting mixed.

The crate has `virtio-blk`'s shape. The pure half is host-tested: where the two queues and two
buffers sit in the DMA run (`bringup.rs`), and the port's state — who holds the receive buffer,
whether a transmit is in flight, and every step taken out of turn (`port.rs`). `main.rs` does the
kernel calls, the queues and the interrupt around them. The crate has no `unsafe` block: the
`driver-rt` constructors for the DMA run and the register window are called inside `adopt`.

#### Always published

`vcon_init`, the `init_fresh` callback, publishes the name to DS **unconditionally** — it does not
ask whether there is a device first. That is the opposite of [`virtio-blk`](#virtio-blk), and for a
reason: there, a DS miss is an answer ("no disk") that MFS acts on. Nothing selects between
consoles, so a miss here would mean nothing, and with the name always present VFS's lookup can
follow the ordinary rule — find `vcon` in DS, or fall back to the boot endpoint and say so (`[diag
vfs] vcon.ds ok ep=…` / `vcon.ds FAIL rc=… fallback=…`). The process is always in its receive loop
to answer, so the fallback is always sound. The one ordering this needs is `vcon` before `vfs` in
[the boot archive](../boot/overview.md#boot-modules).

A driver with no working device — none assigned, or a failed bring-up — answers **`ENXIO`** to every
`CDEV_READ` and `CDEV_WRITE`, well-formed or not. `open("/dev/hvc0")` still succeeds, because a
device open consults only VFS's table; the first `read` or `write` hears the `ENXIO`.

#### Bringing the console up

Bring-up runs once, after `sef_startup`, in straight-line code, and prints exactly one verdict line.
Steps 1–3 are [`adopt`](#driver-rt), as for `virtio-blk`:

1. `GET_VIRTIO_MMIO`; `ENOENT` prints `no device`. The runner attaches the console to every boot, so
   on this driver that line is a forbidden marker, not a healthy path.
2. `GET_DMA`, then the kernel's stamp in the run's first eight bytes, checked as
   [`virtio-blk` checks it](#bring-up).
3. `MmioTransport::new`, then `DeviceID` must be 3.
4. `negotiate`, **asking for nothing**. The accepted word is `VIRTIO_F_VERSION_1` alone. The
   console's three optional features are a window size (`F_SIZE`), more than one port
   (`F_MULTIPORT`) and an emergency write register (`F_EMERG_WRITE`); every field of the console's
   configuration space is valid only under one of them, so the driver **reads no device
   configuration at all**. The firmware used this device before the kernel started; `negotiate`
   begins with a reset, which is what takes it back.
5. Size both queues under the device's `QueueNumMax`, lay the four pages out (next section), enable
   both queues, set `DRIVER_OK`, read it back. Without the multiport feature the device has exactly
   two queues: queue 0 receives, queue 1 transmits.
6. Claim the INTID, then claim `INTID + 1`, which must be refused with `EPERM`.
7. Post the one receive buffer: chain it device-writable into the receive queue and notify.
8. `[diag vcon] virtio ok features=0x100000000 rxq=8 txq=8 slot=8`.

`features=0x100000000` is bit 32, `VERSION_1`, and nothing else — a `…1`, `…2` or `…4` there would
be a feature the driver did not ask for. `rxq=` and `txq=` are the two queue sizes: `driver-rt`'s
cap of 8 under a `QueueNumMax` of 1024 on QEMU 11. A failing step prints `virtio FAIL step=<step> …`
and abandons the rest; one after the negotiation also marks the device `FAILED`. No step waits on a
register or a ring and none needs a completion, so the first client can be answered as soon as the
loop is reached — which is why nothing constrains this driver's place in the archive except `vcon`
before `vfs`.

#### Four pages

The driver uses four of its DMA run's sixteen pages, one for each thing:

| DMA page | Holds                                                         |
| -------- | ------------------------------------------------------------- |
| 0        | the receive queue (queue 0)                                   |
| 1        | the transmit queue (queue 1)                                  |
| 2        | the receive buffer, `CDEV_MAX_IO` (256) bytes, device-written |
| 3        | the transmit buffer, `CDEV_MAX_IO` bytes, device-read         |

`bringup::vcon_layout` consumes the `DmaRegion` and produces all four handles. The two queue pages
come off the front with two `split_queue` calls **before** either buffer is taken, so no `DmaBuf`
can reach a ring — the same guard [`driver-rt`](#driver-rt) gives `virtio-blk`, applied twice. A run
that is not page-aligned, or holds fewer than four whole pages, is refused (`virtio FAIL
step=queue`).

There is **one** buffer in each direction, not a pool. That is `virtio-blk`'s "one request in
flight" applied to both directions of a console, and it is what makes the receive state a
two-variant enum rather than a queue of buffers. Throughput is not a goal here.

#### Receive: one buffer, posted or held

`port::Rx` says who has the receive buffer:

- **`Posted`** — chained into the receive queue. The device may fill it.
- **`Held { len, off }`** — the device returned it with `len` bytes, and readers have taken `off` of
  them.

A used element in the receive queue moves `Posted` to `Held { len, off: 0 }`. The length is the
device's word, so it is clamped to the buffer's; a zero-length element holds nothing and the buffer
is chained straight back in. A read is then served **directly from the DMA buffer** — one
`SYS_SAFECOPY` from the buffer's own address to the caller's grant, with no staging copy in between
— and follows the order `read_plan` fixes for every character driver:

1. validate, by `CDEV_WRITE`'s rules in `CDEV_WRITE`'s order;
2. a zero-length read answers `0`, before the buffer is looked at;
3. a broken device answers `EIO`;
4. `Posted` records the caller as the waiter and *then* answers `EAGAIN`;
5. `Held` copies `min(asked, len - off)` bytes: `Rx::peek` says which, the copy is made, and **only
   if it returned `OK`** does `Rx::advance` move `off`. A refused copy — `EPERM`, `EFAULT`, relayed
   verbatim — leaves the bytes owed to whoever asks next.

When a read takes the last held byte, `advance` reports the buffer drained, and the driver chains it
into the receive queue again and notifies the device **before the reply goes out**. (If that re-post
fails the device is broken, but the caller has its bytes and still gets its count; the next request
hears `EIO`.)

**There is no input ring, and nothing is ever dropped.** TTY has a ring and an overflow line because
a UART cannot make its sender wait. A virtqueue can: while the buffer is held the device has nowhere
to put more input, so the bytes stay in the host's end of the chardev until the buffer is posted
again. Measured on QEMU 11: bytes written while the buffer was held were kept and delivered at the
re-post, and a 600-byte host write arrived as three used elements of 256, 256 and 88 bytes, one per
re-post. So this driver has no `rx overflow`, and no storm guard either — `InterruptStatus` is
cleared by the acknowledgement, so a line that keeps firing with nothing to receive has no virtio
form.

#### Transmit: one chain, waited for

A `CDEV_WRITE` is validated; a zero-length one answers `0` and touches nothing. Otherwise up to
`CDEV_MAX_IO` bytes are copied from the caller's grant **straight into the transmit buffer** — so a
refused grant or an unmapped buffer is relayed verbatim and never reaches the device — and a
`DmaBuf::prefix` of exactly that many bytes is chained into the transmit queue. The driver notifies
the device and then **waits for that chain to come back**, in a receive filtered to `HARDWARE`:
blocked, never polling, with a second client left queued in the kernel. The reply is the count
moved, so a longer write is a short write and VFS's loop re-sends the rest, as it does for TTY.

The wait is `virtio-blk`'s, with one difference that matters: **a receive completion can arrive
during it**. Every interrupt taken in the wait goes through the same handler the main loop uses, so
input that lands while a write is in flight is taken into the held buffer and its waiter notified
from inside the wait. VFS is in the middle of a `SENDREC` to this driver at that moment, and the
kernel keeps the notification for VFS's next plain `RECEIVE`
([IPC](../ipc/overview.md#a-notification-is-never-the-reply-to-a-sendrec)) — the shape that rule
exists for.

A device that never completes a transmit hangs the driver in that wait with VFS behind it, and
nothing reports it. QEMU completes a console write, with one interrupt, whether or not anything
reads the host side.

#### One handler for both queues

Every interrupt, wherever it is received, is handled the same way:

```text
read InterruptStatus; acknowledge exactly those bits
walk the receive queue until it is empty
walk the transmit queue until it is empty
IRQ_ENABLE                               re-arm the line
NOTIFY the waiter, if input arrived      after the re-arm; then forget the waiter
```

That is [the driver loop](#the-driver-loop) with a second walk, and the last line is after the
re-arm for the reason it is in TTY: the line is live before the waiter can come back with a read. A
configuration-change interrupt walks two empty rings and re-arms. A wake-up `NOTIFY` that fails
keeps the waiter and prints `[diag vcon] rx FAIL notify rc=…` once, exactly as TTY's does.

A used element nobody was waiting for is a fault, not something to skip: a transmit completion with
no write in flight or for the wrong chain head, a receive completion while the buffer is already
held, or any `QueueFault` from the queue itself. So is a line that cannot be re-armed, and a failed
receive during the transmit wait. On any of them the driver writes `FAILED`, prints one `[diag vcon]
virtio FAIL step=io …` line naming the cause, leaves the line masked, answers `EIO` from then on —
and sends its recorded waiter the one `NOTIFY`, so that a reader already parked on `/dev/hvc0` is
retried and hears the `EIO` instead of waiting for an interrupt that can no longer come. Whether a
wake-up is due is one small pure function, `port::wake_due`: input arrived, or the device has *just*
broken.

No healthy boot reaches the broken state, and QEMU cannot be made to produce it; it is held by host
tests on `port.rs` and by reading.

#### What a console client hears

- **`ENXIO`** for every `CDEV_READ` and `CDEV_WRITE` when there is no working device — decided
  before the request is parsed, so a malformed request and a zero-length one hear it too — and for
  any minor but `CDEV_MINOR_HVC0` on a device that came up.
- **`EINVAL`** for a malformed request, from the validator TTY also uses.
- **`EAGAIN`** for a read that finds no input; the caller is owed a `NOTIFY`. VFS never passes this
  on: it [parks the read](../servers/overview.md#parking-a-console-read).
- **`EIO`** for a read, or a non-empty write, once the device has broken.
- A negative `SYS_SAFECOPY` result, **verbatim**.
- **`ENOSYS`** for any other request number. A notification that is not the interrupt line's is
  dropped without a reply.

Like every virtio driver, [it cannot exit](#a-virtio-driver-cannot-exit).

#### The proof on a fed boot

Bring-up is proved on every boot by five lines — the probe's, the two mappings, the driver's verdict
and VFS's lookup:

```text
[virtio] slot=8 pa=0xa001000 id=3 ver=2 drv=vcon
[devmap] vcon va=0x40001000 pa=0xa001000 intid=56
[dma] vcon va=0xc0000000 pages=16 pa=0x...
[diag vcon] virtio ok features=0x100000000 rxq=8 txq=8 slot=8
[diag vfs] vcon.ds ok ep=12
```

The data path is proved by a second child of the battery
([The battery](../servers/overview.md#the-proof-children) has its steps) and by the script that
feeds the boot. The child opens `/dev/hvc0` and writes `minix.rs hvc0 out` through it. That line
leaves the machine on the second chardev, and the feeder sends nothing at all until it has read it
there, on the host — among some 800 bytes of boot text, because edk2 and Limine use the port too
before the kernel starts. The child meanwhile issues one read into an address that is not mapped.
Nothing has been fed, so the driver answers `EAGAIN` and VFS parks the request, behind the `read(0)`
child's, which parked first.

The feeder then writes `minix.rs hvc0 in` and a newline in two pieces a few seconds apart, and two
lines appear in the serial log, in this order:

```text
[diag vfs] cons.other ok
minix.rs battery: hvc0 ok n=17
```

The first piece's interrupt makes the driver notify VFS. VFS walks its parked reads on this driver's
behalf, **passes over** the serial reader, and asks for the one behind it. The driver has bytes held
and tries the copy; the kernel refuses it, because the buffer is not mapped; and VFS, which now has
an answer for a reader that sat behind another driver's, prints `cons.other ok` and passes the
`EFAULT` on to the child. The child then reads into a real buffer until it holds all seventeen bytes
and compares them. That one line, `hvc0 ok n=17`, therefore says four things:

- **guest to host**: the feeder's bytes are the only way the line can print, and the feeder sends
  them only after seeing the guest's own line on the host;
- **host to guest**, twice;
- **the refused copy consumed nothing**: the first piece was still there to be read after the
  `EFAULT`. A driver that advanced before its copy returned would have thrown it away, and the child
  would come up short and stay parked;
- **the buffer was re-posted and the line re-armed**: the second piece has nowhere to land unless
  the driver gave its one buffer back to the device after the child drained the first.

The serial console is fed only after `hvc0 ok` is in the log, so [the serial proof](#tty) follows
this one, and a boot whose second console is broken loses `stdin ok` as well. A boot nobody feeds
prints the five bring-up lines and neither of these two: both children stay parked.

### `virtio-input`

`drivers/virtio-input/` (slice 6.8) is the third consumer of `driver-rt` and the machine's keyboard.
It publishes itself under its proc name, `vinput`, sits in boot slot 13, and serves one minor,
`CDEV_MINOR_KBD`, **to the terminal driver and to nobody else**. What it serves is not text. Each
key the device reports becomes one 4-byte *key record* — a key code and whether the key went down or
came up — and [TTY, which owns the keymap](#the-keyboard), turns records into bytes. No byte of text
exists on this side of the boundary, which is what lets a second keyboard source later be a second
driver and not a second keymap.

The device is a QEMU `virtio-keyboard-device`, attached to **every** boot on `virtio-mmio-bus.16`. A
key reaches it through QEMU's input layer, which has two ways in: the window of a
[`MINIXRS_DISPLAY=window` boot](../build.md#the-screen), where it is the machine's only keyboard,
and a QMP `send-key` command, which is how
[a checked boot is typed at](../build.md#the-screen-check). The serial line is not involved either
way.

The crate has `virtio-console`'s shape. The pure half is host-tested: where the queue and the event
buffers sit in the DMA run, where the configuration fields are and whether what the device says
about itself makes it a keyboard (`bringup.rs`); decoding a used buffer, the ring of records, how
one read is answered and who may ask (`events.rs`). `main.rs` does the kernel calls, the queue and
the interrupt around them. The crate has no `unsafe` block: the `driver-rt` constructors for the DMA
run and the register window are called inside `adopt`.

#### Published, and looked up by nobody

`vinput_init`, the `init_fresh` callback, publishes the name to DS **unconditionally**, as
[`virtio-console` does](#always-published) and for the reason every server's name is there: a
process in the boot image can be found. Nothing looks it up. TTY names the keyboard by its **boot
endpoint**, and so does the one other process that ever sends it a request, VFS, in a
[denial probe](#what-the-boot-log-says-about-the-keyboard). TTY is packed *before* this driver in
[the boot archive](../boot/overview.md#boot-modules), so a lookup could only ever happen lazily,
inside TTY's notification arm — and no driver in the boot image can exit or restart, so the answer
could never differ from the boot endpoint. The orderings the driver does need are `ds` before it,
for the publish, and it before `vfs`, for that probe.

#### Bringing the keyboard up

Bring-up runs once, after `sef_startup`, in straight-line code, and prints exactly one verdict line.
Steps 1–3 are [`adopt`](#driver-rt), as for `virtio-blk`:

1. `GET_VIRTIO_MMIO`; `ENOENT` prints `no device`. The runner attaches the keyboard to every boot,
   so that line is a forbidden marker, as it is for the console.
2. `GET_DMA`, then the kernel's stamp in the run's first eight bytes ([`cookie_ok`](#driver-rt)).
3. `MmioTransport::new`, then `DeviceID` must be 18.
4. `negotiate`, **asking for nothing**: virtio-input defines no feature bit, so the accepted word is
   `VIRTIO_F_VERSION_1` alone.
5. **Ask the device what it is.** A mouse and a tablet are `DeviceID` 18 as well, so the number
   proves nothing. The device's configuration space is a pair of selector bytes, `select` and
   `subsel`, a `size` byte, and a payload they choose. The driver writes `select = EV_BITS` with
   `subsel = EV_KEY`, then `EV_REL`, then `EV_ABS`, and reads back `size` — and, for the keys, the
   bitmap — each time as one [`config_write_then_read_u8`](#driver-rt), every access one byte wide.
   A keyboard has **at least one key bit, no relative axis and no absolute axis**
   (`bringup::keyboard_kind`); anything else is `virtio FAIL step=kind why=<reason> …`. A mouse has
   buttons, which are key codes, so it is refused for its relative axes and not for having no keys.
   Then `select = ID_NAME` the same way, for the verdict line.
6. Size `eventq` — queue 0 — under the device's `QueueNumMax`, lay the two pages out (below) and
   enable the queue. `statusq`, queue 1, carries LED state *toward* the device; this driver sends
   none, and the queue is never sized or enabled.
7. Chain **every** event buffer into `eventq`, device-writable.
8. Set `DRIVER_OK`, read it back.
9. Claim the INTID, then claim `INTID + 1`, which must be refused with `EPERM`.
10. Notify `eventq`, once.
11. `[diag vinput] virtio ok features=0x100000000 evq=8 slot=16 name=QEMU_Virtio_Keyboard`.

`evq=` is the queue's size and therefore the number of event buffers: `driver-rt`'s cap of 8 under a
`QueueNumMax` of 1024 on QEMU 11. `name=` is the device's own `ID_NAME`, made one printable token (a
space becomes `_`); it is in the line so that the marker proves the byte-wide reads returned what
the device holds, at the price of pinning a string QEMU chose. A failing step prints `virtio FAIL
step=<step> …` and abandons the rest without resetting the device or releasing anything; one after
the negotiation also marks the device `FAILED`. No step waits on a register or a ring.

**Why the questions come before `DRIVER_OK`.** virtio lets a driver write device configuration only
once the features are settled, so step 5 cannot be earlier. It must not be later either: a selector
write to a device that is already live is a configuration *change*, and the device reports it.
Measured on QEMU 11.0.3: before `DRIVER_OK` the selector writes leave `ConfigGeneration` at 0 and
`InterruptStatus` at 0; one selector write after it moved the generation from 0 to 1 and raised the
interrupt line with `InterruptStatus = 0x3`. Asked where they are, the questions cost no interrupt
and no retry.

**Why steps 7 to 10 are in that order.** Populating the queues is part of the device-specific setup
that `DRIVER_OK` ends, so the buffers go in first and the device finds all eight the moment it goes
live. The queue notification comes after `DRIVER_OK` because a driver must not send one before it —
and after the claim, so that whatever the notification provokes arrives on a line the driver already
owns. (`virtio-console` posts its one buffer after its claim, chaining and notifying in one step;
here the two halves of that step sit either side of `DRIVER_OK`.)

The firmware leaves the keyboard alone: its `Status` reads 0 when the kernel starts, and the boot
before this driver existed was unchanged by attaching the device.

#### Two pages, eight buffers

| DMA page | Holds                                                                |
| -------- | -------------------------------------------------------------------- |
| 0        | `eventq` (queue 0)                                                   |
| 1        | the event buffers: 8 bytes each, one per queue entry, device-written |

`bringup::vinput_layout` consumes the `DmaRegion`. The queue page comes off the front with
`split_queue` before any buffer is taken, so no buffer can reach the rings; buffer *i* is then the 8
bytes at offset `8 * i` of page 1. A run that is not page-aligned or holds fewer than two whole
pages is refused (`virtio FAIL step=queue`). Eight is not a choice made for the keyboard: it is the
depth `driver-rt`'s `VirtQueue` keeps its bookkeeping for.

#### From an event to a record

The device writes one `virtio_input_event` — `type`, `code`, a 32-bit `value`, eight bytes — into
one buffer and returns it through `eventq`. A key edge is two of them: an `EV_KEY` event and the
`EV_SYN` that ends the report. A press and its release are separate reports, in separate interrupts.

The handler is [the driver loop](#the-driver-loop) as written: read `InterruptStatus`, acknowledge
exactly those bits, walk `eventq` until it is empty, re-arm. For each used element it finds which
buffer came back (`events::InFlight` maps a chain head to a buffer), reads that buffer's eight bytes
and asks `events::decode_used`:

- an **`EV_KEY`** event becomes one record in the ring;
- **every other event** is discarded — the `EV_SYN`, any type the keyboard does not serve, and an
  `EV_KEY` whose value does not fit a record's one byte, which is dropped whole rather than
  truncated into a press or release the device never sent;
- either way **the same buffer is chained straight back in**, and the queue is notified once per
  walk, after it, if anything was;
- a used length that is **not exactly 8** is a fault, decided before the bytes are looked at. So is
  a chain head that is none of the driver's buffers, a buffer that will not chain back, and any
  `QueueFault`. A fault is not skipped: the walk ends and the device is finished. That is also what
  keeps a device from spinning the driver with zero-length elements, which a driver that re-posted
  them would allow.

The record is `kernel-shared::input::KeyEvent`, four bytes on the wire:

| Bytes | Field   | Meaning                               |
| ----- | ------- | ------------------------------------- |
| 0–1   | `code`  | a Linux evdev key code, little-endian |
| 2     | `value` | 0 release, 1 press, 2 repeat          |
| 3     | pad     | written zero, ignored on decode       |

evdev codes are the vocabulary because they are what the device speaks, and what any later keyboard
source can be translated to. The driver forwards every `EV_KEY` code, named in `kernel-shared` or
not, and carries an unknown `value` unchanged; the keymap decides what means something. The record
is Rust-only — it crosses IPC between two drivers in this repository and nothing of it is emitted
into the generated C headers.

**There is a ring here, where `virtio-console` has none**, because this device cannot be made to
wait. A report that does not fit the buffers posted is dropped by the device — whole, and without a
word. Measured on QEMU 11.0.3: seven keys and their `EV_SYN` in one report filled the eight buffers
and arrived; eight keys and theirs never did. So the buffers go back at once and the records wait on
the driver's side, in `events::KeyRing`: 64 records, which is `CDEV_MAX_IO` bytes, so one read can
empty a full ring. **A full ring drops the newest record**, for the reason
[TTY's byte ring](#the-input-ring) drops the newest byte — overwriting the oldest would tear a hole
in the front of what has not been read — and counts it. It prints nothing when it does. What can be
lost that way is a key *release*, which would leave a modifier held in TTY's keymap until the key is
pressed again; it takes 64 unread records, with TTY pulling on every notification.

Two limits follow from eight buffers, and neither has a line in the log. A keyboard's report is one
key and its `EV_SYN`, two buffers, so eight buffers are four key events between two walks; and an
interrupt's notification does not preempt whatever is running, so in a boot with the demo stubs on —
where something always is running — the driver is serviced about once per 50 ms scheduling round.
Keys that arrive faster than that find no buffer and are lost in the device.
[The screen check](../build.md#the-screen-check) types slowly for exactly this reason.

The first `EV_KEY` event of a boot that decodes to a record prints `[diag vinput] key ok
code=<code>`, once. An `EV_KEY` whose `value` does not fit the record's `u8` is discarded before
that, and prints nothing.

#### The waiter is TTY, from the start

The endpoint owed a `NOTIFY` is `driver-rt`'s `Waiter`, as in the other two character drivers, and
here it is **seeded** with TTY's boot endpoint before the first message is received. The first key
therefore notifies TTY without TTY ever having asked — which is what makes a start-up read from TTY,
and with it a `vinput`-before-`tty` ordering, unnecessary.

After the handler has run, and only if at least one record was stored or the device has just broken,
the driver sends the waiter its one `NOTIFY` and forgets it — **after the re-arm**, so the line is
live before TTY can come back with a read. TTY then pulls until it hears `EAGAIN`, and that answer
records it again. A `NOTIFY` that fails keeps the waiter and prints `[diag vinput] rx FAIL notify
rc=…` once per boot.

#### What a caller hears

In this order — the first that applies:

1. A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt; any other `NOTIFY_MESSAGE` is dropped.
   Neither is answered.
2. **`EPERM`** for every request whose kernel-stamped `m_source` is not TTY's endpoint
   (`events::may_read`) — whatever its type, minor, grant or length, and whether or not there is a
   device. Keystrokes go to the terminal driver and nowhere else, and the gate is first so that a
   foreign caller learns nothing about the keyboard, not even whether one is attached.
3. **`ENOSYS`** for a request number that is neither `CDEV_READ` nor `CDEV_WRITE`.
4. **`ENXIO`** for every `CDEV_READ` and `CDEV_WRITE`, well-formed or not, when there is no working
   device — none assigned, or a failed bring-up.
5. **`EINVAL`** for every `CDEV_WRITE`: a keyboard takes no bytes, and nothing of the request is
   looked at.
6. A **`CDEV_READ`** follows `driver-rt`'s [`read_plan`](#driver-rt) with one check added
   (`events::kbd_read_plan`):
   - the validator's errors — `ENXIO` for a minor other than `CDEV_MINOR_KBD`, `EINVAL` for a
     negative length or an invalid grant id;
   - `0` for a zero-length read;
   - **`EINVAL`** for a non-zero read shorter than one record. This comes before the device and the
     ring are consulted, so such a read never records a waiter it could not be satisfied as;
   - **`EIO`** once the device has broken;
   - **`EAGAIN`**, with the caller recorded as the waiter first, when no record is buffered;
   - otherwise `min(asked, buffered)`, rounded **down** to whole records, is peeked into a staging
     buffer and copied to the caller's grant, and consumed only once `SYS_SAFECOPY` has returned
     `OK`. A refused copy is relayed **verbatim** and consumes nothing.

Everything that crosses to TTY is therefore a multiple of four bytes. Against
[`virtio-console`](#what-a-console-client-hears): the absent-device `ENXIO` precedes validation in
both, and both answer `ENOSYS` to an unknown request with or without a device. Two things differ.
The source gate, which the console does not have, comes before everything. And `CDEV_WRITE` is
refused without being validated, so a write to a wrong minor is `EINVAL` here where a driver that
serves writes would say `ENXIO`, and a write to a broken keyboard is `EINVAL`, not `EIO`.

A device that breaks the ring contract, returns something that is not one whole event, or whose line
can no longer be re-armed is marked `FAILED`, reported once as `[diag vinput] virtio FAIL step=io
…`, and never used again: its line stays masked, and the recorded waiter is sent its `NOTIFY` so
that TTY's pull hears the `EIO` instead of waiting for a key that cannot come. No healthy boot
reaches that state, and QEMU cannot be made to produce it; it is held by host tests on `events.rs`
and by reading.

The driver never polls — it blocks in `receive` between messages — and, like every virtio driver,
[it cannot exit](#a-virtio-driver-cannot-exit).

#### What the boot log says about the keyboard

Bring-up is proved on every boot, fed or not, by five lines — the probe's, the two mappings, the
driver's verdict, and a refusal:

```text
[virtio] slot=16 pa=0xa002000 id=18 ver=2 drv=vinput
[devmap] vinput va=0x40001000 pa=0xa002000 intid=64
[dma] vinput va=0xc0000000 pages=16 pa=0x...
[diag vinput] virtio ok features=0x100000000 evq=8 slot=16 name=QEMU_Virtio_Keyboard
[diag vfs] kbd.deny ok
```

`kbd.deny ok` is the source gate, proved by somebody who is not TTY. VFS's prologue sends the
keyboard one `CDEV_READ` that is well-formed in every respect — the driver's one minor, a writable
grant issued to the driver over a real buffer, room for eight whole records — and requires `EPERM`.
Sent by TTY the same request would be served; nothing but the check of `m_source` can refuse it.
Without the gate the line reads `kbd.deny FAIL rc=-11`, the `EAGAIN` TTY would have had, or carries
a count, with VFS holding keystrokes. The probe is a blocking call on a peer VFS names by boot
endpoint, which is the reason for the `vinput`-before-`vfs` ordering; nothing in the log polices
that ordering, since a `vinput` not yet in its receive loop only makes VFS wait.

The data path — a key becoming a record, the record a byte, the byte a character on the screen — is
[proved from TTY's side](#what-the-boot-log-proves), on a boot that is typed at.

### `virtio-net`

`drivers/virtio-net/` (slice 6.9) is the fourth consumer of `driver-rt` and the machine's network
card. It publishes itself under its proc name, `vnet`, sits in boot slot 14, and does **packet I/O
only**: it brings the card up, reads its MAC, sends one frame of its own at boot, and reports the
frames it receives. Nothing else in the system talks to it.

The device is a QEMU `virtio-net-device`, attached to **every** boot on `virtio-mmio-bus.24` with a
fixed MAC, `52:54:00:12:34:56`, on a `user` (slirp) backend that reaches nothing past slirp's own
gateway, and with a `filter-dump` writing every frame that crosses it to a capture file on the host
([the runner](../boot/overview.md#the-network-card) has the arguments). Since slice 6.10 the GPU
sits in the next slot of the same page, so on the default machine the card's registers are reached
through [`SYS_DEVIO`](#sys_devio-a-shared-page-is-mapped-to-nobody), not a mapped page. The driver
did not change for it above `adopt`: it is generic over `Transport` and was handed a devio one, and
slice 6.9's proofs, unchanged, are its proof on the new transport. On a hand-run `MINIXRS_FB=ramfb`
boot the card is alone in its page again and is mapped as before.

The crate has `virtio-input`'s shape. The pure half is host-tested: the feature word, the queue
indices, where the MAC sits in configuration space and where the queues and buffers sit in the DMA
run (`bringup.rs`); the boot frame, how a used receive buffer is decoded, which buffer came back,
how many frames are reported, and the transmit buffer's one-shot life (`frames.rs`). `main.rs` does
the kernel calls, the queues and the interrupt around them. Outside its tests the crate has no
`unsafe` block: the `driver-rt` constructors for the DMA run and the register window are called
inside `adopt`.

#### What "packet I/O only" means

- **No request band, so no client.** Every band below `NOTIFY_MESSAGE` is allocated and there is no
  network stack to be a client, so phase decision H10 gives the driver none. Nothing can ask it to
  send a frame, and it has no frame to hand anyone: **every request is answered `ENOSYS`**. No VFS
  node routes to it and no server probes it.
- **One frame of its own, at boot, once.** With no client, the transmit half is proved by a frame
  the driver builds itself: an **ARP request**, broadcast from the card's MAC, asking who has
  `10.0.2.2` and to be told at `10.0.2.15`. Those are slirp's default gateway and guest addresses,
  pinned by the runner's `net=10.0.2.0/24`, and the two constants in `frames.rs` are the whole of
  the driver's knowledge of IP.
- **The reply is the receive proof.** An ARP request is chosen because slirp **answers** it: the
  answer is a frame injected from the host's side with no host script to inject it. A frame of an
  experimental ethertype, or a gratuitous ARP, would draw nothing back.
- **And no more.** The driver does not answer ARP, resend, or keep an address table. A slice that
  wants any of that is building a stack, and allocates a band first.

#### Bringing the card up

Bring-up runs once, after `sef_startup`, in straight-line code, and prints exactly one verdict line.
The order is `virtio-input`'s, with the MAC read where that driver asks what kind of device it has,
and steps 1–3 are [`adopt`](#driver-rt), as for every virtio driver:

1. `GET_VIRTIO_MMIO`; `ENOENT` prints `no device`. The runner attaches the card to every boot, so
   that line is a forbidden marker.
2. `GET_DMA`, then the kernel's stamp in the run's first eight bytes ([`cookie_ok`](#driver-rt)).
3. The transport the kernel's reply names — on the default machine `DevioTransport` — then
   `DeviceID` must be 1.
4. `negotiate`, requesting **`VIRTIO_NET_F_MAC` (bit 5) and nothing else**, so the accepted word is
   `MAC | VERSION_1`, `0x100000020`: no checksum or segmentation offload, no `MRG_RXBUF`, no control
   queue, no `STATUS`, no multiqueue. A card that does not offer `MAC` is `virtio FAIL step=features
   why=no-mac`, judged on the word `negotiate` *accepted*, so the device briefly has `FEATURES_OK`
   before the failure sets `FAILED` — a card with no address of its own cannot send the boot frame.
5. **The MAC**: six [`config_read_u8`](#driver-rt) reads at configuration offsets 0–5, each one byte
   wide and under the generation check. After `FEATURES_OK`, because the field is defined only once
   `MAC` is negotiated; before `DRIVER_OK`, for `virtio-input`'s reason. `status` at offset 6 is not
   read: `STATUS` is not negotiated.
6. Size `receiveq1` (queue 0) and `transmitq1` (queue 1), each under its own `QueueNumMax`; lay the
   run out (below); enable both.
7. Chain **every** receive buffer into `receiveq1`, device-writable — one per queue entry.
8. Set `DRIVER_OK`, read it back.
9. Claim the INTID, then claim `INTID + 1`, which must be refused with `EPERM`.
10. Notify `receiveq1`, once.
11. `[diag vnet] virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56`.

`rxq=` and `txq=` are the two queues' sizes: `driver-rt`'s cap of 8 under a `QueueNumMax` of 1024
for both on QEMU 11.0.3. They are sizes, not a count of buffers — step 7 posts one buffer per entry
and fails bring-up if one will not chain, so on this line eight were posted, but the number is read
from the queue, not from step 7. `mac=` is the six bytes read out of the device, so the marker
proves the byte-wide reads hit the right offsets, against the address the runner set. A failing step
prints `virtio FAIL step=<step> …` and abandons the rest without resetting the device; one after the
negotiation also marks it `FAILED`. No step waits on a register or a ring.

On QEMU 11.0.3 under slirp the card offers `0x10130bf8024` — `MAC`, `MRG_RXBUF`, `STATUS`, the
control queue, `EVENT_IDX`, `INDIRECT_DESC`, `VERSION_1` and `RING_RESET` among them, and no
checksum offload, which QEMU masks for a backend without a virtio-net header. `Status` reads 0 when
the driver starts: the firmware leaves the card alone, tries no network boot, and puts nothing on
the wire.

#### Seven pages of sixteen

| DMA page | Holds                                                                 |
| -------- | --------------------------------------------------------------------- |
| 0        | `receiveq1` (queue 0)                                                 |
| 1        | `transmitq1` (queue 1)                                                |
| 2–5      | eight receive buffers, 1526 bytes each, two to a page, device-written |
| 6        | one transmit buffer, 1526 bytes, driver-written                       |

`bringup::vnet_layout` consumes the `DmaRegion`. Both queue pages come off the front with
`split_queue` before any buffer is taken, so no buffer can reach a ring; receive buffer *i* is at
byte `(i % 2) * 1526` of page `2 + i / 2`, and none crosses a page boundary (two are 3052 bytes of
4096). A run that is not page-aligned, holds fewer than seven pages, or meets a queue larger than a
page or sized outside `1..=8` is refused (`virtio FAIL step=queue`).

**1526 bytes is a header and the largest frame.** Under `VIRTIO_F_VERSION_1` every frame crosses the
queue behind a 12-byte `virtio_net_hdr` — `num_buffers` is present whether or not `MRG_RXBUF` is
negotiated — and with neither `MRG_RXBUF` nor any receive offload negotiated the device delivers no
frame longer than 1514 bytes, so 12 + 1514 holds anything it may send.

#### The boot frame

After bring-up, and whatever its verdict, the driver runs its
[`getinfo.deny` battery](#what-the-boot-log-says-about-the-network). Then, on a card that came up,
it sends the boot frame: `frames::boot_frame` writes a zeroed 12-byte header — no `NEEDS_CSUM`, no
GSO — and the 42-byte ARP request into the transmit buffer, and the driver posts **exactly those 54
bytes** (`DmaBuf::prefix`) as one device-readable chain on `transmitq1`, and notifies that queue.
Posting the whole 1526-byte buffer would send 1514 bytes of frame. A frame that cannot be posted
prints `tx FAIL step=…` (forbidden); the device is left working.

The transmit buffer has one life, `frames::TxOnce`: posted once, completed once, never re-posted.
When `transmitq1` returns its head the driver prints `[diag vnet] tx ok len=42` — the frame's length
without its header. A second completion of that head, a completion of a head never posted, or one
before anything was sent is a fault. `tx ok` says the device took the frame back, not that it left
the machine: that is [the capture's](#what-the-boot-log-says-about-the-network) to say.

#### Receiving

The handler is [the driver loop](#the-driver-loop) with two walks: read `InterruptStatus`,
acknowledge exactly those bits, walk `receiveq1` until it is empty, walk `transmitq1` until it is
empty, re-arm. For each used element of `receiveq1`:

- **which buffer came back**: `frames::RxInFlight` maps the chain head to a receive buffer, and a
  head that carries none is a fault;
- **what is in it**: the buffer's first 26 bytes are read and `frames::decode_rx` judges the used
  length **before** it believes them — below 26 (a header and an Ethernet header) or above 1526
  (more than the buffer posted holds) is a fault. Otherwise the frame is the used length less 12
  bytes, and its ethertype is read big-endian from bytes 12–13 of the frame, 24–25 of the buffer.
  Neither the header's `flags` nor its `num_buffers` is looked at;
- **the report**: every frame is counted (`frames::RxReport`) and the first four print `[diag vnet]
  rx ok len=<frame length> type=<ethertype> n=<count>`; later frames are counted silently, so a
  chatty backend cannot flood the serial line. The count saturates and never wraps back into the
  reported range;
- **the same buffer is chained straight back in** before the next element is looked at — the device
  drops a frame it has no buffer for — and the queue is notified once per walk, after it, if
  anything was.

**The driver does not look at the destination.** No control queue is negotiated, so nothing can set
the device's receive filter, and QEMU's card delivered a frame addressed to another MAC (read from
its behaviour, not from its source); `decode_rx` reads a length and an ethertype and nothing else.
An `rx ok` line therefore says a frame arrived, not that it was addressed to this card.

A used length out of range, a head that carries none of the driver's buffers, a buffer that will not
chain back, a bad transmit completion, any `QueueFault` or a refused re-arm marks the device
`FAILED`, is reported once as `[diag vnet] virtio FAIL step=io …`, and ends it: the offending buffer
is not re-posted and the line stays masked. No healthy boot reaches that state. **Neither walk has
an iteration cap**, the ruling made for `virtio-input`'s: a device that completes buffers as fast as
they are re-posted keeps the driver in its walk. Nothing waits on `vnet`, so it stalls only itself.

#### What a caller hears

Nothing it asked for. A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt; any other
`NOTIFY_MESSAGE` is dropped; neither is answered. **Every request, from anyone, is answered
`ENOSYS`** — with a device or without, broken or not — because there is no band and a caller inside
a `SENDREC` must not be left waiting. The driver never polls, and, like every virtio driver,
[it cannot exit](#a-virtio-driver-cannot-exit).

#### What the boot log says about the network

Every boot, fed or not and with the stubs on or off, prints:

```text
[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet access=devio
[dma] vnet va=0xc0000000 pages=16 pa=0x...
[diag vnet] virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56
[diag vnet] getinfo.deny ok n=2
[diag vnet] rx ok len=64 type=0x0806 n=1
[diag vnet] tx ok len=42
```

All six are required markers of both full boots. There is no `[devmap] vnet` line on the default
machine — nothing is mapped — and the line is forbidden there.

`getinfo.deny ok n=2` is two gates in the kernel, not in the driver. `GET_FRAMEBUFFER` is TTY's
alone — the kernel maps the screen into one address space — and, since slice 6.10, `GET_SCANOUT` is
`vgpu`'s alone, since it discloses a physical address. `vnet` holds the two virtio selectors, so a
gate that let every virtio driver through would answer either. The driver asks for each and requires
`EPERM`; opened to every virtio driver, the framebuffer gate makes the line read `getinfo.deny FAIL
case=0 rc=0`. It is the probe of both gates' too-wide direction, which TTY's own battery cannot
make.

**`rx ok` comes before `tx ok`**, on every boot recorded. slirp answers inside the device's send, so
the reply is in `receiveq1` before the guest takes its first interrupt, and the handler walks
`receiveq1` first. One interrupt therefore carries both completions, which also means no boot causes
a second one: the re-arm after the walks is held by reading, not by a marker. `len=64` is slirp's
42-byte reply, zero-padded to 64 bytes by slirp (Ethernet's minimum without the FCS is 60).

The serial lines say what the driver saw. **What crossed the wire is proved from the host**, by the
capture QEMU writes beside the boot and `tools/check-netdump.py`, which CI runs on both full boots:
it requires the boot frame, byte for byte against a frame written out by hand, and after it slirp's
reply addressed to the card's MAC. That is the half `rx ok` cannot give — with the boot frame's
source zeroed, slirp answered `00:00:00:00:00:00`, the device delivered the answer, and `rx ok`
printed as on a healthy boot; only the capture check failed. Together they are the round trip: the
frame left through the device, the answer came back through it, and the driver saw it arrive.

### `virtio-gpu`

`drivers/virtio-gpu/` (slice 6.10) is the fifth consumer of `driver-rt` and the machine's display.
Its process name is `vgpu`, it sits in boot slot 15, and it serves nobody: it shows on the display
the screen [TTY draws](#the-screen), and nothing else. TTY's renderer did not change for it. TTY
still stores pixels into memory mapped at `FB_VA`; what changed is whose memory that is, and that
somebody now has to tell the device to look at it.

The device is a QEMU `virtio-gpu-device` asked for an 800×600 display, attached to **every** boot on
`virtio-mmio-bus.25`, beside the network card in the fourth page — so its registers are reached
through [`SYS_DEVIO`](#sys_devio-a-shared-page-is-mapped-to-nobody), like the card's. It replaced
`ramfb` as the machine's display; a `MINIXRS_FB=ramfb` boot, run by hand, attaches `ramfb` instead
and no GPU (see [the build chapter](../build.md#the-screen)).

The crate has `virtio-input`'s shape. The pure half is host-tested: every command and response the
driver sends or reads, encoded and decoded as bytes against the virtio 1.2 §5.7 layouts (`cmds.rs`);
the feature word, where the queue and the command buffers sit in the DMA run, and whether the
kernel's surface is one the device can scan out (`bringup.rs`); the `GET_SCANOUT` reply
(`scanout.rs`); and the flush's state machine (`flush.rs`). `main.rs` does the kernel calls, the
queue and the interrupt around them. The crate has no `unsafe` block.

#### The surface is the kernel's

The firmware does not drive a virtio GPU — edk2 has no driver for one, so Limine reports no
framebuffer — and so the kernel provides the memory itself. When it accepted no firmware framebuffer
and its probe assigned a GPU, the kernel reserves the **GPU surface**: 469 contiguous frames from
the allocator that serves the DMA runs (never freed, never on the free list), zeroed, at one fixed
mode — 800×600, pitch 3200, 32 bits per pixel, red at bit 16, green at 8, blue at 0. That is the
mode `ramfb` was measured at in slice 6.7, chosen so that every geometry figure the boot log and the
screen check know stays as it was. The kernel records it as the accepted framebuffer with its
**source** set to GPU, prints `[fb] gpu …`, and maps it into TTY at `FB_VA` as **normal** memory,
not device memory: it is RAM, and `map_page_in`'s
[invariant](#protdevice-and-the-ramdevice-invariant) forbids a device mapping of RAM. TTY's renderer
does only aligned 32-bit volatile stores, which are right on either.

`vgpu` never maps the surface. It asks the kernel where it is with one more `SYS_GETINFO` selector,
[`GET_SCANOUT` (68)](../reference/syscalls.md#sys_getinfo-selectors), which answers the surface's
physical address, size, pitch and channel shifts to `vgpu` and `EPERM` to everyone else, and
`ENOENT` when there is no surface. It checks the answer (`bringup::surface_verdict`: 32 bits per
pixel, the shifts that make `B8G8R8X8`, a pitch of exactly four bytes a pixel) before it touches the
device, and then only ever names that address to the device.

#### Bringing the display up

Bring-up runs once, after `sef_startup`, in straight-line code:

1. [`adopt`](#driver-rt) — `GET_VIRTIO_MMIO`, `GET_DMA` and its stamp, the transport (devio on the
   default machine), `DeviceID` 16. `no device` is what a `MINIXRS_FB=ramfb` boot prints.
2. `GET_SCANOUT` and the surface's verdict — `no surface rc=…` when the kernel allocated none (a
   firmware framebuffer won), `surface FAIL why=…` for one the device could not be given.
3. `negotiate`, requesting **nothing**: the accepted word is `VERSION_1` alone, `0x100000000`. No
   3D, no EDID, no blob resources. QEMU 11.0.3 offers `0x10130000002`.
4. `controlq` (queue 0) sized under its `QueueNumMax` (1024 on QEMU 11.0.3, so `driver-rt`'s 8),
   laid out and enabled. `cursorq` (queue 1) is never touched, which virtio permits.
5. `DRIVER_OK`, read back; the INTID claimed, and a claim on `INTID + 1` must answer `EPERM`.
6. Four commands, each one request/response chain, the device notified, and the answer **waited for
   by interrupt** — a receive filtered to `HARDWARE`, blocked, never polling, as `virtio-blk` waits;
   TTY's notifications arriving meanwhile stay pending in the kernel. `GET_DISPLAY_INFO` (scanout 0
   must be enabled; its size is reported, not required), then `[diag vgpu] virtio ok …`;
   `RESOURCE_CREATE_2D` — resource 1, `B8G8R8X8_UNORM`, whose little-endian pixel is `0x00RRGGBB`,
   TTY's format; `RESOURCE_ATTACH_BACKING` — one entry, the surface's physical address and length,
   enough because the surface is contiguous; `SET_SCANOUT` — scanout 0 shows resource 1, the whole
   surface; then `[diag vgpu] scanout ok …`.
7. One flush, so that whatever TTY drew before the scanout existed is shown. The main loop completes
   it, like every later one.

A transport step that fails prints `virtio FAIL step=…`, as every virtio driver's does; a command
answered with anything but `OK_NODATA` (`OK_DISPLAY_INFO` for the first) prints `FAIL <step>
type=…`, and the driver idles with the device left as it is. Every one of those lines is forbidden.

The DMA run uses two of its sixteen pages: `controlq` on page 0, and two **command slots** on page
1, each a 512-byte request buffer and a 512-byte response buffer. Bring-up uses slot 0 and a flush
uses both. The surface is not in the run — at 469 pages it is the kernel's, not the driver's.

#### The flush: TTY notifies, `vgpu` copies

The device scans out its own copy of the resource, so a store TTY makes to the surface reaches the
display only when the driver tells the device to fetch it. After any `console_write` that changed
the grid on a GPU surface, TTY sends `vgpu` one `NOTIFY`; it never waits on the display, and a
failed notification is reported once, `[diag tty] fb notify FAIL rc=…` (forbidden), and the write
carries on. On a firmware framebuffer TTY notifies nobody: there the device reads the memory TTY
draws in.

A flush is a **pair** of chains: `TRANSFER_TO_HOST_2D` in slot 0 and `RESOURCE_FLUSH` in slot 1,
both over the whole surface, posted together with one queue notification. The pure `flush::Flush`
decides when, and it allows at most one pair in flight and one owed:

| State     | Event                      | Then                                                |
| --------- | -------------------------- | --------------------------------------------------- |
| idle      | TTY's notification         | post a pair; in flight                              |
| in flight | TTY's notification         | owe one (`dirty`); post nothing                     |
| in flight | the pair's last chain back | if owed, post the next pair; else idle              |
| idle      | any chain back             | a fault: the device returned something never posted |

Any number of writes therefore cost at most one transfer in flight and one owed, and the kernel's
pending-notify bit has already coalesced the notifications that arrived while the driver was not
receiving — the keyboard's notify-then-pull in reverse. The transfer is the whole surface, about 1.9
MB copied by QEMU per flush, which is the honest cost of having no dirty rectangles; the boot budget
measured it. The first completed pair of a boot prints `[diag vgpu] flush ok n=1`; every later one
is silent.

The interrupt handler is [the driver loop](#the-driver-loop) with one walk. A used element whose
head is not one of the pair's, a response that is not `OK_NODATA`, a completion the flush machine
did not expect, a chain that will not post, any `QueueFault` or a refused re-arm ends the device —
`FAIL io …` (or `FAIL flush …` for a response of the wrong type), once, and the line stays masked.
TTY's later notifications are then dropped, and the display keeps what it last showed.

#### What a caller hears

Nothing it asked for. A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt, one from TTY asks for a
flush, and any other is dropped; none is answered. **Every request, from anyone, is answered
`ENOSYS`**, with a device or without. The driver never polls, and, like every virtio driver,
[it cannot exit](#a-virtio-driver-cannot-exit).

Unlike every other virtio driver it **does not publish to DS**. Nothing looks it up: TTY, the one
process that sends it anything, names it by its boot endpoint, and no driver in the boot image can
restart, so a lookup could never answer anything else.

#### What the boot log says about the display

Every boot the runner makes by default prints:

```text
[virtio] slot=25 pa=0xa003200 id=16 ver=2 drv=vgpu access=devio
[dma] vgpu va=0xc0000000 pages=16 pa=0x...
[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469 pa=0x...
[devmap] tty fb va=0x100000000 pages=469 pa=0x...
[diag tty] fb ok w=800 h=600 cols=100 rows=37
[diag vgpu] virtio ok features=0x100000000 q0=8 display=800x600
[diag vgpu] scanout ok res=1 w=800 h=600 fmt=B8G8R8X8
[diag vgpu] deny ok n=2
[diag vgpu] flush ok n=1
```

All of them are required markers of both full boots, each as far as its last asserted field (the
`pa=` fields follow the firmware's memory map). The format is in `scanout ok` on purpose: the
console is grey on black, whose channels are equal, so a red/blue swap is invisible to the screen
check, and only the line can say which format the device was given.

`deny ok n=2` is the driver's battery of two gates the kernel must hold, run after bring-up whatever
its verdict: `GET_FRAMEBUFFER`, TTY's selector, must answer `EPERM`; and a `SYS_DEVIO` read at
offset `0x200`, one past the end of the driver's own slot, must answer `EINVAL` — or `EPERM` on a
boot where no device was adopted, since without a devio assignment the kernel refuses the caller
before it looks at the offset.

**That the right pixels reach the display is proved from the host**, by the same
[screen check](../build.md#the-screen-check) slice 6.7 built for `ramfb`, now run on the GPU: it
dumps the display QEMU shows — the scanned-out resource — decodes every cell with TTY's renderer and
finds the text in the serial log. Both of its verdicts, `typed=yes` and `scrolled=yes`, need flushes
long after bring-up, so a TTY that stopped notifying, or a driver that stopped flushing, leaves a
screen that never scrolls. Before the first `SET_SCANOUT` QEMU shows a placeholder of its own —
"display output is not active", in grey on black — which the check refuses as not glyphs, so a dump
taken too early uses up one try and cannot pass.

### A virtio driver cannot exit

The DMA run is ordinary RAM, so every address-space teardown would free it while the device may
still be writing to it. No device-reset path exists yet, so the kernel guards the three ways the run
could be freed. `do_exit` and `do_exec` `assert!` that the process holds no virtio assignment, so
the kernel halts with a message naming the missing reset path; and `VMCTL_PT_UNMAP` answers `EPERM`
for an address inside the DMA window of a process that holds one. Boot drivers never exit, so none
of the guards fires on a healthy boot; a mutation that made `vblk` send `PM_EXIT` showed the exit
guard firing.

Since slice 6.10 one more piece of RAM is in the same position without a guard of its own: the GPU
surface, which the device reads and which is mapped into **TTY** as ordinary memory. TTY holds no
virtio assignment, so nothing would stop its teardown from freeing the surface's frames while the
GPU still scans them out. TTY never exits either; the reset path that pays for the DMA runs has to
cover the surface too.

## TTY

`drivers/tty/` is one crate in two halves since slice 6.7: a binary, which is the driver, and a
library, which is [the screen's renderer](#the-screen) and, since slice 6.8,
[the keymap](#the-keymap). The binary is four files. (Until slice 6.6 there was a fifth, `cdev.rs`:
the request validator, `read_plan` and `Waiter`. They are [`driver-rt`'s `cdev` module](#driver-rt)
now, shared with `virtio-console` and `virtio-input`, and TTY passes `CDEV_MINOR_CONSOLE` as its one
minor.)

- **`input.rs`** — the input ring, also pure and host-tested: bytes waiting to be read, whichever of
  its two sources they came from. Since slice 6.8 it also holds the three decisions of a keyboard
  pull, the echo rule among them.
- **`irq.rs`** — the interrupt line: the claim, its denial battery, the delivery proof, and the
  receive service.
- **`pl011.rs`** — volatile accesses to the UART's registers at `TTY_UART_VA`, and all of the
  crate's `unsafe` but one store (the other is the framebuffer's, in `main.rs`). Transmit polls
  `FR.TXFF` before each `DR` store and translates LF to CRLF; receive is `getc` (one byte out of the
  FIFO, or "empty" when `FR.RXFE` is set), `set_rx_masks` and `ack_rx`. The register offsets are
  deliberately duplicated from the kernel's own PL011 writer; they cannot be shared, because the
  kernel crate is bare-metal-only and pinned by `forced-target`, so it can never be a user-space
  dependency — and a register layout is a hardware fact, not a shared ABI.
- **`main.rs`** — the SEF loop, the two handlers, the keyboard pull, and `console_write`, the one
  path every console byte takes out of the driver, which since slice 6.10 ends by notifying the GPU
  driver when it drew on a GPU surface.

The library half is `lib.rs` and five modules: `font`, `grid`, `paint` and `reply`, described under
[The screen](#the-screen), and `keymap`, described under [The keyboard](#the-keyboard).

TTY has two roles on the CDEV band. To VFS it is a driver: it serves `CDEV_WRITE` and `CDEV_READ`
for the console. To `virtio-input` it is a **client**: it sends that driver `CDEV_READ`s of its own,
through a grant it issues. The first role is the next five sections; the second is
[The keyboard](#the-keyboard).

### Transmit

The write handler captures `m_source` **first** (it is both the reply target and the granter),
validates, pulls the bytes across with `SYS_SAFECOPY(SAFECOPY_FROM, caller, gid, offset, staging,
n)`, hands them to `console_write`, and replies `n`. A negative `SYS_SAFECOPY` result is relayed
**verbatim**: `EPERM` ("your grant does not authorize this") and `EFAULT` ("your buffer is not
mapped") are different bugs on the client's side. Transmission is polled; no interrupt is involved
in it.

`console_write` has **two sinks, and the UART comes first**. It writes the whole buffer to the
PL011, and only then, when TTY has a screen, draws the same bytes on it — and, when the screen is
the GPU surface and the bytes changed the grid, sends [`vgpu`](#virtio-gpu) one `NOTIFY` so that the
display catches up (a notification never blocks, so the console never waits on the display). The
order means that no byte reaches the serial line later for being painted first, and adding the
screen changed the text of no serial marker. (The boot as a whole does run slower for the painting
done between writes; [the cost is measured below](#a-scroll-repaints-only-what-changed).) The banner
goes through the same function, and so does [the echo of what the keyboard typed](#echo), so there
is one output path and not three. What does *not* go through it is everything the kernel prints —
its own trace lines and the `[diag …]` lines servers print through `SYS_DIAGCTL` — because the
kernel writes the UART itself. Those stay on the serial line only: the screen shows what user space
writes to the console, and nothing else.

Two departures from the server template are worth naming. The staging buffer lives in `main`'s
frame, never in the init callback's — the kernel reads and writes it while TTY is blocked inside the
`SYS_SAFECOPY` SENDREC, so the frame must outlive every call that names it (the same rule
`GrantPool` follows). One 256-byte buffer serves both directions, and the keyboard pull as well,
since each use is finished before the next message is received. And an **unknown `m_type` gets a
reply**, where DS harmlessly drops one: a driver's clients all SENDREC, so a dropped request blocks
the caller forever.

A notification is the exception, because its sender is not waiting for anything. (TTY sends one of
its own after a write that drew on the GPU surface, [above](#transmit); it receives none from the
GPU driver.) The loop settles three sources before it dispatches a request, each identified by the
kernel-stamped `m_source`. A `NOTIFY_MESSAGE` from `HARDWARE` is the interrupt line
([below](#the-interrupt-line-a-proof-then-receive)). **Everything** from the keyboard driver is
settled next: its notification starts [a pull](#the-pull), and any other message from it is dropped
— TTY never answers `vinput`, for a reason given there. And a `NOTIFY_MESSAGE` from anybody else is
dropped without a reply; TTY has no third notifier, so that arm is for a stranger's.

The loop also does one thing that serves no client. Before it replies to the **first** request it
ever receives, TTY sends that request's sender a `NOTIFY` — once per boot. (The keyboard driver's
messages never reach this point, so the probe cannot be aimed at it.) The sender is VFS, in the
middle of a `SENDREC` to TTY, so the kernel cannot deliver the notification and latches it; VFS's
next request to TTY then meets a notification latched from the very process it is asking. That is
the collision the kernel rule in
[IPC](../ipc/overview.md#a-notification-is-never-the-reply-to-a-sendrec) is about, made to happen on
every boot instead of once in a while, and [the boot log](#what-the-boot-log-proves) shows its
outcome. To VFS it is one spurious "ask again", which the read contract already allows.

### The screen

Since slice 6.7 TTY draws the console as well as transmitting it. The framebuffer has one of two
sources. It is either the one the firmware set a mode on and
[Limine reported to the kernel](../boot/overview.md#the-boot-framebuffer), which the kernel
validated, kept out of the frame allocator and mapped as device memory — `ramfb` on a
`MINIXRS_FB=ramfb` boot — or, since slice 6.10 and on every boot the runner makes by default, the
[GPU surface](#the-surface-is-the-kernels): RAM the kernel allocated because the firmware offered
none, mapped as normal memory, and shown by [`virtio-gpu`](#virtio-gpu). Either way it is mapped
into TTY — and into nothing else — at `FB_VA`, the base of
[the framebuffer window](../memory/overview.md#the-framebuffer-window), and TTY draws on both the
same way, with the one difference that after a write to the GPU surface it tells the GPU driver. TTY
draws text on it in an 8×16 bitmap font: light grey (`0xAAAAAA`) on black, wrapping and scrolling.
There is no cursor, no colour and no escape-sequence terminal. What is typed on
[the keyboard](#echo) appears here because TTY writes it to the console like any other text.

#### Asking for it

TTY cannot see the bootloader's description of the screen, so it asks the kernel: one
[`SYS_GETINFO(GET_FRAMEBUFFER)`](../reference/syscalls.md#sys_getinfo-selectors), made once, in
`main`, as soon as `sef_startup` has returned and before the banner. It then prints exactly one of
three lines:

```text
[diag tty] fb ok w=800 h=600 cols=100 rows=37
[diag tty] fb none rc=-2
[diag tty] fb FAIL <reason>
```

`fb none` is the kernel declining. `rc=-2` (`ENOENT`) means the kernel has no framebuffer — it
accepted none from the firmware and allocated no GPU surface — which is the ordinary answer on a
machine without a display; any other value is a defect — `rc=-1` (`EPERM`) would mean the kernel's
gate on the selector and the loader that mapped the screen name two different processes.

`fb FAIL` is a reply TTY will not draw on. The reply is the only thing between a wrong number and a
store through a device mapping, so TTY **validates it again rather than trusting it**
(`reply::accept`). The checks run in this order and the first that fails is the `<reason>`:

| `<reason>`       | What was wrong                                                         |
| ---------------- | ---------------------------------------------------------------------- |
| `va`             | the reported address is not `FB_VA`, the one address TTY stores at     |
| `source`         | the source byte is neither firmware (0) nor GPU surface (1)            |
| `bpp`            | not 32 bits per pixel                                                  |
| `shift`          | a colour channel's shift is not 0, 8, 16 or 24                         |
| `shifts-overlap` | two channels share a shift                                             |
| `zero-size`      | the width or the height is zero                                        |
| `pitch`          | the pitch is not a multiple of 4, or is less than `width * 4`          |
| `window`         | `pitch * height` is more than the framebuffer window could hold mapped |
| `grid`           | the screen is smaller than one 8×16 cell                               |

The kernel applied the format conditions to Limine's answer — and to its own surface — before it
mapped anything, and it wrote the address and the source and bounded the size by the same window, so
an `fb FAIL` for any of the first eight reasons means the kernel and TTY disagree. `grid` is the
exception, and an honest refusal: the kernel accepts any screen with a non-zero width and height,
including one smaller than a character cell, and it is TTY that has no use for it. After `fb none`
or `fb FAIL` TTY is **serial-only** for the rest of the boot: the screen half of `console_write`
does nothing, and every serial marker still passes. The runner gives every boot a display, so both
lines are forbidden markers.

On acceptance TTY stores the background colour in every pixel of the screen, and only then prints
`fb ok` — so that line also says that a whole screen of stores through the mapping did not fault —
and only then writes the banner, which is therefore the screen's first line.

`cols` and `rows` are the width divided by 8 and the height by 16, rounded down, and capped at 160
and 64. The GPU surface is 800×600, the mode QEMU's `ramfb` comes up at under edk2 and was measured
at in slice 6.7, which is 100 columns by 37 rows with eight rows of pixels left over at the bottom;
a margin like that is cleared once and never drawn on again. A screen larger than 160×64 cells is
used that far from its top-left corner and the rest stays background.

#### The library half

Everything that can be decided without touching a device is in the crate's library (`minixrs_tty`,
`src/lib.rs`), which is pure, host-tested, and declares `#![forbid(unsafe_code)]` — something the
binary cannot say for itself, since its `_start` needs `unsafe(no_mangle)`:

- **`font`** — glyph lookup over [the vendored font](#the-font): `glyph(byte)` returns sixteen
  bytes, one per pixel row, bit 7 leftmost.
- **`grid`** — the text model: a fixed 160×64 array of bytes, a cursor, and one operation,
  `Grid::put(byte)`, which is the whole of [what a byte does](#what-a-byte-does). `put` returns the
  *damage* — nothing visible, one cell, or "the grid scrolled" — so the caller knows what to paint.
- **`paint`** — turns grid cells into pixel stores, through a trait with a single method,
  `Surface::store(x, y, pixel)`. It also holds `Format`, the validated description of a framebuffer
  (geometry, channel shifts, and the grid that fits), and `decode_cell`, the inverse of painting,
  which [the screen check](../build.md#the-screen-check) uses on the host.
- **`reply`** — the `GET_FRAMEBUFFER` reply, decoded, and the accept-or-refuse decision in the table
  above.

(The library's fifth module, `keymap`, has nothing to do with the screen; it lives here because it
is pure. See [The keymap](#the-keymap).)

Unlike [MFS](../servers/overview.md), whose library and binary are separated by a cargo feature,
there is no feature gate between the two halves: nothing reaches this library from a build script.
`tools/fbcheck` depends on it, so a screen dump is decoded by the code that painted it.

What is left in `main.rs` is one kernel call, the verdict line, and `Screen` — the binary's
implementation of `Surface`, and the only place the driver touches the framebuffer. The grid and the
record of what has been painted (below) are locals of `main`, passed down by `&mut`; at 10 240 bytes
each they are the largest things on TTY's stack, and `main`'s frame is 21 696 bytes of the 64 KiB a
driver gets — 320 more than before slice 6.8, which added the keyboard's grant pool, the keymap's
five flags and the pull's two 64-byte arrays to it.

#### What a byte does

`console_write` feeds each byte to `Grid::put`:

| Byte          | Effect                                                        |
| ------------- | ------------------------------------------------------------- |
| `0x20..=0x7E` | draw at the cursor and advance; at the last column, see below |
| `\n`          | column 0 of the next row; past the last row, scroll one row   |
| `\r`          | column 0                                                      |
| `\t`          | advance to the next multiple of 8, clamped to the last column |
| `\b`          | back one column unless already at column 0; erases nothing    |
| anything else | drawn as `?` — `ESC` included                                 |

**The wrap is deferred.** Writing in the last column does not move the cursor to the next row; it
leaves it where it is with a wrap *pending*, and the wrap happens when the next drawn byte arrives.
A line of exactly as many bytes as the screen has columns, followed by `\n`, therefore takes one row
and not two: the `\n` uses up the pending wrap instead of adding to it. `\n`, `\r` and `\b` cancel a
pending wrap; `\t`, which at the last column has nowhere to go, leaves it.

The grid stores bytes as they are drawn, so an unprintable byte is stored as `?` and a tab stores
nothing at all — it only moves the cursor. (The UART sink is separate and unaffected: it transmits
the bytes as given, with LF translated to CRLF.)

#### Stores only, never a read

A firmware framebuffer is a **device** mapping, like the UART's page, and the GPU surface a normal
one; TTY cannot tell which it has, and touches either in exactly one way: an aligned, volatile,
32-bit store of one pixel.

```text
write_volatile((FB_VA + y * pitch + x * 4) as *mut u32, pixel)
```

It never reads a pixel back, never views the mapping through a slice, and never copies or fills it
in bulk — no `copy_nonoverlapping`, no `memset` — because those are the operations a compiler is
free to turn into unaligned, merged or widened accesses, which device memory faults on or
mishandles. `volatile` keeps the one store that remains from being merged or elided. The rule is
structural rather than a habit: `Surface` has a `store` and no load, so the renderer has nothing to
call that would read.

`Screen::store` re-checks its bound on every call, `x < width` and `y < height`, although the
renderer never asks for a pixel outside them: it is the last line before the device, and a renderer
bug should cost a missing pixel, not a store somewhere else. The bound is in pixels, not in mapped
pages, and the difference is real — the kernel maps whole pages, 800×600 at 32 bits is 468.75 of
them, and the last quarter-page of the 469th belongs, on a firmware framebuffer, to whatever follows
it in physical memory (on the GPU surface it is the surface's own slack: the kernel reserved whole
pages).

A drawn character is 128 stores: every pixel of its 8×16 cell, foreground or background.

#### A scroll repaints only what changed

With no reads there is no "move the pixels up one row". A scroll shifts the *grid*, and the screen
is brought up to date from it. Repainting every cell would do that, and on a full screen every
newline scrolls: 3700 cells, 473 600 device stores, for each line of output. Measured in slice 6.7,
that cut the console's throughput about sixfold.

So `paint` keeps a shadow, `Shown`: the byte last painted in each cell, a second array the size of
the grid, in ordinary memory. `paint_diff` walks the grid after a scroll and stores a cell only
where the grid and the shadow disagree — and console output is mostly short lines that look alike,
so most cells do not. A single drawn byte goes through the same comparison (`paint_cell_diff`), so
rewriting a cell with what it already shows costs nothing. By the same measurement the screen now
costs about a third of the throughput of a console that does not paint at all, where the full
repaint cost five sixths of it.

The shadow is only true if every paint goes through it. It starts as all blanks, which is what the
start-up clear left on the screen, and from then on `console_write` is the only painter and uses
only the two `_diff` functions. A host test in `paint` holds the invariant: it drives generated byte
streams through screens of several sizes and requires the result to be pixel-identical to clearing
the screen and painting the final grid, with the shadow agreeing cell for cell.

#### The font

The font is [Spleen](https://github.com/fcambus/spleen) 8×16, by Frederic Cambus, vendored as
`drivers/tty/font/spleen-8x16.psfu`: the file from the upstream 2.3.0 release, byte for byte, with
the upstream `LICENSE` beside it and a `README.md` recording the release, the tarball it came from
and the SHA-256 of both. Spleen is **BSD-2-Clause**. minix.rs is BSD-3-Clause and the two are
compatible; the font keeps its own licence and is not relicensed.

The file is a PC Screen Font, **version 1** — upstream writes version 2 for its wider faces and
version 1 for this one — with 512 glyphs and a Unicode table. `font.rs` embeds it with
`include_bytes!` and checks its header in a `const` context (the magic, sixteen rows per glyph, a
Unicode table present, the glyph data all there), so a wrong or truncated file fails the *build*.
The 95 printable glyphs are copied into a table at build time and the rest never reach the driver's
image.

The renderer indexes that table by byte, which is sound only because this font happens to put U+0020
to U+007E at glyphs `0x20` to `0x7E`. A PSF file's glyph order is its own business — the Unicode
table is what says which glyph draws which character — so a host test walks the table and pins
exactly that, and a second pins one glyph against a bitmap written out by hand, so that a font read
wrongly cannot agree with itself. The glyphs below `0x20` are symbols, not controls, which is the
other reason every byte outside the printable range draws `?`.

### The interrupt line: a proof, then receive

TTY claims INTID 33 at startup and runs a battery of claims that must each be refused. One object,
`IrqService`, then owns the line for the rest of the boot, in three phases:

- **`Proof`.** TTY sets `UARTIMSC.TXIM`; the PL011 raises its transmit interrupt, the kernel masks
  the line and notifies TTY, and TTY clears `TXIM` and re-arms with `IRQ_ENABLE`. It does this
  twice, because the second notification can only arrive if the first re-arm really unmasked the
  line, and then prints `[diag tty] irq ok rounds=2`. `TXIM` stays clear from then on: the kernel's
  own polled console writes the same UART, and every byte it sends would raise the line again.
- **`Rx`.** In the same step TTY sets `UARTIMSC.RXIM | RTIM` — the receive interrupt, and the
  receive *timeout*, which covers a FIFO holding fewer bytes than its trigger level — and prints
  `[diag tty] rx on`. From here every notification on the line is receive service.
- **`Stopped`.** A failure that has been reported; the line is left masked and nothing more is
  serviced. A proof round that goes wrong, a refused re-arm and a storm all end here, and nothing
  leaves it: `IrqService::can_receive` is `false` from then on. The step from one phase to the next
  is a pure function, `Phase::after`, host-tested for each way of stopping.

Receive service is the pattern from [above](#interrupts-reach-a-driver-as-a-hardware-notification),
in its acknowledge-first order:

```text
write UARTICR = RXIC | RTIC            acknowledge both sources
while FR.RXFE == 0: ring.push(DR)      drain until the FIFO reports empty
IRQ_ENABLE                             re-arm the line at the GIC
NOTIFY the waiter, if any              only if a byte was stored; then forget the waiter
```

The last line is `main`'s, not `irq.rs`'s: `IrqService::on_notify` re-arms and only *reports* that
bytes arrived, so the waiter is notified **after** the line is live again and cannot come back with
a read while it is still masked. If that `NOTIFY` is refused, TTY prints `[diag tty] rx FAIL notify
rc=…` once: it is the only wake-up a parked reader gets, and a reader left waiting with nothing in
the log would look exactly like one nobody typed at. It also records the waiter again rather than
forgetting it, but that retry is nominal — every reason the kernel has to refuse the `NOTIFY` (a
dead or unknown endpoint, no permission to reach it) is permanent for that endpoint, so the next
byte's attempt fails the same way until another reader's `EAGAIN` takes the slot. `DR`'s error flags
(framing, parity, break, overrun) are discarded and the byte kept. TTY writes neither `UARTLCR_H`
nor `UARTIFLS`: the kernel's console shares the UART, the firmware configured it, and the loop is
correct whether the FIFO is on or off. (As measured under QEMU 11 with edk2, it is on — and QEMU
raises the receive interrupt on the first byte regardless of the trigger level.)

Two guards stand behind the loop, each with a forbidden boot marker (the refused `NOTIFY` above is a
third). A notification that drains nothing is legal — it is the price of acknowledging first — but
`RX_EMPTY_STORM` (64) of them **in a row** is a device that is not dropping its line: TTY prints
`[diag tty] rx FAIL storm` and does not re-arm. A refused `IRQ_ENABLE` prints `rx FAIL enable rc=…`.
Either way the line has stopped: TTY wakes the reader parked on it, once, and answers every later
read `EIO` ([below](#receive-answering-cdev_read)) — including for bytes already in the ring. The
run of empty notifications is counted by a small pure type, `EmptyRun`, so the rule is pinned by
host tests rather than by a boot that would need a misbehaving UART. (QEMU's cannot be made to
misbehave this way from the driver's side: skip the drain and the bytes sit in the FIFO in silence,
because the acknowledgement alone drops the line.)

### The input ring

`input.rs`'s `Ring` is a fixed 256-byte FIFO (`TTY_INPUT_MAX`) with four operations: `push`, `peek`
into a slice, `consume(n)` and `len`. It lives in `main`'s frame beside the staging buffer — plain
data, no static, no `unsafe`. Two sources fill it: the PL011's receive interrupt, a byte at a time
as the bytes arrive on the wire, and since slice 6.8 [the keyboard](#the-keyboard), whose bytes are
what the keymap made of the keys. A reader cannot tell them apart.

- **`peek` and `consume` are separate on purpose.** A read copies the oldest bytes out, hands them
  to the client with `SYS_SAFECOPY`, and only then removes them. The copy can fail, and a failed
  read must consume nothing: the bytes are still owed to whoever asks next. A single
  pop-into-a-slice could not express that.
- **A full ring drops the newest byte.** Overwriting the oldest would tear a hole in the front of
  what the reader has not yet seen; refusing the new byte keeps everything already buffered, in
  order. The drop is counted, whichever source the byte came from. **Only the serial drain says
  so**: it prints `[diag tty] rx overflow` when a byte it has just lost made the count exactly 1.
  The keyboard path (`accept_keyboard`) counts its drops in the same counter and prints nothing — so
  if the first byte of a boot to find the ring full is a keyboard's, the count is already past 1
  when a serial byte is first dropped, and the line never prints in that boot.
- **The index arithmetic cannot overflow.** Advancing an index is written as a subtraction from the
  capacity, because drivers ship with overflow checks off.

The bytes in the ring are raw: exactly the bytes on the wire for the serial line, exactly what the
keymap produced for the keyboard, with no CR→LF, no erase and no line buffering. A read returns them
as they are. **Echo is not a property of the ring or of a read**: it happens when a *keyboard* byte
arrives, and only for that source ([Echo](#echo)) — so typing into the window of a boot shows what
is typed, and typing into the terminal a hand-run boot's serial line is attached to still shows
nothing. A line discipline belongs with the shell, and it will live in this module.

### Receive: answering `CDEV_READ`

The read handler validates as a write does and then follows `read_plan`, whose order is the
contract:

1. **A zero-length read answers `0`** — before the ring is looked at, and without recording a
   waiter.
2. **A line that can deliver nothing more answers `EIO`.** If the claim was refused at boot, or the
   line has stopped since, no byte can ever arrive on it. This comes before the ring is looked at.
   "The line" is the **serial** line alone: a boot whose PL011 line is dead refuses reads even with
   a working keyboard, and a dead keyboard changes no answer here. That is the serial line being the
   primary console, and it is left as it is until [that arrangement is reversed](#echo).
3. **An empty ring answers `EAGAIN`**, and the caller is recorded as the waiter — see
   [notify-then-pull](#notify-then-pull-a-read-with-nothing-to-give).
4. **Otherwise copy** `min(asked, buffered, CDEV_MAX_IO)` bytes: `peek` into the staging buffer,
   `SYS_SAFECOPY(SAFECOPY_TO, …)` into the caller's grant, and `consume` only if the copy succeeded.
   The reply is the count, always at least one.

Until slice 6.6 `EIO` covered the refused claim and nothing else: if the delivery proof failed, or
the line stormed or could not be re-armed, a read of an empty ring still answered `EAGAIN` and its
reader waited for a notification that would never come. Now each of those stops the line for good (a
failed proof round did not even leave the `Proof` phase before), every later read answers `EIO`, and
the reader that was already parked is sent its one `NOTIFY` on the transition, so its retry hears
the `EIO` too. During the proof itself receive is merely not on *yet*, so a read then is still
answered `EAGAIN` — its waiter is woken by the first byte, or by the proof failing. Each way of
stopping has already printed a forbidden `FAIL` line, so no healthy boot shows any of this; it is
held by host tests.

### The keyboard

Since slice 6.8 the machine has a keyboard, and it is not TTY's device. Keys come from
[`virtio-input`](#virtio-input), a driver of its own that serves 4-byte key records — evdev key
codes, no text — to TTY and to nobody else. Delivery is
[notify-then-pull](#notify-then-pull-a-read-with-nothing-to-give), the contract TTY serves to VFS,
with TTY on the *calling* side: for this one peer TTY is what VFS is to TTY, a grant-giving client
with a `GrantPool` — one slot — in `main`'s frame.

```text
vinput ──NOTIFY──────► TTY        a key arrived (the waiter was seeded: no EAGAIN came first)
vinput ◄──CDEV_READ─── TTY        grant on the staging buffer; SENDREC; revoke
vinput ───── n ──────► TTY        n bytes of whole records  → keymap → ring → echo
vinput ◄──CDEV_READ─── TTY
vinput ───EAGAIN─────► TTY        …and vinput records TTY as its waiter again
                       TTY ──NOTIFY──► VFS    if any byte reached the ring
```

#### The pull

The arm fires for a `NOTIFY_MESSAGE` whose source is `boot_endpoint(VINPUT_PROC_NR)`. **The keyboard
is named by its boot endpoint, not through DS**: TTY starts before `vinput`, so a lookup could only
happen lazily inside this arm, and no driver in the boot image can exit or restart, so it could only
ever return this.

On that notification TTY loops (`kbd_pull`). Each turn is one grant, one `SENDREC`, one revoke:

1. **Grant** the staging buffer, whole and writable, directly, to `vinput` alone.
2. **`SENDREC`** a `CDEV_READ` on `CDEV_MINOR_KBD` for `CDEV_MAX_IO` bytes. No granter goes in the
   payload; `vinput` takes it from `m_source`, as every driver does. `vinput` never withholds a
   reply, so the call returns at once.
3. **Revoke** the grant — before the reply is so much as looked at, so the grant is not live across
   two turns. The one exception is a revoke that fails: the grant may then still be live and the
   pool's one slot is still taken, so a failed revoke, on any turn — the `EAGAIN` turn included —
   prints `kbd FAIL revoke rc=…` and ends the keyboard. (When the answer on that turn was itself a
   fault, that fault's line is the one printed: there is one `kbd FAIL` line a boot.)
4. **Read the answer** (`input::pull_reply`). A positive count that is a whole number of records and
   no more than was asked for: run the records through [the keymap](#the-keymap), push what comes
   out into the ring, echo, and go round again. `EAGAIN`: done.

**The walk ends at `EAGAIN` or at a fault, and has no cap on its turns.** `EAGAIN` is `vinput`
recording TTY as its waiter, so it is the only answer that leaves the driver owing a notification —
the only safe place to stop. Stopping anywhere short of it would leave the keyboard dead. The walk
is bounded by typing speed all the same, since each `SENDREC` returns at once.

A fault is anything else, and each ends the walk with the driver owing nothing. So each prints one
line rather than failing in silence — `[diag tty] kbd FAIL …`, the first of a boot only — and **the
keyboard is dead from then on**; nothing re-primes it:

| Line                       | What happened                                                          |
| -------------------------- | ---------------------------------------------------------------------- |
| `kbd FAIL grant rc=<rc>`   | the grant on the staging buffer was not issued                         |
| `kbd FAIL sendrec rc=<rc>` | the `SENDREC` itself failed                                            |
| `kbd FAIL pull rc=<rc>`    | zero, or an errno other than `EAGAIN` (`EIO` is a keyboard that broke) |
| `kbd FAIL pull count=<n>`  | a count that is not whole records, or more than was asked for          |
| `kbd FAIL revoke rc=<rc>`  | the grant could not be revoked                                         |

Zero is a fault because on this band `0` is EOF, which a driver that can say `EAGAIN` never sends
for a non-zero request: read as "drained" it would wait for a notification nobody promised, read as
"ask again" it would spin. A bad count includes 4096, `NOTIFY_MESSAGE` arriving as a reply — the
symptom of [the kernel defect](../ipc/overview.md#a-notification-is-never-the-reply-to-a-sendrec)
slice 6.5 fixed. TTY sends `vinput` a `SENDREC` and is notified by it, so this is the third process
pair that relies on that kernel rule, after VFS and each of the two consoles.

After the walk, if any byte reached the ring, the reader is woken exactly as after a serial
interrupt, through the same helper: one `NOTIFY` to the recorded waiter.

The first turn of a boot that returns records prints `[diag tty] kbd ok n=<n>`, once. **`n` is that
`CDEV_READ`'s answer — the bytes of key records it moved, a multiple of 4 and never zero — not the
number of bytes typed.** The first key of a boot is often a Shift, and a pull holding only a
modifier's press types nothing; counted in typed bytes the line would read `n=0` on exactly the
boots that type a capital first. It is usually `n=4`, one record, and more when further key edges
arrived before TTY first asked — 8, and on a loaded host 12 and 16, have all been seen — so a marker
asserts the text up to `n=` and no further.

**TTY never answers `vinput`.** Its notification starts a pull; any other message from it is
dropped, ahead of the request dispatch and of [the one-shot probe](#transmit). That is deliberate,
and it is the one place in TTY where an unknown message is not replied to. `vinput` is never TTY's
client — it holds no descriptor and sends TTY no request — so a message from it outside a
`SENDREC`'s reply can only be a stray: a reply that missed its `SENDREC`, say. TTY's dispatch would
answer a stray `ENOSYS`; `vinput`'s would answer *that*; and the two would trade replies for ever
with nothing in the log. A process that both calls a peer and is notified by it is always one
misplaced arm away from that exchange — slice 6.5 saw it between VFS and TTY — and dropping takes
TTY's side out of it for this pair, at no cost, since no caller of TTY can be blocked on the dropped
message. It is a narrowing for one pair, not the general fix: every other pair of processes that
answer unknown messages is as exposed as before.

#### The keymap

`minixrs_tty::keymap` is in the library half: `Keymap::feed(code, value) -> Option<u8>` is what one
key record means — at most one byte of input, and possibly a change to which modifiers are held. It
is pure, so every rule below is pinned by a host test rather than by a boot. The `Keymap` itself,
five flags, lives in `main`'s frame and carries the modifier state from one pull to the next.

The layout is **US QWERTY, the main block only**. Each mapped key has a plain byte and a shifted
one:

| Keys        | Plain                  | Shifted             |
| ----------- | ---------------------- | ------------------- |
| letters     | `a`–`z`                | `A`–`Z`             |
| digit row   | `1234567890-=`         | `!@#$%^&*()_+`      |
| punctuation | `[]\;',./` and `` ` `` | `{}\|:"<>?` and `~` |
| Space       | `0x20`                 | `0x20`              |
| Enter       | `\n` (`0x0A`)          | `\n`                |
| Tab         | `0x09`                 | `0x09`              |
| Esc         | `0x1B`                 | `0x1B`              |
| Backspace   | `0x7F`                 | `0x7F`              |

Everything else — Alt, Meta, the function and arrow keys, the keypad, and any code `kernel-shared`'s
table does not name — yields nothing, whatever is held. A byte is produced by a **press or a
repeat** of a mapped key; a release matters only to the modifiers.

The modifiers:

- **Shift.** The left and right keys are tracked separately and Shift is on while *either* is held,
  so releasing one while the other is still down leaves Shift on.
- **Caps Lock** is a toggle that flips on each *press* of the key — not on a repeat, not on a
  release. It inverts Shift **for letters only**: with Caps Lock on, `a` types `A` and Shift+`a`
  types `a`, but `1` still types `1`.
- **Ctrl.** Left and right are tracked separately, like Shift, and Ctrl is on while either is held.

A press or a repeat of a modifier marks it held and a release marks it not held. A repeat therefore
repairs a missed press, and cannot do harm: a key that repeats is, by definition, down.

**The Ctrl rule.** With Ctrl on, a key yields a byte only if it has a control code, and then it
yields that code and nothing else:

1. **A letter** yields `letter & 0x1F` — `0x01` (Ctrl+A) to `0x1A` (Ctrl+Z) — whatever Shift and
   Caps Lock say.
2. **Space** yields `0x00`, with or without Shift.
3. **Any other key** is first resolved with Shift exactly as it would be without Ctrl (Caps Lock
   plays no part: these are not letters). If the resulting character is one of `@ [ \ ] ^ _`, the
   key yields that character `& 0x1F`. That is six physical combinations and no more:

   | Combination    | Character | Byte   |
   | -------------- | --------- | ------ |
   | Ctrl+Shift+`2` | `@`       | `0x00` |
   | Ctrl+`[`       | `[`       | `0x1B` |
   | Ctrl+`\`       | `\`       | `0x1C` |
   | Ctrl+`]`       | `]`       | `0x1D` |
   | Ctrl+Shift+`6` | `^`       | `0x1E` |
   | Ctrl+Shift+`-` | `_`       | `0x1F` |

4. **Everything else yields nothing**: Ctrl+`2` and Ctrl+`6` without Shift, Ctrl+Shift+`[` (that is
   `{`, which has no control code), Ctrl with any other digit or punctuation key, and Ctrl with
   Enter, Tab, Esc or Backspace. Ctrl never falls back to the byte the key would have typed without
   it: a chord that means nothing must not type a character.

Two things are not here. **No auto-repeat is generated**: a repeat is honoured when the device sends
one, QEMU's keyboard was never seen to send one, and no user-space driver holds an alarm to invent
them with — so a held key types once. And **no escape sequences**: the arrow keys wait for the line
discipline that would interpret them.

#### Echo

A byte that came from the keyboard, that the input ring **accepted**, and that is printable ASCII
(`0x20..=0x7E`) or `\n` is written back to the console — through `console_write`, so to the serial
line and to the screen, and in a single write per pull. Nothing else is echoed: not `\r`, not Tab,
not Esc, not Backspace's `0x7F`, no other control byte. There is no `^X` notation and no erase;
typing Backspace puts `0x7F` in the ring and shows nothing. Those belong to the line discipline. The
rule is two pure functions in `input.rs` (`echo_of`, `accept_keyboard`), called from the keyboard
arm alone.

**A byte the ring dropped is not echoed**, so the screen never shows input no reader will get. The
consequence is visible: with nobody reading, typing stops echoing once 256 bytes are unread — at
exactly `TTY_INPUT_MAX`, as measured — and starts again when a reader takes some. On a boot whose
[battery](../servers/overview.md#the-battery) does not finish — one that was not fed and typed at —
nothing reads the console once the proof child has stopped, so a window boot echoes the next 256
bytes typed and then goes quiet. On one whose battery does finish, `init` parks in a console read
that discards what arrives, and the echo carries on until there is a shell to do better.

Echo happens when the byte *arrives*, not when it is read: the typed character is on the screen
before any process has it. And because a `CDEV_WRITE` is written to the console whole before TTY
receives its next message, an echo — which happens between messages — cannot split a line another
process wrote in one write. It can land *between* two such lines, and a typed line is echoed a
character at a time as the keys arrive, so anything else written to the console while somebody types
lands in the middle of it. Nothing arranges otherwise; there is no prompt.

**Serial input is not echoed, and the PL011 receive path was not touched to add this.** That is a
decision, not an omission. The serial line is the primary console today — every boot marker is on
it, and it is the CI and debugging path — but that is temporary: once x86_64 boots, the framebuffer
and keyboard become the primary console and the serial line the secondary one. The reversal is put
off until then because it is hard to debug before both architectures boot. Until it happens, the
serial line's input is a host script's probe, and echoing it would put that probe on the console of
every fed boot for the sake of a path that is due to be demoted. So echo was built for the console
somebody types at, and nothing new was added to the serial path. Two arrangements in this chapter
are that serial-primary state showing through, and both are left for the reversal: a read answers
`EIO` by the serial line's health alone ([above](#receive-answering-cdev_read)), and the keyboard's
proof on a checked boot runs only after the serial probe has been fed.

## What the boot log proves

TTY writes its own banner as its first console output, once its mappings are in place — to the UART,
and then to the screen, of which it is the first line:

```
minix.rs console: tty online (EL0)
```

That line is the milestone, and it is identifiable for a specific reason: it carries **no kernel
trace prefix**. Every other line in the log is `[as]`, `[ipc]`, `[ksys …]`, `[diag …]`, `[pf]`,
`[devmap]` — kernel-formatted. This one was composed at EL0 and reached the wire through a
user-space store to a device register.

VFS then drives the protocol as the first client: it resolves TTY through DS (rather than
hard-coding its boot endpoint), writes a banner through a read-only direct grant and checks the
reply against the granted length, asks for `CDEV_MAX_IO + 8` bytes and requires exactly
`CDEV_MAX_IO` back, and finally issues two requests that must be *refused* — minor 7 with a
perfectly good grant (`ENXIO`, from TTY's own minor check) and a grant issued to PM instead of TTY
(`EPERM`, from the kernel's grantee check, the property that makes a grant id safe to pass around at
all).

Two of VFS's lines in that exchange prove something about the kernel rather than about TTY:

```text
[diag vfs] cdev.short ok n=256
[diag vfs] cons.notify ok
```

The banner write is the first request TTY ever receives, so it is the one TTY's
[one-shot probe](#transmit) answers with a `NOTIFY` *before* the reply. The short write is VFS's
second request, and it is therefore sent with a notification from TTY already latched at VFS.
`cdev.short ok n=256` says the `SENDREC` came back with TTY's reply — 256, the clamp. Without the
kernel's guard the notification comes back instead and the line reads `cdev.short FAIL rc=4096`,
`0x1000` being `NOTIFY_MESSAGE`. `cons.notify ok` is the other half: once VFS's start-up is over and
it is in its ordinary receive loop, the notification arrives there, where it belongs, and VFS prints
the line for the first one of a boot. Nothing is parked yet, so the retry it triggers finds nothing
to do. Both lines print on every boot.

One honest caveat: under QEMU's TCG the Device *attribute* is not observably load-bearing. QEMU's
PL011 works through a Normal write-back mapping — which is why the kernel's own HHDM alias has
always been one — so substituting the Normal attribute index changes no marker in the boot log. The
attribute is proved by construction and assertion, not empirically. The same is true of the
`FR.TXFF` poll (TCG's FIFO never fills) and of the LF→CRLF translation (the log checker matches
literal substrings and cannot express a carriage return).

Receive is proved end to end, by a byte that really travels the wire. QEMU's serial port is its
standard input, so the two full boots CI checks are *fed*: a small script
([`tools/feed-console.sh`](../build.md#feeding-the-console)) watches the boot's own log and, at the
right moment, writes `minix.rs stdin` and a newline to QEMU — in two pieces, a few seconds apart,
for a reason that comes at the end. (Since slice 6.6 the script feeds
[the second console](#the-proof-on-a-fed-boot) first and the serial one after; what follows is the
serial half.) Four lines tell the story in order:

```text
[diag tty] rx on
[diag vfs] cons.park
[diag vfs] cons.beside ok
minix.rs battery: stdin ok n=15
```

`rx on` is TTY's, printed when the receive masks are set; it needs no input and every boot prints
it. `cons.park` is VFS saying it has parked its first console read — a child of the battery blocked
in `read(0)`. `cons.beside ok` is VFS saying it has just completed a file read for somebody else
*while that read was parked*, which is the line that shows a process waiting on the console costs
the rest of the system nothing. Only then — and once the second console's `hvc0 ok` is in the log as
well — does the script write, and `stdin ok n=15` is the child reporting that the fifteen bytes it
read are the fifteen that were sent, unrewritten — and unechoed, as serial input is. Nothing but
TTY's `NOTIFY` can complete that read, so the last line appearing at all is the proof that the
interrupt, the ring, the notification and VFS's retry each did their part. A boot nobody feeds
prints the first three and never the fourth.

The two pieces are what make that last line prove the *loop* and not just its first turn. Bytes
written together reach TTY as one interrupt, so a probe written in one go would be delivered whole
by a driver that serviced exactly one interrupt and never re-armed its line — and when the feeder
did write it in one go, deleting the `IRQ_ENABLE` after the drain changed nothing in the log. Split
in two, the second piece needs a second interrupt, which only a re-armed line can raise. The child
reads the first piece, asks again, and reports only when it holds all fifteen bytes.

The keyboard is proved the same way, by keys that really are pressed — and by a different script.
The same child, having printed `stdin ok`, reads fd 0 a second time; nothing is in the ring, so the
read parks as the first did. [`tools/screendump.sh`](../build.md#the-screen-check), which runs
beside the two full boots to check the screen, then types `Minix.rs kbd!` and return at the virtio
keyboard over QMP, a key every half second. (It is the dumper and not the feeder because QMP serves
one client at a time, so the typing and the looking have to be one sequence.) Three lines follow
`stdin ok`, in this order:

```text
[diag vinput] key ok code=42
[diag tty] kbd ok n=4
minix.rs battery: kbd ok n=14
```

`key ok` is the driver's: the first `EV_KEY` event of the boot that decodes to a record, with its
evdev code. 42 is the left Shift — the probe begins with a capital, and `send-key` presses the
modifier before the letter. `kbd ok` is TTY's first pull that returned records, and what makes the
proof causal: the bytes came through the driver and the pull, not down the serial line. Its `n=` is
[the pull's byte count](#the-pull), anything from 4 to 16 in the boots measured, so the marker file
holds the line only as far as `n=`. And `kbd ok n=14` is the child reporting that the fourteen bytes
it read are the fourteen keys typed — through the driver, the pull, the keymap (Shift for `M` and
`!`, Enter to `\n`), the ring, TTY's `NOTIFY` and VFS's retry of the parked read, a byte or two per
read since each key is its own interrupt. The first missing line of the three names the cause: no
`key ok` is a key that never reached the driver; `key ok` without TTY's line is a `NOTIFY` that
never went out or was dropped; both without the child's is a pull that stopped short of `EAGAIN`, a
waiter not woken, or a lost key. A **lost** key prints no failure at all — the child comes up one
byte short and stays parked — while the right count of the wrong bytes, which is what a keymap that
ignored Shift would give, is `minix.rs battery: kbd FAIL`, a forbidden line.

These three depend on the dumper, and so does a fourth, `minix.rs init: battery ok`: the battery
exits only when this child has, so `init`'s verdict on it waits for the keys too. Four earlier ones
— `cons.other ok`, `hvc0 ok`, `stdin ok` and the battery's `kbd wait` — depend on the feeder. A fed
boot run without `screendump.sh` beside it prints those and loses exactly the dumper's four; a boot
nobody feeds loses all eight, since the script types nothing until it has seen `stdin ok` and `kbd
wait`.

None of the three says anything was **echoed**. The echo reaches the serial line a character at a
time, a scheduling round apart, and a kernel trace line can land between any two characters, so no
line of the log is sure to hold the typed text and no marker can ask for it. The screen is the only
place the row is sure to exist whole, and that half of the proof is taken from the screen (below).

What the log does *not* prove is worth stating, because the code looks more tested than it is.
Nothing shows that acknowledging before draining is the right order — under QEMU the reverse order
behaves identically, so that rests on the argument
[above](#the-interrupt-line-a-proof-then-receive). And nothing exercises the step that keeps a
failed copy from consuming bytes **in TTY**: `peek` and `consume` are each tested, but no boot
refuses a console copy with bytes waiting, so their order in TTY's read handler is checked by
reading it. (`virtio-console` has the same step and does prove it, with a read into an unmapped
buffer.) On the keyboard's side, nothing makes a pull fault, so every `kbd FAIL` spelling and the
rule that a fault ends the keyboard for the boot are held by host tests on `pull_reply` and by
reading; a record ring that overflows in `vinput` prints nothing anywhere; and TTY's drop of a
non-notification from `vinput` has no boot that could show it, because no such message is ever sent.

Since slice 6.7 three more lines, required of every full boot, say that the console has a screen:

```text
[fb] gpu w=800 h=600 pitch=3200 r=16 g=8 b=0 pages=469 pa=0x...
[devmap] tty fb va=0x100000000 pages=469 pa=0x...
[diag tty] fb ok w=800 h=600 cols=100 rows=37
```

The first is the kernel allocating [the GPU surface](#the-surface-is-the-kernels) (since slice 6.10;
until then it was `[fb] ok … usable=0`, the kernel accepting
[the bootloader's framebuffer](../boot/overview.md#the-boot-framebuffer), which is still what a
hand-run `MINIXRS_FB=ramfb` boot prints), the second the loader mapping it into TTY, the third
[TTY's own verdict](#asking-for-it). The two kernel lines end in the one field that follows the
firmware's memory map, `pa=`, so that everything before it can be asserted; TTY's line has no such
field and is asserted whole. The numbers are the GPU surface's fixed mode, `GPU_SURFACE_WIDTH` and
`GPU_SURFACE_HEIGHT` in `kernel-shared::framebuffer`, which were chosen to be the mode `ramfb` was
measured at, so the second and third lines read the same on either display. `[fb] none` — no display
at all — is forbidden.

Those lines are serial evidence, and the most they can say is that TTY believed it had a screen and
that its stores did not fault. **That the right pixels arrived is not something a driver can print
about itself.** It is proved from the host: [the screen check](../build.md#the-screen-check) takes
dumps of the running guest's display, decodes every character cell with the renderer's own
`decode_cell`, and requires the screen, read top to bottom, to be one unbroken stretch of the
console's text in the boot's serial log — which the UART sink wrote, not the renderer. A boot passes
on two verdicts, each from such a dump.

`scrolled=yes` is a dump of a screen that has scrolled, the only kind that exercises the scroll
path.

`typed=yes` (slice 6.8) is the echo. Straight after the child's `kbd ok` the script takes a dump in
which one row must be `Minix.rs kbd!` **exactly** — from column 0, character for character, read
from the pixels alone, never from the log. That row is on the screen only because TTY echoed what
was typed, so it is the one proof that echo happened, and the one row of any screen whose letters
are checked against something other than the log. Three things about how it is obtained belong to
the drivers in this chapter; the rest is in [the build chapter](../build.md#the-screen-check):

- **When it types.** Not at `stdin ok` alone, which arrives on the feeder's wall clock while the
  battery's proofs run on the guest's: lines still being printed would land in the middle of the
  row. The script waits for that line *and* the battery's `kbd wait`, printed when the rotation is
  over and this child is the only child the battery has left. From the later of the two, the battery
  and `init` are blocked in `wait()` and the child in `read(0)`, so nothing can write to the console
  until the whole line has been typed — a silence that holds by construction, not for a measured
  number of seconds.
- **How fast.** Each key is held 100 ms and the next pressed 400 ms after its release. The bound is
  a lower one and it is [`virtio-input`'s](#from-an-event-to-a-record): eight event buffers,
  serviced once per 50 ms round, and a device that drops what finds no buffer. A key every 49 ms
  lost nothing on the machine measured, every 38 ms lost keys, and a QEMU starved of host CPU loses
  them at slower paces still. (Those figures are from a boot with the demo stubs on; the pace was
  kept when the stubs went off by default.) A lost key shows as a missing `kbd ok`, never as a
  `FAIL`. Slower costs only time: TTY's echo is all a slow typist adds to the console's bytes in the
  serial log, and the row is placed there like any other.
- **Which boot.** Any fed one. Until pre-Phase-7 chunk 6 it had to be a boot with the demo stubs on,
  because the script typed in a quiet stretch that only the stubs' load made long enough, and
  without them an endless fork rotation kept the console busy. The gate above needs neither.

## The BDEV protocol and the `memory` ramdisk

Block drivers answer requests in the `BDEV_RQ_BASE = 0xA00` band — between VFS (`0x800`) and CDEV
(`0xB00`), with FS (`0x900`) between VFS and BDEV. Two requests are defined:

| Field    | Payload offset | Meaning                                               |
| -------- | -------------- | ----------------------------------------------------- |
| minor    | `0..4` (i32)   | which device; `BDEV_MINOR_ROOT = 0` is the root image |
| grant id | `4..8` (i32)   | names the client's buffer                             |
| length   | `8..12` (i32)  | bytes requested; at most `BDEV_MAX_IO` = one block    |
| block    | `16..24` (u64) | which block of the device                             |

`BDEV_READ` fills the client's buffer (so the grant needs `CPF_WRITE`, and the driver pushes with
`SAFECOPY_TO`). `BDEV_WRITE`, real since slice 5.10a, is the same request read backwards: it pulls
the client's bytes into the device with `SAFECOPY_FROM`, so the grant has to carry `CPF_READ`
instead. One parse and one validation serve both — the payload is identical, and only the dispatch
arm knows which way the bytes go. The driver never checks the access bit itself, and must not: the
kernel's `verify_grant` does, and a driver that re-derived the grant rules would be a second place
for them to drift.

Two drivers serve the band: `memory`, described in the rest of this section, and
[`virtio-blk`](#virtio-blk). On both, minor 0 is "the root filesystem this driver serves" —
`BDEV_MINOR_ROOT`, an alias of the older `BDEV_MINOR_RAMDISK` with the same value — so a client
names the root the same way whichever driver backs it. Which *other* minors exist is each driver's
own: `memory` has none and answers `ENXIO` for any other, while `virtio-blk` serves the whole disk
as minor 1 (`BDEV_MINOR_WHOLE_DISK`) and each GPT partition after it ([Minors](#minors)), and
answers `ENXIO` for a minor with nothing behind it.

**The parse and the validation are shared, not copied.** `server-rt::bdev`'s `parse_read` serves
both drivers, and so do the checks, which run in a fixed order — minor, negative length, over-long
length, invalid grant id, zero length (answered `0`), then the block range — so both drivers refuse
the same request with the same errno, which is what lets MFS's denial battery read identically on
either. Since slice 6.4 they are two functions, because the first check is the one thing that
differs by driver. `validate_range(req, blocks)` is everything after the minor check, against a
block count, and never reads the minor. `validate_read(req, blocks)` is the minor check for a driver
whose only minor is the root, followed by `validate_range`; `memory` calls it with the image's block
count, as it always has. `virtio-blk` resolves the minor to a partition's extent itself and then
calls `validate_range` with that extent's block count. On the CDEV band every driver shares the
parse through `server-rt::cdev`; TTY, `virtio-console` and `virtio-input` also share a validator, in
`driver-rt`, and the memory driver keeps its own.

Most of that table repeats CDEV's rules — no granter field, and the reply `m_type` *is* the byte
count. Four things are deliberately different:

**An over-long request is `EINVAL`, not a short read.** A short *write* is a POSIX contract every
client already loops over. A short *block read* is useless: a filesystem cannot interpret half a
block, so clamping would push a retry loop into every caller for nothing.

**An out-of-range block is `EINVAL`, not `EIO`.** A block device's size is known to its client — MFS
reads it from the superblock's `s_zones` — so asking past the end is a caller bug. `EIO` means the
request was well-formed and the *device* failed. `virtio-blk` answers it for a failed transfer, a
failed flush after a write, or a broken device; `memory` has no device to fail and never does.

**A short write replaces the start of the block and leaves the rest alone.** A `BDEV_WRITE` of fewer
than 4096 bytes stores its bytes at the beginning of the block and must not disturb the remainder.
On `memory` that is simply a shorter copy into the ramdisk; on a sector device it is a
read-modify-write. MFS never issues one — it always stores a whole block — so its boot prologue
carries a probe that does, [`bdev.partial`](#what-the-boot-log-proves-1).

**`BDEV_WRITE` was numbered three slices before it worked.** From 5.7 to 5.10a the arm answered
`EROFS` rather than `ENOSYS`, because `ENOSYS` is already the unknown-`m_type` answer and reusing it
would have made "this driver has never heard of writes" and "this driver knows about writes and
refuses them" indistinguishable to a client. Keeping the arm dispatched also kept it probed — and
the prediction held exactly: making the ramdisk writable changed one line inside it, the direction
handed to `sys_safecopy`.

### Where the blocks come from

`kernel/build.rs` builds a MinixFS v3 image at compile time (`tools/mkfs-mfs`, called as a
build-dependency library) and packs it into the MXBI archive as a **non-ELF blob** named `rootfs`.
It writes the same bytes, from the same call, to `rootfs.img` beside the kernel ELF, which is the
file `tools/mkimage` copies into
[the boot disk's root partition](../boot/overview.md#the-disk-image) — so the two drivers serve one
image and cannot differ in content.

At boot the kernel copies the blob, page by page, into freshly allocated frames and maps them into
the `memory` driver's address space — in the same `load_boot_server` arm the UART page uses, and for
the same reason: the driver has no way to ask.

The window is declared beside the device window, and is **ordinary RAM**:

```rust
pub const RAMDISK_WINDOW_BASE: u64 = 0x8000_0000;   // 2 GiB — one whole L1 slot
pub const RAMDISK_WINDOW_SIZE: u64 = 0x0040_0000;   // 4 MiB
pub const RAMDISK_VA: u64 = RAMDISK_WINDOW_BASE;    // page 0 of the window
```

Two choices there are worth stating. It sits **above** the device window on purpose:
`region::REGION_LIMIT` is the base of the *lowest* kernel-owned window, so placing every new window
above that low-water mark means VM needs no edit at all when one is added — and
`assert!(USER_DEVICE_WINDOW_BASE + USER_DEVICE_WINDOW_SIZE <= RAMDISK_WINDOW_BASE)` is what keeps
that true. And the pages are mapped `Prot::RW_DATA`, not device: none of the `prot.device` machinery
above applies, and these frames take the ordinary `free_frame` path in every leaf sweep. (RW rather
than RO so slice 5.10's write path is a change in the driver rather than in the kernel.)

The 4 MiB size comes from the *format*, not from today's image: seven direct zones plus one
single-indirect block address `7 + 1024` zones at 4 KiB, which is 4.03 MiB. An image that fits the
window is therefore an image `fs/mfs`'s reader can address without a double-indirect arm.

The driver learns where it is through a new `SYS_GETINFO` selector, `GET_RAMDISK`, which returns
`(va, len)` and is **gated on the caller being `MEM_PROC_NR`**: the ramdisk is mapped into exactly
one address space, so the VA is meaningless — and actively misleading — anywhere else.

### The driver has no `unsafe` block

`drivers/memory/` never dereferences its mapping. Client transfers go through `SYS_SAFECOPY`, and
even the boot self-check reads the image through `SYS_COPY(SELF → SELF)` rather than a raw load. So
a page the kernel failed to map surfaces as an `EFAULT` *return value* from a kernel call — a better
diagnostic than TTY's equivalent, which is an EL0 data abort — and there is no MMIO sibling module
to exclude from coverage.

The self-check is deliberately **device-level, not format-level**: it reads a 32-byte image header
that `mkfs-mfs` writes into block 0's boot block (bytes `0..1024`, which MinixFS never reads), never
a superblock. A block driver that decoded a superblock would depend on the filesystem format, and
`virtio-blk` would then have needed the same dependency to serve the same image; instead it applies
these same checks to the root partition it reads off the disk. What licenses that shortcut is a host
test in `tools/mkfs-mfs` asserting the header's three fields equal the real superblock's.

It also reads a **tail label** from the image's reserved last block, whose text differs from the
header's. That is not decoration: a kernel copy loop that failed to advance would map 256 pages of
block 0 and pass every header check. The tail is the only thing in the boot that proves the copy
reached the end of the blob — confirmed by mutation, where sourcing every page from block 0 moved
exactly one marker, `ramdisk FAIL tail label`.

### The character minors

Since slice 5.11 the same driver serves `/dev/null` (CDEV minor 3) and `/dev/zero` (minor 5), as
MINIX 3's memory driver does beside its ramdisks. Minors are a per-driver namespace, and on a driver
serving two bands, the band tells them apart — so `cdev::classify` refuses minor 0 here, which is
TTY's console, and the BDEV ramdisk's minor 0 never meets these two.

Both minors discard a `CDEV_WRITE` and answer the **whole** count with no copy at all; `/dev/null`
answers a `CDEV_READ` with `0`, and `/dev/zero` fills the whole request from a 256-byte static,
walking the grant in `CDEV_MAX_IO` steps. Nothing is clamped: `CDEV_MAX_IO` protects TTY's stack
staging buffer, and there is no staging here. Two consequences worth knowing. A `/dev/null` write
with an unmapped buffer *succeeds*, as it does on Linux, because nothing reads the buffer — so no
bad-buffer probe may ever be aimed at it. And the driver still has no `unsafe` block: the only copy
is a kernel call.

VFS probes the validator from its prologue (`[diag vfs] mem.deny ok n=5`), because VFS's own device
table maps only minors that exist and could never send a bad one. One of those five is the first
such refusal on the CDEV band: a `CDEV_READ` through a read-only grant, refused by the kernel's
`verify_grant` and relayed as `EPERM`. MFS's `bdev.deny` battery already exercises the same
`CPF_WRITE` check against a `BDEV_READ` (its `read-only` probe), so this is a CDEV-band first, not a
kernel-wide one.

### What the boot log proves

```
[ramdisk] mem va=0x80000000 len=1048576 pages=256
[diag memory] ramdisk ok blocks=256 tail=1
[diag mfs] bdev.root vblk rc=-6 fallback=memory
[diag mfs] bdev.ds ok name=memory ep=3
[diag mfs] bdev.tail ok match=1
[diag mfs] bdev.partial ok n=16
[diag mfs] bdev.minor absent minor=1 rc=-6
[diag mfs] bdev.deny ok n=10
```

Those are the lines of a `MINIXRS_ROOT=ramdisk` boot, where the boot disk carries no root partition
and MFS fell back. On the default boot, whose disk does carry one, the first two still print,
because the ramdisk is built and checked on every boot; the `bdev.root` line is absent; the
`bdev.ds` line reads `name=vblk ep=11`, naming the driver MFS
[selected](../servers/overview.md#choosing-the-root-device); and the `bdev.minor` line reads `ok
minor=1 mbr=1`. Every other `[diag mfs]` line is the same on both. (With no virtio-mmio disk at all
— the hand-run `nodisk` boot — the listing is the ramdisk boot's without its `bdev.root` line.)

`blocks=256` cross-checks the header's own block count against the length `GET_RAMDISK` reported —
two independently derived numbers, binding the build-time image geometry to the kernel's runtime
copy.

MFS, not VFS, is this driver's BDEV client — since slice 5.8, when the filesystem server took over
the band. Its own `mount ok root=1 bs=4096 blocks=256` marker, the superblock decoded out of the
block it asked for, is what retired the earlier `bdev.read`/`bdev.head` pair: a driver that replied
`OK` to the wrong page, or returned the header for both, fails to decode there instead of printing a
marker of its own. `bdev.tail` is the one thing `mount` cannot subsume — it reads the image's
reserved *last* block, whose label differs from the header's, and so proves that a request's `block`
field reaches the right block of the device. It is not the proof that the kernel's copy loop reached
the end of the blob: that is the driver's own `tail=1` (above), and on a disk boot `bdev.tail` never
touches the ramdisk at all. `bdev.partial` is the short-write contract: MFS reads block 0, which
leaves a superblock in whatever buffer the driver staged it through, then writes the tail block's
own first 16 bytes back to it as a partial `BDEV_WRITE`, reads the tail again, and requires the
label intact and every byte past the header still zero. A sector driver that skipped the read half
of its read-modify-write would have stored block 0's bytes there (`bdev.partial FAIL clobbered`);
the first read is what makes that visible, and the probe checks that block 0 really is non-zero past
its header rather than assuming it. `bdev.minor` is the one request in the system for a minor other
than the root: a whole-block read of block 0 of minor 1, the whole disk. `virtio-blk` answers it
with the disk's first block, and MFS prints `ok minor=1 mbr=1` only if that block starts with a
**protective** MBR — the `55 AA` signature at offset 510, a first partition record of type `0xEE` at
offset 450, and no image label at offset 0. The three checks tell the whole disk from the two
extents a wrong minor table could have served instead: the root partition's block 0 has neither the
signature nor the record, and the ESP's has the signature — a FAT boot sector ends in the same two
bytes — but no `0xEE` record (`bdev.minor FAIL mbr`). `memory` has no such minor and answers
`ENXIO`, which is the healthy `absent minor=1 rc=-6` of the ramdisk boot; any other reply is
`bdev.minor FAIL read rc=<rc>`. The verdict is `minor::classify` in MFS's library, host-tested. The
ten refusals in `bdev.deny` include the one grant check slice 5.3 could not reach — a
`CPF_READ`-only grant used as a copy *destination* — plus, since slice 5.10a, two `BDEV_WRITE`
probes aimed at the write path this driver now really implements, refused by the kernel's
grant-direction check and by the driver's own minor check rather than by a since-retired `EROFS`
stub. The two probes of the minor check, one read and one write, name `BDEV_MINOR_NONE` — a minor no
block driver serves, whatever is on its disk — and not a small literal, which `virtio-blk`'s
partition minors could grow to reach.

Every one of those markers is identical with and without the `boot-stubs` feature **and** with and
without the musl sysroot, and all but the three backend-specific lines — `bdev.root`, the `name=` of
`bdev.ds`, and the `bdev.minor` verdict — are identical on both root backends. That is what the
fixed 1 MiB image size buys: in the sysroot-absent build the archive packs a 15 KB `worker` ELF
under the name `hello`, so a content-sized image would make every size-derived marker
config-dependent — passing in one configuration and proving nothing in the other.

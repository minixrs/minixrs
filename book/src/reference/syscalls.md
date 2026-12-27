# System Calls & ABI

This is a reference chapter. It documents two things and keeps them distinct:

1. **What dispatches today** — the kernel calls the microkernel actually handles, and the server
   request ranges minix.rs uses on the wire.
2. **The MINIX ABI minix.rs targets** — the POSIX call catalog (PM and VFS) of MINIX 3, of which the
   servers and the musl fork serve a part so far. These numbers are the MINIX 3 reference ABI; they
   are *not* the request numbers minix.rs sends.

## The two call paths

MINIX has two kinds of "system call," and minix.rs keeps both.

**POSIX calls (user → server).** A user program's `open` / `read` / `fork` becomes an IPC message to
the responsible server, sent with `SENDREC`:

```text
user program → SENDREC(server_endpoint, &msg) → kernel IPC → server → reply
```

The kernel routes the message but does not interpret the call. Rust programs drive this path
directly through the `minixrs-ipc` crate (`init`, `battery` and `worker`, using the live PM request
numbers below). C programs reach it through the musl fork, which constructs the message for a
`read(fd, buf, n)` — for the file calls, the memory calls and the process calls (`fork`, `execve`,
`waitpid`, `kill`, `getpid`, `exit`); see [The C toolchain and the musl port](../libc/overview.md)
for the list and for what is still `ENOSYS`.

**Kernel calls (server → kernel).** A privileged server asks the kernel for a low-level operation by
sending a `SENDREC` to the `SYSTEM` task (`m_type` = the call number). Each call is gated by the
caller's `k_call_mask`; a process without the bit gets an error.

## Kernel calls (`SYS_*`) — live today

Kernel-call numbers are contiguous from `KERNEL_CALL = 0x600` (`kernel-shared/src/callnr.rs`). Phase
4 defined 18, and Phases 5 and 6 gave real handlers to every one of them but `SYS_TIMES`, which is
still a placeholder stub; slice 6.10 added the nineteenth, `SYS_DEVIO` (`NR_KERN_CALLS` = 19). The
dispatch table is `kernel/src/system/mod.rs`.

|  Number | Call           | Status | Purpose                                                                                                                                  |
| ------: | -------------- | ------ | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `0x600` | `SYS_GETINFO`  | live   | Kernel introspection (see selectors below).                                                                                              |
| `0x601` | `SYS_PRIVCTL`  | live   | Give a frozen target the user privilege and release it (`PRIVCTL_SET_USER`): a forked child, or a process `SYS_EXEC` has just left held. |
| `0x602` | `SYS_FORK`     | live   | Clone a process slot as a frozen child.                                                                                                  |
| `0x603` | `SYS_EXEC`     | live   | Replace a target's image, from the boot archive or a grant, and leave it held (see below).                                               |
| `0x604` | `SYS_EXIT`     | live   | Full process teardown (address space, endpoint, slot).                                                                                   |
| `0x605` | `SYS_COPY`     | live   | Inter-space copy between two named address spaces.                                                                                       |
| `0x606` | `SYS_SAFECOPY` | live   | Grant-validated copy to or from another process's granted memory.                                                                        |
| `0x607` | `SYS_IRQCTL`   | live   | Claim/release/mask/unmask a driver's interrupt line (see subcodes).                                                                      |
| `0x608` | `SYS_VMCTL`    | live   | VM's paging-mechanism call (see subcalls below).                                                                                         |
| `0x609` | `SYS_SCHEDULE` | live   | Set a process's priority and quantum.                                                                                                    |
| `0x60A` | `SYS_SETALARM` | live   | Arm/cancel a per-process one-shot alarm.                                                                                                 |
| `0x60B` | `SYS_TIMES`    | stub   | Process accounting times — placeholder.                                                                                                  |
| `0x60C` | `SYS_DIAGCTL`  | live   | Print inline text to the console (see subcodes below).                                                                                   |
| `0x60D` | `SYS_SETGRANT` | live   | Register the caller's grant table.                                                                                                       |
| `0x60E` | `SYS_SCHEDCTL` | live   | Claim/release a process for a user-space scheduler.                                                                                      |
| `0x60F` | `SYS_KILL`     | live   | Raise a signal on a target (queues toward PM).                                                                                           |
| `0x610` | `SYS_GETKSIG`  | live   | PM: fetch the next process with pending signals.                                                                                         |
| `0x611` | `SYS_ENDKSIG`  | live   | PM: acknowledge signal processing for a target.                                                                                          |
| `0x612` | `SYS_DEVIO`    | live   | A virtio driver's register access inside its own slot (see below).                                                                       |

### `SYS_GETINFO` selectors

The selector is the first four bytes of the payload. Any other value is `EINVAL`.

| Selector          | Value | Caller         | Reply payload                                                                                            |
| ----------------- | ----: | -------------- | -------------------------------------------------------------------------------------------------------- |
| `GET_WHOAMI`      |    12 | any            | `0..4` endpoint, `4..8` priv flags, `8..12` init flags, `12..28` name                                    |
| *(retired)*       |    64 | —              | none: answered `EINVAL`, like any unknown selector                                                       |
| `GET_VIRTIO_MMIO` |    65 | virtio drivers | `0..8` register base VA (u64), `8..12` INTID (u32), `12..16` transport slot (u32), `16..20` access (u32) |
| `GET_DMA`         |    66 | virtio drivers | `0..8` run VA (u64), `8..16` run PA (u64), `16..24` run length in bytes (u64)                            |
| `GET_FRAMEBUFFER` |    67 | TTY            | the framebuffer's mapping, geometry, pixel format and source — table below                               |
| `GET_SCANOUT`     |    68 | `vgpu`         | the GPU surface's physical address, geometry and pixel format — table below                              |

A selector gated to a caller answers `EPERM` to anyone else, because the addresses mean nothing in
another address space. `GET_VIRTIO_MMIO`, `GET_DMA`, `GET_FRAMEBUFFER` and `GET_SCANOUT` answer
`ENOENT` to a permitted caller that has nothing to report (no assigned device; no framebuffer; no
GPU surface). "Virtio drivers" means the five proc numbers 11–15. None of those four selectors is
emitted into the generated C headers: a selector that only a Rust driver can call would freeze a
value under the ABI freeze for no reader.

**Selector 64 is retired, not free.** It was `GET_RAMDISK` — where the kernel had mapped the boot
ramdisk into the `memory` driver, and how long it was — from slice 5.7 until pre-Phase-7 chunk 9
retired the ramdisk root. The kernel has no arm for it and answers `EINVAL`. `kernel-shared` keeps
the number as a private constant, asserted unequal to every live selector, so that a new selector
cannot take it and answer a binary built against the old ABI with a reply of another shape. Nothing
in the tree sends it, and no boot probes the answer.

`GET_VIRTIO_MMIO`'s `access` (slice 6.10) says how the driver reaches its registers: 0 for a page
mapped at the reported VA, 1 for
[`SYS_DEVIO`](../drivers/overview.md#sys_devio-a-shared-page-is-mapped-to-nobody), in which case
nothing is mapped and the VA is 0.

`GET_FRAMEBUFFER` (slice 6.7) is how the TTY driver learns about
[the screen the kernel mapped into it](../drivers/overview.md#the-screen). Its reply, with
`m_type == OK`, is 25 bytes with no padding:

| Offset   | Type | Meaning                                                       |
| -------- | ---- | ------------------------------------------------------------- |
| `0..8`   | u64  | the mapping's VA — always `uspace::FB_VA`                     |
| `8..12`  | u32  | width in pixels                                               |
| `12..16` | u32  | height in pixels                                              |
| `16..20` | u32  | pitch: bytes from one row's first pixel to the next row's     |
| `20..21` | u8   | the red channel's bit offset within a pixel                   |
| `21..22` | u8   | the green channel's bit offset                                |
| `22..23` | u8   | the blue channel's bit offset                                 |
| `23..24` | u8   | bits per pixel — always 32, the one format the kernel accepts |
| `24..25` | u8   | source — 0 the firmware's framebuffer, 1 the GPU surface      |

It has two gates. A caller that is not `TTY_PROC_NR` gets `EPERM`: the framebuffer is mapped into
exactly one address space, by the boot loader's TTY arm, and the gate and that arm must name the
same process. And TTY itself gets `ENOENT` when the kernel
[accepted no framebuffer and allocated no GPU surface](../boot/overview.md#the-boot-framebuffer),
which is how it learns it is serial-only and is not an error. The `source` byte (slice 6.10) is what
tells TTY to notify the GPU driver after it draws; TTY refuses a value it does not know (`fb FAIL
source`). No mask sizes are on the wire, because only 8-bit channels are accepted; and the values
come from the record the mapping was made from, so the geometry reported never describes more than
was mapped. The offsets are the `GETINFO_FB_*_OFF` constants in `callnr.rs`.

`GET_SCANOUT` (slice 6.10) tells the GPU driver where the GPU surface is, so it can name it to its
device. The reply is `GET_FRAMEBUFFER`'s geometry with the physical address in place of TTY's VA, 24
bytes: `0..8` the surface's physical address (page-aligned, contiguous), `8..12` width, `12..16`
height, `16..20` pitch, `20..23` the red, green and blue shifts, `23..24` bits per pixel. A caller
that is not `vgpu` gets `EPERM` — a physical address is the GPU driver's business alone — and `vgpu`
gets `ENOENT` when there is no surface: a firmware framebuffer was accepted and won, or no GPU was
assigned. The offsets are the `GETINFO_SCANOUT_*_OFF` constants.

### `SYS_DEVIO`

`SYS_DEVIO` (`0x612`, slice 6.10) is MINIX 3's port-I/O call aimed at a virtio-mmio slot: one
register read or write inside the caller's own 0x200-byte transport slot, for a driver whose device
shares its register page and so has no mapping. The request is `0..4` op (`DEVIO_READ` 0,
`DEVIO_WRITE` 1), `4..8` width in bytes (1 or 4), `8..12` offset in the slot, `12..16` value to
write; the reply carries the value read at `0..4`. A caller without a devio assignment hears
`EPERM`; a width-4 access must be aligned and below `0x200`, a width-1 access lies in `0x100..0x200`
(configuration space), and anything else is `EINVAL`. Only the virtio driver slots have the call in
their mask. The kernel issues `dsb st` before every write. The full rules and why are in
[the drivers chapter](../drivers/overview.md#sys_devio-a-shared-page-is-mapped-to-nobody). The call
number is emitted into the generated C headers like every `SYS_*`; the payload constants are not.

### The `SYS_EXEC` initial stack

`SYS_EXEC` does not merely set `sp` to the top of the new image's stack — it builds the **SysV/Linux
initial process stack** there first and points `SP_EL0` at it. That is what lets a C runtime start
unpatched: musl's `crt1` → `__libc_start_main` → `__init_libc` reads `argc`/`argv`/`envp` and the
auxiliary vector straight off the stack, takes `libc.page_size` from `AT_PAGESZ`, and lets
`__init_tls` walk the program headers from `AT_PHDR`. Keeping the musl fork's diff confined to
`arch/aarch64/syscall_arch.h` + `src/minix/` depends on the kernel supplying this frame rather than
crt being taught a new shape.

The layout, upward from `sp` (16-byte aligned, as the AAPCS64 requires at entry — `SCTLR_EL1.SA0`
turns a violation into an EL0 alignment abort):

| Offset | Contents                                                       |
| -----: | -------------------------------------------------------------- |
|   `+0` | `argc` (`u64`)                                                 |
|   `+8` | `argv[0]` … `argv[argc-1]` — VAs pointing at the strings below |
|      … | `argv` NULL terminator                                         |
|      … | `envp[0]` … `envp[envc-1]`                                     |
|      … | `envp` NULL terminator                                         |
|      … | auxiliary vector: `(a_type, a_val)` pairs, 16 bytes each       |
|      … | `(AT_NULL, 0)` — auxv terminator                               |
|      … | the strings: `argc` arguments, then `envc` environment strings |
|      … | zero padding up to `uspace::USER_STACK_TOP`                    |

**Where the strings come from.** The process that calls `exec` lays out an **argument block** in its
own memory: `argc` NUL-terminated argument strings followed by `envc` NUL-terminated environment
strings, back to back, with no pointers in it. It names the block to PM by address, length and the
two counts ([`PM_EXEC`](#the-pm-band)); PM forwards those four fields unread; and the kernel copies
the block out of the caller's *old* address space — which is still whole, since nothing has been
swapped yet — straight to its place in the frame, checks it there, and writes the pointer vectors
beneath it. A flat block needs only one check: it must end on a NUL and hold exactly `argc + envc`
of them. The bytes never pass through PM, the shape the image itself has had since slice 5.9.
(Arguments arrived in pre-Phase-7 chunk 8.)

**An exec with no block** — a zero length, which is every exec before chunk 8 and still every exec
`init` and the battery's rotation make — gets the frame it always got: `argc == 1`, `argv[0]` the
exec name (a path's *basename*), and an empty environment. It is the same layout with one string,
and it is byte for byte what the kernel built before blocks existed; a host test holds the recorded
bytes. With a block, `argv[0]` is whatever the caller's first string says, as POSIX has it, and the
process is still *named* for the basename.

**One page bounds the whole frame** — `argc`, both vectors, the auxv, the strings and the padding:
`INITIAL_STACK_MAX`, 4096 bytes. A frame that would be longer is refused, not truncated. Every
refusal happens before the point of no return, so the caller carries on, on its old image:

| Errno    | When                                                                                          |
| -------- | --------------------------------------------------------------------------------------------- |
| `EINVAL` | `argc` below 1, a negative `envc`, a NUL count that is not `argc + envc`, a last byte not NUL |
| `E2BIG`  | a block longer than `PM_EXEC_ARGS_MAX` (4096, refused unread), or a frame longer than a page  |
| `EFAULT` | a block that is not mapped in the caller                                                      |

The kernel's copy **does not demand-fault**: a block in a page VM has not backed yet is `EFAULT`
like one that is not mapped at all. That is why the C library builds its block
[on the stack](../libc/overview.md#processes), which is mapped eagerly.

The auxiliary vector is emitted in a fixed order rather than Linux's incidental one, so traces and
tests are deterministic:

| Entry           | Value                                  | Emitted                         |
| --------------- | -------------------------------------- | ------------------------------- |
| `AT_PHDR` (3)   | VA the program headers are readable at | only when a `PT_LOAD` maps them |
| `AT_PHNUM` (5)  | `e_phnum`                              | with `AT_PHDR`                  |
| `AT_PHENT` (4)  | `e_phentsize` (56)                     | with `AT_PHDR`                  |
| `AT_PAGESZ` (6) | 4096                                   | always                          |
| `AT_NULL` (0)   | 0                                      | always, last                    |

### The `SYS_EXEC` payload and its two source forms

Slice 5.9 gave `SYS_EXEC` a **source selector**, so the same call number covers loading a
boot-archive module and loading a file the filesystem staged.

|   Offset | Field                                                                       |
| -------: | --------------------------------------------------------------------------- |
|   `0..4` | target endpoint (`i32`)                                                     |
|  `4..20` | the new proc name, NUL-padded (`EXEC_NAME_LEN` = 16)                        |
| `20..24` | source selector — `EXEC_SRC_NAME` (1) or `EXEC_SRC_GRANT` (2); 0 is invalid |
| `24..28` | granter endpoint (`i32`, grant form only)                                   |
| `28..32` | grant id (`i32`, grant form only)                                           |
| `32..40` | image length (`u64`, grant form only)                                       |
| `40..48` | **reply:** the loaded image's page-aligned end (`u64`)                      |
| `48..56` | argument block address in the target (`u64`)                                |
| `56..64` | argument block length in bytes (`u64`); 0 means no block                    |
| `64..68` | `argc` (`i32`, read only with a block)                                      |
| `68..72` | `envc` (`i32`, read only with a block)                                      |

`4..20` is the proc's new name in **both** forms, and `argv[0]` as well when the call carries no
argument block; only where the image's bytes come from changes. In the name form that field doubles
as the MXBI module name. The last four fields are [the argument block](#the-sys_exec-initial-stack),
forwarded by PM from the `PM_EXEC` it is serving. The address is read only in the address space of
the call's *target* — which PM sets to the kernel-stamped sender of that `PM_EXEC` — so a caller can
only ever point at its own memory. The one reply field is what PM passes to VM as the new image's
heap origin.

The grant form is decision D6: the kernel keeps ELF authority, and PM/VFS do the staging. VFS reads
the whole file into its own buffer and direct-grants it to PM; PM names that grant here; the kernel
reads the ELF **through the grant** using the same page-walking copy engine every `SYS_SAFECOPY`
uses, a header at a time onto its own stack. There is no kernel filesystem, no kernel heap, and no
kernel staging buffer. The grant is validated by the ordinary `verify_grant` — `who_to` must be PM's
own stored endpoint — and the read completes **before the point of no return**, so a granted buffer
that turns out not to be an ELF leaves the target untouched on its old image and PM relays `ENOEXEC`
to it.

There is deliberately no grant-*offset* field: the granted buffer holds the image from its start,
the rule the BDEV and FS bands already state.

`AT_PHDR` is conditional because it must not be invented: a linker script that does not pull the ELF
header into the first `PT_LOAD` leaves `e_phoff` in an unmapped file prefix, and reporting a VA
there would fault `__init_tls`. `userland/worker/user.ld` uses the `FILEHDR PHDRS` idiom (plus
`. = <base> + SIZEOF_HEADERS`) so its first `PT_LOAD` starts at file offset 0 and does cover the
headers. Boot servers are loaded by a different path (`load_boot_server`), get no frame at all, and
start with `sp` at the page top — their `_start` reads nothing.

The byte layout lives in `kernel-shared/src/execstack.rs`, which is pure and host-tested, in two
steps so the kernel needs one buffer and no second copy of the block: `plan_initial_stack` decides
the geometry from the counts and the length alone and says where the strings belong;
`finish_initial_stack` checks the strings where the kernel put them and writes the vectors.
(`build_initial_stack` is the no-block frame: those two steps over one string.) `do_exec` builds the
frame in a one-page buffer on the kernel stack and installs it with `mm::uaccess::copy_to_user_as`
against the new address space's `ttbr0_pa` — that primitive is address-space-independent, so the
frame lands before the AS is ever installed. A frame that cannot be built (`EINVAL`, `E2BIG`), a
block that cannot be read (`EFAULT`) or a frame that cannot be written (the copy's own errno,
relayed as it is) tears the fresh image back down and leaves the target on its old one. The `AT_*`
values are the Linux/SysV ones and are deliberately **not** emitted by `gen-c-headers`: musl defines
them itself.

### `SYS_IRQCTL` subcodes

MINIX 3's four subcodes at MINIX's values. Payload (offsets within `Message::payload`): `0..4`
subcode, `4..8` vector (raw GIC INTID; `IRQ_SETPOLICY` only), `8..12` policy (must be 0), `12..16`
`notify_id` for `IRQ_SETPOLICY` and the 1-based hook id for the rest; on `IRQ_SETPOLICY` success the
hook id comes back at `12..16`.

| Subcode         | Value | Effect                                                                          |
| --------------- | ----: | ------------------------------------------------------------------------------- |
| `IRQ_SETPOLICY` |     1 | Claim an SPI (`32 <= vector < nr_intids`), leave it unmasked, return a hook id. |
| `IRQ_RMPOLICY`  |     2 | Mask the line and free the hook.                                                |
| `IRQ_ENABLE`    |     3 | Unmask the hook's line — also the acknowledgement of a delivery.                |
| `IRQ_DISABLE`   |     4 | Mask the hook's line.                                                           |

Results: `OK`; `EINVAL` for a bad subcode, a vector outside the SPI range, a non-zero policy
(`IRQ_REENABLE`, `0x001`, is defined and refused), a `notify_id` outside `0..=31`, or a hook id out
of range or naming a free hook; `EPERM` for a shared privilege slot, a vector off the caller's
allow-list, or a hook the caller does not own; `EBUSY` for a line already claimed by another hook;
`ENOSPC` when all `NR_IRQ_HOOKS` (16) hooks are in use. The delivery side is in
[Interrupts reach a driver](../drivers/overview.md#interrupts-reach-a-driver-as-a-hardware-notification).

### `SYS_VMCTL` subcalls

`SYS_VMCTL` is VM's single privileged lever over the kernel's paging mechanism. The subcall selector
is in the first payload word; the target process (endpoint, `SELF` allowed) in the next. Numbers
start at 1 so a zeroed payload is invalid.

| Subcall                                | Effect                                                               |
| -------------------------------------- | -------------------------------------------------------------------- |
| `VMCTL_PT_MAP` (1)                     | Allocate a fresh zeroed frame, map it at `vaddr`, reply with the PA. |
| `VMCTL_PT_UNMAP` (2)                   | Unmap `vaddr` and free the frame (`EINVAL` if nothing mapped).       |
| `VMCTL_CLEAR_PAGEFAULT` (3)            | Clear a recorded fault and make the target runnable.                 |
| `VMCTL_GET_PAGEFAULT` (4)              | Read the target's recorded fault coordinates.                        |
| `VMCTL_VMINHIBIT_SET` / `_CLEAR` (5/6) | Gate scheduling while VM mutates the target's AS.                    |

See [Memory Management](../memory/overview.md) for how VM uses these.

### `SYS_DIAGCTL` subcodes

`SYS_DIAGCTL` is the servers' debug channel. Servers run at EL0 with no console of their own, so
without it their behavior is only observable indirectly, through kernel-side traces.
`server-rt::diag_print` is the client side.

Unlike MINIX 3, which passes a `(buf, len)` user pointer and copies the text in, minix.rs carries
the text **inline in the message payload**: the subcode in payload `0..4`, the length in `4..8`, and
up to `DIAG_TEXT_MAX` (88) text bytes from `DIAG_TEXT_OFF` (8). The channel therefore needs no
user-copy machinery and cannot fault — it has to keep working while the copy engine and grants are
themselves under construction. `diag_print` splits longer strings across successive calls, one
console line each.

| Subcode                                       | Effect                                                     |
| --------------------------------------------- | ---------------------------------------------------------- |
| `DIAGCTL_CODE_DIAG` (1)                       | Print the inline text as one `[diag <name>] …` line.       |
| `DIAGCTL_CODE_STACKTRACE` (2)                 | Reserved (MINIX 3) — `EINVAL`.                             |
| `DIAGCTL_CODE_REGISTER` / `_UNREGISTER` (3/4) | Reserved (MINIX 3 kernel-message subscription) — `EINVAL`. |

The `<name>` prefix is the caller's name as the *kernel* knows it, never anything from the payload,
so a server can only ever identify itself. Text is restricted to printable ASCII, which keeps one
call to exactly one line — the boot-marker checks in `tests/qemu-boot.expected` depend on that
framing. No extra privilege gate is needed: `Priv::k_call_mask` already limits kernel calls to
server-grade privileges, and the shared USER privilege has an empty mask, so ordinary user processes
cannot reach this call.

### The hold after `SYS_EXEC`

A successful `SYS_EXEC` does **not** make its target runnable (slice 7.1). The handler sets
`RTS_NO_PRIV` on the target — the bit `SYS_FORK` creates a child under — and only then clears the
`RTS_RECEIVING` it was blocked on while it waited for an answer to its `PM_EXEC`. The order is the
whole mechanism: the scheduler enqueues a process when its *last* block bit clears, and with the
freeze already on, clearing the other leaves one. The target is off the run queue with a new image,
a fresh frame and no reply coming.

The caller releases it with the call it already uses for a forked child,
`SYS_PRIVCTL(PRIVCTL_SET_USER)`, and that is the only thing that can. For an exec'd process
`RTS_NO_PRIV` is the one block bit left, so the release is what starts the new image at its entry; a
forked child is still blocked receiving, and waits for PM's reply as well. `PRIVCTL_SET_USER`
accepts only a target that is frozen this way — a running process answers `EPERM` — and it writes
the shared user privilege over whatever the target had. Every process that execs through PM is
`init` or a descendant of it, all on that privilege already, so the write changes nothing and the
release is the whole effect.

The hold exists for what PM has to do between "the exec can no longer fail" and "the new image
runs": tell VFS, which closes the descriptors marked close-on-exec, and tell VM, which drops the old
image's regions ([`PM_EXEC`](../servers/overview.md#pm-the-process-manager)). Every refusal that
leaves the target on its old image is made inside `SYS_EXEC`, so PM cannot tell either server before
the call without having to take it back on every failed exec; and until 7.1 the same call also made
the target runnable. Forked processes run in the servers' own priority band, so a PM that was
preempted between `SYS_EXEC` returning and its next send let the new image run first — holding
descriptors it was never meant to have. A target that is never released stays frozen and keeps its
slot, which is why PM ends a process whose release the kernel refuses rather than leave it.

## Server request ranges — live today

Server requests are ordinary IPC `m_type` values, not kernel calls. Each server occupies a distinct
band below `NOTIFY_MESSAGE` (`0x1000`), const-asserted disjoint in `kernel-shared/src/callnr.rs`:

| Base            | Value   | Server / requests                                                                                                       |
| --------------- | ------- | ----------------------------------------------------------------------------------------------------------------------- |
| `PM_RQ_BASE`    | `0x700` | PM: `GETPID` / `FORK` / `EXIT` / `WAIT` / `EXEC` / `KILL`                                                               |
| `VFS_RQ_BASE`   | `0x800` | VFS: `WRITE` / `OPEN` / `READ` / `CLOSE` / `EXEC_STAGE` / `LSEEK` / `PM_EXIT` / `DUP` / `FCNTL` / `PM_FORK` / `PM_EXEC` |
| `FS_RQ_BASE`    | `0x900` | MFS: `READSUPER` / `LOOKUP` / `READ` / `WRITE` / `CREATE` / `TRUNC`                                                     |
| `BDEV_RQ_BASE`  | `0xA00` | block drivers: `READ` / `WRITE` (slice 5.7)                                                                             |
| `CDEV_RQ_BASE`  | `0xB00` | character drivers: `WRITE` (slice 5.3) / `READ` (5.11)                                                                  |
| `VM_RQ_BASE`    | `0xC00` | VM: `PAGEFAULT` / `BRK` / `MMAP` / `MUNMAP` / `FORK` / `EXEC`                                                           |
| `SEF_RQ_BASE`   | `0xD00` | SEF control: `INIT` / `SIGNAL`                                                                                          |
| `DS_RQ_BASE`    | `0xE00` | DS: `PUBLISH` / `RETRIEVE` / `CHECK`                                                                                    |
| `SCHED_RQ_BASE` | `0xF00` | SCHED: `NO_QUANTUM` / `START` / `STOP` / `SET_NICE`                                                                     |

The [Servers](../servers/overview.md) chapter documents each request. These minix.rs-specific
numbers are what actually travels on the wire today — distinct from the MINIX 3 POSIX ABI numbers
catalogued below.

### The PM band

The requests a user process sends PM, with their payloads (offsets within `Message::payload`; every
reply's verdict is `m_type`, negative for an errno). The offsets have names in `callnr.rs` and in
the generated `minixrs/callnr.h`.

| Number  | Request         | Request payload                                                  | Reply                                                                          |
| ------- | --------------- | ---------------------------------------------------------------- | ------------------------------------------------------------------------------ |
| `0x700` | `PM_GETPID`     | none                                                             | `m_type` = pid; `0..4` the parent's pid                                        |
| `0x701` | `PM_FORK`       | none                                                             | `m_type` = the child's pid in the parent, 0 in the child                       |
| `0x702` | `PM_EXIT`       | `0..4` exit code                                                 | none — the caller is gone                                                      |
| `0x703` | `PM_WAIT`       | `0..4` pid (`-1` or `0`: any child); `4..8` option bits          | `m_type` = the reaped pid, or 0 (`WNOHANG`); `0..4` the status                 |
| `0x704` | `PM_EXEC`       | `0..64` path or module name; `64..88` the argument block (below) | none on success — the caller restarts in the new image once PM has released it |
| `0x705` | `PM_GRANT_TEST` | VFS's start-up grant demo; `EPERM` to anyone else                | none to VFS                                                                    |
| `0x706` | `PM_KILL`       | `0..4` pid; `4..8` signal (0 probes)                             | `m_type` = 0; none if the caller killed itself                                 |

`PM_EXEC`'s argument block is four fields after the path: `64..72` the block's address in the caller
(`u64`), `72..80` its length in bytes (`u64`, at most `PM_EXEC_ARGS_MAX` = 4096; 0 means no block),
`80..84` `argc` and `84..88` `envc` (`i32` each). `PM_WAIT`'s option bits are `WNOHANG` (1),
`WUNTRACED` (2) and `WCONTINUED` (8) — musl's values, so the C library passes them through — and its
status word is the one the C `W*` macros read: `(code & 0xff) << 8` for an exit, the signal's number
in the low seven bits for a death. A request number PM does not serve is answered `ENOSYS`.
`PM_KILL`, the argument block and `PM_WAIT`'s pid and options are pre-Phase-7 chunk 8's, added
without moving anything: the bytes they use were unread before, and every sender zeroed them.

## The MINIX ABI catalog (target)

> **Reference, not current behavior.** The tables below are the MINIX 3 POSIX call ABI that minix.rs
> is modelled on. They describe that *interface*, not what is dispatched today: VFS's and PM's live
> request numbers are the `0x800` and `0x700` bands above, not these, and each serves only part of
> this catalog. Treat this as the map of what a full POSIX surface would cover.

### PM calls (base `0x000`, target)

The Process Manager handles process lifecycle, signals, credentials, and timing.

| Call                                  |     # | POSIX                                                  | Description                      |
| ------------------------------------- | ----: | ------------------------------------------------------ | -------------------------------- |
| `PM_EXIT`                             |     1 | `_exit`                                                | Terminate the caller             |
| `PM_FORK`                             |     2 | `fork`                                                 | Create a child process           |
| `PM_WAIT4`                            |     3 | `wait4`                                                | Wait for a child to change state |
| `PM_GETPID`                           |     4 | `getpid`                                               | Get the caller's PID             |
| `PM_SETUID`/`GETUID`                  |   5/6 | `setuid`/`getuid`                                      | Real user ID                     |
| `PM_KILL`                             |    11 | `kill`                                                 | Send a signal                    |
| `PM_SETGID`/`GETGID`                  | 12/13 | `setgid`/`getgid`                                      | Real group ID                    |
| `PM_EXEC`                             |    14 | `execve`                                               | Execute a new program image      |
| `PM_SETSID`/`GETPGRP`                 | 15/16 | `setsid`/`getpgrp`                                     | Session / process group          |
| `PM_ITIMER`                           |    17 | `setitimer`                                            | Interval timer                   |
| `PM_SIGACTION` … `PM_SIGRETURN`       | 20–24 | `sigaction`, `sigsuspend`, `sigpending`, `sigprocmask` | Signal machinery                 |
| `PM_GETPRIORITY`/`SETPRIORITY`        | 26/27 | `getpriority`/`setpriority`                            | Scheduling priority              |
| `PM_GETTIMEOFDAY`                     |    28 | `gettimeofday`                                         | Time of day                      |
| `PM_CLOCK_GETRES`/`GETTIME`/`SETTIME` | 33–35 | `clock_*`                                              | POSIX clocks                     |
| `PM_GETRUSAGE`                        |    36 | `getrusage`                                            | Resource usage                   |
| `PM_REBOOT`                           |    37 | `reboot`                                               | Reboot / halt                    |
| `PM_SRV_FORK` … `PM_GETSYSINFO`       | 41–47 | (MINIX)                                                | Service management for RS        |

Slots 25, 40 and a few others are unused; numbers ≥ 40 are MINIX-specific service infrastructure.
(Full detail: `minix/include/minix/callnr.h`.)

### VFS calls (base `0x100`, target)

The Virtual File System server handles file I/O, directories, mounts, and — in MINIX 3.4 — BSD
sockets.

| Call                       |     # | POSIX                  | Call                          |     # | POSIX                  |
| -------------------------- | ----: | ---------------------- | ----------------------------- | ----: | ---------------------- |
| `VFS_READ`                 |     0 | `read`                 | `VFS_FCNTL`                   |    25 | `fcntl`                |
| `VFS_WRITE`                |     1 | `write`                | `VFS_PIPE2`                   |    26 | `pipe2`                |
| `VFS_LSEEK`                |     2 | `lseek`                | `VFS_UMASK`                   |    27 | `umask`                |
| `VFS_OPEN`                 |     3 | `open`                 | `VFS_CHROOT`                  |    28 | `chroot`               |
| `VFS_CREAT`                |     4 | `creat`                | `VFS_GETDENTS`                |    29 | `getdents`             |
| `VFS_CLOSE`                |     5 | `close`                | `VFS_SELECT`                  |    30 | `select`               |
| `VFS_LINK`/`UNLINK`        |   6/7 | `link`/`unlink`        | `VFS_FCHDIR`                  |    31 | `fchdir`               |
| `VFS_CHDIR`                |     8 | `chdir`                | `VFS_FSYNC`                   |    32 | `fsync`                |
| `VFS_MKDIR`                |     9 | `mkdir`                | `VFS_TRUNCATE`/`FTRUNCATE`    | 33/34 | `truncate`/`ftruncate` |
| `VFS_MKNOD`                |    10 | `mknod`                | `VFS_FCHMOD`/`FCHOWN`         | 35/36 | `fchmod`/`fchown`      |
| `VFS_CHMOD`/`CHOWN`        | 11/12 | `chmod`/`chown`        | `VFS_UTIMENS`                 |    37 | `utimensat`            |
| `VFS_MOUNT`/`UMOUNT`       | 13/14 | `mount`/`umount`       | `VFS_STATVFS1`/`FSTATVFS1`    | 40/41 | `statvfs`/`fstatvfs`   |
| `VFS_ACCESS`               |    15 | `access`               | `VFS_SOCKET` … `VFS_SHUTDOWN` | 49–63 | BSD sockets            |
| `VFS_SYNC`                 |    16 | `sync`                 |                               |       |                        |
| `VFS_RENAME`               |    17 | `rename`               |                               |       |                        |
| `VFS_RMDIR`                |    18 | `rmdir`                |                               |       |                        |
| `VFS_SYMLINK`/`READLINK`   | 19/20 | `symlink`/`readlink`   |                               |       |                        |
| `VFS_STAT`/`FSTAT`/`LSTAT` | 21–23 | `stat`/`fstat`/`lstat` |                               |       |                        |
| `VFS_IOCTL`                |    24 | `ioctl`                |                               |       |                        |

The socket calls (49–63) route through VFS to a socket driver or network stack. (Full detail:
`minix/include/minix/callnr.h`.)

## Safe copy and grants

Because a message payload is only 96 bytes, larger transfers use MINIX's grant mechanism rather than
passing raw pointers the kernel would have to trust: a process publishes a grant describing a region
and the permitted operation (read / write), passes the grant ID in a message, and the peer copies
through `SYS_SAFECOPY`, which the kernel authorizes against the grant table. Both calls have been
live since slice 5.2 (`SYS_SETGRANT` registers the table; `SYS_SAFECOPY` validates and copies), and
every bulk data path since — VFS read and write, FS ↔ VFS, the block and character drivers — moves
its bytes this way.

## Generated C headers

The ABI above is described to C by headers **generated from the live Rust constants** and never
committed (phase-5 decision D8):

| Header             | Contents                                                                 |
| ------------------ | ------------------------------------------------------------------------ |
| `minixrs/ipc.h`    | the `message` struct, endpoint packing macros, IPC primitives            |
| `minixrs/com.h`    | process numbers and the boot endpoints derived from them                 |
| `minixrs/callnr.h` | kernel-call numbers and the server request bands                         |
| `minixrs/errno.h`  | the MINIX 200-band errnos; an opt-in check on the C library's POSIX ones |

```sh
cargo gen-c-headers          # -> target/gen-c-headers/
```

Every value comes from `kernel-shared`, and the headers carry `_Static_assert`s pinning the
`message` layout and the endpoint encode/decode against it — so an ABI change on the Rust side fails
to compile on the C side rather than silently corrupting IPC. See
[Build & CI](../build.md#generated-c-headers).

## MINIX 3 source references

| File                       | Purpose                               |
| -------------------------- | ------------------------------------- |
| `include/minix/callnr.h`   | PM and VFS call numbers               |
| `include/minix/com.h`      | Kernel-call numbers and IPC constants |
| `lib/libc/sys/syscall.c`   | User-space `_syscall()`               |
| `lib/libsys/kernel_call.c` | Server-side `_kernel_call()`          |

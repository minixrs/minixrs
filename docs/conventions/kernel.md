# Kernel conventions

Rules that bind code under `kernel/src/` — crate shape, `unsafe` and static-table discipline,
assembly placement, IPC and scheduling invariants, the process-lifetime contracts (signals, exit
teardown, endpoint generations, fork) established across Phase 4, and the memory-access, grant,
device-mapping and `exec` contracts established across Phase 5.

Neighbouring areas, linked rather than restated: [`rust-style.md`](./rust-style.md) for lint traps
and source hygiene, [`servers-and-drivers.md`](./servers-and-drivers.md) for the user-space crates
that sit on the other side of these contracts, and [`abi.md`](./abi.md) for request-band numbers,
the errno bands, the grant and `uspace` ABI shapes, and the D8 ABI freeze.

## Crate shape

- The kernel ships `--release` only, so `debug_assert!` is compiled out. Use a hard `assert!` for
  invariants whose violation would silently corrupt (e.g. a null TTBR0/ASID reaching the scheduler);
  reserve `debug_assert!` for cheap "can't happen" documentation that's fine to drop in release
- The kernel crate is **bare-metal only and never host-built**. `kernel/Cargo.toml` sets
  `forced-target = "aarch64-unknown-none"` under `cargo-features = ["per-package-target"]`, so
  *every* cargo invocation cross-compiles it — `cargo check`/`clippy`/`test`, bare or `--workspace`,
  and any IDE that runs them. This wins even over an explicit `--target x86_64-apple-darwin`, so a
  host build is unreachable rather than merely discouraged. Consequences to respect: (a)
  `per-package-target` is **unstable** (rust-lang/cargo#9406) — it needs the pinned nightly, and a
  bump that drops it fails loudly on the manifest, with workspace `default-members` omitting
  `"kernel"` as the fallback; (b) the kernel bin must keep `test = false`/`bench = false`, or `cargo
  check --all-targets` breaks with `E0463: can't find crate for test` on a phantom `no_std` test
  harness; (c) `forced-target` also overrides the `--target` in an alias, which is why there is **no
  `kernel-x86_64` alias** — it would silently build aarch64. Phase 8 must relax `forced-target`
  first. Two guards (`build.rs`'s `cargo::error=` and `main.rs`'s `compile_error!`) are unreachable
  defense-in-depth. **No `#[cfg(target_os = "none")]` gates remain in `kernel/src/`** — do not
  reintroduce them; a new kernel module is just `mod foo;`. (The `cfg_attr(target_os = "minixrs",
  unsafe(link_section = …))` attributes in `servers/*`/`userland/*` are unrelated — those crates
  *are* host-built and host-tested; the attribute only hides an ELF section specifier from a Mach-O
  host.)
- `cargo test -p minixrs-kernel` does not run — the crate is bare-metal only and in-QEMU test infra
  is not yet built, so **there is no `#[cfg(test)]` code under `kernel/src/`**. Host-runnable logic
  belongs in `kernel-shared`: `user_va_ok` + `USER_VA_TOP` live in `kernel-shared/src/message.rs`
  precisely because **its 5 tests** had never executed while the module was cfg-gated. Put new pure
  predicates over shared ABI types there — the crate doc carries a narrow carve-out for exactly that
  — and keep raw-pointer/hardware behaviour (e.g. `copy_msg_from_user`) in the kernel. QEMU is the
  primary verification for kernel code; see [`build-and-boot.md`](./build-and-boot.md)

## `unsafe` and static tables

- Kernel `unsafe` blocks require `// SAFETY:` comments documenting the invariant
- Static mutable tables use `UnsafeCell<[T; N]>` inside a `#[repr(transparent)]` newtype with
  `unsafe impl Sync`; document the single-threaded-boot invariant in the `// SAFETY:` comment
- To end a `&mut` borrow before an `unsafe` call that re-borrows the same static, capture state into
  locals (bool / scalar) and rely on NLL — `drop(&mut x)` is a no-op and triggers a
  `dropping_references` warning. The same hazard bites *refactors*: every static table here is an
  `UnsafeCell` newtype, so hoisting a read-only loop into a shared-borrow helper is never a pure
  extraction — a live `&mut` at the call site plus the helper's `&` is aliasing UB (slice 5.3
  shipped this in `free_frame`/`is_usable_pa`; fix is to run the check *before* taking the `&mut`)

## Assembly

- Assembly is confined to `.S` files (`build.rs` runs `clang` on each; no `cc` crate); use
  `core::arch::asm!` only for single-instruction operations
- New `.S` files must be added to `kernel/build.rs`'s `sources` array; offset blocks (`.equ
  REGS_*_OFFSET …`) are duplicated per-file since there is no cross-`.S` include

## IPC and scheduling

- IPC linked lists use `Option<ProcNr>` indices into static arrays, not raw pointers
- Run-queue admission is decoupled from boot: `IMAGE.runnable` marks IPC reachability; only
  `proc::sched::enqueue` puts a proc in the scheduler's run queue
- IPC primitives take an explicit `&mut [Proc; N_PROC_SLOTS]` (and `&mut [Priv; NR_SYS_PROCS]`)
  slice; only `ipc::do_ipc` materializes those from `PROC_TABLE` / `PRIV_TABLE` via
  `proc_table_mut_slice` / `priv_table_mut_slice`. Keeps each primitive testable in isolation and
  dodges the two-`&mut`-from-one-`UnsafeCell` UB hazard
- Every EL1 → EL0 transition (SVC tail via `el1_svc_tail`, `sched::reschedule`, `sched::run`) calls
  `sched::schedule_next`, which flushes `Proc::deliver_msg` to the user buffer at
  `Proc::deliver_msg_vir` and clears `MF_DELIVERMSG` before resuming
- IPC blocking pairs with the `sched::rts_set` / `rts_unset` helpers — they capture `nr`, end the
  `&mut Proc` borrow, then call `enqueue` / `dequeue` so RTS state and the run queue stay in sync.
  Same NLL-capture pattern slice 2.4 used in `clock::tick`
- **`sched::rts_unset` enqueues only when the *last* block bit clears.** That is the invariant the
  frozen-child freeze below — and so PM's whole fork ordering — rests on; do not weaken it to
  "enqueue on any unset" (slice 4.6b — see [phase-4-servers.md](../plans/phase-4-servers.md))
- Kernel-call handlers that act on a *target* proc named in the message (e.g. `system::do_vmctl`,
  `system::do_schedule`'s `do_schedule`/`do_schedctl`) take the whole `&mut [Proc; N_PROC_SLOTS]`
  slice + `caller_nr`; caller-only handlers (e.g. `do_getinfo`) get a single `&mut Proc` / `&Priv`.
  `system::kernel_call_dispatch` routes `SYS_VMCTL` / `SYS_SCHEDULE` / `SYS_SCHEDCTL` to the
  table-taking form (a small `match` before `dispatch_caller_local`) and the rest through
  `dispatch_caller_local`. Run-queue transitions on a target use the same `sched::rts_set` /
  `rts_unset` capture-then-borrow-end pattern the IPC primitives use

### A pending notification is never the reply to a `SENDREC`

A process with `MF_REPLY_PEND` set is in the receive half of a `SENDREC` and is owed one thing: its
partner's reply. **No notification is delivered to it until that reply has arrived** — it is latched
in `notify_pending` and handed over at the process's next plain `RECEIVE`. The rule has two halves,
in two files, and it is only a rule when both hold:

- **The immediate half, `ipc/notify.rs`.** `mini_notify` delivers at once only when
  `will_receive(dst, src) && dst.misc_flags & MF_REPLY_PEND == 0`; otherwise it sets the bit. The
  three kernel-originated notifications — `deliver_alarm`, `deliver_ksig`, `deliver_irq` — carry the
  same test.
- **The deferred half, `ipc/receive.rs`.** `mini_receive` skips its pending-notification check
  (`take_pending_notification`) when the caller has `MF_REPLY_PEND` set, and goes on to the caller
  queue and then to blocking.

Both are MINIX 3's, in `kernel/proc.c`: `mini_notify` tests `MF_REPLY_PEND` beside `WILLRECEIVE`,
and `mini_receive`'s check is commented "pending notifications, except for SENDREC". The translation
kept the first and **dropped the second**, and nothing noticed from Phase 2 to Phase 6, because the
defect needs a process that `SENDREC`s a partner which also notifies it. Slice 6.5 built the first
such pair — VFS calls TTY, and TTY notifies VFS when input arrives.

What breaks without the deferred half: the receive half of a `SENDREC` filters on its partner, a
notification latched from that partner passes the filter, and the kernel delivers it **as the
reply**. The caller reads `NOTIFY_MESSAGE` (`0x1000`, 4096) as its result; the notification is
consumed, so whatever it was meant to wake stays asleep; and the partner's real reply arrives later,
at the caller's receive loop, as a message nobody asked for. In 6.5 that was a console write cut
short, a parked reader never woken, and two servers answering each other `ENOSYS` (the hazard is
under [Always reply](./servers-and-drivers.md#always-reply)). It is a race, so it passes most boots.

**The flag's lifetime is part of the rule**, since a flag left set withholds every notification from
its process — and it can be left set, by any path that unblocks a `SENDREC` caller without
delivering it a message. Every site, as the code stands:

- **Set** in one place: `do_sendrec` (`ipc/mod.rs`), after the send half has returned `OK` and
  before the receive half runs.
- **Cleared by a delivery**: `mini_send` to a waiting receiver and the two kernel-originated sends
  beside it (`ipc/send.rs`'s three sites), and `walk_caller_q` in `ipc/receive.rs` when the receive
  half finds its partner already queued.
- **Cleared by `do_exit`**, twice: on every process it unblocks with `EDEADSRCDST` because its
  partner died, and by the dead process's own slot reset.
- **Cleared by `do_sendrec` when the receive half returns an error.** The one error reachable there
  is `ELOCKED`, and only when the send half *blocked*: `mini_send` has just validated the endpoint,
  and a send that delivered leaves the partner runnable, which ends any deadlock chain.
- **Cleared by `do_exec`.** A successful `exec` restarts its caller at `_start`; the `SENDREC` to PM
  that set the flag is never replied to, so nothing else would clear it.
- **Cleared at every plain `RECEIVE`**, in `dispatch`'s `RECEIVE` arm before `mini_receive` runs —
  MINIX 3's `do_sync_ipc`, `case RECEIVE`. A plain `RECEIVE` is by definition not the receive half
  of a `SENDREC`, so whatever the flag says there is stale. **This is the backstop**: whichever path
  leaves the flag behind, it cannot withhold a notification past its process's next plain `RECEIVE`.
  Do not remove it as redundant with the clears above; it is what covers the path nobody has found.
- **Inherited across `fork`**: the child is a copy of a parent blocked in its `SENDREC` to PM, and
  is owed that reply too.

The last three clears arrived in fix rounds, not with the guard: the translation had dropped MINIX's
plain-`RECEIVE` clear along with the guard, which was harmless only while nothing read the flag at
receive time. `exec` left it stale on every call — unreachable as a failure today, since an exec'd
process is `USR_T`, `SENDREC`-only and never notified, and live the first time a server or driver is
started by fork and exec. **None of the clears on the error, `exec` and plain-`RECEIVE` paths is
proved by a boot or a mutation**; they are verified by reading.

**The proof is a boot marker that does not depend on when input arrives.** TTY notifies its first
client before replying to that client's first request
([the probe](./servers-and-drivers.md#writing-probes-and-denial-batteries)), so VFS's second request
to TTY meets a latched notification from TTY on every boot. `[diag vfs] cdev.short ok n=256` is that
request getting its reply; remove the guard in `mini_receive` and `[diag vfs] cdev.short FAIL
rc=4096` prints in its place. `[diag vfs] cons.notify ok` is the same notification then arriving at
VFS's plain `RECEIVE`. Both are required of every full boot (slice 6.5, R9 — see
[`2026-11-23-tty-rx-design.md`](../superpowers/specs/2026-11-23-tty-rx-design.md)).

**The proof does depend on scheduling, in one place, and it fails silently there.** The guard is
exercised only if TTY is back in `RECEIVE` before VFS sends that second request: then the send half
delivers at once and the receive half is the one that meets the latched bit. If TTY is not yet
receiving, the send half blocks, `mini_receive` skips its pending checks for a caller still
`RTS_SENDING` whatever the flag says, and `cdev.short ok` prints with the guard or without it. TTY
gets there first because VFS and TTY share a priority band (`SRV_Q` in `proc/table.rs`) and a band
is FIFO — the reply queues VFS behind TTY. It fails only if a tick exhausts TTY's quantum in the few
instructions between its reply and its `RECEIVE`, and that boot still passes. **If VFS is ever
ranked above TTY the proof is vacuous on every boot**: whoever changes a boot server's priority
re-runs the mutation (remove the guard, expect `cdev.short FAIL rc=4096`).

## Scheduler delegation

(slice 4.3 — see [phase-4-servers.md](../plans/phase-4-servers.md))

- The kernel scheduler is **delegatable**. `Proc::scheduler == NONE` — the boot default, set by
  `populate_proc` — means **kernel-scheduled**: `sched::reschedule` refills the quantum and rotates
  as before
- A non-`NONE` `scheduler` endpoint means **SCHED-scheduled**: on quantum exhaustion `reschedule`
  dequeues the proc, **leaves `RTS_NO_QUANTUM` set**, and sends `SCHEDULING_NO_QUANTUM` to the
  scheduler via `ipc::send::mini_sched_no_quantum_send` (a `mini_pf_send` clone; the wrapper
  `ipc::send_no_quantum` materializes the proc-table slice the way `send_pagefault_to_vm` does)
- A SCHED-scheduled proc **stays off the run queue** until the scheduler calls real `SYS_SCHEDULE`,
  whose `do_schedule` sets priority/quantum and then `rts_unset(RTS_NO_QUANTUM)`
- **Kernel tasks and SCHED itself stay `NONE`** — a scheduler must not schedule itself
- `SYS_SCHEDCTL` claims a target (`scheduler = caller`) and releases it (`SCHEDCTL_FLAG_KERNEL` →
  `NONE`)

## Per-proc one-shot alarms

(slice 4.4 — see [phase-4-servers.md](../plans/phase-4-servers.md))

- `Proc::alarm_at` holds an **absolute uptime tick**; `0` means disarmed
- `clock::EARLIEST_ALARM` is an **O(1) fast-path gate**, so `tick()` only pays the O(N) scan in
  `ipc::fire_expired_alarms` when an alarm is actually due. Keep the gate in front of the scan
- Expiry delivers a **kernel-originated `NOTIFY` from `CLOCK`** via `ipc::notify::deliver_alarm`
  with **no `ipc_to` check** — kernel-originated, like `mini_pf_send`; `CLOCK`'s `ipc_to` is empty,
  so `mini_notify` would deny it. Delivery is immediate if the owner is `RECEIVE`-blocked, else
  deferred via `notify_pending` against CLOCK's priv slot
- `SYS_SETALARM` is **caller-local** — it dispatches through `dispatch_caller_local`, not the
  target-taking `match`. Its payload shape is in [`abi.md`](./abi.md)

## Signals — the kernel half

(slice 4.5, drain contract amended in 4.6a — see [phase-4-servers.md](../plans/phase-4-servers.md))

- The kernel half is `system/do_sig.rs`. `SYS_KILL` → `cause_sig` sets a bit in `Proc::sig_pending`
  plus `RTS_SIGNALED | RTS_SIG_PENDING`, then wakes PM with `ipc::notify::deliver_ksig`
- `Proc::sig_pending` is a **u32 bitmap**, zeroed on slot free **and again on fork's child
  populate**. Both zeroings are required
- `ipc::notify::deliver_ksig` is a **kernel-originated `NOTIFY` from `SYSTEM` with no `ipc_to`
  check** — the `deliver_alarm` pattern
- `do_kill`'s deferred-notify write is why `kernel_call_dispatch` takes `&mut [Priv]`; do not narrow
  that signature back
- `SYS_GETKSIG` **hands off** the bitmap, and its scan gates on **`sig_pending != 0`, not the RTS
  bit alone**, so a proc whose bitmap has already been handed off is not returned twice. What PM
  owes in return — the drain contract — is in [`servers-and-drivers.md`](./servers-and-drivers.md)

## Process lifetime: exit teardown, endpoint generations, fork

(slices 4.5 / 4.6a / 4.6b — see [phase-4-servers.md](../plans/phase-4-servers.md))

- **`SYS_EXIT` is a full teardown** (`do_exit.rs`): stop + `caller_q` unlink, then
  `unblock_dependents`, then leaf frames freed via `addrspace::walk_leaves` + `flush_tlb_asid` +
  `AddrSpace::destroy` + `asid::free_asid`, then `free_slot`
- `unblock_dependents` resumes **every** proc blocked SENDING-to or RECEIVING-from the dead
  endpoint, patching `EDEADSRCDST` into its **parked `x0`** — the MINIX `retreg` idiom
- `unblock_dependents` purges **dedicated-priv** `notify_pending` bits and **deliberately skips the
  shared `USER_PRIV_ID`** — the shared slot describes several processes, so purging it would discard
  another process's pending notify
- `free_slot` **bumps the endpoint generation**, which **wraps to 1, never to 0**, zeroes all
  per-proc state and stores `RTS_SLOT_FREE`
- **ASIDs recycle through a free-list**: `asid::free_asid` returns one for reuse rather than burning
  it
- **Every user-supplied-endpoint resolution goes through `table::okendpt`** (stored-endpoint +
  not-free check → `EDEADSRCDST` on a stale generation): `mini_send`/`mini_notify` dst,
  `mini_receive`'s non-ANY filter, and the target-taking kernel calls via `system::resolve_target`.
  Never resolve a user-supplied endpoint by indexing the table directly
- `system::resolve_target` **short-circuits `SELF` first**, before any `okendpt` lookup
- `do_exit` **rejects `SELF` and a caller-named-self target outright** — tearing down the active
  TTBR0 mid-call is the hazard
- `do_fork` creates the child **`RTS_RECEIVING | RTS_NO_PRIV`** (frozen). Given `rts_unset`'s
  enqueue-on-last-bit rule above, that is what makes PM's build order safe — see
  [`servers-and-drivers.md`](./servers-and-drivers.md) for the order itself. Preserve the freeze

## Privilege slots

(slices 4.5 / 4.8 — see [phase-4-servers.md](../plans/phase-4-servers.md))

- `SYS_PRIVCTL`'s `PRIVCTL_SET_USER` **requires the target frozen on `RTS_NO_PRIV`** — the freeze
  *is* the authorization gate, and a live target gets `EPERM`. It then points the target at the
  shared `table::USER_PRIV_ID`. Two things are frozen that way: a forked child (`do_fork`) and,
  since slice 7.1, a process `SYS_EXEC` has just given a new image
  ([the hold](#exec--the-kernel-call)). For the first the release leaves a blocked receiver that
  PM's reply wakes; for the second it is what makes the new image runnable
- `init_boot_image` special-cases **`entry.nr == INIT_PROC_NR`** to point init's proc slot at the
  shared `USER_PRIV_ID` instead of populating a dedicated server-grade slot — so init has exactly
  the forked-child profile (SENDRECs its servers, makes no kernel calls) and its would-be dedicated
  priv slot stays free
- For which `ipc_to` edges `init_boot_image` opens, and the reverse-edge rule for a proc in a higher
  priv slot, see [`servers-and-drivers.md`](./servers-and-drivers.md)

## Fault-safe user access

(slice 5.1 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

- The kernel **never dereferences a user VA**, not even the active TTBR0's. Every byte in or out of
  a user address space goes through `kernel/src/mm/uaccess.rs` — `copy_from_user_as(ttbr0_pa, va,
  dst)` / `copy_to_user_as(ttbr0_pa, va, src)` / `probe_user_range(ttbr0_pa, va, len, write)` —
  which page-chunks the range, resolves each page with `addrspace::walk_pt_in(ttbr0_pa, va) ->
  Option<(u64, Prot)>` (the fourth member of the `map_page_in`/`unmap_page_in`/`walk_leaves`
  free-function family; `AddrSpace::walk_pt` delegates to it), and `memcpy`s through the frame's
  HHDM alias. Build on these primitives rather than re-deriving them
- An unmapped page is a walk miss returning **`EFAULT`, not an EL1 abort** — so **no exception-fixup
  table is needed or wanted** (D5 rejected the Linux `extable` approach)
- The copy is **address-space-independent**, so `flush_deliver_msg` may write a receiver's buffer
  before its TTBR0 is installed; the TTBR0-before-flush ordering in `sched::schedule_next` is not
  load-bearing, only `eret` needs it. Do not reintroduce a dependency on it
- `copy_to_user_as` must **check `Prot::writable`**, because the HHDM alias is a kernel mapping that
  the MMU's EL0 permission bits do not police
- Writes are **all-or-nothing** (probe first), since a 104-byte `Message` is only 8-aligned and
  really can straddle two pages
- `user_va_ok` stays the cheap range/alignment pre-gate; the page arithmetic (`page_chunks` /
  `PageChunk` / `USER_PAGE_SIZE`) lives in `kernel-shared/src/message.rs` beside it because the
  kernel crate has no `#[cfg(test)]`
- `ipc/message.rs` carries **zero `unsafe`** — messages stage through a `[u8; 104]` — so all
  raw-pointer work stays in `mm::uaccess` alone
- Error routing for a faulted copy: `EFAULT` to the caller's `x0` via `do_ipc` for the **three**
  immediate sites, and to a blocked receiver's **parked `x0`** (`p.regs.x[0] = e as i64 as u64` —
  the MINIX `retreg` idiom `do_exit::unblock_dependents` uses) for the deferred flush, which also
  sets/clears `MF_MSGFAILED`

## Interrupts and the idle loop

(slice 6.1 — design in
[`2026-09-29-sys-irqctl-design.md`](../superpowers/specs/2026-09-29-sys-irqctl-design.md))

- **One owner per line.** The hook table (`kernel/src/irq_hooks.rs`, logic in `kernel-shared::irq`)
  maps an SPI to at most one hook; a second claimant is `EBUSY`, and only a claim under the same
  `(owner, notify_id)` replaces. The per-line allow-list (`Priv::irqs`) has no opt-out: an empty
  list denies every line
  ([I4, I6](../superpowers/specs/2026-09-29-sys-irqctl-design.md#i4--privilege-two-gates-and-the-allow-list-has-no-opt-out))
- **Mask before EOI.** `irq_dispatch` masks a hooked SPI at the distributor *before* it EOIs, and
  only the owner's `IRQ_ENABLE` — sent after it has quiesced the device — unmasks it. The line is
  level-triggered; an EOI on an unmasked line re-enters at once
  ([I7](../superpowers/specs/2026-09-29-sys-irqctl-design.md#i7--delivery-and-masking-while-a-notify-is-in-flight))
- **The idle loop says so once.** The first time `schedule_next` finds the run queue empty, waits,
  and picks a process after the interrupt, the kernel prints `[idle] wake ok`. Which boots must
  print it, which must not, and what the line does and does not prove are the rule "`[idle] wake ok`
  is required of every full boot" under [Markers](./testing-and-markers.md#markers)
- **The idle loop never returns towards EL0 without a picked process.** When `pick_proc` is `None`,
  `schedule_next` loops in place: `wfi`, `irq_dispatch` polled on the kernel stack with `DAIF.I`
  still set, `pick_proc` again. `el1h_irq` stays the fatal vector. The loop `assert!`s
  `!irq::in_dispatch()`, because an acked-but-un-EOI'd interrupt masks itself and the nested `wfi`
  would never wake
  ([I11](../superpowers/specs/2026-09-29-sys-irqctl-design.md#i11--the-kernel-needs-an-idle-path))
- **`tick` does only timekeeping while idling.** The idling flag (not the `IDLE` slot) makes
  `clock::tick` advance uptime and fire due alarms and nothing else: no trace byte (the `tick-trace`
  one, below), no quantum accounting, no `reschedule`; `reschedule`'s first line checks the flag
  too. Keep both: either alone prevents re-entry (defence in depth), and 6.1 observed re-entry only
  with both removed (I11)
- **Release on exit/exec.** `SYS_EXIT` and `SYS_EXEC` call `irq_hooks::release_owner`, which masks
  each of the owner's lines before freeing its hook, so a stale endpoint is never notified
  ([I8](../superpowers/specs/2026-09-29-sys-irqctl-design.md#i8--a-dead-or-execd-owner-releases-its-lines))
- **An unhooked interrupt logs `do_irq: unexpected INTID <n>`** from `irq_dispatch` and, when it is
  an SPI, is masked too, so a line nobody owns cannot storm. The prefix keeps the `do_irq:` name for
  historical reasons (the code moved into `irq_dispatch` in 6.1), and it is in
  `tests/qemu-boot.forbidden`, so it must stay byte-for-byte
- **`HARDWARE` notifications carry the taken `int_pending` bitmap** at payload `0..4`; every other
  notification builds an all-zero payload (`build_notify_message`'s `irq_pending` argument)

## How a server prints: `SYS_DIAGCTL`

(slice 5.1, D2 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

- **`SYS_DIAGCTL` is the servers' debug channel.** Servers run at EL0 with no console, and it must
  keep working while other subsystems are under construction, so the text rides **inline in the
  payload** (subcode `0..4`, len `4..8`, up to `DIAG_TEXT_MAX = 88` bytes from `DIAG_TEXT_OFF = 8`)
  and needs no user-copy machinery
- `kernel/src/system/do_diagctl.rs` prints **one line per call** as `[diag <name>] <text>`, where
  `<name>` is the caller's kernel-known `Proc::name` — never payload data, so a server can only
  identify itself — and the text is sanitized to printable ASCII. One call is always exactly one
  line; the `grep -aF` marker contract depends on it
- The client side is `server-rt::diag_print`; see
  [`testing-and-markers.md`](./testing-and-markers.md#verifying-server-behaviour) for when a server
  should reach for it rather than for a kernel-side trace

## Demo stubs

- **The stubs are off by default** (pre-Phase-7 chunk 6): `--features boot-stubs` installs them, and
  a default boot leaves their four slots reserved and empty. Why they are off, what they are kept
  for and what the boot that runs them proves are with its marker pair, under
  [Markers](./testing-and-markers.md#markers) ("The stubs boot is checked against its own expected
  file"); the command is "THE STUBS BOOT" in [`build-and-boot.md`](./build-and-boot.md), and the
  feature's plumbing is under
  [Feature toggles](./build-and-boot.md#feature-toggles-and-dependency-claims) there. A change that
  could shift when a server first blocks owes a stubs-on *full* boot:
  [Prologue ordering](./servers-and-drivers.md#prologue-ordering)
- Adding a demo stub is discouraged: `NR_STUB_PROCS` feeds `FORK_POOL_BASE` whether or not the stubs
  are installed, so a fifth stub shifts every forked child by one — the battery 20 → 21 — and breaks
  checked-in markers. (The stubs are 16–19 and the pool starts at 20 since slice 6.10's `vgpu` slot;
  a new boot slot moves both by one, the same way.) Put new probe behavior in an existing stub's
  prologue instead (slice 5.1 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))
- **A new boot slot needs no `user_stub.S` edit.** The file defines none of the five endpoints it
  sends to (`ENDPOINT_A`, `ENDPOINT_B`, `ENDPOINT_PM`, `ENDPOINT_VM`, `ENDPOINT_SYS`):
  `kernel/build.rs` computes each as `boot_endpoint` of its `com.rs` constant
  (`stub_endpoint_defines`) and passes it to clang as a `-D` define, for that file only, and the
  file `#error`s without all five rather than fall back to a number. Until pre-Phase-7 chunk 4 they
  were `.equ` literals that a slot added below the stubs had to move by hand (slice 6.10 did). The
  call numbers in the file (`PM_FORK`, `VM_BRK`, …) stay literal: D8 freezes them
- **The per-tick trace byte is behind `tick-trace`, off by default.** `clock::tick` writes the
  running process's first name byte to the UART only in a kernel built with that feature; the serial
  line is the console's, and a byte per tick lands in the middle of its lines. The build command and
  what such a log fails are in
  [`build-and-boot.md`](./build-and-boot.md#feature-toggles-and-dependency-claims)

## Grants — the governed cross-address-space copy

(slice 5.2, D4 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

The wire shape of `GrantEntry` and the `GRANT_SHIFT` id packing are in [`abi.md`](./abi.md); what
follows is the engine and the policy.

- A granting process keeps its `GrantEntry` table **in its own address space** and registers `(addr,
  entries)` with `SYS_SETGRANT`; `SYS_SAFECOPY` reads the entry back out of the *granter's* address
  space on every call, so a granter revokes by writing its own memory and **the kernel caches
  nothing that could go stale**
- The engine is `mm::uaccess::copy_between_as(src_ttbr0, src_va, dst_ttbr0, dst_va, len)`: probe
  both ranges, then walk-and-`memcpy` per `dual_page_chunks` — **all-or-nothing on the
  destination**, and its `Prot::writable` check is load-bearing, because a granter may *lie* about
  writability and the HHDM alias is a kernel mapping the MMU's EL0 bits do not police
- The engine does **not** demand-fault: a lazily backed user page VM has not mapped yet is `EFAULT`,
  even inside a valid region. Until that kernel gap closes, a client hands over only buffers it has
  touched — the musl shim reads one byte per page before every `read`/`write` (chunk 5, M15)
- `verify_grant` (`system/do_safecopy.rs`) checks, **in MINIX's order**: `okendpt` the granter;
  table registered + idx in range; the entry reads back (a walk miss is hidden as **`EPERM`, not
  `EFAULT`**, so a grantee cannot probe the granter's address space); `CPF_USED|CPF_VALID`; `seq`
  matches the id; requested access ⊆ flags; `who_to` == caller's *stored endpoint*; `offset + bytes
  <= len`. Keep that order
- `CPF_DIRECT` resolves the memory to the granter; `CPF_MAGIC` resolves it to `who_from` and
  **additionally requires the granter's `Priv::flags & SYS_PROC`** (minix.rs's stand-in for MINIX's
  hardcoded VFS/MIB list); `CPF_INDIRECT` is a documented `EINVAL`
- `SYS_COPY` is the same engine with no grant — `resolve_target` on both endpoints (`SELF` works),
  `k_call_mask` is the only gate, the `do_vmctl` trust stance
- All three route from the **target-taking `match`** in `kernel_call_dispatch`, `SYS_SETGRANT`
  included: it is caller-local in effect but needs `&mut Priv`, which `dispatch_caller_local` cannot
  hand out. It also **rejects a shared priv slot** (`proc_nr != Some(caller)` → `EPERM`) — one table
  address cannot describe several processes' memory
- **Both `do_exit` and `do_exec`** clear a dedicated slot's registration: exit so a recycled slot
  cannot inherit a stale table address, exec because the registered VA describes the image being
  discarded while the privilege slot survives
- A server that holds `SYS_COPY`/`SYS_SAFECOPY` and serves clients that do not must take the
  **granter from the kernel-stamped `m_source`, never from the payload** — a caller-supplied granter
  endpoint turns that server into a confused deputy, aiming a privileged cross-AS copy wherever the
  caller points. Apply it to **every** grant-id-carrying request
- Byte buffers use `kernel-shared::message::user_range_ok` (no alignment requirement), unlike
  `user_va_ok`, which stays right for the 8-aligned grant table. The client-side `GrantPool` lives
  in `server-rt`; see [`servers-and-drivers.md`](./servers-and-drivers.md)

## Device memory

(slice 5.3, D1 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

- **The kernel maps its own devices, and a new one needs a row.** Limine maps no device (base
  revision 6; revision 2's `[0, 4 GiB)` map went with pre-Phase-7 chunk 11). `kmmio::init` — the
  first statement of `kmain`, before the UART — installs the rows of `kmmio::WINDOWS` (PL011, GICD,
  GICR, the virtio-mmio slots) into Limine's TTBR1 tree at `hhdm + phys`, as 4 KiB Device pages, EL1
  read-write, never executable. **Kernel code that touches a device not in that table takes a
  translation fault**, and so does any stray access below RAM: add the row, built from the driver
  module's own constant. It **fills invalid slots only** — a block or a valid entry in the way is a
  refusal (a panic once the UART is up), never an overwrite, which is why it owes no TLBI. It may
  not allocate or print: tables come from a six-page pool in `.bss` (four used on `virt`), so a row
  in a 2 MiB region no existing row shares costs a pool page. A device only a *driver* touches gets
  no row; that is `[devmap]`, the driver's own TTBR0 mapping
- **Device memory comes from reading `MAIR_EL1`, never writing it:** writing byte *i* retroactively
  retypes every live mapping using `AttrIndx=i`, including Limine's TTBR1 kernel/HHDM mappings (base
  revision 6 names the indices Limine uses, 0 and 1, so the rule is now a choice, not a necessity —
  reading is still enough). `mmu::find_device_attr_idx` — called by `kmmio::init` for the kernel's
  pages and again by `mmu::init_device_attr_idx` (once, from `userland_bootstrap`, before any
  driver's device mapping), with the same answer — scans bytes **1..8** for `0x04` (Device-nGnRE,
  preferred) else `0x00` (nGnRnE) — sufficient because an *unprogrammed* MAIR byte reads `0x00`,
  which is itself a valid MMIO encoding, so "already Device" and "unused" coincide. Only those two
  qualify: nGRE would gather two `DR` stores into one lost character, GRE would let the `DR` store
  pass the `FR` poll. `[mair] device attr_idx=… byte=…` is **forensic, not a boot marker**
  (firmware-dependent)
- `Prot` has a third field, `device` (+ `Prot::DEVICE_RW`), which is a compile error at every struct
  literal — the point. `do_vmctl`'s `pt_map` answers `device: false` **permanently**, because D1
  rejected a VM-mediated `VMCTL_MAP_PHYS`, and slice 6.2 did not reopen it: the virtio drivers'
  register pages are also pre-mapped by the kernel, or not mapped at all (`SYS_DEVIO`; see
  [Virtio devices and the DMA window](#virtio-devices-and-the-dma-window))
- `pte_prot` decodes `device` **statelessly** (`pte_attr_idx_of(pte) != ATTR_IDX_NORMAL`), sound
  because the kernel emits only two indices and byte 0 is pinned Normal-WB (`const _: () =
  assert!(ATTR_IDX_NORMAL == 0)`)
- The **total invariant** is `map_page_in`'s pair of asserts against `mm::is_usable_pa`:
  `prot.device ⇒ ¬RAM` and `¬prot.device ⇒ RAM`, so every leaf is provably `(RAM ∧ ¬device)` or
  `(device ∧ ¬RAM)` — the lemma that makes `if !prot.device { free_frame(…) }` sound in the **five**
  leaf sweeps: `do_exit::teardown_addrspace`, `do_fork::copy_addrspace`'s copy loop *and* its OOM
  unwind, `do_vmctl::pt_unmap`, and `userland::destroy_addrspace_with_leaves`. `free_frame` keeps
  its loud out-of-range assert deliberately — a silent skip would demote a forged-PA/double-free
  into an untraceable leak
- Fork **re-maps** a device leaf rather than copying it (MMIO is shared, and a `memcpy` through the
  HHDM would read side-effecting registers into RAM, or fault where the kernel maps no such device),
  and `mm::uaccess::resolve_copyable` rejects a device leaf as copy source *or* destination
  (`EFAULT`)
- `teardown_addrspace` is `pub(crate)` (and `system::do_exit` a `pub(crate) mod`) returning `(freed,
  devs)` — hence `devs=` on `[ksys SYS_EXIT]` — for `userland::device_teardown_selftest`, which is
  **load-bearing, not decoration**: TTY never exits, so the device arm would otherwise be dead code
  on a live landmine whose failure is a *kernel panic*. It runs unconditionally at boot (with the
  demo stubs or without) and asserts **both** counts, `[devmap] selftest ok freed=0 devs=1` — a
  guard skipping every leaf gives `devs=0`. Keep it unconditional
- The device VA map lives in `kernel-shared/src/uspace.rs`: `USER_DEVICE_WINDOW_BASE = 0x4000_0000`
  (one whole L1 slot), `USER_DEVICE_WINDOW_SIZE = 16 MiB`, `TTY_UART_VA` = page 0. For what kind of
  ABI that module is, see [`abi.md`](./abi.md)
- TTY's pre-map lives in `load_boot_server` gated on `nr == TTY_PROC_NR` (since slice 6.7 that arm
  maps two things, the UART page and [the framebuffer](#the-framebuffer-window) — device for a
  firmware one, normal for the GPU surface), **deliberately not in `load_exec_image`** (shared with
  `do_exec`, so every exec'd binary would inherit a device window — and conversely a proc that
  exec'd would *lose* its window, which is why `do_exec` drops the device count). **No TLB
  maintenance**, because the AS was built moments ago and never installed in TTBR0 (a recycled ASID
  is clean — `teardown_addrspace` flushes before `free_asid`) and `switch_ttbr0_with_asid` already
  issues `isb; tlbi aside1; dsb ish; isb` on TTY's first schedule — the same reasoning the stack
  mapping in `load_exec_image` relies on. Do not diverge
- PL011 register offsets are duplicated between the kernel and `drivers/tty`, deliberately; that
  rule lives in [`servers-and-drivers.md`](./servers-and-drivers.md)

## The retired ramdisk window and selector 64

<a id="the-ramdisk-window"></a>

(slice 5.7, D3 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md); retired in pre-Phase-7 chunk
9 — see
[the design](../superpowers/specs/2026-12-25-ramdisk-retirement-design.md#r3-the-abi-names-go-the-number-and-the-address-stay-retired))

- **The L1 slot at `0x8000_0000` is retired, not free.** It held the ramdisk window: the kernel
  copied the boot archive's root image into frames mapped there in `memory`. The mapping, its arm in
  `load_boot_server` and `uspace::RAMDISK_*` are gone; `uspace.rs` keeps the slot as a private
  `RETIRED_SLOT_BASE` / `_SIZE` with asserts that keep every live window out of it. **Do not place a
  window there** — the windows above it must not move, and a binary built against the old map must
  never find something else at that VA
- **`SYS_GETINFO` selector 64 is retired, not free.** It was `GET_RAMDISK`. The kernel answers it
  `EINVAL`, as any selector it does not know; `callnr.rs` keeps the number as a private
  `RETIRED_GETINFO_SELECTOR` asserted unequal to every live selector, and it keeps its row in
  `every_getinfo_selector_is_pairwise_distinct`. A new selector takes the next number above the
  latest. **A kernel that answers 64 again fails no host test and no boot marker** (chunk 9's
  mutation moved nothing: no process asks for it, and the kernel is never host-built). The asserts
  hold the number against *reuse by a new selector* only; the arm's absence is held by review. A
  start-up probe requiring `EINVAL` for 64 would close the gap and has not been written
- **The device window stays the lowest kernel-owned window**: `region::REGION_LIMIT` derives from
  its base, so VM needs **no edit** when a window is added above it. `uspace.rs` asserts the device
  window's end against the retired slot and both live windows. That also makes every window's
  separation from each *process* VA **transitive**, which is why `userland.rs`'s VA-collision block
  needs no new entries — say so when adding a window, or someone adds six redundant asserts
- **A kernel pre-map `.expect()`s every step.** A `let _ = map_page_in(..)` turns a non-advancing
  loop into a one-page mapping with leaked frames instead of an `AlreadyMapped` panic. The rule was
  the ramdisk arm's; the framebuffer and DMA arms carry it now

## Virtio devices and the DMA window

(slice 6.2 — design in
[`2026-11-09-driver-rt-design.md`](../superpowers/specs/2026-11-09-driver-rt-design.md))

- **The kernel probes; a driver never does.** `virtio_mmio::probe` runs in `userland_bootstrap`
  before the first boot module loads and before `device_teardown_selftest`, the first caller of
  `free_frame`. It reads `MagicValue`, `Version`, `DeviceID` of QEMU's 32 transports (base
  `0x0A00_0000`, stride `0x200`, INTID `48 + slot`) and the decision is the pure
  `kernel-shared::virtio::assign` — the standing carve-out for predicates the kernel crate cannot
  host-test. Its rules, in the order the code applies them: a device no driver serves is reported
  and left alone; so is one whose driver has no boot module; of the rest, the lowest slot wins a
  `DeviceID` and a later one is a duplicate; and **an assigned device alone in its 4 KiB page gets
  `Access::Mmio`, one whose page holds any other *present* device gets `Access::Devio`** — its page
  is mapped to nobody, and its driver reaches its own 0x200-byte slot only through `SYS_DEVIO`.
  Presence decides, not claim: a duplicate, module-less or driverless page-mate still makes its
  neighbour devio, because a driver must reach one device's registers and no other's. (Until slice
  6.10 such a page assigned **neither** device and the probe printed a refusal; G2 of
  [`2026-12-06-virtio-gpu-design.md`](../superpowers/specs/2026-12-06-virtio-gpu-design.md) replaced
  the refusal with devio, and the `SharedPage` verdict is gone)
- **The probe prints, and its lines are markers.** One `[virtio] slot=… pa=… id=… ver=… drv=<name>`
  line per assigned device, ending ` access=devio` for a devio one, and `skip=no-driver |
  skip=no-module for=<n> | skip=duplicate for=<n>` for the unassigned. `[virtio] refuse` no longer
  exists and stays in `tests/qemu-boot.forbidden`, which catches a stale kernel. The kernel does
  **not** judge `Version`: the transport refuses a legacy device, so the refusal line can name the
  QEMU flag
- **The arm in `load_boot_server`** (beside TTY's, with the same four answers — not in
  `load_exec_image`, no TLB or cache maintenance, every step `.expect()`s) maps the register page
  `Prot::DEVICE_RW` at `uspace::VIRTIO_MMIO_PAGE_VA` **for an MMIO assignment only**, maps the DMA
  run `Prot::RW_DATA` at `DMA_VA`, and pushes the assignment's one INTID onto `Priv::irqs`: **the
  allow-list is exactly one line long** (I4: it follows the device), and a driver with no device has
  an empty list. It logs `[devmap] <name> va=… pa=… intid=…` for a mapped device and `[dma] <name>
  va=… pages=… pa=…` for every assigned one
- **`SYS_DEVIO` (`KERNEL_CALL + 18`, slice 6.10) is the only way to a devio device's registers.**
  One register access per call, inside the caller's own slot; the rules are the pure, host-tested
  `kernel-shared::virtio::devio_check` — no `Access::Devio` assignment → **`EPERM`** (a mapped
  driver has its page and needs no second door); width 4 needs `offset % 4 == 0 && offset < 0x200`,
  width 1 needs `0x100 <= offset < 0x200` (configuration space, the only place virtio permits a byte
  access); any other op, width or offset → **`EINVAL`**. `system/do_devio.rs` performs the admitted
  access at the slot's HHDM address (Device memory, `kmmio`'s `virtio-mmio` window), volatile, at
  exactly the checked width, and **issues `dsb st` before every write — before the store, not
  after** — so ring stores the driver made through its Normal mapping reach the device before a
  `QueueNotify` does (`Transport::notify`'s promise). Keep any new rule in `devio_check`, not in the
  kernel file
- **The `SYS_DEVIO` bit is in the five virtio driver rows' `k_call_mask` only.** `populate_priv`
  fills every `SRV_T` row with the full mask and then clears `SYS_DEVIO` from every row that is not
  a virtio slot, so any other server hears `ECALLDENIED` before `devio_check` runs. **No `SRV_T` row
  holds the full kernel-call mask any more**; "every server gets every call" is now "every call but
  `SYS_DEVIO`". A new device-touching call gated to one class of driver is cleared the same way
- **The devio access goes through a Device mapping**, as the probe's reads, the PL011's writes and
  the GIC's do: `kmmio` maps all of them (pre-Phase-7 chunk 11, which paid 6.10's cacheable-alias
  debt). The windows are QEMU `virt`'s addresses, as the driver modules' constants are; a hardware
  port changes the constants and the table follows
- **The boundaries are bug containment, not isolation.** There is no IOMMU on QEMU `virt` here, so a
  driver with a `DRIVER_OK` queue writes raw physical addresses the device will DMA to: it can make
  its device read or write any guest-physical page. A virtio driver is in the TCB for memory
  integrity, and the five driver rows hold every kernel call (every other `SRV_T` row holds every
  call but `SYS_DEVIO`). Do not cite the one-page mapping, the one-slot devio bound, the one-entry
  allow-list or the DMA window as a security boundary
- **The DMA window is a kernel-owned window in the L1 slot at 3 GiB**: `DMA_WINDOW_BASE =
  0xC000_0000` (one L1 slot, 1 MiB), above the retired slot, so VM needs no edit; the same family of
  geometry asserts as the device window plus `RETIRED_SLOT_BASE + RETIRED_SLOT_SIZE <=
  DMA_WINDOW_BASE`. `mm::frame::reserve_contiguous(pages)` bumps one region's `next_free_pa` — never
  the free list, never across a region — and zeroes the frames; contiguity is true by construction.
  The run is `DMA_RUN_PAGES` (16) for every assigned driver, reserved in the probe step so H3's
  "before the first `free_frame`" holds. The kernel stamps its first eight bytes with `pa ^
  DMA_COOKIE`; the driver checks and zeroes it
- **The run is never freed, and three guards make that true.** `teardown_addrspace` and
  `VMCTL_PT_UNMAP` free every non-device leaf, so a driver that exits, execs, or has a DMA page
  unmapped would hand a frame back while the device may still write to it. `do_exit` and `do_exec`
  `assert!` that the process has no `virtio_mmio::assignment` (a halt, with a message naming the
  missing device-reset path); `do_vmctl::pt_unmap` answers **`EPERM`** for a vaddr inside the DMA
  window of an assigned process (VM can be told no). Keyed on the proc number, not inside
  `teardown_addrspace`, which has none and also runs on scratch spaces. **Debt, to pay together:** a
  device-reset path (`Status` written 0 before the run is freed) so a virtio driver can exit or
  exec, which removes the three guards; and `do_fork` of an assigned driver, which would share the
  register page with a child holding no assignment (unreachable today)
- **Two `SYS_GETINFO` selectors** report the assignment: `GET_VIRTIO_MMIO = 65` (register base VA,
  INTID, transport slot, and since slice 6.10 the access: 0 MMIO, 1 devio with VA 0) and `GET_DMA =
  66` (VA, PA, length). Both are **gated on the caller being one of the five virtio driver slots →
  `EPERM`** (`virtio_driver_index`), and answer `ENOENT` to a driver slot with no assignment — the
  driver's "no device", not an error. Each gate is probed separately by TTY's `getinfo.deny` battery
  (TTY is not a virtio driver). Neither is emitted into the generated C headers
  ([`abi.md`](./abi.md))

## The framebuffer window

(slice 6.7 — design in
[`2026-11-26-framebuffer-console-design.md`](../superpowers/specs/2026-11-26-framebuffer-console-design.md))

- **The kernel decides once, and never draws.** `limine::framebuffer()` reads the *first*
  framebuffer of Limine's response (request revision 0; no resolution is asked for) and the decision
  is the pure `kernel-shared::framebuffer::validate` — the standing carve-out for logic the kernel
  crate cannot host-test, like `virtio::assign`. `arch::aarch64::framebuffer` holds the accepted
  record in a static of the usual shape (`UnsafeCell` newtype, written once by `init` during
  single-threaded boot, read-only after), and its consumers — the allocator seed, the loader's TTY
  arm, `GET_FRAMEBUFFER` and, since slice 6.10, `GET_SCANOUT` — all read that one copy, so the range
  carved, the range mapped and the geometry reported cannot disagree. Add a consumer the same way;
  do not re-read Limine
- **The record has two sources (slice 6.10, G5).** `Accepted { fb, source }`: `FbSource::Firmware`
  for Limine's, or `FbSource::Gpu` for the **GPU surface**, which `gpu_surface_after_probe`
  allocates when **no firmware framebuffer was accepted** (none reported, or one refused) **and the
  probe assigned `vgpu`**: `GPU_SURFACE_PAGES` (469) frames by `reserve_contiguous` — the DMA runs'
  allocator, never freed, zeroed — at the fixed mode `GPU_SURFACE_WIDTH`×`GPU_SURFACE_HEIGHT`
  (800×600), pitch 3200, `r=16 g=8 b=0`, `ramfb`'s measured mode, so every geometry marker holds on
  either display. It runs in `userland_bootstrap` after the probe (it needs its verdict) and before
  `device_teardown_selftest`'s first `free_frame`, and prints `[fb] gpu …` or `[fb] none`. The
  geometry is checked by the same `validate` rules through
  `kernel-shared::framebuffer::gpu_surface`, host-tested. A firmware framebuffer, when accepted,
  always wins
- **`framebuffer::init()` runs before `mm::init_from_limine_memmap`, and nothing between them
  allocates.** The allocator is seeded *around* the accepted range; in the other order a frame
  already handed out could be part of the screen. `init` only follows Limine's pointers. The `[fb]
  ok` / `[fb] FAIL` line is printed after the seed, not at the decision, because it reports how many
  pages the seed removed; with no firmware framebuffer accepted, the boot's last `[fb]` word waits
  for the probe. Whoever adds an early allocation to `kmain` puts it below the seed
- **The carve is `kernel-shared::memrange::subtract`, applied to every `MEMMAP_USABLE` entry.** One
  entry minus the hole is zero, one or two regions; a split takes a second `MAX_REGIONS` slot and
  running out panics with the existing message. The hole is `Framebuffer::range()` — the physical
  range rounded outward to whole pages — and the seed `assert!`s it non-empty and 4 KiB-aligned,
  because `subtract` treats a malformed hole as "remove nothing", which would silently leave the
  screen's frames allocatable. **No boot proves the carve**: QEMU's memory map reports `ramfb`'s
  framebuffer as its own kind, so the call removes nothing and the line reads `usable=0`. The call
  is *reached* by one CI boot — the `MINIXRS_FB=ramfb` one, since pre-Phase-7 chunk 9, whose marker
  set requires `usable=0` (from slice 6.10 until then no checked boot had a firmware framebuffer at
  all) — and a non-zero value there would be the first machine that puts the framebuffer inside
  usable RAM. The arithmetic is host-tested in `memrange`; the call is held by reading
- **The mapping class follows the source.** `load_boot_server`'s TTY arm maps `fb.pages` —
  `ceil(pitch * height / 4096)` — pages at `uspace::FB_VA`, with the same four answers as the other
  arms (not in `load_exec_image`, no TLB maintenance, no cache maintenance — the kernel never reads
  or writes these pages after the surface's zeroing — and every step `.expect()`s):
  - **a firmware framebuffer is `Prot::DEVICE_RW`, whatever the memory map calls the range** (phase
    decision H9). `map_page_in`'s device ⇒ ¬RAM assert holds by construction rather than by luck:
    the range mapped is the range the seed subtracted. As device leaves the pages are skipped by all
    five leaf sweeps and never reach `free_frame`. The last page may run past the framebuffer's
    final byte;
  - **the GPU surface is `Prot::RW_DATA`**, normal memory (G5): it is RAM, and the ¬device ⇒ RAM
    half of the same invariant forbids mapping it device. So, unlike a firmware framebuffer, **its
    leaves are freed by any leaf sweep** — TTY never exits, so none runs, but nothing guards it the
    way `do_exit`/`do_exec`/`pt_unmap` guard a DMA run (debt, paid with the DMA runs' device-reset
    path). Do not "fix" the mapping to `DEVICE_RW`: `map_page_in`'s assert is predicted to halt the
    boot (6.10's mutation 8). Bounding stores to the screen is TTY's job either way
    ([`servers-and-drivers.md`](./servers-and-drivers.md#ttys-screen-a-library-half-and-stores-only)),
    and its aligned 32-bit volatile stores are correct on both
- **It is the highest kernel-owned window**: `FB_WINDOW_BASE = 0x1_0000_0000` (one L1 slot, 16 MiB),
  above the DMA window, so `USER_REGION_LIMIT` does not move and VM needs no edit. `uspace.rs`
  asserts **all six pairs** of a four-row table disjoint through `windows_disjoint` — the three live
  windows and the retired slot at 2 GiB, in the row the ramdisk window had — instead of each window
  against its neighbour, and a host test sweeps the same table. A new window adds a row to that test
  and its pairs to the `const _` block — a window placed *between* two others can satisfy one
  neighbour's assert and still overlap the other
- **`GET_FRAMEBUFFER = 67` is gated on `caller.nr == TTY_PROC_NR` → `EPERM`**, answers from the one
  record — so its `source` byte (offset 24, slice 6.10: 0 firmware, 1 GPU) is the record's — and
  answers `ENOENT` when there is no record — TTY's "serial-only", not an error. **The loader's arm
  and this gate must name the same process**: too narrow and TTY is serial-only beside a mapped
  screen (`[diag tty] fb none rc=-1`, forbidden), too wide and a process is told about a VA it does
  not have mapped. **One process probes the too-wide direction, and only for the virtio slots**:
  since slice 6.9 `vnet` asks for 67 at start-up and requires `EPERM` (`[diag vnet] getinfo.deny ok
  n=2`, which since slice 6.10 counts `GET_SCANOUT` too), so a gate wide enough to admit slot 14 —
  every virtio driver, as 6.9's mutation 8 opened it — prints `[diag vnet] getinfo.deny FAIL case=0
  rc=0`; `vgpu`'s own battery asks for 67 as well. TTY's own battery asks for the two virtio
  selectors only, so a gate opened to some other single process still moves no marker. The reply's
  layout and why it is not in the C headers are in
  [`abi.md`](./abi.md#sys_getinfo-selectors-held-back-from-c)
- **`GET_SCANOUT = 68` (slice 6.10) is gated on `caller.nr == VGPU_PROC_NR` → `EPERM`** — it
  discloses a physical address — and answers `ENOENT` unless the record's source is the GPU. `vgpu`
  never maps the surface; it only names the PA to its device. `vnet`'s battery is its too-wide probe
- **The lines.** `[fb] ok w=… h=… pitch=… r=… g=… b=… usable=… pa=…` or `[fb] FAIL <token>` for a
  framebuffer Limine reported (after the seed); `[fb] gpu w=… h=… pitch=… r=… g=… b=… pages=… pa=…`
  or `[fb] none` when none was accepted (after the probe) — so a boot prints one line, or `FAIL`
  then `gpu` for a refused firmware framebuffer beside a GPU, which no recorded boot reaches; and
  `[devmap] tty fb va=… pages=… pa=…` when one was mapped. The tokens are `validate`'s nine, in the
  order it tests them — `bpp`, `model`, `mask-size`, `shift`, `size`, `pitch`, `address`, `align`,
  `window` — plus `pointer` for a null array or first entry, and `address` again when there is no
  HHDM response to judge an address by (`validate` given a zero offset would pass every address, so
  it is not called). `address` also covers a range whose page-rounded end passes
  `framebuffer::PA_LIMIT`, 2^48: a page descriptor holds 48 bits of physical address and
  `map_page_in` masks the rest away, so such a page would be mapped somewhere else with no assert
  firing (found by the whole-branch review). Which of these are markers is in
  [`testing-and-markers.md`](./testing-and-markers.md#markers)

## `exec` — the kernel call

(slice 4.7 — see [phase-4-servers.md](../plans/phase-4-servers.md))

- **exec is done *to* the caller** (POSIX shape), so `SYS_EXEC` names the proc as its **target** and
  lives in the **target-taking `match`** in `kernel_call_dispatch`, beside `SYS_FORK` — not in the
  caller-local arm
- `do_exec` **rejects `SELF` and a self-target** — the active-TTBR0 teardown hazard, the `do_exit`
  stance
- `do_exec` gates the target exactly like `do_fork`'s parent: a clean `RTS_RECEIVING` receiver. It
  then builds the new AS, resets the frame (`ArchRegisterFrame::EMPTY` + `elr_el1` / `sp_el0` /
  `spsr_el1 = STUB_SPSR_EL0`), swaps `(ttbr0_pa, asid)`, tears down the **old** image via
  `do_exit::teardown_addrspace` (safe, because target ≠ caller), and — since slice 7.1 — leaves it
  **held**, not resumed (next bullet)
- **A successful `SYS_EXEC` leaves its target frozen on `RTS_NO_PRIV`; the caller releases it**
  (slice 7.1, X8 — see [the design](../superpowers/specs/2026-12-26-descriptor-model-design.md)).
  `do_exec` ends with `sched::rts_set(RTS_NO_PRIV)` and **then** `sched::rts_unset(RTS_RECEIVING)`,
  and the order is the whole mechanism: `rts_unset` enqueues when the *last* block bit clears, so
  with the freeze already on the target stays off the run queue. The other way round it would be
  enqueued and then frozen — on the queue with a block bit. `rts_set` has nothing to dequeue,
  because the gate above established the target is a blocked receiver. The release is the call a
  forked child already gets, `SYS_PRIVCTL(PRIVCTL_SET_USER)`, and once the boot loader is done
  nothing else clears the bit. Rules that go with it:
  - **Why it exists: a race, not tidiness.** PM has two things to do between "the exec can no longer
    fail" and "the new image runs" — `VFS_PM_EXEC` (close-on-exec) and `VM_EXEC` (the old regions).
    Every refusal is made inside `SYS_EXEC`, so neither can go before it; and while the same call
    also made the target runnable, a forked process — which runs in the servers' own priority band —
    could run its new image before a preempted PM reached its next send, holding descriptors it was
    never meant to have. **A kernel call that hands a server a process to finish building must not
    also make that process runnable.**
  - **A target that is never released never runs, and keeps its slot.** Removing PM's release stops
    a boot at its first exec: the log ends after `SYS_EXEC target=20 name=battery` and seventy-two
    markers go missing (7.1's mutation). PM therefore ends a process whose release is refused
    ([`servers-and-drivers.md`](./servers-and-drivers.md#handle_exec-nothing-is-told-before-sys_exec-and-nothing-runs-before-the-release)).
  - **The release is unconditional about privilege**: `do_privctl` writes `USER_PRIV_ID` over
    whatever `priv_id` the target had. For every process that execs today that changes nothing —
    they are `init` and its descendants, already on the shared slot. A process on a *dedicated* slot
    that exec'd through PM would come out demoted to USER with its old slot still populated; whoever
    first execs a server or a driver owns a subcode that gives it a privilege of its own.
  - **The `[ksys SYS_PRIVCTL]` trace head is shared by fork and exec releases** (one count,
    `PRIVCTL_TRACE_HEAD`), and no marker names a line of it. A marker that did would have to be
    recomputed like the fork-cycle lines.
- **The per-process frame carries more than the integer registers.** `ArchRegisterFrame` (816 B)
  holds x0–x30, `SP_EL0`, `ELR_EL1`, `SPSR_EL1`, the user thread pointer `TPIDR_EL0` (musl's
  `__set_thread_area` writes it directly) and the FP/SIMD state — `q0`–`q31`, `FPCR`, `FPSR`. Both
  entry stubs (`trap.S`, `interrupt.S`) save all of it on **every** EL0 entry and
  `el1_return_to_user` restores it; the `REGS_*_OFFSET` consts are mirrored as `.equ`s in the
  assembly and pinned by `offset_of!` asserts. Without them two C programs alive at once share one
  thread pointer and one vector file, which corrupts `errno` and any value a vectorised loop holds
  across a page fault. The frame is the first field of `Proc`, and `Proc::EMPTY` is non-zero, so the
  proc table sits in `.data` rather than `.bss` — growing the frame grew the kernel image by about
  531 KiB (~543 KB). Eager save is the cheap fix; lazy FP switching is deferred (see
  [`phase-6-prep.md`](../plans/phase-6-prep.md)). `do_exec` resets the frame to `EMPTY`, so a fresh
  image starts with a zero thread pointer and zeroed vectors; `do_fork` copies the whole frame.
- **`SYS_EXEC` itself preserves pid, priv slot and scheduler** — the kernel call writes none of
  them. What the process has once it *runs* is another matter for the priv slot: PM's release,
  `SYS_PRIVCTL(PRIVCTL_SET_USER)`, then writes the USER privilege over it unconditionally (the
  release bullet above), which changes nothing for any process that execs today. The target gets
  **no reply on success** — it starts at the new entry once released — and an errno reply on
  failure, which is why PM's `handle_exec` replies only on `rc != OK`
- `userland::load_exec_image` is factored out of `load_boot_server` (`AddrSpace::new` +
  `elf::load_into` + `USER_STACK_PAGES` RW stack pages at `uspace::USER_STACK_BASE` + `alloc_asid`,
  `mem::forget` the tree) and **cleans up on OOM** via `destroy_addrspace_with_leaves` — the
  `do_fork` `copy_addrspace` no-leak contract. Keep both halves when editing it

## `exec` — the initial stack

(slice 5.5, D13 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md); the argument block is
pre-Phase-7 chunk 8 — see [the spec](../superpowers/specs/2026-12-23-processes-from-c-design.md))

- `SYS_EXEC` does not merely point `sp_el0` at `uspace::USER_STACK_TOP` — it builds the **Linux/SysV
  initial frame** there first (`[argc][argv…][NULL][envp…][NULL][auxv pairs][AT_NULL]`, then the
  strings directly above the auxv, then zero padding up to the stack top so `sp` is 16-aligned) so
  musl's crt/`__libc_start_main`/`__init_tls` run **unpatched**. The standing
  keep-the-musl-diff-minimal principle only holds if the *kernel* supplies the frame
- **`argc`, `argv` and `envp` come from the caller's argument block** (pre-Phase-7 chunk 8): `argc`
  NUL-terminated argument strings followed by `envc` NUL-terminated environment strings, no
  pointers, named by `EXEC_ARGS_ADDR_OFF` / `EXEC_ARGS_LEN_OFF` / `EXEC_ARGC_OFF` / `EXEC_ENVC_OFF`
  (`48..72`), which PM forwards unread from the `PM_EXEC` it is serving. **A zero length is the
  legacy frame** — `argc = 1`, `argv[0]` the name field, an empty `envp`, the other three fields not
  read — byte for byte what every exec got before blocks, which is what keeps `init`, the battery
  and the boot-module execs unchanged. A host test holds the recorded bytes; do not reorder the
  frame (the padding sits at the very top, *above* the strings, because that is the order the legacy
  frame already had)
- The byte layout lives in `kernel-shared/src/execstack.rs` (pure, zero `unsafe`, host-tested — the
  `user_va_ok`/`page_chunks` carve-out, since the kernel crate has no `#[cfg(test)]`), in two steps
  so the kernel needs **one** buffer and no staging copy: `plan_initial_stack` judges the counts and
  the length straight from the payload, reads nothing, and says where in the buffer the strings
  belong; `do_exec`'s `frame_from_block` copies the block to `buf[layout.strings()]`;
  `finish_initial_stack` validates the bytes where they lie and writes the vectors beneath them.
  `build_initial_stack` is the legacy frame — those two steps over the one-string block `argv0\0`.
  Every count and length is an untrusted process's, so all of the arithmetic there is checked
- **The block is read by the kernel, from the target's OLD address space, before the point of no
  return** (`copy_from_user_as(target.ttbr0_pa, …)`; the `ttbr0_pa` swap comes later). PM never
  holds the bytes. It is not a confused deputy: the address is read only in the address space of the
  call's target, and PM names as target the kernel-stamped `m_source` of the `PM_EXEC`. **That copy
  does not demand-fault** — a block in a page VM has not backed yet is `EFAULT` — which is why musl
  builds its block on the stack it is running on
- **One page bounds the whole frame.** `INITIAL_STACK_MAX` is 4096 (it was 256 while the frame held
  one name): `argc`, both vectors, the auxv, the strings and the padding. `do_exec` builds it in a
  `[u8; INITIAL_STACK_MAX]` local on the **kernel stack** — the 64 KiB asked of Limine, on which
  traps run — and installs it with `copy_to_user_as`, which is address-space-independent by design,
  so no new copy machinery and the TTBR0 need not be installed. `PM_EXEC_ARGS_MAX` is the same 4096
  and is tested first, so an over-long block is refused **unread**; because the vectors always cost
  something, a block near that size is `E2BIG` from the frame ceiling instead, and a mutation that
  removes only the block bound moves nothing
- **`FrameError` → errno** (`FrameError::errno`): `Invalid` → `EINVAL` (`argc < 1`, a negative
  `envc`, a block that does not end on a NUL or does not hold exactly `argc + envc` NULs, an empty
  legacy name); `TooBig` → `E2BIG` (a block past `PM_EXEC_ARGS_MAX`, a frame past
  `INITIAL_STACK_MAX`); `Caller` — the kernel's own half wrong, unreachable from user input — also
  `E2BIG`, which is what the pre-block builder's one failure answered. A block outside the user
  range is `EFAULT` from `user_range_ok`, and **a copy error is relayed verbatim**, both the read of
  the block and the write of the frame — never folded into `ENOMEM`: `EFAULT` there and a genuine
  allocation failure are different bugs
- **Every one of those refusals** runs `do_exit::teardown_addrspace` on the **fresh** image and
  returns **before the point of no return**, extending `load_exec_image`'s
  leave-the-target-on-its-old-image invariant rather than weakening it. The block is judged *after*
  `load_exec_image`, so when the image and the block are both bad the image's errno wins — and a
  probe of the block's refusals has to name an image that loads. The battery's `exec.deny` does (its
  eleven block probes, [`testing-and-markers.md`](./testing-and-markers.md#markers)): they are the
  only thing that runs this arm at boot, and the teardown is held by the last of them, the same
  refusal 256 times against 255 ASIDs
- **The `[exec] argc=… envc=…` line is sampled, with a second head.** `EXEC_TRACE_HEAD` (6) is spent
  on the boot's first six execs, none of which has a block; `EXEC_ARGS_TRACE_HEAD` (1) traces the
  first successful exec that *carries* one wherever it falls in the count — without it the `[exec]
  argc=4 envc=1` marker would be a line no boot prints. It is 1 on purpose: a shell execs with a
  block every time, and this must not become a line per command
- `elf::load_into` returns `LoadedElf { entry, phdr_va: Option<u64>, phnum, phentsize }`, `phdr_va`
  computed in the segment loop from the first `PT_LOAD` whose *file* range covers `[e_phoff,
  e_phoff + phnum*phentsize)`; `ExecImage` carries the three through
- Auxv order is **fixed by the caller** (`AT_PHDR`, `AT_PHNUM`, `AT_PHENT`, `AT_PAGESZ`), not
  Linux's incidental order, so the trace and the tests are deterministic. The `AT_*` values are the
  Linux/SysV ones and are deliberately **not** emitted by `gen-c-headers` — musl defines them itself
- **`AT_PHDR` needs a linker-script opt-in.** lld's default aarch64 `max-page-size` (64 KiB) puts
  PT_LOAD #0 at file offset `0x10000`, leaving `e_phoff = 64` in an unmapped prefix, so a reported
  VA would fault `__init_tls`. `userland/worker/user.ld` therefore takes the `FILEHDR PHDRS` idiom
  (`text PT_LOAD FILEHDR PHDRS FLAGS(5)` + `. = <base> + SIZEOF_HEADERS`), giving PT_LOAD #0 at
  offset `0x0` / vaddr `0x100000` — both still page-aligned, so the loader's strict checks are
  untouched; only the entry moves one page up. **Server `user.ld`s stay unchanged** (boot-loaded
  images keep `sp = uspace::USER_STACK_TOP` and never read an auxv). Any new exec'able binary that
  wants `AT_PHDR` must copy that idiom and be re-checked with `llvm-readobj --program-headers`

## `exec` from a filesystem

(slice 5.9, D6 — see [phase-5-musl-fs.md](../plans/phase-5-musl-fs.md))

- `SYS_EXEC` carries a **source selector** (`EXEC_SRC_OFF`, 0 invalid — the `SAFECOPY_*` convention)
  plus a grant triple, so one call number covers "a boot-archive module" and "the file VFS staged".
  `4..20` is the proc name in **both** forms, and `argv[0]` as well only when the call carries no
  argument block (see [the initial stack](#exec--the-initial-stack)); only where the image's bytes
  come from changes
- The loader reads through `boot_image::elf::ElfSource` — an **enum, not a `dyn` trait** (no vtable
  per header field) — with `Bytes(&[u8])` and `UserGrant { ttbr0_pa, va, len }`, the granted arm
  delegating to `copy_from_user_as`, so there is **no new copy machinery**; the per-page segment
  copy stays a single copy in both forms
- The grant is validated by `do_safecopy::verify_grant` (widened to `pub(super)`), **not a second
  copy of its eleven checks**, and the read completes **before the point of no return**, so a
  granted buffer that is not an ELF leaves the target on its old image
- `load_exec_image` takes an `ElfSource` and returns `Result<_, i32>`, ending the
  fold-everything-into-`ENOMEM` stance: `Map(OutOfMemory)` → `ENOMEM`, `Source` → `EFAULT`, else
  **`ENOEXEC`**. Keep the errnos distinct — a probe that stages a non-ELF and expects a refusal
  proves nothing without them
- **`kernel/build.rs`'s pack-time `scan_brand` cannot reach a file**, so the runtime scan is the
  only gate: `brand::scan_note_segment` is split out (pure, host-tested; `scan_brand` delegates) and
  the loader stages each `PT_NOTE` through a bounded stack buffer — a brand past `MAX_NOTE_BYTES` is
  not found, which is impossible for anything this repo's `user.ld` rule produces
- `p_memsz`/`e_phnum` are *input* rather than build output, so `kernel-shared::execimage` carries
  `MAX_PHNUM`, a **cumulative** `PageBudget` (per-segment checking misses a hundred
  reasonable-looking segments), and `segment_end` — all pure and host-tested, the standing rule for
  predicates `kernel/src/` cannot test
- **A leading `/` is `PM_EXEC`'s only discriminator** between a path and a module name (one field,
  because two can disagree; and it is already the FS band's rule). Module names and paths are
  therefore disjoint namespaces, so nothing resolving a *path* can name a boot-archive module
- **The process is named for the path's basename, never the path** — that single choice is what
  leaves `EXEC_NAME_LEN` and `PROC_NAME_LEN` untouched, and it survived arguments: a caller's own
  `argv` travels in the argument block, never in the name field. With no block the basename is
  `argv[0]` too, which is what `worker`'s `ARGV0_NAMES` set checks. That set is `worker` and the
  basename of every C program the sysroot-absent fallback packs `worker` under — one per row of
  `kernel/build.rs`'s `C_PROGRAMS` (`args` joined it in pre-Phase-7 chunk 7, `spawn` in chunk 8,
  `fds` in slice 7.1 — six names), and a row added without its name there makes the fallback boot
  print the forbidden `stack FAIL`
- **`server-rt::rd_name` cannot express a NUL-padded field's rules**: it reports "no NUL anywhere"
  and "a full-width name" identically, and those are `ENAMETOOLONG` and `EINVAL`. Take the payload's
  whole fixed-width field as **raw bytes** instead (PM's `path::parse` is the precedent), for every
  fixed-width inline field

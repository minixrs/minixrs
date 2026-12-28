# Servers

minix.rs keeps the microkernel tiny — IPC, scheduling, memory protection, and a small set of
privileged kernel calls — and runs every operating-system *service* as an ordinary user-space
process, exactly as MINIX 3 does. These **servers** talk to each other and to the kernel only
through message passing. A server never shares memory with a client; it acts on a request, replies,
and the kernel enforces who may talk to whom via per-process privilege bitmaps.

This chapter describes the servers as they run today: a common runtime (SEF), a name registry (DS),
a user-space scheduler (SCHED), a monitor (RS), the process manager (PM), the file-system switch
(VFS), the file system behind it (MFS), `init` (PID 1) — the first real user process — and the
battery, the program `init` starts, which proves the rest from user space and drives the whole
fork/exec/wait lifecycle through PM.

## Where servers live

Servers are freestanding `#![no_std]` / `#![no_main]` ELF binaries linked with their own `user.ld`
(page-aligned segments based at `0x0010_0000`) and branded with the minixrs ELF identity note, which
the kernel requires of every image it loads. The kernel's `build.rs` compiles each for the
`aarch64-unknown-minixrs` target and concatenates them into a single **MXBI archive** embedded in
the kernel image; the boot loader (`kernel/src/arch/aarch64/userland.rs`) walks the archive and
loads each module into the proc slot named by its record. Each server gets its own per-process
TTBR0, so they all share the same low load base with no collision.

A server has no `println`. Its behaviour is observed through kernel-side traces (`[ipc]`, `[ksys]`,
`[pf]`, `[alarm]`), and since slice 5.1 it can also emit a line itself through the kernel debug
channel — `server-rt`'s `diag_print` / `diag_fmt` issue a `SYS_DIAGCTL` carrying the text inline,
which the kernel prints prefixed with the caller's own name (`[diag vfs] …`). That is deliberately a
*debug* channel, not stdio: it exists to keep working while stdio itself is under construction. Real
console output arrives via the TTY driver (see [Drivers](../drivers/overview.md)) — slice 5.3 put
the first EL0-composed text on the serial line, and slice 5.4 puts a process's fd 1 and 2 on top of
it.

## Request-number ranges

Every server's request numbers occupy a distinct band below `NOTIFY_MESSAGE`, so a message type
unambiguously identifies both its server and its meaning (`kernel-shared/src/callnr.rs`,
const-asserted disjoint). The bands are listed — and rendered into the generated C header — in
ascending numeric order. VFS took `0x800` in slice 5.4, BDEV `0xA00` in 5.7, and the VFS↔FS band
`0x900` in 5.8 — which fills `0x700..0xC00` completely. A tenth band has no reserved slot left to
take; it has to find a home outside that span.

| Base            | Value   | Server / purpose                                                                                                            |
| --------------- | ------- | --------------------------------------------------------------------------------------------------------------------------- |
| `PM_RQ_BASE`    | `0x700` | PM: `PM_GETPID` / `FORK` / `EXIT` / `WAIT` / `EXEC` / `KILL`                                                                |
| `VFS_RQ_BASE`   | `0x800` | VFS: `VFS_WRITE` / `OPEN` / `READ` / `CLOSE` / `EXEC_STAGE` / `LSEEK` / `PM_EXIT` / `DUP` / `FCNTL` / `PM_FORK` / `PM_EXEC` |
| `FS_RQ_BASE`    | `0x900` | File systems: `FS_READSUPER` / `LOOKUP` / `READ` / `WRITE` / `CREATE` / `TRUNC` (MFS)                                       |
| `BDEV_RQ_BASE`  | `0xA00` | Block drivers: `BDEV_READ` / `BDEV_WRITE` (`virtio-blk`)                                                                    |
| `CDEV_RQ_BASE`  | `0xB00` | Character drivers: `CDEV_WRITE` / `CDEV_READ` (TTY, memory driver, virtio-console, virtio-input)                            |
| `VM_RQ_BASE`    | `0xC00` | VM: `VM_PAGEFAULT` / `BRK` / `MMAP` / `MUNMAP` / `FORK` / `EXEC`                                                            |
| `SEF_RQ_BASE`   | `0xD00` | SEF control messages (ping / signal / init)                                                                                 |
| `DS_RQ_BASE`    | `0xE00` | DS: `DS_PUBLISH` / `RETRIEVE` / `CHECK`                                                                                     |
| `SCHED_RQ_BASE` | `0xF00` | SCHED: `SCHEDULING_NO_QUANTUM` / `START` / `STOP` / `SET_NICE`                                                              |

## SEF: the server runtime

`server-rt` is minix.rs's small equivalent of MINIX 3's SEF (System Event Framework). A server calls
`sef_startup(SefConfig { init_fresh, signal_handler })`, which learns the server's own endpoint and
name from the kernel via `SYS_GETINFO(GET_WHOAMI)`, runs the optional `init_fresh` callback, and
returns a `Sef` handle. The main loop is then `loop { if sef.receive(&mut msg) != 0 { continue }
match msg.m_type { … } }`: `sef.receive` wraps `ipc_receive(ANY, …)` and transparently handles SEF
control traffic — an RS heartbeat ping, a `SEF_SIGNAL` from PM/RS, a `SEF_INIT` — so the server only
sees genuine application messages.

The classifier (`server-rt/src/classify.rs`, host-tested) gates each control event on the message's
*source*, not its type alone: an RS ping is only honored from RS, a signal only from a signal
manager, an init only from RS. A client holding a mere `ipc_to` bit to the server cannot spoof one.
`server-rt` is `#![forbid(unsafe_code)]` — callbacks travel in the config struct, not global state.
The `init_fresh` body most servers use is the shared `sef_publish_to_ds(name)` helper, which
registers the server in DS; the endpoint it registers is not an argument, because DS records the
kernel-stamped sender.

## DS: the name registry

Servers discover each other by name through **DS** (`servers/ds/`), a name→endpoint registry backed
by a static `[Entry; 16]` table (`servers/ds/src/registry.rs`; the pure `publish` / `retrieve` /
`check` helpers are host-tested). A `DS_PUBLISH` request carries a 16-byte NUL-padded name in
payload `0..16` and nothing else: the endpoint DS records is the kernel-stamped sender, so a server
can publish only itself. (An endpoint travels in payload `16..20` only in a `DS_RETRIEVE` reply.) DS
is the one server that *cannot* publish to itself over IPC — a SENDREC to itself before reaching its
receive loop would deadlock — so it seeds its own entry in-process during `ds_init`.

## SCHED: user-space scheduling

The kernel scheduler is **delegatable** rather than replaced. Each `Proc` carries a `scheduler`
endpoint; `NONE` (the boot default) means kernel-scheduled — the kernel refills the quantum and
rotates the run queue. A non-`NONE` value means the process is scheduled by a user-space server: on
quantum exhaustion the kernel dequeues it, leaves `RTS_NO_QUANTUM` set, and sends
`SCHEDULING_NO_QUANTUM` to its scheduler, which decides when to re-admit it via `SYS_SCHEDULE`.

**SCHED** (`servers/sched/`) is that scheduler. It claims a target with `SYS_SCHEDCTL` (setting
`scheduler = SCHED`), tracks it in a static `[SchedProc; NR_SERVED_PROCS]` policy table — 64 rows,
one per proc number PM, VM and VFS serve — (`servers/sched/src/policy.rs`, host-tested), and on each
`SCHEDULING_NO_QUANTUM` refreshes the quantum at a fixed managed band (`USER_Q = 8`, the boot-server
band, so a CPU-bound managed process round-robins instead of starving behind kernel-scheduled work).
SCHED itself and the kernel tasks stay `NONE` — a scheduler must not schedule itself.
`SCHEDULING_START` / `STOP` are the hooks PM drives during fork and exit; MINIX-style priority aging
is left for later.

## RS: the reincarnation server

**RS** (`servers/rs/`) is the system-process monitor and the root of the boot process tree. It arms
a periodic one-shot alarm (`SYS_SETALARM`, `ALARM_PERIOD = 100` ticks) and on each fire pings a
fixed peer set (DS/VM/SCHED/VFS/PM) with `ipc_notify`, tallying acknowledgements in a host-tested
monitor (`servers/rs/src/monitor.rs`). Peers acknowledge through the ordinary SEF ping path, so no
extra wiring is needed. Restart-on-crash is detect-only so far — RS counts unresponsive peers but
cannot yet re-exec them (exec of a fresh service image is future work). The alarm expiry arrives as
a kernel-originated `NOTIFY` from `CLOCK`, which RS distinguishes from its own SEF ping by keying on
`m_source == boot_endpoint(CLOCK)`.

## PM: the process manager

**PM** (`servers/pm/`) owns the POSIX process lifecycle. Its `mproc` table
(`servers/pm/src/mproc.rs`, host-tested) records one entry per process — pid, the parent's pid, a
generation-aware endpoint, the status of a zombie, the pid a blocked parent is waiting for, and
flags. Every decision PM takes — which child a `wait` reaps, what a signal does to its target, what
status the parent reads — is made there, in pure functions with no IPC; `main.rs` does the
messaging. Boot servers — and the demo stubs, in a build that has them — are seeded at init; forked
children are allocated from a pool (`[FORK_POOL_BASE, NR_MPROCS)`, slots 20 to 63: 44 of them) where
a slot's index is also the child's kernel proc number. A slot is not an identity — the next fork may
be handed it — and [Pids, parents and orphans](#pids-parents-and-orphans) has what is.

User processes drive their whole lifecycle through PM — the POSIX shape, *user → server, never user
→ kernel* (the shared user privilege opens `ipc_to` edges to PM, VFS and VM, and nothing else; the
VM edge is for `brk`/`mmap`, and VM answers `EPERM` to any non-PM caller of its PM-only requests):

- **`PM_GETPID`** replies with the caller's pid (`m_type` *is* the pid, MINIX result-is-pid), parent
  pid in the payload — one call serves both `getpid` and `getppid`.
- **`PM_FORK`** builds a child in a fixed, safety-critical order: allocate the `mproc` slot and the
  pid (a full pool, or a pid space with nothing free, is `EAGAIN` before anything is started),
  `SYS_FORK` (the kernel clones a *frozen* child — `RTS_RECEIVING | RTS_NO_PRIV`), `VM_FORK` (VM
  copies the parent's regions), `SCHEDULING_START`, `VFS_PM_FORK` (slice 7.1: VFS gives the child a
  copy of the parent's descriptor row — [the descriptor table](#the-descriptor-table)), then
  `SYS_PRIVCTL(PRIVCTL_SET_USER)` to release the freeze — and finally replies to *both* halves of
  the shared SENDREC (child sees `0`, parent sees the child pid: fork returns twice). Only PM's
  reply clears `RTS_RECEIVING`, so the child cannot run before its identity, memory, scheduling and
  descriptors are fully built. Any mid-fork failure rolls back every completed step, and the
  rollback grew with the step: a `VFS_PM_FORK` that VFS refuses stops SCHED, tears the child down
  and gives the parent VFS's errno, and a release the kernel refuses does the same and then sends
  `VFS_PM_EXIT` for the child, because by then VFS has filled a row for it.
- **`PM_EXEC`** replaces the caller's image with what its payload names, and a leading `/` is the
  discriminator. A path is staged by VFS ([Staging an executable](#staging-an-executable)) and PM
  hands the resulting grant to `SYS_EXEC`, so the kernel reads the ELF from the file system's bytes;
  a bare name is forwarded to `SYS_EXEC` as a boot-embedded module (`battery`, `worker`, `bigprog`).
  Either way there is no reply on success and the process is named for the path's basename. **The
  new image does not run when `SYS_EXEC` returns**: since slice 7.1 the kernel leaves it frozen on
  `RTS_NO_PRIV`, and PM does three things before it runs, in this order (`finish_exec`) —
  `VFS_PM_EXEC`, so VFS closes the descriptors marked close-on-exec; `VM_EXEC`, so VM forgets the
  old image's regions; and `SYS_PRIVCTL(PRIVCTL_SET_USER)`, the release, after which the process
  starts at its new entry. A refusal of either notification is a line (`[diag pm] vfs.exec FAIL`,
  `[diag pm] exec.vm FAIL`) and never stops the release, since a process that is never released
  never runs. A release the kernel refuses is `[diag pm] exec.release FAIL`, and PM then ends the
  process as if `SIGKILL` had — it has a new image and can never run it
  ([why the kernel holds it](../reference/syscalls.md#the-hold-after-sys_exec)). Since pre-Phase-7
  chunk 8 the request may also name an **argument block** in the caller's memory — the argument
  strings and then the environment strings, back to back — by address, length and two counts. PM is
  a courier for those four fields and nothing more: it forwards them to the kernel unread, and the
  kernel copies the block out of the caller's own address space and builds `argv` and `envp` over it
  ([the initial stack](../reference/syscalls.md#the-sys_exec-initial-stack)). A request without a
  block — a zero length — gets one argument, the basename, and an empty environment, which is what
  every exec got before.
- **`PM_EXIT`** ends the caller with its exit code ([below](#one-way-out)); the dead process gets no
  reply.
- **`PM_WAIT`** collects a child. The request names which — a pid, or `-1` or `0` for any child,
  there being no process groups — and option bits: `WNOHANG`, and `WUNTRACED` and `WCONTINUED`,
  which are accepted and do nothing because nothing ever stops. A matching zombie is reaped at once
  (reply its pid and status, free the slot). With a matching child still alive, `WNOHANG` answers 0
  and anything else suspends the parent — PM simply does not reply — until a child it is waiting for
  ends; the death of some *other* child does not wake it. No matching child at all is `ECHILD`, an
  unknown option bit `EINVAL`. A request with a zeroed payload is "any child, block", which is all
  `PM_WAIT` did before it read its payload. There is no asynchronous `SIGCHLD`: the zombie and the
  wait that reaps it are the only parent notification.
- **`PM_KILL`** (pre-Phase-7 chunk 8) sends a signal to a pid ([Signals](#signals)).

A request PM does not know is answered `ENOSYS` — every client reaches PM inside a `SENDREC`, and a
dropped request would block it for ever. (PM dropped them until chunk 8. DS, SCHED and RS still do:
no user process can reach any of the three.) A notification is not a request and is never answered;
PM takes it off ahead of the dispatch, so it cannot reach the `ENOSYS` arm and start two servers
answering each other. The grant demo's request, `PM_GRANT_TEST`, is VFS's alone, and anyone else who
sends it hears `EPERM`.

### One way out

A process ends in one of three ways — it calls `exit`, another process signals it, or the kernel
does — and all three run the same path in PM, `terminate`. (Slice 7.1 added a fourth caller that no
healthy boot reaches: an exec'd process the kernel refused to release.)

1. `SCHEDULING_STOP`, while the endpoint is still valid, so SCHED forgets the process however it
   died;
2. `SYS_EXIT` — the full teardown: address space freed, endpoint generation bumped, kernel slot
   freed. The kernel also takes the process off whatever it was blocked on, including a `PM_WAIT`
   that PM never answered;
3. and only if that succeeded: `VFS_PM_EXIT` so VFS empties the descriptor row, the `mproc` slot
   becomes a zombie carrying the status, the dead process's own children are settled
   ([below](#pids-parents-and-orphans)), and a parent blocked in a `wait` this child satisfies is
   answered on the spot — zombie, orphans, wake, in that order. PM reads VFS's answer (it discarded
   it until slice 7.1): anything but `OK` is `[diag pm] vfs.exit FAIL e=… rc=…`, a forbidden line,
   and the zombie and the wake follow all the same — the process is dead whatever VFS said. The one
   known cause is `ELOCKED`, from a process that dies while VFS is itself blocked sending to PM
   during start-up; nothing in a boot does.

**The status tells an exit from a death.** It is one 32-bit word in the layout the C `W*` macros
read: an exit code in bits 8..16 and nothing else for a process that called `exit`, the signal's
number in the low seven bits and nothing else for one a signal ended. `WIFEXITED` and `WIFSIGNALED`
in a C program, and `kernel-shared::wstatus::decode` in a Rust one, read the same word. Until chunk
8 a killed process was reaped with status 0 — indistinguishable from `exit(0)` — and a kill did not
wake a parent that was already waiting.

If the kernel refuses the `SYS_EXIT`, nothing in `mproc` changes: the process is still there, PM
prints `[diag pm] exit FAIL`. A `PM_KILL` caller hears the kernel's errno, and a kernel-raised
signal is acknowledged with `SYS_ENDKSIG`; a process whose own `PM_EXIT` was refused gets no reply
and stays blocked in the call, since there is nothing it could do with an answer. No healthy boot
produces one.

### Signals

PM is the signal manager for user processes, and there are **no handlers** — no `sigaction`, no
masks — yet: Phase 7's design adds handlers and job control. Until then a signal has only its
default disposition, with one departure from POSIX:

| Signals                                    | What PM does                    |
| ------------------------------------------ | ------------------------------- |
| `SIGCHLD`, `SIGURG`, `SIGWINCH`, `SIGCONT` | ignored, as POSIX defaults them |
| `SIGSTOP`, `SIGTSTP`, `SIGTTIN`, `SIGTTOU` | **ignored** — nothing can stop  |
| every other number below `NSIG` (32)       | terminates the target           |

Terminating on a stop signal would be wrong, and stopping is not built, so the four stop signals do
nothing. The signal numbers are the ones musl's `<signal.h>` gives them, because a C program's
`kill(pid, SIGTERM)` puts musl's number on the wire untranslated.

A signal reaches PM by one of two roads, and both consult that table.

**`PM_KILL(pid, sig)`**, from a user process. PM checks, in this order: a signal number outside
`0..NSIG` is `EINVAL`; a pid of 0 or below is `ESRCH` (it would name a process group, and there are
none); a pid no live process has — unknown, or a zombie's — is `ESRCH`; a boot server or `init` is
`EPERM`, whatever the signal. Then signal 0 is the probe: `OK`, nothing delivered. An ignored signal
is `OK` too. Anything else terminates the target through [the one way out](#one-way-out), and PM
replies `OK` afterwards — unless the caller killed itself, in which case there is nobody to reply
to. **There is no permission check between user processes**: there are no uids yet, so any user
process may signal any other.

**The kernel's queue**, for a signal a system process raises. The kernel half is a small trio
(`SYS_KILL` / `SYS_GETKSIG` / `SYS_ENDKSIG`): `SYS_KILL` records a bit in the target's
`Proc::sig_pending`, sets `RTS_SIGNALED | RTS_SIG_PENDING`, and wakes PM with a kernel-originated
`NOTIFY`. The one sender today is VM, for a page fault outside every region. PM drains the queue
with `SYS_GETKSIG` and disposes of each target exactly once: an ordinary process with a pending
signal that terminates goes through the one way out, its status naming the lowest such signal, and
everything else — a boot server or `init`, a process whose pending signals are all ignored — is
acknowledged with `SYS_ENDKSIG` and lives. `PM_KILL` does not take this road: PM terminates its
target directly.

### Pids, parents and orphans

A process is its **pid**. Its slot in `mproc` is where PM keeps it, and the same number is its
kernel proc number, but slots are recycled: the next fork takes the lowest free one in the pool.
Three rules follow from that (slice 7.2; until then each was the other way round).

**An entry names its parent by pid** (`MProc::parent`), never by slot. `getppid` answers the stored
pid; a process's children are the entries whose `parent` is its pid; and the wake at a death finds
the parent by looking for the *live* process with that pid. The caller of a request is still known
by its slot — that is what the kernel-stamped endpoint gives PM — so `wait` and `fork` start from
the caller's slot and read its pid there. A process forked into a dead parent's slot is therefore a
stranger to that parent's children: its `wait` is `ECHILD`. The seeded boot table is written the
same way — PM is pid 0 and its own parent, RS's parent is PM, every other boot server's and `init`'s
is RS, and the demo stubs' is `init`.

**A death settles the dead process's children** (`mproc::orphan_in`), because nobody is left who
could wait for them:

- a **live** child becomes `init`'s — its `parent` is set to pid 1. Nothing is woken for that: being
  handed a live child satisfies no `wait`. When the child later dies it is an ordinary zombie of
  `init`'s, and the wake answers an `init` blocked in `PM_WAIT`
  ([init reaps it and says so](#init-pid-1));
- a **zombie** child is freed on the spot. Its status is wanted by nobody, `init` is not made to
  collect it, and its slot is the next fork's.

So no entry is left naming a pid that is gone. `orphan_in` does nothing for a pid of 0 or below — 0
is PM's, and PM is RS's parent — and has no special case for `init` itself. Nothing ends `init`:
both kill roads refuse it and it never exits. But PM does not refuse a `PM_EXIT` from `init` or from
a boot server, and what `orphan_in(1)` would then do is what it does for any pid: free `init`'s
zombie children and leave its live ones with parent pid 1 — a zombie's pid, so nothing could ever
wait for them. Nothing sends that request.

**A fork's pid comes from a counter that only steps forward** (`Table::next_pid`, in the same static
as the entries). It starts one past the highest pid the boot table seeds — so a boot's first fork is
pid 16, or 20 when the demo stubs hold 16 to 19 — and each fork takes the next pid that no in-use
entry holds, live *or zombie* (a zombie's pid is still its parent's to wait for). Past `PID_MAX` (30
000, MINIX's `NR_PIDS`; PM-local, in no header) it wraps to 2, pids 0 and 1 being PM's and `init`'s
for good. The scan asks about each of the 29 999 pids of that cycle at most once, and a table of 64
entries cannot hold them all, so it always finds one; `fork` would answer `EAGAIN` if it did not.
The pid is taken before any kernel work, and a fork that then fails simply skips it.

What that buys: **the pid of a process that has been reaped is not the next fork's.** `kill` of it
is `ESRCH`, and stays `ESRCH` until the counter has come all the way round. (Until 7.2 a fork got
the highest pid in use plus one, so a reaped pid named a stranger at the very next fork.) POSIX also
forbids a new pid that is the id of a live process *group*; there are no groups until slice 7.8,
which owes that clause to the one predicate the scan asks, `pid_in_use_in`.

## VFS: the write, read, and exec-staging paths

**VFS** (`servers/vfs/`) turns a small integer into something you can read from or write to. Since
slice 5.4 it does the writing for real — an ordinary user process can `write(1, buf, len)` and see
bytes on the console — and since 5.8 it does the reading too, against a real filesystem served by
MFS.

### One request, one copy

```text
user ──VFS_WRITE{fd,buf,len}──► VFS ──CDEV_WRITE{minor,gid,len,off}──► driver
                                 │                                      │
                                 └── magic grant: caller's buf ──────────┘
                                         (kernel copies, once)
```

VFS resolves the descriptor, issues a **magic** (third-party) grant naming the *caller's* buffer
with the driver as grantee, and forwards the grant id. TTY and the virtio console driver safecopy
straight out of the caller's address space into their own buffers; the memory driver's `/dev/null`
and `/dev/zero` writes issue no `SYS_SAFECOPY` at all — they discard the bytes and reply the whole
count with no copy. Either way the bytes never pass through VFS: at most one copy happens, from the
process that wrote them to the driver that transmits them. This is the first consumer of the magic
grant form on a real data path, and the rail slice 5.6's musl `write()` lands on.

Three properties hold that path together:

- **The grant's owner is the kernel-stamped `m_source`.** VFS holds `SYS_PROC`, which is what makes
  a magic grant legal for it at all — so a caller-supplied owner field would let any VFS client aim
  a privileged cross-address-space copy at a third party's memory. `VFS_WRITE` has no such field,
  and must never gain one. It is the same anti-confused-deputy rule that keeps a granter out of the
  `CDEV_WRITE` payload, applied to the granting side.
- **VFS absorbs short writes.** A character driver may move fewer bytes than asked (`CDEV_MAX_IO`,
  its staging limit); POSIX `write()` is not allowed to expose that, so VFS re-sends with `offset`
  advanced until the buffer is out and reports the total. One grant covers the whole buffer — only
  the offset moves. An error after partial progress reports the *progress*, since those bytes really
  did go out. The file-backed route slice 5.10a added loops on the same rules but grants *afresh*
  each round, because the FS band deliberately has no grant-offset field: there, the grant is what
  moves.
- **Every request gets exactly one reply**, including an unknown one (`ENOSYS`). VFS's clients are
  all inside a SENDREC, so a dropped message blocks the caller forever. Since slice 6.5 the reply is
  not always sent before the next request is served — a read of either console that finds nothing is
  [parked](#parking-a-console-read) and answered later — and a *notification*, which is not a
  request, gets no reply at all.

### The descriptor table

Since slice 7.1 the table is two layers, POSIX's own. **A descriptor is a reference, not an open
file.**

- `servers/vfs/src/fd.rs` holds one **row** of `NR_FDS` (16) descriptors per process, indexed by
  kernel proc number and sized from the shared `NR_SERVED_PROCS` ceiling that PM's `mproc` and VM's
  `ClientRegions` also derive from. A descriptor is empty or a `Desc`: the index of a filp, and a
  **close-on-exec** flag.
- `servers/vfs/src/filp.rs` holds the **open-file table**, `NR_FILPS` (128) entries for the whole
  system. A **filp** is one open file: the object behind it, the **offset**, the **access mode** it
  was opened with, and a **count** of the descriptors — in any process's row — that name it. A count
  of zero is a free entry, and nothing else says so.

The object, the offset and the mode live in the filp, so every descriptor that names one filp shares
them: a read through one moves the offset the other sees. Close-on-exec is the one thing that
belongs to the descriptor, because two descriptors on one filp may differ in it. Closing a
descriptor drops one reference, and the filp is freed when the last one goes. Until 7.1 a descriptor
*was* its open file — it carried its own inode and position — so no two could share an offset,
nothing counted references, and a forked child started over with a fresh console and none of its
parent's files.

Every row *starts* identical: descriptors 0, 1 and 2 reference **one** console filp — TTY's
`CDEV_MINOR_CONSOLE`, opened read-write, counted like any other, so its count starts at three per
row — and everything else is `EBADF`. That is what lets a process the kernel loaded at boot write a
banner before any filesystem exists. Nothing about the three is special afterwards: they can be
closed, duplicated over and handed out again. And that starting row serves only a process the kernel
loaded at boot; a forked one gets its row from its parent ([below](#exit-fork-and-exec)).

A character-device filp names its **driver** as well as its minor (`Object::CharDev { dev:
CharDriver, minor }`, slice 5.11's shape; `CharDriver` is an enum because the table is built in a
`const fn` and a DS-resolved endpoint is not a constant) — minors are a per-driver namespace, so the
driver is half the address. There are three drivers: `Tty`, `Memory` and, since slice 6.6, `Vcon`. A
file's filp is `Object::File { ino }`. `open` consults a four-row **device-node table**
(`servers/vfs/src/dev.rs`, matched byte-for-byte) after copying the path in and *before* touching
the mount, so a device open needs no filesystem:

| Path           | Driver                      | Minor                    |
| -------------- | --------------------------- | ------------------------ |
| `/dev/console` | TTY                         | 0 (`CDEV_MINOR_CONSOLE`) |
| `/dev/null`    | the memory driver           | 3                        |
| `/dev/zero`    | the memory driver           | 5                        |
| `/dev/hvc0`    | the virtio console (`vcon`) | 0 (`CDEV_MINOR_HVC0`)    |

The console's minor and `hvc0`'s are both 0, on different drivers; each has its own constant so
neither is taken for the other. A device open succeeds whatever state the driver is in; the first
`read` or `write` hears the driver's answer. `O_CREAT` and `O_TRUNC` are ignored on a hit, Linux's
behaviour for a device node. Everything else falls through to MFS, `/dev/other` included, and there
is no `/dev` on the image at all. A device `read()` is one `CDEV_READ` against the descriptor's
driver, no loop and no position; a console `read()` therefore reaches TTY, which since slice 6.5
answers with the bytes it has buffered — or, with none, with an `EAGAIN` that VFS does not pass on
([Parking a console read](#parking-a-console-read)). A read of `/dev/hvc0` reaches the virtio
console driver, which gives the same two answers.

The drivers' endpoints are resolved through DS once, at start-up, and travel together from there as
one small `Copy` value, `CharPeers` (`servers/vfs/src/retry.rs`): `CharPeers::endpoint(driver)` is
the one place a `CharDriver` becomes an address.

Slice 5.8's `open` is what makes rows diverge, and it moved the storage to the `UnsafeCell` newtype
VM's region table already uses. The filps and the rows are **one** `Table` in one such static, in
`fd.rs` — `filp.rs` has no static and no `unsafe` — because every operation that changes a row
changes a count too, and one static is one borrow. That brings a rule with it: **never hold a borrow
of the table across a SENDREC**. A resolved descriptor is an `Open` — the filp's index, its object,
its offset and its access mode, by value, and `Copy` precisely so the rule is easy to obey: the
borrow dies inside the resolve, the handler carries values into the round trip, and afterwards it
writes the new offset back by filp index. The filp cannot have been freed and reallocated in
between: VFS is one thread, and the caller, which holds the reference, is blocked in its SENDREC.

`open` hands out the **lowest free descriptor**, POSIX's rule and the only thing about it a client
can observe without reading the file: close one and the next `open` reuses that number. The scan
starts at **0**, not above the standard three — a shell redirects by exactly `close(1); open(…)`,
and that only works if the `open` lands on 1. `close` drops the descriptor's reference and sends the
filesystem nothing, even when it was the last, because MFS keeps no per-open state — which is also
why the FS band has no `PUTNODE`.

**Two limits, two errnos.** A row with no free descriptor is `EMFILE`; an open-file table with no
free filp is `ENFILE`. A request that meets both hears `EMFILE` — the caller's own limit, the one it
can do something about.

#### `dup` and `fcntl`

Two requests work on the caller's own row (the row is chosen by the kernel-stamped `m_source`, and
neither has a field that could name another process):

- **`VFS_DUP`** is `dup2` and `dup3` in one request: a descriptor, a target and flags. The target is
  always named — it is the descriptor to use, closing whatever it held first — and no value of it is
  special: one outside the row is refused, `-1` like any other, because that is what C's `dup2(fd,
  -1)` sends, and POSIX has it fail. Plain `dup` is not this request but `F_DUPFD` with argument 0,
  below. The only flag is `O_CLOEXEC`, which marks the new descriptor; a copy is otherwise born with
  the flag clear, whatever the original's. The refusals come in a fixed order: an unknown flag bit
  (`EINVAL`), a source that is not open (`EBADF`), a target outside the row (`EBADF`), a target
  equal to the source (`EINVAL`). A full row is not among them: the request names its descriptor and
  looks for none, so it never answers `EMFILE`. The new reference is taken *before* an open target
  is closed, so duplicating over the last other reference to the same file cannot free it on the
  way. The equal case is `EINVAL` here because that is what `dup3` says; `dup2(fd, fd)` returning
  `fd` is the C library's to answer without sending this request.
- **`VFS_FCNTL`** takes a descriptor, a command and an argument, and serves five commands: `F_DUPFD`
  and `F_DUPFD_CLOEXEC` (the lowest free descriptor at or above the argument; an argument outside
  the row is `EINVAL`, a row with nothing free there is `EMFILE`; with argument 0 this is `dup`,
  which is how POSIX defines it), `F_GETFD` and `F_SETFD` (the close-on-exec flag; `FD_CLOEXEC` is
  the only bit `F_SETFD` accepts), and `F_GETFL`, which answers the access mode. Every other command
  is `EINVAL` — `F_SETFL` included, there being no status flag to set yet. A descriptor that is not
  open is `EBADF` before the command is looked at.

Neither reaches MFS or a driver, and neither can park: both are answered from the table.

#### Exit, fork and exec

A row also changes by three messages that **only PM may send** — anyone else hears `EPERM`, checked
against the kernel-stamped sender before the payload is read. They are the one place a descriptor
request names a process in its payload, and that check is what makes it safe.

- **`VFS_PM_FORK`** (parent, child): the child's row becomes a copy of the parent's — the same
  filps, one more reference each, the close-on-exec flags as they were. Whatever the child's row
  held before is closed by the copy, and a read parked in the child's slot is dropped. PM sends it
  while the child is still frozen, so a forked process never runs without its descriptors. A request
  naming a process with no row, or one process twice, is `EINVAL` and changes nothing — neither row
  nor the park table.
- **`VFS_PM_EXEC`** (process): every descriptor in the row marked close-on-exec is closed and the
  rest are left exactly as they were. PM sends it after `SYS_EXEC` has succeeded and before it
  releases the process, which the kernel holds frozen until then, so the new image never runs with a
  descriptor that was marked to be closed.
- **`VFS_PM_EXIT`** (process): the row is **emptied** — every descriptor closed, the standard three
  included — and stays empty until a fork fills it. Proc numbers are recycled, and without this a
  descriptor would outlive the process that opened it. VFS prints `[diag vfs] pm-exit freed=N` when
  the exit freed N > 0 open files: filps the dead process held the *last* reference to, which is a
  file its final holder never closed. It does not count descriptors — every process closes three
  inherited ones as it exits, and a file a parent or a child still holds stays open — so an exit
  that leaks nothing prints nothing. (Until 7.1 the row was reset to the default three and the line
  was `pm-exit reset closed=N`, counting descriptors beyond them.)

So `init`'s row is one of the boot defaults, and every other user process has its descriptors by
inheritance from it, fork by fork — the console included.

### The read path, and its two copies

```text
user ──VFS_OPEN{path,len,flags}──► VFS ──SYS_COPY──────────► (the path, into VFS)
                                    │
                                    └──FS_LOOKUP{path}─────► MFS  → (ino, mode)
                                       (or FS_CREATE / FS_TRUNC, below)

user ──VFS_READ{fd,buf,len}──► VFS ──FS_READ{ino,gid,len,pos}──► MFS
                                │                                 │
                                └── magic grant: caller's buf ────┘
```

Two copies, not one, and the difference from the write path is deliberate: MFS stages a block
through its own buffer before safecopying the requested slice out of it. A MinixFS read is rarely
block-aligned in both the file and the destination, and a *hole* has no device block to copy from at
all — so the staging cannot be elided. This is MINIX 3's own shape. Only the second copy is VFS's
grant; the bytes still never pass through VFS.

**`open` is not lookup-only.** Slice 5.10b gave `VFS_OPEN` a third payload field, `flags`
(`VFS_FLAGS_OFF`, i32), read straight from the same `kernel-shared/fcntl` that musl's `open()` fills
in. A plain lookup answering `ENOENT` is no longer the end of the story: `O_CREAT` on a missing name
dispatches `FS_CREATE` instead, and `O_TRUNC` on an existing regular file dispatches `FS_TRUNC`
after the lookup succeeds. `O_CREAT | O_TRUNC` on a missing name takes the create arm and stops
there — a fresh file is already empty.

**The descriptor is allocated before that truncate runs, and handed back if it fails.** A full row
is `EMFILE` and a full open-file table is `ENFILE`, and a caller whose `open` failed has no reason
to believe anything changed — so emptying the file first and *then* refusing the descriptor would
destroy its contents behind a failure. Linux orders it the same way. The converse still holds too: a
truncate that fails closes the descriptor before returning, so nobody is ever left holding one onto
a half-truncated file. **A create asks for room first**, for the same reason turned round: before
`FS_CREATE` is sent VFS checks that the row and the open-file table each have a free entry
(`fd::room`), so an `open` that is going to fail with `EMFILE` or `ENFILE` does not leave a new
empty file behind it. It is a check, not a reservation — nothing can take the entry in between,
because VFS serves one request at a time.

**The access mode is kept, and enforced** (slice 7.1; it was accepted and ignored before).
`O_RDONLY`, `O_WRONLY` or `O_RDWR` is recorded in the filp, for a device node as for a file, and
`read` through a write-only descriptor or `write` through a read-only one is `EBADF` — POSIX's errno
for a descriptor "not open for reading", which is about the descriptor and not about who the caller
is. That test comes first (`rw::admit`), before the length and the buffer are looked at, so a
zero-length `read` through a write-only descriptor is `EBADF` too. There is still no uid, gid or
permission check anywhere in the tree: the mode is the caller's own statement at `open`, held
against the same caller's later requests, and against whoever it hands the descriptor to by fork or
`dup`. The value 3 is no access mode and is `EINVAL`, although it lies inside the mask. `O_CLOEXEC`
is accepted since the same slice and sets the new descriptor's close-on-exec flag. A flag bit
outside `O_KNOWN` is `EINVAL`, and that comparison is written **against `O_KNOWN`** rather than as a
literal mask, so a future flag becoming real fails a stale denial probe loudly instead of letting it
pass vacuously — the same lesson slice 5.8's `VFS_WRITE + 1` probe taught the hard way.

Two more properties, each with its own boot marker:

- **`SYS_COPY` reads the path, and its source is the kernel-stamped `m_source`.** This is the first
  live consumer of decision D4's "`SYS_COPY` for small control-plane reads" sentence, and the
  confused-deputy rule in its sharpest form: `SYS_COPY` has *no per-target authorization whatsoever*
  — the caller's `k_call_mask` bit is the whole check — so a payload-supplied source process would
  let any client read any process's memory through VFS.
- **VFS does not loop on read.** It loops on `write` because a driver's staging limit may not reach
  `write()`'s return value; `read()` is explicitly allowed to return less than asked for, and a file
  read is short at EOF regardless. EOF is a read returning `0` — no file's size is cached anywhere
  along the path, so that is the single source of truth.

### Parking a console read

```text
user ──VFS_READ{fd,buf,len}──► VFS ──CDEV_READ──► drv   → EAGAIN (nothing buffered)
  (stays blocked)               └── revoke the grant, park {caller,fd,buf,len}, no reply

                                VFS ◄──NOTIFY──── drv   (input arrived)
                                 └──CDEV_READ──► drv    → n, through a fresh grant
user ◄────────── n ──────────── VFS                     the reply to the original VFS_READ
```

A file always has an answer. A console does not: its bytes arrive when somebody types. Two drivers
are in that position — TTY, the serial console, and since slice 6.6 the virtio console behind
`/dev/hvc0`. Neither makes VFS wait: with nothing to give it answers `EAGAIN` at once and promises
one `NOTIFY` when input arrives
([notify-then-pull](../drivers/overview.md#notify-then-pull-a-read-with-nothing-to-give)). VFS then
has a caller it cannot answer yet, and two wrong things it could do. Relaying the `EAGAIN` would
turn every `read()` of an idle console into an error. Waiting — asking again in a loop, or holding
the request open — would stop every file operation in the system behind one keyboard, because VFS is
a single-threaded server. So it does neither: it **parks** the read (slice 6.5).

Parking costs the kernel nothing. The caller is blocked in its own `SENDREC`, and that is satisfied
by any later `SEND` from VFS, so "park" means only: record the request, skip the reply, go back to
`RECEIVE`. `do_read` returns a two-valued `ReadOutcome` — `Reply(n)` or `Parked` — rather than a
reserved errno, because every `i32` is already something a driver may legitimately answer.

**The park table** (`servers/vfs/src/park.rs`, pure and host-tested) holds one entry per kernel proc
number, sized from `NR_SERVED_PROCS` like the descriptor table. A process blocked in `SENDREC` has
exactly one request outstanding, so one entry per slot is every read that can be parked at once: the
table cannot fill, and there is no "too many readers" errno. An entry is the request as it arrived,
plus its place in the queue:

| Field      | Holds                                                                      |
| ---------- | -------------------------------------------------------------------------- |
| `endpoint` | the caller's whole endpoint, generation included, as the kernel stamped it |
| `fd`       | the descriptor the read was issued on, re-resolved at every retry          |
| `buf`      | the buffer's address in the caller's address space                         |
| `len`      | bytes asked for, already validated and non-zero                            |
| `seq`      | a sequence number; smaller is older                                        |

There is no grant in it. The magic grant issued for the first attempt is revoked before the read is
parked, and every retry issues its own, so a reader nobody types for holds no slot of VFS's
eight-entry grant pool for as long as it waits. The table itself is a value in `main`'s frame, like
the grant pool, which is why the module needs no `unsafe`.

**The retry walk** runs when a driver's notification arrives. VFS's receive loop checks for a
`NOTIFY_MESSAGE` *before* the request dispatch. One whose kernel-stamped source is a driver that can
say `EAGAIN` — TTY or the virtio console, compared as whole endpoints by `CharPeers::notifier` —
starts `retry_parked` on that driver's behalf; one from anybody else, the memory driver included, is
dropped. Neither is replied to — a notifier is not waiting for an answer, and the check sits where
it does so that a notification can never fall into the unknown-request arm and be sent an `ENOSYS`.

**The walk is per driver**, because a notification speaks for its sender's input only. It takes the
parked reads oldest first, re-resolves each one's descriptor, and a small pure function,
`retry::step`, says which of three things to do:

1. **Pass over it** — the descriptor belongs to another driver. The entry stays parked, untouched:
   no grant, no request, no reply. That driver's own notification will come for it.
2. **Ask** — it is the notifier's. VFS issues a fresh magic grant naming the *stored* endpoint as
   owner and sends `CDEV_READ` (a grant that cannot be issued is answered with its own errno, like
   any other error). **Any answer but `EAGAIN`** — a count or an error — frees the entry and is then
   sent as the reply to that reader's original `VFS_READ`. **The first `EAGAIN` ends the walk**: the
   notifier is empty again, and that refusal re-armed its waiter, so its next byte will bring its
   next notification. Asking on behalf of its readers further back would only collect the same
   answer.
3. **Answer `EBADF`** — the descriptor is no longer a character device at all. That cannot happen
   while its owner is blocked, but the check is free, and it applies on any driver's walk.

So a notification that turns out to be spurious costs one round trip, and VFS never spins — per
driver: a walk sends at most one `CDEV_READ` that is answered `EAGAIN`, and it goes to the driver
that notified.

The reason the walk is not simply "ask for the oldest reader, stop at the first `EAGAIN`" — which is
what it was while TTY was the only notifier — is that with two drivers that walk hangs. Put a reader
on the serial console ahead of one on `/dev/hvc0`: every notification from the virtio console
becomes a question to TTY, an `EAGAIN`, and a return, and the second reader waits on bytes its
driver already holds.

Passing over an entry means the walk cannot work by repeatedly removing the head of the queue. The
park table therefore has `oldest_after(seq)`, which returns the oldest entry strictly newer than a
sequence number; the walk keeps the `seq` of the last entry it left behind as a cursor and never
looks at that entry, or anything older, again. Every pass frees the entry it looked at, moves the
cursor forward, or returns, so the walk terminates. Which driver an entry belongs to is not stored
in the table: the descriptor is resolved afresh at every retry, and a second copy of the answer
could disagree with it.

**Entries do not outlive their process.** Proc numbers are recycled, and a parked read retried
against the *next* occupant of a slot would read into a stranger's buffer through a stranger's
descriptors. Three things prevent it. The entry stores the full endpoint, and both the grant and the
late reply are addressed to it. `VFS_PM_EXIT` — PM telling VFS a process is gone — frees the
process's entry before its descriptor row is emptied (and `VFS_PM_FORK` drops whatever is parked in
the slot it is about to fill). And because VFS keeps no process table of its own, every ordinary
request is also treated as evidence of who holds its slot now: an entry parked there under a
different endpoint is evicted before the request is served.

Everything above the driver call still runs first — the descriptor lookup, `rw::admit` (the access
mode, then `rw::validate`'s length and buffer checks), the zero-length fast path — so a malformed
read is refused and never parked. And VFS parks on the *answer*, not on the device: it does not know
which driver is a console, only that whoever said `EAGAIN` has promised to notify. The notifiers it
accepts are the endpoints it resolved through DS at startup for the drivers that can give that
answer.

VFS reports four moments that nothing outside it can observe: `[diag vfs] cons.notify ok` for the
first notification of a boot that reaches its receive loop from TTY, `[diag vfs] cons.park` the
first time it parks a read, `[diag vfs] cons.beside ok` the first time it completes a file read —
one that made a real round trip to MFS — while a read is parked, and `[diag vfs] cons.other ok` the
first time one walk passes over a read parked on another driver and then gets a real answer from the
notifier for a reader behind it. The first arrives before anything is parked: it is a notification
TTY sends on purpose at start-up, and it proves that the kernel delivers a notification at a plain
`RECEIVE` and never as the reply to a `SENDREC`
([IPC](../ipc/overview.md#a-notification-is-never-the-reply-to-a-sendrec)) — the property the retry
walk above cannot work without, since VFS is forever sending TTY requests while TTY may be about to
notify it. The third is the proof of the parking arrangement itself, and
[what the boot log shows](../drivers/overview.md#what-the-boot-log-proves) builds on both. The
fourth is the proof that the walk is per driver, and it appears only on a boot that is fed on the
second console: [the virtio console's proof](../drivers/overview.md#the-proof-on-a-fed-boot)
arranges for the serial reader to be parked first and to stay parked while the other is answered.

### Staging an executable

Slice 5.9 gave VFS one more request, and it is the only one that reads a *whole* file:

```text
PM ──VFS_EXEC_STAGE{path}──► VFS ──FS_LOOKUP──► MFS   → (ino, mode, size)
                              │
                              ├──FS_READ × N──► MFS   → bytes into EXEC_STAGE
                              │
                              └── direct grant over EXEC_STAGE (CPF_READ) ──► PM
```

PM hands that grant to `SYS_EXEC`, and the **kernel** reads the ELF through it — so the bytes pass
through neither PM nor the kernel's own memory, and the kernel gains no filesystem (decision D6).
Four things are worth stating:

- **The path travels inline**, unlike `VFS_OPEN`'s pointer-and-length. The client is PM, which
  already holds the path inline in the `PM_EXEC` it is serving, so passing it by value costs no
  `SYS_COPY` — and it deletes the confused-deputy question outright, because there is no source
  process for a caller to misname.
- **Only PM may ask.** Any other `m_source` is `EPERM`, and the battery's denial probes are the only
  thing that exercises that guard.
- **A short stream is `EIO`, not a short stage.** Everywhere else in VFS a partial transfer is a
  legitimate answer; here it is not, because an ELF cannot be loaded in pieces by a loader with no
  filesystem.
- **The staging buffer is a 512 KiB `.bss` static.** A server's stack is 64 KiB, so a half-megabyte
  local would overrun it eight times over into the guard page below — a fault VM turns into a
  SIGSEGV that prints nothing the forbidden-marker list catches. MFS's block buffer became a
  `main`-frame local when the stack grew; this is the buffer that is still too big to. Unlike MFS's
  block buffer it needs no capability token and no borrow discipline — **VFS never dereferences the
  staged bytes**. MFS writes into them by safecopy and the kernel reads them through the grant; VFS
  only ever needs the address. The size is `callnr::VFS_EXEC_MAX`, and a file larger than that
  cannot be exec'd at all; the build checks every C program it installs against it
  ([Adding a C program](../libc/overview.md#adding-a-c-program)).

Nothing releases the grant afterwards and nothing needs to: each request re-grants the same buffer,
which bumps the sequence and kills the previous id, and PM serialises exec so two staged images are
never alive at once.

### The start-up batteries

VFS also remains the system's first *grant* client and first *console* client: its startup still
direct-grants a read-only buffer to PM (slice 5.2) and drives `CDEV_WRITE` by hand (slice 5.3). The
grant hand-over is the **first** thing VFS does, before it looks any peer up in DS, and the order
matters: it is VFS's one `SEND` to PM that is not a reply, and PM calls VFS whenever a process
exits, forks or execs. If a process dies while VFS is still blocked in a lookup, PM is already
waiting on VFS when the `SEND` goes out, and the kernel refuses it rather than let the two wait on
each other. Slice 6.6 added a fourth lookup ahead of that `SEND` and lost exactly that race to a
boot stub that faults on purpose; VFS now sends first, and prints `[diag vfs] grant.test FAIL send
rc=…` if the send is ever refused. Those are kept deliberately, as the regression battery for three
contracts the real write path never reaches — the direct-grant form, a *visible* short write, and
the two `CDEV_WRITE` refusals a well-formed `write()` cannot provoke. Slice 5.7's block-device demo,
by contrast, is **gone**: MFS is the real BDEV client now, so the battery moved there and VFS is
back to knowing nothing about block devices.

After the grant hand-over and the four DS lookups, the prologue runs in a fixed order, and the order
is load-bearing: the console demo (`cdev.short`), the root mount (`fs.mount`), the staging self-test
(`exec.stage`), and then the denial batteries, **last** — MFS's (`fs.deny`), the memory driver's
(`mem.deny`) and, since slice 6.8, the keyboard's (`kbd.deny`). The denials are deliberately
malformed or unwelcome requests, so a peer that wedged on one would take down everything behind it;
at the end, such a wedge shows as one missing line rather than a blackout of every earlier proof.

The keyboard's battery is a single request, and unlike the others it is **well-formed in every
respect**: one `CDEV_READ` to the [`virtio-input` driver](../drivers/overview.md#virtio-input) on
its one minor (`CDEV_MINOR_KBD`), with a writable grant over a real buffer and a length that holds
eight whole key records. Sent by TTY it would be served. Sent by VFS it must answer `EPERM`, and
nothing can make it so but the driver's check of the kernel-stamped `m_source`: keystrokes go to the
terminal driver and to nobody else. VFS prints `[diag vfs] kbd.deny ok`, or `kbd.deny FAIL rc=<rc>`
with what it heard instead — `-11` (`EAGAIN`) is a keyboard serving a caller that is not TTY, and a
count is VFS holding somebody's keystrokes. The driver's gate comes before it looks for a device, so
the answer is `EPERM` with or without a working keyboard.

VFS names that driver by its **boot endpoint**, with no DS lookup: it is not a client of the
keyboard and routes no device node to it, so there is no peer to resolve and keep. It is still a
blocking call on a fifth process, which is why `vinput` is
[packed before `vfs`](../boot/overview.md#boot-modules) in the boot archive.

## MFS: the file system

**MFS** (`fs/mfs/`) is the first file system in minix.rs — read-only as of slice 5.8, writable as of
5.10a, and able to create and truncate files as of 5.10b. It sits between VFS and a block driver,
and it is the piece that makes a path resolve to bytes: VFS asks `FS_LOOKUP` for an inode, `FS_READ`
for its contents, `FS_WRITE` to replace them, `FS_CREATE` to name a new one, and `FS_TRUNC` to
discard one's contents, and MFS answers by moving blocks to and from a block driver over BDEV —
`virtio-blk`'s disk, [probed once at boot](#choosing-the-root-device) — decoding them with the
`minixrs-mfs` format library (`superblock`, `inode`, `layout`, `dirent`, `read`, 5.10a's `write`,
and 5.10b's allocator) that slice 5.7 began and host-tested. The disk is a file on the host: a write
to the root is still there when the same image is booted again, and
[the persistence probe](#the-persistence-probe) shows it. (The runner builds a fresh image for every
ordinary run, so a boot starts from the same filesystem each time unless it is told to reuse one.)

The crate is split unusually hard. Its `[[bin]]` carries `required-features = ["server"]` so the
format library stays a one-dependency crate the kernel's build script can use for free — and the
price is that **the binary is invisible to every CI job except the QEMU boot smoke test**. So every
line with a decision in it lives in the library (`proto.rs` for the wire codec, `walk.rs` for
traversal and read policy, `root.rs` for whether there is a block driver to mount the root through,
`minor.rs` for the verdict of the whole-disk probe), and `main.rs` is SEF/IPC/grant glue.

Three things characterise the server itself:

- **One 4 KiB block buffer, in `main`'s frame.** It was a `.bss` static for most of its life: a boot
  server's stack was exactly one page and a block is exactly one page, so a local's frame base would
  have landed below the mapping. The stack is 64 KiB now, so a block is a frame-sized thing again,
  and the block buffer and the staging buffer beside it are both locals in `main` — which never
  returns, so each outlives every safecopy the block driver makes against its grant. A *helper's*
  frame would not, and that is the shape to refuse. The capability token stayed: `Blocks` still
  hands the bytes out only through `read(&mut self) -> &[u8; N]`, which makes "hold a directory
  block across the next fetch" a *borrow-check error* rather than a promise. That discipline is
  about aliasing, not about storage, so it survived the move unchanged. Every intermediate the walk
  needs is a small `Copy` value.
- **Streaming, not buffering.** `tools/mkfs-mfs`'s `verify.rs` is the reference implementation of
  the same reader, but it materializes a whole directory into a `Vec`; MFS asks about one block at a
  time and keeps nothing but a `u32`. The `fs.selfcheck` boot marker is the one place the two
  readers meet over a real image.
- **Degraded, never fatal.** Past `sef_startup` nothing panics and nothing spins: with nothing
  mounted every request is answered `ENODEV` — except `FS_READSUPER`, which tries the mount again
  and answers what the attempt did — and every device-derived loop bound has a cap, because a
  corrupt inode claiming `size = i32::MAX` would otherwise spin MFS — which would block VFS, which
  would block every user process.

Two error-relay rules sit side by side and read as contradictory. A failed `BDEV_READ` becomes
`EIO`, because MFS's client addressed a *file* and the device beneath it is an implementation
detail. A failed `SYS_SAFECOPY` against VFS's grant is relayed **verbatim**, because `EPERM` ("your
grant does not authorize this") and `EFAULT` ("your buffer is not mapped") are different bugs on the
caller's side.

### Choosing the root device

One driver can serve the root — `vblk`, which is `virtio-blk` and a disk — and MFS decides in its
prologue, before it mounts anything, whether to mount through it or to mount nothing:

1. Ask DS for `vblk`. A miss means the driver was given no virtio-mmio device and published nothing;
   any other DS failure on this lookup is treated the same way. Since slice 6.4 the machine boots
   from a virtio-mmio disk, so only the hand-run
   [`MINIXRS_ROOT=nodisk`](../boot/overview.md#the-root-device) boot takes this path.
2. On a hit, grant the block buffer to that endpoint and send **one** request: a zero-length
   `BDEV_READ` of `BDEV_MINOR_ROOT`. The shared BDEV validation answers that `0` with no grant use
   and no device I/O, and a `virtio-blk` that has a device but found no minix.rs root on it answers
   `ENXIO` to everything. A reply of `0` selects `vblk`: the root is the disk's root partition.
3. Any other reply — `ENXIO`, another errno, even a positive count — is a refusal.

The device selected is named on exactly one line, `[diag mfs] bdev.ds ok name=vblk ep=<ep>`, printed
after the probe, and every later request goes to that endpoint with `BDEV_MINOR_ROOT`.

A DS entry for `vblk` is deliberately **not** treated as a root. The driver publishes as soon as the
kernel assigns it a device, before it has read a sector, because a later publish would lose the race
with step 1 (see [the drivers chapter](../drivers/overview.md#virtio-blk)). What says whether the
disk carries a root is the driver's *answer*, and the probe in step 2 cannot be answered early: the
SENDREC blocks in the kernel until the driver reaches its receive loop, which is after its own root
check. The decision itself is `root::select`, in the library, because CI lints `main.rs` (a clippy
step passes the `server` feature) and boots it, but no host test, Miri or coverage job sees it. It
returns the driver's endpoint or a `Refusal` — `Absent` for the miss, `Answered { rc }` for a reply
that was not `0` — and its host tests hold that nothing but `0` yields an endpoint.

**No root is a failure MFS names, not a fallback.** Nothing stands behind `vblk`. (Until pre-Phase-7
chunk 9 the `memory` driver did, serving a ramdisk copy of the image, and a refusal selected it.) On
a refusal MFS prints one of two lines, the reply verbatim when there was one:

```text
[diag mfs] bdev.root FAIL vblk=absent
[diag mfs] bdev.root FAIL vblk rc=-6
```

It revokes the grant a refusing `vblk` was issued, so a driver it declined holds nothing over the
block buffer, and keeps a `Blocks` that names no driver at all — `endpoint::NONE` and no grant. The
kernel refuses a send to `NONE` in the trap, so from here on no message of MFS's reaches any
process, the refusing driver included, and every block fetch fails. The server stays up and goes on
replying. Its prologue's later steps are not skipped; each runs against that token and prints its
own failure, so a boot with no root prints fourteen `[diag mfs]` failure lines in a row, the
`bdev.root` line first:

```text
[diag mfs] bdev.root FAIL vblk rc=-6
[diag mfs] mount FAIL rc=-5
[diag mfs] bdev.tail FAIL rc=-5
[diag mfs] bdev.partial FAIL prime rc=-5
[diag mfs] bdev.minor FAIL read rc=-216
[diag mfs] bdev.deny FAIL bad-minor rc=-216
```

and eight more `bdev.deny FAIL <name> rc=-216` lines, one per remaining probe. `-216` is
`EBADSRCDST`, the trap refusing `NONE`; `-5` is the `EIO` MFS turns a failed fetch into.

**What a client sees is `EIO`.** VFS mounts the root lazily and does not cache a failure: each
`open` sends `FS_READSUPER` again, MFS re-reads the superblock through the same token, and the
answer is `EIO` every time. VFS's own prologue prints `[diag vfs] fs.mount FAIL rc=-5`, then
`exec.stage FAIL setup mount` and `fs.deny FAIL setup mount`. The boot goes on without a filesystem:
`init` starts the proof battery, which is in the boot archive, and the battery prints a `FAIL` for
each file proof and each exec of a program on the root (`rc=-5`), passes the proofs that need no
file (`/dev/zero`, `/dev/null`, the console), and — in a fed boot, as the two hand-run ones were —
comes to rest at `kbd wait`. Nothing panics.

`bdev.root FAIL` is in the common forbidden file, so it fails every full boot and the stubs boot,
and in the reboot's own. No marker set describes a boot without a root: the two that reach this path
— `MINIXRS_ROOT=rootless`, a disk with no root partition, and `nodisk` — are
[run by hand](../boot/overview.md#the-root-device), and nothing in CI boots either.

Once the root is mounted, the prologue runs a few probes against the block driver itself, described
with [the BDEV protocol](../drivers/overview.md#what-the-boot-log-proves-1): `bdev.tail`,
`bdev.partial`, and — since slice 6.4, between `bdev.partial` and the denial battery — `bdev.minor`,
a read of block 0 of minor 1. It is the one request in the system for a minor other than the root,
there so that `virtio-blk`'s [minor table](../drivers/overview.md#minors) is run by a boot and not
by host tests alone. It must find a protective MBR (`bdev.minor ok minor=1 mbr=1`).

### The write path

`FS_WRITE` (slice 5.10a) is `FS_READ`'s payload field for field — inode, grant, length, position —
because it is the same question asked in the other direction, and one wire codec and one clamp serve
both. The reply `m_type` is the byte count stored. Nothing in the payload says which direction it
is; the request number does, and the dispatch arm is the only place that needs to know. The grant is
the one thing that must differ, and it differs by direction: an `FS_READ`'s carries `CPF_WRITE`
because the copy lands in the client's buffer, an `FS_WRITE`'s carries `CPF_READ` because the copy
is taken out of it. Neither server checks that — the kernel's `verify_grant` does, and no server
re-implements it.

**A short write is normal here, not an error.** MFS clamps every request to the end of the block
containing `pos`, so one call moves at most a block and usually less. That is `CDEV_WRITE`'s stance
and deliberately not `BDEV_READ`'s refuse-or-nothing, and the two are consistent once you ask who
the client is: BDEV refuses because its client is a filesystem, which cannot interpret a fraction of
a block, while this request's client is VFS, whose whole job is hiding staging from POSIX. So VFS
loops, one fresh grant per round.

Writing where no zone exists means allocating one, and **the order is the part worth remembering:
the bitmap bit is made durable before the zone number is stored anywhere** — an inode's `zone[i]`,
an indirect block's slot, either. A failure between the two therefore leaks a zone rather than
letting two files share one, and the asymmetry is the whole argument: a leak is unreachable space
some future `fsck` can reclaim, while a shared zone is silent corruption on a filesystem that has no
`fsck` to notice it. The alternative — rolling the bit back on the error path — is worse in exactly
the direction that matters, because a rollback that itself fails hands the same zone out twice;
worse still, an indirect slot whose indirect block *already existed* has the zone durably referenced
by that block the instant the bit is set, so clearing the bit again on any later failure would hand
the same zone to two files rather than merely leaking it. A freshly allocated zone is also *zeroed*
before anything can reach it, which is what makes a new **indirect** block safe to read: all 1024 of
its slots come back as holes rather than as whatever the previous owner left there, which this code
would read as zone pointers.

**Slice 5.10b closes the one gap that ordering alone didn't cover.** Through 5.10a, `do_write`
allocated a zone and only *then* copied the client's bytes out of its grant — and that copy could
still fail on the client's own account, if the buffer it granted was unmapped. Looping `write()`
against such a buffer leaked one zone per call (each `EFAULT`, none rolled back, for the reason
above), which exhausted the image's free zones in under 200 calls and left every write after that —
including a legitimate one — answering `ENOSPC` for the rest of the boot: a reachable denial of
service, not a benign leak. The fix is a second block-sized staging buffer (`Stage`, a `main`-frame
local like the block buffer; it was a `.bss` static when the slice landed) that `do_write` fills
from the client's grant **before** anything is allocated, so no client-controlled failure can occur
after an allocation. Note what this is not: it is a *restaging*, not a rollback — the corruption
case above (an indirect slot's already-existing block) is exactly why rolling back was never the
right fix. The `fs.leak` boot probe proves the closure directly: 512 writes aimed at an unmapped
buffer must all answer `EFAULT` and allocate nothing, and a real write must still succeed
afterwards.

The write path checks zone numbers against a **lower bound the read path deliberately lacks**
(`write_zone_ok`, requiring `zone >= first_data_zone`). The reader can afford to be loose, because
the worst a corrupt pointer costs it is the wrong bytes. A *write* to the same pointer destroys what
it is aimed at: an inode whose `zone[i]` reads back as `3` would have MFS store a data block
straight over the zone bitmap, and an indirect pointer of `4` would have it patch and store a block
of the inode table. Nothing the allocator hands out can be that low — but a zone number read off the
device is whatever the device says.

One field is deliberately left alone: `mtime` and `ctime` are not updated, because there is no clock
a user-space filesystem can read yet. A written file keeps the timestamps `tools/mkfs-mfs` stamped
into it, on the grounds that an obviously stale timestamp is better than an invented one — and this
becomes a real field to fill the moment a clock is reachable.

### Create, truncate, and directory growth

Slice 5.10b gave the FS band two more requests. `FS_CREATE` reuses `FS_LOOKUP`'s wire codec
**verbatim** — same request shape, same reply shape, one parser and one classifier for both —
because a create is a path operation exactly like a lookup, just one that is allowed to make
something exist. `FS_TRUNC` carries only an inode number and discards a regular file's contents down
to zero, with no length field: `O_TRUNC` is the only client anywhere in the tree, and there is no
`ftruncate()` to serve.

**Both new requests mirror the write path's leak-over-corruption ordering, in the opposite order
from each other, on purpose.** `create` allocates the inode and writes it back *before* the
directory entry names it — a failure in between orphans an inode (a leak, reclaimable by a future
`fsck`) rather than leaving a directory entry pointing at an inode that was never written. **And
nothing reaches that failure**, because `create` extends `do_write`'s "no client-controlled failure
after an allocation" rule to its own path: `reserve_slot` places the directory's slot — including
the zone its growth may need, the only `ENOSPC` a client can provoke here — *before* `alloc_inode`
claims anything. A reservation that fails has allocated nothing; one that succeeds leaves the
directory one legitimately grown block larger, which is not a leak because the parent inode names
that zone. Without that ordering the path would be the 5.10a denial of service one step later: each
failure would burn one of the image's 256 inodes for good, and unlike a leaked zone — which
`do_trunc` hands back — no amount of truncating recovers an orphaned inode. `do_trunc` writes the
zeroed inode back *before* freeing the zones it used to hold — a failure in between merely fails to
reclaim some zones, where the reverse order could leave a live inode still naming zones the
allocator has already handed to someone else. **That truncate ordering has no boot probe, and the
honest thing is to say so rather than let a passing boot imply otherwise**: proving it needs a
failure between the inode write-back and the zone free that nothing this slice can send induces —
the same class of gap slice 5.10a documented for the `dirty` half of the write-back condition,
recorded here rather than repeated by omission.

**A directory grows through the same allocator a file's data does.** `find_free_slot` tries every
existing block first — and it does not stop at the first free slot it finds, because a name
occupying a *later* block would otherwise get shadowed by a duplicate inserted ahead of it;
`Occupied` has to win over `Free` across the *whole* scan, not just within one block. Only when no
block has room does `reserve_slot` append one, and it does that through `place_zone`, the exact
function `do_write` uses for file data — so directory growth costs no second code path and inherits
the bitmap-before-pointer ordering already proved for files. The image ships `/full`, a directory
with `.` and `..` plus 62 empty files — exactly 64 entries, one block — so that a single boot-time
create is guaranteed to take the append arm; no other probe reaches it. `/etc/holey` plays the same
role for the write-back condition's other half: its first block is a hole, so writing into it
assigns a zone pointer with the file's size unchanged, which is the one case a size-only write-back
condition would silently drop.

`FS_CREATE` on a name that already exists is `EEXIST`, checked by re-resolving the name afterwards
and confirming the inode number **did not change** — the errno alone would not catch a dropped guard
that shadowed the original entry with a second one.

## init: PID 1

**init** (`userland/init/`) is the first real user process. Unlike the demo stubs it replaced, it is
a genuine boot module: `build.rs` packs it into the MXBI archive with its true proc number
(`INIT_PROC_NR = 10`), and the ordinary boot loop loads it and makes it runnable — PM does not
hand-release it. It runs at user grade, sharing the `USER_PRIV_ID` privilege (SENDREC to PM, VFS and
VM, no kernel calls) with every forked child, and it is a plain `minixrs-ipc` program — no SEF,
because it is not a server.

It is small, and it does four things in order:

1. **It says hello.** One `write` to fd 1 — `minix.rs init: hello via VFS write` — through VFS and
   the TTY driver: PID 1's own first write, from a process with no kernel calls, no grant table and
   no debug channel.
2. **It starts the battery.** It forks, and the child issues `PM_EXEC` naming the boot module
   `battery` ([below](#the-battery)). On success the child *is* the battery from then on.
3. **It reaps every child it has, until it has none.** One loop on `PM_WAIT` for any child. The
   battery is one of them, and its status is the boot's verdict, printed once. Every other child
   gets one line, `minix.rs init: reaped status=0x<hex>`.
4. **It parks**, reading fd 0 for ever and throwing away what arrives, once PM answers that there is
   no child left.

Until pre-Phase-7 chunk 6 init was the boot's whole test suite — some three thousand lines of proofs
ending in a fork loop that never stopped. Those proofs now live in the battery, and init is what
Phase 7 will replace with a real one: a PID 1 that starts a program and reaps whatever it is handed.

**The verdict is the battery's exit status, and only one status is a pass.** The battery exits with
a positive sentinel, `BATTERY_PASS` (`0x42`), after its last child has been reaped — and with no
other status does it claim that; init prints

```text
minix.rs init: battery ok
```

for exactly that status and `minix.rs init: battery FAIL status=0x<hex>` for any other exit — status
0 included. Zero is deliberately a failure: it is what a plain `exit(0)` leaves, so a pass has to be
something a battery cannot produce by accident. A battery that a signal ended is named as that:
`minix.rs init: battery FAIL killed sig=<n>`. A battery that never started prints differently:
`battery FAIL fork rc=-N` if PM refused the fork, or the child's own `battery FAIL exec rc=-N`
followed by the parent's `status=0x4500` for the child that then gave up. `status=0x100` is a
battery that ended without having reaped every child it forked
([below](#the-end-and-the-keyboards-gate)).

`battery ok` says the battery **ran to its end** — a forked child that itself forked, waited and
exited was reaped by PID 1 with its status intact, which is the chain a shell will lean on. It does
not say every proof passed: a failed proof prints its own `FAIL` line and the battery carries on to
the same exit. The two are read together.

**The verdict is keyed on the pid, not on the first child to come back**, and every other child is
reaped and named. init has children it never forked: PM hands it
[every process whose parent died first](#pids-parents-and-orphans), and in a boot with the demo
stubs on PM seeds the stubs as its children. Each one that dies gets

```text
minix.rs init: reaped status=0x<hex>
```

on fd 1 — the whole status word, and **no pid**: the line is a boot marker, and a pid is a number
any later fork moves. The status is the only thing that tells two such lines apart, so a program
that means its orphan to be recognised exits with a code nothing else uses; the battery's orphan
exits with `0xa5`, and `reaped status=0xa500` is a required line of every full boot
([below](#the-identity-and-capacity-proofs)). Stub D, which dies of its own designed fault before
init first waits, is `reaped status=0xb` — `SIGSEGV`. (Until slice 7.2 init discarded every child
that was not the battery in silence, and stopped waiting once the battery came back.)

The loop's decision is one pure function over PM's answer (`step`, host-tested). A pid is a reaped
child, and init asks again. **Anything that is not a pid ends the waiting** — `PM_WAIT` is never
issued again after it. With the battery judged, that answer is the `ECHILD` every healthy boot ends
on, and init parks without a word. With the battery still out it prints `battery FAIL wait rc=-N`
first, `ECHILD` included: PM has lost a child init holds the pid of. `ECHILD` can be final because
every forked process descends from init and PM keeps every orphan under it, so a childless init
means no forked process exists and none can appear.

**A battery that is killed is reaped like one that exited.** PM wakes a waiting parent for a death
as for an exit ([One way out](#one-way-out)), so whether the signal lands before init's wait or
during it, init's `PM_WAIT` returns with the signal in the status and the `killed sig=<n>` line is
printed. (Until pre-Phase-7 chunk 8 it was not so: a kill during the wait woke nobody, and silence
at the end of a boot could mean a death as well as a hang.)

**The park is a console read because nothing else rests.** A PID 1 with no children cannot park in
`PM_WAIT`: PM answers `ECHILD` at once, and a loop on that spins. A `read` of an empty console is
[parked inside VFS](#parking-a-console-read), so init is not runnable and costs the machine nothing
— the boot is at rest. The side effect is that once init has no child left, whatever is typed at the
console is read by init and discarded, until Phase 7 puts something better there.

**While any child lives, init rests in `PM_WAIT` instead**, blocked and not runnable. On a default
boot that is the time the battery runs. On a boot with the demo stubs it is for good: stubs A, B and
C are init's children and never exit, so that boot's init prints its verdict and stays in step 3 —
it never reaches the console read, and nothing drains what is typed after the battery ends.

**The verdict needs help from the host.** The battery finishes only on a boot that is
[fed](../build.md#feeding-the-console) and [typed at](../build.md#typing-and-the-typed-look),
because two of its children wait for console input. On any other boot it never exits, init stays in
step 3, and no verdict is printed — with nothing runnable, which is a boot at rest all the same.

## The battery

**The battery** (`userland/battery/`) is the live exercise for everything above: every proof an
ordinary user process makes of the system at boot. It is a boot module like `worker` — packed into
the MXBI archive under the name `battery`, with no proc number of its own, reachable only by `exec`
and not on the root filesystem — and it runs at the same user grade as init. It is a forked and
exec'd process that itself forks, waits and exits, which is exactly what a shell does and what
nothing did before it: until this program existed only init, a boot process, ever called `fork`.

It has no debug channel, so it reports **through the path under test**: `write()` is its only way to
say anything, and a regression takes the evidence with it. Every line it prints begins `minix.rs
battery: `. What it does, in order:

1. the console write proofs;
2. two proof children that wait for console input;
3. the filesystem, device and persistence proofs, the exec denials, and one request PM does not
   serve;
4. the rotation — three rounds of five programs;
5. processes from C — `/bin/spawn`, once;
6. the descriptor proofs — six probes by raw IPC, then `/bin/fds`, once;
7. the identity and capacity proofs — five probes by raw IPC, the last of which fills the fork pool;
8. the end — it waits for the proof children and exits.

The order is deliberate throughout: each proof runs after the ones it depends on, and a battery of
malformed requests runs after the proofs it could take down with it, so a hang points at the newest
thing rather than blacking out everything before it.

The last of them is the one request PM does not serve: the battery sends PM a request number at the
top of PM's band, which nothing is assigned to, and requires `ENOSYS` — `minix.rs battery: pm.enosys
ok`, or `pm.enosys FAIL rc=<n>` with what came back instead. As with VFS's below, the reply is the
assertion: a PM that dropped what it did not know would leave the battery blocked there for good,
which is why the probe runs after every proof that was already passing.

### The write proofs

Since slice 5.4 an ordinary process can speak. The battery writes to fd 1 and fd 2 through VFS,
which is the whole POSIX write path exercised from the one place that proves it matters: a process
with no kernel calls and no grant table. It prints a line longer than one `CDEV_WRITE` can carry
(whose tail marker only appears if VFS looped, and whose returned count it checks against what it
asked for), and four probes that must each be refused: a closed descriptor (`EBADF`), an unknown
request number (`ENOSYS` — and the *reply* is the assertion, since a dropped request would hang the
battery and the boot with it), an unmapped buffer (`EFAULT`, from the kernel's page-table walk,
which costs no page fault because the copy engine walks rather than dereferences), and a negative
length (`EINVAL`).

### The proof children

Since slice 6.5 the battery also proves the console can be *read*. Straight after the write proofs,
and before its first file read, it forks one child that calls `read(0, buf, 64)` — fd 0 is the
console in every process — and carries on without waiting for it. The child's read finds the console
empty and is [parked inside VFS](#parking-a-console-read); it stays there until
[the boot is fed](../build.md#feeding-the-console) the fixed line `minix.rs stdin`, loops until it
holds all fifteen bytes (they may arrive across several interrupts), compares them with the constant
it expects, and prints its own verdict on fd 1: `minix.rs battery: stdin ok n=15`, or a `stdin FAIL`
line saying how many bytes came and what the first was. It asks for more than the probe holds, so
trailing input in the same batch is a failure rather than something left unread behind an `ok`.
After `stdin FAIL` it exits. On a boot nobody feeds, the child simply stays parked for the whole run
and costs one fork-pool slot.

Since slice 6.8 `stdin ok` is not that child's last word. The machine has a keyboard, and fd 0 is
TTY's one input ring, which the serial line and the keyboard both fill; so the child runs the same
loop on the same descriptor a second time, for the fourteen bytes `Minix.rs kbd!` and a newline. `M`
and `!` need Shift, so the keymap's modifier is exercised; the rest are letters, a period, a space
and Enter. Nothing is in the ring, so this read parks exactly as the first did, and stays parked
until [the screen check's script](../build.md#typing-and-the-typed-look) types the line on the
virtio keyboard over QMP, a key at a time. Each key is an interrupt in the keyboard driver, a
`NOTIFY` to TTY, TTY's pull of the key records, its keymap, a byte in the ring, an echo on the
console and TTY's `NOTIFY` to VFS, so the reads return a byte or two at a time and the loop goes
round about as often as the probe is long. Then a second line on fd 1:

- `minix.rs battery: kbd ok n=14` — the bytes read are the probe;
- `minix.rs battery: kbd FAIL n=<count> first=<hex|none>`, with `stdin FAIL`'s tail — the count was
  right and the bytes were not. A keymap that ignored Shift would give `first=6d`, an `m`.

A key that was **lost** prints neither: the child comes up one byte short and stays parked, and the
failure is the missing `kbd ok`.

**The child prints no prompt, and the echo is not its doing.** TTY echoes each keyboard byte as it
accepts it, so what was typed appears on the console at the cursor before the child has read it, and
the echoed newline ends that row — `kbd ok` starts on a fresh one. The screen check asks for the row
`Minix.rs kbd!` exactly, from column 0, so the cursor has to be at the start of a row when the
typing begins and nothing else may write until it ends. A prompt cannot provide that: the child does
not know when the typing will come, and whatever another process printed in between would carry on
along the prompt's row. The script picks the moment instead, and the battery tells it when
([The end](#the-end-and-the-keyboards-gate)).

The child's exit status is its last verdict: one positive sentinel after `kbd ok`, another after
`stdin FAIL` or `kbd FAIL`, each of which it printed itself. The battery — which reaps the child by
pid whenever it happens to come back — prints `stdin FAIL no-verdict` if it exited with neither, and
`stdin FAIL killed sig=<n>` if a signal ended it; either line names the child, not the phase, and a
`stdin ok` above it in the log says the keyboard read is where it died. So there are three boots.
**Unfed**, the child never gets past its first read. **Fed but not typed at** — the feeder without
the screen check beside it — it prints `stdin ok` and stays parked on the second read instead. **Fed
and typed at**, it prints both lines and exits.

Since slice 6.6 a second child, forked straight after the first, does the same for the virtio
console — and a little more, because it is also the proof of two things no other process exercises.
Through one descriptor it:

1. **opens** `/dev/hvc0`, read-write;
2. **writes** the line `minix.rs hvc0 out` — which leaves the machine on QEMU's second chardev,
   where the feeder waits to see it before sending anything;
3. issues one **read into an address that is not mapped**. Nothing has been fed, so the read is
   parked. When the first bytes arrive VFS retries it, the driver's copy into the unmapped page is
   refused, and the child hears `EFAULT` — nothing else is a pass, and the bytes must still be
   there;
4. **reads** into a real buffer until it holds seventeen bytes — a read between the feeder's two
   pieces parks again;
5. **compares** them with `minix.rs hvc0 in` and a newline;
6. **closes** the descriptor.

Then it prints one line on fd 1, the serial console: `minix.rs battery: hvc0 ok n=17`, or `hvc0 FAIL
step=<step> …` naming the first step that did not do what it should. A driver that *loses* bytes
prints neither: the child comes up short and stays parked in step 4, and the failure is the missing
`ok`. The close is not tidiness. VFS prints `[diag vfs] pm-exit freed=1` for a process that exits
holding the last reference to one open file ([Exit, fork and exec](#exit-fork-and-exec)), and that
line is `fileio`'s to earn; a proof child that exited with `/dev/hvc0` open could print it first and
leave that proof vacuous. The battery itself closes everything it opened before it exits, for the
same reason.

The order of the two forks is load-bearing. The `read(0)` child has nothing to do before its read
and parks at once; the second child opens and writes first. So the serial reader is the older entry
in VFS's park table when the virtio console's notification arrives, and the retry walk has to
[pass over it](#parking-a-console-read) to answer the other — which is what `[diag vfs] cons.other
ok` reports. Both children hold a fork-pool slot for as long as they live. The pool begins at slot
20, which the battery itself holds; the `read(0)` child is in 21, the `/dev/hvc0` child in 22, and
the rotation's first round runs `worker` in 23, `hello` in 24, `bigprog` in 25, `fileio` in 26 and
`args` in 27 — eight of the pool's 44 slots (20 to 63) held at once. The boot trace records part of
that order and not all of it: the kernel traces only the first six forks and the first six
successful execs, so the `SYS_FORK` lines stop at slot 25 (`fileio`'s and `args`'s forks are the
seventh and eighth), while the `SYS_EXEC` lines name the battery in 20 and all five of the round, 23
to 27. Later rounds take whichever slots are free by then, and so do `spawn`, the descriptor proofs,
the identity proofs and their children after the last round. Either child can come back whenever its
console happens to be fed, so every `wait()` in the battery recognises both by pid, and a round of
the rotation that reaped one of them waits again for a child of its own.

The probe the first child replaced asserted the opposite. Until 6.5 there was a `read()` on fd 1
that expected `ENOSYS`, because TTY had no receive side; with one, that read would park the caller
for the rest of the boot. It was deleted rather than re-aimed — the console is not write-only any
more, so there is no refusal left to assert — and the count in `open.deny ok n=11` dropped by one
with it.

### The rotation

After its own proofs the battery runs other programs. `PM_FORK`; the child (`m_type == 0`) issues
`PM_EXEC` naming what it wants to become; the parent (`m_type > 0`) issues `PM_WAIT` to reap it.
Since slice 5.6 the exec target is the *caller's* choice — `PM_EXEC` carries a name or a path rather
than PM hardcoding one — and the rotation uses five:

- **`worker`** is slice 5.5's exec-ABI probe, a boot module named by its module name. It validates
  the SysV initial stack against its own `sp` and reports the verdict as its exit status, which the
  battery prints once as `exec stack ok` — keyed on the *pid* of the first `worker` it forked,
  because a `wait()` can return any child.
- **`/bin/hello`** is slice 5.6's C milestone, linked against the musl fork and, since slice 5.9,
  exec'd by absolute path off the root filesystem.
- **`bigprog`** is a module whose 2 MiB `.bss` crosses where the user stack used to sit — the user
  address map's regression fixture.
- **`/bin/fileio`** is the C file-I/O proof, by path like `hello`. See
  [C Library & musl Port](../libc/overview.md).
- **`/bin/args`** (since pre-Phase-7 chunk 7) is a C program of two source files that prints every
  argument and every environment string it was given, and a number only both files together produce.
  The rotation execs it with no argument block, so here its line is `argc=1 argv[0]=args`. It is
  there to prove the build can make a program from more than one source
  ([Adding a C program](../libc/overview.md#adding-a-c-program)), and it is the target
  [`spawn`](#processes-from-c) execs with arguments.

**A round forks all five and then reaps all five, and there are three rounds.** Forking the five
together makes them run side by side by construction — `hello`, `fileio` and `args` above all, the
three musl programs, whose overlap is what proves each process has its own thread pointer. Reaping
the whole round before the next begins means at most one `fileio` is ever alive, which matters
because it truncates and rewrites one file. And each round's children are gone before the next
round's are forked, so fork-pool slots are recycled with an advancing endpoint generation. The boot
trace does not show the later rounds' forks or execs — its heads are full by the end of the first
round — so the proof that fork, exec, teardown and reap all compose is the rotation's own `ok` line:
every one of the fifteen was forked, ran and was reaped with the right status. **It does not prove
that a slot came back.** It did while the pool was twelve slots — fifteen forks could not succeed
beside the battery and its two proof children unless reaped slots were handed out again — but those
eighteen processes fit the 44 slots of today with none ever freed. The boot's proof of recycling is
`proc.cap ok slots=44` ([The identity and capacity proofs](#the-identity-and-capacity-proofs)). The
trace adds one glimpse, where a log happens to hold it: in every log read for chunk 7 the last two
of its seven `SYS_EXIT` lines are `nr=25` and `nr=23` a second time, the second round's `bigprog`
and `worker` leaving the slots the first round's left. Three rounds, each for a reason: the first is
every program's first exec; the second runs each slot again after a teardown; the third reuses a
slot that has already been reused once, so the second round's own teardown is exercised too.

Every child's exit status is checked against what its program exits with — `worker`'s positive
sentinel, 0 for the other four. If every fork worked, every status was right and fifteen children
were reaped, the battery prints

```text
minix.rs battery: rotation ok rounds=3 n=15
```

and otherwise a `rotation FAIL round=<r> …` line for each thing that went wrong, as it happens — a
wrong status, a refused fork or exec, a failed wait — and no `ok` line. A child that a signal ended
is named as one, `rotation FAIL round=<r> pid=<p> killed sig=<n>`, whether the signal came before
the battery's `wait()` or during it, and the round still ends. What the status cannot show is a
program that exited 0 having done nothing: for the four that exit 0, their own console lines are
what prove they ran.

Until pre-Phase-7 chunk 6 the rotation never ended: init forked one program after another for as
long as the boot ran. A boot that never stops forking can never be at rest.

### Processes from C

After the rotation's last round has been reaped the battery runs one more program, once:
**`/bin/spawn`** (`userland/spawn/spawn.c`, pre-Phase-7 chunk 8). It is an ordinary C program —
`<unistd.h>`, `<sys/wait.h>`, `<signal.h>` and nothing of minix.rs's — and it proves that a C
program can start another with arguments and an environment, wait for it by pid, and kill it, all
through [the C library](../libc/overview.md#processes) onto PM. The battery forks, the child execs
it, and the battery waits for that child **by pid** rather than for any child, as
[the descriptor proofs](#the-descriptor-proofs) after it do for theirs: a proof child may come back
in the meantime, and it must not be taken for this one.

`spawn` does four things, and stops at the first that fails:

1. **Exec with arguments.** It forks a child that checks `getppid()` against the `getpid()` its
   parent took before the fork, then calls `execve("/bin/args", {"args", "one", "two", "three"},
   {"MINIXRS_PROOF=1"})`. `args` prints what arrived and exits with its `argc`. The parent waits for
   that pid and requires a normal exit with status 4.
2. **A wait that does not block.** It forks a second child, which spins for ever, and polls it once
   with `waitpid(pid, …, WNOHANG)`: the answer must be 0. The poll is on the spinner and not on the
   first child because the first may already be dead by then, and the right answer would be its pid.
3. **A kill.** `kill(pid, SIGTERM)` must answer 0, and `waitpid` must then hand that child back with
   a status that says a signal ended it, signal 15.
4. **Five refusals**, each `-1` with one errno: `kill` of the pid just reaped (`ESRCH`), `kill` of
   pid 1 (`EPERM`), `waitpid` for pid 1, which is not its child (`ECHILD`), `execve` of a relative
   path (`ENOENT`), and `execve` with an argument longer than a whole argument block (`E2BIG`). Both
   refused execs leave `spawn` running on its own image, and the line that says so is printed after
   them, by the program that asked to be replaced.

On a boot where all of it works the console and the kernel trace hold, in this order:

```text
[exec] argc=4 envc=1 …
minix.rs args: argc=4 argv[0]=args argv[1]=one argv[2]=two argv[3]=three env[0]=MINIXRS_PROOF=1
minix.rs spawn: ppid ok
minix.rs spawn: exited status=4
minix.rs spawn: wnohang ok
minix.rs spawn: killed sig=15
minix.rs spawn: denials ok n=5
minix.rs battery: spawn ok
```

The first line is the kernel's: the counts in the frame it built for `args`. The kernel traces only
the first six execs of a boot and every hundredth after, and this one is about the eighteenth, so a
second, one-line head traces the first exec that carries an argument block wherever it falls.

Three details of the program are deliberate. **The relative path it tries to exec is `worker`**, a
real boot module: PM reads a name with no leading `/` as a module name, so a C library that failed
to refuse it would turn `spawn` into `worker` and the denials line would never print — whereas a
name PM does not know would be refused by PM, hiding the missing check. **The `kill` of the reaped
pid comes first of the five**, straight after the reap. That order was once load-bearing — PM handed
a reaped pid to the very next fork — and is not since slice 7.2: the pid goes on naming nobody
across any number of forks, which is `pid.fresh`'s proof
([below](#the-identity-and-capacity-proofs)), not `spawn`'s. And **every line is one `write` from a
buffer on the stack**, with no stdio: a forked child is a copy of its parent's memory, unflushed
output included, and would print it again.

`spawn` is not one of the rotation's programs because it forks. The rotation's fork slots are named
by lines of the boot trace, and a child that forked in the middle of a round would move them; after
the rotation, `spawn` and the one child it has alive at a time take two free slots that nothing
names.

Every step has its own `FAIL` line (`minix.rs spawn: fork FAIL …`, `exited FAIL …`, and so on), and
`spawn` exits with the number of the step that failed, which the battery prints as `minix.rs
battery: spawn FAIL status=0x<hex>`. A failed `spawn` does not change the battery's own exit status:
its `FAIL` lines are what fail the boot, as with every other proof.

**The pass above needs the musl fork's process calls**, a separate commit in the fork's repository
that `external/musl` pins ([Processes](../libc/overview.md#processes)). Built against a C library
that predates them — the SDK's, until its sysroot is rebuilt — `fork()` returns `ENOSYS` and the
whole of `spawn`'s output is `minix.rs spawn: fork FAIL child=a errno=38`.

### The descriptor proofs

After `spawn`, and for the same reason after the rotation — two of the six probes fork, and so does
the exec of `/bin/fds` that follows them, and no marker may name a slot — the battery proves
[the descriptor table](#the-descriptor-table) of slice 7.1. Six probes by raw IPC, a line each, a
failed one reported and stepped over; then the same proof through the C library.

1. **`fd.inherit` — the slice's proof.** The battery opens `/etc/scratch` and forks. The child opens
   nothing: it writes five bytes through the descriptor number it was born with and exits. The
   battery reaps it by pid and asks `lseek(fd, 0, SEEK_CUR)` of its own descriptor, which it has not
   touched since the open. The answer is 5, or the two do not share an open file: `minix.rs battery:
   fd.inherit ok off=5`. Then it reads the five bytes back through that descriptor. The child does
   not close before it exits — its exit drops its reference and the battery's keeps the file open,
   which is the count VFS has to keep right.
2. **`fd.dup`.** On `/etc/motd`: a `dup` — `F_DUPFD` with argument 0, the lowest free descriptor —
   answers the next number up, four bytes read through the copy move the *original's* offset to 4,
   and the copy still reads after the original is closed. A `VFS_DUP` onto an open descriptor
   replaces it — the target then answers the source's offset, not the one its own open file had.
   `F_DUPFD` with a floor lands on the floor exactly and shares the offset too.
3. **`fd.mode`.** `/etc/scratch` opened write-only: `F_GETFL` says so, a read is `EBADF`, a
   zero-length read is `EBADF` too, and a one-byte write succeeds — the control, since a dead
   descriptor would refuse everything. Opened read-only: the converse, and a read finds exactly the
   one byte, so the refused write wrote nothing. Opened read-write: `F_GETFL` says so.
4. **`fd.deny ok n=20`.** The refusals of `VFS_DUP` and `VFS_FCNTL`, counted from two tables. The
   battery does not know how long a row is and does not import it: it duplicates a descriptor until
   VFS says `EMFILE`, each answer having to be the next number up, and the first number it could not
   have is the row's size. Three probes need the row full: `F_DUPFD` and `F_DUPFD_CLOEXEC` from
   floor 0, both `EMFILE`, and a `VFS_DUP` whose target is `-1`, which is `EBADF` — where a VFS that
   read `-1` as "the lowest free descriptor" would say `EMFILE`. Then it closes the top descriptor
   and sends seventeen more with exactly one hole in the row — the hole being both the "closed
   descriptor" several of them name and the place a wrongly accepted request would land: bad flags,
   a closed source, targets and floors on the row's edge, far past it, negative — a target of `-1`
   again, which the wrong reading would now accept into the hole — and `1 << 32` (a floor narrowed
   to 32 bits would be 0), `dup` onto itself, `F_SETFD` with a second bit, an unknown command,
   `F_SETFL`, and two that pin the precedence — bad flags from a closed source is still `EINVAL`, an
   unknown command on a closed descriptor is `EBADF`.
5. **`fd.cloexec`.** The battery forks, and the child opens `/etc/scratch` three times: plain, with
   `O_CLOEXEC`, and plain again then marked with `F_SETFD`. It asks `F_GETFD` of each, and then
   execs `/bin/fds` with the arguments `check +<kept> -<gone> -<gone>` — the three numbers VFS gave
   it. **The judge is the new image**, the only place the question can be asked: `fds check`
   requires every `+` descriptor open and every `-` one closed, and its exit status is the verdict.
   The battery prints `fd.cloexec ok` for 0, and otherwise the status whole, which says which
   descriptor was wrong.
6. **`vfs.pm`.** The battery sends VFS a `VFS_PM_FORK` and a `VFS_PM_EXEC` of its own and requires
   `EPERM` for each. The endpoints in them are nobody's, so a VFS with the check missing would
   answer `EINVAL` and touch no row — still not `EPERM`.

Then **`/bin/fds`** (`userland/fds/fds.c`), run as `spawn` is: forked, exec'd by path with no
arguments, reaped by pid. It does through `<unistd.h>` and `<fcntl.h>` what the probes above do by
hand, in eight steps with a line each, and exits 0 only if all eight passed:

```text
minix.rs fds: inherit ok off=5
minix.rs fds: dup ok
minix.rs fds: dup2 ok
minix.rs fds: dup3 ok
minix.rs fds: dupfd ok
minix.rs fds: setfd ok
minix.rs fds: getfl ok
minix.rs fds: cloexec ok
minix.rs battery: fds ok
```

Its last step is the C form of probe 5: it forks, and the child `execve`s `/bin/fds` itself as the
judge. Like `spawn` it prints each line with one `write` and no stdio, stops at its first failed
step, and exits with that step's number, which the battery prints as `minix.rs battery: fds FAIL
exit status=0x<hex>`.

**The judge asks with a write of no bytes**, not with `fcntl`, so that its verdict does not depend
on what the C library implements: VFS judges the descriptor before the length, so `write(fd,
buf, 0)` is 0 for a descriptor open for writing and `EBADF` for one that is not open. The
consequence is that a descriptor meant to survive has to be open for *writing* — a read-only one
answers `EBADF` as well, and would be read as closed — which is why both callers open theirs
read-write.

**`fds`'s last seven lines and `battery: fds ok` need the musl fork's `dup`, `dup3` and `fcntl`**
([C Library & musl Port](../libc/overview.md#descriptors)), a commit in the fork's repository that
this slice handed off and `external/musl` pins. Built against a C library that predates it, `fds` is
exactly

```text
minix.rs fds: inherit ok off=5
minix.rs fds: dup FAIL dup rc=-1 errno=38
minix.rs battery: fds FAIL exit status=0x200
```

— `fork`, `open`, `write` and `lseek` are older calls, so step 1 passes; `dup` answers `ENOSYS`.
That is what every boot printed until the submodule bump. A library older still fails a step sooner:
the SDK's own copy, which has no `fork` until its sysroot is rebuilt, gives `minix.rs fds: inherit
FAIL fork rc=-1 errno=38` and exit status 1. The six raw-IPC probes do not go through the C library
and are unaffected in every case, `fd.cloexec` included: its judge uses neither call.

In a build with no C toolchain, where `worker` is packed under `/bin/fds`' name, `fd.cloexec ok` and
`fds ok` both still print and say only that the exec and the wait worked — the stand-in exits with
`worker`'s own code, which the battery accepts there as the rotation does — and none of `fds`'s own
eight lines appears. A boot of that build shows exactly this.

### The identity and capacity proofs

Last of the proofs, after `fds ok` and after the rotation for the reason `spawn` is — four of the
five probes fork, the last until PM refuses — the battery proves
[what a process is to PM](#pids-parents-and-orphans) and how many of them every server can hold
(slice 7.2). Five probes by raw IPC, a line each, a failed one reported (`<probe> FAIL <step> …`,
fd 2) and stepped over. A sixth line comes from init.

1. **`orphan`.** The battery opens `/etc/scratch` and forks a middle process, which forks a
   grandchild, writes the grandchild's pid through the descriptor it inherited, and exits; the
   battery reaps the middle process by pid. The grandchild closes its copy of the descriptor, asks
   `PM_GETPID` until its parent is pid 1 — in a loop, bounded at 10 000 tries, because it may get to
   ask before the middle process has reached PM with its exit — prints `minix.rs battery: orphan ok
   ppid=1`, and exits with the code `0xa5`. It is no child of the battery's, which cannot wait for
   it. What collects it is init, and init's line is the second half of the proof:

   ```text
   minix.rs battery: orphan ok ppid=1
   minix.rs init: reaped status=0xa500
   ```

   **The battery does not go on until the grandchild is gone.** It reads the pid back through its
   own descriptor and asks `PM_KILL(pid, 0)` until the answer is `ESRCH` — no live process has the
   pid — bounded at 40 000 questions (`orphan FAIL gone rc=0` at the bound). The grandchild holds a
   fork slot, and probe 5 counts the pool to the last one. With init blocked in `PM_WAIT`, PM reaps
   the grandchild in the same step that ends it — the zombie, the orphans and the answer to the
   waiting parent are one stretch of `terminate` — so when the battery reads `ESRCH` the slot is
   free. One window is left: an init that is between two waits, printing another stray child's line,
   is not blocked, and the grandchild is then a zombie in its slot until init waits again. Probe 5's
   second count is for that.
2. **`orphan.zombie`.** A middle process forks a grandchild that exits at once with the code `0xa6`,
   does **not** wait for it, asks `PM_KILL(grandchild, 0)` until the answer is `ESRCH` — which is a
   zombie — and then exits. `minix.rs battery: orphan.zombie ok` says only that a process died with
   a zombie child. What PM did with the zombie is said by two other lines: `minix.rs init: reaped
   status=0xa600` is a **forbidden** line (a PM that handed the zombie to init), and probe 5 counts
   the slot PM must have given back.
3. **`pid.fresh`.** Fork a child that exits at once, reap it, and `PM_KILL(pid, 0)` is `ESRCH` — the
   control, true of any PM. Fork a second and, before reaping it, its pid is not the first's and
   `PM_KILL(first, 0)` is still `ESRCH`. A PM that reused the pid prints `pid.fresh FAIL reused
   got=<pid>`. The counter's wrap and its skipping of a held pid are host tests; two forks reach
   neither.
4. **`vm.brk`.** `VM_BRK(0)` answers the battery's break; `VM_MMAP` of one page answers an address
   `a`, read from the reply; `VM_BRK(a + 1)` — a heap whose last page would be the mapping's — is
   `ENOMEM`; `VM_BRK(0)` still answers the first break; `VM_MUNMAP` takes the page away. The probe
   touches no page ([the rule it proves](../memory/overview.md#brk)).
5. **`proc.cap`.** The battery polls its two proof children with `WNOHANG` and counts the ones still
   unreaped, `p`. Then it forks a child that forks a child, and so on, each link blocked in
   `PM_WAIT` for the one it made: a chain with every link alive and none runnable. The link PM
   refuses with `EAGAIN` is the deepest. It writes one line — `minix.rs battery: proc.cap top
   depth=<d> attempt=<n>`, a VFS request from the last slot the pool had — and exits with the code
   `0xc0 + d`; each link above reaps its child and exits with the same code, so the battery reaps
   the first link with the depth of the last. It requires `1 + p + d` to be the pool exactly:

   ```text
   minix.rs battery: proc.cap ok slots=44
   ```

   44 is formatted from `NR_SERVED_PROCS - (NR_BOOT_PROCS + NR_STUB_PROCS)`. The `top` line is not a
   marker — `d` is 41 or 42, by whether the `/dev/hvc0` child has been reaped yet.

`proc.cap` is exact to the slot, and three things ride on that. **Nothing before it leaked a slot**
— `orphan.zombie`'s zombie above all: one short is `proc.cap FAIL slots=43 …`. **A fork slot comes
back**: by now the boot has forked and reaped some thirty processes, and a chain that still finds
every slot but the battery's and the proof children's free is each of those slots returned — by PM,
and by the kernel, VM, SCHED and VFS, each of which keeps a row per slot that the next occupant
needs. This is the boot's only proof of it. **Every server's table reaches slot 63**: a link is
forked only if the kernel, VM, SCHED and VFS each took its slot, and a table left short refuses the
fork with its own errno, which the link reports (`proc.cap FAIL fork rc=<n> depth=<d>`, then the
battery's `proc.cap FAIL link status=0xf100`).

**A count that comes out short is taken again**, the poll included, up to five times
(`CAP_ATTEMPTS`). It is a backstop for the one window probe 1 leaves: `orphan`'s grandchild dead but
not yet reaped, because init was printing a line and not waiting when it died. A slot held that way
comes back at init's next wait; a leaked slot never does, so a leak is short on all five counts and
only then reported, with ` attempts=5`. A count *over* the pool, a link's failure and a refused step
are final at once.

A failed probe does not change the battery's exit status, as no proof's failure does: its `FAIL`
line is what fails the boot. The battery's **own** exit codes are pinned by a `const` assertion
there: they are pairwise distinct, and these probes' codes lie above every C program's (`0xa3`),
print as exactly four hex digits as a status, and never begin with the digit `b` — so no `reaped
status=` line of theirs can contain stub D's `0xb` or another of the battery's. What the other
programs of the boot exit with is not in that assertion: a host test in the battery reads `fds.c`,
`spawn.c` and the `argc` the boot gives `args` — it names every `#define` of those sources as an
exit code or not, and fails on one it does not name — and the rest is held by reading. No child of
the boot but the two orphan probes' grandchildren exits `0xa5` or `0xa6`; `args`, which exits with
its `argc`, could only with an `argc` of 165 or 166, and the boot execs it with 1 and with 4 and its
forker reaps it.

### The end, and the keyboard's gate

After the identity proofs the battery waits for its two proof children. When the `/dev/hvc0` child
has been reaped and the `read(0)` child is the only child left, it prints

```text
minix.rs battery: kbd wait
```

and waits again. That line, together with the child's `stdin ok`, is what
[the typing script](../build.md#typing-and-the-typed-look) waits for before it types; that section
has why the two together make the console silent until the keys arrive. The line says who is left,
not what that child is doing. It is not printed if the `read(0)` child came back first, or if a
round of the rotation was abandoned and its children might still be writing.

When the `read(0)` child has printed `kbd ok` and been reaped, the battery exits with
`BATTERY_PASS`, and [init](#init-pid-1) says `battery ok`.

The sentinel means every child the battery forked was reaped, so a battery that cannot say that
never exits with it. If a `wait()` of the rotation failed with children outstanding — or the wait
for `spawn`, or for a child of the descriptor or identity proofs, did — that round was abandoned and
its children may still be alive: `kbd wait` is withheld, and once no proof child is left to wait for
the battery exits with status 1 instead, which init reports as `battery FAIL status=0x100`. A
`wait()` that fails here, at the end, prints `end FAIL wait rc=-N` and ends the same way.

On a boot that is not fed, both children stay parked, the battery stays in `wait()`, and none of
this happens: no `kbd wait`, no exit, no verdict. Nothing is runnable, so the boot is at rest there
instead.

### The persistence probe

The root image ships `/etc/boots`, one byte holding the ASCII digit `0`. After the read path and the
device probes, and **before** any of its write probes, the battery reads the file, prints

```text
minix.rs battery: persist gen=<n>
```

and then rewrites it with the next digit: `open(O_RDWR | O_TRUNC)`, one `write`, `close` — requests
the write probes already issue, so the probe adds none to any server, and no `O_CREAT`, so a lost
directory entry cannot silently restart the count. The value must be exactly one decimal digit; an
empty file, a longer one or any other byte is `persist FAIL value`, never a guess. The counter
saturates at 9 rather than wrapping, so a much-booted image cannot read as a fresh one.

The line is printed after the read and before the rewrite, and that order is the proof's shape:
`gen=<n>` says what was on the device when this boot started. A freshly built image prints `gen=0`.
A second boot of [the same disk image](../boot/overview.md#booting-the-same-image-twice) prints
`gen=1`, which nothing can print unless the first boot's truncate and write went through VFS, MFS
and `virtio-blk` into the root partition and were still there after the machine was gone.

A failing step prints `minix.rs battery: persist FAIL <step>` and ends the probe: `open`, `read`,
`value`, `close`, then the rewrite's `reopen`, `write`, `short` and `close2`, with `rc=` where the
step answered an errno. A counter that could not be read is never rewritten.

The probe runs ahead of the write probes for two reasons. A reboot of a used image is judged by this
line alone and stopped soon after it, because the write probes — which create files that must not
exist and fill files that ship empty — were designed against a fresh image and what they do on their
own leftovers is not defined. And the generation is then read before this boot has written a single
block. The price is that the rewrite is the first filesystem write of every boot, ahead of
`fs.write`: a broken write path shows as `persist FAIL` first.

It proves that a write reaches the device and outlives the machine. It says nothing about *when* —
the flush has [its own marker](../drivers/overview.md#flush-before-the-reply) in the driver.

## The demo stubs

The demo stubs A–D are not the battery's and not init's: they are a second, older regression
battery, hand-written in assembly and installed by the kernel itself: A↔B exercise the raw
SEND/RECEIVE/SENDREC primitives from a process with no runtime at all, A's bad-pointer probes
exercise the kernel's `EFAULT` answers, C exercises the kernel→SCHED quantum-delegation round-trip,
and D exercises the page-fault→VM path and the out-of-region SIGSEGV kill (PM makes it a zombie with
status 11, and since the stubs are init's children, init's first `wait` collects it and prints
`minix.rs init: reaped status=0xb`) — coverage the battery and its programs do not provide. Since
pre-Phase-7 chunk 6 they are **off by default**: A, B and C never block, so a boot that has them is
never at rest. A kernel built with `--features boot-stubs` installs them, and CI boots one briefly
to keep their lines checked (see [Boot stubs](../build.md#boot-stubs-boot-stubs-feature)).

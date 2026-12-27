# Slice 7.1 — the descriptor model

**Status:** approved 2026-12-26 in chat; corrected in place where the build departed from it, each
correction numbered in [§7](#7-corrections-found-in-implementation). **Phase file:**
[`phase-7-userland.md`](../../plans/phase-7-userland.md#j1-descriptors-are-references-to-a-shared-open-file-table-in-vfs)
(J1, J13). **Branch:** `feature/phase-7-1-descriptor-model`.

**Goal:** a descriptor is a reference to an open file that VFS shares between the processes holding
it. A child inherits its parent's descriptors at `fork`, offsets and all; `dup`, `dup2`, `dup3` and
`fcntl` add and inspect references; a descriptor marked close-on-exec is gone in the new image.

Decisions are labelled `X1…X12` (no other series uses the letter).

## 1. What exists, and what this slice changes

Read in the source on 2026-12-26 at `16f6c4e6`; the musl fork at its pin, `85289675`.

**A descriptor is its own open file.** `servers/vfs/src/fd.rs` keeps one row of `NR_FDS` = 8 `Fd`
values per proc number, and a `Fd::File` carries its inode *and its position*. There is no shared
object behind it, so two descriptors can never share an offset, and nothing counts references.

**Every row is the same default.** Rows start as `DEFAULT_ROW` (0, 1 and 2 on TTY's console) and
`VFS_PM_EXIT` resets a row to it. A forked child therefore has a console and nothing else: VFS hears
of no fork.

**VFS hears of an exec only as a staging request.** `VFS_EXEC_STAGE` reads the file; nothing tells
VFS the exec succeeded, and the kernel's `SYS_EXEC` **unblocks the target itself**
(`kernel/src/system/do_exec.rs`, `rts_unset(RTS_RECEIVING)`), so the new image is runnable before PM
has returned from the call. PM tells VM afterwards (`vm_exec`) and accepts that VM may briefly hold
a stale view.

**Open flags are consumed at open.** `O_KNOWN` is the access mode, `O_CREAT` and `O_TRUNC`; the
access mode is accepted and ignored, and `O_CLOEXEC` is `EINVAL`.

**PM discards `VFS_PM_EXIT`'s result**
([6.6 debt 13](../../plans/phase-6-virtio.md#slice-66-virtio-console-as-a-second-cdev-backend)): a
refused send leaves the row as the dead process left it, and nothing says so.

**From C**, `dup`, `dup3` and `fcntl` are `ENOSYS`; the shim passes `openat`'s flags through, so
`O_CLOEXEC` reaches VFS's `EINVAL`.

**What changes.** A filp table in VFS and rows that reference it; four VFS requests (`VFS_DUP`,
`VFS_FCNTL`, `VFS_PM_FORK`, `VFS_PM_EXEC`); `O_CLOEXEC`; the access mode kept and enforced; PM tells
VFS of a fork and of an exec; the kernel holds an exec'd process until PM releases it; three musl
cases; a C program and battery probes that prove the lot.

## 2. Decisions

### X1 — the filp table

A new pure module, `servers/vfs/src/filp.rs`, in `fd.rs`'s shape (`*_in` helpers over a borrowed
table, host-tested). **It has no static and no `unsafe`**: the filps and the rows are one `Table {
filps, rows }` in the one `UnsafeCell` static `fd.rs` already had, because every operation that
changes a row changes a count, and one static is one borrow to keep off a SENDREC.

- A **filp** is `{ object, pos, flags, count }`: the object is `CharDev { dev, minor }` or `File {
  ino }`; `pos` is the offset (meaningless for a device); `flags` is the access mode as opened;
  `count` is the number of descriptors, in any row, that reference it. `count == 0` is a free entry.
- `NR_FILPS` = **128**, VFS-local. A table with no free entry is `ENFILE` from `open`. `dup` and
  `fork` allocate none, so they cannot hit it. **A full row is reported first**: an `open` that
  meets both limits answers `EMFILE`, the descriptor being found before a filp is taken.
- **`open(O_CREAT)` on a missing file asks for room before it creates.** `do_open` calls `fd::room`
  — a free descriptor and a free filp — ahead of `FS_CREATE`, so an open that is going to fail with
  `EMFILE` or `ENFILE` leaves no empty file behind, and answers ahead of whatever `FS_CREATE` would
  have said. It is a check, not a reservation: a reservation would need an inode that does not exist
  yet, and the check holds because VFS serves nobody else while it waits on MFS.
- A descriptor is `Option<{ filp index, cloexec }>`. Close-on-exec belongs to the **descriptor**,
  not the filp — two descriptors on one filp may differ, as POSIX has it.
- `NR_FDS` goes 8 → **16** (J1). A full row is still `EMFILE`.
- `read`, `write` and `lseek` resolve descriptor → filp and move **the filp's** `pos`. `close` drops
  one reference and frees the filp at zero. MFS still keeps no per-open state, so nothing is sent to
  it.
- The rule "never hold a borrow of the table across a SENDREC" carries over unchanged: a handler
  copies the object, position and flags out, and writes the new position back by filp index after
  the transfer. A filp cannot be freed in between — VFS is one thread and the caller is blocked.

*Rejected:* a count of filps derived from `NR_SERVED_PROCS × NR_FDS` (512, and 1024 after 7.2: every
descriptor distinct, which inheritance makes the rare case, not the common one).

### X2 — who is born with what

Every row still **starts** as the default — three references to one console filp, counted like any
other — so a process the kernel loaded at boot (`init`, the demo stubs) has its console without
asking. From there a row changes only by its owner's requests and by PM's three messages:

- **`VFS_PM_EXIT` empties the row** (every descriptor closed), where it used to reset it to the
  default.
- **`VFS_PM_FORK` replaces the child's row** with a copy of the parent's (X7).

A forked process therefore has exactly what its parent had, and "the battery's children stop relying
on a default row" falls out: they inherit the battery's 0, 1 and 2, which the battery inherited from
`init`.

`[diag vfs] pm-exit reset closed=N` changes meaning with it: every exit now closes three inherited
descriptors, so the line would print for every process. It becomes `pm-exit freed=N`, printed only
when the exit dropped the **last** reference to N filps — a file its final holder never closed. As a
marker, `pm-exit freed=1` is a prefix of `freed=10` to `freed=16`, which the old line was of nothing
while a row held 8; it is left so, no boot exiting with ten files open.

*Rejected:* rows that start empty, with `init` opening `/dev/console` three times (the honest UNIX
shape, and a change to every boot-loaded user process for no behaviour a test could see; 7.12's
getty is where a console gets opened by name).

### X3 — the access mode is kept, and enforced

The filp records `O_RDONLY` / `O_WRONLY` / `O_RDWR`. A `read` through a write-only descriptor and a
`write` through a read-only one are `EBADF`, checked before the length and the buffer (`rw::admit`)
— so a **zero-length** transfer the wrong way is `EBADF` too, not 0, which X11's judge leans on.
`F_GETFL` (X6) reports the mode. The three default console descriptors are `O_RDWR`.

There is still no permission check at `open` — that is 7.11's. This is only the descriptor honouring
what its opener asked for, which a redirection (`> file` opens write-only) will lean on.

### X4 — `O_CLOEXEC`

`fcntl::O_CLOEXEC` = `0o2000000` (musl's aarch64 value, pinned by a literal `const _`), added to
`O_KNOWN`. `VFS_OPEN` with it sets the new descriptor's close-on-exec flag; on a device node too.
`O_UNKNOWN_BIT` is derived from `O_KNOWN` and moves by itself, so the battery's flag denial keeps
aiming at a bit VFS does not honour.

Not here: `O_APPEND` (needs the file's size — 7.4's `stat`; 7.6's `>>` is its first customer),
`O_EXCL`, `O_NONBLOCK`, `O_DIRECTORY`. Each stays `EINVAL`.

### X5 — `VFS_DUP` (`VFS_RQ_BASE + 7`)

One request for `dup2` and `dup3`. **It always names its target.** Plain `dup(fd)` is not this
request: it is `VFS_FCNTL` with `F_DUPFD` and argument 0 (X6) — POSIX's own definition of `dup` —
and `F_DUPFD_CLOEXEC` for a close-on-exec copy.

| Payload | Constant            | Type | Meaning                                       |
| ------- | ------------------- | ---- | --------------------------------------------- |
| `0..4`  | `VFS_FD_OFF`        | i32  | the descriptor to duplicate                   |
| `4..8`  | `VFS_DUP_NEWFD_OFF` | i32  | the target: always a descriptor number        |
| `8..12` | `VFS_DUP_FLAGS_OFF` | i32  | `0` or `O_CLOEXEC`; any other bit is `EINVAL` |

Reply `m_type`: the new descriptor, or an errno.

- The new descriptor references **the same filp** (`count + 1`); its close-on-exec flag is the
  request's, never the old descriptor's.
- **No value of the target is special.** `EBADF` for a target outside `0..NR_FDS`, every negative
  value included: musl issues `dup2(fd, -1)` and `dup3(fd, -1, f)` as `SYS_dup3(fd, -1, f)`, both
  must fail with `EBADF`, and so `-1` cannot also mean "the lowest free descriptor".
- **`EINVAL` when the target equals the source** (`dup3`'s rule — `dup2(fd, fd)` never reaches VFS:
  musl answers it itself after an `F_GETFD`); an open target is closed first, silently, in the same
  request.
- **Errno precedence:** `EINVAL` (flags), `EBADF` (source), `EBADF` (target range), `EINVAL`
  (target == source). `EMFILE` is not reachable: the request names its descriptor and searches for
  none, so a full row does not stop it. `EMFILE` is `F_DUPFD`'s.

As approved and first built, a target of `-1` meant "the lowest free descriptor" and `dup` was this
request; the whole-branch review found what that does to `dup2(fd, -1)`
([§7](#7-corrections-found-in-implementation), item 22).

### X6 — `VFS_FCNTL` (`VFS_RQ_BASE + 8`), and lowest-free from 0

| Payload | Constant            | Type | Meaning        |
| ------- | ------------------- | ---- | -------------- |
| `0..4`  | `VFS_FD_OFF`        | i32  | the descriptor |
| `4..8`  | `VFS_FCNTL_CMD_OFF` | i32  | the command    |
| `8..16` | `VFS_FCNTL_ARG_OFF` | u64  | its argument   |

Commands, in `fcntl.rs` with musl's values: `F_DUPFD` (0) and `F_DUPFD_CLOEXEC` (1030) — a new
reference at the lowest free descriptor **at or above** the argument, `EINVAL` for an argument
outside `0..NR_FDS`, `EMFILE` when none is free, and with argument 0 exactly `dup` (X5); `F_GETFD`
(1) and `F_SETFD` (2) — the descriptor's `FD_CLOEXEC` (1): the get answers it or 0, the set answers
`OK`, and any other bit in a set is `EINVAL`; `F_GETFL` (3) — the filp's access mode. `F_GETFD` and
`F_GETFL` ignore their argument, as Linux does. Every other command is `EINVAL`, `F_SETFL` included:
there is no status flag yet that it could change. `EBADF` for a closed descriptor comes before the
command is judged. The floor of `F_DUPFD` is judged on the whole 64-bit argument, so `1 << 32` is
`EINVAL` and not floor 0.

**Allocation is lowest-free from 0 everywhere.** `alloc_in` skips 0–2 today ("nothing ever closes
them"). `dup2` and `close(0)` make that false, and a shell redirects by exactly `close(1); open(…)`.
`FIRST_FREE_FD` goes; `open` and `F_DUPFD(0)` — which is `dup` — both take the lowest free
descriptor. `VFS_DUP` allocates nothing: it is told where to land.

### X7 — `VFS_PM_FORK` (`VFS_RQ_BASE + 9`)

PM-only (`EPERM` otherwise, off `m_source`, as `VFS_PM_EXIT` is). Payload: the parent's endpoint at
`VFS_PM_FORK_PARENT_OFF` (0, i32) and the child's at `VFS_PM_FORK_CHILD_OFF` (4, i32).

VFS closes whatever the child's row holds (the boot default, or a previous occupant's leftovers if
an exit never arrived), then copies the parent's row — filp indices and close-on-exec flags — and
adds one reference per copied descriptor. It also frees any parked read recorded for the child's
slot — after the request has been judged, in one pure function (`fd::pm_fork_in`), which is why
`fd.rs` knows the park table. `EINVAL` if either proc number has no row or they are the same;
nothing changes on a refusal, the park table included. Each endpoint is used for its proc number
alone and its generation ignored, as `VFS_PM_EXIT`'s is: VFS keeps no process table to check one
against. A fork into a row that still held something prints nothing.

In PM, `handle_fork` sends it **after `SCHEDULING_START` and before the `SYS_PRIVCTL` release**: the
child is still frozen, so it cannot issue a request against a row not yet filled, and a refusal
rolls back as a failed step after `SCHEDULING_START` must (`sched_stop`, `sys_exit`, `cleanup`, the
errno to the parent). The parent is blocked in its `PM_FORK`, so its row cannot change under the
copy.

**The step after it gains a rollback of its own.** If the `SYS_PRIVCTL` release is refused, VFS has
already filled the child's row, so that rollback also sends `VFS_PM_EXIT` for the child — after the
`SYS_EXIT`, its answer read and traced as X9's is — or the dead child's row would hold the parent's
files open until the slot's next fork.

### X8 — `VFS_PM_EXEC` (`VFS_RQ_BASE + 10`), and the kernel holds the new image until PM is done

PM-only. Payload: the endpoint at `VFS_PM_EXEC_PROC_OFF` (0, i32). VFS closes every descriptor in
that row whose close-on-exec flag is set and replies `OK`; `EINVAL` for an endpoint with no row.

**It must be applied after the exec can no longer fail and before the new image runs**, and today
there is no such moment: every refusal that leaves the caller on its old image is the kernel's,
inside `SYS_EXEC`, and the same call makes the target runnable. Forked processes run in the servers'
own priority band (`servers/sched/src/policy.rs`), so a PM preempted between `SYS_EXEC` returning
and its next send lets the new image run first — with descriptors it was never meant to have.

So the kernel changes: **a successful `SYS_EXEC` leaves the target frozen on `RTS_NO_PRIV`** — the
bit a forked child is created under — instead of runnable, and PM releases it with the call it
already uses for a child, `SYS_PRIVCTL(PRIVCTL_SET_USER)`. PM's order after a successful `SYS_EXEC`
becomes: `VFS_PM_EXEC`, `VM_EXEC`, release. That also closes the same window `VM_EXEC` has had since
it was added. Every process that can exec is on the shared USER privilege (`PM_EXEC`'s callers are
PM's clients; no server or driver execs), so `SET_USER` gives it back what it had.

A refused `VFS_PM_EXEC` or `VM_EXEC` is traced and does not stop the release — the process is past
the point of no return. **A refused release ends the process** through `terminate`, with a `SIGKILL`
status, after `[diag pm] exec.release FAIL e=… rc=…` (forbidden): a process nobody can ever run must
not hold its slot and its descriptors for the rest of the boot.

Two things the release brings with it. `SYS_PRIVCTL`'s trace head is now spent by fork *and* exec
releases, one count, and no marker names a line of it. And the release writes the USER privilege
unconditionally, while **PM does not check who sends `PM_EXEC`**: a process on a dedicated privilege
slot that sent one would come out on the USER one, where exec used to preserve it. No server, driver
or stub sends the request; the check is one line when one does. An exec's sweep prints nothing.

No new kernel call, selector or payload field; `SYS_EXEC`'s reply is unchanged.

*Rejected:* telling VFS after the target is runnable, as VM is told (the race above; with uids in
7.11 a leaked descriptor is a security defect, not a curiosity). Telling VFS **before** `SYS_EXEC`
(a refused exec would have closed descriptors the caller still owns). A hide-then-commit pair of VFS
requests around `SYS_EXEC` (no kernel change, but two more round trips per exec and a third
descriptor state — hidden — that `open`'s lowest-free rule would have to know about).

### X9 — PM reads what VFS answers

`terminate` reads `VFS_PM_EXIT`'s result; anything but `OK` is `[diag pm] vfs.exit FAIL e=… rc=…`
(forbidden). `VFS_PM_FORK`'s result is an errno to the parent (X7); `VFS_PM_EXEC`'s is `[diag pm]
vfs.exec FAIL …` (forbidden). 6.6 debt 13 is paid: the refusal it describes can still happen only in
the window before VFS's first `RECEIVE`, and now says so.

### X10 — the ABI change (D8, J13)

Additive: four request numbers (`NR_VFS_MSGS` 7 → 11), their payload offsets, `O_CLOEXEC` and the
`F_*` / `FD_CLOEXEC` values. No existing value moves; `VFS_OPEN` gains an accepted flag bit.

- **Emitted to `callnr.h`:** all four numbers (the band's member-count test demands a row each) and
  the offsets C fills in by hand — `VFS_DUP_NEWFD_OFF`, `VFS_DUP_FLAGS_OFF`, `VFS_FCNTL_CMD_OFF`,
  `VFS_FCNTL_ARG_OFF`.
- **Not emitted:** `VFS_PM_FORK`'s and `VFS_PM_EXEC`'s payload offsets, as `VFS_PM_EXIT_PROC_OFF`
  never was — PM is Rust. And `O_CLOEXEC`, `F_*`, `FD_CLOEXEC` — musl's `<fcntl.h>` owns them, as it
  owns the other open flags; `fcntl.rs` pins each by literal and the fork's shim `_Static_assert`s
  them. `O_KNOWN`'s own value changes with the new bit: a derived mask no header emits, which "no
  existing value moves" is read as not covering.
- **The fork** gets a hand-off plan (`docs/superpowers/plans/2026-12-26-descriptor-model-musl.md`):
  cases for `SYS_dup`, `SYS_dup3` and `SYS_fcntl`; nothing for `openat`, whose flags already pass
  through. Executed by a separate session; the submodule bump lands in this PR.
- **The tooling repo** gets its hand-off (the sysroot rebuild); the SDK flavour's matrix row is red
  by design until then, and recorded as run.
- `CHANGELOG.md` gains an Unreleased line. No crate version moves.

### X11 — the proof

**From Rust — the battery**, after the rotation and beside `spawn`, so no fork-slot marker moves:

1. `fd.inherit` — open the scratch file, fork; the child writes 5 bytes through the inherited
   descriptor and exits; the parent reaps it and asks `lseek(fd, 0, SEEK_CUR)`. Marker `fd.inherit
   ok off=5`: **the phase file's proof for the slice**.
2. `fd.dup` — `dup` (sent as `F_DUPFD` with argument 0, X5), read 4 bytes through the copy, `lseek`
   on the original says 4; close the original and the copy still reads; `dup2` onto an open
   descriptor replaces it; `F_DUPFD` with a floor lands **exactly on** it. The copy is likewise
   required at exactly the original + 1 — both stricter than "at or above", so that a VFS allocating
   from the wrong end fails. Marker `fd.dup ok`.
3. `fd.mode` — a read through `O_WRONLY` and a write through `O_RDONLY` are both `EBADF`, a
   zero-length one of each too, with a successful transfer the right way as the control; `F_GETFL`
   reports each mode. Marker `fd.mode ok`.
4. `fd.deny` — the refusals of X5 and X6, counted: marker **`fd.deny ok n=20`**, the number
   formatted from the two probe tables — three sent with the row full, seventeen with exactly one
   hole in it. Two of the twenty are a `VFS_DUP` whose target is `-1`, once in a full row and once
   with the hole to land in: `EBADF` both times. The row's size is found by filling it; `NR_FDS` is
   not imported.
5. `fd.cloexec` — fork; the child opens one descriptor plain and one `O_CLOEXEC`, sets `FD_CLOEXEC`
   on a third with `F_SETFD`, and execs `/bin/fds check +<kept> -<gone> -<gone>`. All three are
   opened read-write, for the judge's reason below. Marker `fd.cloexec ok` for exit 0.
6. `vfs.pm ok` — `VFS_PM_FORK` and `VFS_PM_EXEC` sent by the battery are `EPERM`. The endpoints they
   carry are nobody's, so a missing gate answers `EINVAL` and touches no row.

**From C — `/bin/fds`** (`userland/fds/`), run once by the battery as `spawn` is, and the `check`
mode step 5 execs. Without arguments it does through musl what steps 1 to 3 and 5 do through raw
IPC, in **eight** steps — `inherit` (`fork` and a shared offset), `dup`, `dup2`, `dup3`, `dupfd`,
`setfd`, `getfl`, and `cloexec` (`open(O_CLOEXEC)` then `execve` of itself in `check` mode) — one
line per step, each a single `write(2)` from a stack buffer, exiting with the number of the first
failed step. Marker `minix.rs battery: fds ok`. Built against the unbumped fork it prints `inherit
ok off=5`, fails at its first `dup` with `ENOSYS`, and exits 2 — a line and a status.

**The judge, `fds check <+N|-N>…`.** Each argument carries its own sign: `+N` must be an open
descriptor in the new image, `-N` a closed one, so which is which does not hang on the order. It
asks with **a write of no bytes**, not with `fcntl`, so that the verdict does not depend on what the
C library implements and `fd.cloexec` passes against the unbumped fork: VFS judges the descriptor
before the length (X3), so the answer is 0 for a descriptor open for writing and `EBADF` for one
that is not open. The consequence is that a `+N` descriptor must be open **for writing**. Its exit
status is the verdict — 0, or a code naming the first argument that was wrong.

**In the worker-fallback flavour** `/bin/fds` is the `worker` ELF, which accepts an argument block
under that one name. `fd.cloexec ok` and `fds ok` then print having proved only an exec and a wait,
as `spawn ok` does there. Derived from the code while the slice was built, and **observed on
2026-12-27**, after the fork bump: that flavour's boot passes 293 of 325, the 32 missing being the
25 of before the slice less `pm-exit freed=1`, plus `fds`'s eight; no forbidden line.

**The kernel's hold** has no line of its own that a healthy boot could print. Its proof is the
mutation in §3.

### X12 — tests that must grow in the commit that adds the thing

`callnr.rs`'s VFS tripwires (band count, ordered/disjoint offset asserts, the `VFS_OPEN` payload
field count is untouched); `gen-c-headers`' `bands()` row list and
`every_band_member_list_matches_its_count`; `fcntl.rs`'s `every_honoured_bit_is_in_the_known_mask`.
The battery's VFS `ENOSYS` probe needed nothing: it is band-relative (`VFS_RQ_BASE + NR_VFS_MSGS`)
and moved by itself. The DS and SEF range tests, left at four VFS requests since 5.8, now loop over
all eleven.

## 3. Verification

| Behaviour                                          | Proved by                                                               |
| -------------------------------------------------- | ----------------------------------------------------------------------- |
| Filp allocation, counts, free at zero, `ENFILE`    | host tests on `filp.rs`                                                 |
| Rows: lowest-free from 0, `dup` targets, `F_DUPFD` | host tests on `fd.rs`; marker `fd.dup ok`                               |
| Fork copies the row and counts each reference      | host tests on `fd.rs`; marker `fd.inherit ok off=5`                     |
| A shared offset across `fork`, from C              | `fds`'s step line; `minix.rs battery: fds ok`                           |
| Exit empties a row and frees what it alone held    | host tests; the existing `fs.fd` and leak probes still pass             |
| Close-on-exec, by `O_CLOEXEC` and by `F_SETFD`     | host tests on the exec sweep; markers `fd.cloexec ok`, `fds ok`         |
| The access mode                                    | host tests; marker `fd.mode ok`                                         |
| The refusals of X5, X6                             | host tests; marker `fd.deny ok n=<N>`                                   |
| `VFS_PM_FORK` / `VFS_PM_EXEC` are PM's alone       | marker `vfs.pm ok`                                                      |
| PM reads VFS's answers                             | reading; no healthy boot produces a refusal (an honest "nothing moves") |
| The ABI names                                      | `callnr.rs` tripwires, `cargo test -p minixrs-gen-c-headers`            |

Mutations, each observed to move its marker or recorded as "nothing moves" (the observations are in
the plan's ledger and above each marker in `tests/qemu-boot.expected`):

- the reference increment in the fork copy removed — a child's exit frees the parent's filp:
  `fd.inherit FAIL lseek rc=-9`, and `fd.mode FAIL eof-rdonly rc=1` behind it; 11 host tests. Why
  `fd.mode` moved was not established at the time: `fd.inherit` then restored the scratch file only
  on success, so its failure left five bytes for `fd.mode` to find, and a freed filp reused under a
  stale descriptor would do it too. The restore is unconditional since the review-fix round, and the
  mutation **was run again on 2026-12-27**: `fd.inherit FAIL lseek rc=-9` still, `fd.mode ok` — so
  it was the scratch file. `/bin/fds` fails with it too (`fds: inherit FAIL lseek rc=-1 errno=9`);
  the same 11 host tests;
- the close-on-exec sweep removed — `fd.cloexec FAIL judge status=0x6700`;
- **the sweep closing every descriptor of a row that holds a marked one** — `fd.cloexec FAIL judge
  status=0x6600`, the descriptor that should have survived. (As first written, "the sweep closing
  every descriptor", of every row: not observable. The battery is itself exec'd, loses its console
  at its own exec, and the boot is mute from there — no result about the probe.)
- the access-mode check removed — `fd.mode FAIL read-wronly`; 1 host test;
- `dup`'s close of an open target removed — **no boot marker moves**; four host tests hold it. The
  leaked reference is to a file nothing later counts;
- the PM-only guards removed — `vfs.pm FAIL fork rc=-22`, and `exec rc=-22` with the second alone;
  **no host test**, the checks sitting in the dispatch arms;
- **the release removed** — the proof of the kernel's hold, the other way round: the log stops after
  the first `SYS_EXEC` (`target=20 name=battery`), with no `SYS_PRIVCTL` line and 72 markers
  missing.

Two the list first held were run last, on 2026-12-27, after the fork bump:

- **the offset kept per descriptor instead of per filp.** No longer a one-line change once X1 is
  built — the descriptor has no `pos` to keep — so it was run as its equivalent: every new
  descriptor (a fork's copy, a `dup`'s, an `F_DUPFD`'s) given an open file of its own with the
  source's offset copied. `fd.inherit FAIL lseek got=0`, `fd.dup FAIL shared-offset got=0`, `fds:
  inherit FAIL lseek rc=0 errno=0` with `battery: fds FAIL exit status=0x100`, and `pm-exit freed=1`
  missing (every exit frees three or four files of its own); `fd.mode`, `fd.deny`, `fd.cloexec` and
  `vfs.pm` hold. 25 host tests of `fd.rs` fail.
- **the kernel's hold removed with `VFS_PM_EXEC` and the release still sent.** Expected to move
  nothing on a healthy boot, since the race needs a preemption in a window of a few hundred
  instructions. **The expectation was wrong, and for a reason that has nothing to do with the
  race:** the release is `PRIVCTL_SET_USER`, which `do_privctl` grants only to a target frozen on
  `RTS_NO_PRIV`. With the freeze not set, the first exec of the boot runs at once — the battery
  prints its first line — until PM's release is refused: `[diag pm] exec.release FAIL e=20 rc=-1`,
  PM kills it as X8 rules, and `init` prints `battery FAIL killed sig=9`. Two forbidden lines, 85
  missing (fed, not typed). So the hold is held from both ends: the release-removed row shows an
  exec'd process stays frozen, and this one that an unfrozen one cannot be released. What neither
  shows is the race itself.

No boot was run between the commit that added the four requests and the one that made PM send them
(plan ruling 10): nothing sent them in between, and the second commit's boots ran the same code.

The four boots and both screen checks; the stubs-on full boot (PM's fork and exec paths change, and
the stubs' exits are the case 6.6 debt 13 describes); the three-row flavour matrix, row 1 recorded
red.

## 4. Documentation owed in the same PR

The book's VFS chapter (the fd table becomes rows over filps; read end to end), its process and exec
chapters (`fork`'s and `exec`'s new steps, the hold) and the C-library chapter's syscall table;
`servers-and-drivers.md` (`The fd table`, `Open flags and dispatch`, `handle_fork`, `terminate`, the
exec path); `kernel.md`'s exec section; `abi.md` (the four requests, the flag, what is and is not
emitted); `CHANGELOG.md`; the phase file's and `plan.md`'s 7.1 box, the capacity row for `NR_FDS`
and `NR_FILPS`, and 6.6 debt 13 struck as paid; M16 in `phase-6-prep.md`; the marker files'
commentary; `fd.rs`'s module note, whose "fork is not handled" section becomes false in the commit
that adds `VFS_PM_FORK`.

## 5. Rulings to check

| #   | Ruling                                                                                                            | If wrong                                                                        |
| --- | ----------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| X1  | `NR_FILPS` 128                                                                                                    | A VFS-local constant                                                            |
| X2  | Rows start as the console default; exit empties; `pm-exit reset closed=` becomes `freed=`                         | `init` opens its console; one marker's commentary                               |
| X3  | The access mode is enforced now, ahead of permissions                                                             | One check removed; a caller that opened read-only and writes is found by a boot |
| X4  | `O_CLOEXEC` only; `O_APPEND` waits for 7.6                                                                        | 7.6 adds it either way                                                          |
| X5  | One `VFS_DUP` for `dup2` and `dup3`, target always named; `dup` is `F_DUPFD` 0; `dup2(fd, fd)` is the C library's | A second number is additive                                                     |
| X6  | `F_DUPFD_CLOEXEC` is in; `F_SETFL` is `EINVAL`; allocation is lowest-free from 0                                  | Each is a `match` arm; the last is one constant restored                        |
| X7  | VFS is told of a fork before the child is released, and a refusal fails the fork                                  | The send moves after the release and its result becomes a trace                 |
| X8  | **The kernel freezes an exec'd process until PM releases it**, reusing `RTS_NO_PRIV`/`SET_USER`                   | A kernel revert and the after-the-fact notification, with its race written down |
| X8  | A refused release kills the process                                                                               | It stays frozen for the boot, holding a slot                                    |
| X10 | The PM-only offsets are not emitted, as `VFS_PM_EXIT_PROC_OFF` is not                                             | A header row                                                                    |
| X11 | The proofs run once after the rotation; the C proof is a new program, `/bin/fds`                                  | Steps move into `spawn`; the image holds one program fewer                      |

## 6. Out of scope

Pipes and `pipe2` (7.6); `O_APPEND`, `O_NONBLOCK`, `O_EXCL`, `F_SETFL`; file locks; `/dev/fd`;
`posix_spawn` and `__clone` (7.6); the working directory, which is also inherited at `fork` and is
7.4's; a second reader of the console (7.8); permission checks at `open` (7.11); 7.2's capacity
raise — `NR_FILPS` is re-read there.

## 7. Corrections found in implementation

Each is also written into the paragraph it corrects. "Ruling N" is a row of
[the plan's rulings table](../plans/2026-12-26-descriptor-model.md#rulings), which has what each
costs if it was wrong.

1. **One static, not two** (X1; ruling 9). `filp.rs` has no static and no `unsafe`; `fd.rs` holds
   one `Table { filps, rows }`. The spec gave `filp.rs` a static of its own.
2. **`EMFILE` before `ENFILE`** (X1; ruling 6): the descriptor is found before a filp is taken. The
   spec did not order the two.
3. **`open(O_CREAT)` checks for room before it creates** (X1; rulings 11 and 15) — found in review
   of the filp layer. Without it a refused open left the file created; `EMFILE` did so before the
   slice, `ENFILE` is new with it. A check, not a reservation.
4. **The mode is judged before the length, so a zero-length transfer the wrong way is `EBADF`** (X3;
   ruling 7). The spec's words allowed it; the build made it a property a proof depends on.
5. **`F_GETFD` and `F_GETFL` ignore their argument** (X6; ruling 14), and `F_DUPFD`'s floor is
   judged on the whole 64-bit argument, which the spec did not say and `fd.deny` probes.
6. **A fork whose release fails tells VFS the child is gone** (X7; ruling 18) — found in review. The
   spec's rollback stopped at "as a failed `SCHEDULING_START` does", which is right for a refused
   `VFS_PM_FORK` and one step short for the release after it.
7. **`VFS_PM_FORK` and `VFS_PM_EXEC` ignore the endpoint's generation**, and `fd.rs` imports the
   park table so the parked-read order is one tested function (X7; rulings 12 and 13).
8. **The line is `[diag pm] exec.release FAIL`** (X8; ruling 16); the spec named no line for a
   refused release. `SYS_PRIVCTL`'s trace head is shared by fork and exec releases.
9. **PM does not check who sends `PM_EXEC`** (X8; ruling 17). The spec's "gives it back what it had"
   is true of every caller there is, and is not enforced.
10. **The PM-only offsets are not emitted**, and `O_KNOWN`'s value moves (X10; ruling 2). The spec
    left the first to be read from `VFS_PM_EXIT_PROC_OFF`.
11. **`fd.deny` is `n=20`** — three probes with the row full and seventeen with one hole — and finds
    the row's size by filling it (X11). The spec said `n=<N>`; it was `n=19` until item 22.
12. **`fd.dup` requires exact answers** — the copy at the original + 1, `F_DUPFD` on its floor (X11;
    ruling 20).
13. **`fds check` takes `+N` and `-N`, and judges with a zero-length write** (X11; ruling 19), not
    positional arguments and `fcntl`. A kept descriptor must therefore be writable, and `fd.cloexec`
    is green against the unbumped fork.
14. **`fds` has eight steps**, not the three the spec sketched (X11): `dup3`, `dupfd`, `setfd` and
    `getfl` each have a line, and `dup` and `dup2` are separate.
15. **In the worker-fallback flavour `fd.cloexec ok` and `fds ok` prove only exec and wait** (X11;
    ruling 21); `worker` learned to accept an argument block under the name `fds`. Derived from the
    code and `worker`'s host tests, then observed on that flavour's boot of 2026-12-27.
16. **The "sweep closes every descriptor" mutation is unobservable as worded** (§3): the battery is
    itself exec'd and goes mute. A row-scoped form replaced it.
17. **`dup`'s close of an open target moves no boot marker** (§3); the spec guessed at `pm-exit
    freed=`. Four host tests hold it.
18. **Two of §3's mutations were run last, and one contradicted its prediction** (§3). `pos` per
    descriptor, which the built types no longer allow as a small change, was run as "every new
    descriptor gets its own open file" and moved what it should. The hold removed with `VFS_PM_EXEC`
    still sent was expected to move nothing; it fails the boot's first exec, because the release is
    refused for a target that was never frozen (`exec.release FAIL`, then `init: battery FAIL killed
    sig=9`). Until 2026-12-27 neither had a recorded run.
19. **The battery's VFS `ENOSYS` probe needed no edit** (X12): it was already band-relative. The DS
    and SEF range tests grew instead (ruling 4).
20. **The plan's task order needed a bridge** (X2; ruling 5): "exit empties the row" landed two
    tasks before PM's fork notification, and a recycled slot then had no console. A temporary
    `fd::restore_default` carried the gap and was deleted by the task that added `VFS_PM_FORK`.
21. **The C proof was red until the fork commit was pinned**, by the hand-off rule: `fds` was built
    and booted against the unbumped musl, where it stops at its first `dup` with `ENOSYS` — a line
    and an exit status — and the bump was the slice's last code step. With `external/musl` at the
    fork's `2fb2a93a` the default boot passes 325 of 325 (2026-12-27). The SDK flavour is red
    further than this spec foresaw: its sysroot predates `fork` as well, so `fds` stops at step 1
    there (`inherit FAIL fork rc=-1 errno=38`), not step 2.
22. **`VFS_DUP` always names its target, and `dup` is `F_DUPFD` with argument 0** (X5, X6, X11) —
    found by the whole-branch review, before the C library was edited or anything released. The spec
    made `-1` in `VFS_DUP_NEWFD_OFF` mean "the lowest free descriptor", and the build did so. But
    musl issues `dup2(fd, -1)` and `dup3(fd, -1, f)` as `SYS_dup3(fd, -1, f)`, so both would have
    succeeded as a plain `dup` where C requires `EBADF`. The in-band value is gone: any target
    outside `0..NR_FDS` is `EBADF`, `EMFILE` is no longer reachable from `VFS_DUP`, and no
    constant's value moved. `fd.deny` grew to `n=20` with two probes of exactly this, `fd.dup` and
    the row fill dup through `F_DUPFD`, and `fds`'s `dup2` step requires `dup2(fd, -1)` to fail. *If
    wrong:* a second request number for `dup`, additive.
23. **Why `fd.mode` moved under the first mutation was the scratch file** (§3) — the question found
    in review. The record said "a freed filp reused"; `fd.inherit` not restoring its scratch file
    after a failure explains the same line. The restore was made unconditional, and the mutation
    re-run on 2026-12-27 leaves `fd.mode ok`: the first record's cause was wrong.
24. **The ABI names carried their finished contracts before the code served them** (X10, X12; ruling
    1). `callnr.rs`'s doc comments described the four requests from the commit that added the
    numbers, while VFS still answered `ENOSYS` to each; the spec did not say which came first. The
    fork's hand-off reads those comments, which is why.
25. **Three answers the spec left open** (X6, X8; ruling 3): `VFS_PM_EXEC` naming an endpoint with
    no row is `EINVAL`, as `VFS_PM_FORK` is; `F_SETFD` answers `OK`; `F_GETFD` answers `FD_CLOEXEC`
    or 0. Each is in its paragraph above.
26. **`pm-exit freed=1` is a prefix of `freed=10` to `freed=16`** (X2; ruling 8). The spec renamed
    the line without saying so; with rows of 16 a process exiting with ten or more files open
    satisfies the marker too. Left: no boot does.
27. **No boot between the four requests and their first sender** (§3; ruling 10). The plan asked for
    one after the commit that added them; nothing sent them until the next commit, whose boots ran
    the same code.

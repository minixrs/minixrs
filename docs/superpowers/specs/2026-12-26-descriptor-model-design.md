# Slice 7.1 — the descriptor model

**Status:** approved 2026-12-26 in chat. **Phase file:**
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
table, host-tested; one `UnsafeCell` static behind thin wrappers).

- A **filp** is `{ object, pos, flags, count }`: the object is `CharDev { dev, minor }` or `File {
  ino }`; `pos` is the offset (meaningless for a device); `flags` is the access mode as opened;
  `count` is the number of descriptors, in any row, that reference it. `count == 0` is a free entry.
- `NR_FILPS` = **128**, VFS-local. A table with no free entry is `ENFILE` from `open`. `dup` and
  `fork` allocate none, so they cannot hit it.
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
when the exit dropped the **last** reference to N filps — a file its final holder never closed.

*Rejected:* rows that start empty, with `init` opening `/dev/console` three times (the honest UNIX
shape, and a change to every boot-loaded user process for no behaviour a test could see; 7.12's
getty is where a console gets opened by name).

### X3 — the access mode is kept, and enforced

The filp records `O_RDONLY` / `O_WRONLY` / `O_RDWR`. A `read` through a write-only descriptor and a
`write` through a read-only one are `EBADF`, checked before the length and the buffer. `F_GETFL`
(X6) reports the mode. The three default console descriptors are `O_RDWR`.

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

One request for `dup`, `dup2` and `dup3`:

| Payload | Constant            | Type | Meaning                                       |
| ------- | ------------------- | ---- | --------------------------------------------- |
| `0..4`  | `VFS_FD_OFF`        | i32  | the descriptor to duplicate                   |
| `4..8`  | `VFS_DUP_NEWFD_OFF` | i32  | the target; `-1` = the lowest free (`dup`)    |
| `8..12` | `VFS_DUP_FLAGS_OFF` | i32  | `0` or `O_CLOEXEC`; any other bit is `EINVAL` |

Reply `m_type`: the new descriptor, or an errno.

- The new descriptor references **the same filp** (`count + 1`); its close-on-exec flag is the
  request's, never the old descriptor's.
- With a target: `EBADF` for a target outside `0..NR_FDS`; **`EINVAL` when the target equals the
  source** (`dup3`'s rule — `dup2(fd, fd)` never reaches VFS: musl answers it itself after an
  `F_GETFD`); an open target is closed first, silently, in the same request.
- With `-1`: lowest free from 0 — see X6 for why 0, not 3 — and `EMFILE` when the row is full.
- **Errno precedence:** `EINVAL` (flags), `EBADF` (source), `EBADF` (target range), `EINVAL`
  (target == source), `EMFILE`.

### X6 — `VFS_FCNTL` (`VFS_RQ_BASE + 8`), and lowest-free from 0

| Payload | Constant            | Type | Meaning        |
| ------- | ------------------- | ---- | -------------- |
| `0..4`  | `VFS_FD_OFF`        | i32  | the descriptor |
| `4..8`  | `VFS_FCNTL_CMD_OFF` | i32  | the command    |
| `8..16` | `VFS_FCNTL_ARG_OFF` | u64  | its argument   |

Commands, in `fcntl.rs` with musl's values: `F_DUPFD` (0) and `F_DUPFD_CLOEXEC` (1030) — a new
reference at the lowest free descriptor **at or above** the argument, `EINVAL` for an argument
outside `0..NR_FDS`, `EMFILE` when none is free; `F_GETFD` (1) and `F_SETFD` (2) — the descriptor's
`FD_CLOEXEC` (1): the get answers it or 0, the set answers `OK`, and any other bit in a set is
`EINVAL`; `F_GETFL` (3) — the filp's access mode. Every other command is `EINVAL`, `F_SETFL`
included: there is no status flag yet that it could change. `EBADF` for a closed descriptor comes
before the command is judged.

**Allocation is lowest-free from 0 everywhere.** `alloc_in` skips 0–2 today ("nothing ever closes
them"). `dup2` and `close(0)` make that false, and a shell redirects by exactly `close(1); open(…)`.
`FIRST_FREE_FD` goes; `open`, `dup` and `F_DUPFD(0)` all take the lowest free descriptor.

### X7 — `VFS_PM_FORK` (`VFS_RQ_BASE + 9`)

PM-only (`EPERM` otherwise, off `m_source`, as `VFS_PM_EXIT` is). Payload: the parent's endpoint at
`VFS_PM_FORK_PARENT_OFF` (0, i32) and the child's at `VFS_PM_FORK_CHILD_OFF` (4, i32).

VFS closes whatever the child's row holds (the boot default, or a previous occupant's leftovers if
an exit never arrived), then copies the parent's row — filp indices and close-on-exec flags — and
adds one reference per copied descriptor. It also frees any parked read recorded for the child's
slot. `EINVAL` if either proc number has no row or they are the same; nothing changes on a refusal.

In PM, `handle_fork` sends it **after `SCHEDULING_START` and before the `SYS_PRIVCTL` release**: the
child is still frozen, so it cannot issue a request against a row not yet filled, and a refusal
rolls back exactly as a failed `SCHEDULING_START` does today (`sched_stop`, `sys_exit`, `cleanup`,
the errno to the parent). The parent is blocked in its `PM_FORK`, so its row cannot change under the
copy.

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
status: a process nobody can ever run must not hold its slot and its descriptors for the rest of the
boot.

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
  `VFS_FCNTL_ARG_OFF`. `VFS_PM_FORK`'s and `VFS_PM_EXEC`'s offsets follow whatever
  `VFS_PM_EXIT_PROC_OFF` does today (the plan's first task reads which).
- **Not emitted:** `O_CLOEXEC`, `F_*`, `FD_CLOEXEC` — musl's `<fcntl.h>` owns them, as it owns the
  other open flags; `fcntl.rs` pins each by literal and the fork's shim `_Static_assert`s them.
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
2. `fd.dup` — `dup`, read 4 bytes through the copy, `lseek` on the original says 4; close the
   original and the copy still reads; `dup2` onto an open descriptor replaces it; `F_DUPFD` with a
   floor lands at or above it. Marker `fd.dup ok`.
3. `fd.mode` — a read through `O_WRONLY` and a write through `O_RDONLY` are both `EBADF`; `F_GETFL`
   reports each mode. Marker `fd.mode ok`.
4. `fd.deny` — the refusals of X5 and X6, counted: marker `fd.deny ok n=<N>`, `N` computed from the
   probe table.
5. `fd.cloexec` — fork; the child opens one descriptor plain and one `O_CLOEXEC`, sets `FD_CLOEXEC`
   on a third with `F_SETFD`, and execs `/bin/fds check <kept> <gone> <gone>`. Marker `fd.cloexec
   ok` for exit 0.
6. `vfs.pm ok` — `VFS_PM_FORK` and `VFS_PM_EXEC` sent by the battery are `EPERM`.

**From C — `/bin/fds`** (`userland/fds/`), run once by the battery as `spawn` is, and the `check`
mode step 5 execs. Without arguments it does through musl what steps 1, 2 and 5 do through raw IPC —
`fork` and a shared offset, `dup` / `dup2` / `dup3` / `fcntl`, `open(O_CLOEXEC)` then `execve` of
itself in `check` mode — one line per step, each a single `write(2)` from a stack buffer, exiting
with the number of the first failed step. Marker `minix.rs battery: fds ok`. Built against the
unbumped fork it fails at its first `dup` with `ENOSYS`, as a line and a status.

**The kernel's hold** has no line of its own that a healthy boot could print. Its proof is the
mutation in §3.

### X12 — tests that must grow in the commit that adds the thing

`callnr.rs`'s VFS tripwires (band count, ordered/disjoint offset asserts, the `VFS_OPEN` payload
field count is untouched); `gen-c-headers`' `bands()` row list and
`every_band_member_list_matches_its_count`; `fcntl.rs`'s `every_honoured_bit_is_in_the_known_mask`;
the battery's `VFS_WRITE`-band `ENOSYS` probe, if it aims at `VFS_RQ_BASE + 7` (the plan's first
task reads which number it sends and moves it to the band's last, as `pm.enosys` was).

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

Mutations, each observed to move its marker or recorded as "nothing moves": the reference increment
in the fork copy removed (a child's exit frees the parent's filp — `fd.inherit` fails at the
`lseek`); `pos` kept per descriptor instead of per filp (`fd.inherit`, `fd.dup`); the close-on-exec
sweep removed (`fd.cloexec`); the sweep closing every descriptor (the exec'd `fds check` has no
stderr; `fd.cloexec`); the access-mode check removed (`fd.mode`); `dup2`'s close of an open target
removed (a host test; the filp leaks — and `pm-exit freed=` at the battery's exit, if anything); the
PM-only guards removed (`vfs.pm`); **the kernel's hold removed with `VFS_PM_EXEC` still sent** —
expected to move nothing on a healthy boot, since the race needs a preemption in a window of a few
hundred instructions; recorded as such, with the hold then proved the other way round: **the release
removed**, which must hang the first exec of the boot (no `init` line after its fork).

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

| #   | Ruling                                                                                          | If wrong                                                                        |
| --- | ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| X1  | `NR_FILPS` 128                                                                                  | A VFS-local constant                                                            |
| X2  | Rows start as the console default; exit empties; `pm-exit reset closed=` becomes `freed=`       | `init` opens its console; one marker's commentary                               |
| X3  | The access mode is enforced now, ahead of permissions                                           | One check removed; a caller that opened read-only and writes is found by a boot |
| X4  | `O_CLOEXEC` only; `O_APPEND` waits for 7.6                                                      | 7.6 adds it either way                                                          |
| X5  | One `VFS_DUP` for three calls; `dup2(fd, fd)` is the C library's                                | A second number is additive                                                     |
| X6  | `F_DUPFD_CLOEXEC` is in; `F_SETFL` is `EINVAL`; allocation is lowest-free from 0                | Each is a `match` arm; the last is one constant restored                        |
| X7  | VFS is told of a fork before the child is released, and a refusal fails the fork                | The send moves after the release and its result becomes a trace                 |
| X8  | **The kernel freezes an exec'd process until PM releases it**, reusing `RTS_NO_PRIV`/`SET_USER` | A kernel revert and the after-the-fact notification, with its race written down |
| X8  | A refused release kills the process                                                             | It stays frozen for the boot, holding a slot                                    |
| X10 | The PM-only offsets follow `VFS_PM_EXIT_PROC_OFF`'s emission, whichever that is                 | A header row                                                                    |
| X11 | The proofs run once after the rotation; the C proof is a new program, `/bin/fds`                | Steps move into `spawn`; the image holds one program fewer                      |

## 6. Out of scope

Pipes and `pipe2` (7.6); `O_APPEND`, `O_NONBLOCK`, `O_EXCL`, `F_SETFL`; file locks; `/dev/fd`;
`posix_spawn` and `__clone` (7.6); the working directory, which is also inherited at `fork` and is
7.4's; a second reader of the console (7.8); permission checks at `open` (7.11); 7.2's capacity
raise — `NR_FILPS` is re-read there.

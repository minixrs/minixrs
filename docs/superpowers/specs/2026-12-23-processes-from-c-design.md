# Pre-Phase-7 chunk 8 — processes from C

**Status:** approved 2026-12-23 in chat, with R10 amended (the fork is edited by a separate session,
from a hand-off plan). **Phase file:**
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-8-processes-from-c). **Branch:**
`chore/phase-7-prep-chunk-8`.

**Goal:** a C program can start another program with arguments and an environment, wait for it by
pid, and kill it — through musl, onto PM — and the status it collects tells an exit from a death.

## 1. What exists, and what this chunk changes

Read in the source on 2026-12-23 at `c68c4bc8`; the musl fork at its pin, `4501ccf4`.

**From C, nothing process-shaped reaches PM but `exit`.** The fork's shim
(`external/musl/src/minixrs/_syscall.c`) has no case for `getpid`, `getppid`, `clone`, `execve`,
`wait4`, `kill` or `tkill`; each falls to the default and returns `-ENOSYS`. `fork()` on aarch64 is
`SYS_clone(SIGCHLD, 0)`. Two files trap raw Linux `svc` past the shim: `src/process/aarch64/vfork.s`
(not listed in the fork's `MINIXRS.md`) and `src/thread/aarch64/clone.s` (`__clone`, which
`posix_spawn` reaches only after a `pipe2` that is `ENOSYS` today). The fork is aarch64-only.

**`exec` passes a name and nothing else.** `PM_EXEC` carries a 64-byte inline path at payload
`0..64`; bytes `64..96` are unused and every sender zeroes them. PM hands the kernel a 16-byte
basename in `SYS_EXEC`, and `execstack::build_initial_stack` writes a frame with `argc` fixed at 1
and an empty `envp`, staged in a 256-byte array (`INITIAL_STACK_MAX`) on the kernel stack. The
caller's old address space is still alive while that frame is built: the point of no return comes
after it. `SYS_EXEC`'s payload is free from byte 48.

**PM's wait and kill.** `PM_WAIT` reads no payload and reaps any child. The kill path
(`drain_ksigs`, fed today only by VM's `SIGSEGV`) receives the signal bitmap and ignores it: the
zombie's status stays 0, a parent already blocked in `wait` is not woken, SCHED is not told
(`SCHEDULING_STOP` is sent on the exit path only), and a rejected `SYS_EXIT` leaves the slot marked
dead. There is no `PM_KILL`. PM's dispatch ends `_ => {}`, so an unknown request — and a
`PM_GRANT_TEST` from anyone but VFS — leaves a `SENDREC` caller blocked for ever.

**Two things the phase file has wrong**, corrected in this PR. A user process calling `SYS_SETGRANT`
gets `ECALLDENIED` from the trap (the shared USER slot may not send to `SYSTEM` at all), not
`EPERM`; the conclusion — no user grants — stands. And PM is not alone in dropping unknown requests:
DS and SCHED do too. DS is allowed to by [the rule](../../conventions/servers-and-drivers.md); SCHED
has no user-reachable client and is left alone here.

**What changes.** `PM_EXEC` and `SYS_EXEC` gain an argument block; the frame ceiling becomes one
page; `PM_WAIT` takes a pid and options; a new `PM_KILL`; one termination path in PM that records
the signal, stops SCHED and wakes the parent; PM answers what it does not serve; seven musl cases;
and a C program that proves the lot.

## 2. Decisions

### P1 — the argument block: the kernel reads it from the caller (R1)

The caller builds a flat **argument block**: `argc` NUL-terminated argument strings followed by
`envc` NUL-terminated environment strings, no pointers. `PM_EXEC` names it:

| Payload  | Field                                                         |
| -------- | ------------------------------------------------------------- |
| `0..64`  | path, unchanged                                               |
| `64..72` | `PM_EXEC_ARGS_ADDR_OFF` — block address in the caller (`u64`) |
| `72..80` | `PM_EXEC_ARGS_LEN_OFF` — block length in bytes (`u64`)        |
| `80..84` | `PM_EXEC_ARGC_OFF` (`i32`)                                    |
| `84..88` | `PM_EXEC_ENVC_OFF` (`i32`)                                    |

PM forwards the four fields in `SYS_EXEC`'s free bytes (`48..72`), and the **kernel** copies the
block out of the target's old address space (`copy_from_user_as`, before the point of no return)
straight into the top of its frame buffer, then builds the pointer vectors beneath it. PM never
holds the bytes — the same shape as the image itself, which reaches the kernel through VFS's grant
and never passes through PM (5.9, D6). There is no confused deputy: the address is read only in the
address space of the target, and the target is the kernel-stamped `m_source`.

**A zero length is the old call.** `args_len == 0` gives `argc=1`, `argv[0]` = the basename, an
empty `envp` — today's frame, byte for byte — so `init`, the battery, the boot-module execs and
every existing marker are untouched. With a block, `argv[0]` is the caller's first string, as POSIX
has it; the process name stays the basename.

**Refusals, all before the point of no return** (the caller carries on, on its old image): `EINVAL`
for `argc < 1`, a negative `envc`, or a block whose NUL count is not `argc + envc` or whose last
byte is not NUL; `E2BIG` for a block longer than `PM_EXEC_ARGS_MAX` (4096, refused unread) or a
frame that does not fit; `EFAULT` for an unmapped block.

*Rejected:* PM reading the block with `SYS_COPY` and passing it on — a second copy, a 4 KiB buffer
in PM, and the kernel must validate what it is given either way. User grants — the USER slot is
shared by every user process and cannot hold a table. The MINIX shape (the caller builds the whole
frame, pointers and all, and a server relocates them) — more to validate, for no gain when the
kernel already builds the auxv.

### P2 — the frame ceiling is one page, still on the kernel stack (R2)

`INITIAL_STACK_MAX` goes from 256 to 4096 and bounds the **whole** frame: `argc`, both vectors, the
auxv and the strings. One limit, one errno. `build_initial_stack` takes the block and the two counts
in place of `argv0`; it stays in `kernel-shared`, host-tested. The buffer stays a local on the 64
KiB kernel stack. The user stack is 16 eagerly-mapped pages, so the destination is always there.

### P3 — one termination path in PM

`handle_exit` and `drain_ksigs` both end in a new `terminate(slot, status)`: `SCHEDULING_STOP`,
`SYS_EXIT`, `VFS_PM_EXIT`, mark the zombie, wake the parent if it is waiting for this child. That
fixes four things at once: a killed child's status carries its signal (low seven bits, the lowest
pending signal; `WIFSIGNALED` reads it); a kill wakes a waiting parent; SCHED hears of a kill; and
the slot is marked dead only after `SYS_EXIT` succeeds.

### P4 — `PM_WAIT` takes a pid and options (R3)

Request: `PM_WAIT_PID_OFF` (0, `i32`), `PM_WAIT_OPTIONS_OFF` (4, `i32`). Reply unchanged: the pid in
`m_type`, the status at `PM_WAIT_STATUS_OFF` (0).

- `pid > 0` waits for that child; `ECHILD` if it is not the caller's child. `pid == -1` and `pid ==
  0` both mean any child — there are no process groups, so every child is in the caller's — which
  makes today's zeroed payload mean what it always did. `pid < -1` is `ECHILD`.
- `WNOHANG` with a matching live child and no zombie replies 0. `WUNTRACED` and `WCONTINUED` are
  accepted and do nothing (nothing ever stops); any other bit is `EINVAL`.
- A blocked parent records the pid it waits for; `terminate` wakes it only for a match.

### P5 — `PM_KILL`, and what a signal does without handlers (R4, R5)

`PM_KILL = PM_RQ_BASE + 6`; `PM_KILL_PID_OFF` (0), `PM_KILL_SIG_OFF` (4); `NR_PM_MSGS` 7.

- `sig` outside `0..NSIG` is `EINVAL`. `sig == 0` probes: `OK` if the pid is a live process.
- `pid <= 0` (process groups, "everyone") is `ESRCH`: no such group exists.
- An unknown pid or a zombie is `ESRCH`. A boot server or `init` is `EPERM`.
- **No permission check between user processes.** There are no uids yet.
- **Disposition** — there are no handlers, so the default is the only one. `SIGCHLD`, `SIGURG`,
  `SIGWINCH` and `SIGCONT` are ignored, as POSIX defaults them. `SIGSTOP`, `SIGTSTP`, `SIGTTIN` and
  `SIGTTOU` are **also ignored**: nothing can stop, and terminating on `SIGTSTP` would be wrong.
  Every other signal terminates. Ignored signals reply `OK`.
- PM terminates the target directly through P3 and then replies `OK`; it does not go round through
  `SYS_KILL` and the kernel's queue. A process that kills itself gets no reply. The kernel-raised
  path (`drain_ksigs`) applies the same disposition table.

`kernel-shared::signal` gains the eight numbers the table names. musl's `<signal.h>` stays
authoritative and the generated headers still emit none; the fork's shim pins the same eight with
`_Static_assert`s so the two cannot drift silently.

### P6 — PM answers what it does not serve

`NOTIFY_MESSAGE` is handled before the dispatch (from `SYSTEM`: drain; from anyone else: dropped, as
now, so no `ENOSYS` ping-pong). An unknown request is answered `ENOSYS`. `PM_GRANT_TEST` from
anything but VFS is answered `EPERM` — define and refuse; VFS's own is a plain send and still gets
no reply.

### P7 — the musl cases (R6, R7)

| Syscall   | Onto                                                                                         |
| --------- | -------------------------------------------------------------------------------------------- |
| `getpid`  | `PM_GETPID`, `m_type`                                                                        |
| `getppid` | `PM_GETPID`, payload `0..4`                                                                  |
| `clone`   | `PM_FORK` when the flags are exactly `SIGCHLD` and the stack is 0; anything else `ENOSYS`    |
| `execve`  | `PM_EXEC` with a block built in a 4 KiB buffer on the caller's stack (always mapped)         |
| `wait4`   | `PM_WAIT`; a non-NULL `rusage` is zero-filled                                                |
| `kill`    | `PM_KILL`                                                                                    |
| `tkill`   | `PM_KILL` on the caller's own pid when the tid is the caller's (always 1); otherwise `ESRCH` |

- **`execve` refuses a path that does not start with `/`** with `ENOENT`. PM reads such a target as
  a boot-module name, which no C caller means; there is no working directory to resolve it against.
- **`vfork.s` is deleted**, so musl's generic `vfork` (a `fork`) is built instead of a raw trap.
- `tkill` is here because `raise` and `abort` use it; with it `abort()` ends in a `SIGABRT` status
  instead of an illegal instruction.
- `rt_sigprocmask` gets no case: `_Fork` ignores its result. `posix_spawn` and `system` still fail
  at `pipe2`; `__clone`'s raw trap is recorded in `MINIXRS.md` as live the day pipes land.

### P8 — `fork` does not duplicate descriptors here (the ruling the phase file asks for)

Not in this chunk. A child inherits the default row, as today; chunk 10 slices the descriptor model
(shared offsets, pipes, redirects) whole. Orphan reparenting is likewise left to chunk 10.

### P9 — the ABI change (D8)

Additive throughout: one new request number, new payload fields in bytes no sender used, and names
for offsets that existed only in doc comments (`PM_GETPID_PPID_OFF`, `PM_EXIT_STATUS_OFF`,
`PM_WAIT_*`, `PM_KILL_*`, `PM_EXEC_ARGS_*`, `PM_EXEC_ARGS_MAX`), all emitted to `callnr.h`; the
fork's hand-spelled `PM_EXIT_STATUS_OFF` is deleted. No existing value moves. The fork commit and
the `external/musl` bump land in this PR; `CHANGELOG.md` gets an Unreleased line (this is `0.3.0`'s
content; no crate version is bumped). **Nothing in the fork is edited from this session.** Its half
is a hand-off plan,
[`2026-12-23-processes-from-c-musl.md`](../plans/2026-12-23-processes-from-c-musl.md), executed by a
separate session in the fork's checkout once this branch carries the ABI names; that session signs
its own commit and the user pushes it before this PR is pushed. This session then bumps the
submodule to that commit. A second hand-off,
[`2026-12-23-processes-from-c-tooling.md`](../plans/2026-12-23-processes-from-c-tooling.md), lists
the SDK sysroot rebuild, the exported patch and the carried image-base correction for the tooling
repo.

### P10 — the proof: `spawn`, and `args` grown

A new C program, `/spawn` (`userland/spawn/`), run **once** by the battery after the rotation — not
a rotation entry, so the fork-slot markers do not move and the pool's headroom is not spent. It:

1. forks; the child checks `getppid()` against the parent's `getpid()`, then `execve`s `/args` with
   `argv = {"args", "one", "two", "three"}` and `envp = {"MINIXRS_PROOF=1"}`;
2. polls once with `WNOHANG` (expects 0), then `waitpid(pid)`s and prints the exit status — `args`
   exits with `argc` when given more than one argument, so the status is 4;
3. forks a child that spins, kills it with `SIGTERM`, waits for it by pid and prints the signal;
4. checks the refusals: `kill` of pid 1 is `EPERM`, of a reaped pid `ESRCH`, `waitpid` of a stranger
   `ECHILD`, `execve("args")` `ENOENT`, and an over-long argument `E2BIG`.

`args` prints every argument and every environment string. Its rotation line (`argc=1 argv[0]=args`)
is unchanged.

**The two standing customers.** `init` and the battery each gain a `FAIL` line for a child whose
status names a signal, replacing today's silence; their doc comments saying a kill is silent are
rewritten.

## 3. Verification

| Behaviour                                         | Proved by                                                                                  |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| Frame layout, counts, every refusal in P1         | host tests on `build_initial_stack`                                                        |
| The legacy frame is byte-identical                | host test against the old builder's output; the existing `[exec] argc=1 envc=0` markers    |
| `argv`/`envp` arrive through musl                 | marker: `args: argc=4 … argv[3]=three env[0]=MINIXRS_PROOF=1`; `[exec] argc=4 envc=1`      |
| Wait by pid, `WNOHANG`, the exit status           | host tests on `mproc`; marker `spawn: exited status=4`                                     |
| A kill's status, and the wake of a waiting parent | host tests on `mproc`; marker `spawn: killed sig=15` (the parent is in `waitpid` or not)   |
| `getpid`/`getppid`                                | marker `spawn: ppid ok`                                                                    |
| The refusals of P5, P7                            | host tests on the disposition table; marker `spawn: denials ok n=5`                        |
| Unknown request answered                          | a battery probe sends an unassigned PM number and prints `pm.enosys ok`                    |
| The ABI names                                     | `callnr.rs` tripwires grown (all six PM lists), `cargo test -p minixrs-gen-c-headers`      |
| `init`'s and the battery's verdict on a kill      | hand-run once with a child made to fault; the `FAIL` line observed, recorded in the ledger |

Mutations, each observed to move its marker or recorded as "nothing moves": the wake in `terminate`
removed (`spawn` hangs — the kill marker goes missing); the signal dropped from the status; the pid
match in the wake removed; the NUL-count check removed; the `E2BIG` bound removed; the `init`
`EPERM` guard removed.

The four boots and both screen checks, and — because the SDK-flavour CI job still does not exist —
the local three-row flavour matrix of [`ci.md`](../../conventions/ci.md). Row 1 (the SDK) cannot
pass the new markers until the tooling hand-off rebuilds its sysroot; it is run and its result
recorded as it is. Row 3's count of missing markers rises by `spawn`'s lines and `ci.md` is
corrected to the observed number. PM's dispatch changes, so the stubs-on full boot is hand-run too.

## 4. Documentation owed in the same PR

The book's process, exec and C-library chapters (the frame, the block, wait and kill, the syscall
table); `abi.md` and `servers-and-drivers.md` where they describe `PM_EXEC`, the PM band and the
always-reply rule; `kernel.md`'s exec section, including its stale "`ENOMEM`" sentence; `ci.md`'s
matrix counts; the fork's `MINIXRS.md` (the stale syscall table, `vfork.s`, `__clone`);
`CHANGELOG.md`; the capacity table and chunk 8's box in `phase-7-prep.md` and `plan.md`; the ten
marker files' commentary. PM's "one page" stack comment is corrected in passing.

## 5. Rulings to check

| #   | Ruling                                                                                                          | If wrong                                                                 |
| --- | --------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| R1  | The kernel reads the argument block from the caller; PM forwards address and counts                             | An ABI change to move it: the `PM_EXEC` fields stay, `SYS_EXEC`'s change |
| R2  | One page bounds the whole frame; `E2BIG` past it; the buffer stays on the kernel stack                          | One constant, and a static buffer if the stack proves tight              |
| R3  | `waitpid(0)` means any child; `WUNTRACED`/`WCONTINUED` are accepted no-ops                                      | A PM-only change when process groups arrive; no wire change              |
| R4  | Any user process may kill any other; boot servers and `init` are `EPERM`                                        | A check added in PM with uids; no wire change                            |
| R5  | Stop signals are ignored, not terminating; PM kills directly, not through `SYS_KILL`                            | The disposition table is one function; job control rewrites it anyway    |
| R6  | `clone` is `fork` only; `vfork` becomes `fork`; `posix_spawn`/`system` stay broken                              | Threads and pipes are Phase 7 design; nothing here to undo               |
| R7  | `execve` of a relative path is `ENOENT` in the shim; `tkill`-to-self is in scope                                | Two shim cases                                                           |
| R8  | `fork` does not duplicate descriptors; no reparenting (P8)                                                      | Chunk 10 owns both; a shell slice cannot start without the first         |
| R9  | `spawn` runs once after the rotation, not in it                                                                 | One battery step moved; markers recomputed                               |
| R10 | The fork and the tooling repo each get a hand-off plan; neither is edited from this session (the user's ruling) | A wait on the other session before the C proof can boot                  |
| R11 | SCHED's silent drop of unknown requests is left alone                                                           | Three lines in SCHED                                                     |

## 6. Out of scope

Signal handlers and masks, `SIGCHLD`, process groups, sessions, job control, orphan reparenting,
descriptor inheritance, pipes, threads, uids, `PATH` search beyond what musl's `execvp` already does
with absolute results, the x86_64 musl port, a streaming exec loader.

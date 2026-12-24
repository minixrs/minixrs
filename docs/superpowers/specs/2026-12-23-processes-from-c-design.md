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
DS, SCHED and RS do too. DS is allowed to by
[the rule](../../conventions/servers-and-drivers.md#always-reply); SCHED and RS have no
user-reachable client (RS serves no requests at all) and are left alone here.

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

PM forwards the four fields in `SYS_EXEC`'s free bytes (`48..72`: `EXEC_ARGS_ADDR_OFF`,
`EXEC_ARGS_LEN_OFF`, `EXEC_ARGC_OFF`, `EXEC_ENVC_OFF`), and the **kernel** copies the block out of
the target's old address space (`copy_from_user_as`, before the point of no return) straight to its
final place in the frame buffer, then builds the pointer vectors beneath it. **The strings sit
directly above the auxv, and the alignment padding is at the very top of the frame, above them** —
the order the frame already had, which is what lets the legacy frame stay byte-identical. One copy,
no second buffer. PM never holds the bytes — the same shape as the image itself, which reaches the
kernel through VFS's grant and never passes through PM (5.9, D6). There is no confused deputy: the
address is read only in the address space of the target, and the target is the kernel-stamped
`m_source`.

**The copy does not demand-fault.** A block in a page VM has not backed yet is `EFAULT`, like one
that is not mapped at all — which is why the C library builds its block on the stack it is running
on (P7).

**A zero length is the old call.** `args_len == 0` gives `argc=1`, `argv[0]` = the basename, an
empty `envp` — today's frame, byte for byte — so `init`, the battery, the boot-module execs and
every existing marker are untouched. With a block, `argv[0]` is the caller's first string, as POSIX
has it; the process name stays the basename.

**Refusals, all before the point of no return** (the caller carries on, on its old image): `EINVAL`
for `argc < 1`, a negative `envc`, or a block whose NUL count is not `argc + envc` or whose last
byte is not NUL; `E2BIG` for a block longer than `PM_EXEC_ARGS_MAX` (4096, refused unread) or a
frame that does not fit; `EFAULT` for an unmapped block, the copy's own errno relayed verbatim. The
block is judged **after** the image is loaded, so when the image and the block are both bad the
image's errno (`ENOENT`, `ENOEXEC`) is the answer. The block bound and the frame ceiling are the
same 4096 and the vectors always cost at least 48 bytes, so **the block bound is shadowed**: every
block it would refuse, the frame ceiling refuses too. It stays, because it is what makes an
over-long block refused *unread*.

*Rejected:* PM reading the block with `SYS_COPY` and passing it on — a second copy, a 4 KiB buffer
in PM, and the kernel must validate what it is given either way. User grants — the USER slot is
shared by every user process and cannot hold a table. The MINIX shape (the caller builds the whole
frame, pointers and all, and a server relocates them) — more to validate, for no gain when the
kernel already builds the auxv.

### P2 — the frame ceiling is one page, still on the kernel stack (R2)

`INITIAL_STACK_MAX` goes from 256 to 4096 and bounds the **whole** frame: `argc`, both vectors, the
auxv, the strings and the padding. One limit, one errno. The builder is two steps in
`kernel-shared::execstack`, host-tested, so the kernel needs one buffer and no staging copy:
`plan_initial_stack` judges the length and the two counts straight from the payload, reads nothing,
and says where in the buffer the strings belong; the kernel copies the block there;
`finish_initial_stack` validates the bytes in place and writes the vectors. `build_initial_stack`
keeps its `argv0` signature and is the legacy frame — those two steps over the one-string block
`argv0\0`. Refusals are a `FrameError`: `Invalid` is `EINVAL`, `TooBig` is `E2BIG`, and `Caller` —
the kernel's own half wrong, unreachable from user input — is `E2BIG` too, as the old builder's one
failure was. The buffer stays a local on the 64 KiB kernel stack. The user stack is 16
eagerly-mapped pages, so the destination is always there.

### P3 — one termination path in PM

`handle_exit`, `handle_kill` and `drain_ksigs` all end in a new `terminate(slot, endpoint, status)`:
`SCHEDULING_STOP`, `SYS_EXIT`, and — only if that succeeded — `VFS_PM_EXIT`, mark the zombie, wake
the parent if it is waiting for this child. That fixes four things at once: a killed child's status
carries its signal (low seven bits, the lowest pending signal *that terminates*; `WIFSIGNALED` reads
it); a kill wakes a waiting parent; SCHED hears of a kill; and the slot is marked dead only after
`SYS_EXIT` succeeds.

A refused `SYS_EXIT` changes nothing in `mproc` — the process stays live there, as it is in the
kernel — and prints `[diag pm] exit FAIL` (forbidden). The `SCHEDULING_STOP` before it is **not**
undone: the process runs kernel-scheduled from then on. No way to provoke a refusal was found. The
decisions (`mproc::kill_decide`, `ksig_decide`) change nothing; the reap happens inside
`mproc::wait` and `mproc::wake_parent`, so a handler only replies; the wake is a fresh zeroed
message, not the request being served, which a `PM_KILL` still has to answer.

### P4 — `PM_WAIT` takes a pid and options (R3)

Request: `PM_WAIT_PID_OFF` (0, `i32`), `PM_WAIT_OPTIONS_OFF` (4, `i32`). Reply unchanged: the pid in
`m_type`, the status at `PM_WAIT_STATUS_OFF` (0).

- `pid > 0` waits for that child; `ECHILD` if it is not the caller's child. `pid == -1` and `pid ==
  0` both mean any child — there are no process groups, so every child is in the caller's — which
  makes today's zeroed payload mean what it always did. `pid < -1` is `ECHILD`.
- `WNOHANG` with a matching live child and no zombie replies 0, with status 0. `WUNTRACED` and
  `WCONTINUED` are accepted and do nothing (nothing ever stops); any other bit is `EINVAL`.
- A blocked parent records the pid it waits for; `terminate` wakes it only for a match.
- **Errno precedence:** `EINVAL` (an option bit) before the table is consulted, then `ECHILD`.
- A reaped pid in `m_type` is always above 0 — 0 is `WNOHANG`'s "nothing yet", and the one process
  with pid 0, PM, is nobody's waited child.

### P5 — `PM_KILL`, and what a signal does without handlers (R4, R5)

`PM_KILL = PM_RQ_BASE + 6`; `PM_KILL_PID_OFF` (0), `PM_KILL_SIG_OFF` (4); `NR_PM_MSGS` 7.

- `sig` outside `0..NSIG` is `EINVAL`. `sig == 0` probes: `OK` if the pid is a live user process.
- `pid <= 0` (process groups, "everyone") is `ESRCH`: no such group exists.
- An unknown pid or a zombie is `ESRCH`. A boot server or `init` is `EPERM` — **whatever the signal,
  the probe included**: `kill(1, 0)` is `EPERM`, not `OK`. POSIX has signal 0 run the same checks as
  a real signal.
- **Errno precedence:** `EINVAL` (the signal), then `ESRCH`, then `EPERM`, then the probe, then the
  disposition.
- **No permission check between user processes.** There are no uids yet.
- **Disposition** — there are no handlers, so the default is the only one. `SIGCHLD`, `SIGURG`,
  `SIGWINCH` and `SIGCONT` are ignored, as POSIX defaults them. `SIGSTOP`, `SIGTSTP`, `SIGTTIN` and
  `SIGTTOU` are **also ignored**: nothing can stop, and terminating on `SIGTSTP` would be wrong.
  Every other signal terminates. Ignored signals reply `OK`.
- PM terminates the target directly through P3 and then replies `OK`; it does not go round through
  `SYS_KILL` and the kernel's queue. A process that kills itself gets no reply — "itself" judged on
  the target's stored endpoint against the kernel-stamped `m_source`, not on a pid from the payload.
  If the kernel refuses the exit, the kernel's errno is the reply, verbatim. The kernel-raised path
  (`drain_ksigs`) applies the same disposition table.

`kernel-shared::signal` gains **nine** numbers: the eight the table names, and `SIGABRT` (6), which
`abort()` raises through `tkill` and whose status a parent then reads. The numbers are **musl's**
(the Linux numbering on aarch64), not MINIX 3's — `SIGCHLD` is 17 here and 20 there — because a C
`kill` puts musl's number on the wire untranslated. musl's `<signal.h>` stays authoritative and the
generated headers still emit none; the fork's shim pins the numbers with `_Static_assert`s so the
two cannot drift silently.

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
- **The block is built on the caller's stack, never the heap**: the kernel's copy does not
  demand-fault (P1), the stack is eagerly mapped, and a heap page may not be backed yet. A block
  that would overflow the 4 KiB buffer is `E2BIG` from the shim, before `PM_EXEC` is sent.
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
fork's hand-spelled `PM_EXIT_STATUS_OFF` is deleted. **`SYS_EXEC`'s four new offsets are not
emitted**, like the rest of that call's payload: PM alone calls it, PM is Rust, and a constant no C
reads is better absent than frozen. One additive public module beside the wire,
`kernel-shared::wstatus` (`decode`, `WaitStatus`): the reading of the status word that `init` and
the battery share, strict in both directions, and emitted to no C header. No existing value moves.
The fork commit and the `external/musl` bump land in this PR; `CHANGELOG.md` gets an Unreleased line
(this is `0.3.0`'s content; no crate version is bumped). **Nothing in the fork is edited from this
session.** Its half is a hand-off plan,
[`2026-12-23-processes-from-c-musl.md`](../plans/2026-12-23-processes-from-c-musl.md), executed by a
separate session in the fork's checkout once this branch carries the ABI names; that session signs
its own commit and the user pushes it before this PR is pushed. This session then bumps the
submodule to that commit. A second hand-off,
[`2026-12-23-processes-from-c-tooling.md`](../plans/2026-12-23-processes-from-c-tooling.md), lists
the SDK sysroot rebuild, the exported patch and the carried image-base correction for the tooling
repo.

### P10 — the proof: `spawn`, and `args` grown

A new C program, `/bin/spawn` (`userland/spawn/`), run **once** by the battery after the rotation —
not a rotation entry, so the fork-slot markers do not move and the pool's headroom is not spent. The
battery forks, execs it with no argument block, and waits for it **by pid**. It:

1. forks child A; A checks `getppid()` against the `getpid()` its parent took before the fork, then
   `execve`s `/bin/args` with `argv = {"args", "one", "two", "three"}` and `envp =
   {"MINIXRS_PROOF=1"}`. The parent `waitpid(A)`s and requires a normal exit with status 4 — `args`
   exits with `argc` when given more than one argument;
2. forks child B, which spins for ever, and polls **B** once with `WNOHANG` (expects 0). Not A: A
   may already have exited by the time its parent polls, and then the right answer is A's pid — a
   race no marker can sit on. B cannot have exited;
3. kills B with `SIGTERM`, waits for it by pid and requires a status that names signal 15;
4. checks five refusals, in this order: `kill(B, 0)` is `ESRCH` (B has been reaped), `kill(1,
   SIGTERM)` is `EPERM`, `waitpid(1)` is `ECHILD`, `execve("worker")` is `ENOENT`, and an argument
   longer than a whole block is `E2BIG`.

**No fork between reaping B and `kill(B, 0)`.** PM reuses a pid at once — a fork takes the highest
current pid plus one — so "B's pid names no process" holds only until the next fork; that denial is
the first of the five for that reason. **The relative exec names `worker`, a real boot module**:
were the library to pass it on, PM would exec it and the process would become `worker`, so the
denials line would never print — with `"args"`, a name PM does not know, PM's own `ENOENT` would
have hidden a missing refusal. **The `E2BIG` denial is refused in the C library**, before `PM_EXEC`
is sent, so it proves the shim's bound and not the kernel's; the kernel's refusals are `execstack`'s
host tests' — and, since the second review, the battery's (`exec.deny`'s eleven argument-block
probes, raw `PM_EXEC`s that reach `do_exec`). Each line is one `write(2)` from a stack buffer, with
no stdio buffer to be inherited across a `fork`; `spawn` stops at its first failed step and exits
with that step's number.

`args` prints every argument and every environment string. Its rotation line (`argc=1 argv[0]=args`)
is unchanged.

**The kernel's line for it.** `spawn`'s exec of `/bin/args` is about the eighteenth successful exec
of the boot, past `EXEC_TRACE_HEAD` (6) and short of the hundredth, so its `[exec] argc=4 envc=1`
would never print. A second head, `EXEC_ARGS_TRACE_HEAD = 1`, traces the first successful exec that
carries a block wherever it falls.

**What the battery makes of it.** `minix.rs battery: spawn ok` for exit 0. A `spawn` failure does
not change the battery's exit status — its forbidden lines fail the boot, the rule every proof
follows — except that a failed by-pid wait leaves a child that may be alive, and ends the battery
early as an abandoned round does. In the worker-fallback flavour the stand-in's exit code is
accepted, so that boot prints `spawn ok` without `spawn` having run.

**The two standing customers.** `init` and the battery each gain a `FAIL … killed sig=<n>` line for
a child whose status names a signal, replacing today's silence; their doc comments saying a kill is
silent are rewritten. Both read the status with `kernel-shared::wstatus::decode`, and the `killed`
spelling covers every reap the battery makes — the rotation's, the exec-stack verdict's, the two
proof children's and `spawn`'s.

## 3. Verification

| Behaviour                                         | Proved by                                                                                   |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| Frame layout, counts, every refusal in P1         | host tests on `build_initial_stack`                                                         |
| The legacy frame is byte-identical                | host test against the old builder's output; the existing `[exec] argc=1 envc=0` markers     |
| `argv`/`envp` arrive through musl                 | marker: `args: argc=4 … argv[3]=three env[0]=MINIXRS_PROOF=1`; `[exec] argc=4 envc=1`       |
| Wait by pid, `WNOHANG`, the exit status           | host tests on `mproc`; markers `spawn: exited status=4`, `spawn: wnohang ok`                |
| A kill's status, and the wake of a waiting parent | host tests on `mproc`; marker `spawn: killed sig=15` (the parent is in `waitpid` or not)    |
| `getpid`/`getppid`                                | marker `spawn: ppid ok`                                                                     |
| The refusals of P5, P7                            | host tests on the disposition table; marker `spawn: denials ok n=5`                         |
| Unknown request answered                          | a battery probe sends `PM_RQ_BASE + 0xFF`, the last of PM's band, and prints `pm.enosys ok` |
| The ABI names                                     | `callnr.rs` tripwires grown (all six PM lists), `cargo test -p minixrs-gen-c-headers`       |
| `init`'s and the battery's verdict on a kill      | hand-run once with a child made to fault; the `FAIL` line observed, recorded in the ledger  |

Mutations, each observed to move its marker or recorded as "nothing moves": the wake in `terminate`
removed (written as "`spawn` hangs — the kill marker goes missing"; observed, the battery hangs
sooner, at the rotation's first `wait`, and no `spawn` line prints at all); the signal dropped from
the status; the pid match in the wake removed (observed: one `mproc` host test fails and **no boot
marker moves**, since `spawn` never waits by pid for one of two live children); the NUL-count check
removed; the `E2BIG` bound removed — **the `INITIAL_STACK_MAX` check**, since the `PM_EXEC_ARGS_MAX`
check is shadowed by it (P1) and removing that one alone moves nothing; the `init` `EPERM` guard
removed. `spawn`'s own `E2BIG` denial is refused in libc and reaches none of the kernel's checks, so
the kernel-side mutations are judged by `execstack`'s host tests, not by a boot marker. (The second
review found that this left `do_exec`'s own half of a refusal — the copy from the old address space,
the teardown of the fresh one — run by nothing at all, and added the battery's block probes; their
mutations are recorded in `tests/qemu-boot.expected` and the plan's ledger.)

The `pm.enosys` probe's number is the **last** of PM's band and not the first unassigned one
(`PM_RQ_BASE + NR_PM_MSGS`), which chunk 8 itself had just turned into `PM_KILL`: the top of the
band cannot quietly become a real request, and two const-asserts in the battery hold that.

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

Rulings made during the build are in
[the plan's Rulings section](../plans/2026-12-23-processes-from-c.md#rulings), each with its cost if
wrong.

## 6. Out of scope

Signal handlers and masks, `SIGCHLD`, process groups, sessions, job control, orphan reparenting,
descriptor inheritance, pipes, threads, uids, `PATH` search beyond what musl's `execvp` already does
with absolute results, the x86_64 musl port, a streaming exec loader.

## 7. Corrections found in implementation

Each is also written into the paragraph it corrects.

1. **The programs are `/bin/spawn` and `/bin/args`**, not `/spawn` and `/args` (P10): every C
   program is installed under `/bin`.
2. **`WNOHANG` polls the spinning child**, not the exec'd one, which may already be dead (P10) — a
   race in the proof as first written. It earned a marker of its own, `spawn: wnohang ok`.
3. **The strings go directly above the auxv, with the padding at the very top** (P1), not "into the
   top of the frame buffer": that is the order the frame already had, and byte-identity of the
   legacy frame requires it.
4. **The builder is `plan_initial_stack` + `finish_initial_stack`**, and `build_initial_stack` keeps
   its signature as the legacy builder (P2), rather than taking the block itself — the split is what
   lets the kernel copy the block once, into its final place.
5. **`kill(pid, 0)` on a boot server or `init` is `EPERM`**, not `OK` (P5): the text read both ways,
   and POSIX checks permission first. The errno precedences of P4 and P5 are now stated.
6. **Nine signal numbers, not eight** (P5): `SIGABRT` too, for `abort`'s status. And the numbers are
   musl's, not MINIX 3's — `signal.rs`'s module doc had claimed MINIX's.
7. **The `E2BIG` mutation must remove the `INITIAL_STACK_MAX` check** (§3): the block bound is
   shadowed by the frame ceiling.
8. **The relative-exec denial is `execve("worker")`**, not `execve("args")` (P10): only a name PM
   would really exec proves the library refused it.
9. **`kernel-shared::wstatus`** exists (P9, P10): the status decode `init` and the battery share,
   which the spec had not named.
10. **`EXEC_ARGS_TRACE_HEAD`** exists (P10): without it §3's `[exec] argc=4 envc=1` marker is a line
    no boot prints.
11. **The `pm.enosys` probe sends `PM_RQ_BASE + 0xFF`** (§3), not merely "an unassigned number".
12. **Plan tasks 6 and 7 ran in the other order**: `spawn` was built against the unbumped musl,
    where it failed at its first `fork()` with `ENOSYS` — as a line and an exit status, by design —
    until the fork commit was pinned.
13. **`SYS_EXEC`'s new offsets are not emitted to C** (P9), and a bad block is judged after the
    image is loaded (P1).
14. **RS drops unknown requests too** (§1), beside DS and SCHED — found in the documentation pass.
15. **The wake mutation hangs the rotation, not `spawn`** (§3): every waiting parent depends on the
    wake in `terminate`, and the battery's first `wait` comes long before `spawn` runs.
16. **The pid-match mutation moves nothing at boot** (§3): the `mproc` host test
    `a_parent_waiting_for_a_is_not_woken_by_b` is its only proof.

# Processes from C — the musl half (hand-off to the fork's checkout)

> **This plan is executed in a different repository, in a different session.** Nothing here is
> edited or applied from the minixrs session that wrote it. The fork signs its own commit; the user
> pushes it. This file is the specification that session works from.

**Companion plan:** [`2026-12-23-processes-from-c.md`](./2026-12-23-processes-from-c.md) (the
minixrs half).\
**Spec:**
[`../specs/2026-12-23-processes-from-c-design.md`](../specs/2026-12-23-processes-from-c-design.md) —
P1, P4, P5, P7 and P9 are the ones this plan implements the C side of.\
**Where:** the fork's checkout, `~/src/minixrs-forks/musl-minixrs`, on a new branch
`feature/chunk8-processes` off `minixrs` (`ff8769aa`, the merge of `4501ccf4`). **Not**
`external/musl` inside the minixrs tree.

## Ordering

```
1. minixrs branch carries the ABI names   — done: bd0ee983 on chore/phase-7-prep-chunk-8 (plan task 1)
2. this plan                              — the fork commit, built against that branch's generated headers
3. the user pushes the fork branch        — and merges it to `minixrs`
4. minixrs bumps external/musl            — plan task 6, then the C proof boots
5. the tooling hand-off                   — the SDK sysroot rebuild
```

Do not start before step 1: the shim includes `<minixrs/callnr.h>` and the names below do not exist
until then. Generate them from the minixrs checkout **on that branch** with `cargo gen-c-headers`;
they land in `target/gen-c-headers/include/minixrs/`.

## The wire, as the generated header names it

Every offset is into the 96-byte payload. Use the existing `put_i32`, `put_u64` and `get_u64`
helpers, and **add a `get_i32`** beside them (there is none yet; it is `get_u64`'s mirror over four
bytes — do not read an `i32` field with `get_u64`). Zero the message first.

| Request     | Request payload                                                                                                                                                                               | Reply                                                                                         |
| ----------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------- |
| `PM_GETPID` | none                                                                                                                                                                                          | `m_type` = pid; `PM_GETPID_PPID_OFF` (i32) = parent pid                                       |
| `PM_FORK`   | none                                                                                                                                                                                          | `m_type` = child pid in the parent, 0 in the child, or `-errno`                               |
| `PM_EXEC`   | path at `PM_EXEC_PATH_OFF`, NUL-padded, at most `PM_EXEC_PATH_MAX - 1` bytes; `PM_EXEC_ARGS_ADDR_OFF` (u64); `PM_EXEC_ARGS_LEN_OFF` (u64); `PM_EXEC_ARGC_OFF` (i32); `PM_EXEC_ENVC_OFF` (i32) | none on success (the call does not return); `m_type` = `-errno` on failure                    |
| `PM_WAIT`   | `PM_WAIT_PID_OFF` (i32); `PM_WAIT_OPTIONS_OFF` (i32)                                                                                                                                          | `m_type` = pid, 0 (`WNOHANG`, nothing ready) or `-errno`; `PM_WAIT_STATUS_OFF` (i32) = status |
| `PM_KILL`   | `PM_KILL_PID_OFF` (i32); `PM_KILL_SIG_OFF` (i32)                                                                                                                                              | `m_type` = 0 or `-errno`; none if the caller killed itself                                    |

The **argument block** is `argc` NUL-terminated argument strings followed by `envc` NUL-terminated
environment strings, concatenated, no pointers, at most `PM_EXEC_ARGS_MAX` bytes. The kernel reads
it out of the caller's memory, so it must be mapped when `PM_EXEC` is sent.

## The edits

All in `src/minixrs/_syscall.c` unless said otherwise. Follow the file's existing shape: one
`static` function per syscall, a `case` in `__minixrs_syscall`, results through `call()`.

1. **`SYS_getpid`** → `PM_GETPID`, return `m_type`. **`SYS_getppid`** → `PM_GETPID`, return the
   `i32` at `PM_GETPID_PPID_OFF` (or the negative `m_type` if the call failed).
2. **`SYS_clone`** → `PM_FORK` **only** when the flags argument is exactly `SIGCHLD` and the stack
   argument is 0 (what `_Fork` passes on aarch64). Anything else returns `-ENOSYS`.
3. **`SYS_execve(path, argv, envp)`**:
   - `path[0] != '/'` → `-ENOENT` (PM would read it as a boot-module name; spec P7). `/bin/spawn`
     proves this with `execve("worker", …)`: `worker` is a real boot module, so without the refusal
     the caller is replaced by it.
   - `strlen(path) >= PM_EXEC_PATH_MAX` → `-ENAMETOOLONG`.
   - Build the block in a `char buf[PM_EXEC_ARGS_MAX]` **on the stack** (the user stack is eagerly
     mapped; heap pages are not, and the kernel copy answers `EFAULT` for a lazy page). Count `argc`
     and `envc` as the strings are appended; a `NULL` `argv` or `envp` is an empty vector. A block
     that would overflow the buffer → `-E2BIG`. `argc == 0` → `-EINVAL`.
   - Send; on a reply, return its `m_type` (a successful exec never replies).
4. **`SYS_wait4(pid, status, options, rusage)`** → `PM_WAIT`. On a positive reply store the status
   through `status` if non-NULL. A non-NULL `rusage` is zero-filled on success. Note `waitpid`
   arrives through the cancellable path (`syscall_cp.s`), which already lands in the shim.
5. **`SYS_kill(pid, sig)`** → `PM_KILL`.
6. **`SYS_tkill(tid, sig)`** — `raise` and `abort` use it. If `tid` is the caller's (the shim's
   `set_tid_address` answer, 1): `PM_GETPID`, then `PM_KILL` on that pid. Any other tid → `-ESRCH`.
7. **`_Static_assert`s** beside the kill case pinning the eight numbers PM's disposition table uses,
   so `<signal.h>` and `kernel-shared::signal` cannot drift silently: `SIGCHLD == 17`, `SIGCONT ==
   18`, `SIGSTOP == 19`, `SIGTSTP == 20`, `SIGTTIN == 21`, `SIGTTOU == 22`, `SIGURG == 23`,
   `SIGWINCH == 28`; and `SIGABRT == 6` (what `abort` raises), `SIGKILL == 9`, `SIGSEGV == 11`,
   `SIGTERM == 15`, which were already shared. Likewise `WNOHANG == 1`, `WUNTRACED == 2`,
   `WCONTINUED == 8`.
8. **`src/minixrs/minixrs_internal.h`**: delete the hand-spelled `#define PM_EXIT_STATUS_OFF 0` and
   its comment — the generated `callnr.h` now emits it. The VM offsets stay.
9. **Delete `src/process/aarch64/vfork.s`.** It traps raw Linux `svc` past the shim; with it gone
   musl builds the generic `src/process/vfork.c`, which is a `fork`. Confirm from the build log (or
   `nm lib/libc.a`) that `vfork` now comes from the C file.
10. **`MINIXRS.md`**: bring the "Implemented syscalls" table up to date (it lists the first six; the
    shim has had fourteen since `4501ccf4`, twenty-one after this); under "Linux traps that
    deliberately remain", note `vfork.s` is gone and that `src/thread/aarch64/clone.s` (`__clone`)
    is reachable from `posix_spawn` **the day `pipe2` stops answering `ENOSYS`**, not only "when
    threads exist". Update the `default:` comment and the header comment in `_syscall.c` the same
    way: `rt_sigprocmask` deliberately has no case (`_Fork` ignores its result).

**Not in scope:** `rt_sigprocmask`, `rt_sigaction`, `pipe2`, `dup3`, `posix_spawn`, threads, the
x86_64 port, any startup-code change (the kernel's frame already is what `__libc_start_main` reads).

## Verification

From the **minixrs** checkout, on `chore/phase-7-prep-chunk-8`, without editing it:

```sh
cargo gen-c-headers
MUSL_SRC=~/src/minixrs-forks/musl-minixrs tools/build-musl.sh --force
```

`--force` is required: the script's stamp keys on the musl SHA and the toolchain, so neither an
uncommitted edit nor a header-only ABI change invalidates it. The build must be warning-clean and
the errno value check at its end must pass. That is as far as this session can prove it — the boot
that exercises these cases is `/bin/spawn`, in the minixrs half (plan tasks 6 and 8). It is already
built and installed on that branch: against the fork as it is before this plan, its whole output is
`minix.rs spawn: fork FAIL child=a errno=38`.

## Commit and hand back

One commit on `feature/chunk8-processes`, GPG-signed and `--signoff`ed, never `--no-verify`.
Suggested subject: `minixrs: getpid/getppid/fork/execve/wait4/kill/tkill onto PM`. **Do not push**
without the user's approval. Report the commit SHA: the minixrs session pins `external/musl` to it
(or to its merge on `minixrs`), and D8 requires that bump and the OS change to land in one PR.

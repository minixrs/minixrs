# The descriptor model — the musl half (hand-off to the fork's checkout)

> **This plan is executed in a different repository, in a different session.** Nothing here is
> edited or applied from the minixrs session that wrote it. The fork signs its own commit; the user
> pushes it. This file is the specification that session works from.

**Companion plan:** [`2026-12-26-descriptor-model.md`](./2026-12-26-descriptor-model.md) (the
minixrs half).\
**Spec:**
[`../specs/2026-12-26-descriptor-model-design.md`](../specs/2026-12-26-descriptor-model-design.md) —
X4, X5, X6 and X10 are the ones this plan implements the C side of.\
**Where:** the fork's checkout, `~/src/minixrs-forks/musl-minixrs`, on a new branch
`feature/7.1-descriptors` off **`85289675`** — the commit minixrs pins, which is the head of
`feature/chunk8-processes`; the fork's `minixrs` branch (`ff8769aa`, read 2026-12-26) has not merged
it, so do not branch from `minixrs`. **Not** `external/musl` inside the minixrs tree.

## Ordering

```
1. minixrs branch carries the ABI names   — plan task 1, on feature/phase-7-1-descriptor-model
2. this plan                              — the fork commit, built against that branch's generated headers
3. the user pushes the fork branch        — and merges it to `minixrs`
4. minixrs bumps external/musl            — plan task 8, then the C proof boots
5. the tooling hand-off                   — the SDK sysroot rebuild
```

Do not start before step 1: the shim includes `<minixrs/callnr.h>` and the names below do not exist
until then. Generate them from the minixrs checkout **on that branch** with `cargo gen-c-headers`;
they land in `target/gen-c-headers/include/minixrs/`.

## The wire, as the generated header names it

Every offset is into the 96-byte payload. Use the existing `put_i32` and `put_u64` helpers; zero the
message first.

| Request     | Request payload                                                                                                                               | Reply                                     |
| ----------- | --------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| `VFS_DUP`   | `VFS_FD_OFF` (i32) the source; `VFS_DUP_NEWFD_OFF` (i32) the target, always a descriptor number; `VFS_DUP_FLAGS_OFF` (i32) `0` or `O_CLOEXEC` | `m_type` = the new descriptor or `-errno` |
| `VFS_FCNTL` | `VFS_FD_OFF` (i32); `VFS_FCNTL_CMD_OFF` (i32); `VFS_FCNTL_ARG_OFF` (u64)                                                                      | `m_type` = the result or `-errno`         |

**`VFS_DUP` is `dup2` and `dup3` only: it always names its target.** No value of the target is
special — anything outside the descriptor row, every negative number included, answers `EBADF` — and
a target equal to the source answers `EINVAL` (`dup3`'s rule). It never answers `EMFILE`. **Plain
`dup` is `VFS_FCNTL` with `F_DUPFD` and argument 0**, which is how POSIX defines it; a full row is
`EMFILE` from there. (An earlier revision of this plan sent `dup` as `VFS_DUP` with a target of
`-1`. That value is gone: `dup2(fd, -1)` reaches the shim as `SYS_dup3(fd, -1, 0)` and has to fail.)

`VFS_FCNTL` serves `F_DUPFD`, `F_DUPFD_CLOEXEC`, `F_GETFD`, `F_SETFD` and `F_GETFL`; every other
command, `F_SETFL` included, is `EINVAL`. `VFS_OPEN` now accepts `O_CLOEXEC` in its flags and
honours it.

`VFS_PM_FORK` and `VFS_PM_EXEC` are in the header because the band's row list demands it. They are
PM's alone and the shim must not send them.

## The edits

All in `src/minixrs/_syscall.c` unless said otherwise. Follow the file's existing shape: one
`static` function per syscall, a `case` in `__minixrs_syscall`, results through `call()`.

1. **`SYS_dup(fd)`** → `VFS_FCNTL` with the command `F_DUPFD` and the argument 0 — the same message
   `fcntl(fd, F_DUPFD, 0)` sends, so the case can call the `fcntl` one. **Not `VFS_DUP`**: that
   request has no "no target" value.
2. **`SYS_dup3(old, new, flags)`** → `VFS_DUP` with all three passed through untranslated. Do not
   pre-check anything: VFS owns the errnos and their precedence. That includes a negative `new` —
   `dup2(fd, -1)` arrives here as `dup3(fd, -1, 0)` — which is VFS's `EBADF`, so there is still
   nothing to check first. (`dup2` needs no case — aarch64 has no `SYS_dup2`, and musl's `dup2` is
   `dup3` with flags 0, answering `old == new` itself after an `F_GETFD`.)
3. **`SYS_fcntl(fd, cmd, arg)`** → `VFS_FCNTL`, `cmd` and `arg` passed through untranslated, `arg`
   widened to `u64`. No command list in the shim: an unknown command is VFS's `EINVAL`, which is
   what musl's `F_DUPFD_CLOEXEC` and `F_GETOWN` fallbacks expect of an old kernel.
4. **`minixrs_openat`**: no code change — the flags already pass through. Its comment names
   `O_CLOEXEC` as the example of a refused bit; pick another (`O_APPEND`).
5. **`_Static_assert`s** beside the new cases, so `<fcntl.h>` and `kernel-shared::fcntl` cannot
   drift silently: `O_CLOEXEC == 02000000`, `F_DUPFD == 0`, `F_GETFD == 1`, `F_SETFD == 2`,
   `F_GETFL == 3`, `F_DUPFD_CLOEXEC == 1030`, `FD_CLOEXEC == 1`.
6. **`MINIXRS.md`** and the header comment of `_syscall.c`: the implemented-syscalls table gains
   `dup`, `dup3` and `fcntl` (twenty-four); the "everything else is `ENOSYS`" list loses them; note
   that `posix_spawn` and `system` still stop at `pipe2`, and that `__clone`'s raw trap is still
   behind it.

**Not in scope:** `pipe2`, `F_SETFL`, file locks, `rt_sig*`, `posix_spawn`, threads, the x86_64
port.

## Verification

From the **minixrs** checkout, on `feature/phase-7-1-descriptor-model`, without editing it:

```sh
cargo gen-c-headers
MUSL_SRC=~/src/minixrs-forks/musl-minixrs tools/build-musl.sh --force
```

`--force` is required: the script's stamp keys on the musl SHA and the toolchain, so neither an
uncommitted edit nor a header-only ABI change invalidates it. The build must be warning-clean and
the errno value check at its end must pass. That is as far as this session can prove it — the boot
that exercises these cases is `/bin/fds`, in the minixrs half (plan tasks 7 and 8). Against the fork
as it is before this plan, `fds` stops at its first `dup` with `ENOSYS`, as a line and an exit
status.

## Commit and hand back

One commit on `feature/7.1-descriptors`, GPG-signed and `--signoff`ed, never `--no-verify`.
Suggested subject: `minixrs: dup/dup3/fcntl onto VFS`. **Do not push** without the user's approval.
Report the commit SHA: the minixrs session pins `external/musl` to it (or to its merge on
`minixrs`), and D8 requires that bump and the OS change to land in one PR.

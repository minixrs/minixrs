# The C toolchain and the musl port

Slice 5.6 is Phase 5's **milestone A**: an ordinary C program, compiled against a forked musl,
running on minix.rs with `printf` reaching the serial console. Since P3c it can be built either by
the in-tree musl sysroot or by the minix.rs SDK on the real `aarch64-unknown-minixrs` triple — see
[Two toolchains, one program](#two-toolchains-one-program).

Nothing in that program is minix.rs-specific — it is plain C against plain `<stdio.h>`. It works
because the libc underneath it was ported, not because the program was. That is the whole point of
the exercise.

```c
printf("minix.rs hello: Hello from C!\n");
```

```
minix.rs hello: Hello from C!
```

## Where the pieces live

| Piece                   | Location                                                                          |
| ----------------------- | --------------------------------------------------------------------------------- |
| The libc fork           | `external/musl` (submodule → `minixrs/musl-minixrs`, branch `minixrs`)            |
| In-tree sysroot builder | `tools/build-musl.sh` → `target/musl-sysroot`                                     |
| SDK prefix              | `$MINIXRS_SDK`, default `$HOME/toolchains/minixrs`                                |
| SDK compiler            | `$MINIXRS_SDK/bin/clang` (the `minixrs/llvm-minixrs` fork)                        |
| SDK sysroot             | `$MINIXRS_SDK/sysroot/usr/{include,lib}` + `sysroot/.stamp`                       |
| The C programs          | `userland/{hello,fileio,args,spawn,fds}/` — one directory each, every `*.c` in it |
| The table of them       | `kernel/build.rs`'s `C_PROGRAMS` (name, install path)                             |
| Linker script           | `userland/c-program.ld`, shared by all of them (**musl flavor only**)             |
| Flavor selection        | `kernel/build.rs`'s `select_c_flavor`, once per build                             |
| Compile + link          | `build_c_sdk` / `build_c_musl`                                                    |
| The installed copy      | `strip_c_program` → `target/<name>/<name>.stripped`                               |
| Generated ABI headers   | `cargo gen-c-headers` → `target/gen-c-headers/include/minixrs/`                   |

## Two toolchains, one program

The C programs are built by whichever C toolchain is available, in a strict preference order:

1. **`Sdk`** — the minix.rs SDK at `$MINIXRS_SDK` (default `$HOME/toolchains/minixrs`).
   Toolchain-program milestone M3.
2. **`Musl`** — the in-tree sysroot from `tools/build-musl.sh`. Slice 5.6.
3. **`Worker`** — no C toolchain: the `worker` ELF is packed *under the name* of every C program.

**One flavor per build.** The choice is made once, by what is present, before any program is built,
and every program is then built by it: a build never mixes an SDK-built `hello` with a musl-built
`fileio`.

`Musl` is **not** a fallback. CI's blocking `qemu-smoke` job cannot install an SDK — an LLVM build
is hours — while `tests/qemu-boot.expected` *requires* the C programs' markers (`hello`'s,
`fileio`'s, `args`'s, `spawn`'s and `fds`'s), so the in-tree sysroot is that gate's real dependency.
Only `Worker` loses markers.

An SDK is "usable" when exactly three files exist:

```
$MINIXRS_SDK/bin/clang
$MINIXRS_SDK/sysroot/.stamp
$MINIXRS_SDK/sysroot/usr/lib/libc.a
```

The crt objects, `libclang_rt.builtins.a`, and the `lib/clang/<ver>` resource dir are deliberately
**not** probed: the driver names those itself, and nothing in this repo may hard-code the version
component. From that follows the governing rule — **a present toolchain that fails is a build
failure; an absent one is a fall-through.** A usable SDK that cannot build a program panics,
carrying the prefix, the stamp, a `clang -###` reproduce line, and the escape hatch. It never
demotes to `Musl`, because the boot markers are byte-identical across flavors, so a silent demotion
would report a regressed toolchain as a healthy build.

### The SDK command line

```sh
$MINIXRS_SDK/bin/clang --target=aarch64-unknown-minixrs \
    -O2 -Wall -Wextra -Werror -I userland/hello -o target/hello/hello userland/hello/hello.c
```

That is the whole compile and link, and the **absences are the milestone**. There is no `-T`,
`-nostdinc`, `-isystem`, `--sysroot`, `-L`, `-static`, `-ffreestanding`, no explicit crt object, no
`compiler_builtins` rlib, and no separate `rust-lld` step. A program of several source files is
still **one** driver call, with every source on the line; `-I` is the program's own directory, for
its own headers. From the triple alone the patched driver supplies:

| Supplied                            | Why it matters                                                          |
| ----------------------------------- | ----------------------------------------------------------------------- |
| `-static`                           | there is no dynamic loader                                              |
| `--image-base=0x100000`             | LLVM patch 0006 — this is why the SDK flavor needs no linker script     |
| `-z max-page-size=4096`             | decision D13: 4 KiB pages                                               |
| `-z separate-loadable-segments`     | no two `PT_LOAD`s share a page; the loader maps per-segment permissions |
| `crt1.o`, `crti.o`, `crtn.o`, `-lc` | from `$MINIXRS_SDK/sysroot/usr/lib`                                     |
| `libclang_rt.builtins.a`            | the quad-float helpers, from the driver's own resource dir              |

Tooling's rule applies: **anything that has to be added back here is a bug to fix in the fork, not a
flag to paper over.** Check the contract with `clang -###`, or with tooling's
`verify/check-driver.sh`.

## The seam: Linux syscall numbers in, IPC out

minix.rs has no Linux syscall ABI. Its only `svc #0` entry point is the MINIX IPC trap, and every OS
service is a user-space server reached by message passing. Yet musl is written throughout in terms
of `__syscall(SYS_write, …)`.

The port resolves this in **one file**. `arch/aarch64/syscall_arch.h` normally executes `svc` with
the syscall number in `x8`; in the fork, every `__syscallN` instead calls `__minixrs_syscall`, which
switches on the Linux number and issues the corresponding server round-trip:

| Linux syscall        | minix.rs mapping                                                       |
| -------------------- | ---------------------------------------------------------------------- |
| `writev`             | one `VFS_WRITE` per iovec, counts summed                               |
| `write`              | one `VFS_WRITE`                                                        |
| `read`               | one `VFS_READ`                                                         |
| `readv`              | one `VFS_READ` per iovec, stopping at the first short read             |
| `openat`             | `VFS_OPEN` (see [Files and memory](#files-and-memory-from-c))          |
| `close`              | `VFS_CLOSE`                                                            |
| `lseek`              | `VFS_LSEEK`                                                            |
| `dup` *              | `VFS_FCNTL`: `F_DUPFD`, argument 0 (see [Descriptors](#descriptors))   |
| `dup3` *             | `VFS_DUP`, all three arguments passed through; `dup2` is musl's `dup3` |
| `fcntl` *            | `VFS_FCNTL`, command and argument passed through                       |
| `brk`                | `VM_BRK`, with Linux's return convention                               |
| `mmap`               | `VM_MMAP`, anonymous private read-write only                           |
| `munmap`             | `VM_MUNMAP`                                                            |
| `exit_group`, `exit` | `PM_EXIT` (does not return)                                            |
| `getpid`, `getppid`  | `PM_GETPID` — the verdict, or the parent's pid in the reply            |
| `clone`              | `PM_FORK`, for the one shape `fork` uses (see [Processes](#processes)) |
| `execve`             | `PM_EXEC` with an argument block                                       |
| `wait4`              | `PM_WAIT`                                                              |
| `kill`               | `PM_KILL`                                                              |
| `tkill`              | `PM_GETPID` then `PM_KILL`, for the caller's own tid only              |
| `set_tid_address`    | constant tid `1`                                                       |
| `ioctl`              | `-ENOTTY`                                                              |
| everything else      | `-ENOSYS`                                                              |

\* The three starred rows are slice 7.1's: one commit in the fork's repository, written from a
hand-off (`docs/superpowers/plans/2026-12-26-descriptor-model-musl.md`), which `external/musl` pins.
A library built before it — the SDK's sysroot, until it is rebuilt — has all three under "everything
else". [Descriptors](#descriptors) has the detail.

Keeping musl's ~297 call sites unmodified is what lets the other ~1900 source files stay
byte-identical to upstream — and therefore rebase for free onto the next release. The **entire**
fork delta is `arch/aarch64/syscall_arch.h`, `src/minixrs/`, a brand block in `crt/crt1.c`, and a
`MINIXRS.md`.

The table grew from six syscalls to fourteen in pre-Phase-6 chunk 5, and to twenty-one with the
seven process calls of pre-Phase-7 chunk 8; the three starred rows make it twenty-four. Startup
still issues exactly **one** of them, because musl's startup path avoids the rest: with
`AT_UID`/`AT_GID`/`AT_SECURE` absent from the auxv, `__init_libc` takes an early return that skips
its `ppoll`; `__init_ssp(NULL)` derives the stack canary arithmetically; and `__init_tls` uses its
static `builtin_tls` because the program has no `PT_TLS` (a program whose `PT_TLS` outgrew
`builtin_tls` would reach the `mmap` arm before `main`; no C program here has one). The shim's
header comment in `src/minixrs/_syscall.c` records each of those facts, re-derived against v1.2.6
rather than assumed.

### `ioctl` is load-bearing

Answering `-ENOTTY` is not merely harmless. `__stdout_write` sets `f->lbf = -1` when `TIOCGWINSZ`
fails, which makes stdout **fully buffered** — so `printf` output does not appear when it is called,
but when `exit()` runs `__stdio_exit`. A boot log containing `Hello from C!` therefore proves the
flush path too, not just formatting.

## Files and memory from C

Everything above this heading was enough to print. Opening a file and calling `malloc` need more,
and the shim now supplies it in the same file, as a translation onto requests that already existed —
`VFS_LSEEK` is the one request chunk 5 added for it. The shim's header comment holds the full v1.2.6
fact-check; the consequences a program author meets are these.

**Paths and descriptors.** `openat` ignores the directory fd (there is no working directory; paths
are absolute), strips the `O_LARGEFILE` bit musl ORs into every open (VFS's `O_KNOWN` would refuse
it), and bounds the path scan at the VFS path limit so an unterminated string cannot run off a page.
A NULL path is `-EFAULT`. Descriptors are VFS's: sixteen to a process (`NR_FDS`), references into a
table of 128 open files for the whole system (`NR_FILPS`), with 0, 1 and 2 on the console by
inheritance from `init`. `open` returns the lowest free number, counting from 0; a full row is
`EMFILE` and a full open-file table `ENFILE`. The access mode is enforced — a `read` through an
`O_WRONLY` descriptor is `EBADF` — and `O_CLOEXEC` is honoured
([the descriptor table](../servers/overview.md#the-descriptor-table)). `lseek` supports `SEEK_SET`
and `SEEK_CUR`; **`SEEK_END` is `-EINVAL`**, because VFS holds no file size and an FS-band size
request has no consumer yet. `fclose` on a partly read stream seeks back by a negative `SEEK_CUR`,
which is why `lseek` was not optional.

**`brk`.** mallocng calls the raw `brk` syscall — `brk(0)` for the current break, then `brk(cur + 2
pages)` — and treats anything but exactly the value it asked for as failure. The `brk` arm therefore
follows Linux, not MINIX: it returns the new break on success and the *current* break on refusal,
never an errno. VM's heap now starts at the page-aligned end of the exec'd image (`VM_BRK(0)` reads
it back) and replies the exact break, so the arithmetic mallocng does on the result holds.

**`mmap` and `munmap`.** `mmap` is honoured only for what VM can do: anonymous, private, placed by
VM, read-write. `MAP_NORESERVE` and `MAP_STACK` are accepted as inert; `MAP_FIXED`, file-backed,
`MAP_SHARED` and the other flag bits get `-ENOSYS`. **`prot` is ignored**, so the `PROT_NONE` guard
pages mallocng asks for are ordinary read-write memory and do not guard. mallocng's one `MAP_FIXED`
call (a guard on the first page of a freshly grown brk area) gets `-ENOSYS` and is ignored, which
leaves `errno` at `ENOSYS` after a first `malloc` that succeeded. Each live mapping costs one of
VM's 16 per-process region slots, shared with the heap and the stack, so **at most 14 mappings are
live at once**; mallocng mmaps every large allocation and many groups, and a program holding many of
them meets `ENOMEM` long before it meets a shortage of memory. `munmap` must name the base and
length of a mapping `mmap` returned — mallocng only ever does — and VM's arena is bump-only, so an
unmapped range is not reused.

**What stays `-ENOSYS`.** Everything not in the table. The ones a real program will notice are
`mprotect` (mallocng tolerates its `ENOSYS`), `mremap` (`realloc` falls back to malloc, copy, free),
`fstat`/`stat` (no FS-band request exists), `pipe`, `getdents`, the time calls, and every signal
call but `kill` and `tkill` (which is how `raise` and `abort` arrive) — `sigaction` and
`sigprocmask` included ([Processes](#processes)). `madvise` is never issued: mallocng's
`USE_MADV_FREE` is 0.

**Every buffer is pre-faulted.** VM backs heap and mmap pages lazily, on the owner's first touch,
but VFS reaches a caller's buffer through the kernel's copy engine, which answers `EFAULT` for an
unmapped page rather than asking VM to map it. mallocng never touches fresh mmap memory (`calloc`
included — it is already zero), so a `read()` into memory `malloc` just returned would fail or
succeed by page-layout luck. The shim therefore issues **one volatile load per 4 KiB page** of each
buffer before the request that names it: `read`, every `readv` and `writev` iovec, and `write`. A
load is enough, because VM maps every fault read-write, and it leaves the bytes alone, so one helper
serves both directions.

This is a workaround for a kernel gap, carried in libc, and it has a deviation: a **bad buffer
pointer now kills the process** — the load faults outside every region, VM raises `SIGSEGV` — where
POSIX says `EFAULT`. A *mapped but read-only* destination still gets VFS's `EFAULT`, since the
pre-fault only reads. The proper fix (the copy engine asks VM to map the page and retries) is owed;
see the Deferred table in `docs/plans/phase-6-prep.md`.

**The proof.** `/bin/fileio` (`userland/fileio/fileio.c`) is a second C program on the root
filesystem, exec'd by [the battery](../servers/overview.md#the-rotation) next to `hello`. It
exercises, through musl: raw `read`, `lseek` (including the `SEEK_END` refusal), `readv`, a read
into a never-touched mmap'd buffer, a write past end of file that leaves a hole (`/etc/seekhole`),
`brk` against the heap origin, `fopen`, `fgets`, `fread` and the negative `SEEK_CUR` that `fflush`
issues on a partly read stream, a verified `mmap`, a large verified `malloc`, and finally a
descriptor deliberately left open at exit so that what VFS does on `VFS_PM_EXIT` is visible: it
empties the row, and reports that one open file lost its last reference (`[diag vfs] pm-exit
freed=1`). Each step prints its own `minix.rs fileio: … ok` marker; the list lives in
`tests/qemu-boot.expected`. Every run truncates and rewrites `/etc/seekhole`, so the battery keeps
at most one `fileio` alive at a time — each round of its rotation forks one and reaps the whole
round before the next — while still running `hello`, `fileio` and `args` side by side within a
round. (`spawn` runs once, after the rotation; `fds` is exec'd twice after it, once as the judge of
the battery's close-on-exec probe and once as the proof.)

Two kernel defects surfaced while building it, and both were fixed in this chunk because they hit
every user process, not just fileio. The kernel never saved the user **thread pointer**
(`TPIDR_EL0`) per process, so with two C programs alive at once each wrote `errno` through the
other's TLS address and was killed by `SIGSEGV`. It also never saved the **FP/SIMD registers**
across a trap, so a vectorised loop that took a page fault on the lazily mapped buffer resumed with
its loop-carried vectors overwritten by whatever ran in between: `memset`/`memcpy`-shaped code
silently produced wrong bytes after the first fault. Both are now part of the per-process register
frame, saved on every EL0 entry — see `docs/conventions/kernel.md`.

**Size.** `fileio` links all of stdio and mallocng and comes out of the musl-flavor link at about
266 KB, of which some 113 KB is symbol and string tables nothing reads at run time. What is
installed as `/bin/fileio` is the stripped copy, about 153 KB, against the 512 KiB `VFS_EXEC_MAX`
ceiling that VFS stages an exec image through. The build asserts the ceiling on the installed bytes,
so growth fails loudly — see [Adding a C program](#adding-a-c-program).

## Processes

Until pre-Phase-7 chunk 8 a C program could end itself and nothing else: `exit` was the only process
call with a case in the shim. The seven added then are what `<unistd.h>`, `<sys/wait.h>` and `kill`
need to start a program, wait for it and end it — each a translation onto a PM request, with the
same rule as the rest of the file: musl's own callers are left alone, and the shim answers them.

> **These seven cases are a commit in the fork's repository, written from a hand-off**
> (`docs/superpowers/plans/2026-12-23-processes-from-c-musl.md`) and not from this tree;
> `external/musl` pins it, and [`/bin/spawn`](../servers/overview.md#processes-from-c) passes on the
> in-tree library. The SDK's sysroot is a second copy with its own rebuild
> ([Two things nothing enforces](#two-things-nothing-enforces)): until that is done an SDK-built
> program gets `-ENOSYS` from all seven, and `spawn` stops at its first `fork()`.

**`fork`.** musl's `fork` is `_Fork`, which issues `clone` with the flags `SIGCHLD` and no stack.
The shim serves exactly that shape as `PM_FORK` and answers `-ENOSYS` to any other `clone` — a
thread, a `CLONE_VM` — since PM can only copy a whole process. `_Fork` also blocks signals around
the call with `rt_sigprocmask`, which has no case; it ignores the result, and with no handlers there
is nothing to block. `vfork` is `fork`: the fork deletes musl's aarch64 `vfork.s`, which trapped a
raw Linux `svc` past the shim, so the generic C `vfork` is built instead.

**`getpid` and `getppid`** are one request, `PM_GETPID`: its verdict is the pid and its reply
carries the parent's.

**`execve(path, argv, envp)`.** The shim flattens both vectors into one
[argument block](../reference/syscalls.md#the-sys_exec-initial-stack) — the argument strings, then
the environment strings, each with its NUL — counts them as it goes, and sends PM the path with the
block's address, length and the two counts. What a caller can meet:

- **The path must be absolute.** A path that does not begin with `/` is `ENOENT`, decided in the
  shim. It has to be decided there: PM reads a name with no leading `/` as the name of a *boot
  module*, so `execve("worker", …)` passed through would run the `worker` module. There is no
  working directory to resolve a relative path against, and no `PATH` search below `execvp`'s own.
- **The whole block is at most 4096 bytes** (`PM_EXEC_ARGS_MAX`), strings and their NULs together.
  One that would be longer is `E2BIG`, from the shim, before anything is sent. The kernel's limit is
  a little tighter — the block shares one page with `argc`, the two pointer vectors and the
  auxiliary vector — so a block that fits the shim's buffer can still be `E2BIG` from the kernel.
- **An empty `argv` is `EINVAL`**; a NULL `argv` or `envp` is an empty vector. A path of 64 bytes or
  more is `ENAMETOOLONG`.
- **The block is built on the caller's stack**, in a 4 KiB local. It is not a `malloc`: the kernel
  copies the block out of the caller with a copy that does not ask VM for a page that is not there
  yet, and heap and `mmap` pages are not there until first touched. The stack is mapped whole at
  exec. So an `execve` needs a page of stack to spare.
- A failed `execve` returns `-1` and the program carries on, as POSIX has it. Every refusal — the
  shim's, PM's, VFS's (`ENOENT` for a file that is not there), the kernel's (`ENOEXEC` for one that
  is not a branded ELF) — comes before the old image is touched.

`argv[0]` is the caller's first string. It is not derived from the path, so `execve("/bin/args",
{"x", NULL}, …)` runs `args` with `argv[0]` of `x`.

**`waitpid` and `wait4`** are `PM_WAIT`, with the pid and the options passed through: `WNOHANG`
works; `WUNTRACED` and `WCONTINUED` are accepted and never report anything, because nothing stops. A
pid of `-1` or `0` is any child, there being no process groups, and a pid below `-1` (a group) is
`ECHILD`. The status is the word musl's `WIFEXITED`, `WEXITSTATUS`, `WIFSIGNALED` and `WTERMSIG`
read; PM writes it in that layout. A `rusage` pointer is filled with zeroes — PM keeps no times. A
blocked wait is never interrupted, so there is no `EINTR`.

**`kill(pid, sig)`** is `PM_KILL`. With no handlers anywhere, a signal either ends its target or
does nothing ([the table](../servers/overview.md#signals)); signal 0 probes. `kill` of a pid of 0 or
below is `ESRCH`, of a boot server or `init` `EPERM`, and nothing else is refused — there are no
uids. **`raise` and `abort`** arrive as `tkill` on the caller's own tid, which the shim turns into a
`PM_KILL` of the caller's pid: `abort()` ends the program with `SIGABRT`, and its parent's
`WTERMSIG` says so. `tkill` of any other tid is `ESRCH`; there are no threads.

The signal numbers and the wait option bits on the wire are musl's own, and the shim holds
`_Static_assert`s pinning the ones PM depends on against `<signal.h>` and `<sys/wait.h>`, so a
rebase of the fork onto a musl that renumbered one fails to compile.

**What does not work yet.** `signal` and `sigaction` are `ENOSYS`: a handler cannot be installed.
`posix_spawn`, and `system` and `popen`, which are built on it, fail at their first step, `pipe2` —
which is as well, because the step after it is `__clone`, an assembly routine that issues a raw
Linux `svc` the shim never sees. That routine becomes reachable **the day pipes exist**, not only
when threads do, and has to be dealt with before then. There is no `setsid`, no process group, no
uid.

**The proof** is [`/bin/spawn`](../servers/overview.md#processes-from-c): `fork`, `getpid` and
`getppid`, `execve` with three arguments and an environment string, `waitpid` blocking and with
`WNOHANG`, `kill`, and the refusals above, from one C file that includes nothing of minix.rs's.

## Descriptors

Slice 7.1 gave VFS [a POSIX descriptor model](../servers/overview.md#the-descriptor-table) — a
forked child has its parent's descriptors and shares their offsets, descriptors can be duplicated,
and one marked close-on-exec is gone in the image an `execve` starts. Part of that reaches a C
program with no change to the library, and part needs three new cases in the shim.

**What needed no C.** Inheritance is VFS's and PM's doing, not the library's: after `fork()` the
child reads and writes through the numbers its parent opened, and the two share one offset. `open(…,
O_CLOEXEC)` passes its flags through as every `open` does, and VFS now accepts the bit. The access
mode is enforced. None of that needed a line of C.

> **`dup`, `dup2`, `dup3` and `fcntl` are one commit in the fork's repository, which `external/musl`
> pins.** It was written from a hand-off
> (`docs/superpowers/plans/2026-12-26-descriptor-model-musl.md`), in the fork's own checkout, and
> this tree's half of slice 7.1 ended with the submodule bump to it. Against a library without it
> all four answer `-1` with `ENOSYS`, and [`/bin/fds`](../servers/overview.md#the-descriptor-proofs)
> stops at its second step: `minix.rs fds: dup FAIL dup rc=-1 errno=38`. **The SDK's sysroot is a
> second copy and still lacks them** — and `fork` — until its own rebuild
> (`docs/superpowers/plans/2026-12-26-descriptor-model-tooling.md`).

What the calls are:

- **`dup(fd)`** is `VFS_FCNTL` with `F_DUPFD` and argument 0 — the lowest free descriptor, on the
  same open file, which is how POSIX defines `dup`. It is not `VFS_DUP`: that request always names
  its target.
- **`dup3(old, new, flags)`** is `VFS_DUP` with all three passed through. The shim pre-checks
  nothing; VFS owns the errnos and their order, a `new` that is no descriptor included — `dup2(fd,
  -1)` arrives as `dup3(fd, -1, 0)` and VFS answers `EBADF`. **`dup2`** has no case of its own —
  aarch64 has no `dup2` syscall, and musl's `dup2` is `dup3` with no flags, answering `old == new`
  itself after an `F_GETFD` (VFS says `EINVAL` to that, which is `dup3`'s rule).
- **`fcntl(fd, cmd, arg)`** is `VFS_FCNTL` with the command and the argument passed through. VFS
  serves `F_DUPFD`, `F_DUPFD_CLOEXEC`, `F_GETFD`, `F_SETFD` and `F_GETFL`; every other command is
  `EINVAL` — `F_SETFL` and the file locks included.

The command numbers, `O_CLOEXEC` and `FD_CLOEXEC` on the wire are musl's own, as the signal numbers
are: `kernel-shared::fcntl` pins them with literal asserts, the shim `_Static_assert`s the same
values against `<fcntl.h>`, and the generated headers emit none of them.

**What still does not work.** There are no pipes, so `pipe` and `pipe2` are `ENOSYS`, and with them
`posix_spawn`, `system` and `popen` ([Processes](#processes)). There is no `F_SETFL`, so no
`O_NONBLOCK` and no `O_APPEND`.

**One failure changed its shape.** `aio_read`, `aio_write` and `aio_fsync` — and `lio_listio`, which
calls them — probe their descriptor with `fcntl(fd, F_GETFD)` before starting a worker thread. While
`fcntl` answered `ENOSYS` they stopped there. Now that `F_GETFD` is served, on an open descriptor
they go on to `pthread_create`, and so to `__clone`'s raw `svc` ([Processes](#processes)), which
fails closed: the call returns `-1` with `EAGAIN`, as every `pthread_create` does here. Asynchronous
I/O did not work before and does not work now; it fails one step later and with another errno.
Nothing in this tree calls it, so no boot has shown the `EAGAIN`: it is the fork's reading of its
own code, recorded in its `MINIXRS.md` as known and open.

**The proof** is [`/bin/fds`](../servers/overview.md#the-descriptor-proofs): `fork` and a shared
offset, `dup`, `dup2`, `dup3`, `fcntl`'s five commands, and a descriptor that an `execve` closes,
from one C file that includes nothing of minix.rs's. All eight of its lines and the battery's `fds
ok` are required of every full boot.

## What a `write` actually does

```
hello.c   printf(…)
musl      vfprintf → __stdio_write → __syscall(SYS_writev, …)
fork      __minixrs_syscall → VFS_WRITE (SENDREC to VFS)
VFS       issues a CPF_MAGIC grant over the caller's buffer → CDEV_WRITE
TTY       SYS_SAFECOPY pulls the bytes in, writes the PL011
```

The buffer never leaves the caller's address space until the driver copies it, and it moves in
exactly **one** copy. VFS names the grant's owner from the kernel-stamped `m_source`, never from the
payload — a caller-supplied owner would turn VFS into a confused deputy, since VFS holds `SYS_PROC`
and its clients do not.

## Building

```sh
tools/build-musl.sh     # configure + make into target/musl-sysroot
cargo kernel-aarch64    # build.rs picks a flavor, then compiles, links and strips each C program

# force a flavor
MINIXRS_SDK=/nonexistent cargo kernel-aarch64   # in-tree musl, deletes nothing
MINIXRS_SDK=~/toolchains/minixrs cargo kernel-aarch64
```

**Never write inside `$MINIXRS_SDK`.** Tooling's `build-musl.sh` does `rm -rf $SDK/sysroot`, so
anything the OS tree left there would vanish without warning. Every artifact this repo produces goes
to `target/<name>/`, one directory per program — the strip included, which is why both flavors use
the pinned Rust toolchain's `llvm-strip` and never the SDK's.

The in-tree sysroot build uses `clang --target=aarch64-unknown-linux-musl` with `AR` and `RANLIB`
from the pinned Rust toolchain (`llvm-ar`, and `llvm-ar s` in place of `llvm-ranlib`, which that
toolchain does not ship). Linking uses `rust-lld` — no platform linker and no Homebrew LLVM anywhere
in the path. The SDK flavor uses the fork's own `clang` and `ld.lld` instead, and needs neither.

`build-musl.sh` also runs the **real** errno check that slice 5.0 deferred to here: it compiles the
generated `<minixrs/errno.h>`'s opt-in POSIX block against the fork's own `bits/errno.h`, so a POSIX
errno whose magnitude drifted from musl's is a build failure. Until this slice, CI could only prove
macro spellings.

### If a toolchain is missing

`kernel/build.rs` presence-checks the *sysroots*, and the three cases differ:

| Case                                             | Result                                                                 |
| ------------------------------------------------ | ---------------------------------------------------------------------- |
| No `$MINIXRS_SDK` (unset, default prefix absent) | silent; try the in-tree musl sysroot                                   |
| `MINIXRS_SDK` **set** but unusable               | one `cargo::warning` naming the missing file, then try musl            |
| Neither sysroot                                  | `cargo::warning`; pack the `worker` ELF **under every program's name** |

In the last case a fresh clone still boots green and only the C programs' own markers go missing.
Neither builder builds its own sysroot — a multi-minute libc build launched from a cargo build
script would turn a first `cargo kernel-aarch64` into a mystery, and an LLVM build would be far
worse.

Presence-checking the sysroot rather than the `external/musl` submodule is the same reasoning: a
clone that ran `git submodule update` but not `tools/build-musl.sh` must not trigger a libc build.

Reporting is host-side only, and `Musl` stays **silent** — it is what every CI job builds, and
warning on the norm is how people learn to ignore build-script warnings. So: SDK warning ⇒ `sdk`;
fallback warning ⇒ `worker`; neither ⇒ `musl`.

## Adding a C program

Until pre-Phase-7 chunk 7 `kernel/build.rs` named its two C programs, `hello` and `fileio`, and
built exactly `userland/<name>/<name>.c` for each. Now the programs are data, and adding one is a
directory and a table row:

```rust
const C_PROGRAMS: &[CProgram] = &[
    CProgram { name: "hello",  install: rootfs::ROOTFS_HELLO_PATH },
    CProgram { name: "fileio", install: rootfs::ROOTFS_FILEIO_PATH },
    CProgram { name: "args",   install: rootfs::ROOTFS_ARGS_PATH },
    CProgram { name: "spawn",  install: rootfs::ROOTFS_SPAWN_PATH },
    CProgram { name: "fds",    install: rootfs::ROOTFS_FDS_PATH },
];
```

A row is a name and an install path. The name is the program's directory under `userland/`, its
output directory under `target/` and the name its ELF is linked under; the install path is a
`kernel_shared::rootfs` constant, so the image that holds the program and the battery that execs it
cannot name two different paths. Everything that used to name the two programs iterates the table:
the flavor decision, the host-side warnings (which list the table's names), the brand gate, the
ceiling check and the root filesystem's manifest. Table order is manifest order, so a new row is
appended. Because the name is a directory directly under `target/`, the build refuses one that cargo
or the build already owns there — `debug`, `release`, `doc`, `musl-sysroot` and the rest of
`RESERVED_TARGET_DIRS`, or anything beginning `aarch64-` or `x86_64-` — along with an empty name,
one holding a `/` and one beginning with `.`.

**Sources are the directory.** A program's sources are every `*.c` directly in `userland/<name>/`,
sorted by file name so the link does not depend on the order a filesystem lists a directory in. The
directory is what cargo is told to watch, so a new, removed or edited `.c` or `.h` re-runs the
build, and it is on the include path, so a program may carry its own headers. A file whose name
begins with `.` is not a source whatever it ends in — macOS's AppleDouble `._main.c`, an editor's
temporary. A directory with no `.c` is a build failure naming it, in every flavor.

**Each flavor builds a row its own way.** The SDK flavor is one driver call with every source on it
([above](#the-sdk-command-line)). The musl flavor compiles an object per source into
`target/<name>/<stem>.o` and links them once, with `userland/c-program.ld`; the link line is built
from the sources found in this run, never from the objects lying in the directory, so the `.o` of a
source since deleted is not linked. `userland/args` — `main.c`, `print.c` and `print.h` — is the
program that exists to prove this: its second line, `minix.rs args: two-file ok sum=350`, is a
number neither source file holds, the product of a table in `print.c` and a multiplier in `main.c`.

**What is installed is a stripped copy.** Either flavor leaves the linked ELF at
`target/<name>/<name>`, unstripped, for `llvm-nm` and `llvm-objdump`. `build.rs` then writes
`target/<name>/<name>.stripped` with `llvm-strip --strip-all` from the pinned Rust toolchain, and it
is those bytes that are brand-checked, measured and put on the root filesystem. The strip removes
`.symtab` and `.strtab`, which sit in no `PT_LOAD`; the program headers and the brand note are
untouched, and the brand gate would refuse a strip that lost the note. Measured on 2026-12-22 with
`nightly-2026-12-13`, in bytes:

| Program  | Linked, musl | Installed, musl | Linked, SDK | Installed, SDK |
| -------- | ------------ | --------------- | ----------- | -------------- |
| `hello`  | 236,472      | 128,536         | 46,696      | 34,048         |
| `fileio` | 266,048      | 152,872         | 52,224      | 37,904         |
| `args`   | 235,984      | 128,280         | 50,176      | 37,904         |

Pre-Phase-7 chunk 8 moved two of these, measured on 2026-12-23 in the musl flavor only, against the
C library with the process calls: `spawn`, which is not in the table, links at 247,728 bytes and
installs at 136,288; `args`, which now prints every argument, links at 240,080 and installs at
132,376 (it was still 128,280 against the library before those calls). `hello` and `fileio` install
at the table's sizes still. The SDK column predates all of it — the SDK's library has not been
rebuilt, and `spawn` was not measured there.

Slice 7.1's `fds` links at 39,976 bytes and installs at 29,640 in the musl flavor — a quarter of the
others, because it uses no stdio at all. That is the figure against the library with its `dup` and
`fcntl` cases (2026-12-27) and, to the byte, the one against the library before them (2026-12-26):
the shim's three new cases grew the text inside its last page, and the segments are page-aligned.
Built with the SDK as it stands — the older library — it links at 41,216 and installs at 29,472.

In the `worker` fallback every row is the same `worker` ELF (14,904 bytes on that day's tree, 14,992
on 2026-12-27), installed as cargo built it, unstripped. A boot log's `len=` on a `[ksys SYS_EXEC] …
src=grant` line is the installed size, which is the way to tell from a log which flavor built the
image.

**The ceiling is checked at build time.** VFS stages an exec image whole in a 512 KiB buffer,
`callnr::VFS_EXEC_MAX`, so a file larger than that cannot be exec'd at all. `build.rs` compares
every row's installed bytes with the constant and panics, naming the program, both of its sizes and
the constant, when one does not fit. The largest installed program is 29% of the ceiling; a
37-applet multi-call binary written to measure it came to 236,208 bytes stripped in the musl flavor,
45%. Only the file's size is checked there: a program whose *memory* image is too large — a big
`.bss` — is still refused by the kernel at exec. A loader that streams the file instead of staging
it is deferred until a stripped program comes within sight of the ceiling.

**The `worker` fallback needs the name too.** `worker` checks the `argv[0]` it was exec'd under
against a list of its own, `ARGV0_NAMES`, so a row added to the table without its name there makes
the sysroot-absent boot print a forbidden `stack FAIL`. There are six names there since slice 7.1 —
`worker` and the five rows — and `fds` is the one name `worker` accepts an argument block under,
because the battery execs `/bin/fds` with arguments
([the descriptor proofs](../servers/overview.md#the-descriptor-proofs)).

**A row is installed, not necessarily rotated.** The table decides what is built and put on the root
filesystem. What the battery does with a program is the battery's: `hello`, `fileio` and `args` are
in its rotation; `spawn` is run once after it, because it forks
([Processes from C](../servers/overview.md#processes-from-c)); and the battery execs `fds` twice
after it, once as the judge of its own close-on-exec probe and once as the proof, which forks too
([the descriptor proofs](../servers/overview.md#the-descriptor-proofs)).

## `c-program.ld` — the musl flavor only

The **SDK flavor has no linker script**, because everything this one exists to say is in the driver:
the image base is pinned by LLVM patch 0006, and the two `-z` flags come from the triple. The script
below applies to the in-tree musl flavor, which links with a stock `rust-lld` that knows none of it.
Every C program shares the one file, `userland/c-program.ld`; there was a copy per program until
chunk 7.

The linker script starts from `userland/worker/user.ld` and keeps the parts that are load-bearing
there: page-aligned `PT_LOAD`s, no dynamic sections, a 1 MiB load base, and the `FILEHDR PHDRS`
idiom that puts `PT_LOAD` #0 at file offset `0`. That idiom is **mandatory** here rather than merely
nice: without it lld's default 64 KiB page size leaves `e_phoff` in an unmapped prefix, and musl's
`__init_tls` walks the program headers from exactly the `AT_PHDR` the kernel reports.

What it adds is everything a musl link brings that a Rust one does not, all of it from `crti.o` /
`crtn.o` / `libc.a`: `.init` and `.fini` (which define the `_init`/`_fini` that `crt1.c` hands to
`__libc_start_main`), `.init_array` / `.fini_array` with their bracketing symbols, `.got`, and
`.data.rel.ro`. Every input section gets an explicit home, because an orphan placed past the last
`PT_LOAD` is a **silent** load failure — the kernel maps what the program headers describe and never
sees it. The script ends by providing `_end` after `.bss`, the image end `fileio`'s `brk` probe
compares the heap origin with: lld defines that symbol itself only for a link with no `SECTIONS`
command, which is the SDK's.

Verify any change on the linked file and on the installed copy, whose program headers the strip must
leave as they were:

```sh
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-readobj --program-headers \
  --elf-output-style=GNU target/hello/hello target/hello/hello.stripped
```

## Quad-float builtins

musl's `vfprintf` references soft-float `binary128` helpers (`__multf3`, `__floatsitf`, …):
aarch64's `long double` is IEEE quad with no hardware support. musl's `configure` finds no runtime
library on this host, so those symbols would be undefined at link time.

In the **musl flavor** they come from the pinned Rust toolchain's own `compiler_builtins`, built for
the custom `aarch64-unknown-minixrs` target by the server builds that run first. Note that the
*prebuilt* `aarch64-unknown-none` rlib in the rustup sysroot does **not** export the C-ABI names —
only the `-Zbuild-std` one does, which is why `build_c_musl` links the rlib from the nested target
directory rather than the sysroot's. Which rlib is not a guess: that directory holds one per
toolchain it has ever been built with, so each nested server build is run with
`--message-format=json-render-diagnostics` and the path is read out of cargo's own
`compiler-artifact` message for `compiler_builtins`. No such message, or a path that is not a file,
fails the build; nothing falls back to looking in the directory.

In the **SDK flavor** the driver links `libclang_rt.builtins.a` from its own resource dir and the
problem simply does not arise. That archive lives under
`$MINIXRS_SDK/lib/clang/<ver>/lib/aarch64-unknown-minixrs/` — and **nothing in this repo may
hard-code that `<ver>`.** It is tooling's rule and it is why `usable_sdk` probes neither the archive
nor the resource dir: one driver invocation never mentions the version component, so let the driver
derive it.

## The host environment is a trap

clang folds `CPATH` and the `*_INCLUDE_PATH` family into the **front** of the include search list —
ahead of its resource dir *and* ahead of the sysroot — and `-nostdinc` does not suppress them. A
foreign `errno.h` reachable that way would shadow musl's, and decision D7 turns on the fork's errno
*values* being the ones the kernel agrees with. So `kernel/build.rs` routes every clang invocation
through `clang_command`, which removes `CPATH`, `C_INCLUDE_PATH`, `CPLUS_INCLUDE_PATH`,
`OBJC_INCLUDE_PATH`, `OBJCPLUS_INCLUDE_PATH`, `LIBRARY_PATH` and `SDKROOT`.

Check your own machine with one line:

```sh
$MINIXRS_SDK/bin/clang -E -v --target=aarch64-unknown-minixrs -x c /dev/null
```

Scrubbed, the list should be the resource dir, then the sysroot, then `/usr/local/include`. That
last entry is injected by the fork's driver itself and is **not** an environment leak; it sorts
*after* the sysroot, so it can only supply headers musl lacks. Resist "fixing" it with
`-nostdlibinc`, which would drop the sysroot along with it.

## Measured shapes

Same source, same libc, two toolchains — `hello` as it was linked when the SDK flavor first built it
(P3c). The sizes have moved with the toolchain since, and the installed file is now a stripped copy;
[Adding a C program](#adding-a-c-program) has today's. The shapes are what this table is for:

|                  | SDK                | in-tree musl         |
| ---------------- | ------------------ | -------------------- |
| Size             | 46,664 B (45.6 KB) | 200,152 B (195.5 KB) |
| `PT_LOAD`s       | 4                  | 3                    |
| Entry            | `0x101000`         | `0x101000`           |
| Brand note       | `0x100200`         | `0x117000`           |
| Last mapped byte | `0x108ce0`         | `0x11caf8`           |

Both sit far below `uspace::USER_REGION_LIMIT` (`0x3FFE_F000`) — the ceiling every VA a process
places by hand has to clear, and the bound the tooling repo's `check-image.sh` refuses a `PT_LOAD`
against. The larger build's last mapped byte, `0x11caf8`, is three orders of magnitude short of it.

`0x200000` used to be the stack; it is not any more. The stack is 16 pages at `0x3FFF_0000`, flush
beneath the device window, with an unmapped guard page below it. `0x200000` is instead where
SDK-built images will *start* once the patched clang stops forcing `--image-base=0x100000` — that
pin existed only to keep images off the old stack page, so the compensation has no subject left. The
figures above were measured with the pin still in place: when it drops, the SDK column shifts up by
1 MiB and the in-tree-musl column does not move, because repo-built images keep `user.ld`'s explicit
`0x100000`. Two different load bases are fine — each image has its own TTBR0, the same reasoning
that already lets every server share one base.

The size gap is mostly `-z separate-loadable-segments` splitting RO/RX/RW/relro across four segments
in the SDK build versus three, plus differing section merging — not a libc difference.

This closes a loop from slice 5.7. At 4096 bytes per MFS block, the SDK flavor's installed `hello`
(34,048 bytes) is **9 blocks** — still past the seven direct zones, so `hello` continues to exercise
MinixFS's single-indirect arm in the SDK flavor exactly as it does in the musl one. `/etc/pattern`'s
40 KiB mandate is therefore unchanged: it is still what keeps that arm live in the `worker`-fallback
configuration, where `hello` is 4 blocks and fits inside the direct zones.

### Verifying a build

```sh
# SDK flavor
$MINIXRS_SDK/bin/llvm-readelf --file-header --program-headers --notes target/hello/hello
strings target/hello/hello | grep llvm-minixrs   # provenance: the fork's clang + lld

# tooling's gates -- run from the checkout, they are not installed into the SDK
~/src/tooling/verify/check-brand.sh target/hello/hello   # BRANDED minixrs abi_version=1
~/src/tooling/verify/check-image.sh target/hello/hello   # LOADABLE
```

Read `target/hello/hello` only after a **successful** build, and remember that both flavors write
that one path (and `target/hello/hello.stripped` beside it): a panic — or a run with a different
`MINIXRS_SDK` — leaves the other flavor's binary there. These commands read the linked file; the one
that boots is the `.stripped` copy, which keeps the program headers and the note and has no symbol
table. For the musl flavor use the SDK-free reader, since a musl-only developer has no
`$MINIXRS_SDK/bin`:

```sh
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-readobj --program-headers \
  --elf-output-style=GNU target/hello/hello
```

### Two things nothing enforces

The SDK links **its own** musl, built from the same fork but at whatever commit tooling's
`build-sysroot.sh` last saw. `$MINIXRS_SDK/sysroot/.stamp` records it as `musl=<sha>`. Since
pre-Phase-7 chunk 8 moved `external/musl` to the fork's process calls the two differ in substance:
the stamp still names `ff8769aa…`, the commit before them, until tooling rebuilds the sysroot. Slice
7.1 adds a second step of the same kind — the fork commit with `dup`, `dup3` and `fcntl`
([Descriptors](#descriptors)), which the SDK's copy lacks until its own rebuild; an SDK-flavour boot
of 2026-12-27 failed `spawn` and `fds` at their first `fork()` for exactly this. Even when the two
agree an equality check is impossible, because the two SHAs legitimately differ. So it is a
**manual** check, and the consequence of skipping it is that the two flavors quietly test different
libc code — rebase the fork without re-running `build-sysroot.sh` and that is exactly what happens.

The stamp's `minixrs=<sha>` is the same kind of snapshot for the installed `minixrs/*.h` headers: it
names the commit whose `gen-c-headers` output was installed, and it does not track. That is
tolerable only because of decision D8's ABI freeze — so **any `kernel-shared` ABI change requires
re-running tooling's `scripts/build-sysroot.sh`.**

## The ELF brand

The kernel refuses to load an unbranded ELF. For Rust binaries the 28-byte `.note.minixrs.ident`
note comes from `minixrs_abi_note::brand!()`; for C it is emitted from `crt/crt1.c` as a
`.pushsection` global asm, so every C program is branded with no opt-in. `crt1.o` is linked
explicitly rather than pulled from an archive, so — unlike a `libc.a` member — it can never be
dropped by archive-member selection.

Regressing it fails the **kernel build**, not the boot: `kernel/build.rs` runs the same `scan_brand`
check on every server it packs into the boot archive and on every C program's installed, stripped
bytes before they go into the root filesystem image.

## The ABI freeze

Slice 5.6 is the ABI freeze point (phase-5 decision D8). There is now C that depends on the message
layout, the call numbers, the endpoint encoding, and the errno values, and it lives in a **different
repository**. Past this slice those change only via a deliberate ABI-bump PR touching both repos
together.

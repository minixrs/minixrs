# Phase 7: Userland — design + slice plan

Produced by the chunk-10 design session ([`phase-7-prep.md`](phase-7-prep.md)), 2026-12-25. Every
design decision below is **locked** (decided with rationale, alternatives recorded); the slice list
is the working decomposition. Decisions are labelled `J1…J14` — distinct from Phase 5's `D1…D13`,
Phase 6's `H1…H12` and the prep chunks' own letters, all of which stay in force and are cited by
their own labels.

> **Status convention.** A slice's status is a GFM checkbox — `- [ ]` not started, `- [x]` done —
> checked by the PR that does the work, in that same PR. The first unchecked box in plan order is
> the next slice. Full rule: [`docs/conventions/git-and-prs.md`](../conventions/git-and-prs.md).

**Milestone:** the boot ends at a **login prompt**, on the serial line and on the framebuffer. A
user logs in by name and password and gets a shell written for minix.rs, in Rust; navigates the root
filesystem with a working directory; creates, copies, renames and removes files and directories
under permission checks; runs pipelines and redirections; interrupts a command with `^C`, stops one
with `^Z` and resumes it with `fg`; and runs a shell script from the disk that exercises the command
list of [`../plan.md`](../plan.md). `init` is a PID 1 that runs `/etc/rc` and respawns the getty,
and the proof battery runs from `/etc/rc` on every boot, to the end of the phase.

This is wider than the three bullets [`../plan.md`](../plan.md) carried before this session: the
user's rulings of 2026-12-25 put signal handlers, job control, uids and permission checks, and a
wall clock inside the phase rather than after it.

## Status

- [x] **7.1** — the descriptor model: a filp layer in VFS, `fork` inheritance, `dup`, close-on-exec
      ([record](#slice-71-the-descriptor-model))
- [x] **7.2** — process identity and capacity: reparenting, pids, 64 process slots
      ([record](#slice-72-process-identity-and-capacity))
- [ ] **7.3** — the line discipline and `termios`: canonical input, `isatty`, a prompt that shows
- [ ] **7.4** — the working directory, `stat` and `getdents`
- [ ] **7.5** — the shell, part 1: prompt, `fork`/`exec`/`wait`, builtins — **sub-milestone: a
      command typed at a prompt**
- [ ] **7.6** — PFS: pipes, and redirections in the shell
- [ ] **7.7** — namespace writes: `unlink`, `mkdir`, `rmdir`, `rename`, `link`
- [ ] **7.8** — signals, part 1: dispositions, handlers, `SIGCHLD`, process groups, `^C`
- [ ] **7.9** — signals, part 2: job control — stop and continue, `^Z`, `fg` / `bg` / `jobs`
- [ ] **7.10** — time: the PL031 wall clock, `SYS_TIMES`, `sleep`, timestamps
- [ ] **7.11** — identity: uids and gids, permission checks, `/etc/passwd`, `login`
- [ ] **7.12** — `init` runs `/etc/rc` and respawns a getty — **sub-milestone: the boot ends at a
      login prompt**
- [ ] **7.13** — coreutils fill-out and scripts — **milestone**

---

## Where the prep left the ground

Facts the design rests on, each read in the source on `main` at `828ad88d` (2026-12-25), not carried
from a slice document.

- **What C can reach.** `external/musl`'s `src/minixrs/_syscall.c` dispatches twenty-one Linux call
  numbers: `read`, `readv`, `write`, `writev`, `openat`, `close`, `lseek`, `brk`, `mmap`, `munmap`,
  `exit`, `exit_group`, `getpid`, `getppid`, `clone` (in `_Fork`'s shape), `execve`, `wait4`,
  `kill`, `tkill`, `set_tid_address` and `ioctl`. `ioctl` answers `ENOTTY` always, so `isatty` is
  false and stdout is fully buffered. Everything else is `ENOSYS` — `fstat`, `pipe2`, `dup3`,
  `fcntl`, `rt_sigaction`, `rt_sigprocmask` among them — and `pipe2`'s `ENOSYS` is load-bearing: it
  is all that keeps `posix_spawn` and `system` from reaching `__clone`'s raw Linux trap.
- **The request bands.** PM has seven requests (`PM_GETPID`, `PM_FORK`, `PM_EXIT`, `PM_WAIT`,
  `PM_EXEC`, `PM_GRANT_TEST`, `PM_KILL`); VFS seven (`VFS_WRITE`, `VFS_OPEN`, `VFS_READ`,
  `VFS_CLOSE`, `VFS_EXEC_STAGE`, `VFS_LSEEK`, `VFS_PM_EXIT`); the FS band six (`FS_READSUPER`,
  `FS_LOOKUP`, `FS_READ`, `FS_WRITE`, `FS_CREATE`, `FS_TRUNC`); the CDEV band two (`CDEV_WRITE`,
  `CDEV_READ` — there is no ioctl request). Each band is `0x100` wide and every one from PM's
  `0x700` up to `NOTIFY_MESSAGE` is allocated; Phase 7 grows bands and opens none.
- **Descriptors.** VFS's table (`servers/vfs/src/fd.rs`) is `NR_FDS` = 8 entries per process, each
  owning its own offset; every row starts with 0, 1 and 2 on the console; exit resets a row
  (`VFS_PM_EXIT`), `fork` duplicates nothing, and VFS hears of no fork. It hears of an exec only as
  `VFS_EXEC_STAGE`, the request to stage the file; the one lifecycle message is `VFS_PM_EXIT`, and
  nothing could apply a close-on-exec.
- **Paths.** `VFS_OPEN` names its path by address and length and VFS reads it with `SYS_COPY`;
  `FS_PATH_MAX` and `PM_EXEC_PATH_MAX` are 64, and `PM_EXEC` and `VFS_EXEC_STAGE` carry their path
  **inline**, in the message; VFS refuses a relative path (`EINVAL`), and PM reads a `PM_EXEC` name
  with no leading `/` as a boot module's (`servers/pm/src/path.rs`), so a relative program path
  cannot travel in that field at all; the four `/dev` names (`console`, `null`, `zero`, `hvc0`) are
  a string table in `servers/vfs/src/dev.rs`, not inodes.
- **Processes.** `NR_SERVED_PROCS` is 32 and sizes the tables of PM, VM, SCHED and VFS; the fork
  pool is slots 20 to 31. PM keys children on the parent's slot, gives a fork one more than the
  highest pid any live or zombie entry holds, and reparents nobody
  ([chunk 8's hand-over](phase-7-prep.md#chunk-8-processes-from-c)). The kernel's own table is
  `NR_PROCS` = 1024.
- **Signals.** `kernel-shared`'s `signal.rs` names twelve numbers, in musl's aarch64 numbering, and
  `SIGINT` is not one of them. PM's table has two dispositions — terminate, or ignore — and no
  process can change either; nothing can stop; `SIGCHLD` is never raised. The kernel has `SYS_KILL`,
  `SYS_GETKSIG` and `SYS_ENDKSIG`, and no way to run a function in a process.
- **Time.** `SYS_TIMES` is the one kernel call still answering `ENOSYS` from `stubs.rs`;
  `SYS_SETALARM` is real (slice 4.4). A user process may make no kernel call at all — the trap
  answers `ECALLDENIED`. Nothing in `kernel/` or `drivers/` names the PL031.
- **The terminal.** TTY's input is raw, `TTY_INPUT_MAX` is 256 bytes, `CDEV_MAX_IO` is 256, and the
  keyboard's echo is the only echo.
- **MinixFS.** The on-disk inode already has `mode`, `uid`, `gid`, `nlinks`, `atime`, `mtime` and
  `ctime`. MFS writes `mode` at create and reads its type bits; it checks no permission bit, owner
  or group, and stamps no time. It has no free-inode path.
- **PFS** is `PFS_PROC_NR` 8, a reserved boot slot inside `NR_BOOT_PROCS` with no ELF; `fs/pfs` is
  five lines. DS's `CAP` is 16 with 13 keys in use
  ([the debt list](phase-6-virtio.md#open-debts-at-phase-6s-close)).
- **Userland.** `userland/init` (528 lines of Rust on raw IPC) is a PID 1 that execs the boot module
  `battery` (4,298 lines of Rust) and reaps it. Four C programs are on the root filesystem —
  `hello`, `fileio`, `args`, `spawn` — built from `kernel/build.rs`'s `C_PROGRAMS` table.
  `userland/sh` and `userland/coreutils` are five-line Rust placeholder crates. A Rust user program
  has no runtime to link: `init` and the battery depend on `kernel-shared`, `minixrs-ipc` and the
  ABI note and each carries its own request wrappers.
- **The image.** 512 blocks (2 MiB) and 256 inodes, one directory level deep; `VFS_EXEC_MAX` is 512
  KiB against the stripped installed file.

## Locked design decisions

### J1. Descriptors are references to a shared open-file table in VFS

VFS gains MINIX's **filp** layer: a descriptor is an index into a system-wide table of open files,
each entry holding the object, the offset, the open flags and a reference count. `fork` makes the
child's descriptors reference the parent's entries, so offsets are shared as POSIX requires; `dup`,
`dup2` and `dup3` add references; close-on-exec is a per-descriptor flag (`O_CLOEXEC` at open,
`FD_CLOEXEC` through `fcntl`). PM tells VFS of a fork and of an exec, as it already tells it of an
exit, and VFS finishes before PM replies to the caller. `NR_FDS` goes 8 → 16.

This pays M16 ([`phase-6-prep.md`](phase-6-prep.md)'s Deferred table) and is the precondition of
every redirection and pipe.

*Rejected:* copying each descriptor with its own offset at `fork` (no filp layer, and wrong the
first time a parent and child append to one redirected file); inheritance done in libc by re-opening
(cannot share an offset, and cannot inherit a pipe at all).

### J2. PM gives a process an identity that outlives its slot

Three defects [chunk 8](phase-7-prep.md#chunk-8-processes-from-c) handed over, fixed together in
7.2. **Children are found by the parent's pid, not its slot**, so a process forked into a dead
parent's slot inherits nothing. **Orphans are reparented to `init`**, which reaps whatever it is
handed; a zombie orphan is reaped at once. **Pids are not reused at once**: PM hands them out from a
counter that only moves forward, wraps at a bound, and skips a pid that names a live process, a
zombie, or a process group.

`__clone`'s raw Linux trap in the fork (`src/thread/aarch64/clone.s`) is owned by 7.6, the slice
whose `pipe2` first lets `posix_spawn` and `system` reach it.

*Rejected:* leaving reparenting to the signals slice (a process that outlives its parent is
reachable from 7.5 on, the first time a command forks and exits).

### J3. Capacity is raised once, before the shell

`NR_SERVED_PROCS` goes 32 → 64 in 7.2 — 44 fork slots where there are 12 — in the one constant PM,
VM, SCHED and VFS already share. The fork pool's base does not move, so no fork-slot marker does.
`NR_FDS` is J1's. Left where they are, each with what will first feel it in [Capacity](#capacity):
VM's `MAX_REGIONS` (16), the eager-copy `fork`, `VFS_EXEC_MAX`, `TTY_INPUT_MAX`, the virtqueue
depth.

*Rejected:* staying at 12 slots and making `EAGAIN` from `fork` a tested shell path — the battery
alone holds eight of the twelve at its widest, and from 7.12 it runs under the shell that runs
`/etc/rc` — nine, before that script starts anything else — while a later session's shell, a
three-stage pipeline and two background jobs are six with the battery gone.

### J4. Pipes live in PFS

`fs/pfs` becomes a boot server in the slot reserved for it. It holds a pipe's bytes and answers the
FS band's read and write for them; VFS owns the two descriptors, the blocking of a reader on an
empty pipe and a writer on a full one, the wake-up, and `EPIPE`; `SIGPIPE` is raised through PM
without VFS waiting on it (PM already calls VFS, so a request back would close a cycle — the shape
is 7.8's spec, and until 7.8 a write to a pipe with no reader answers `EPIPE` and signals nobody).
VFS therefore talks to **two** file servers, a thing no boot has shown. (It does not repay what
[chunk 9](phase-7-prep.md#chunk-9-the-ramdisk-ruling-h7-and-the-firmware-framebuffer-boot) gave up:
that was one file server over two block drivers.) PFS is found through DS and takes one of DS's
three spare keys.

*Rejected:* pipes inside VFS (fewer messages and no new server, but VFS grows a buffer store it does
not otherwise have, and slot 8 stays a name with nothing behind it).

### J5. The working directory is VFS's

Each process has a working-directory inode in VFS, the root at boot and inherited at `fork`; `chdir`
is a VFS request; a relative path is looked up from it. With it comes a limit for a path named **by
address**: `PATH_MAX` 256, and 60 bytes a component (MinixFS v3's directory entry). `FS_PATH_MAX`
and `PM_EXEC_PATH_MAX` — one constant, the inline field's width — stay 64: 256 bytes do not fit a
message, and widening the field would move `PM_EXEC`'s argument offsets. How a long path travels
from VFS to a file server — whole, through a grant, or a component at a time — is 7.4's spec.
`getcwd` is answered by VFS walking `..` from the inode.

**`exec`'s path is the one existing layout this touches.** `PM_EXEC` carries its path inline and an
assertion in `callnr.rs` holds it to 64 bytes ahead of the argument block's fields; a longer or a
relative program path (which the inline field reads as a module name) needs the path named by
address, as `VFS_OPEN`'s is, and `VFS_EXEC_STAGE` told whose working directory to start from. 7.4
owns that as a deliberate change to a C-reachable payload, under
[J13](#j13-d8-every-slice-that-adds-a-c-reachable-number-is-a-deliberate-abi-change), with the
inline form still accepted.

*Rejected:* a string in libc prepended by the shim (no VFS change, but the directory crosses `exec`
only through the environment and VFS can never refuse to remove a directory that is in use).

### J6. The FS band grows by addition, and `/dev` stays a table

`stat` / `fstat` (which pays `SEEK_END`), `getdents`, `unlink`, `mkdir`, `rmdir`, `rename`, `link`,
`chmod`, `chown` and `utimens`-shaped requests are added to the VFS and FS bands by the slice that
first needs each; MFS gains the free-inode path and directories past seven blocks with 7.7. Every
one is additive under D8 and every one is C-reachable
([J13](#j13-d8-every-slice-that-adds-a-c-reachable-number-is-a-deliberate-abi-change)). Device nodes
stay VFS's string table: `/dev` is not on the disk, and `ls /dev` shows what VFS synthesises for it
or nothing.

*Rejected:* device nodes as MinixFS inodes with `mknod` (the honest shape, and a second place a
device's identity is stored before anything needs it).

### J7. The line discipline is TTY's, and `termios` reaches it through a CDEV ioctl

Per H8, TTY owns the keymap and the line discipline. It gains canonical mode (a read returns a whole
line), erase, kill and end-of-file, echo on **both** inputs, and — with 7.8, when process groups
exist — the signal characters, for which it tells PM to signal the terminal's foreground process
group ([J8](#j8-signals-go-all-the-way-handlers-and-job-control)). That is not a blocking request:
PM calls VFS and VFS calls TTY, so TTY waiting on PM would close a cycle; the shape is 7.8's spec. A
`CDEV_IOCTL` request is added to the CDEV band, VFS forwards `ioctl` on a character device to its
driver, and TTY answers `TCGETS`, `TCSETS` and their variants, and `TIOCGWINSZ` from 7.3,
`TIOCGPGRP` and `TIOCSPGRP` from 7.8; every other driver answers `ENOTTY`. `isatty` becomes true,
stdout line-buffered, and a prompt appears. Raw mode stays reachable through `termios`, so the
battery's byte-exact proofs set it rather than lose it.

*Rejected:* canonical processing in libc or in the shell (every program that reads a line would
carry its own, and `^C` could not reach a program that is not reading).

### J8. Signals go all the way: handlers and job control

The user's ruling. PM owns a process's dispositions, mask and pending set, in MINIX's shape; the
kernel gains what is needed to **run a handler** — build a signal frame on the user stack, and
restore the interrupted context on return — as new kernel calls PM alone may make. musl's
`rt_sigaction`, `rt_sigprocmask`, `rt_sigreturn`, `rt_sigpending` and `rt_sigsuspend` get cases onto
PM, and the Rust runtime gets the same: a registration wrapper and the trampoline a Rust handler
returns through, which the shell uses for `SIGINT` and `SIGCHLD`. `SIGCHLD` is raised; `SIGINT`,
`SIGQUIT`, `SIGPIPE`, `SIGHUP` and `SIGALRM` are named. PM gains process groups and sessions
(`setpgid`, `getpgid`, `setsid`), and TTY a foreground group.

Job control is its own slice (7.9): a **stopped** state in PM and the kernel, `SIGSTOP` / `SIGTSTP`
/ `SIGCONT` given their real default actions (they are ignored today), `SIGTTIN` and `SIGTTOU` for a
background process that touches the terminal, `WUNTRACED` and `WCONTINUED` in `wait`, and the
shell's `fg`, `bg` and `jobs`.

*Rejected:* dispositions limited to default and ignore with no handlers (enough for a shell to
survive `^C`, and the recommendation the user overruled — it leaves `trap`, a real `abort`, and
every program that cleans up on a signal for later); handlers without job control.

### J9. Time comes from the PL031, once, and from the tick

The machine's PL031 is read once at boot for the wall-clock time at that instant; the time after
that is that base plus the kernel's monotonic tick. `SYS_TIMES` is implemented. A user process
reaches time and sleep through PM (`clock_gettime`, `nanosleep`, `alarm`-shaped requests), PM
holding the one kernel alarm and a queue of sleepers. MFS stamps `atime`, `mtime` and `ctime` from
the same clock. Which process reads the RTC — the kernel at boot, as it probes virtio, or a driver —
is 7.10's spec.

*Rejected:* uptime only (nothing new to map, and every timestamp on a disk that persists across
boots is meaningless); a clock server holding the alarm queue (MINIX keeps it in PM too, and a new
boot server and DS key for one queue is the cost of PFS without its proof).

### J10. Identity is real: uids, gids and permission checks

The user's ruling. PM holds each process's real and effective uid and gid, inherited at `fork`
(`getuid`, `setuid` and their kin); `init` is uid 0. VFS and MFS enforce the mode bits MinixFS
already stores on lookup, open, `exec`, and every namespace write, with uid 0 exempt; `PM_KILL`
gains its permission check. `/etc/passwd` and `/etc/group` are files on the root; `login` checks a
name and a password and sets the uid before it execs the shell. `chmod` and `chown` change what is
then checked. Where the check sits — VFS, with attributes from the file server, or the file server,
with credentials in the request — is 7.11's spec.

*Rejected:* a `login` that is only a prompt, with identity deferred to Phase 8's trust model (the
recommendation the user overruled). Not in the phase: the set-uid bit at `exec`, supplementary
groups, and `su`.

### J11. Userland is Rust; the shell is written here

The user's ruling, changed the day it was made: first C on musl, then Rust. The shell and the tools
are `no_std` Rust programs on the IPC ABI, as `init` and the battery are, filling the two
placeholder crates `userland/sh` and `userland/coreutils`. They stand on a **shared userland runtime
crate** — entry, the request wrappers for PM, VFS and VM, an allocator that grows through `VM_BRK`
or `VM_MMAP`, formatted output, the argument vector — which lands with the first tool (7.4) and
which `init` and the battery move onto. The build's program table learns to install a Rust program
on the root filesystem in the same slice. The shell is **written for minix.rs** — a bounded POSIX
subset: simple commands, pipelines, redirections, `&`, `;`, `&&` / `||`, quoting, variables, `if` /
`while` / `for`, the builtins a shell must have, and job control. The tools are one **multi-call
binary**, each applet a hard link to it that `mkfs-mfs` makes when it builds the image.

The C library does not stop:
[J13](#j13-d8-every-slice-that-adds-a-c-reachable-number-is-a-deliberate-abi-change) keeps musl in
step with every request the phase adds, proved by a small C program beside the Rust one.

*Rejected:* C on musl (it would make the shell the libc port's first real consumer, and was the
session's recommendation and the user's first answer); a Rust `std` port (a project of its own);
porting NetBSD's `ash`, the shell MINIX 3 ships (a full POSIX `sh`, at the price of thousands of
vendored lines and a libc surface owed before the first prompt).

### J12. `init` stays a small Rust PID 1, and the battery stays in the boot

`init` stays Rust on raw IPC. From 7.12 it runs `/bin/sh /etc/rc`, as MINIX's does, then starts a
getty on the console and starts it again whenever it exits, reaping orphans throughout. `/etc/rc`
runs the battery, so **the battery is installed on the root filesystem** (`/bin/battery`) by 7.12 —
`exec` keeps one rule for a name, and the build has installed Rust programs since 7.4.

[The sequencing rule](phase-7-prep.md#sequencing-keep-the-battery-until-the-shell-is-green) binds
every slice: the battery's markers stay required to the end of the phase, a slice adds markers and
does not delete one to make room, and once a slice proves something through the shell the shell's
line becomes the required marker.

*Rejected:* a rule that a bare name is a boot module (a second meaning for `exec`'s argument, kept
for one program).

### J13. D8: every slice that adds a C-reachable number is a deliberate ABI change

Nothing in this phase moves an existing value, and one existing payload gains a second form
([J5](#j5-the-working-directory-is-vfss)'s `PM_EXEC` path). But nearly every slice adds request
numbers, payload fields or kernel calls that C reaches, and each such slice is a deliberate ABI
change on [`abi.md`](../conventions/abi.md)'s rules: the numbers land in `kernel-shared`, the fork's
commit and the `external/musl` bump are in the slice's PR, and the fork is edited by a **separate
session from a hand-off plan**, never from a minixrs session. The SDK flavour's row of the
[three-boot matrix](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage) is red from such a
slice until the tooling repository rebuilds its sysroot; a slice records that row as red-by-design
and names the hand-off, as chunk 8 did. The crates' next version, `0.3.0`, is cut by Phase 7's
close-out with all of it.

**A Rust shell does not lift this.** Its programs reach the new requests without the library, so a
slice could ship with musl untouched and the C side would fall a phase behind unseen. Each slice
that adds a request a POSIX call maps to therefore also hands off its musl case, and proves it with
a C program on the root filesystem beside the Rust proof — `fileio` and `spawn` are the shape.

### J14. Every Phase 7 debt has a slice or a named deferral

The [debt assignment](#debt-assignment) table below is part of this decision: a slice's spec starts
from its rows.

### Standing rules carried in, not re-decided

- **Always reply; define and refuse**
  ([`servers-and-drivers.md`](../conventions/servers-and-drivers.md)). A new request a server does
  not serve yet is answered with its own errno, not dropped.
- **No server blocks on a client.** A read that must wait — a terminal line, an empty pipe, a
  `wait`, a sleep — parks the caller and returns to the receive loop, as VFS's console read has
  since 6.5.
- **Counts in markers are recomputed from constants**, and a fork or exec added ahead of the
  battery's rotation owes a raised trace-head constant
  ([`testing-and-markers.md`](../conventions/testing-and-markers.md#markers)).
- **The four boots, both screen verdicts, and the flavour matrix** of the
  [definition of done](../conventions/docs-and-workflow.md#slice-workflow) bind every slice; a slice
  that changes the C build or the library runs the matrix.
- **Never run a `userland/` C program on the host.**

---

## Slice decomposition

Ordering rationale: **descriptors first**, because redirection, pipes and a shell's own `fork` all
stand on shared open files. **PM's identity and the capacity raise second**, before anything forks
in earnest. **The terminal third**, because without `isatty` no prompt appears, and the shell slice
should not also be the line-discipline slice. **The shell as early as it can run a command**, so
every later slice is proved by typing at it. **Signals after pipes**, so `SIGPIPE` and `SIGCHLD`
have their first real customers; **identity late**, after every namespace operation it must police
exists; **`init` and `/etc/rc` next to last**, when there is a shell to run the file and a `login`
to end at.

Each slice gets its own `docs/superpowers/specs/` design and `docs/superpowers/plans/` plan; this
file links to them as they land and does not restate them.

| Slice    | Goal                                                               | Observable proof                                                                                                    |
| -------- | ------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------- |
| **7.1**  | Filp layer, `fork` inheritance, `dup`/`dup2`/`dup3`, close-on-exec | A child writes through a descriptor its parent opened; the parent's offset has moved                                |
| **7.2**  | Pid-keyed children, reparenting, pids not reused, 64 slots         | An orphan is reaped by `init`; a reaped pid is `ESRCH` across forks; more than twelve forked processes live at once |
| **7.3**  | Canonical input, echo, `CDEV_IOCTL`, `termios`, `isatty`           | A typed line with a backspace arrives whole at `read(0)`; a C program's prompt shows unflushed                      |
| **7.4**  | Cwd in VFS, `chdir`, relative lookup, `stat`/`fstat`, `getdents`   | An `ls` of `/bin`; `chdir` then a relative `open`; `lseek(SEEK_END)`                                                |
| **7.5**  | `/bin/sh`: prompt, parse, `fork`/`exec`/`wait`, builtins, `$?`     | A command typed over QMP runs and its output is on the screen                                                       |
| **7.6**  | PFS; `pipe2`; `\|`, `<`, `>`, `>>` in the shell; `__clone` fixed   | `cat /etc/motd \| wc` and `echo hi > /tmp/x` from the shell; `system()` from C                                      |
| **7.7**  | `unlink`, `mkdir`, `rmdir`, `rename`, `link`; free-inode; injector | `mkdir`, `cp`, `mv`, `rm` round trip; inode and zone counts return; the reboot runs the battery                     |
| **7.8**  | `sigaction`, handlers, masks, `SIGCHLD`, process groups, `^C`, `&` | A handler runs and returns; `^C` ends a running command and the shell survives                                      |
| **7.9**  | Stopped state, `SIGTSTP`/`SIGCONT`, `WUNTRACED`, `fg`/`bg`/`jobs`  | `^Z` stops a command, `jobs` lists it, `fg` resumes it                                                              |
| **7.10** | PL031, `SYS_TIMES`, `clock_gettime`, `nanosleep`, timestamps       | `sleep 1` returns after a second; `date` prints the host's date; an mtime changes                                   |
| **7.11** | uids/gids in PM, permission checks, `chmod`/`chown`, `login`       | A non-root user is refused a write to `/etc/passwd` and `kill` of another's process                                 |
| **7.12** | `init` runs `/bin/sh /etc/rc`, respawns a getty; battery on root   | The boot ends at a login prompt; a killed shell comes back; `battery ok` from `/etc/rc`                             |
| **7.13** | The applet list of [`../plan.md`](../plan.md); shell scripts       | A script on the root runs the command list end to end after a typed login                                           |

What each slice owes beyond its row:

- **7.1** — ([design](../superpowers/specs/2026-12-26-descriptor-model-design.md)) `VFS_PM_FORK` and
  `VFS_PM_EXEC`-shaped notifications; `fcntl` (`F_DUPFD`, `F_GETFD`, `F_SETFD`, `F_GETFL`); the
  battery's children stop relying on a default row. PM's discarded `VFS_PM_EXIT` result (6.6
  debt 13) is read here.
- **7.2** — ([design](../superpowers/specs/2026-12-27-process-identity-design.md)) every table sized
  by `NR_SERVED_PROCS` and every marker that counts one; VM's `set_brk` refuses a break that would
  cross a live `mmap` region (the cheap fix chunk 5 of the last prep left owed, taken here because
  the slice is in VM already); `init` reaps whatever it is handed, not only the battery.
- **7.3** — 6.5 debt 5, 6.8 debts 5 and 23, the serial half of 6.8 debt 1's echo; `TTY_INPUT_MAX` as
  the canonical line's limit; the screen check's typed look moves from the battery's gate to
  whatever now reads the line. Canonical mode, echo and `termios` only: the signal characters and
  the group ioctls are 7.8's.
- **7.4** — how a path longer than the inline 64 bytes reaches the file server (the inline field is
  not widened); `SEEK_END`; `getcwd`; `PM_EXEC`'s path by address (J5); the shared Rust runtime
  crate, the program table's Rust row, `userland/coreutils` with its first applet, `ls`, and hard
  links in `mkfs-mfs` so an applet is a name and not a copy.
- **7.5** — 6.8 debt 2 (something finally *uses* what is typed); `userland/sh` is filled in. `echo`
  is a builtin, and `sh -c` exists because musl's `system` is `posix_spawn` of it. `init` starts
  `/bin/sh` on the console once the battery has ended — an interim arrangement 7.12 replaces with
  `/etc/rc` and the getty. The shell has no pipes, redirections, `&` or job control yet and says so
  in its own errors.
- **7.6** — DS's `CAP` or a ruling (PFS is the 14th key of 16); the PFS boot markers; `posix_spawn`;
  a `/tmp` in the image; the `cat` and `wc` applets. A write to a pipe with no reader answers
  `EPIPE` and does **not** call PM: `SIGPIPE` is 7.8's.
- **7.7** — the fault-injecting BDEV and the **four** write-back orderings (the two carried from
  Phase 5, `unlink`'s and `mkdir`'s); 6.4 debt 4 (the battery restores the image, so the reboot is
  checked against the full set); the `mkdir`, `rmdir`, `cp`, `mv` and `rm` applets; a rootfs deeper
  than one level if a slice needs it.
- **7.8** — the kernel's signal frame is a kernel change proved in QEMU, with its own mutation rows;
  6.5 debt 12 (a process killed while parked in a VFS read); a second reader of the console (6.5
  debt 6 / 6.6 debt 8), first reachable here because `&` is; TTY's signal characters and group
  ioctls; the runtime's handler registration and return trampoline, with the handler proof run in
  Rust and in C; the non-blocking raise of `SIGPIPE`.
- **7.9** — nothing can stop today, so the stopped state touches PM, the kernel's run-queue flags,
  SCHED's accounting and `wait`.
- **7.10** — the `sleep` and `date` applets; a device page for the RTC under H2's rule that the
  allow-list follows the mapping.
- **7.11** — every refusal is a marker, and each new guard has a mutation; `PM_KILL`'s check.
- **7.12** — `init`'s markers move once, under the sequencing rule; the feeder and the dumper learn
  to log in.
- **7.13** — the applets no earlier slice needed (`head`, `tail`, `grep`, `chmod`, `pwd`, `env`,
  `uname`, `kill`, `ps`, `true`, `false`, `test`) and the requests they still lack: a process
  listing from PM for `ps`, and `uname`; the phase's release chunk and close-out follow it, in a
  prep file of their own.

## Slice records

### Slice 7.1: the descriptor model

**Goal:** a descriptor is a reference to an open file that VFS shares between the processes holding
it (J1) — the proof the slice table names: a child writes through a descriptor its parent opened,
and the parent's offset has moved.

**Design:**
[`2026-12-26-descriptor-model-design.md`](../superpowers/specs/2026-12-26-descriptor-model-design.md),
decisions `X1…X12`; what the built slice does differently from the approved text is its §7.
**Plan:** [`2026-12-26-descriptor-model.md`](../superpowers/plans/2026-12-26-descriptor-model.md),
whose ledger and rulings table record every measurement and decision made during the run.
**Hand-offs:** [the musl fork's](../superpowers/plans/2026-12-26-descriptor-model-musl.md), executed
— the fork's commit `2fb2a93a`, which `external/musl` pins through its merge `1d83e6ab` on the port
branch — and [tooling's](../superpowers/plans/2026-12-26-descriptor-model-tooling.md), **not
executed**. **Status: done** (checked in the Status list above).

**What it built.** VFS keeps a system-wide table of open files (`NR_FILPS` 128) under per-process
descriptor rows (`NR_FDS` 16, allocated lowest-free from 0); each open file carries its offset, its
access mode — now enforced — and a reference count, and each descriptor its close-on-exec flag. Four
requests, additive under D8 (`NR_VFS_MSGS` 7 → 11): `VFS_DUP`, which always names its target;
`VFS_FCNTL` (`F_DUPFD`, `F_DUPFD_CLOEXEC`, `F_GETFD`, `F_SETFD`, `F_GETFL`), whose `F_DUPFD` 0 is
plain `dup`; and PM's own `VFS_PM_FORK` and `VFS_PM_EXEC`. PM tells VFS of every fork before the
child is released and of every exec before the new image runs, and reads the answers,
`VFS_PM_EXIT`'s included (6.6 debt 13, paid); the kernel leaves an exec'd process frozen on
`RTS_NO_PRIV` until PM releases it. Exit empties a row where it used to reset it. From C: `dup`,
`dup2`, `dup3` and `fcntl` in the fork's shim, and `/bin/fds`, the fifth C program. M16 is paid.

**Verification, 2026-12-27** (dev machine, QEMU 11, musl flavour unless said, `external/musl` at
`2fb2a93a`, the boots run one at a time, load average 1.5 to 5.1, each log read whole):

| Boot                                            | Checker                                      | Screen                   | To the last required line  |
| ----------------------------------------------- | -------------------------------------------- | ------------------------ | -------------------------- |
| default, fed and typed                          | `gpu` 325 of 325; fails `ramfb` on 3 + 6     | `typed=yes scrolled=yes` | 25.2 s (25.3 s on a rerun) |
| reboot of its image                             | `reboot` 7 of 7                              | —                        | 8.6 s                      |
| `MINIXRS_FB=ramfb`, fed and typed               | `ramfb` 326 of 326; fails `gpu` on 7 + 2     | `typed=yes scrolled=yes` | 25.0 s                     |
| `--features boot-stubs`, short                  | `stubs` 157 of 157                           | —                        | 9.0 s                      |
| `--features boot-stubs`, fed and typed, 720 s   | `gpu` but for `[idle] wake ok`; `stubs` 157  | `typed=yes scrolled=yes` | 493.8 s                    |
| worker fallback (no C toolchain), fed and typed | `gpu` 293 of 325: 32 missing, none forbidden | `typed=yes scrolled=yes` | 24.4 s                     |
| SDK flavour (`musl=ff8769aa`), fed and typed    | `gpu` 304 of 325: 17 missing, 4 forbidden    | `typed=yes scrolled=yes` | 22.3 s                     |

The stubs-on full boot is the one
[Prologue ordering](../conventions/servers-and-drivers.md#prologue-ordering) owes — PM now
`SENDREC`s VFS at every fork and exec as well as every exit — and it printed no `vfs.exit FAIL`, the
line 6.6 debt 13's window would now produce. The two red rows are by design; what each is missing is
in [`ci.md`](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage). `/bin/fds` links at 39,976
bytes and installs at 29,640, the same to the byte before and after the fork bump.

**Mutations** — the full list, with the marker each moved, is in the spec's §3 and above each marker
in `tests/qemu-boot.expected`. Three were run last, on the bumped library: the fork copy without its
reference (`fd.inherit FAIL lseek rc=-9`; `fd.mode` no longer moves, which settles the spec's §7
item 23); every new descriptor given an open file of its own (`fd.inherit FAIL lseek got=0`, `fd.dup
FAIL shared-offset got=0`, `fds: inherit FAIL`; 25 host tests); and the kernel's hold removed with
PM unchanged, **which the spec predicted would move nothing and which fails the first exec of the
boot** — `[diag pm] exec.release FAIL e=20 rc=-1`, then `init: battery FAIL killed sig=9` — because
the release is granted only to a frozen target.

**Open debts.**

1. **The SDK flavour is red, on `spawn` and on `fds`.** Its sysroot is stamped `musl=ff8769aa`, the
   library before pre-Phase-7 chunk 8: neither that chunk's tooling hand-off nor this slice's has
   been executed, so both programs fail at their first `fork()` with `ENOSYS`. Owner: the tooling
   session.
2. **`aio_read`, `aio_write`, `aio_fsync` and `lio_listio` now reach `__clone`'s raw `svc`.** They
   probe their descriptor with `fcntl(fd, F_GETFD)` before starting a worker thread; while `fcntl`
   was `ENOSYS` they stopped there, and with `F_GETFD` served, on an open descriptor they go on to
   `pthread_create`, which fails closed with `EAGAIN`. Reported by the fork session and recorded in
   the fork's `MINIXRS.md`; nothing here calls them and no boot has shown it. It is one more caller
   of the raw trap `pthread_create` and `clone()` already reach, and `posix_spawn` is kept from only
   by `pipe2`. Owner: whichever slice deals with `__clone` — 7.6 at the latest, when pipes make
   `posix_spawn` reach it.
3. **The exec race the hold closes has never been observed**, with the hold or without it. Both
   mutations prove the mechanism — a process that is not released stays frozen, one that is not
   frozen cannot be released — and neither shows a new image running ahead of the sweep.
4. **`dup2` onto an open descriptor leaking the old file moves no boot marker**; four host tests
   hold it. **VFS's two PM-only gates have no host test**; `vfs.pm ok` alone holds them.
5. **PM does not check who sends `PM_EXEC`** (the plan's ruling 17): a process on a dedicated
   privilege slot that sent one would come out on the USER one. Nothing sends it.
6. **`[diag vfs] pm-exit freed=1` is a prefix of `freed=10` to `freed=16`** (ruling 8). No boot
   exits holding ten files.
7. **The boot-time reading has no merge-base twin and no runner reading.** The local figures above
   sit inside the 24.6–25.4 s of the last two readings; the merge base was not re-booted that day,
   and the runner's first reading is owed after the branch's first CI run.
8. ~~The fork's commit is on its branch `feature/7.1-descriptors`, not yet on the port branch.~~
   **Paid in the same PR:** the fork merged it (its PR #4), and `external/musl` now pins the merge
   `1d83e6ab` on the port branch. That merge adds only `MINIXRS.md` lines and tool configuration
   over `2fb2a93a`; the default boot was run again on it, 325 of 325 (2026-12-27).

### Slice 7.2: process identity and capacity

**Goal:** a process's identity outlives its slot (J2), and the servers track 64 processes where they
tracked 32 (J3) — the proofs the slice table names: an orphan is reaped by `init`; a reaped pid is
`ESRCH` across forks; more than twelve forked processes live at once.

**Design:**
[`2026-12-27-process-identity-design.md`](../superpowers/specs/2026-12-27-process-identity-design.md),
decisions `Y1…Y9`; what the built slice does differently from the approved text is its §7. **Plan:**
[`2026-12-27-process-identity.md`](../superpowers/plans/2026-12-27-process-identity.md), whose
ledger and rulings table record every measurement and decision made during the run. **Hand-offs:**
none — no request, payload, errno or C-visible number moved, and the generated C headers are
byte-identical. **Status: done** (checked in the Status list above).

**What it built.** PM's `mproc` names a parent by **pid**, so a process forked into a dead parent's
slot inherits nothing. A death settles the dead process's children (`orphan_in`): a live one becomes
`init`'s, a zombie is freed on the spot. Pids come from a forward counter in the same static as the
table — `PID_MAX` 30 000, wrapping to 2, skipping any pid a live or zombie entry holds — so a reaped
pid is not the next fork's. `init` reaps every child it has until PM answers that there is none,
prints `minix.rs init: reaped status=0x<hex>` for each that is not the battery, and only then parks
in `read(0)`. `NR_SERVED_PROCS` is 64: a fork pool of 44, slots 20 to 63, with its base unmoved,
behind VM's, SCHED's and VFS's existing guards (PM's table is the constant itself). In VM, `brk`
answers `ENOMEM` rather than grow the heap over a live `mmap` region, and `mmap` places a mapping at
the higher of its cursor and the heap's end — the second rule found by the task that built the
first. The battery gained five probes after the descriptor proofs — `orphan`, `orphan.zombie`,
`pid.fresh`, `vm.brk` and `proc.cap`, the last a chain of waiting processes that fills the pool and
requires the count to be exactly 44. Chunk 8's three debts — slot-keyed children, pid reuse, no
reparenting — and `set_brk` ignoring `mmap` regions are paid.

**Verification, 2026-12-27** (dev machine, QEMU 11.0.3, musl flavour unless said, `external/musl` at
`1d83e6ab`, the tree as committed at `3bbefe89`, the boots run one at a time, load average 1.8 to
4.5, each log read whole):

| Boot                                            | Checker                                      | Screen                   | To the last required line  |
| ----------------------------------------------- | -------------------------------------------- | ------------------------ | -------------------------- |
| default, fed and typed                          | `gpu` 337 of 337; fails `ramfb` on 3 + 6     | `typed=yes scrolled=yes` | 24.8 s (25.0 s on a rerun) |
| reboot of its image                             | `reboot` 7 of 7                              | —                        | 8.4 s                      |
| `MINIXRS_FB=ramfb`, fed and typed               | `ramfb` 338 of 338; fails `gpu` on 7 + 2     | `typed=yes scrolled=yes` | 24.9 s                     |
| `--features boot-stubs`, short                  | `stubs` 163 of 163                           | —                        | 8.8 s                      |
| `--features boot-stubs`, fed and typed, 720 s   | `gpu` but for `[idle] wake ok`; `stubs` 163  | `typed=yes scrolled=yes` | 519.0 s                    |
| worker fallback (no C toolchain), fed and typed | `gpu` 305 of 337: 32 missing, none forbidden | `typed=yes scrolled=yes` | 24.3 s                     |
| SDK flavour (`musl=ff8769aa`), fed and typed    | `gpu` 316 of 337: 17 missing, 4 forbidden    | `typed=yes scrolled=yes` | 22.3 s                     |

**Run again on 2026-12-28**, after the trail fix round changed the `orphan` probe (the battery now
waits for its grandchild; the spec's §7, item 24) — the tree as committed at `f1c6f106` with that
round's marker commentary, the same machine and flavour, one boot at a time, load average 1.8 to 5.7
(12 at the start of the 720 s boot, which followed the short stubs boot at once):

| Boot                                          | Checker                                     | Screen                   | To the last required line  |
| --------------------------------------------- | ------------------------------------------- | ------------------------ | -------------------------- |
| default, fed and typed                        | `gpu` 337 of 337; fails `ramfb` on 3 + 6    | `typed=yes scrolled=yes` | 26.3 s (24.7 s on a rerun) |
| reboot of its image                           | `reboot` 7 of 7                             | —                        | 8.3 s                      |
| `MINIXRS_FB=ramfb`, fed and typed             | `ramfb` 338 of 338; fails `gpu` on 7 + 2    | `typed=yes scrolled=yes` | 25.1 s                     |
| `--features boot-stubs`, short                | `stubs` 163 of 163                          | —                        | 8.8 s                      |
| `--features boot-stubs`, fed and typed, 720 s | `gpu` but for `[idle] wake ok`; `stubs` 163 | `typed=yes scrolled=yes` | 520.2 s                    |

`proc.cap top depth=41 attempt=1` on every default-machine boot of that table and `depth=42
attempt=1` on the stubs-on full boot: one count each. The worker-fallback and SDK rows were not run
again; the round changed no C and no line of either flavour's.

Every screen check passed at its first look. All four marker totals are now observed: 337, 338, 7
and 163. The two red rows are by design and are 7.1's, line for line — the same thirty-two and the
same seventeen and four ([`ci.md`](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage)); the
six lines this slice added print in both, all of them being Rust.

**The stubs-on full boot** is owed although no prologue moved: `init` rests in a different place on
that boot (debt 5). It printed `minix.rs init: reaped status=0xb` for stub D 22.2 s in and `reaped
status=0xa500` for the orphan 492.0 s in; all five probes passed beside the stubs, and `proc.cap`
counted once — `proc.cap top depth=42 attempt=1`, so `p` was 1 there (the `/dev/hvc0` child long
reaped by the time the rotation ends), where every other boot of the table printed `depth=41
attempt=1`. The five probes took 20.4 s of that boot (`fds ok` at 490.9 s, `proc.cap ok` at 511.3 s)
against 0.04 s of the default one, and the boot reached its last line 25 s later than 7.1's 493.8 s.
No forbidden line, no `rx overflow`, and six `SYS_FORK`, seven `SYS_EXIT` and six `SYS_PRIVCTL`
lines, as on a default boot: no recount, so no further sampled line. **The 2026-12-28 boot of it**,
with the battery waiting for the orphan: `reaped status=0xb` 22.2 s in, `fds ok` at 488.2 s, `orphan
ok ppid=1` at 491.2 s and `reaped status=0xa500` at 491.6 s, `orphan.zombie ok` — the battery past
its wait — at 493.8 s, `proc.cap top depth=42 attempt=1` and `proc.cap ok` at 512.5 s: 24.3 s for
the five probes, and `battery ok` at 520.2 s. The same sampled-line counts, no forbidden line, no
`rx overflow`. **What it did not show is the undrained console**: the dumper types nothing after the
battery ends, so nothing was left in TTY's ring for `init` not to read.

**At rest.** After `minix.rs init: battery ok` the default boot went from `[ipc 32500]` to `[ipc
33000]` in 26.8 s — **18.7 IPC/s** (18.5 on the rerun; 17.8 on the ramfb boot) — where the boots
before the probes existed went from `[ipc 30900]` to `[ipc 31500]` in about 34 s, 17.6 IPC/s: the
same rate, on a counter the probes moved up by some 1,500. The stubs-on full boot is never at rest,
by design: 80,100 IPC/s after its `battery ok`, the stubs' own. On 2026-12-28, with the orphan's
wait in: `[ipc 32800]` to `[ipc 33300]` in 26.6 s, **18.8 IPC/s** (17.9 on the rerun, 18.0 on the
ramfb boot) — the same rate, on a counter the wait moved up by some 200 — and 81,200 on the stubs-on
full boot.

**Mutations** — the full list, with what each moved, is in the spec's §3 and above each marker in
`tests/qemu-boot.expected` and `.forbidden`. Three did not move what the spec predicted: a PM that
skips `orphan` is **two** slots short (`proc.cap FAIL slots=42`), not one; a zombie handed to `init`
prints the forbidden `reaped status=0xa600` only on a typed boot, and `proc.cap FAIL slots=43` on
either; and VM's bound left at 32 is a refused fork (`proc.cap FAIL fork rc=-22 depth=9`, `FAIL link
status=0xf100`), not a slot count. `MAX_CLIENTS = 32` does not build.

One was run last, at the definition of done, and typed as well as fed — `init` is childless only
once the battery has exited: **`init` asking `PM_WAIT` again after `ECHILD`** (`Step::Park` no
longer ending the waiting). **No marker moved** — 337 of 337, both screen verdicts, `battery ok` at
25.0 s — and the rate after `battery ok` went from 18.7 IPC/s to **87,900** (3,077,200 IPC in 35.0
s). One host test fails under it, `no_child_left_ends_the_waiting`. The file was restored from its
snapshot, byte-identical, and the restored tree booted again: 337 of 337, 18.5 IPC/s.

**The trail fix round's mutations, 2026-12-28**, each fed and not typed on the default boot,
restored from a snapshot and the tree proved restored (the spec's §3 has the row):

| Mutation                                                 | What moved                                                                                                         |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| PM's `terminate` skips `orphan` (re-run)                 | as before: `orphan FAIL ppid=42`, both orphan lines missing, `proc.cap FAIL slots=42 proofs=2 depth=39 attempts=5` |
| the middle process writes its own pid                    | `orphan FAIL pid got=42`, nothing else                                                                             |
| the middle process writes a pid nobody has               | **nothing**                                                                                                        |
| the battery's `PM_KILL` poll removed                     | **nothing**                                                                                                        |
| the grandchild slowed by 300 `PM_GETPID`s, poll in place | nothing: `proc.cap top depth=41 attempt=1`                                                                         |
| the grandchild slowed, poll removed                      | no marker: `depth=40` on attempts 1 to 3, `reaped status=0xa500`, `depth=41 attempt=4`, `proc.cap ok`              |
| the grandchild keeps its inherited descriptor            | **nothing**                                                                                                        |
| the grandchild slowed and keeping the descriptor         | no marker; a fourth `[diag vfs] pm-exit freed=1` in the log, at its exit                                           |

No host test fails under any of them. The restored tree booted fed and typed: 337 of 337, `typed=yes
scrolled=yes`, `battery ok` at 24.7 s, `proc.cap top depth=41 attempt=1`.

**Open debts.**

1. **The process-group clause of pid allocation is owed by 7.8.** J2 forbids a new pid that names a
   live process group; `mproc` has no group id, so `pid_in_use_in` checks entries only, and its doc
   comment says what 7.8 adds. Nothing counts it — a group id that collides with a new pid is the
   cost of forgetting.
2. **`PM_EXIT` from a boot server or from `init` reaches `orphan_in`** (the plan's ruling 2). PM
   does not refuse the request, and `orphan_in` has no case for RS's or `init`'s pid: an exiting
   `init` would have its children reparented to a zombie. Nothing sends one. Owner: whichever slice
   lets RS restart a server.
3. **`orphan.zombie FAIL` has never been observed.** No mutation run makes a zombie answer signal 0
   or refuses that probe's forks.
4. **The forbidden `init: reaped status=0xa600` shows only on a typed boot** (ruling 17). `init` is
   already blocked in `PM_WAIT` when a mutated PM hands it the zombie, and reaps it at its next
   wait, after the battery exits. A fed, untyped log of that defect shows `proc.cap FAIL slots=43`
   and not the line; a typed one shows both.
5. **A `boot-stubs` boot's `init` rests in `PM_WAIT` and does not drain the console.** Stubs A to C
   are its children and never exit. What is typed after the battery ends backs up in TTY; a drain
   there needs a second process. **Not provoked by any boot**: the stubs-on full boot of the
   definition of done found `init` there and nothing typed after the battery, so the ring was empty.
6. **The short stubs boot does not require `init: reaped status=0xb`** (ruling 12), though it prints
   it: the line came 21.9 s into a boot CI gives 90 s on a runner last read at four times local.
   Held by one mutation run on that boot, the stubs-on full boot and the default boot's `reaped
   status=0xa500`. Restoring it costs a raised stubs timeout in `ci.yml`.
7. **The rotation no longer proves that fork slots are recycled** (ruling 13): fifteen forks fit a
   pool of 44. `proc.cap ok slots=44` is the boot's one proof of it; a rotation that outran the pool
   would be 45 forks and execs a boot.
8. **A heap that has passed the `mmap` cursor cannot grow again once anything is mapped**
   (ruling 14) — the price of `mmap` bumping from above the heap in place of refusing. No program
   here grows a heap 16 MiB; moving the arena is the user-VA map's own design.
9. **`terminate`'s zombie–orphan–wake order has no host test** (ruling 4). `terminate` is IPC; a
   test helper mirrors its three calls, and the function is held by reading and by `orphan ok`.
10. **Nothing but a host test and a hand-read rate holds `init` at rest.** The mutation the spec
    named — ask `PM_WAIT` again after `ECHILD` — was run at the definition of done: every marker and
    both screen verdicts pass, with PID 1 and PM turning 87,900 IPC/s for the rest of the boot. All
    four CI boots would pass it; `no_child_left_ends_the_waiting` would not.
11. **The SDK flavour stays red, as in 7.1** (that record's debt 1): its sysroot predates `fork`.
    This slice adds no C and no hand-off, so it changes nothing there; all five new probes are Rust.
12. **`fork`'s `EAGAIN` for an exhausted pid space is unreachable and held by reading** (ruling 6):
    64 entries cannot hold 29 999 pids. The scan is host-tested through a stubbed predicate.
13. **A `brk` that lowers the break unmaps nothing** — older than the slice, found by its review.
    `set_brk` moves the heap region's end and frees no frame, so the pages above a lowered break
    stay mapped. With this slice's rule that `mmap` bumps from the higher of its cursor and the
    heap's end, a heap that had passed the cursor and then shrank puts the next mapping on those
    pages, and `mmap` hands back memory that is not zero. musl never lowers the break and no program
    here does. Owner: the slice that next touches VM.
14. **`proc.cap`'s recount has not been seen on an unedited boot, and the window it is kept for has
    not been produced at all** (ruling 31). Since the trail fix round the `orphan` probe waits until
    PM holds no live process for its grandchild, so the recount covers one state only: the
    grandchild dead and not yet reaped, `init` having been between two waits when it died. No boot
    here has a stray child for `init` to be printing about at that moment. The retry path itself was
    observed only on edited builds — the grandchild made slow and the battery's wait removed (the
    plan's ledger, task 6b and the trail fix round).
15. **The exit codes of `worker`, `hello`, `fileio` and `bigprog` are held apart from the probes' by
    reading.** The battery's `const` assertion pins its own codes; a host test reads `fds.c`,
    `spawn.c` and the `argc` the boot gives `args`, every `#define` of them by name. `args` exits
    with its `argc`, so with 165 arguments it would exit `0xa5`, the orphan's code; nothing execs it
    so.
16. **A `PM_WAIT` that fails after the verdict parks `init` with no trace** (ruling 11). Once the
    battery has been judged, any answer that is not a pid — a failed trap or an errno other than
    `ECHILD` as much as `ECHILD` itself — ends the waiting in silence. A PM that started refusing
    `init`'s waits there would leave later orphans unreaped and print nothing.
17. **The poll bounds of `orphan` and `orphan.zombie` are scheduler-dependent** (rulings 22 and 34):
    10,000 tries — and the battery's 40,000 for the orphan to be gone — is a count of requests, not
    a time, and a host slow enough prints a `FAIL` at the bound with nothing wrong in PM. On the
    stubs-on full boot — beside stubs that never block — the five probes took 20.4 s and passed
    (24.3 s with the battery's wait in).
18. **The `mmap`-above-the-heap rule has host tests and no boot marker.** `vm.brk ok` proves the
    refusal only; a VM whose `mmap` bumps from the cursor alone fails tests in `region.rs` and moves
    no line of any boot (the spec's §3 row).
19. **Nothing on a boot holds the `orphan` probe's hand-over or its wait.** A middle process that
    writes a pid nobody has, and a battery that does not ask at all, each pass every marker on a
    local boot; the wait shows only with the grandchild slowed, as one count where there were four.
    The grandchild's close of its inherited descriptor is the same: without it a slow grandchild's
    exit prints a fourth `[diag vfs] pm-exit freed=1`, which no list counts. `orphan FAIL gone` has
    never been observed.
20. **No test pins the image and stack figures the docs quote for the ceiling of 64** (ruling 33):
    VM's seven-page table and the 4 MiB of eager stacks. The trail fix round dropped the three tests
    that re-checked them; the pool's size is pinned once, by the battery's `FORK_POOL == 44`.

## Debt assignment

| Debt                                                                  | Owner                                                                                                 |
| --------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| 6.5 debt 5 — no line discipline                                       | 7.3                                                                                                   |
| 6.8 debt 2 — nothing reads the console after the proof                | 7.5                                                                                                   |
| 6.8 debt 3 — US layout, main block only, no auto-repeat               | **Deferred**: a line-oriented shell needs none; owner, the first slice that wants arrow keys          |
| 6.8 debt 5 — `vinput` silent when its ring drops a record             | 7.3                                                                                                   |
| 6.8 debt 23 — a dropped keyboard byte suppresses `rx overflow`        | 7.3                                                                                                   |
| 6.8 debt 1, serial echo only                                          | 7.3 (the rest of the debt stays Phase 8's)                                                            |
| 6.4 debt 4 — the reboot is checked against 7 lines                    | 7.7                                                                                                   |
| 6.5 debt 12 — `do_pm_exit`'s free of a parked read                    | 7.8                                                                                                   |
| 6.5 debt 6 / 6.6 debt 8 — one waiter, last asker wins                 | 7.8                                                                                                   |
| 6.6 debt 13 — PM discards its `VFS_PM_EXIT` result                    | 7.1                                                                                                   |
| 6.5 debt 11 / 6.6 debt 4 — TTY's consume-after-copy order is unproved | 7.3, which rewrites `do_read` and is the owner the debt names                                         |
| 6.3 debt 3 — `fs.trunc ok n=0` cannot see a dropped truncate          | 7.7                                                                                                   |
| 6.10 — DS's margin is three keys                                      | 7.6                                                                                                   |
| Phase 5's two write-back orderings                                    | 7.7, with the injector                                                                                |
| M16 — `fork` duplicates descriptors                                   | 7.1                                                                                                   |
| `SEEK_END` is `EINVAL`                                                | 7.4                                                                                                   |
| `set_brk` ignores `mmap` regions                                      | 7.2                                                                                                   |
| `munmap` sweeps every page; M17's per-process memory cap              | **Deferred** to Phase 8's trust model: self-inflicted until users are mutually distrusting in earnest |
| M15, M7, M4, M19 (pre-fault, forged fault, `mprotect`, lazy FP)       | **Deferred**, as [`phase-6-prep.md`](phase-6-prep.md) left them                                       |
| Chunk 8 — slot-keyed children, pid reuse, no reparenting              | 7.2                                                                                                   |
| Chunk 8 — `__clone`'s raw trap behind `posix_spawn` / `system`        | 7.6                                                                                                   |
| Chunk 7 — `mkfs-mfs` hard links; the rootfs one level deep            | 7.4 the links; the depth, the first slice that needs it                                               |
| Chunks 6 and 7 — the battery is a boot module `/etc/rc` cannot name   | 7.12                                                                                                  |
| Chunk 6 — helpers copied between `init` and the battery               | 7.4, the runtime crate                                                                                |
| Chunk 7 — the streaming exec loader                                   | **Deferred**, trigger unchanged: a stripped program near `VFS_EXEC_MAX`                               |
| The SDK-flavour CI job; the SDK's documented image base               | The tooling repository, as [`phase-7-prep.md`](phase-7-prep.md) records                               |

Debts the list files under Phase 8, driver restart, the network band, hostile devices, the runner,
the marker files, the firmware framebuffer and proofs held by reading keep the owners it gives them;
Phase 7 takes none but the rows above.

## Capacity

| Limit                                    | Today                                                                   | Phase 7                                                                                                                                      |
| ---------------------------------------- | ----------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| `NR_SERVED_PROCS`                        | 32 (12 fork slots) when the phase began; **64** (44) since 7.2's branch | **64** (44), raised in 7.2; the pool's base, slot 20, did not move                                                                           |
| VFS `NR_FDS`                             | 8 when the phase began; **16** since 7.1's branch                       | **16**, raised in 7.1, with a system-wide filp table of **128** (`NR_FILPS`, new in 7.1 — there was none before), both VFS-local and not ABI |
| `FS_PATH_MAX` / `PM_EXEC_PATH_MAX`       | 64                                                                      | Unchanged: the inline field's width. A by-address path is **256** from 7.4, 60 a component                                                   |
| `INITIAL_STACK_MAX` / `PM_EXEC_ARGS_MAX` | 4096 B                                                                  | Unchanged; the shell reports `E2BIG`. First felt by a long argument list in 7.13's script, if at all                                         |
| VM `MAX_REGIONS`                         | 16                                                                      | Unchanged; no slice is expected to feel it — a program with more than 14 live `mmap`s                                                        |
| `fork`                                   | Eager copy                                                              | Unchanged; CoW stays deferred unless 7.6's pipelines are measured too slow                                                                   |
| `VFS_EXEC_MAX`                           | 512 KiB                                                                 | Unchanged; re-read against the Rust multi-call binary in 7.13                                                                                |
| `ROOTFS_IMAGE_BLOCKS` / `ROOTFS_NINODES` | 512 / 256                                                               | Re-read by 7.4 and 7.5, which add the two large programs, and by 7.13                                                                        |
| `TTY_INPUT_MAX`                          | 256                                                                     | Becomes the canonical line's limit in 7.3                                                                                                    |
| DS `CAP`                                 | 16, 13 in use                                                           | PFS is the 14th; 7.6 grows it or rules                                                                                                       |
| MFS directory                            | 7 blocks                                                                | Lifted in 7.7                                                                                                                                |
| virtqueue depth                          | 8                                                                       | Unchanged; one request in flight a driver. First felt by a `cp` of a large file, which is slower and not wrong                               |
| qemu-smoke                               | 4 boots, 60 min                                                         | Re-measured by every slice that lengthens the boot; a login adds typed input to each                                                         |

## Rulings to check

The user ruled on eight questions in the session (2026-12-25): pipes in PFS (J4); handlers and job
control (J8); uids and permission checks (J10); Rust for the shell and the tools (J11 — first ruled
C on musl, changed by the user the same day); the working directory in VFS (J5); the PL031 (J9); 64
process slots (J3); a shell written here (J11). Everything below was decided on the user's behalf in
writing this file.

| Ruling                                                                                                                                                                                                      | If wrong                                                                                                           |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Thirteen slices in this order, where the prep recommended ten                                                                                                                                               | Reordering costs nothing before a slice's spec is written                                                          |
| Signals are two slices (7.8, 7.9) and identity one (7.11)                                                                                                                                                   | A slice too large is split by its own spec, as 5.10 and 6.1 allowed                                                |
| `NR_FDS` 16                                                                                                                                                                                                 | A VFS-local constant; one line and its tests                                                                       |
| A by-address `PATH_MAX` of 256, 60 a component; the inline 64 untouched                                                                                                                                     | C-reachable once in `limits.h`; raising the by-address limit later is additive, widening the inline field never is |
| `/dev` stays VFS's string table (J6)                                                                                                                                                                        | `mknod` and device inodes become a slice; `ls /dev` is synthetic until then                                        |
| `init` stays its own small program and runs `/bin/sh /etc/rc` (J12)                                                                                                                                         | `/etc/rc` cannot run before 7.5                                                                                    |
| musl keeps pace: a slice that adds a request a POSIX call maps to hands off its musl case and adds a C proof (J13); 7.2, 7.5, 7.9 and 7.12 are expected to add none                                         | Dropping it saves a hand-off a slice; the libc port then stops at chunk 8's surface                                |
| One shared runtime crate for Rust programs, landing in 7.4, `init` and the battery moved onto it                                                                                                            | Each program goes on carrying its own wrappers, as the two do today                                                |
| The battery moves to `/bin/battery` in 7.12, not before                                                                                                                                                     | Until then it is a boot module and no script can start it                                                          |
| Applets are image-time hard links made by `mkfs-mfs` (7.4); the `link` request is 7.7's for its own sake                                                                                                    | Without the first each applet is a copy; without the second there is no `ln`                                       |
| `PM_EXEC`'s path gains a by-address form in 7.4 (J5)                                                                                                                                                        | `execve` stays at 64 bytes and absolute paths                                                                      |
| Time and sleep go through PM, not a clock server; the RTC is read once at boot (J9)                                                                                                                         | A clock server is a boot slot and a DS key; a drifting clock needs a second read                                   |
| VFS, not PFS, owns a pipe's blocking and `EPIPE` (J4)                                                                                                                                                       | PFS grows a suspend table of its own                                                                               |
| TTY and VFS reach PM for a signal without blocking on it (J4, J7)                                                                                                                                           | The shape is 7.8's to design either way                                                                            |
| Pids come from a forward counter that skips what is in use (J2)                                                                                                                                             | PM-local; any scheme that does not reuse at once will do                                                           |
| The shell's language subset: variables, `if` / `while` / `for`, no functions or globbing promised (J11)                                                                                                     | The milestone script is written to what the shell has                                                              |
| `&` waits for process groups (7.8); 7.5 and 7.6 refuse it                                                                                                                                                   | A plain "do not wait" could ship in 7.5, with two readers on the console                                           |
| `init` starts `/bin/sh` itself from 7.5 to 7.11; the getty is a separate program from 7.12                                                                                                                  | The interim line in `init` is thrown away once                                                                     |
| The SDK flavour's matrix row is red by design after nearly every slice, and `0.3.0` is cut only at the close (J13)                                                                                          | A tooling rebuild per slice, or a release per ABI change                                                           |
| 6.5 debt 12 and 6.5 debt 6 / 6.6 debt 8 go to 7.8, 6.3 debt 3 to 7.7                                                                                                                                        | Each is a probe; it can ride any slice that touches its file                                                       |
| No FIFOs by name, no `mount` from the shell                                                                                                                                                                 | Each is additive                                                                                                   |
| `__clone`'s raw trap is fixed in 7.6, when `pipe2` first exposes it, not in 7.2                                                                                                                             | Until 7.6 it is unreachable; fixing it early is a fork hand-off with no proof                                      |
| `MAX_REGIONS`, `VFS_EXEC_MAX`, the virtqueue depth and the eager-copy `fork` stay; CoW only if 7.6 measures a pipeline too slow (J3)                                                                        | Each is one constant or a deferred project; none blocks a slice                                                    |
| A zombie orphan is reaped by PM at once, not handed to `init` to `wait` for (J2)                                                                                                                            | `init` sees fewer exits; the other shape is a line in PM                                                           |
| Raw mode stays reachable through `termios`, and the battery's byte-exact proofs set it (J7)                                                                                                                 | Those proofs are rewritten for canonical input                                                                     |
| Rust programs catch signals through the runtime (J8); `trap` is not promised                                                                                                                                | Handlers stay C-only and the shell survives `^C` by ignoring it                                                    |
| The Rust allocator grows through VM (J11)                                                                                                                                                                   | A fixed arena, with its size a capacity row                                                                        |
| **Not locked**, the slice's spec decides: where the permission check sits (7.11); which process reads the PL031 (7.10); how a long path reaches the file server (7.4); how TTY and VFS raise a signal (7.8) | Nothing yet                                                                                                        |
| `login` checks a password; the hash is 7.11's spec                                                                                                                                                          | A name-only `login` is a smaller slice                                                                             |
| No set-uid bit, supplementary groups or `su`                                                                                                                                                                | `su` and `passwd` cannot exist; each is additive later                                                             |
| `munmap`'s sweep and the memory cap deferred to Phase 8 though users become distrusting                                                                                                                     | One logged-in user can stall or starve the rest from 7.11 on                                                       |
| Serial input is echoed by TTY from 7.3, ahead of K17's framebuffer-primary slice                                                                                                                            | The echo moves back behind a `termios` flag only the framebuffer console sets                                      |
| Keyboard layout and auto-repeat deferred                                                                                                                                                                    | A held key types once                                                                                              |
| Reparenting and pids go ahead of the shell (7.2), not with signals                                                                                                                                          | None found: it is PM-only work with host tests                                                                     |
| `set_brk`'s fix rides 7.2                                                                                                                                                                                   | It can move to any slice that touches VM                                                                           |
| Decision labels are `J1…J14`                                                                                                                                                                                | A relabel of one file                                                                                              |

## Non-goals for Phase 7

- No network stack and no network band; `virtio-net` stays where 6.9 left it (H10).
- No driver restart, no RS that starts a server, no hostile-device hardening, no IOMMU story.
- No dynamic linking, no Rust `std` port, no threads — `pthread_create` goes on failing.
- No escape-sequence terminal, colour, or cursor addressing; the shell edits a line with erase and
  kill and nothing more.
- No second filesystem type on disk, no `mount` from the shell, no FIFOs by name.
- No CoW `fork`, unless 7.6 measures a pipeline as too slow to prove.
- No x86_64 (Phase 8).

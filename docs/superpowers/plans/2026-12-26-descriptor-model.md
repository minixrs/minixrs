# Slice 7.1: the descriptor model — plan

**Spec:**
[`../specs/2026-12-26-descriptor-model-design.md`](../specs/2026-12-26-descriptor-model-design.md)
(approved 2026-12-26).\
**Hand-offs:** [the musl fork](./2026-12-26-descriptor-model-musl.md),
[tooling](./2026-12-26-descriptor-model-tooling.md).\
**Branch:** `feature/phase-7-1-descriptor-model`.

## Global constraints

- Every commit signed and `--signoff`ed, with an explicit pathspec; nothing is pushed without
  approval.
- **The fork and the tooling repo are not edited from this session.** Task 8 is a hold on the fork
  session's commit.
- D8: no existing value moves. New names only; the fork bump and the OS change land in one PR.
- Every existing marker in the ten files under `tests/` passes unchanged until task 6 adds new ones;
  the one deliberate exception is `pm-exit reset closed=` → `pm-exit freed=` (spec X2).
- The kernel has no host tests; VFS logic lives in `filp.rs` / `fd.rs`'s pure `*_in` helpers,
  host-tested, with the IPC in `main.rs`.
- One QEMU at a time; nobody edits a `.rs` file during a boot; sweeps exclude `target/` and
  `external/`.
- Never run a `userland/` C program on the host, and never print the shell environment.
- The spec wins over this plan; a contradiction is corrected here and recorded in the ledger.

## Review focus

| Attack                                                                                     | Pinned by                                                        |
| ------------------------------------------------------------------------------------------ | ---------------------------------------------------------------- |
| A reference count off by one in fork copy, `dup`, `dup2`-over-open, close, exit, exec      | `filp.rs` / `fd.rs` host tests asserting the count each time     |
| A filp freed while a row still names it (then reused: one process reads another's file)    | host test: every row reference resolves after each operation     |
| `dup2` onto the source; a target of `-1`, `NR_FDS`, `i32::MIN`; a floor outside the row    | host tests, one per refusal; `fd.deny`                           |
| The errno precedences of X5 and X6                                                         | host tests with two faults at once                               |
| The fork copy into a row that is not empty (boot default, a stale occupant)                | host test; the old references are dropped, counted               |
| `VFS_PM_FORK` with parent == child, or an endpoint outside the table                       | host test; nothing changes on a refusal                          |
| The exec sweep closing a non-cloexec descriptor, or missing one set by `F_SETFD`           | host tests; `fd.cloexec`                                         |
| A position written back to a filp index that was freed and reallocated during the transfer | reading: the caller is blocked and VFS is one thread             |
| A parked console read whose descriptor was inherited, then the child exits                 | reading: two adjacent calls, no SENDREC between; the park probes |
| The exec'd process left frozen: a failed `VFS_PM_EXEC` / `VM_EXEC` must still release      | reading; the release-removed mutation shows what a miss does     |
| `SET_USER` on a process that is not frozen, or not USER-privileged                         | `do_privctl`'s own gate, unchanged; reading of who can exec      |
| The stubs boot: stubs exit while VFS is in its prologue (6.6 debt 13's window)             | `check-boot-log.sh stubs`; no `vfs.exit FAIL`                    |
| A count-the-fields tripwire in `callnr.rs` or `callnr_h.rs` not grown                      | task 1                                                           |
| "fork does not duplicate", "nothing ever closes 0/1/2", "`NR_FDS` is 8", still in prose    | task 9's sweep                                                   |

## Tasks

Each ends in its own commit and is reviewed against the spec before the next starts.

1. **The ABI names.** `kernel-shared/src/callnr.rs`: `VFS_DUP`, `VFS_FCNTL`, `VFS_PM_FORK`,
   `VFS_PM_EXEC` (`VFS_RQ_BASE + 7..10`), `NR_VFS_MSGS` 11, the offsets of spec X5–X8 with
   ordered/disjoint/aligned const-asserts, doc comments carrying each contract. `fcntl.rs`:
   `O_CLOEXEC` into `O_KNOWN`, `F_DUPFD`, `F_GETFD`, `F_SETFD`, `F_GETFL`, `F_DUPFD_CLOEXEC`,
   `FD_CLOEXEC`, each pinned by literal. `tools/gen-c-headers`: four band rows; `VFS_DUP_*` and
   `VFS_FCNTL_*` offsets emitted; the PM-only offsets not emitted, as `VFS_PM_EXIT_PROC_OFF` is not
   (read 2026-12-26: `callnr_h.rs` does not name it), held by a "not emitted" test. `CHANGELOG.md`
   Unreleased. VFS answers the four `ENOSYS` until tasks 3–4, and `O_CLOEXEC` must stay refused
   until task 3: `open::validate_flags` masks it out of what it accepts in this commit. *Proof:*
   `cargo test -p minixrs-kernel-shared -p minixrs-gen-c-headers`; `cargo gen-c-headers` output
   read. **Unblocks the fork hand-off.**
2. **The hand-off plans.** The two files named above, on chunk 8's model. *Proof:* dprint, links.
3. **Filps and rows.** `servers/vfs/src/filp.rs` (new) and `fd.rs` rewritten over it: allocation
   from 0, `NR_FDS` 16, `NR_FILPS` 128, the access mode, close-on-exec per descriptor, and the pure
   helpers every later task calls — `dup_in`, `dup_from_in` (`F_DUPFD`), `set/get_cloexec_in`,
   `fork_in`, `exec_in`, `exit_in`. `main.rs` rewired for the seven existing requests: `open`
   (flags, `ENFILE`), `read`/`write` (mode check, position through the filp), `close`, `lseek`,
   `VFS_PM_EXIT` (empties; `pm-exit freed=`). *Proof:* host tests written first; a default boot with
   every existing marker.
4. **The four requests.** `do_dup`, `do_fcntl`, `do_pm_fork`, `do_pm_exec` in `main.rs` and their
   dispatch arms; payload parsing beside `rw.rs`. *Proof:* host tests for the parsers; a default
   boot, existing markers (nothing sends them yet).
5. **PM and the kernel's hold — one commit**, since either half alone hangs or races. `do_exec.rs`:
   a successful exec sets `RTS_NO_PRIV` and leaves the target off the run queue. `servers/pm`:
   `handle_fork` sends `VFS_PM_FORK` between `SCHEDULING_START` and the release; after a successful
   `SYS_EXEC`, `VFS_PM_EXEC`, `VM_EXEC`, then `PRIVCTL_SET_USER`, a refused release ending in
   `terminate`; `terminate` reads `VFS_PM_EXIT`'s answer. Task 3's bridge goes in this commit: the
   `fd::restore_default` call in `do_pm_exit`, the helper, its tests and its module-note paragraph.
   The three `FAIL` lines into the forbidden files. *Proof:* default boot, stubs boot and the
   stubs-on full boot with existing markers; the release-removed mutation observed to hang the first
   exec, then reverted.
6. **The battery's probes.** `fd.inherit`, `fd.dup`, `fd.mode`, `fd.deny`, `vfs.pm`, after the
   rotation beside `spawn`; their lines into the marker files with commentary. `fd.cloexec` waits
   for task 7's program. *Proof:* the new markers on a default boot; spec §3's VFS mutations.
7. **`/bin/fds`.** `userland/fds/fds.c`, the `C_PROGRAMS` row, a `rootfs` path constant; the battery
   runs it once and execs its `check` mode for `fd.cloexec`. Against the unbumped fork it fails at
   its first `dup`, as a line and a status. *Proof:* that failure observed; `fd.cloexec ok` (raw IPC
   opens, C only checks `F_GETFD` — which is `ENOSYS` until task 8, so this too is observed failing
   first).
8. **Hold: the fork commit.** Fetch the fork session's SHA into `external/musl`, bump,
   `tools/build-musl.sh --force`. *Proof:* a default boot with `fds ok` and `fd.cloexec ok`.
9. **Documentation, trackers, the sweep, the definition of done.** Spec §4's list; the stale-claim
   sweep and the `book/` read; the four boots, both screen checks, the flavour matrix with row 1
   recorded red; the remaining mutations; the stale `pm-exit reset closed=` comments in
   `userland/battery/src/main.rs` and `userland/fileio/fileio.c`, which spec §4 does not list; boxes
   checked in `plan.md` and the phase file.

## Ledger

| Task | Commit     | Notes                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| ---- | ---------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1    | `5d3e5f33` | Host tests, `gen-c-headers`, clippy and doc gates pass; no boot. The battery's VFS `ENOSYS` probe is band-relative (`VFS_RQ_BASE + NR_VFS_MSGS`) and needed no edit. Doc comments describe the slice's end state (ruling 1).                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| 2    | this one   | The two hand-off plans.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| 3    | `22be5dcd` | 160 VFS host tests; six host mutations each failed tests; default boot PASS, 291 markers, `typed=yes scrolled=yes`; `pm-exit freed=1` seen three times. **The plan was the defect:** exit-empties (X2) without PM's fork notification (task 5) leaves a recycled fork slot with no console — the literal version failed the boot (`rotation FAIL round=2`). Bridged by `fd::restore_default`, which task 5 deletes (ruling 5). The parked-read-then-exit order has no host test: it is two adjacent calls in `main.rs`.                                                                                                                                                                |
| 4    | `3e2e408a` | 177 VFS host tests; gates pass; no boot (ruling 10). `desc.rs` parses; `fcntl_in` and `pm_fork_in` live in `fd.rs` so both precedence properties and "a refused fork changes nothing, the parked read included" are host-tested. The `EPERM` guards and the dispatch arms are pinned by reading until task 6's markers.                                                                                                                                                                                                                                                                                                                                                                |
| —    | `ac9cac6c` | Review fix (ruling 11): `do_open` asks `fd::room` before `FS_CREATE`; `room_in` and `open_in` share one `vacancy_in`. 179 VFS host tests.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| 5    | `0261cbed` | Gates pass (VFS 176 after the bridge's three tests went, PM 62). Default boot PASS, 294 markers, `typed=yes scrolled=yes`; stubs boot PASS, 141; stubs-on full boot: `stubs` PASS, `gpu` missing only `[idle] wake ok` as expected, no `vfs.exit FAIL`. **Mutation, release removed:** the log stops after the first `SYS_EXEC` (`target=20 name=battery`), no `SYS_PRIVCTL` line, no battery line, 72 markers missing. Reverted with `git checkout` on a committed tree — the coordinator's brief said so, against `testing-and-markers.md`'s snapshot rule; harmless there, not repeated. Every `PM_EXEC` sender is on the USER priv (`init`'s child, the battery, musl's `execve`). |

## Rulings

Decisions made during the build, each with its cost if wrong. The spec's own are in its §5.

| #  | Ruling                                                                                                                                                                                                                                                                                                                                                                                     | If wrong                                                        |
| -- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------- |
| 1  | Task 1's `callnr.rs` doc comments state the finished contracts, though VFS answers the four `ENOSYS` until tasks 3–4: the fork hand-off reads them.                                                                                                                                                                                                                                        | A few doc lines                                                 |
| 2  | `O_KNOWN`'s value changes with `O_CLOEXEC`; D8's "no value moves" is read as not covering a derived mask no C header emits.                                                                                                                                                                                                                                                                | Nothing to undo; a wording ruling                               |
| 3  | `VFS_PM_EXEC` naming an endpoint with no row is `EINVAL`, as `VFS_PM_FORK` is; `F_SETFD` answers `OK`, `F_GETFD` answers `FD_CLOEXEC` or 0.                                                                                                                                                                                                                                                | A doc comment and a `match` arm                                 |
| 4  | The DS and SEF range tests, left at four VFS requests since 5.8, now loop over all eleven.                                                                                                                                                                                                                                                                                                 | A test-only revert                                              |
| 5  | Between tasks 3 and 5 `VFS_PM_EXIT` empties the row and then re-seeds 0, 1 and 2 on the console (`fd::restore_default`), so a recycled slot looks as it did before the slice. Task 5 removes the call, the helper and its three tests.                                                                                                                                                     | A red boot for two tasks instead                                |
| 6  | A full row is `EMFILE` before a full filp table is `ENFILE`; the descriptor is found before a filp is taken.                                                                                                                                                                                                                                                                               | Two lines and a test                                            |
| 7  | The access mode is judged before the length too, so a zero-length read through `O_WRONLY` is `EBADF`, not 0.                                                                                                                                                                                                                                                                               | Fold the check back into the handlers                           |
| 8  | `pm-exit freed=1` is a prefix of `freed=10`…`16` as a marker; left, since no boot leaks ten files.                                                                                                                                                                                                                                                                                         | A trailing token on the line                                    |
| 9  | One static, not two: `fd.rs` holds a single `Table { filps, rows }` and `filp.rs` has no static and no `unsafe`, where spec X1 said `filp.rs` would have its own. One borrow then covers a row and the count it changes.                                                                                                                                                                   | A second static and a two-borrow rule                           |
| 10 | Task 4 ran no boot: nothing sends its four requests until task 5, whose boots run the same code.                                                                                                                                                                                                                                                                                           | A boot owed before task 5's, if a regression has to be bisected |
| 11 | Task 3's review (no functional defect) found `open(O_CREAT)` refused `EMFILE` / `ENFILE` leaves the file created — `EMFILE` predates the slice, `ENFILE` is new. Fixed in `ac9cac6c` by a **check**, not a reservation: `fd::room` is asked before the create. A reservation needs an inode that does not exist yet; the check holds because VFS serves nobody else while it waits on MFS. | The gap is written down instead                                 |
| 12 | `VFS_PM_FORK` and `VFS_PM_EXEC` use each endpoint's proc number and ignore its generation, as `VFS_PM_EXIT` does; VFS keeps no process table to check one against.                                                                                                                                                                                                                         | VFS learns generations                                          |
| 13 | `fd.rs` imports the park table so `pm_fork_in` can free the child's parked read under test; a fork into a stale row and an exec sweep print no diag line.                                                                                                                                                                                                                                  | The call moves to `main.rs` untested; one `diag_fmt`            |
| 14 | `F_GETFD` and `F_GETFL` ignore their argument, as Linux does.                                                                                                                                                                                                                                                                                                                              | One check per arm                                               |
| 15 | With `O_CREAT` on a missing file, a full row or filp table answers `EMFILE` / `ENFILE` ahead of whatever `FS_CREATE` would have said (`ENOSPC`).                                                                                                                                                                                                                                           | One call moved                                                  |
| 16 | The release-failure line is `[diag pm] exec.release FAIL`; `SYS_PRIVCTL`'s trace head is now shared by fork and exec releases (no marker names one).                                                                                                                                                                                                                                       | A rename; a second counter                                      |
| 17 | **PM does not check who sends `PM_EXEC`.** A process on a dedicated priv slot that sent one would now come out on the USER priv, where exec used to preserve it. No server, driver or stub sends it.                                                                                                                                                                                       | PM refuses `PM_EXEC` from a non-USER caller: one check          |
| 18 | A fork whose release fails **after** `VFS_PM_FORK` succeeded must tell VFS the child is gone, or its row holds the parent's files open until the slot is reused. Task 5 left that out; fixed in the next commit.                                                                                                                                                                           | —                                                               |

# Pre-Phase-7 chunk 8: processes from C — plan

**Spec:**
[`../specs/2026-12-23-processes-from-c-design.md`](../specs/2026-12-23-processes-from-c-design.md)
(approved 2026-12-23, R10 amended).\
**Hand-offs:** [the musl fork](./2026-12-23-processes-from-c-musl.md),
[tooling](./2026-12-23-processes-from-c-tooling.md).\
**Branch:** `chore/phase-7-prep-chunk-8`.

## Global constraints

- Every commit signed and `--signoff`ed; nothing is pushed without approval.
- **The fork and the tooling repo are not edited from this session** (spec R10). Task 6 is a hold on
  the fork session's commit.
- D8: no existing value moves. New names only; the fork bump and the OS change land in one PR.
- A zeroed `PM_EXEC` / `PM_WAIT` payload must behave exactly as today — every existing marker in the
  ten files under `tests/` passes unchanged until task 7 adds new ones.
- The kernel has no host tests: frame logic lives in `kernel-shared::execstack`, PM logic in
  `mproc`'s pure `*_in` helpers.
- One QEMU at a time; sweeps exclude `target/` and `external/`.
- The spec wins over this plan; a contradiction is corrected here and recorded in the ledger.

## Review focus

| Attack                                                                                       | Pinned by                                                        |
| -------------------------------------------------------------------------------------------- | ---------------------------------------------------------------- |
| A block whose NUL count or last byte lies about `argc + envc`                                | `execstack` host tests, one per refusal                          |
| `argc`/`envc` large enough to overflow the vector arithmetic (`i32::MAX`, sums past `usize`) | host test; all arithmetic checked                                |
| A block address/length that wraps or leaves the user range                                   | `copy_from_user_as`'s own probe; host test on the length bound   |
| The legacy frame differing by one byte from today's                                          | host test against the recorded old bytes; unchanged boot markers |
| A failed exec with a block leaving the caller damaged                                        | `spawn`'s denials continue running after `E2BIG`                 |
| A parent waiting for pid A woken by the death of child B                                     | `mproc` host test; mutation on the pid match                     |
| A kill of a child whose parent is not yet waiting, then `waitpid`                            | `spawn` (the kill precedes the wait); `mproc` host test          |
| A kill of a process blocked in `SENDREC` to PM (a waiting parent) or queued to send to PM    | `mproc` host test for the flag clean-up; boot                    |
| `terminate` with a rejected `SYS_EXIT`: the slot must stay live and be acknowledged          | code review; the existing `ENDKSIG` fallback kept                |
| A non-`SYSTEM` `NOTIFY` answered `ENOSYS` (ping-pong)                                        | the notify arm precedes the dispatch; stubs-on boot              |
| The stubs boot: stub D's `SIGSEGV` zombie now has status 11 and is `init`'s child            | `check-boot-log.sh stubs`                                        |
| A count-the-fields tripwire in `callnr.rs` or `callnr_h.rs` not grown                        | all six PM lists and both header tests edited in task 1          |
| A comment saying "a kill is silent", "no `PM_KILL`", "argc is 1", "256", still true nowhere  | task 9's sweep                                                   |

## Tasks

Each ends in its own commit and is reviewed against the spec before the next starts.

1. **The ABI names.** `kernel-shared/src/callnr.rs`: `PM_KILL`, `NR_PM_MSGS` 7, the `PM_*_OFF` names
   of spec P9, `PM_EXEC_ARGS_MAX`, and `SYS_EXEC`'s `EXEC_ARGS_ADDR_OFF` (48), `EXEC_ARGS_LEN_OFF`
   (56), `EXEC_ARGC_OFF` (64), `EXEC_ENVC_OFF` (68), with const-asserts and the six PM lists grown.
   `signal.rs`: the eight disposition numbers. `tools/gen-c-headers`: the band row and the offsets.
   `CHANGELOG.md` Unreleased. *Proof:* `cargo test -p minixrs-kernel-shared -p
   minixrs-gen-c-headers`; `cargo gen-c-headers` output read. **Unblocks the fork hand-off.**
2. **The frame.** `execstack::build_initial_stack` takes the block and counts; `INITIAL_STACK_MAX`
   4096; the refusals of P1 as distinct errors. `kernel/src/system/do_exec.rs` reads the block from
   the target's old address space and prints the real `argc`/`envc`. *Proof:* host tests written
   first; a disk boot with every existing marker.
3. **`mproc`.** The awaited pid, lookup by pid, the status encoding with a signal, the disposition
   table, the wake predicate. *Proof:* host tests first.
4. **PM.** `terminate`; `PM_WAIT` with pid and options; `PM_KILL`; the exec fields forwarded; notify
   before dispatch, `ENOSYS`, `EPERM` for a stranger's `PM_GRANT_TEST`. *Proof:* disk boot and stubs
   boot, existing markers.
5. **The standing customers and the `ENOSYS` probe.** The battery sends an unassigned PM number and
   prints `pm.enosys ok`; `init` and the battery print a `FAIL` line for a signalled child; their
   "silence" comments rewritten. *Proof:* the new marker; a hand-run faulting child, observed.
6. **Hold: the fork commit.** Wait for the fork session's SHA; fetch it into `external/musl`, bump
   the submodule, `tools/build-musl.sh --force`. *Proof:* the build's errno check; a disk boot.
7. **`spawn`, and `args` grown.** `userland/spawn/`, the `C_PROGRAMS` row, the rootfs path, the
   battery step after the rotation, `worker`'s `ARGV0_NAMES`; the markers and their commentary in
   the marker files. *Proof:* the markers of spec §3.
8. **Verification.** The mutations of spec §3; the four boots, both screen checks,
   `diff-backends.sh`; the three-row flavour matrix (row 1 recorded as it is); the stubs-on full
   boot; every run-locally gate of `ci.md`.
9. **Documentation, trackers, the whole-branch sweep.** Spec §4; the two phase-file corrections; the
   boxes; then the fresh review of the diff.

## Ledger

| Date       | Task | Entry                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| ---------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-12-23 | —    | Spec approved in chat with R10 amended: the fork is edited by a separate session from the hand-off plan. Read as approval of R1–R9 and R11.                                                                                                                                                                                                                                                                                                                                                                                                             |
| 2026-12-23 | 1    | Done, `bd0ee983`. 297 + 60 host tests. `SYS_EXEC`'s new offsets are not emitted to C (existing practice: only `EXEC_NAME_LEN` is). `signal.rs` gained nine numbers, not eight: `SIGABRT` too, for `abort`'s status; the fork hand-off pins it. `signal.rs`'s module doc claimed MINIX 3's numbering, false for the new ones (MINIX has `SIGCHLD` 20) — rewritten: the numbers are musl's. `PM_WAIT`'s reply pid is documented `> 0`, 0 being `WNOHANG`'s "nothing yet"; PM is pid 0 and is never anyone's waited child. The fork hand-off is unblocked. |

## Rulings

Carried from the spec's table (R1–R11); rulings made during the build are added here with their cost
if wrong.

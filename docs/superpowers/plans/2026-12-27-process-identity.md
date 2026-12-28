# Slice 7.2: process identity and capacity — plan

**Spec:**
[`../specs/2026-12-27-process-identity-design.md`](../specs/2026-12-27-process-identity-design.md)
(approved 2026-12-27).\
**Hand-offs:** none — no C-visible number moves.\
**Branch:** `feature/phase-7-2-process-identity`.

## Global constraints

- Every commit signed and `--signoff`ed, with an explicit pathspec; nothing is pushed without
  approval.
- **No ABI change.** `Message`, call numbers, endpoints and errnos do not move; `external/musl` and
  the tooling repository are not touched.
- Every existing marker in the ten files under `tests/` passes unchanged; new lines arrive in tasks
  3 and 6 only.
- PM's and VM's logic lives in pure helpers (`mproc.rs`'s `*_in`, `region.rs`'s `ClientRegions`),
  host-tested, with the IPC in `main.rs`. The kernel is not edited.
- Every new fork in the battery is **after the rotation**, so no trace head and no named slot moves.
- One QEMU at a time; nobody edits a `.rs` file during a boot; sweeps exclude `target/` and
  `external/`. A mutation is applied, observed and reverted as
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing) says.
- Never run a `userland/` C program on the host, and never print the shell environment.
- The spec wins over this plan; a contradiction is corrected here and recorded in the ledger.

## Review focus

| Attack                                                                                                  | Pinned by                                                             |
| ------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- |
| A comparison left on a slot where a pid is meant — or a pid used as an index                            | `mproc` host tests; the inverted chunk-8 characterisation test        |
| PM (pid 0, its own parent) or RS matching as somebody's child, or being "orphaned"                      | host tests over the seeded table, both `stubs` arms                   |
| `orphan_in` freeing a zombie whose slot the caller still reads, or run on a refused `SYS_EXIT`          | host test of the `terminate` sequence; reading of `main.rs`           |
| A parent blocked in `wait` for a pid that is reparented away, or `init` waiting when an orphan arrives  | host tests: no wake at the reparent, a wake at the orphan's own death |
| A process killed while blocked in `wait`, with children: its wait state and its children both settled   | host test                                                             |
| The pid counter at `PID_MAX`, at the wrap, with the candidate in use by a live entry and by a zombie    | host tests, one per case; the bounded loop's exhaustion answer        |
| `next_pid`'s start in both `stubs` arms; the first fork's pid unchanged (16 / 20)                       | host tests                                                            |
| `init` spinning: any path that re-issues `PM_WAIT` after `ECHILD`                                       | reading; the at-rest IPC rate on the default boot                     |
| `init` printing the verdict twice, or never when a stray child is reaped first                          | `init` host tests on the line builders; the stubs boot                |
| A table left at 32, or a literal 32 / 12 / 31 that the constant should have been                        | the `const _` guards; task 4's grep; `proc.cap ok slots=44`           |
| `set_brk`'s overlap arithmetic at the edges: break exactly at a mapping's start, one byte in, unaligned | `region` host tests, each verified by hand                            |
| `proc.cap` miscounting when a proof child exits mid-chain, or leaving a link unreaped on a failed step  | reading; the probe's `FAIL` paths each end in a reap                  |
| A probe status that collides with an existing child's                                                   | a `const` assert in the battery over the status set                   |
| "twelve", "32", "reuses a pid at once", "no reparenting", `parent_slot` still in prose                  | task 7's sweep                                                        |

## Tasks

Each ends in its own commit and is reviewed against the spec before the next starts.

1. **Parent by pid, and reparenting (Y1, Y2).** `servers/pm/src/mproc.rs`: `parent_slot` → `parent`;
   `is_child_of`, `getpid_in`, `wake_parent_in`, `set_child_in`, `seed_in` in pids; `orphan_in` and
   its wrapper; the chunk-8 characterisation test inverted. `main.rs`: `terminate` calls it between
   the zombie and the wake; `handle_fork` passes the parent's pid. *Proof:* host tests written
   first; `cargo test -p` PM; a default boot with every existing marker.
2. **The pid counter (Y3).** `mproc.rs`: `Table { procs, next_pid }`, `PID_MAX`, `pid_in_use_in`,
   `alloc_pid_in` rewritten, `fork` answering `EAGAIN` on exhaustion. `userland/spawn/spawn.c`: the
   ordering comment rewritten, the order kept. *Proof:* host tests first; a default boot, existing
   markers (no marker names a pid — confirmed by grep before the boot).
3. **`init` reaps until childless (Y4).** `userland/init/src/main.rs`: the loop, the `reaped
   status=` line and its builder; module docs. `tests/qemu-boot.stubs.expected`: `minix.rs init:
   reaped status=0xb`, if the short stubs boot reaches it — else it is recorded for the full one.
   *Proof:* `init` host tests; a default boot (existing markers; `init` at rest in `read(0)`); the
   short stubs boot.
4. **64 slots (Y5).** `kernel-shared/src/com.rs` and its `== 12` assert; `uspace.rs`'s comment;
   every host test in PM, VM, SCHED and VFS that spells a capacity; doc comments in the touched
   crates that say 32, twelve or 20–31. *Proof:* the workspace's host tests; a default boot,
   existing markers; boot time recorded against task 3's.
5. **`brk` stops at a mapping (Y6).** `servers/vm/src/region.rs`: the overlap check and its tests.
   *Proof:* host tests first, the edge arithmetic written out in each; a default boot, existing
   markers.
6. **The battery's probes (Y7, Y8).** `userland/battery/src/main.rs`: `orphan`, `orphan.zombie`,
   `pid.fresh`, `vm.brk`, `proc.cap`, in that order after `fd_proofs`; their lines into the marker
   files with commentary, `init`'s `reaped` line for the orphan required and the zombie's forbidden.
   **Measure `proc.cap` first**, alone, against task 5's boot time; over 5 s, the chain forks from
   `/bin/worker`. *Proof:* the new markers on a default boot; the spec §3 mutations, each observed.
7. **Documentation, trackers, the sweep, the definition of done.** Spec §4's list; the stale-claim
   sweep and the `book/` read; the four boots, both screen checks, the stubs-on full boot, the
   worker-fallback boot; the at-rest IPC rate; boxes checked in `plan.md` and the phase file.

## Ledger

| Task | Commit | Notes |
| ---- | ------ | ----- |

## Rulings

Decisions made during the build, each with its cost if wrong. The spec's own are in its §5.

| # | Ruling | If wrong |
| - | ------ | -------- |

# Slice 7.2 — process identity and capacity

**Status:** approved 2026-12-27 in chat. **Phase file:**
[`phase-7-userland.md`](../../plans/phase-7-userland.md#j2-pm-gives-a-process-an-identity-that-outlives-its-slot)
(J2, J3). **Branch:** `feature/phase-7-2-process-identity`.

**Goal:** a process's identity outlives its slot. PM finds children by the parent's pid, hands an
orphan to `init`, and does not give a reaped pid to the next fork; `init` reaps whatever it is
handed; the servers track 64 processes where they tracked 32. With it, the one VM debt the phase
file parks here: `brk` may not grow the heap over a live `mmap`.

Decisions are labelled `Y1…Y9` (no other series uses the letter).

## 1. What exists, and what this slice changes

Read in the source on 2026-12-27 at `02823dc4`.

**Children are keyed on the parent's slot.** `servers/pm/src/mproc.rs`'s `MProc` carries
`parent_slot`; `is_child_of`, `wait_in`, `wake_parent_in` and `getpid_in` all go through it. When a
parent dies its children keep naming the slot, and the next process forked into that slot can `wait`
for them and is what their `getppid` reports.

**Nobody is reparented.** `terminate` (`servers/pm/src/main.rs`) marks the zombie and wakes a
waiting parent, and does nothing about the dead process's own children. A child that outlives its
parent becomes a zombie nobody can reap and holds its fork slot for the rest of the boot.

**A reaped pid is the next fork's.** `alloc_pid_in` answers one past the highest pid any entry
holds. `userland/spawn/spawn.c` orders its probes around that: `kill(B, 0)` must run before anything
forks again.

**`init` waits for one pid, then stops waiting.** `userland/init`'s `reap` loops on `PM_WAIT` until
the battery's pid comes back, discarding every other child in silence, and `main` then parks in
`read(0)` for good. A child `init` is handed after that is never reaped.

**Capacity.** `kernel-shared::com::NR_SERVED_PROCS` is 32 and sizes PM's `mproc`, VM's
`ClientRegions`, SCHED's policy table and VFS's descriptor rows and park slots, each behind a `const
_` guard. The fork pool is slots 20 to 31: twelve. The constant is deliberately not in the generated
C headers (`tools/gen-c-headers/src/com_h.rs`). Nothing in `kernel/` is sized by it; the kernel's
table is `NR_PROCS` 1024.

**`set_brk` looks at nothing but the heap.** `servers/vm/src/region.rs` bounds the page-aligned
break by `REGION_LIMIT` and then moves the heap region's end, whatever lies in between. The `mmap`
arena starts `MMAP_GAP` (16 MiB) above the heap origin, so a break raised past that overlaps a
mapped region and two regions claim one page.

**What changes.** `MProc` names its parent by pid; a death reparents the dead process's children; a
pid counter in PM; `init` waits until it has no child left; `NR_SERVED_PROCS` 64; `set_brk` refuses
an overlap; five battery probes. **No ABI change**: no request, payload, errno or C-visible number
moves, so there is no musl or tooling hand-off (the phase file expected none for 7.2).

## 2. Decisions

### Y1 — the parent is a pid

`MProc::parent_slot: usize` becomes `parent: i32`, the parent's pid. `is_child_of` compares pids;
`getpid_in` answers `e.parent` with no second lookup; `wake_parent_in` finds the parent's slot with
`slot_of_pid_in`, which already answers only for a live process. `set_child_in` takes the parent's
pid. The seeded table keeps its shape — PM is pid 0 and its own parent, `init` and the boot servers
name RS's and PM's pids — and `seed_in` is written in pids.

`wait_in` and `handle_fork` still take the caller's slot, which is how PM learns who is asking; only
what an entry *stores* changes.

The characterisation test chunk 8 left in `mproc` — a process forked into a dead parent's slot
inherits its orphans — is inverted in the commit that makes the change: the newcomer's `wait` is
`ECHILD`.

*Rejected:* keeping the slot and relying on Y2 to leave no entry naming a dead one (correct only
while every death path reparents; the pid makes a missed path an `ECHILD` and not a stranger's
child).

### Y2 — a death reparents

A new pure helper, `orphan_in(t, pid)`, runs in `terminate` after `set_zombie` and before the wake.
For every entry whose parent is the dead process's pid:

- a **zombie** is freed on the spot (`cleanup_in`) — the phase file's ruling: nobody is left who
  could want its status, and `init` is not made to collect it;
- a **live** process gets `parent = INIT_PID` (1).

It returns how many it freed and how many it moved; `terminate` prints nothing for either. A
reparented child that dies later is an ordinary child of `init`: it becomes a zombie, and the
existing wake answers `init` if it is blocked in a `wait` for any child.

Order inside `terminate`: zombie, orphan, wake. The wake reads only the dead process and its parent,
so it does not care; the order is fixed so the host test of the sequence has one answer.

The fork rollbacks in `handle_fork` call `cleanup` on a child that never ran and has no children;
they are unchanged.

**`init` itself.** A dying `init`'s children would be reparented to pid 1, a zombie. Nothing ends
`init` — both kill paths refuse it and it does not exit — so this is left as it falls and recorded
in [§6](#6-out-of-scope).

*Rejected:* handing a zombie orphan to `init` (ruled in the phase file); raising `SIGCHLD` at `init`
(there is no delivery until 7.8, and its default is to be ignored).

### Y3 — pids come from a counter

The table and the counter become one static, `Table { procs, next_pid }`, for 7.1's reason: one
`UnsafeCell`, one borrow.

- `PID_MAX` = **30 000**, PM-local (MINIX's `NR_PIDS`). musl's `pid_t` is an `int`; nothing C-side
  bounds it.
- `next_pid` starts one past the highest seeded pid, so the first fork of a boot gets the pid it
  gets today (16; 20 with `boot-stubs`).
- `alloc_pid_in` takes `next_pid`, and while that pid names **any in-use entry, live or zombie**,
  steps to the next; past `PID_MAX` it wraps to 2. It stores the successor of what it returns. With
  at most 64 entries and 29 999 candidates the scan always ends; the loop is bounded by `PID_MAX`
  steps and a table that somehow held them all answers `EAGAIN` from `fork`.
- J2 also names a process **group**. There is no group id in `mproc` until 7.8; the predicate is one
  function, `pid_in_use_in`, and its doc comment says 7.8 owes the second clause. That is a debt
  row, not a tripwire test — there is nothing to count yet.

`slot_of_pid_in` keeps answering only for a live process, so `kill` of a zombie's pid and of a
reaped pid are both `ESRCH`, and the second now stays `ESRCH` until the counter comes round.

`spawn.c`'s "no fork between reaping B and `kill(B, 0)`" comment is false from this commit and is
rewritten; its probe order is left alone.

*Rejected:* highest-plus-one with a high-water mark that never falls (the same thing without a wrap,
and a boot that forks 2³¹ times is not the objection — a `ps` column is); a random pid.

### Y4 — `init` reaps until it is childless

`init`'s `main` becomes one loop on `PM_WAIT` for any child:

- the battery's pid → the verdict line, as today, once;
- any other pid → `minix.rs init: reaped status=0x<hex>` on fd 1, the whole status word in hex and
  **no pid** (a pid in a marker is a digit a later slice's fork moves);
- `ECHILD` → `park`, the `read(0)` loop it ends in today;
- any other answer → `battery FAIL wait rc=-N` if the battery is still out, and `park`.

**`ECHILD` is final.** Every forked process descends from `init`, and Y2 keeps every orphan under
it, so a childless `init` means no forked process exists and none can appear. That holds until 7.5
gives `init` a shell to start, which rewrites this loop anyway.

While any child lives `init` is blocked in `PM_WAIT`, not runnable. On a `boot-stubs` boot stubs A
to C are `init`'s children and never exit, so that boot's `init` rests in `PM_WAIT` and never
reaches `read(0)`: what is typed after the battery ends is no longer drained. Stub D's death, which
`init` discarded in silence, now prints `minix.rs init: reaped status=0xb`.

*Rejected:* a `WNOHANG` poll between reads (a spinning PID 1 — chunk 6's mutation 6 measured 100 800
IPC/s); reaping only what arrives before the battery ends (the defect).

### Y5 — 64 slots

`NR_SERVED_PROCS` 32 → 64. The fork pool is slots 20 to 63, **44**; its base does not move, so no
marker that names a slot does. What follows the constant, each checked by the build or a host test
in the same commit:

| Table                               | Was        | Becomes                                         |
| ----------------------------------- | ---------- | ----------------------------------------------- |
| PM `mproc`                          | 32 entries | 64                                              |
| VM `ClientRegions`                  | 32         | 64, each 16 regions                             |
| SCHED policy `CAP`                  | 32         | 64                                              |
| VFS descriptor rows, park slots     | 32         | 64                                              |
| VFS console filp's starting count   | 96         | 192 (`3 × NR_SERVED_PROCS`, a `u32`)            |
| `com.rs`'s pool-size `const` assert | `== 12`    | `== 44`                                         |
| Eager user stacks at the ceiling    | 2 MiB      | 4 MiB (`uspace.rs`'s comment; QEMU has 256 MiB) |

`NR_FILPS` stays 128: a fork takes no filp. `MAX_REGIONS`, `VFS_EXEC_MAX` and the eager-copy `fork`
stay (J3).

### Y6 — `brk` stops at a mapping

`ClientRegions::set_brk`, after the `REGION_LIMIT` check and before any region is touched: if
`[heap_origin, end)` overlaps any `Kind::Mmap` region, **`ENOMEM`** — what `REGION_LIMIT` already
answers and what `brk` means by failure. A refused break changes nothing, as now. Shrinking, the
query, and growth short of the first mapping are untouched; so is a break that lands past a region
that has since been unmapped.

**`mmap` places a mapping above the heap.** With no live mapping there is nothing for a break to
stop at, so a heap may grow past the arena's cursor, and a bump from that cursor would land inside
it. The bump therefore starts at the higher of the cursor and the heap region's end; the cursor
never rewinds, as now. A refusal would be the wrong answer here — the cursor only moves forward, so
an `mmap` refused once for the heap would be refused for good.

*Rejected:* moving the arena out of the heap's way (the user-VA map is a spec of its own); `EINVAL`
(the argument is well-formed; there is no room).

### Y7 — the proof

Five probes in `userland/battery`, all **after the rotation**, beside `spawn_proof` and `fd_proofs`
and after them, so no fork lands ahead of a trace head and no named slot moves. One line each on fd
1, `battery: <name> ok …`, or `<name> FAIL <step> …` on fd 2.

1. **`orphan`** — the battery forks A; A forks B and exits; the battery reaps A by pid. B asks
   `PM_GETPID` until its parent is pid 1 (bounded; `FAIL ppid=<n>` at the bound), prints `battery:
   orphan ok ppid=1`, and exits with a status no other child uses. `init` prints `minix.rs init:
   reaped status=0x<that>00`. Both lines are required.
2. **`orphan.zombie`** — the battery forks A; A forks B; B exits at once with a second distinct
   status; A, without waiting for it, asks `PM_KILL(B, 0)` until the answer is `ESRCH` (B is a
   zombie), then exits; the battery reaps A. `minix.rs init: reaped status=0x<B's>00` is
   **forbidden**, and probe 5 counts the slot.
3. **`pid.fresh`** — fork C, reap it; fork D, reap it; `D ≠ C` and `PM_KILL(C, 0)` is `ESRCH`.
   `battery: pid.fresh ok`.
4. **`vm.brk`** — `VM_MMAP` one page at `a`; `VM_BRK(a + 1)` is `ENOMEM`; `VM_BRK(0)` still answers
   the break it answered before; `VM_MUNMAP`. `battery: vm.brk ok`. Regions are lazy, so the probe
   touches no page.
5. **`proc.cap`** — last. The battery polls its two long-lived proof children with `WNOHANG` and
   counts how many are still unreaped, `p`. It forks a child that forks a child, and so on, each
   blocked in `PM_WAIT` for the next — a chain with every link alive and none runnable. The link
   whose fork answers `EAGAIN` writes one byte to fd 1 — a VFS request from the pool's highest slot
   — and exits with its depth; each link reaps its child and exits with the same code. The battery
   adds itself and `p` and requires the sum to be the pool: `battery: proc.cap ok slots=44`, the
   figure computed from `NR_SERVED_PROCS`, `NR_BOOT_PROCS` and `NR_STUB_PROCS`. Short by one is a
   leaked slot — probe 2's zombie, or any earlier one — and `FAIL slots=<n>`.

   A proof child that exits mid-chain stays a zombie until the battery waits again, so its slot is
   counted either way. A depth up to 43 fits an exit code.

The battery's exit status and `init`'s `battery ok` already depend on every proof; these join the
set.

*Rejected:* forty-three children parked in a console read (one waiter, last asker wins — 6.5 debt
6); children that spin (starves the boot); zombies as the fill (a zombie holds PM's slot and
exercises no other server's row).

### Y8 — boot cost

`proc.cap` is 43 eager copies of the battery's address space, each with 16 stack pages. The plan
measures it before the probe is committed to: the default boot's time to its last required line
against 7.1's 25.2 s, and against the qemu-smoke budget. If it costs more than **5 s** locally the
chain forks from a child that has first exec'd `/bin/worker` (a small image) — a change of the
probe's first link only.

### Y9 — tests that must grow in the commit that adds the thing

- the commit that changes `NR_SERVED_PROCS` changes `com.rs`'s `== 12` and every host test that
  spells a pool size;
- the commit that adds `next_pid` grows `seed_in`'s tests to pin its starting value in both arms;
- the commit that adds `init`'s `reaped` line adds it to the dumper's rest-line test if the screen
  check reads it.

## 3. Verification

| Behaviour                                        | Host test                                                          | Boot marker                                            | Mutation, and what must move                                      |
| ------------------------------------------------ | ------------------------------------------------------------------ | ------------------------------------------------------ | ----------------------------------------------------------------- |
| Children found by pid (Y1)                       | `mproc`: newcomer in a dead parent's slot gets `ECHILD`; `getppid` | `orphan ok ppid=1`                                     | compare slots again → the inverted test                           |
| Live orphan to `init` (Y2)                       | `orphan_in` moves it; a later death wakes a waiting `init`         | `orphan ok ppid=1`; `init: reaped status=…`            | skip `orphan_in` → both lines, and `proc.cap FAIL slots=43`       |
| Zombie orphan freed at once (Y2)                 | `orphan_in` frees it; the slot is allocatable                      | `proc.cap ok slots=44`; forbidden `reaped` line absent | reparent the zombie instead → the forbidden line                  |
| Pid not reused (Y3)                              | counter steps, skips live and zombie, wraps at `PID_MAX` to 2      | `pid.fresh ok`                                         | restore highest-plus-one → `pid.fresh FAIL`                       |
| `init` reaps what it is handed (Y4)              | `init`: the `reaped` line's bytes                                  | `init: reaped status=…`; `battery ok` still printed    | return after the battery's pid → `reaped` missing                 |
| `init` rests without spinning (Y4)               | —                                                                  | IPC rate at rest, read from the trace as chunk 6 did   | loop on `ECHILD` → the rate (no marker moves; an honest row)      |
| 64 slots in every table (Y5)                     | each crate's `const _` and its capacity tests                      | `proc.cap ok slots=44`                                 | one table left at 32 → compile error, by the guard                |
| A process in slot 63 is served by VFS, VM, SCHED | —                                                                  | the chain's byte; `proc.cap ok`                        | VM's `client_idx` bound at 32 → `VM_FORK` refuses, `FAIL slots=…` |
| `brk` refuses an overlap (Y6)                    | `region`: overlap, touch, below, after `munmap`, refusal is inert  | `vm.brk ok`                                            | drop the check → `vm.brk FAIL`                                    |

The four boots, both screen verdicts and the gates of
[the definition of done](../../conventions/docs-and-workflow.md#slice-workflow) apply. **The
hand-run stubs-on full boot is owed** even though no prologue moves: Y4 changes where that boot's
`init` rests, and what is typed after the battery is no longer read. The stubs expected file gains
`minix.rs init: reaped status=0xb`. The worker-fallback boot must pass every new marker — all five
probes are Rust.

## 4. Documentation owed in the same PR

- `book/src/servers/overview.md`: PM's identity model, the pid counter, reparenting, `init`'s loop;
  every "32" and "twelve". `book/src/memory/overview.md`: the ceiling and the `brk` rule.
- `docs/conventions/`: `abi.md` (the ceiling's value and its fourth table, VFS),
  `servers-and-drivers.md`, `build-and-boot.md`, `testing-and-markers.md` — each "twelve", "32" and
  slot-budget sentence, and the new markers.
- `tests/qemu-boot*.expected` and `.forbidden` commentary; `spawn.c`'s ordering comment.
- `docs/plans/phase-7-userland.md`: the slice record, the box, the debt rows (chunk 8's three and
  `set_brk`), the capacity row; `docs/plan.md`'s box.
- The stale-claim sweep for `parent_slot`, "twelve", "12 slots", "20–31", "reused" and "reparent"
  across `book/ docs/ tests/ userland/ servers/`.

## 5. Rulings to check

| Ruling                                                                              | If wrong                                                                       |
| ----------------------------------------------------------------------------------- | ------------------------------------------------------------------------------ |
| `PID_MAX` 30 000, wrapping to 2 (Y3)                                                | One PM-local constant and its tests                                            |
| The first fork keeps today's pid; the counter starts past the seeded pids (Y3)      | A fixed first pid (say 100) moves no marker — none names a pid                 |
| The process-group clause of J2 is left to 7.8 as a debt row (Y3)                    | 7.8 forgets it: a group id can collide with a new pid                          |
| `init` prints one `reaped status=` line per stray child, with no pid (Y4)           | A line in `init` and its markers                                               |
| `init` treats `ECHILD` as final and parks in `read(0)` (Y4)                         | 7.5 rewrites the loop either way                                               |
| A `boot-stubs` boot's `init` rests in `PM_WAIT` and stops draining the console (Y4) | That boot's typed input backs up in TTY; a drain needs a second process        |
| `brk` over a mapping is `ENOMEM` (Y6)                                               | One errno and two tests                                                        |
| `mmap` bumps from above the heap rather than refusing (Y6)                          | A heap that has passed the cursor can never grow again once anything is mapped |
| The capacity proof is a chain of waiters, exact to the slot (Y7)                    | A looser `≥ 13` proof is a smaller probe that cannot see a leaked slot         |
| The pid proof is in the battery, not `spawn.c` (Y7)                                 | No C program proves it; `spawn` keeps its old order                            |
| A 5 s local budget for `proc.cap`, else the chain forks from `/bin/worker` (Y8)     | The probe's first link changes                                                 |
| A dying `init` is not handled (Y2)                                                  | Nothing can end it today; MINIX panics                                         |
| No ABI change and no hand-off                                                       | None found: no C-visible number moves                                          |

## 6. Out of scope

Process groups, sessions and `SIGCHLD` (7.8); `__clone`'s raw trap (7.6); a process listing for `ps`
(7.13); `MAX_REGIONS`, CoW `fork`, a per-process memory cap; a death of `init`; draining the console
on a `boot-stubs` boot.

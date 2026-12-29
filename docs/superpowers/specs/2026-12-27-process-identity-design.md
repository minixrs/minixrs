# Slice 7.2 — process identity and capacity

**Status:** approved 2026-12-27 in chat; corrected in place where the build departed from it, each
correction numbered in [§7](#7-corrections-found-in-implementation). **Phase file:**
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
`ClientRegions`, SCHED's policy table and VFS's descriptor rows and park slots — VM's, SCHED's and
VFS's each behind a `const _` guard, PM's `NR_MPROCS` being the constant itself. The fork pool is
slots 20 to 31: twelve. The constant is deliberately not in the generated C headers
(`tools/gen-c-headers/src/com_h.rs`). Nothing in `kernel/` is sized by it; the kernel's table is
`NR_PROCS` 1024.

**`set_brk` looks at nothing but the heap.** `servers/vm/src/region.rs` bounds the page-aligned
break by `REGION_LIMIT` and then moves the heap region's end, whatever lies in between. The `mmap`
arena starts `MMAP_GAP` (16 MiB) above the heap origin, so a break raised past that overlaps a
mapped region and two regions claim one page.

**What changes.** `MProc` names its parent by pid; a death reparents the dead process's children; a
pid counter in PM; `init` waits until it has no child left; `NR_SERVED_PROCS` 64; `set_brk` refuses
an overlap and `mmap` places a mapping above the heap; five battery probes. **No ABI change**: no
request, payload, errno or C-visible number moves, so there is no musl or tooling hand-off (the
phase file expected none for 7.2).

## 2. Decisions

### Y1 — the parent is a pid

`MProc::parent_slot: usize` becomes `parent: i32`, the parent's pid. `is_child_of` compares pids;
`getpid_in` answers `e.parent` with no second lookup; `wake_parent_in` finds the parent's slot with
`slot_of_pid_in`, which already answers only for a live process. `set_child_in` takes the parent's
pid. The seeded table keeps its shape — PM is pid 0 and its own parent, `init` and the boot servers
name RS's and PM's pids — and `seed_in` is written in pids.

`wait_in` and `handle_fork` still take the caller's slot, which is how PM learns who is asking; only
what an entry *stores* changes. `handle_fork` reads the parent's pid from that slot with
`mproc::getpid`, which answers only for a live process, so a caller PM holds no live process for is
refused `EINVAL` — where the old `mproc::in_use` check also passed a zombie's slot. `in_use` lost
its last caller and is gone from the module.

The characterisation test chunk 8 left in `mproc` — a process forked into a dead parent's slot
inherits its orphans — is inverted in the commit that makes the change: the newcomer's `wait` is
`ECHILD`.

*Rejected:* keeping the slot and relying on Y2 to leave no entry naming a dead one (correct only
while every death path reparents; the pid makes a missed path an `ECHILD` and not a stranger's
child).

### Y2 — a death reparents

A new pure helper, `orphan_in(t, pid)`, runs in `terminate` after `set_zombie` and before the wake,
on the success path only — a refused `SYS_EXIT` returns before any of the three. `terminate` reads
the dying process's pid *before* it marks the zombie, because a zombie answers no `getpid`. For
every entry whose parent is the dead process's pid:

- a **zombie** is freed on the spot (`cleanup_in`) — the phase file's ruling: nobody is left who
  could want its status, and `init` is not made to collect it;
- a **live** process gets `parent = INIT_PID` (1).

It returns how many it freed and how many it moved; `terminate` prints nothing for either. A
reparented child that dies later is an ordinary child of `init`: it becomes a zombie, and the
existing wake answers `init` if it is blocked in a `wait` for any child.

Order inside `terminate`: zombie, orphan, wake. The wake reads only the dead process and its parent,
so it does not care. `terminate` itself is IPC and has no host test: the order is pinned by a test
helper in `mproc` that mirrors the three calls, and by reading.

**A pid of 0 or below does nothing.** 0 is PM's pid, and PM is the parent of RS and of itself; the
guard keeps a stray 0 from handing RS to `init`. There is no special case for RS's or `init`'s own
pid: `PM_EXIT` from a boot server or from `init` is not refused by PM and would reach `orphan_in`.
Nothing sends one.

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
  steps to the next; past `PID_MAX` it wraps to 2. It stores the successor of what it returns. The
  scan is its own function, `first_free_pid(start, in_use)`, which asks about each of the cycle's
  **29 999** candidates (2 to `PID_MAX`) once and answers `None` when every one is claimed; `fork`
  answers `EAGAIN` for that. With 64 entries it cannot happen, so the bound is host-tested through a
  predicate that claims every pid, and the `EAGAIN` line is held by reading.
- A `next_pid` outside 2 to `PID_MAX` is read as 2, not trapped.
- `handle_fork` takes the pid **right after the slot check, before any kernel work**, so an
  exhausted pid space has nothing to undo. The counter has moved on by then: a fork that fails at a
  later step skips its pid, and no rollback puts it back.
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
- any answer that is not a pid — `ECHILD`, another errno, a failed trap, 0 — ends the waiting:
  - with the battery judged, or never started, `park`, the `read(0)` loop it ends in today, in
    silence whatever the answer was;
  - with the battery still out, `battery FAIL wait rc=-N` first, **`ECHILD` included** — PM has lost
    a child `init` holds the pid of — and then `park`.

The decision is a pure function, `step`, and the loop leaves through one test placed after the match
(`Step::ends_the_waiting`), so no arm can keep it running. A **failed fork** of the battery prints
its `battery FAIL fork rc=-N` line and then enters the same loop with no battery, so a `boot-stubs`
boot's stray children are still reaped.

**`ECHILD` is final.** Every forked process descends from `init`, and Y2 keeps every orphan under
it, so a childless `init` means no forked process exists and none can appear. That holds until 7.5
gives `init` a shell to start, which rewrites this loop anyway.

While any child lives `init` is blocked in `PM_WAIT`, not runnable. On a `boot-stubs` boot stubs A
to C are `init`'s children and never exit, so that boot's `init` rests in `PM_WAIT` and never
reaches `read(0)`: what is typed after the battery ends is no longer drained. Stub D's death, which
`init` discarded in silence, now prints `minix.rs init: reaped status=0xb` — a line that boot prints
and **no marker file requires** ([§3](#3-verification) has what holds it).

*Rejected:* a `WNOHANG` poll between reads (a spinning PID 1 — chunk 6's mutation 6 measured 100 800
IPC/s); reaping only what arrives before the battery ends (the defect).

### Y5 — 64 slots

`NR_SERVED_PROCS` 32 → 64. The fork pool is slots 20 to 63, **44**; its base does not move, so no
marker that names a slot does. What follows the constant, each checked by the build or a host test
in the same commit:

| Table                             | Was        | Becomes                                                                                                          |
| --------------------------------- | ---------- | ---------------------------------------------------------------------------------------------------------------- |
| PM `mproc`                        | 32 entries | 64                                                                                                               |
| VM `ClientRegions`                | 32         | 64, each 16 regions                                                                                              |
| SCHED policy `CAP`                | 32         | 64                                                                                                               |
| VFS descriptor rows, park slots   | 32         | 64                                                                                                               |
| VFS console filp's starting count | 96         | 192 (`3 × NR_SERVED_PROCS`, a `u32`)                                                                             |
| The pool-size `const` assert      | `== 12`    | `== 44` — the battery's `FORK_POOL`, not `com.rs`'s test ([§7](#7-corrections-found-in-implementation), item 23) |
| Eager user stacks at the ceiling  | 2 MiB      | 4 MiB (64 × `USER_STACK_BYTES`; QEMU has 256 MiB)                                                                |

`NR_FILPS` stays 128: a fork takes no filp. `MAX_REGIONS`, `VFS_EXEC_MAX` and the eager-copy `fork`
stay (J3). No table needed an edit of its own — each follows the constant behind its guard — and the
generated C headers are byte-identical before and after. VM's table is initialised data and doubles,
13 056 to 26 112 bytes (four pages to seven).

**The raise voids a proof that leaned on the old size.** `rotation ok rounds=3 n=15` showed that
fork slots are recycled only because fifteen forks could not fit a pool of twelve; they fit a pool
of 44 with no slot ever freed. The rotation is left as it is, its commentary says what it no longer
shows, and `proc.cap ok slots=44` (Y7) is the boot's proof of recycling from here on.

### Y6 — `brk` stops at a mapping

`ClientRegions::set_brk`, after the `REGION_LIMIT` check and before any region is touched: if
`[heap_origin, end)` overlaps any `Kind::Mmap` region, **`ENOMEM`** — what `REGION_LIMIT` already
answers and what `brk` means by failure. A refused break changes nothing, as now. The rule is
unqualified — any overlap is refused, a shrink like a growth — and the test is half-open on the
page-aligned end, so a heap ending exactly where a mapping starts is granted. The query and growth
short of the first mapping are untouched; so is a break that lands past a region that has since been
unmapped. A shrink is never refused in a reachable state, and needs no exemption: by the next
paragraph the heap as it stands overlaps no mapping, and a lower end cannot start to.

**`mmap` places a mapping above the heap.** With no live mapping there is nothing for a break to
stop at, so a heap may grow past the arena's cursor, and a bump from that cursor would land inside
it. The bump therefore starts at the higher of the cursor and the heap region's end; the cursor
never rewinds, as now, and advances from the base that was used; the overflow, `REGION_LIMIT` and
free-slot checks apply to that base, and a refused `mmap` changes nothing, the cursor included. A
refusal would be the wrong answer here — the cursor only moves forward, so an `mmap` refused once
for the heap would be refused for good. The cost is the other way round: a heap that has passed the
cursor cannot grow again once anything is mapped, because the mapping sits directly above it.

*Rejected:* moving the arena out of the heap's way (the user-VA map is a spec of its own); `EINVAL`
(the argument is well-formed; there is no room).

### Y7 — the proof

Five probes in `userland/battery`, all **after the rotation**, beside `spawn_proof` and `fd_proofs`
and after them, so no fork lands ahead of a trace head and no named slot moves. One line each on fd
1, `battery: <name> ok …`, or `<name> FAIL <step> …` on fd 2.

1. **`orphan`** — the battery opens `/etc/scratch` and forks A; A forks B, writes B's pid through
   the descriptor it inherited, and exits; the battery reaps A by pid. B closes its copy of the
   descriptor, asks `PM_GETPID` until its parent is pid 1 (bounded at 10 000 tries; `FAIL ppid=<n>`
   at the bound), prints `battery: orphan ok ppid=1`, and exits with the code `0xa5`, which no other
   child uses. `init` prints `minix.rs init: reaped status=0xa500`. Both lines are required.

   **The battery waits for B to be gone before it goes on.** It cannot `wait` for B — B is `init`'s
   — so it reads B's pid back through its own descriptor (one open file, shared across the fork) and
   asks `PM_KILL(B, 0)` until the answer is `ESRCH`, bounded at 40 000 questions (`FAIL gone rc=0`
   at the bound; another errno is `FAIL gone rc=<n>` at once). `ESRCH` is PM holding no live process
   for the pid. On a PM that reparents, with `init` blocked in `PM_WAIT`, the same pass of
   `terminate` that ended B also reaped it, and the slot is free; an `init` that was between two
   waits, printing another stray child's line, leaves B a zombie in its slot until it waits again,
   and that window is what probe 5's second count is for. On a PM that does not reparent B exits
   into a zombie nobody reaps: `ESRCH` too, and a slot probe 5 finds missing on every count.
2. **`orphan.zombie`** — the battery forks A; A forks B; B exits at once with the code `0xa6`; A,
   without waiting for it, asks `PM_KILL(B, 0)` until the answer is `ESRCH` (B is a zombie; the same
   bound), then exits; the battery reaps A. `minix.rs init: reaped status=0xa600` is **forbidden**,
   and probe 5 counts the slot.
3. **`pid.fresh`** — fork C, reap it, and `PM_KILL(C, 0)` is `ESRCH` at once (the control, true of
   any PM); fork D, and before reaping it `D ≠ C` and `PM_KILL(C, 0)` is still `ESRCH`; reap D.
   `battery: pid.fresh ok`.
4. **`vm.brk`** — `VM_MMAP` one page at `a`; `VM_BRK(a + 1)` is `ENOMEM`; `VM_BRK(0)` still answers
   the break it answered before; `VM_MUNMAP`. `battery: vm.brk ok`. Regions are lazy, so the probe
   touches no page.
5. **`proc.cap`** — last. The battery polls its two long-lived proof children with `WNOHANG` and
   counts how many are still unreaped, `p`. It forks a child that forks a child, and so on, each
   blocked in `PM_WAIT` for the next — a chain with every link alive and none runnable. The link
   whose fork answers `EAGAIN` writes one **line** to fd 1, `battery: proc.cap top depth=<d>
   attempt=<n>` — a VFS request from the pool's highest slot, and no marker: `d` depends on `p` —
   and exits with the code `0xc0 + depth`; each link reaps its child and exits with the same code.
   The battery adds itself and `p` and requires the sum to be the pool: `battery: proc.cap ok
   slots=44`, the figure computed from `NR_SERVED_PROCS`, `NR_BOOT_PROCS` and `NR_STUB_PROCS`.

   **A count short of the pool is taken again**, the poll included, up to `CAP_ATTEMPTS` = 5 times —
   a backstop, probe 1 having waited for B: a slot a dead process `init` has yet to reap still holds
   (B, in the window above) comes back, and a leaked slot — probe 2's zombie, or any earlier one —
   is short on every attempt and is then reported, `FAIL slots=<n> proofs=<p> depth=<d> attempts=5`,
   with the last attempt's figures. A count over the pool, a link's failure (`FAIL link
   status=0x<hex>`, after the link's own `FAIL <step> rc=<n> depth=<d>`) and a refused step are
   final at once. The decision is a pure function, `cap_retry`.

   A proof child that exits mid-chain stays a zombie until the battery waits again, so its slot is
   counted either way. Depths 1 to 44 are the exit codes `0xc1` to `0xec`, a band no other code of
   the boot is in. A `const` assertion in the battery pins the battery's own codes — pairwise
   distinct, and this slice's above every C program's (`0xa3`), four hex digits as a status, none
   beginning with `b` (stub D's `0xb`). The other programs' codes are not in it: a host test reads
   `fds.c`, `spawn.c` and the `argc` the boot gives `args` — every `#define` of those sources named
   as an exit code or not, an unnamed one failing the test — and the rest is held by reading.

**A failed probe does not change the battery's exit status** — the rule every earlier proof follows.
It prints its `FAIL` line, which is forbidden, and the battery goes on to its end; only a forked
child the battery could not reap changes the status, as an abandoned round does.

*Rejected:* forty-three children parked in a console read (one waiter, last asker wins — 6.5 debt
6); children that spin (starves the boot); zombies as the fill (a zombie holds PM's slot and
exercises no other server's row).

### Y8 — boot cost

`proc.cap` is some forty eager copies of the battery's address space, each with 16 stack pages. The
budget was **5 s** locally, over which the chain would fork from a child that had first exec'd
`/bin/worker` (a small image). **Measured: the five probes take about 0.045 s of a boot and
`proc.cap` about 0.03 s of that**; the default boot reaches its last required line in 24.7 to 25.5
s, where 7.1's did in 25.2 s. The fallback is not used: the chain forks from the battery itself.

### Y9 — tests that must grow in the commit that adds the thing

- the commit that changes `NR_SERVED_PROCS` changes the pool-size assertion — the battery's `const
  _: () = assert!(FORK_POOL == 44)`, the one place the size is pinned — and every host test that
  spells a pool size;
- the commit that adds `next_pid` grows `seed_in`'s tests to pin its starting value in both arms;
- the commit that adds `init`'s `reaped` line adds it to the dumper's rest-line test if the screen
  check reads it.

## 3. Verification

| Behaviour                                        | Host test                                                                                                                                                | Boot marker                                                           | Mutation, and what moved                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| ------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Children found by pid (Y1)                       | `mproc`: newcomer in a dead parent's slot gets `ECHILD`; `getppid`                                                                                       | `orphan ok ppid=1`                                                    | compare slots again → the inverted test (host)                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| Live orphan to `init` (Y2)                       | `orphan_in` moves it; a later death wakes a waiting `init`                                                                                               | `orphan ok ppid=1`; `init: reaped status=0xa500`                      | `terminate` skips `orphan` → `orphan FAIL ppid=42`, both lines missing, and `proc.cap FAIL slots=42 proofs=2 depth=39 attempts=5`: **two** slots short, both orphan probes leaking one                                                                                                                                                                                                                                                                                          |
| Zombie orphan freed at once (Y2)                 | `orphan_in` frees it; the slot is allocatable                                                                                                            | `proc.cap ok slots=44`; forbidden `init: reaped status=0xa600` absent | reparent the zombie instead → `proc.cap FAIL slots=43 proofs=2 depth=40 attempts=5`; the forbidden line **only on a typed boot**, after `battery ok` — `init` is already in `PM_WAIT` and nobody is woken for a reparent                                                                                                                                                                                                                                                        |
| Pid not reused (Y3)                              | counter steps, skips live and zombie, wraps at `PID_MAX` to 2                                                                                            | `pid.fresh ok`                                                        | restore highest-plus-one → `pid.fresh FAIL reused got=19`                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `init` reaps what it is handed (Y4)              | `init`: the `reaped` line's bytes; `step`                                                                                                                | `init: reaped status=0xa500`; `battery ok` still printed              | the `Reaped` arm prints nothing → `reaped status=0xa500` missing, nothing else (and `reaped status=0xb` missing on the short stubs boot)                                                                                                                                                                                                                                                                                                                                        |
| `init` rests without spinning (Y4)               | `init`: every non-pid answer ends the waiting                                                                                                            | —                                                                     | `Step::Park` no longer ends the waiting, fed **and typed** (`init` is childless only after the battery exits) → **no marker moves**: 337 of 337, both screen verdicts. The rate after `battery ok` goes from 18.7 IPC/s (`[ipc 32500]` to `[ipc 33000]` in 26.8 s) to 87 900; one host test fails, `no_child_left_ends_the_waiting`                                                                                                                                             |
| 64 slots in every table (Y5)                     | each crate's `const _` and its capacity tests                                                                                                            | `proc.cap ok slots=44`                                                | `MAX_CLIENTS = 32` → compile error, by the guard                                                                                                                                                                                                                                                                                                                                                                                                                                |
| A process in slot 63 is served by VFS, VM, SCHED | —                                                                                                                                                        | the deepest link's line; `proc.cap ok`                                | VM's `client_idx` bound at 32 → `VM_FORK` answers `EINVAL`: `proc.cap FAIL fork rc=-22 depth=9` and `proc.cap FAIL link status=0xf100`, not a slot count                                                                                                                                                                                                                                                                                                                        |
| `brk` refuses an overlap (Y6)                    | `region`: overlap, touch, below, after `munmap`, refusal is inert                                                                                        | `vm.brk ok`                                                           | drop the check → `vm.brk FAIL brk rc=0`                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `mmap` lands above the heap (Y6)                 | `region`: the base is the higher of cursor and heap end; a 4000-step scripted sequence never makes two regions overlap                                   | —                                                                     | host only: cursor alone, `min` for `max`, cursor advanced from the old cursor — each fails tests, one of the twelve run only after a test was added for it                                                                                                                                                                                                                                                                                                                      |
| The battery waits for the orphan to be gone (Y7) | battery (`the_orphans_pid_is_handed_over_and_its_going_is_seen`): the pid's four bytes there and back, the pids refused by name, `ESRCH` alone is "gone" | `proc.cap top … attempt=1` (no marker)                                | observed 2026-12-28. The middle process writes its own pid → `orphan FAIL pid got=42`. It writes a pid nobody has → **nothing moves**. The poll removed → **nothing moves** on a local boot; with the grandchild slowed by 300 `PM_GETPID`s, the poll present counts once and the poll removed gives `depth=40` on attempts 1 to 3 and passes on the fourth. The grandchild keeping its inherited descriptor → no marker; slowed as well, a fourth `[diag vfs] pm-exit freed=1` |
| `orphan.zombie`'s own `FAIL`                     | —                                                                                                                                                        | `orphan.zombie ok`                                                    | **never observed**: no mutation run makes a zombie answer signal 0 or refuses that probe's forks                                                                                                                                                                                                                                                                                                                                                                                |

Every boot mutation was run fed and not typed, on the default boot, but the two rows that say
otherwise (and the second row's was run again on 2026-12-28, with the same result to the digit);
each result is also written above its marker in `tests/qemu-boot.expected` and `.forbidden`.

The four boots, both screen verdicts and the gates of
[the definition of done](../../conventions/docs-and-workflow.md#slice-workflow) apply. **The
hand-run stubs-on full boot is owed** even though no prologue moves: Y4 changes where that boot's
`init` rests, and what is typed after the battery is no longer read. **The stubs expected file does
not gain `minix.rs init: reaped status=0xb`**: on the short stubs boot it is PID 1's second line,
printed 21.9 s into a boot whose last required line comes 9 s in, under CI's 90 s timeout on a
runner last read at four times local. The line is held by the mutation run on that boot once (the
`Reaped` arm silenced: the line went missing), by the stubs-on full boot, and by the default boot's
`reaped status=0xa500`. The worker-fallback boot must pass every new marker — all five probes are
Rust.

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
| The chain is counted again, up to five times, when it comes out short (Y7)          | A leak costs a fraction of a second more to report; the proof is not weaker    |
| `orphan` waits for its grandchild by pid; the recount stays as a backstop (Y7)      | Delete `cap_retry`: an `init` caught between two waits then fails the boot     |
| The short stubs boot does not require `init`'s `reaped status=0xb` (§3)             | Restore the line and raise `ci.yml`'s stubs timeout                            |
| The pid proof is in the battery, not `spawn.c` (Y7)                                 | No C program proves it; `spawn` keeps its old order                            |
| A 5 s local budget for `proc.cap`, else the chain forks from `/bin/worker` (Y8)     | The probe's first link changes                                                 |
| A dying `init` is not handled (Y2)                                                  | Nothing can end it today; MINIX panics                                         |
| No ABI change and no hand-off                                                       | None found: no C-visible number moves                                          |

## 6. Out of scope

Process groups, sessions and `SIGCHLD` (7.8); `__clone`'s raw trap (7.6); a process listing for `ps`
(7.13); `MAX_REGIONS`, CoW `fork`, a per-process memory cap; a death of `init`; draining the console
on a `boot-stubs` boot.

## 7. Corrections found in implementation

Each is also written into the paragraph it corrects. "Ruling N" is a row of
[the plan's rulings table](../plans/2026-12-27-process-identity.md#rulings), which has what each
costs if it was wrong.

1. **`orphan_in` ignores a pid of 0 or below, and has no case for RS's or `init`'s pid** (Y2;
   rulings 1 and 2). The spec said only that a dying `init` is not handled. `PM_EXIT` from a boot
   server or `init` would reach `orphan_in`; nothing sends one.
2. **`handle_fork` refuses a caller PM holds no live process for** (Y1; ruling 3). It reads the
   parent's pid with `getpid`, where it used to ask `in_use`, which a zombie's slot passed;
   `mproc::in_use` is gone.
3. **`terminate`'s order has no host test of its own** (Y2; ruling 4). The spec promised "the host
   test of the sequence"; `terminate` is IPC, so a test helper mirrors its three calls and the
   function itself is held by reading. It also reads the pid before it marks the zombie.
4. **The pid is taken before any kernel work, and a failed fork skips it** (Y3; ruling 5). The spec
   did not say when.
5. **The scan asks 29 999 candidates, through a predicate** (Y3; rulings 6 and 8). The spec said
   "`PID_MAX` steps"; the cycle is 2 to `PID_MAX`. `fork`'s `EAGAIN` for an exhausted pid space is
   unreachable with 64 entries and is held by reading.
6. **A counter outside its cycle is read as 2** (Y3; ruling 7), not trapped.
7. **`init` prints `battery FAIL wait rc=-N` for any non-pid answer while the battery is out,
   `ECHILD` included; parks in silence for any after the verdict; and reaps after a failed fork**
   (Y4; rulings 9 to 11). The spec's two bullets sent every `ECHILD` straight to `park`.
8. **The short stubs boot does not require `minix.rs init: reaped status=0xb`** (§3; ruling 12) —
   the coordinator's reversal of task 3, which had added it. §3 has the timing and what holds the
   line instead.
9. **`rotation ok rounds=3 n=15` no longer proves that fork slots are recycled** (Y5; ruling 13).
   The spec did not see that the raise would void it. `proc.cap ok slots=44` is the proof now.
10. **Y6 was wrong that `mmap` needs no rule** (Y6; ruling 14) — found by task 5. With no live
    mapping a heap can pass the arena's cursor and the next mapping would land inside it. `mmap`
    bumps from the higher of the cursor and the heap's end.
11. **`brk` refuses any overlap, shrink or growth alike** (Y6; ruling 15). The first commit of task
    5 exempted a shrink, because an overlapping state was then reachable; with item 10 it is not,
    and the exemption was removed.
12. **A PM that skips `orphan` is two slots short, not one** (§3; ruling 16): `proc.cap FAIL
    slots=42`. The spec predicted 43.
13. **A zombie handed to `init` shows the forbidden `reaped status=0xa600` only on a typed boot**
    (§3; ruling 17). Fed and not typed, `proc.cap FAIL slots=43` is what moves.
14. **VM's bound left at 32 is a refused fork, not a slot count** (§3; ruling 18): `proc.cap FAIL
    fork rc=-22 depth=9` and `FAIL link status=0xf100`. Leaving `MAX_CLIENTS` itself at 32 does not
    build.
15. **A failed probe does not change the battery's exit status** (Y7; ruling 19). The spec's last
    sentence of Y7 said the new probes joined the set the status depends on; no proof's failure ever
    did.
16. **The deepest link writes a line, not a byte, and depth travels as exit code `0xc0 + depth`**
    (Y7; ruling 20). A lone byte would have been glued to the battery's next line. The statuses are
    `0xa5` for the orphan (required `reaped status=0xa500`) and `0xa6` for the zombie (forbidden
    `0xa600`).
17. **`pid.fresh` also asks `PM_KILL(C, 0)` straight after reaping C** (Y7; ruling 21), as a
    control.
18. **Both polls are bounded at 10 000 tries** (Y7; ruling 22). The spec said "bounded".
19. **`proc.cap` counts again when the pool comes out short, up to five times** (Y7; ruling 23). As
    first built nothing else bounded probe 1's grandchild still being alive when the pool was
    counted; the retry was seen once then, with the grandchild made slow on purpose — three short
    counts, `init`'s `reaped` line, then `ok` on the fourth. Item 24 gave the grandchild a wait of
    its own and left this one as the backstop.
20. **Y8's fallback is not used** (Y8): `proc.cap` costs about 0.03 s against a 5 s budget.
21. **`orphan.zombie FAIL` has never been observed** (§3). No mutation that was run produces it.
22. **The at-rest row's mutation moves no marker** (§3). It was not run during the build, where the
    reading alone was taken; run at the definition of done, a childless `init` that asks `PM_WAIT`
    again passes every marker and both screen verdicts at 87 900 IPC/s, against 18.7 at rest. One
    host test and the hand-read rate are all that hold it.
23. **The pool's size is pinned once, in the battery, and three figure-only tests are gone** (Y5,
    Y9; ruling 33) — the trail fix round of 2026-12-28. `com.rs`'s test of `== 44` (main's `== 12`,
    grown by task 4), `uspace.rs`'s of the 4 MiB of eager stacks and `region.rs`'s of VM's
    seven-page table re-checked numbers their own doc comments quoted, and proved no behaviour. The
    doc comments now derive from the constants. What still fails when the ceiling moves is the
    battery's `const _: () = assert!(FORK_POOL == 44)`, which is what ties `NR_SERVED_PROCS` to the
    marker `proc.cap ok slots=44`: with the constant set to 65 the battery does not build. The base
    of the pool, 20, is still held by `com.rs`'s `the_stubs_and_the_fork_pool_moved_up_by_one`.
24. **`orphan` waits for its grandchild, by pid, and the recount is a backstop** (Y7; rulings 30
    and 31) — the trail fix round of 2026-12-28, for the one medium finding of the PR's review
    agents. As approved and as first built the battery could neither wait for the grandchild nor
    learn its pid, and only the scheduler said the grandchild had exited before `proc.cap` counted.
    The middle process now hands the pid to the battery through a descriptor both hold, and the
    battery asks `PM_KILL(pid, 0)` until `ESRCH`. `cap_retry` stays for what `ESRCH` does not say:
    dead is not reaped, when `init` was between two waits. Under the PM mutation of §3's second row
    the figures are unchanged — `orphan FAIL ppid=42`, `proc.cap FAIL slots=42 proofs=2 depth=39
    attempts=5` — and the wait itself ends in `ESRCH`, the grandchild being a zombie there.

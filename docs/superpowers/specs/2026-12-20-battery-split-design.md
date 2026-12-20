# Pre-Phase-7 chunk 6 — the proof battery out of `init`; the default boot idles

**Status:** approved 2026-12-20. **Phase file:**
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles).
**Branch:** `chore/phase-7-prep-chunk-6`.

**Goal:** Phase 7 can replace `init` without blacking out the boot markers, and the default boot
comes to rest: `init` becomes a PID 1 that starts one program and reaps it, the proofs move to that
program, its fork rotation ends, the demo stubs leave the default boot, and `[idle] wake ok` is a
required marker.

**Debts paid** (by [the Phase 6 list](../../plans/phase-6-virtio.md#open-debts-at-phase-6s-close)'s
slice-and-number): 6.1's idle debt (I14); 6.5 debt 2 and 6.6 debt 9; 6.8 debt 7. **Not paid:** 6.4
debt 4 (B10).

## 1. What exists, and what this chunk changes

Read in the source on 2026-12-20 at `1b01332`.

**`init` is the test suite.** `userland/init/src/main.rs` is 2,922 lines: `announce` (the hello
line, the long write, two denial batteries), two proof children (`read(0)`, `/dev/hvc0`), the
filesystem, device and persistence demos, the write battery, the exec denials, then a rotation that
forks `worker`, `/bin/hello`, `bigprog` and `/bin/fileio` for ever. Twenty-two lines of the common
expected file begin `minix.rs init:`, and three `[ksys SYS_FORK] parent=i nr=10 child_nr=20/21/22`
lines encode its first three forks. Two host scripts hold copies of its text: `feed-console.sh`
(`hvc0 ok`) and `screendump.sh` (`stdin ok`, `fs.hole ok`, `kbd ok`, `kbd FAIL`), each held to
`init`'s by a host test in the crate.

**The demo stubs spin, so a stubs-on boot cannot idle.** Stubs A, B and C loop for ever (A and B
ping-pong, C floods `SYS_GETINFO`); D is killed by its own fault. With them the run queue is never
empty, which is why `kernel/build.rs` refuses `idle-probe` together with `boot-stubs`. The phase
file lists "make `[idle] wake ok` required" and "decide the stubs' default" as two scope items; they
are one decision.

**A stub-free boot already idles.** Measured today (musl flavour, unfed, 60 s,
`--no-default-features`): `[idle] wake ok` is at byte 12,996 of a 3.5 MB log, before `fs.hole ok`
(18,012) — the first wait for a device interrupt with nothing else runnable. 6.1's reading, "the
empty run queue is unreachable in today's boot", predates every virtio driver. So the marker proves
the idle path — `wfi`, an interrupt, a process picked — and says nothing about how the boot ends.

**A stub-free rotation runs one child at a time.** Each turn forks one child and reaps one. The
overlap of `hello` and `fileio` that proves per-process `TPIDR_EL0` (M18) exists today only because
the first reap takes stub D's zombie and leaves the rotation one child deep. Without stubs that
overlap is gone unless the rotation makes it.

**The typed look needs the stubs** (6.8 debt 7): `screendump.sh` types in the silence between
`fs.hole ok` and `fs.leak ok`, which is 59 to 76 s long only under stub C's flood.

**What changes.** A new program, `battery`, holds every proof; `init` shrinks to about a hundred
lines; the rotation is three rounds; `boot-stubs` is off by default and one short CI boot turns it
on; `idle-probe` is deleted; the typed look is gated on a line after which the guest waits for the
keys.

## 2. Decisions

### B1 — `boot-stubs` is off by default

Ruled by the user on 2026-12-20, before this spec. The kernel's and PM's `default` lists become
empty; `kernel/build.rs` passes `--features boot-stubs` to the nested PM build when the kernel has
it. A stubs-on boot is `--features boot-stubs`. `--no-default-features` stays valid and now means
nothing. `NR_STUB_PROCS` and `FORK_POOL_BASE` do not move: slots 16–19 are empty in a default boot
and the pool is still 20–31, so **Phase 7 counts 12 fork slots** (chunk 10's question). Giving the
four slots to the pool means making `NR_STUB_PROCS` follow the feature, which the
feature-unification note in
[`build-and-boot.md`](../../conventions/build-and-boot.md#feature-toggles-and-dependency-claims)
says cannot be done on `kernel-shared`; not here.

*Rejected:* finite stubs (A and C exit after a count) — one configuration, but a tuned number in
Phase 2 fixtures and pressure only at the start; stubs on and spinning with a separate stub-free
idle boot — the default boot Phase 7's shell runs in would share the CPU with three spinners.

### B2 — the stub lines get their own marker pair and one short CI boot

`tests/qemu-boot.stubs.expected` holds every line a stubs-on boot prints and a default boot does not
— `[as] stub A`–`D`, the four `[efault]` lines, D's `SYS_KILL` and `SYS_EXIT`, and whatever else the
derivation finds. The list is **derived, not written**: the lines of today's common expected file
that a stub-free full boot reports `MISSING`. `check-boot-log.sh stubs <log>` checks that file, a
`stubs.forbidden` of its own, and the **common forbidden** file — no `FAIL` line and no panic is
legitimate under the stubs either. CI adds a fourth boot: disk root, `--features boot-stubs`, unfed,
untyped, not screen-checked, 180 s (the reboot's figure; the plan measures it).

*Cost, accepted in B1:* no CI boot runs the whole battery under stub pressure. A stubs-on **full**
boot stays a hand-run check, and
[Prologue ordering](../../conventions/servers-and-drivers.md#prologue-ordering) names it as owed by
any change to a server's prologue. Such a boot must pass the common pair but for `[idle] wake ok`.

### B3 — the battery is `userland/battery`, an exec-only boot module

`userland/init/src/main.rs` moves to `userland/battery/src/main.rs` with `git mv`, so its history
follows it; `user.ld` and `build.rs` are copied (the `EFAULT` probe's `UNMAPPED_VA` depends on that
link layout). Package `minixrs-battery`, packed with `EXEC_ONLY_PROC_NR` under the name `battery`,
as `worker` and `bigprog` are. It is not on the root filesystem: chunk 7 owns the rootfs manifest,
and Phase 7's `/etc/rc` line can name a module or a path. The host tests that hold the scripts'
copies move with the file.

A forked child that forks is new: until now only `init` (a boot process) called `PM_FORK`. PM keys
everything on `parent_slot` and reads as generic; the plan's first task proves it before any marker
moves.

### B4 — `init` announces, starts the battery, reaps it, and says so

`init` prints `minix.rs init: hello via VFS write` (kept: PID 1's own first write), forks, the child
`PM_EXEC`s `battery`, and the parent calls `PM_WAIT` until the pid it gets back is the battery's —
other zombies (stub D, on a stubs-on boot) are reaped and ignored. Then one line:

- `minix.rs init: battery ok` when the status carries `BATTERY_PASS`, a positive sentinel the
  battery exits with only after its last child is reaped
  ([Exit-status probes](../../conventions/testing-and-markers.md#exit-status-probes): encode the
  pass);
- `minix.rs init: battery FAIL status=<hex>` otherwise, and `battery FAIL fork rc=` / `exec rc=` for
  the two ways of never starting (a refused exec is reaped as well, so it prints `status=0x4500`
  under the child's `exec rc=` line). Forbidden.

A battery that is **killed while `init` is already blocked in `PM_WAIT`** gets neither line: PM's
kill path makes the zombie without waking a waiting parent, so the wait never returns and the `ok`
line simply never prints. That is PM's gap and
[chunk 8](../../plans/phase-7-prep.md#chunk-8-processes-from-c)'s to close ("a kill wakes a parent
already blocked in `wait`"); until then `status=0x0` is reached only by an `exit(0)` or by a kill
that lands before the wait.

The sentinel means *ran to its end*, not *every probe passed*: a failed probe still prints its own
forbidden line and the battery carries on, as today. Threading a failure count through 2,900 lines
is a rewrite this chunk does not need.

### B5 — `init` parks in `read(0)`

After the verdict `init` loops `read(0)` and discards what it reads. `PM_WAIT` cannot be the park:
with no children it answers `ECHILD` at once, and a loop on that spins and the boot never rests. A
console read parks in VFS until somebody types, which is what a PID 1 with nothing to respawn can
honestly do, and it is the place Phase 7 puts "respawn gettys". Side effect: keyboard echo no longer
stops after 256 unread bytes once the battery is done (6.8 debt 2, in part — on a boot whose battery
finishes).

*Rejected:* `idle_park`'s `SENDREC` of a `NOTIFY_MESSAGE`-typed request PM drops — it leans on PM
not answering an unknown request, which chunk 8 fixes.

### B6 — every line moves once: `minix.rs battery:`

The battery's lines are prefixed `minix.rs battery: `. Twenty-one of the twenty-two required
`minix.rs init:` lines move, with every forbidden `minix.rs init: … FAIL` line and the reboot pair's
two `persist` lines; `hello via VFS write` stays `init`'s. The unprefixed `stdin FAIL`, `hvc0 FAIL`
and `kbd FAIL` are untouched. `feed-console.sh`'s and `screendump.sh`'s copies move in the same
commit as the text. `fbcheck`'s host tests use `minix.rs init:` rows as fixture text, not as copies
of anything; they stay.

### B7 — the rotation is three rounds of four, forked together and reaped together

A round forks `worker`, `hello`, `bigprog` and `fileio` and then waits four times. So the four
overlap **by construction** (M18's proof no longer rests on stub D's zombie), and at most one
`fileio` is alive (the `fileio_pid` guard goes). `ROTATION_ROUNDS = 3`: the first round is each
program's first exec, which every existing marker needs; the second runs every slot a second time
under an advanced endpoint generation, which is the exec-teardown proof a single pass cannot give;
the third reuses a slot that has already been reused once, so the second turn's own teardown is
exercised too (a probe proves as many events as it causes). The battery checks **every** child's
exit status, not only the first `worker`'s, and prints `minix.rs battery: rotation ok rounds=3 n=12`
or a forbidden `rotation FAIL round=<r> pid=<p> status=<hex>`. `exec stack ok` keeps its meaning and
its key, the first `worker`'s pid. A proof child reaped during a round is absorbed as today and the
round waits once more.

Three rounds must also scroll the 37-row screen; the plan measures that and raises the constant if
it does not.

### B8 — the battery's end, and the typed look's gate

After the last round the battery waits for its proof children. When the only child left is the
`read(0)` one it prints `minix.rs battery: kbd wait` and waits again; when that child is reaped it
exits with `BATTERY_PASS`. If the children come back in another order the line is not printed.

`screendump.sh` types once it has seen **both** `minix.rs battery: stdin ok` and `minix.rs battery:
kbd wait`. From then on every console writer but TTY's echo is blocked — the battery in `wait`, the
child in `read(0)`, `init` in `wait` — and stays blocked **until the keys arrive**, on any host, at
any speed. That is the rule the old gate could only approximate: a line the guest prints at a point
it then stays at for longer than the host action takes. The typed look no longer depends on the
stubs, on the prologue's order, or on the length of the leak battery.

The screen has scrolled before the gate, so one dump can carry `typed=yes` and `scrolled=yes`; the
script's stages 6 and 7 are re-read against that in the plan. After the typed row come three rows
(`kbd ok n=14`, nothing from the battery, `init: battery ok`) and then nothing, so later looks see a
still screen.

An **unfed** boot never reaches the gate: both children stay parked, the battery stays in `wait`,
and the boot rests there instead. The reboot is such a boot.

### B9 — `[idle] wake ok` is required, and `idle-probe` is deleted

The line goes in the common expected file. The kernel's `idle-probe` feature, `build.rs`'s refusal
and its `--features` forwarding, and every `cfg` arm and `allow` in the moved file go; so does
`idle.park`. Both proof children now run in the boot that idles (6.5 debt 2, 6.6 debt 9).

**What the line does not prove:** that the boot comes to rest. It is a first occurrence, earned at
the first interrupt wait (§1). The end state is recorded as an observation — the IPC counter's rate
after `init: battery ok` in each full boot — not gated.

### B10 — the battery is not made idempotent

6.4 debt 4 asked for it "if it is cheap". It is not: with no `unlink` the battery cannot restore a
used image, and teaching each probe to accept its own leftovers changes what the probes prove. The
reboot is still judged by `persist gen=1` and stopped. The debt stays, owner unchanged.

### B11 — the boot budget is re-measured and the timeouts follow

A boot that ends its rotation and has no stub C is a different boot: 60 s stub-free reaches every
filesystem marker in the first 0.6 % of its log. The plan measures the fed, typed disk and ramdisk
boots the prescribed way ([`ci.md`](../../conventions/ci.md)) against the merge base and sets the
local figure, CI's three timeouts and `timeout-minutes` from the reading. The floor is host-clock,
not guest: the feeder's settle and gaps, fourteen keys at half a second, the dumper's looks.

### B12 — the fork-slot markers are recomputed from the new fork order

`init` forks the battery into slot 20; the battery's forks are the `read(0)` child (21), the
`/dev/hvc0` child (22) and the first `worker` (23). The required lines become the battery's fork by
`init`, `SYS_EXEC target=20 name=battery`, the worker's fork, exec and exit in slot 23. The plan
checks each against the six-call head carve-outs (seven forks now happen before the first round
ends) and widens a head constant only if a required line falls outside one.

## 3. Verification

| Behaviour                               | Proof                                                                                                                                                                              |
| --------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A forked child can fork, wait and exit  | Task 0, before any marker edit: the moved file run by a stub `init`, stub-free, fed; today's proof lines appear under the old prefix                                               |
| Nothing was lost in the move            | every line of today's common expected file is either in the new common file (renamed or not) or in `stubs.expected`; a script diff of the two sets, recorded                       |
| The marker set is green                 | disk, ramdisk and reboot pass `check-boot-log.sh`; `diff-backends.sh` clean; both screen verdicts and both captures on the two full boots                                          |
| `init` reaps                            | mutation: `init` skips its `PM_WAIT` → `MISSING minix.rs init: battery ok`                                                                                                         |
| The verdict is the status, not the reap | mutation: the battery exits 0 → `FORBIDDEN minix.rs init: battery FAIL`                                                                                                            |
| The rotation checks every round         | mutation: `worker`'s exit status wrong from its second run on (keyed on the round, in the battery's check) → `FORBIDDEN … rotation FAIL round=2`                                   |
| The four overlap                        | mutation: reap after each fork → the record says what moved; if nothing does, an honest row, and M18's overlap is held by reading the fork order                                   |
| The boot idles                          | `[idle] wake ok` required and observed on all three boots; I14's two idle-path mutations re-run on the default boot                                                                |
| `init` parks without spinning           | the IPC counter's rate after `init: battery ok`, recorded for both full boots; mutation: park loops on `PM_WAIT` instead → the rate, recorded                                      |
| The typed look holds without stubs      | `typed=yes` and `scrolled=yes` on both full boots; 6.7's mutation 7 and chunk 4's mutation 9 re-run                                                                                |
| The gate is structural                  | a boot with `SCREENDUMP` typing delayed 60 s after the gate still gives `typed=yes`                                                                                                |
| The stub lines still bite               | the stubs boot passes `check-boot-log.sh stubs`; chunk 4's mutation 7 (a `-D` define renamed) still fails the build with `--features boot-stubs`; one stub-line mutation `MISSING` |
| A stubs-on full boot still works        | one hand-run fed, typed `--features boot-stubs` disk boot: the common pair passes but for `[idle] wake ok`                                                                         |
| The forbidden list is still whole       | `tools/derive-fail-markers.sh` prints nothing                                                                                                                                      |
| Both feature sets lint                  | `clippy` default and `--features boot-stubs`, `-D warnings`; CI's stub-free step becomes the stubs-on one                                                                          |
| The scripts' copies match               | the moved host tests pass against the renamed text; `cargo test -p minixrs-battery`                                                                                                |

Every other run-locally gate of [`ci.md`](../../conventions/ci.md), and the whole-branch stale-claim
sweep for `init:`, `idle-probe`, `--no-default-features`, "stub-free" and "rotation".

## 4. Documentation owed in the same PR

- [`testing-and-markers.md`](../../conventions/testing-and-markers.md): the marker pairs (five now),
  the six host-helped lines' new text, the fork-slot bullet, the typed look (gate, "needs a stubs-on
  boot" removed), the mutation recipes that say "stub-free".
- [`build-and-boot.md`](../../conventions/build-and-boot.md): the boot commands, the budget, the
  idle-probe recipe (deleted), the feature-toggle section.
- [`servers-and-drivers.md`](../../conventions/servers-and-drivers.md): "init: PID 1" rewritten, a
  battery section, Prologue ordering's stubs-on rule.
- [`ci.md`](../../conventions/ci.md): four boots, the timeouts, the clippy step.
- `book/src/build.md`, `book/src/drivers/overview.md`, and any chapter that describes `init`.
- `docs/plan.md`, `phase-7-prep.md` (box checked, outcome and rulings), the Phase 6 debt list (four
  debts struck).
- `tools/screendump.sh`'s and `tools/feed-console.sh`'s headers.

## 5. Rulings to check

| #   | Ruling                                                                           | If wrong                                                                                                              |
| --- | -------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| B1  | Stubs off by default; 12 fork slots for Phase 7 (ruled 2026-12-20)               | Flip two `default` lists back and return the stub lines to the common file; the stubs pair makes that a file move     |
| B2  | The stubs boot is short and checked against its own pair plus common forbidden   | A regression only stub pressure shows reaches `main`; lengthen that one boot and check it against the common pair too |
| B3  | The battery is a boot module, not a rootfs file                                  | `/etc/rc` cannot name it by path until someone installs it; one manifest line after chunk 7                           |
| B4  | The battery's status means "ran to its end", not "every probe passed"            | `init: battery ok` beside a forbidden line reads oddly; the forbidden line still fails the boot                       |
| B5  | `init` parks in `read(0)` and eats console input after the battery               | A hand-run boot cannot type at anything else once the battery ends — nothing else reads; Phase 7 replaces the loop    |
| B6  | Twenty-one lines are renamed in this PR                                          | A rename is a `sed` across the marker files, two scripts and the docs; cheap now, a flag day later                    |
| B7  | Three rounds, four at once, every status checked                                 | Too few rounds to show a slow leak the endless rotation would have; the constant is one line and the budget is ample  |
| B8  | The typed look is gated on `kbd wait`, and the battery cannot finish unfed       | An unfed boot holds three fork slots for good, as it holds two today                                                  |
| B9  | `[idle] wake ok` is required though it proves the idle path, not the boot's rest | A boot that spins at its end passes; the recorded IPC rate is the only evidence, and a gate on it is a CI step later  |
| B10 | No idempotent battery; 6.4 debt 4 stays                                          | The reboot stays at 7 lines until `unlink` exists                                                                     |
| B11 | Timeouts are set by the plan's measurement, not here                             | None — the spec commits to a method, and the figures are reported with the rulings                                    |

## 6. Out of scope

`/etc/rc`, a shell, any new syscall or PM request; the battery on the root filesystem; moving the
stubs' proofs into the battery so the stubs can be deleted (worth chunk 10's attention: stub A's
bad-pointer `SENDREC`s and stub D's fault are things a battery child could do); the fork pool's
size; lowering the reboot's or the Miri job's limits.

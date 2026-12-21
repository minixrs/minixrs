# Pre-Phase-7 chunk 6 — the proof battery out of `init`; the default boot idles

**Status:** approved 2026-12-20; amended the same day with what implementation found — the decisions
below read as built, and [§7](#7-corrections-found-in-implementation) lists what changed. **Phase
file:**
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles).
**Branch:** `chore/phase-7-prep-chunk-6`.

**Goal:** Phase 7 can replace `init` without blacking out the boot markers, and the default boot
comes to rest: `init` becomes a PID 1 that starts one program and reaps it, the proofs move to that
program, its fork rotation ends, the demo stubs leave the default boot, and `[idle] wake ok` is a
required marker.

**Debts paid** (by [the Phase 6 list](../../plans/phase-6-virtio.md#open-debts-at-phase-6s-close)'s
slice-and-number): 6.1's idle debt (I14) with 6.5 debt 2 and 6.6 debt 9, which are one entry of that
list; and 6.8 debt 7. **Paid in part:** 6.8 debt 2 (B5). **Not paid:** 6.4 debt 4 (B10).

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

**What changes.** A new program, `battery`, holds every proof; `init` shrinks from 2,922 lines to
490 — about 210 of code, the rest its doc comments and a 113-line host-test module; the rotation is
three rounds; `boot-stubs` is off by default and one short CI boot turns it on; `idle-probe` is
deleted; the typed look is gated on a line after which the guest waits for the keys.

## 2. Decisions

### B1 — `boot-stubs` is off by default

Ruled by the user on 2026-12-20, before this spec. The kernel's and PM's `default` lists become
empty; `kernel/build.rs` passes `--features boot-stubs` to the nested PM build when the kernel has
it. A stubs-on boot is `--features boot-stubs`. `--no-default-features` stays valid and now means
nothing. In PM the feature is read in one place and passed on as a **runtime flag** — `mproc::seed`
calls `seed_in(t, cfg!(feature = "boot-stubs"))` — so the seeding loop is compiled in both
configurations and PM's host tests, which borrow a seeded stub as their ordinary user process, run
whichever way the crate was built (a bare `cfg` on the loop failed seven of them). `NR_STUB_PROCS`
and `FORK_POOL_BASE` do not move: slots 16–19 are empty in a default boot and the pool is still
20–31, so **Phase 7 counts 12 fork slots** (chunk 10's question). Giving the four slots to the pool
means making `NR_STUB_PROCS` follow the feature, which the feature-unification note in
[`build-and-boot.md`](../../conventions/build-and-boot.md#feature-toggles-and-dependency-claims)
says cannot be done on `kernel-shared`; not here.

*Rejected:* finite stubs (A and C exit after a count) — one configuration, but a tuned number in
Phase 2 fixtures and pressure only at the start; stubs on and spinning with a separate stub-free
idle boot — the default boot Phase 7's shell runs in would share the CPU with three spinners.

### B2 — the stub lines get their own marker pair and one short CI boot

`tests/qemu-boot.stubs.expected` holds every line a stubs-on boot prints and a default boot does not
— **eleven**: the four `[as] stub A`–`D` lines; stub D's `[pf] proc=D far=`, `SYS_KILL` and
`SYS_EXIT`; and stub A's two `[efault]` and two `[efault deliver]` lines. The list is **derived, not
written**: the lines of the common expected file as it stood before this chunk that a stub-free full
boot reports `MISSING` and a stubs-on boot prints. `check-boot-log.sh stubs <log>` checks that file,
a `stubs.forbidden` of its own — one line, **`[idle] wake ok`**, which a boot with three spinning
stubs must never print — and the **common forbidden** file — no `FAIL` line and no panic is
legitimate under the stubs either. CI adds a fourth boot: disk root, `--features boot-stubs`, unfed,
untyped, not screen-checked, **90 s** (B11: the last of the eleven is printed about 8 s after
launch).

*Cost, accepted in B1:* no CI boot runs the whole battery under stub pressure. A stubs-on **full**
boot stays a hand-run check, and
[Prologue ordering](../../conventions/servers-and-drivers.md#prologue-ordering) names it as owed by
any change to a server's prologue. Such a boot must pass the common pair but for `[idle] wake ok`,
and the stubs pair whole.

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

- `minix.rs init: battery ok` when the status carries `BATTERY_PASS` (`0x42`, in
  `kernel-shared::execstack`), a positive sentinel the battery exits with only after its last child
  is reaped — and never after a round it abandoned (B7, B8)
  ([Exit-status probes](../../conventions/testing-and-markers.md#exit-status-probes): encode the
  pass);
- `minix.rs init: battery FAIL status=0x<hex>` otherwise, the whole status in hex — `0x0` an
  `exit(0)` or a kill that landed before the wait, `0x100` a battery that ended without reaping
  every child it forked — and `battery FAIL fork rc=-<N>` / `exec rc=-<N>` for the two ways of never
  starting. A refused exec is two lines: the forked child prints `exec rc=`, exits `0x45`, and the
  parent's reap prints `status=0x4500` under it. Forbidden, all of them, by one substring.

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
exercised too (a probe proves as many events as it causes).

The battery checks **every** child's exit status, not only the first `worker`'s: `worker` exits
`0x5A` (`EXEC_STACK_PROBE_PASS`), the other three 0 — and `0x5A` is accepted from `hello` and
`fileio` as well, because a build with no C toolchain packs `worker` under their names. It prints
`minix.rs battery: rotation ok rounds=3 n=12`, or a forbidden line for each thing that went wrong,
as it happens: `rotation FAIL round=<r> pid=<p> status=0x<hex>` for a wrong status, `rotation FAIL
round=<r> fork|exec|wait rc=-<N>` for a refused fork, a refused exec (printed by the forked child,
which then exits `0x45`) or a failed wait. `exec stack ok` keeps its meaning and its key, the first
`worker`'s pid. A refused exec of that first worker is therefore **three** lines — the child's `exec
rc=`, `exec stack FAIL no-exec`, and the parent's `status=0x4500` — and of any other child two. A
proof child reaped during a round is absorbed as today and the round waits once more. A round whose
`wait` fails is **abandoned** — its children left to whichever later `wait` returns them — and that
changes how the battery ends (B8).

**The overlap is asserted by three slot lines**, required of every full boot: `[ksys SYS_FORK]
parent=b nr=20 child_nr=24`, `… child_nr=25` and `[ksys SYS_EXEC] target=26 name=fileio`. They were
added because the mutation that reaps each child before forking the next moved no other marker (§3).
What they say is that the round's four were forked before any was reaped — a zombie holds its slot —
not that they ran at once.

Three rounds also scroll the 37-row screen with room to spare: some eight hundred console rows are
written before the typed look's gate on a musl boot, and the `worker`-fallback build, which prints
none of the C programs' lines, still gives `scrolled=yes` at the first look.

### B8 — the battery's end, and the typed look's gate

After the last round the battery waits for its proof children. When the only child left is the
`read(0)` one it prints `minix.rs battery: kbd wait` and waits again; when that child is reaped it
exits with `BATTERY_PASS`. If the children come back in another order the line is not printed.

**After an abandoned round** (B7) neither happens: `kbd wait` is withheld, because that round's
children may still be alive and writing and the line promises a silent console; and the battery
never exits with `BATTERY_PASS`, because that status says every child was reaped. While the
`read(0)` child is alive the battery stays blocked behind it; once no proof child is left to wait
for it exits with status 1, and `init` prints `battery FAIL status=0x100`. A failed `wait` at the
end prints `end FAIL wait rc=-<N>` (forbidden) and exits the same way.

`screendump.sh` types once it has seen **both** `minix.rs battery: stdin ok` and `minix.rs battery:
kbd wait`. From then on every console writer but TTY's echo is blocked — the battery in `wait`, the
child in `read(0)`, `init` in `wait` — and stays blocked **until the keys arrive**, on any host, at
any speed. That is the rule the old gate could only approximate: a line the guest prints at a point
it then stays at for longer than the host action takes. The typed look no longer depends on the
stubs, on the prologue's order, or on the length of the leak battery.

The screen has scrolled before the gate, so one dump normally carries `typed=yes` and `scrolled=yes`
and the script exits 0 at its typed look (stage 6); its later looks (stage 7) run only if that dump
was of an unscrolled screen. After the typed row come two rows (`kbd ok n=14`, `init: battery ok`)
and then nothing, so later looks see a still screen — which is why the script **fails at once** on
two looks that both find the screen unscrolled after `init: battery ok`, instead of polling to its
ceiling.

An **unfed** boot never reaches the gate: both children stay parked, the battery stays in `wait`,
and the boot rests there instead. The reboot is such a boot. **What the two host scripts are worth,
counted:** a fed boot without the dumper loses exactly four required lines, and an unfed one exactly
eight; the lists, and how to read a log that lacks them, are under
[Markers](../../conventions/testing-and-markers.md#markers).

### B9 — `[idle] wake ok` is required, and `idle-probe` is deleted

The line goes in the common expected file, so it is **required of the two full boots** — the reboot
prints it too, but is checked against its own pair, which does not carry it — and in
`stubs.forbidden`, so it is **forbidden on the stubs boot** (B2). The kernel's `idle-probe` feature,
`build.rs`'s refusal and its `--features` forwarding, and every `cfg` arm and `allow` in the moved
file go; so does `idle.park`. Both proof children now run in the boot that idles (6.5 debt 2, 6.6
debt 9).

**What the line does not prove:** that the boot comes to rest. It is a first occurrence, earned at
the first interrupt wait (§1). The end state is recorded as an observation — the IPC counter's rate
after `init: battery ok` in each full boot — not gated.

### B10 — the battery is not made idempotent

6.4 debt 4 asked for it "if it is cheap". It is not: with no `unlink` the battery cannot restore a
used image, and teaching each probe to accept its own leftovers changes what the probes prove. The
reboot is still judged by `persist gen=1` and stopped. The debt stays, owner unchanged.

### B11 — the boot budget is re-measured and the timeouts follow

A boot that ends its rotation and has no stub C is a different boot, and it needed a different
**method**. The byte fraction [`ci.md`](../../conventions/ci.md) prescribed is a time only while the
log keeps growing; a boot that comes to rest stops writing, and its last required marker sits at
97–99 % of the log whatever the timeout was. So the budget is read in **wall-clock seconds** from
the start of `cargo run`, everything pre-built, by sampling the log's size and noting when it first
holds the marker — musl flavour, each boot read twice, and the merge base read the same way on the
same machine.

The readings (2026-12-20, dev machine): the full boots' last required marker, `minix.rs init:
battery ok`, at 24.5 and 24.7 s (disk) and 24.2 and 24.4 s (ramdisk); the reboot's `persist gen=1`
at 8.0 s; the stubs boot's last line at 8.3 and 8.5 s; the merge base's disk boot at 394 s. About 8
s of every boot is cargo, `mkimage`, QEMU, the firmware and Limine before the kernel's banner, and
most of the rest of a full boot is the host's clock too — the feeder's settles and gaps, fourteen
keys at half a second; the guest's own work up to `rotation ok` is about half a second.

**Four timeouts follow**: locally a full boot is given 60 s (600 before); CI gives the two full
boots 180 s each (1200), the reboot 90 s (180) and the new stubs boot 90 s, with
`FEED_CONSOLE_CEILING` 280 (the timeout plus 100, as before) and the job's `timeout-minutes` 60
(90). 180 s is about 7x the local reading and 90 s about 11x. **None of the four has been read on
the CI runner**; the first run's reading is owed.

### B12 — the fork-slot markers are recomputed from the new fork order

`init` forks the battery into slot 20; the battery's forks are the `read(0)` child (21), the
`/dev/hvc0` child (22) and then the first round's four — `worker` (23), `hello` (24), `bigprog` (25)
and `fileio` (26). **Ten lines** are required: six forks (`parent=i … child_nr=20`, then `parent=b …
child_nr=` 21 to 25), three execs (`target=20 name=battery`, `target=23 name=worker`, `target=26
name=fileio`) and the first worker's exit in slot 23 — seven for the fork order and three (B7) for
the round's shape.

Each sits inside its trace's six-call head, so **no head constant moved** — with these margins: the
six forks are the whole `SYS_FORK` head (`fileio`'s, the seventh, is untraced, which is why its slot
is asserted by its exec); the three execs are the first, second and fifth successful ones; and the
worker's exit is the second of the boot in every log read but the fifth at worst on a default boot
and the sixth on a stubs-on one. The rule that follows — a fork or an early-exiting child added
before the rotation owes a raised head constant — is in
[`testing-and-markers.md`](../../conventions/testing-and-markers.md#markers).

## 3. Verification

| Behaviour                               | Proof                                                                                                                                                                                                                                                                                        |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A forked child can fork, wait and exit  | Task 0, before any marker edit: the moved file run by a stub `init`, stub-free, fed; today's proof lines appear under the old prefix                                                                                                                                                         |
| Nothing was lost in the move            | every line of today's common expected file is either in the new common file (renamed or not) or in `stubs.expected`; a script diff of the two sets, recorded                                                                                                                                 |
| The marker set is green                 | disk, ramdisk, reboot and stubs boots pass `check-boot-log.sh` (272, 272, 7 and 125 checks); `diff-backends.sh` clean; both screen verdicts and both captures on the two full boots; the three-boot flavour matrix of [`ci.md`](../../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage) |
| `init` reaps                            | mutation: `init` skips its `PM_WAIT` → `MISSING minix.rs init: battery ok` — and four more, since `init`'s park then eats the feeder's probe                                                                                                                                                 |
| The verdict is the status, not the reap | mutation: the battery exits 0 → `FORBIDDEN minix.rs init: battery FAIL`                                                                                                                                                                                                                      |
| The rotation checks every round         | mutation: `worker`'s exit status wrong from its second run on (keyed on the round, in the battery's check) → `FORBIDDEN … rotation FAIL round=2`                                                                                                                                             |
| The four overlap                        | mutation: reap after each fork → **nothing moved** as the files then stood, so three slot lines were added (B7); against them the same log is `MISSING` all three                                                                                                                            |
| The boot idles                          | `[idle] wake ok` required and observed on both full boots (the reboot prints it; its pair does not carry it) and forbidden on the stubs boot; I14's two idle-path mutations re-run — one loses the line, one does not                                                                        |
| `init` parks without spinning           | the IPC counter's rate after `init: battery ok`, recorded; mutation: park loops on `PM_WAIT` instead → **no check fails**, only the rate shows it (rest is not gated)                                                                                                                        |
| The typed look holds without stubs      | `typed=yes` and `scrolled=yes` on both full boots; 6.7's mutation 7 and chunk 4's mutation 9 re-run                                                                                                                                                                                          |
| The gate is structural                  | a boot with `SCREENDUMP` typing delayed 60 s after the gate still gives `typed=yes`                                                                                                                                                                                                          |
| The stub lines still bite               | the stubs boot passes `check-boot-log.sh stubs`; chunk 4's mutation 7 (a `-D` define renamed) still fails the build with `--features boot-stubs`; one stub-line mutation `MISSING`                                                                                                           |
| A stubs-on full boot still works        | one hand-run fed, typed `--features boot-stubs` disk boot: the common pair passes but for `[idle] wake ok`                                                                                                                                                                                   |
| The forbidden list is still whole       | `tools/derive-fail-markers.sh` prints nothing                                                                                                                                                                                                                                                |
| Both feature sets lint                  | `clippy` default and `--features boot-stubs`, `-D warnings`; CI's stub-free step becomes the stubs-on one                                                                                                                                                                                    |
| The scripts' copies match               | the moved host tests pass against the renamed text; `cargo test -p minixrs-battery -p minixrs-init`                                                                                                                                                                                          |
| A child killed under a waiting parent   | **no proof, and no line**: PM's kill path wakes no parent already in `wait`, so a killed battery or rotation child is a missing `ok` line, not a `FAIL` (B4; chunk 8 owns the fix)                                                                                                           |

Every other run-locally gate of [`ci.md`](../../conventions/ci.md), and the whole-branch stale-claim
sweep for `init:`, `idle-probe`, `--no-default-features`, "stub-free" and "rotation". What each row
was observed to do — every mutation, with the lines it moved — is the table in
[the chunk's record](../../plans/phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles).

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
- `docs/plan.md`, `phase-7-prep.md` (box checked, outcome and rulings), the Phase 6 debt list: two
  entries struck (6.1's idle debt with 6.5 debt 2 / 6.6 debt 9, and 6.8 debt 7), one marked paid in
  part (6.8 debt 2), one marked looked at and kept (6.4 debt 4).
- `CHANGELOG.md`: the new public constant, `kernel-shared`'s `execstack::BATTERY_PASS`.
- `tools/screendump.sh`'s and `tools/feed-console.sh`'s headers.

## 5. Rulings to check

| #   | Ruling                                                                                           | If wrong                                                                                                                 |
| --- | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------ |
| B1  | Stubs off by default; 12 fork slots for Phase 7 (ruled 2026-12-20)                               | Flip two `default` lists back and return the stub lines to the common file; the stubs pair makes that a file move        |
| B2  | The stubs boot is short (90 s) and checked against its own pair plus common forbidden            | A regression only stub pressure shows reaches `main`; lengthen that one boot and check it against the common pair too    |
| B3  | The battery is a boot module, not a rootfs file                                                  | `/etc/rc` cannot name it by path until someone installs it; one manifest line after chunk 7                              |
| B4  | The battery's status means "ran to its end, every child reaped", not "every probe passed"        | `init: battery ok` beside a forbidden line reads oddly; the forbidden line still fails the boot                          |
| B5  | `init` parks in `read(0)` and eats console input after the battery                               | A hand-run boot cannot type at anything else once the battery ends — nothing else reads; Phase 7 replaces the loop       |
| B6  | Twenty-one lines are renamed in this PR                                                          | A rename is a `sed` across the marker files, two scripts and the docs; cheap now, a flag day later                       |
| B7  | Three rounds, four at once, every status checked (`0x5A` accepted from the C programs)           | Too few rounds to show a slow leak the endless rotation would have; the constant is one line and the budget is ample     |
| B8  | The typed look is gated on `kbd wait`, and the battery cannot finish unfed                       | An unfed boot holds three fork slots for good, as it holds two today                                                     |
| B9  | `[idle] wake ok` is required though it proves the idle path, not the boot's rest                 | A boot that spins at its end passes; the recorded IPC rate is the only evidence, and a gate on it is a CI step later     |
| B10 | No idempotent battery; 6.4 debt 4 stays                                                          | The reboot stays at 7 lines until `unlink` exists                                                                        |
| B11 | Timeouts are set from local wall-clock readings alone: 60 s locally, 180 / 90 / 180 / 90 s in CI | Too low: red runs with the tail of the markers missing; too high: minutes per run. The runner's first reading settles it |
| B12 | The trace heads stay at six, with no margin for another fork                                     | The next fork added before the rotation makes `child_nr=25` `MISSING`; the fix is one constant                           |

## 6. Out of scope

`/etc/rc`, a shell, any new syscall or PM request; the battery on the root filesystem; moving the
stubs' proofs into the battery so the stubs can be deleted (worth chunk 10's attention: stub A's
bad-pointer `SENDREC`s and stub D's fault are things a battery child could do); the fork pool's
size; lowering the reboot's or the Miri job's limits.

## 7. Corrections found in implementation

The decisions above have been rewritten to say what was built; this is the list of what moved.

- **The stubs pair is eleven lines, not ten, and its boot 90 s, not 180** (B2). The derivation found
  `[pf] proc=D far=`, which the spec's sketch left out. All eleven are printed about 8 s after
  launch, so the boot was given the reboot's new figure, not its old one. `[idle] wake ok` is
  forbidden there, which B2 did not say.
- **`init` is 490 lines, not "about a hundred"** (§1). The code is about 210; the rest is doc
  comments and seven host tests. The estimate counted statements.
- **PM's stub seeding became a runtime flag** (B1). Emptying the `default` list alone failed seven
  of PM's host tests, which use a seeded stub as their user process; `seed_in(t, stubs)` keeps both
  arms compiled and tested.
- **A kill under a waiting parent is silence** (B4, §3). The spec's "`battery FAIL status=`
  otherwise" assumed every death is reaped. PM's kill path wakes no parent that is already in
  `wait`, so a battery killed under `init`'s wait, or a rotation child under the battery's, prints
  nothing. PM was not changed; chunk 8's scope names the fix.
- **A refused exec exits `0x45` and is reported more than once** (B4, B7): two lines for the battery
  under `init`, three for the rotation's first worker, whose `exec stack FAIL no-exec` joins the
  child's and the parent's.
- **`0x5A` is accepted from `hello` and `fileio`** (B7), for the build that packs `worker` under
  their names. The flavour matrix confirmed it is needed and sufficient: the fallback row prints
  `rotation ok` and loses only the C programs' sixteen lines.
- **The overlap mutation moved nothing, and three slot lines were added for it** (B7, B12, §3).
  Seven fork-cycle lines became ten.
- **The trace heads have less room than B12 implied.** It asked only whether each line falls inside
  a head. The six asserted forks *are* the fork head, and the first worker's exit can be the sixth
  of a stubs-on boot. No constant moved; the rule for whoever adds a fork is written down instead.
- **An abandoned round changes the end** (B8): `kbd wait` is withheld, and — found by the
  whole-branch review — the battery must not exit `BATTERY_PASS` then, which the first cut allowed
  when no proof child was left.
- **`screendump.sh` fails early** (B8): two unscrolled looks after `init: battery ok` end the
  script, since nothing will scroll the screen after that line.
- **The budget's method changed, not just its figures** (B11): wall-clock seconds, because a boot at
  rest makes a byte fraction meaningless. Four timeouts, not three.
- **`[idle] wake ok` is required of two boots, not three** (B9, §3): the reboot's pair does not
  carry it.
- **Rest is not gated** (B9, §3). The `PM_WAIT`-loop mutation of `init`'s park fails no check; only
  the recorded IPC rate shows it.
- **The debts** (§4): two entries of the Phase 6 list struck, covering four numbered debts; 6.8 debt
  2 paid in part, which the spec listed only as a side effect of B5; 6.4 debt 4 kept, as B10 ruled.

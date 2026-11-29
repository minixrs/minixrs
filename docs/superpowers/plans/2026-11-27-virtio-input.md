# Slice 6.8 — `virtio-input` keyboard — Implementation Plan

**Goal:** a key pressed on a virtio keyboard becomes a byte from `read(0)` and a character on the
screen: `vinput` → `NOTIFY` → TTY's `CDEV_READ` pull → keymap → input ring → VFS's parked read, with
TTY echoing it on the way.

**Spec:**
[`../specs/2026-11-27-virtio-input-design.md`](../specs/2026-11-27-virtio-input-design.md),
decisions `K1…K17`, under the phase decisions `H1…H12` of
[`../../plans/phase-6-virtio.md`](../../plans/phase-6-virtio.md), 6.5's `R1…R12`, 6.6's `C1…C14` and
6.7's `F1…F13`. Where this plan and the spec disagree, **the spec wins** and the plan gets
corrected.

## Global Constraints

- **Branch `feature/6.8-virtio-input`.** Every commit `--signoff`ed and GPG-signed; never
  `--no-gpg-sign`, never `--no-verify`. **No push, no PR, no CI trigger.** Commit with an explicit
  pathspec.
- **SPDX header** first in every new `.rs` file.
- **No ABI value moves** (D8, K16). The generated C headers are diffed against `origin/main` and
  must be byte-identical.
- **No kernel change** beyond the archive row in `kernel/build.rs`. If a task finds one is needed,
  that is a finding: it goes in the ledger and to the user before any kernel code.
- **Nothing new on the PL011 path** (K17): `drivers/tty/src/irq.rs` and `pl011.rs` are not edited,
  and the `HARDWARE` arm of TTY's loop changes only where a shared helper is factored out of it.
- **No polling** (I12): `vinput` blocks in `receive` between messages; TTY's pull is driven by a
  notification and ends at `EAGAIN`.
- **`unsafe` in `virtio-input`:** the two `driver-rt` constructors in `main.rs` and nothing else.
  New `unsafe` in `driver-rt` is the byte-wide MMIO accessors only, each with a `SAFETY` comment.
- **Overflow-safe arithmetic** for every offset and length derived from a request or the device.
- **Boots.** `$S` is the session scratch directory. Build first, then run fed with the dumper beside
  it, exactly as [`build-and-boot.md`](../../conventions/build-and-boot.md) gives the command. One
  boot at a time; nobody edits a `.rs` file while one runs. Iterate stub-free, judging by the
  specific marker, and mutation-test stub-free wherever the marker is a serial line — with the probe
  typed at the fed boot for any line a key causes. **The typed look is the exception** (corrected at
  Task 6; spec K13): a stub-free console is never quiet, so `typed=yes` needs a fed stubs-on boot
  with the real dumper beside it, and a mutation judged by the screen — mutation 7 — is run that
  way. Read `check-boot-log.sh`'s whole output; apply the starved-boot check before believing a
  missing marker.
- **Mutation discipline** per
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing).
- **Counts in markers come from constants**, never typed into a driver.
- **Markdown** wraps at 100; `~/.dprint/bin/dprint fmt` + `check` and `python3
  tools/check-md-links.py` on anything edited.

## Marker text (the kernel's lines are read from Task 0's boot, not derived)

```text
[virtio] slot=16 pa=<…> id=18 ver=2 drv=vinput    kernel probe (exact text from Task 0 / Task 4)
[diag vinput] virtio ok features=0x100000000 evq=<n> slot=16 name=<ID_NAME>
[diag vinput] no device                           forbidden
[diag vinput] virtio FAIL step=<step> …           forbidden (substring `[diag vinput] virtio FAIL`)
[diag vinput] key ok code=<code>                  first EV_KEY that decodes to a record; fed boots
[diag tty] kbd ok n=<bytes>                       first successful pull; fed boots
[diag tty] kbd FAIL pull rc=<rc>                  forbidden (substring `[diag tty] kbd FAIL`)
[diag vfs] kbd.deny ok                            CDEV_READ to vinput from VFS answered EPERM
[diag vfs] kbd.deny FAIL rc=<rc>                  forbidden (substring `kbd.deny FAIL`)
Minix.rs kbd!                                     the screen row `--typed` requires (the echo alone)
minix.rs init: kbd ok n=<KBD_PROBE.len()>         fed boots
minix.rs init: kbd FAIL …                         forbidden (substring `kbd FAIL`)
fbcheck: ok … typed=yes                           host verdict, both full boots
```

`KBD_PROBE` is `Minix.rs kbd!\n` (14 bytes); it lives once in `userland/init`, and a host test there
compares it with the string `tools/screendump.sh` holds. The forbidden substrings are checked, each,
to match its own line and no required one: `kbd FAIL` is a substring of `[diag tty] kbd FAIL` but of
no `ok` line.

## Review Focus

1. **A refused copy consumes nothing** in `vinput`: peek, `SYS_SAFECOPY`, then consume — pinned by
   `events.rs` host tests of peek/consume and, since `d44a6f6`, by `events::deliver`, which holds
   the three steps in that order, and its test
   `a_refused_copy_consumes_nothing_and_the_next_delivery_repeats_it`. (As first written this item
   named a reading of `do_read`; mutation 11 showed the reading was all that held the order.) That
   `do_read` calls `deliver` at all is still read, not tested.
2. **Whole records only.** `min(want, buffered)` rounded down to a multiple of 4; a non-zero request
   under 4 is `EINVAL`; verify the rounding by hand at 0, 3, 4, 5, 255, 256 — `events.rs` tests.
3. **Record ring wrap and overflow**: drop-newest, counted, order preserved — `events.rs` tests.
4. **A used element that is not exactly 8 bytes breaks the device** rather than being re-posted —
   `events.rs` decode tests; mutation 1's neighbour.
5. **Ack before the walk, re-arm after it, notify after the re-arm** — read `on_interrupt` against
   `driver-rt`'s crate docs; mutation 2.
6. **Byte-wide config access never touches a neighbouring byte**, and `select`/`subsel` are written
   before `size` is read, inside one generation-checked attempt — `driver-rt` mock-transport tests.
7. **The kind verdict** over the three `size` answers, including a bitmap of all zeroes with a
   non-zero `size` — `bringup.rs` tests.
8. **The source gate comes before everything else** in `vinput`'s dispatch, including the minor
   check, so a foreign caller learns nothing — `kbd.deny ok`; mutation 8.
9. **TTY's pull ends only at `EAGAIN` or an error**, revokes its grant on every path, and never
   leaves a grant live across iterations — read the arm; mutation 4. (A revoke that itself fails is
   the one exception, and it ends the keyboard with `kbd FAIL revoke`.)
10. **TTY never answers `vinput`**: the non-notification drop sits ahead of the request dispatch and
    ahead of the `notify_probed` probe — read the loop.
11. **Keymap**: Caps Lock xor Shift for letters only; Ctrl masks; either Shift's release does not
    clear the other's hold; an unmapped code yields nothing in every modifier state — `keymap`
    tests; mutation 6.
12. **Echo is of accepted keyboard bytes only**: a byte the ring dropped is not echoed, and the
    serial arm calls no echo — host test of the rule; grep of the `HARDWARE` arm; mutation 7.
13. **`--typed` is exact**: a row with one letter missing, one extra, or the text at a column offset
    fails; trailing blanks pass — `fbcheck` tests.
14. **`send-key` JSON**: shift combos, the qcode for every character of the probe, and a character
    with no qcode refused rather than skipped — `qmp.rs` tests.
15. **Stale claims**: TTY's "Nothing sends TTY one today; slice 6.8's keyboard driver will", the
    `config_read_raw` "do not exist yet" comments, `qemu-run.sh`'s "planned for buses 16 (input)",
    6.6's "copied on purpose" comments on `cookie_ok`/`reply`, and every "no echo" claim in
    `drivers/tty`, `book/` and `docs/conventions/`.

## Tasks

### Task 0: Measure first (K15)

The device attached through `qemu-run.sh`'s pass-through arguments; throwaway probes never
committed. The five items of spec §1. Results in the ledger; a finding that contradicts the spec
rewrites the spec before Task 1.

### Task 1: `driver-rt` — byte-wide config access; `cookie_ok` and `reply` get one home (K4, K5)

Files: `drivers/driver-rt/src/{transport,mmio,lib}.rs`, `drivers/virtio-blk/src/main.rs`,
`drivers/virtio-console/src/main.rs` (+ wherever `cookie_ok` lives in each). Tests first: mock
transport tests for `config_read_u8` / `config_write_u8` (Review Focus 6). Two commits: the config
accessors; the helper move. Proof: `cargo test -p minixrs-driver-rt`, `cargo miri test -p
minixrs-driver-rt`, a stub-free boot with `vblk` and `vcon` verdicts unchanged.

### Task 2: `kernel-shared` — `KeyEvent`, `CDEV_MINOR_KBD` (K6, K16)

Files: `kernel-shared/src/input.rs` (new), `lib.rs`, `callnr.rs`. Tests first: encode/decode round
trip, record size, the minor's per-driver-namespace test grown. Proof: `cargo test -p
minixrs-kernel-shared`; generated headers byte-identical to `origin/main`.

### Task 3: the driver's pure half (K3, K4, K6)

Files: `drivers/virtio-input/{Cargo.toml,src/bringup.rs,src/events.rs}`, a `main.rs` that is enough
to host the tests, the workspace `Cargo.toml`. Tests first: Review Focus 1–4 and 7.

### Task 4: the driver, packed and attached (K1–K6, K11)

Files: `drivers/virtio-input/{src/main.rs,build.rs,user.ld}`, `kernel/build.rs`,
`tools/qemu-run.sh`, `servers/vfs` (the `kbd.deny` prologue probe), the marker files. Failing check
first: the `virtio ok` and `kbd.deny ok` lines added to `tests/qemu-boot.expected` before the driver
exists. Proof: a stub-free boot showing the kernel's assignment line, `virtio ok`, `kbd.deny ok`; by
hand, a `send-key` over QMP showing `key ok`.

### Task 5: TTY — keymap, echo rule, the keyboard arm (K7–K10)

Files: `drivers/tty/src/{keymap.rs (lib),lib.rs,input.rs,main.rs}`, `drivers/tty/Cargo.toml` if the
grant pool needs a dependency. Tests first: Review Focus 11 and 12. Proof: host tests; a stub-free
boot with a hand-sent `send-key` showing `[diag tty] kbd ok` and the character on a `screendump`.

### Task 6: the proofs — init's second line, `fbcheck type` and `--typed`, the dumper (K12, K13)

Files: `userland/init/src/main.rs`, `tools/fbcheck/src/{main,qmp,check}.rs`, `tools/screendump.sh`,
the marker files. Tests first: Review Focus 13 and 14; init's host test tying its strings to the
script's. Proof: a fed **stubs-on** boot with `kbd ok n=14` and `typed=yes`, then `scrolled=yes`
(corrected: a stub-free console is never quiet enough for a typed row — spec K13).

### Task 7: CI

Files: `.github/workflows/ci.yml` (nothing new to build if `fbcheck` is already prebuilt; the
verdict step must require `typed=yes`), `docs/conventions/ci.md` if the miri or clippy lists move.
Proof: `actionlint`; the step's shell run by hand against Task 6's verdict files.

### Task 8: recorded boots (spec §3)

Both full boots fed and dumped, the reboot, `diff-backends.sh`, all gates `ci.md` lists as
run-locally, and the boot-budget measurement against a merge-base worktree taken back to back.

### Task 9: mutations (spec §3)

The fourteen of the spec — ten as approved, and four added here for Review Focus 1, 5, 12 and 13 —
one at a time, each observed and reverted, results in the ledger and the phase file.

### Task 10: documentation, trackers, the whole-branch sweep (spec §4)

Everything §4 lists; 6.8's box in `docs/plan.md` and the phase file; the stale-claim sweep of Review
Focus 15 across the tree; every touched `book/` chapter read end to end.

## Ledger

One entry per task: its commit, what was verified, and every ruling made in it.

- **Task 0 (2026-11-27; no commit of its own — the device was attached through `qemu-run.sh`'s
  pass-through arguments, so nothing was edited).** One unfed stub-free boot, QEMU 11.0.3,
  Homebrew's edk2, macOS on Apple Silicon. `-device virtio-keyboard-device,bus=virtio-mmio-bus.16`
  is transport slot 16 in its own page: `[virtio] slot=16 pa=0xa002000 id=18 ver=2 skip=no-module
  for=vinput` while slot 13 has no ELF. The rest of the boot is unchanged — `vblk` and `vcon` come
  up, the framebuffer is accepted, TTY's banner and init's first line print — so the firmware does
  nothing with the keyboard that disturbs the boot (K15.1, first half; its `Status` at kernel entry
  is read by the driver at Task 4). **Rulings:** (a) **K15.2 and K15.3 are measured on the real
  driver's first boot (Task 4), not with a throwaway probe** — 6.6's ruling again: a probe that
  reads configuration space and services a queue is most of the driver. *If wrong:* a QEMU behaviour
  that contradicts K3, K4 or K6 is found at Task 4 and costs a rewrite of `bringup.rs` or
  `events.rs`. (b) **K15.4 and K15.5 are measured at Task 6**, on the first fed boot that can type.
  *If wrong:* the typing gap or the typing gate moves late in the slice; K13 already names the
  fallback.

- **Task 1 (`de72c27`, `6bc7ebb`).** `Transport` gains `config_read_u8_raw` / `config_write_u8_raw`
  (byte-wide volatile accesses on MMIO, the only new `unsafe`); `transport` gains `config_read_u8`,
  `config_write_u8` and `config_write_then_read_u8`. `cookie_ok` (`dma.rs`) and `reply` (`reply.rs`,
  a new file) have one home; `virtio-blk` and `virtio-console` use them. 163 `driver-rt` tests, also
  under Miri. **Rulings:** (a) the generation is sampled **after** the selector writes, so a device
  that counts the driver's own write as a change still reads stably. *If wrong:* nothing breaks —
  the reads are still covered. Task 4 measured that QEMU moves the generation on a selector write
  only on a live device. (b) `config_write_u8` alone has no generation check: a lone write reads
  nothing to check. *If wrong:* nothing today — no driver calls it on its own, `vinput` goes through
  `config_write_then_read_u8`; a later caller that needs a write checked against a concurrent change
  gets no retry from it and has to use the combined call. (c) There is still no 16-bit accessor. *If
  wrong:* the next driver with a `u16` field adds a pair of methods.

- **Task 2 (`0994c47`).** `kernel-shared::input` (`KeyEvent`, 4 bytes; the evdev event types; 57 key
  codes) and `CDEV_MINOR_KBD`. Generated headers byte-identical to `origin/main`. **Ruling:**
  `decode` is infallible and carries an unknown `value` unchanged; the consumer decides. *If wrong:*
  one `Option` and its callers.

- **Task 3 (`25549e2`).** The crate and its pure half; 77 host tests. **Rulings:** (a) the read
  plan's order is `Zero`, `Short`, `Stopped`, `Empty`, `Copy` — a too-short read is `EINVAL` before
  the device is consulted, and must come before `Empty` so it never parks a waiter it cannot
  satisfy. *If wrong:* swap two checks. (b) A used element of the wrong length is a fault whatever
  its event type. *If wrong:* a device that returns some other length for an event the driver would
  have discarded anyway ends the keyboard for the boot (`ev len=`); tolerating it is one arm in
  `decode_used`. (c) An `EV_KEY` value above 255 is discarded, not truncated. *If wrong:* a device
  for which such a value means something loses those events without a line; nothing in evdev defines
  one, and carrying it needs a wider record, which is K6's wire format. (d) A mouse is refused as
  `rel-axes`; the order of the three checks decides only the reason text. *If wrong:* a device that
  fails two checks is logged with the less telling `why=`; reorder three lines in `bringup.rs` and
  their tests.

- **Task 4 (`94c51bf`, `614fd8c`, `868eb9f`).** The driver's device half, the archive row, the
  keyboard on bus 16, VFS's `kbd.deny` probe, the bring-up markers. Fed stubs-on disk boot: all 208
  marker checks pass; last required marker at 55.41% of a 600 s log. **Measured (K15.1–K15.3, QEMU
  11.0.3, Homebrew's edk2):** `Status` is 0 at hand-over — the firmware does not leave the keyboard
  bound; `QueueNumMax` is 1024 for both queues, and leaving `statusq` unconfigured is tolerated;
  `ID_NAME` is `QEMU Virtio Keyboard`, `EV_KEY` bitmap 29 bytes, `EV_REL` and `EV_ABS` size 0; a
  selector write moves the generation and raises the line **only after `DRIVER_OK`**, which is why
  every config read sits before it; one key edge is two used elements of 8 bytes (`EV_KEY`, then
  `EV_SYN`), press and release in separate interrupts; `value = 2` never appears; a report that
  needs more buffers than are posted is dropped **whole and silently** (9 events against 8 buffers),
  but a keyboard sends one key per report and 20 keys with no gap all arrived. Nothing contradicts
  K1–K6. **Rulings:** (a) `vinput < vfs` joins the archive order, for the probe. *If wrong:* drop
  the probe. (b) An unknown request from TTY is `ENOSYS` before `ENXIO`, as in `vcon`. *If wrong:*
  TTY asking a device-less `vinput` something it does not serve hears "unknown request" where "no
  device" was wanted; swap two arms. TTY sends only `CDEV_READ`. (c) `CDEV_WRITE` is a flat
  `EINVAL`, unvalidated. *If wrong:* a write to a wrong minor reads `EINVAL` where a driver that
  serves writes says `ENXIO`, and a write to a broken keyboard `EINVAL` where it says `EIO`; change
  one arm — nothing writes to the keyboard (spec §5). (d) The `virtio ok` marker asserts the
  device's name, so it proves the byte-wide reads. *If wrong:* a QEMU that renames the device moves
  one marker line. (e) The driver prints no line for dropped records. *If wrong:* lost keys under a
  stalled TTY are invisible in the log. **Correction to spec §3, mutation 1:** eight buffers hold
  four *events*, which is two key edges, so without re-posting the probe stalls inside its first
  shifted character, not "after 4 keys".

- **Tasks 5 and 6, pure halves (`9688135`, `11dc7d3`), run early and in parallel** — a ruling: they
  touch only `drivers/tty`'s pure files and `tools/fbcheck`. *If wrong:* a pure half written before
  its device half fixes an interface the device half then has to bend to, and two tasks in one
  worktree at once can take each other's edits; neither happened — the two touch disjoint crates,
  and Task 5's device half used `input.rs`'s helpers as written. The keymap's Ctrl rule: with Ctrl
  held a key yields its control code or nothing (letters, Space, and the six of `@ [ \ ] ^ _`). *If
  wrong:* a few lines in one branch. `fbcheck` gains `cli.rs`, `type` and `--typed`; a lone `--` now
  ends its flags; Tab is not typeable. *If wrong:* for `--`, a caller that passed a literal `--` as
  a value would now have it read as the terminator — no script did, and without it a row that begins
  with `--` cannot be named at all; for Tab, a probe with a tab in it is refused before any key is
  sent, and typing it is one more row in the qcode table.

- **Task 5, device half (`fd484b1`).** TTY's keyboard arm, `GrantPool<1>`, echo of accepted keyboard
  bytes. Typed over QMP on live boots: Shift and Caps Lock correct; echo stops at exactly 256 unread
  bytes; fed stubs-on disk boot still 208/208 with `scrolled=yes`. `main`'s frame is 21 728 bytes
  (was 21 376). **Rulings:** (a) `[diag tty] kbd ok n=` counts the first pull's record bytes, not
  ring bytes — the probe's first key is Shift, which types nothing, and ring bytes read `n=0`. So
  the marker is a prefix. *If wrong:* the line proves that a pull returned records and not how many,
  so a pull that returned the wrong number of whole records passes it; init's `kbd ok n=14` is what
  holds the count. (b) Any pull fault ends the keyboard for the boot, with one `kbd FAIL` line. *If
  wrong:* a transient error is permanent; add a re-prime. (c) Fault spellings `grant`, `sendrec`,
  `revoke`, `pull count=` beside `pull rc=`. *If wrong:* text only — the marker files forbid the
  common prefix `[diag tty] kbd FAIL`, so a spelling can be renamed without moving a check; the
  book, the conventions and the spec's K8 each list the five and would need the same edit. **Owed:**
  Miri ran on the binary half only (47 tests); the library half was stopped at 19 minutes.

- **Tasks 6 and 7 (`79532db`, `6d5681e`, `90f4035`, `e74922f`, `b53c10f`).** init's second line, the
  dumper's typing, five markers (213 checks), CI's step requiring both verdicts. Both fed stubs-on
  boots: 213/213, `typed=yes` at look 1, `scrolled=yes`, `diff-backends.sh` clean. **Measured
  (K15.4, K15.5):** a second `send-key` inside the first's hold is queued, not lost; keys drop below
  a period of about 40 ms (8 buffers, a 50 ms round) and on a host-starved QEMU even at 100/100;
  `stdin ok` is on the feeder's clock and init's prologue on the guest's, so no line written at
  `stdin ok` stays adjacent to a later echo; after the last required marker the console is never
  quiet; the quiet stretch is `fs.hole ok` → `fs.leak ok`, 59–76 s; stub-free there is none. **The
  spec was corrected for all of it** (K12: no prompt; K13: the gate, the pace, the stubs-on
  requirement; the fallback deleted). **Rulings:** (a) the gate is `fs.hole ok`. *If wrong:* a
  console line added inside that stretch, or a much shorter leak battery, breaks the typed row; move
  the gate (spec §5; debt 7). (b) No prompt. *If wrong:* the row proves the echo, not a
  prompt-then-echo; a prompt needs a handshake between init and the typist (spec §5). (c) The three
  fed keyboard markers depend on the dumper, not the feeder. *If wrong:* a boot checked against the
  marker files needs `screendump.sh` beside it as well as the feeder, and a fed boot without it
  fails exactly those three lines with nothing wrong in the guest; the remedy is a typing script of
  its own (debt 10). (d) CI greps the verdict text as well as the exit status. *If wrong:* a change
  to `fbcheck`'s verdict wording fails CI's screen step on a boot whose check passed; two patterns
  in `ci.yml` to edit. (e) **the pace as first built, 35 ms/35 ms under the 120-stray cap, was
  refused by the coordinator**: about 1.6x margin each side on one machine, and CI's runner is
  slower. Replaced by exempting the typed row from the cap and typing at 100/400 — a new rule in the
  checker. *If wrong:* that one row is placed by order alone. **The disk boot's last required marker
  read 66.08%**, against 55.10% an hour earlier; a control boot of the pre-task commit in the same
  hour read 65.99%, so it is the host. Task 8 measures back to back.

- **The stray-cap exemption (`36f1eb0`, `87f6ccb`), after the review of Tasks 6 and 7.** `fbcheck`
  places a row that is exactly the text named with `--typed` with no cap on the tick bytes inside
  it; `--was-typed` is the same exemption with no requirement, for the looks after the typed one;
  the dumper's default pace becomes 100 ms down and 400 ms apart, and its stage 7 passes
  `--was-typed`. Fed stubs-on disk and ramdisk boots at that pace: 213/213, `typed=yes` at look 1,
  `scrolled=yes`, 415 tick bytes in the typed row; a disk boot typed at 200/1500 ms (1400 tick
  bytes) passed both verdicts too. **Rulings:** (a) the exemption is for the named row alone, and
  that row counts in `stray=` and never in `worst=`. *If wrong:* that one row is placed in the log
  by order alone (the phase file's debt 12). (b) `--was-typed` requires nothing of the screen. *If
  wrong:* a later look cannot tell a typed row that vanished early from one that scrolled off; only
  the typed look itself requires it. (c) The pace is ten times the slowest period that lost nothing
  on one machine, not a number measured on CI's. *If wrong:* a runner slow enough to drop keys at a
  key every 500 ms loses `kbd ok` with no `FAIL` line; the two `SCREENDUMP_KEY_*` overrides are the
  remedy (debt 16).

- **Task 8 (2026-11-27 to 28; `7b71611`, `f2d13ad` for the two Miri fixes it found; the boots
  themselves are recorded in the phase file by Task 10's last commit).** Final tree `f2d13ad`. The
  host was loaded all night (load average between 7.5 and 11.7 at every reading the harness took
  during a recorded boot). Two fixed-timeout boots starved — a 600 s merge-base disk boot and a 1200
  s branch disk boot, 27 markers missing from each, contiguous to the end — and were discarded.
  Recorded: disk 213/213 with `typed=yes` at look 1 and `scrolled=yes` at look 96; ramdisk 213/213
  with `typed=yes` at look 1 and `scrolled=yes` at look 46; the reboot 7/7; `diff-backends.sh` PASS;
  every gate `ci.md` lists as run-locally (`cargo test --workspace` 1539 passed, 0 failed, 1
  ignored; generated C headers byte-identical to `origin/main`; DCO 28/28). Budget, wall seconds to
  the last required marker: disk 2716 and 3029 against the base's 2729, ramdisk 1616 against 1768.
  **Rulings:** (a) **the recorded boots ran with no fixed timeout**: the harness ended each 20 s
  after the last required marker with the dumper exited, under a 4200 s limit rather than `ci.yml`'s
  1200, `SCREENDUMP_CEILING` 4300 rather than 1300, and 400 s for the reboot rather than 180. *If
  wrong:* the boots prove the markers and the screen on this tree and say nothing about fitting CI's
  timeouts on CI's runner — this branch's first CI run is that measurement (debt 16). (b) **The
  budget reading is wall seconds, not the byte-position fraction `ci.md` prescribes**, which needs
  fixed-timeout boots on a quiet host. *If wrong:* a slowdown smaller than the spread between two
  boots of one tree — 2716 against 3029, about 12% — is invisible in it; the prescribed reading is
  owed (debt 22). (c) An earlier disk boot of the same tree passed its 213 markers and `typed=yes`
  and then lost its dumper to the default 1300 s ceiling, 55 looks and none failed, before the
  screen had scrolled; it is recorded as the host's, because the merge base's own disk boot first
  passed a scrolled look 1484 s into its dumper. *If wrong:* a slice-caused delay of the first
  scroll is hidden — the ramdisk boot and the second disk boot scrolled at 61% and 59% of the way to
  the last marker, the base's at 57% and 54%. (d) The reboot checked is of the earlier disk boot's
  image, not of the one whose screen passed. *If wrong:* nothing — both are disk boots of `f2d13ad`.
  (e) No `ci.yml` timeout was moved. *If wrong:* this branch's first CI run times out in a full boot
  or in the dumper's ceiling, and the timeout is raised then, on the runner's own figures rather
  than a loaded laptop's (debt 16). (f) The keymap's whole-`u16` sweeps visit 261 codes under
  `cfg(miri)` and all 65 536 natively. *If wrong:* a keymap defect confined to codes above 255 and
  outside the five sampled is unseen by Miri — the library half forbids `unsafe`, and `cargo test`
  still sweeps the range. **Owed:** `cargo miri test -p minixrs-tty` did not finish at this task,
  for 6.7's whole-screen paint tests (the library half passed with `--skip paint::`, 83 tests;
  debt 17) — paid after Task 9, below.

- **Task 9 (2026-11-28; no commit — every mutation was reverted).** Fourteen mutations on `f2d13ad`,
  results in the phase file's table. Twelve are boots: ten stub-free and fed (1 to 6, 8, 10, 11 and
  12), with the probe typed at the dumper's pace; mutation 7 stubs-on with the real dumper; mutation
  9 unfed, with a mouse on bus 16 and a control boot beside it. Two are host-test runs (13, 14).
  (This entry first said eleven boots, nine of them stub-free; the phase file's table has twelve,
  and the whole-branch review counted them.) Seven moved the marker predicted (1 to 7), 8 moved its
  marker and two more, 9 printed `virtio ok` where its control printed `virtio FAIL step=kind`, 13
  and 14 failed three and four named host tests, and 10, 11 and 12 moved nothing. **Rulings:** (a)
  **four mutations were added to the spec's ten** (11 to 14), one per Review Focus item that had a
  call site or a helper no listed mutation touched. *If wrong:* nothing; the spec's list was
  corrected. (b) The stub-free boots were typed by the harness — `minixrs-fbcheck type --hold-ms 100
  --gap-ms 400`, two seconds after `stdin ok` — not by `tools/screendump.sh` run for its typing as
  `testing-and-markers.md` describes. *If wrong:* nothing for the three serial lines, which is all
  those boots were read for; the dumper's gates were not exercised by them. (c) The mutations were
  applied to the committed tree and reverted with `git checkout -- <file>`, then proved gone by `git
  status` and a `grep` for `MUTATION`. The convention forbids that revert for an **uncommitted**
  tree; this one was clean. *If wrong:* a concurrent uncommitted edit to a mutated file would have
  been lost — none existed. (d) Mutation 3's first boot lost `stdin ok` to the feeder's gate (below)
  and was run again. (e) **10 and 12 are recorded as "nothing moves"**, and 11 moved nothing at this
  task: no boot can make TTY's grant fail a copy, and the 82 host tests of the driver's crate reach
  `events.rs`'s ring but not `do_read`'s order. *If wrong:* each names an ordering held by reading
  alone (debts 14 and 21). **Found on the way:** a tick byte inside a console line can split the
  feeder's stage 3 gate (`minix.trs init: hvc0 ok n=17`), which then never feeds the serial probe —
  one boot in about fourteen, and older than this slice (debt 20).

- **Task 10 (`aec02b1`, `6274b75`, `0701253`; then, after Tasks 8 and 9, the source comments in
  `28ac691` and the commit that adds this entry).** The conventions, the book, `docs/plan.md` and
  the phase file, the spec's §7; then the recorded boots, the mutation table, the budget reading and
  this ledger. `dprint check` and `tools/check-md-links.py` pass. **Rulings:** (a) **the trackers
  were committed before Tasks 8 and 9 ran**, with four `TODO(6.8-task-8/9)` lines where their
  results belong; three are filled and the fourth — the dated hand check of the window boot (K14) —
  is the user's and was marked pending, not invented (done 2026-11-29, both the fed and the unfed
  window boot; recorded in the phase file). *If wrong:* the slice's box is checked while one line of
  its record is still owed. (b) **K2's and K8's operative paragraphs were rewritten in place** to
  state what was built, their §7 entries keeping what each first said, as `docs-and-workflow.md`
  requires of an amended spec. *If wrong:* §7 has the history. (c) One comment under `kernel/src`
  was corrected (`proc/table.rs`, which still said `vinput` has no boot module), although the Global
  Constraint above allows no kernel change beyond the archive row: it is a comment, and leaving it
  was the phase file's debt 18, now deleted. *If wrong:* revert four comment lines. (d)
  `tools/fbcheck`'s test fixtures still type `kbd> Mi!` — a row with a prompt in it, from before K12
  lost its prompt. They were left: the string is an arbitrary eight-character row to the checker,
  and some eighty assertions are positional variants of it. *If wrong:* a reader takes the fixture
  for the probe; nothing tests less.
- **After Task 9: two findings paid in the branch (`d44a6f6`, `e2ea66e`).** (i) Mutation 11 moved
  nothing, so peek, copy, then consume became one function, `events.rs`'s `deliver`, written test
  first; the same mutation inside it fails
  `a_refused_copy_consumes_nothing_and_the_next_delivery_repeats_it`. No boot was re-run: `do_read`
  answers what it answered, and the kernel image was rebuilt to prove the driver links. (ii) `cargo
  miri test -p minixrs-tty` could not finish on `main` either — CI's advisory job was cancelled at
  six hours on `db91602` — so the six paint tests over 0.1 s native are ignored under Miri, the run
  finishes (125 + 47 passed, 6 ignored, 4630 s on the loaded host) and the job has `timeout-minutes:
  120`. **Rulings:** (a) **6.7's Miri failure is fixed in 6.8**, not left to its own PR: this
  branch's CI run would otherwise sit for six hours and end cancelled. *If wrong:* one commit to
  move to another branch. (b) **Ignore, not shrink**: Miri no longer runs those six tests, in a
  library half that forbids `unsafe`; `cargo test` and coverage still do. *If wrong:* undefined
  behaviour reachable only through those six tests is unseen by Miri — with no `unsafe` in that half
  it could only come from a dependency; shrinking the painted image under `cfg(miri)` is the
  alternative, and it changes what the tests assert. (c) **120 minutes is a guess for the runner**,
  taken from a loaded laptop. *If wrong:* the advisory job is cancelled at two hours and blocks
  nothing. (d) `cargo miri test -p minixrs-virtio-input` fails on leaks in a test helper after its
  86 tests pass; no CI job runs it, and it is recorded as owed in the phase file's debt 17, not
  fixed. *If wrong:* 28 leak reports from the `Pages` helper would bury a real one in that crate,
  and anyone who adds the crate to the `miri` job's list gets a failing job first; the tested half
  is safe code. (e) **The fixed-timeout budget fraction is still owed** (debt 22): the host stayed
  loaded through the whole run. *If wrong:* a slowdown smaller than the spread between two boots of
  one tree, about 12%, reaches `main` unmeasured; this branch's first CI run is the next reading.

- **Whole-branch review (2026-11-28; the fixes are in the follow-up code commit and in the commit
  that adds this entry).** Two fresh reviewers, one for the code and one for the documentation, each
  given the branch diff as a file, the spec and the Review Focus above — not the implementers'
  summaries. **Code: no blockers, five nits.** A failed revoke was silent on the `EAGAIN` turn of
  TTY's pull; `DmaRegion`'s doc comment had been displaced; three comments still said "reasoned, not
  booted" of spellings since booted; one test asserted a literal instead of `probe_fail`'s output;
  and `vinput`'s `on_interrupt` walks the used ring with no bound on its turns. Four are fixed in
  the follow-up commit; the fifth is a ruling, below. **Documentation: no blockers, eight should-fix
  and six nits**, fixed in the commit that adds this entry except two. *S1:* the recorded boots and
  gates are of `f2d13ad`, and `d44a6f6` restructured `do_read` afterwards; so one fed disk boot was
  re-run at `0322e8c`, the last code commit: 213 of 213, `typed=yes` at look 1, `scrolled=yes` at
  look 67, dumper exit 0, 3247 s to the last marker on the loaded host; fmt, both clippy runs and
  `cargo test --workspace` (1550 passed) were re-run there too. The ramdisk boot and the reboot were
  not — a ruling. *If wrong:* a backend-specific regression in the last five code commits is first
  seen by this branch's CI run. The code fixes (`c4a15d2`, `0322e8c`) shrank TTY's `main` frame from
  21 728 to 21 696 bytes, and the conventions and the book now say so. *N6:* statements in the book
  that were stale before this slice and lie outside it are not fixed here; they are listed in the
  phase file's debt 24, owner a book sweep to be scheduled by the user. Among the fixes: every
  ruling in this ledger that had no cost now has one; the phase file's rulings gained the two
  entries it had left out (the pure halves run in parallel; the two findings paid after Task 9); and
  the count of boots in Task 9's entry was corrected. **Rulings:** (a) **`vinput`'s `on_interrupt`
  walk has no iteration bound, and gets none** (spec §5, beside K8's row for TTY's walk). A device
  that completes buffers as fast as they are re-posted keeps `vinput` in the walk and out of
  `receive`; QEMU's keyboard cannot do it. *If wrong:* a hostile or broken device stalls the driver
  and, if TTY is inside a pull's `SENDREC` at the time, the console with it; the remedy is a cap on
  the walk plus a self-notify to resume (debt 13). (b) **One line of the book says what the other
  agent's fix makes true, not what `4b2d5b2` does**: that a failed revoke is reported on whichever
  turn it happens. *If wrong:* if that fix does not land, the book and the conventions overstate —
  on the `EAGAIN` turn the failure would surface only at the next walk, as `kbd FAIL grant rc=`. (c)
  **The architecture chapter was corrected only where it speaks of drivers, file systems, interrupts
  and grants**; its Phase 4 framing, its "skeletal" VFS and its "planned" musl went to debt 24 with
  the rest of N6. *If wrong:* a reader of that chapter still meets statements the tree falsifies, a
  few lines from ones just corrected. (d) **A keyboard byte dropped first suppresses TTY's `rx
  overflow` line, and that is recorded, not fixed** (debt 23): fixing it is a change on the PL011
  path, which K17 keeps this slice off. *If wrong:* a boot that loses serial input after losing
  keyboard input says nothing about either.

# Slice 6.9 — `virtio-net`, packet I/O only — Implementation Plan

**Goal:** a `virtio-net` driver on slot 14 that brings the device up with a receive and a transmit
queue, reads its MAC, sends one ARP request for slirp's gateway at boot, and reports slirp's reply —
with both frames found in a `filter-dump` capture by a host check. This is the Phase 6 milestone;
Phase 6 itself closes with 6.10 (spec N12).

**Spec:** [`../specs/2026-12-05-virtio-net-design.md`](../specs/2026-12-05-virtio-net-design.md),
decisions `N1…N15`, under the phase decisions `H1…H12` of
[`../../plans/phase-6-virtio.md`](../../plans/phase-6-virtio.md), 6.2's `T1…T14`, 6.6's `C1…C14`,
6.7's `F1…F13` and 6.8's `K1…K17`. Where this plan and the spec disagree, **the spec wins** and the
plan gets corrected.

## Global Constraints

- **Branch `feature/6.9-virtio-net`.** Every commit `--signoff`ed and GPG-signed; never
  `--no-gpg-sign`, never `--no-verify`. **No push, no PR, no CI trigger.** Commit with an explicit
  pathspec.
- **SPDX header** first in every new `.rs` file; the Python script carries the same two lines as `#`
  comments, as `check-md-links.py` does.
- **No ABI value moves** (D8, N14). The generated C headers are diffed against `origin/main` and
  must be byte-identical.
- **No kernel change** beyond the archive row in `kernel/build.rs` and the stale comment in
  `kernel/src/proc/table.rs`. If a task finds one is needed — the `GET_FRAMEBUFFER` gate found too
  wide (N8) is the likeliest — that is a finding: it goes in the ledger and to the user before any
  kernel code.
- **No polling** (I12): `vnet` blocks in `receive` between messages; its walks are driven by the
  interrupt notification.
- **`unsafe` in `virtio-net`:** the two `driver-rt` constructors in `main.rs` and nothing else. No
  new `unsafe` in `driver-rt`.
- **Overflow-safe arithmetic** for every offset and length derived from the device — the used length
  above all.
- **Nothing in the driver knows IP beyond `frames.rs`'s two address constants** (N5). No ARP reply,
  no resend, no table.
- **Boots.** `$S` is the session scratch directory. Build first, then run fed with the dumper beside
  it, exactly as [`build-and-boot.md`](../../conventions/build-and-boot.md) gives the command, with
  `MINIXRS_NETDUMP=$S/<boot>.pcap` so no two boots share a capture. One boot at a time; nobody edits
  a `.rs` file while one runs. Iterate stub-free, judging by the specific marker. Read
  `check-boot-log.sh`'s whole output; apply the starved-boot check before believing a missing
  marker.
- **Mutation discipline** per
  [`testing-and-markers.md`](../../conventions/testing-and-markers.md#mutation-testing).
- **Counts and lengths in markers come from constants** (`QUEUE_SIZE`, the frame builder's length),
  never typed into the driver.
- **Markdown** wraps at 100; `~/.dprint/bin/dprint fmt` + `check` and `python3
  tools/check-md-links.py` on anything edited.

## Marker text (the kernel's line and `rx ok`'s length are read from boots, not derived)

```text
[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet     kernel probe (exact text from Task 0 / Task 2)
[diag vnet] virtio ok features=0x100000020 rxq=<n> txq=<n> slot=24 mac=52:54:00:12:34:56
[diag vnet] getinfo.deny ok n=1
[diag vnet] tx ok len=42
[diag vnet] rx ok len=<measured> type=0x0806 n=1      first frame; frames 2–4 print n=2..4, later silent
[diag vnet] no device                                 forbidden
[diag vnet] virtio FAIL step=<step> …                 forbidden (substring `[diag vnet] virtio FAIL`)
[diag vnet] getinfo.deny FAIL case=0 rc=<rc>          forbidden (substring `[diag vnet] getinfo.deny FAIL`)
[diag vnet] tx FAIL …                                 forbidden (substring `[diag vnet] tx FAIL`)
[diag vnet] ds FAIL …                                 forbidden
netdump: ok tx=1 rx=<n>                               host verdict, both full boots
```

Each forbidden substring is checked to match its own line and no required one — `getinfo.deny FAIL`
is prefixed `[diag vnet]` precisely so TTY's own `getinfo.deny` lines cannot collide with it.

## Review Focus

1. **The DMA layout**: queue pages split off before any buffer; eight 1526-byte receive buffers two
   to a page with none crossing a page boundary; the transmit buffer on its own page; a run shorter
   than seven pages, a queue larger than a page, or a size outside `1..=8` refused — `bringup.rs`
   tests. Verify the page arithmetic by hand.
2. **The feature word** is exactly `MAC | VERSION_1` whatever else the device offers, and a device
   without `MAC` is refused — `bringup.rs` tests over an offer of every QEMU default.
3. **The boot frame is byte-exact**: 12 zero header bytes, then the 42-byte ARP request with the MAC
   in both the Ethernet source and the ARP sender field — `frames.rs` test against a hand-written
   array; mutations 5 and 6.
4. **`decode_rx` bounds**: a used length below 12 + 14 or above 1526 is a fault, not a frame; the
   ethertype is read big-endian from bytes 12–13 *of the frame* (24–25 of the buffer) — `frames.rs`
   tests at 25, 26, 1526, 1527 and `u32::MAX`; mutation 7.
5. **The report cap**: four `rx ok` lines, then silence, with the count still kept and no arithmetic
   that wraps — `frames.rs` tests; mutation 9.
6. **Ack before the walks, re-arm after them, re-post before the notify** — read `on_interrupt`
   against `driver-rt`'s crate docs; mutations 1–3.
7. **The transmit buffer is never re-sent or re-used**: its completion is reported once, and a
   second completion of the same head is a fault — `frames.rs` / a `main.rs` reading.
8. **Every request is answered** (`ENOSYS`), and a notification not from `HARDWARE` is dropped
   unanswered — read the loop.
9. **`check-netdump.py`**: request then reply, in that order; wrong source, wrong opcode, a reply
   before the request, a truncated capture, and a pcap of the wrong link type each fail with a line
   naming why — its `--self-test`.
10. **Every boot gets its own capture**: `qemu-run.sh` removes a stale one, CI sets
    `MINIXRS_NETDUMP` per boot, and the reboot's capture is not checked — read `ci.yml`.
11. **Stale claims**: `kernel/src/proc/table.rs`'s "`vnet` has none", `qemu-run.sh`'s "planned for
    bus 24 (net), inferred … not yet measured", the placeholder's `// TODO`, and every "Phase 6
    complete" attached to 6.9 or "stretch" attached to 6.10 in `docs/` and `book/`.

## Tasks

### Task 0: Measure first (N13)

**Corrected against the spec's N13 (a ruling, in the ledger):** the device is attached through
`qemu-run.sh`'s pass-through arguments with **no driver**, not a stub driver — 6.6's and 6.8's
precedent, since a probe that sizes queues and services a ring is most of the driver. This boot
answers §1's questions 1 (edk2 and the NIC, the boot's wall clock against a boot without it), 2 (the
kernel's line for slot 24, expected `skip=no-module for=vnet`) and 5 (whether `filter-dump` writes a
valid, empty pcap and its link type). Questions 3, 4 and 6 are answered on Task 2's first boot of
the real driver, before any marker pins them. Also: confirm `-netdev user,restrict=on` starts under
CI's Ubuntu QEMU by reading its package build flags (`qemu-system-aarch64 -netdev help` on the
runner image is a Task 4 CI step). Results in the ledger; a finding that contradicts the spec
rewrites the spec before Task 1.

### Task 1: the driver's pure half (N3–N6)

Files: `drivers/virtio-net/{Cargo.toml,src/bringup.rs,src/frames.rs}`, a `main.rs` that is enough to
host the tests. Tests first: Review Focus 1–5 and 7. Proof: `cargo test -p minixrs-virtio-net`;
`cargo miri test -p minixrs-virtio-net`; `cargo clippy` in both feature configurations.

### Task 2: the driver, packed and attached (N1–N8, N10)

Files: `drivers/virtio-net/{src/main.rs,build.rs,user.ld}`, `kernel/build.rs`,
`kernel/src/proc/table.rs` (comment), `tools/qemu-run.sh`, the marker files. Failing check first:
the `[virtio] … drv=vnet`, `virtio ok`, `getinfo.deny ok`, `tx ok` and `rx ok` lines added to
`tests/qemu-boot.expected` before the driver exists, and `check-boot-log.sh` observed to fail on
them. Then the driver, `qemu-run.sh`'s device block (N1) with `MINIXRS_NETDUMP` and the
stale-capture removal, and the packing row after `vinput` (link `ds < vnet` only; the comment says
so). Answer Task 0's deferred questions 3, 4, 6 here and pin `rxq`, `txq` and `rx ok`'s `len`.
Proof: a stub-free disk boot passing `check-boot-log.sh disk` with all five lines; `tcpdump -r` (or
the Task 3 script once it exists) showing both frames by eye.

### Task 3: the host check — `tools/check-netdump.py` (N9)

Files: `tools/check-netdump.py`. Tests first: the `--self-test` captures for Review Focus 9, built
in memory, each observed to fail before the check that catches it is written. Proof: `--self-test`
passes; the script run against Task 2's capture prints `netdump: ok tx=1 rx=<n>`.

### Task 4: CI (N9, N10)

Files: `.github/workflows/ci.yml`, `docs/conventions/ci.md`. `MINIXRS_NETDUMP` per boot; a step
after each full boot's log check running `check-netdump.py`; the self-test beside the link
checker's; the captures uploaded with the boot logs; `minixrs-virtio-net` on the `miri` job's list
if Task 1 showed it finishes; a `qemu-system-aarch64 -netdev help | grep -x user` guard in the QEMU
install step so a runner without slirp fails there, by name. `tools/boot-relevant.sh` needs no
change (a `.py` is boot-relevant already) — confirmed by its self-test. Proof: `actionlint`; each
new step's shell run by hand against Task 2's files.

### Task 5: recorded boots (spec §3, N15)

Both full boots fed and dumped, with their captures checked; the reboot; `diff-backends.sh`; both
screen verdicts (`typed=yes`, `scrolled=yes`); all gates `ci.md` lists as run-locally; the
boot-budget reading against a merge-base worktree, back to back — and 6.8's debt 22 paid if the host
is quiet enough for two fixed-timeout boots.

### Task 6: mutations (spec §3)

The nine of the spec, one at a time, each observed and reverted, predicted beside observed, results
in the ledger and the phase file. Mutation 8 is a kernel edit made only to observe a marker and
reverted; it is not a kernel change in the Global Constraints' sense.

### Task 7: the milestone boot, by hand (N11)

`MINIXRS_DISPLAY=window`, disk root, typed at in the window; recorded dated in the phase file with
the boot's `kbd ok`, `vcon`'s round trip, `vnet`'s lines and the capture's `netdump: ok`.

### Task 8: documentation, trackers, the whole-branch sweep (spec §4)

Everything §4 lists; 6.9's box in `docs/plan.md` and the phase file, "Phase 6 complete" moved to
6.10's line and its "stretch" label removed (N12); the debts paid and re-pointed; the stale-claim
sweep of Review Focus 11 across the tree; every touched `book/` chapter read end to end. Then the
fresh whole-branch review (diff file, spec, this Review Focus — no implementer summary), its fix
rounds, and the user's Hunk review. Nothing is pushed.

## Ledger

One entry per task: its commit, what was verified, and every ruling made in it.

- **Plan (2026-12-05).** **Ruling:** Task 0 attaches the NIC with no driver rather than N13's stub
  driver, and defers questions 3, 4 and 6 to the real driver's first boot (6.6/6.8 precedent). *If
  wrong:* a QEMU behaviour contradicting N3 or N5 surfaces at Task 2 and costs a rewrite of
  `bringup.rs` or `frames.rs`, not of a throwaway probe.

- **Task 0 (2026-12-05; no commit of its own — the NIC was attached through `qemu-run.sh`'s
  pass-through arguments, so nothing was edited).** Two unfed stub-free 60 s boots, QEMU 11.0.3,
  Homebrew's edk2 (`edk2-stable202408`), macOS on Apple Silicon: one as `main` boots, one with N1's
  three arguments appended. **Q2:** `-device virtio-net-device,bus=virtio-mmio-bus.24` is transport
  slot 24 in its own page — `[virtio] slot=24 pa=0xa003000 id=1 ver=2 skip=no-module for=vnet`.
  **Q1:** the firmware does nothing with the NIC that disturbs the boot or reaches the wire: its
  pre-kernel output is identical in both boots, the capture holds **no frame** (no DHCP, no PXE, no
  HTTP boot), and the later markers sit at the same log positions (`[diag vinput] virtio ok` at byte
  8836 vs 8678, `fs.leak ok` at 17 360 vs 17 203; log sizes 2 739 963 vs 2 766 513 bytes) — no
  boot-order fix is needed. The `Status` the kernel finds is read by the driver at Task 2. **Q5:**
  `filter-dump` writes a valid classic pcap header at start-up — magic `a1b2c3d4` little-endian,
  version 2.4, snaplen 65 536, link type 1 (Ethernet) — and nothing else when no frame passes.
  `-netdev user,…,restrict=on` is accepted by this QEMU. Questions 3, 4 and 6 are Task 2's.

- **Task 1 (`3919f6d`).** The pure half: `bringup.rs` (`vnet_features`, `vnet_layout`, the
  constants) and `frames.rs` (`boot_frame`, `decode_rx`, `RxReport`, `TxOnce`). 49 host tests, each
  observed failing against `todo!()` stubs first (39 of 49 failed; the 10 that passed pin constants
  only); `cargo miri test` passes all 49 in 6.4 s of wall clock once the test helper frees its pages
  (`HostPages`) instead of leaking them as `virtio-input`'s does — so this crate can join the `miri`
  job (Task 4). clippy in CI's form clean. Host mutations: the report cap removed (2 tests fail),
  the header not stripped (5), the source MAC zeroed (2), `MAC` not requested (3), a second TX
  completion accepted (3), one RX buffer per page (a const assert refuses to compile). Reviewed by
  the coordinator: the hand-written 54-byte buffer checked byte by byte against RFC 826; the
  layout's pages checked by hand (two 1526-byte buffers = 3052 ≤ 4096 per page, pages 2–5, TX on 6,
  seven of sixteen). **Rulings:** (a) a device without `MAC` is refused on the word `negotiate`
  *accepted*, so it has `FEATURES_OK` briefly before `driver-rt`'s `fail` sets `FAILED`. *If wrong:*
  a reorder in Task 2. (b) The two queues are sized independently, each `1..=8`. *If wrong:* a
  one-line equality check. (c) The TX buffer is 1526 bytes and Task 2 posts only its first 54. *If
  wrong:* posting the whole buffer sends 1514 bytes — mutation-visible in the capture. (d)
  `decode_rx` does not look at the header's `flags` or `num_buffers`. *If wrong:* a device that sets
  `num_buffers ≠ 1` without `MRG_RXBUF` goes unnoticed. (e) The plan's "clippy in both feature
  configurations" was one run: the crate has no features (plan wording; no spec conflict).

- **Task 3 (`9123b3e`), run beside Task 2 — it touches one file of its own.**
  `tools/check-netdump.py`: classic pcap in both byte orders and both time resolutions, Ethernet
  link type only; the boot frame byte-exact in its first 42 bytes; a reply after it addressed to the
  MAC, opcode 2, sender `10.0.2.2`, target `10.0.2.15`. `--self-test` is 19 cases, observed 1/19
  against a stub `check()` first (the one that passed compares the frame builder with the
  hand-written bytes), and each `FAIL` case checks the *reason* prefix (`tx:`, `rx:`, `capture:`),
  so a check failing for the wrong reason is caught. Run against Task 0's empty capture: `netdump:
  FAIL tx: no boot frame … in 0 frame(s)`. No linter is installed; `py_compile -W error` only. The
  proof against a real capture is Task 2's. **Rulings:** (a) a boot frame may be padded, but to 60
  bytes at most. *If wrong:* a capture recording the TX frame longer fails a good boot — seen at
  Task 2's first capture, one line. (b) `rx=` counts every frame to the MAC anywhere in the capture;
  the pass condition alone requires the reply after the request. *If wrong:* cosmetic — `rx=` may
  differ from the driver's `n=`. (c) The reply's `htype`/`ptype`/`hlen`/`plen` and the gateway's MAC
  are not checked. (d) A missing or unreadable capture is `FAIL capture:` and exit 1; only a bad
  command line is exit 2. (e) The script's hand-written frame and `frames.rs`'s are not
  cross-checked by any test; changing one does not fail the other.

- **Task 2 (`92f8200`, `39db236`; the coordinator's `ipv6=off` correction in the commit after).**
  `qemu-run.sh` first (alone, slot 24 reads `skip=no-module for=vnet`, as Task 0 booted it), then
  the driver, its packing row after `vinput` (`ds < vnet`, nothing sends it anything), `table.rs`'s
  comment, and the markers — added before the driver and observed MISSING (all five and `[as] vnet
  nr=14`) against Task 0's driver-less log. Booted: `[virtio] slot=24 pa=0xa003000 id=1 ver=2
  drv=vnet`, `virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56`,
  `getinfo.deny ok n=1`, `tx ok len=42`, `rx ok len=64 type=0x0806 n=1`. One fed, typed musl disk
  boot (600 s): `check-boot-log.sh disk` PASS, all 224 marker checks; the dumper `typed=yes`,
  `scrolled=yes`; `check-netdump.py` on its capture `netdump: ok tx=1 rx=1`. 54 host tests (five new
  `RxInFlight`, observed failing first). clippy (workspace, mfs server, kernel in both feature
  configurations), `fmt`, `dprint`, `shellcheck` clean; generated C headers byte-identical to
  `origin/main` (33 244 bytes). No kernel change: `GET_FRAMEBUFFER` answers `vnet` `EPERM`.
  **Measured:** Q3 — `QueueNumMax` 1024 on both queues, clamped to 8. The offer is `0x10130bf8024`
  (no `CSUM`/`GUEST_CSUM`/TSO under slirp; Task 1's test offer is a harmless superset). `Status` at
  driver start 0. Q4 — slirp with `restrict=on` answers: `52:55:0a:00:02:02`, 64 bytes (42
  zero-padded, no FCS), 15–240 µs after the request; the request is captured at 42. Q6 —
  **contradicts the spec:** an IPv6 Router Advertisement about 438 s into the 600 s boot (none in 60
  s boots), reported `rx ok len=110 type=0x86dd n=2`. `rx ok` prints before `tx ok` in every boot:
  the handler walks `receiveq1` first and the reply has arrived by then. **Rulings (the
  implementer's):** (a) `RxInFlight` (head → buffer) lives in `frames.rs`, tested. (b) Re-arm after
  both walks, RX then TX (Review Focus 6's reading of N6). *If wrong:* a reorder in `on_interrupt`.
  (c) The deny probe runs after bring-up whatever its verdict; the boot frame goes after it; posting
  failures are `tx FAIL step=…` and do not break the device, a TX completion fault is `virtio FAIL
  step=io`. (d) A sixth required line, `[as] vnet nr=14`, keeps the file's `[as]` count comments
  true; `[devmap] vnet` and `[dma] vnet`, which `vinput` has, are not required. *If wrong:* two
  deterministic lines to add. (e) A symlink at the capture path is refused (exit 73). (f)
  `qemu-run.sh` committed before the driver so each commit boots clean. **Ruling (the
  coordinator's):** (g) `ipv6=off` on the netdev — spec §7. Verified by a stub-free 60 s boot: the
  argument is accepted, the five lines unchanged, `netdump: ok tx=1 rx=1`; that the RA is gone is
  Task 5's long boots to show. *If wrong:* drop the option. **For Task 8:**
  `servers-and-drivers.md`'s "15 crates", `build-and-boot.md`'s "THREE other devices" and its claim
  that `-M virt` brings a default NIC (unverified: QEMU should drop its default NIC when `-netdev`
  is given), and `testing-and-markers.md`'s PASS total, 213 → 224.

- **Task 4 (`f39ecd2`).** `ci.yml`: `MINIXRS_NETDUMP=net-<boot>.pcap` per boot; a "Check the network
  captures" step after "Compare the two backends" running `check-netdump.py` on the disk and ramdisk
  captures (both checked even when one fails; `if: !cancelled() && steps.boot.outcome ==
  'success'`); `net-*.pcap` in the `qemu-boot-log` artifact; the netdump self-test in the link
  checker's step in `fmt` (N9's "the same CI step"), renamed; `minixrs-virtio-net` on the `miri`
  list (54 tests, 7.5 s locally); a slirp guard in the QEMU install step. `ci.md`: still eleven
  gates — the capture check is steps inside `qemu-smoke`, as the screen check is; `fmt` now holds
  four blocking checks. Proofs: `actionlint` shows only the four SC2094 infos `main` has; the YAML
  parses; the capture step run by hand passes on Task 2's capture and fails, naming the boot, on
  Task 0's empty one and on a missing file; the guard passes locally and fails by name against a
  fake QEMU without `user`; a ramdisk boot with a relative `MINIXRS_NETDUMP` wrote its capture where
  CI expects it, `netdump: ok tx=1 rx=1`; `boot-relevant.sh` self-test 14/14 unchanged. **Finding —
  the plan was wrong:** `qemu-system-aarch64 -netdev help` exits 1 ("No machine specified") and
  lists nothing, so the plan's guard would have failed every runner; the guard is `-M none -netdev
  help`. **Rulings:** (a) `-M none` in the guard. (b) The capture check is its own step, so a
  failure there hides no backend comparison. (c) The self-test shares the link checker's step, so
  under `bash -e` a link self-test failure hides it. *If wrong:* split the step. (d) `fmt` counted
  as four blocking checks. (e) Captures relative, beside the logs, as `fb-<boot>.*` are. **Verified
  by the coordinator, for Task 8:** QEMU's `info network` with no network option shows a default
  `virtio-net-pci` on an unrestricted slirp; with `-netdev … -device virtio-net-device` the default
  NIC is gone. So every boot before this slice carried a hidden PCI NIC, and the reason `ci.yml`'s
  install step and `ci.md` give for `ipxe-qemu` (`efi-virtio.rom` for that default NIC) no longer
  holds. Also stale: `.gitignore` ignores neither `fb-*.ppm` nor `net-*.pcap`.

- **Task 5 (2026-12-05; no commit of its own — nothing in the tree changed).** At `ed01dfd`, musl
  flavour, fed and typed, 600 s, one boot at a time on a quiet host (load 1.3–2.6 on 14 cores; final
  IPC counters 54–55 M in all four full boots, so none starved). **Disk:** `check-boot-log.sh disk`
  PASS, 224 checks; `netdump: ok tx=1 rx=1`; the capture holds exactly the request (42 bytes) and
  the reply (64 bytes, 34 µs later), and the log has no `type=0x86dd` — `ipv6=off` holds over a full
  boot (spec §7). **Reboot:** PASS, 7 checks, `persist gen=1`. **Ramdisk:** PASS, 224 checks;
  `netdump: ok tx=1 rx=1`, the same two frames. `diff-backends.sh` PASS. Screen: disk `typed=yes`
  (look 1) and `scrolled=yes` (look 9); ramdisk look 1 and look 8. Every run-locally gate in
  `ci.md`: fmt, dprint, both self-tests (15/15, 19/19), links (715, 0 broken), clippy in all four
  forms, `cargo test` (1604 passed, 1 ignored), `cargo miri test` over CI's nine crates (922 passed,
  6 ignored, 11 min 38 s), header generation and syntax checks, headers `diff -r`-identical to the
  merge base, `cargo audit`, `cargo deny`, `check-dco.sh` (11 of 11 signed off), `shellcheck`,
  `actionlint` (the merge base's four infos). **Boot budget, the prescribed reading** — the last
  required marker, `[diag vfs] pm-exit reset closed=1`, as a fraction of a fixed 600 s log, branch
  and merge base (`80abd60`, its own worktree, sysroot and Limine copied in; `hello` 234 280 bytes
  in both) back to back:

  | Backend | Branch `ed01dfd` | Merge base `80abd60` |
  | ------- | ---------------: | -------------------: |
  | disk    |          57.54 % |              65.49 % |
  | ramdisk |          36.38 % |              42.85 % |

  The branch is not slower; its 6–8 points' lead is inside the ~12 % spread 6.8 recorded between two
  boots of one tree, so it shows nothing either way. A plausible, unproved cause is the hidden
  default `virtio-net-pci` the merge base still carries (Task 4's finding). No timeout moves: about
  345 s against CI's 1200 s. **6.8's debt 22 is paid** by this reading. **Ruling:** the merge base
  was built in a worktree, against `build-and-boot.md`'s advice (a worktree build once packed no
  `worker`), with the sysroot and Limine copied in; the base boots passing all 213 of their markers
  with `hello` at its musl size is the evidence the build was whole. *If wrong:* the base figures
  are from a different build than `main`'s, and the reading is retaken in the main checkout.

- **Task 6 (2026-12-05; no commit of its own — every mutation reverted).** All nine of spec §3, one
  at a time at `6acecfd`, stub-free 60 s boots each with its own capture, reverted by snapshot and
  restore (`testing-and-markers.md`'s rule, which overrides this plan's "`git checkout`"), the tree
  verified empty after each; plus a variant, 4b. A clean boot after the last shows the five lines
  and `netdump: ok tx=1 rx=1`; 54 host tests pass.

  | #  | Mutation                                  | Predicted (spec)                         | Observed                                                                            | Moved?                                 |
  | -- | ----------------------------------------- | ---------------------------------------- | ----------------------------------------------------------------------------------- | -------------------------------------- |
  | 1  | RX buffers not chained before `DRIVER_OK` | `rx ok` absent; reply still captured     | no `rx ok`; `netdump: ok tx=1 rx=1`; `virtio ok … rxq=8` unchanged                  | yes                                    |
  | 2  | RX buffer not re-posted                   | nothing moves                            | nothing moves; 54 tests pass                                                        | nothing moves                          |
  | 3  | line not re-armed                         | the second completion's line absent      | nothing moves: both completions arrive in the first interrupt                       | **nothing moves** (contradicts)        |
  | 4  | `MAC` not requested (call site)           | `features=0x100000000`, `mac=` unchanged | `virtio FAIL step=features why=no-mac accepted=0x100000000`; capture empty          | **moved differently** (contradicts)    |
  | 4b | as 4, refusal bypassed too                | (the spec's 4)                           | `virtio ok features=0x100000000 … mac=52:54:00:12:34:56`; NIC works                 | yes, as the spec's 4                   |
  | 5  | boot frame's Ethernet source zeroed       | `netdump: FAIL`; reply absent            | `netdump: FAIL tx: no boot frame`; slirp replies to `00:…:00`; `rx ok` still prints | **moved, reply present** (contradicts) |
  | 6  | 12-byte header not written (call site)    | `netdump: FAIL`                          | `netdump: FAIL tx:`; a junk 802.3 frame; no `rx ok`; `tx ok len=42`; 54 tests pass  | yes                                    |
  | 7  | `decode_rx` does not strip the header     | `len` 12 longer, wrong `type`            | `rx ok len=76 type=0x5254 n=1`; 5 host tests fail                                   | yes                                    |
  | 8  | kernel: `GET_FRAMEBUFFER` open to virtio  | `getinfo.deny FAIL`                      | `[diag vnet] getinfo.deny FAIL case=0 rc=0`; TTY's battery unchanged                | yes                                    |
  | 9  | `rx ok` cap removed                       | host test fails; boot unchanged          | 2 host tests fail; boot unchanged                                                   | yes                                    |

  **Why the three contradict.** *3:* QEMU hands the request to slirp, slirp answers at once, and the
  reply is in `receiveq1` before the guest takes the interrupt, so one `on_interrupt` walks both
  queues. With the re-arm removed no second interrupt can come, so both lines printing proves both
  completions were taken in the first. **The re-arm is proved by no boot** — the probe causes one
  interrupt, and a probe proves as many events as it causes. The only later frame was slirp's IPv6
  RA, which §7 turned off; it came at ~438 s of a stubs-on boot and never in a 60 s stub-free one,
  so keeping it would not have given mutation 3 a reliable marker either. Held by reading against
  `driver-rt`'s crate docs, as 6.8's mutation 12 was; owed to whichever slice first receives more
  than one frame — a debt, recorded in the phase file. *4:* the spec's prediction ignored
  `vnet_features`' refusal (Task 1's ruling a); 4b confirms the spec's sub-claim that QEMU's
  configuration space holds the MAC whether or not `MAC` is negotiated. *5:* slirp answers the
  request's Ethernet source, and the driver reports it because the device is promiscuous (no control
  queue, so nothing turns it off — read, not checked in QEMU's source) and `decode_rx` does not look
  at the destination. Only `check-netdump.py` catches this mutation. **Also found:** `rxq=` prints
  the queue's size, not buffers posted (mutation 1), and `main.rs`'s module doc says otherwise — a
  stale claim for Task 8. Mutation 6, at the call site, fails no host test (the call-site-against-
  helper distinction): only the capture catches it. A tick byte sometimes lands before a `[diag
  vnet]` line (`v[diag vnet] virtio ok …`); the substring checks are unaffected.

- **Task 8 (`abf6b9e` the book, `c0acbce` conventions and comments, the trackers in the commit
  after).** Documentation from source, the trackers, and the stale-claim sweep; the whole-branch
  review is the coordinator's, after. **Book:** a `virtio-net` section in the drivers chapter
  (packet I/O only, bring-up, the seven pages, the boot frame, receiving, what a caller hears, what
  the log and the capture prove) and four-driver corrections through it; "The network card" in the
  boot chapter, with the module row, the command line and the default NIC's removal; the "planned /
  stub" claims in introduction, roadmap, architecture, IPC, MINIX 3 mapping and build. **Docs:**
  `build-and-boot.md` (four devices; "The network card": bus 24, slirp, `MINIXRS_NETDUMP`, reading a
  capture with the checker or `tcpdump`), `testing-and-markers.md` (224; the card's six lines; "The
  network capture"; mutation 3 as the probe rule's case), `servers-and-drivers.md` (16 crates; `ds <
  vnet`; "A driver with no band"), `kernel.md` (the too-wide probe exists), `ci.md` and `ci.yml`
  (`ipxe-qemu`'s reason gone; 16 nested builds), `qemu-run.sh`'s header, `main.rs`'s and the marker
  file's `rxq=` claim (mutation 1) and the marker file's stale IPv6 RA text, `.gitignore`.
  **Trackers:** 6.9 checked in both; "milestone" kept on 6.9, "closes Phase 6" on 6.10, "stretch"
  dropped; the phase file's 6.9 section, its budget outcome, 6.7's debt 3 and 6.8's debt 22 struck
  as paid, 6.2's debt 3 and 6.8's debt 6 re-pointed to the first slice that allocates a network
  band, ten debts of 6.9's. **Sweep left alone, deliberately:** dated ledger entries and past slice
  sections (6.2's "bus 24 inferred", the 6.6/6.8 "no ELF in slot N" measurements, H1's history);
  `docs/plan.md`'s legacy "QEMU flags for aarch64 dev" block; the book's Phase 6/7 status lines
  (N12). Gates: `dprint check`, `check-md-links.py` (0 broken), `cargo fmt --check`, clippy on
  `minixrs-virtio-net`, `shellcheck tools/qemu-run.sh`, `actionlint` (the four `SC2094` infos).
  **Rulings:** (a) `ipxe-qemu` kept and its comments corrected (the coordinator's); *if wrong:* CI
  installs a package it does not need. (b) 6.9's box checked with Task 7 pending, as 6.8 did with
  K14; *if wrong:* the tracker says done before the hand check. (c) Every book claim 6.9 falsified
  was fixed, not only the drivers chapter, leaving only the Phase 6/7 status lines to 6.10; *if
  wrong:* a reviewer finds the scope wider than §4 listed. (d) `.gitignore` also ignores
  `fb-*.verdict` and `fb-*.rc`, root-anchored; *if wrong:* two lines to drop. (e) `[devmap]` /
  `[dma] vnet` are described in the book as printed and not required, rather than made required
  here; *if wrong:* two marker lines (debt 10).

- **Task 7 — pending, the user's.** The window boot types into QEMU's window, by hand, as 6.8's K14
  boot was; it is not done and not claimed until the user has run it.

- **Whole-branch review and fix round 1 (2026-12-05).** A fresh reviewer given the branch diff, the
  spec and the Review Focus, nothing else. **No code bug** in the driver; every Review Focus item
  verified clean, the layout arithmetic redone by hand, every forbidden substring checked against
  every required line, the 224 total recounted. Six findings, all fixed here: (1)
  **`check-netdump.py` never required `tx=1`** though the spec, `ci.md` and `ci.yml` say it does — a
  re-sent boot frame would have passed with `tx=2`. Fixed by the spec's reading: more than one boot
  frame is `FAIL tx:`; a "boot frame sent twice" self-test case observed failing first (`got
  netdump: ok tx=2 rx=1`, 19/20), then 20/20; both of Task 5's captures still `ok tx=1 rx=1`. (2)
  `book/src/architecture/` still called virtio-net a stub. (3) The drivers chapter said *every* boot
  prints all eight `[devmap]`/`[dma]` lines; the `nodisk` boot cannot print `vblk`'s — rescoped to
  both full boots. (4) "Padded to Ethernet's minimum" (twice): the minimum without FCS is 60; the 64
  is slirp's. (5) The self-test's count: 19 capture cases plus the builder check. (6) The self-test
  comment claimed a comparison with `frames.rs`; it compares the script's own literal (debt 9
  stands). Swept by phrase across `book/src`, `docs/conventions` and `tools`; `book/book` is built
  output and not tracked.

- **Fix round 2 — SonarCloud duplication (2026-12-06).** The required gate failed at 3.1%
  duplication on new code (limit 3%): bring-up steps 1–3 were one ~89-line block copied nearly
  verbatim in all four virtio drivers. The user chose one `driver-rt` helper for all four. **What
  changed:** `drivers/driver-rt/src/adopt.rs` — `adopt(expected_id: u32) -> Option<Adopted>`, with
  `Adopted { transport, region, run, intid, slot }`; the drivers' blocks became one call (net −89,
  blk −89, console −90, input −89 lines inside `bring_up`). **The four copies differed only in
  comments** (which queue the SAFETY comment and the cookie note named, and the step number of the
  first split); every printed string and every byte peeked was identical, and none cleared the
  stamp, so nothing needed parameterising beyond the `DeviceID`. **Pure half, test-first:**
  `AdoptFail`'s `Display` (every line, byte for byte), `mmio_verdict`, `dma_verdict`, `run_verdict`,
  `cookie_verdict`, `id_verdict` and the once-latch — eight host tests, observed failing against
  stubs (8 failed), then passing; `cargo miri test -p minixrs-driver-rt` 171 passed. **Verified:**
  `cargo test` on driver-rt and the four drivers (171/85/38/86/54), the three CI-form clippies, `fmt
  --check`, `dprint check`, `check-md-links.py` (0 broken), `cargo doc -D warnings` on driver-rt. A
  stub-free boot: every `[diag vblk|vcon|vinput|vnet]` line identical to Task 6's `final.log`,
  capture `ok tx=1 rx=1`. A musl fed+typed disk boot: `check-boot-log.sh disk` all 224 PASS,
  `netdump: ok tx=1 rx=1`, the dumper `PASS typed=yes … scrolled=yes`. A normalised-window script
  (≥10 code lines shared across the four `main.rs`) dropped from 115/99/131/131 lines to
  56/40/72/72; what is left is the `negotiate` error match (~22 lines) and the IRQ-deny block,
  outside this round's scope. **Mutation:** `cookie_verdict` accepting any word — predicted to move
  nothing on a healthy boot and to fail `only_the_stamp_for_this_pa_passes_the_cookie_check`;
  observed exactly that (the stub-free boot's verdict lines identical, capture ok; that one test
  failed, 8 passed); restored from the scratchpad snapshot, `diff -q` clean, `grep -rn MUTATION`
  empty. **Rulings:** (a) the drivers' bring-up `unsafe` moves into `driver-rt` — `adopt.rs` becomes
  the crate's third `unsafe` module, and the convention and the book say so; *if wrong:* the two
  calls move back into four drivers and the duplication returns. (b) `adopt` is a **safe** function,
  made sound by a once-per-process `AtomicBool` latch; a second call prints a **new** line, `virtio
  FAIL step=adopt again`, that no current path can reach; *if wrong:* an `unsafe fn` instead, and
  each driver keeps one `unsafe` call. (c) A misaligned or short run is now refused *before*
  `DmaRegion::new` rather than after — same line, no adoption of a run about to be dropped; *if
  wrong:* nothing observable. (d) `Adopted` carries `run` as well as `region`, because every driver
  prints `run.len` after the region is consumed; *if wrong:* one redundant field. (e) The remaining
  `negotiate`/IRQ-deny clones left alone; *if wrong:* the gate still fails and they are the next
  round.

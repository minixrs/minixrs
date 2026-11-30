# Slice 6.8 — `virtio-input` keyboard: sub-milestone, non-headless boot

**Status:** approved 2026-11-27. **Phase file:**
[`phase-6-virtio.md`](../../plans/phase-6-virtio.md#slice-68-virtio-input-keyboard--sub-milestone-non-headless-boot).
Decisions here are labelled `K1…K17`; the phase's `H1…H12`, 6.2's `T1…T14`, 6.5's `R1…R12`, 6.6's
`C1…C14` and 6.7's `F1…F13` stay in force and are cited by their own labels.

**Goal:** a key pressed on a virtio keyboard becomes a byte from `read(0)` and a character on the
screen. The key travels `virtio-input` driver → `NOTIFY` → TTY's `CDEV_READ` pull → TTY's keymap →
the input ring the PL011 already fills → VFS's parked read; TTY echoes it to the console on the way.

The phase file locks this much: the driver is its own process on slot 13 against a
`virtio-keyboard-device`; delivery is H8's notify-then-pull over the existing `CDEV_READ`, with no
new request number; the driver delivers raw key codes and TTY owns the keymap. 6.5's R12 adds where
TTY's notification arm goes and that echo arrives here, canonical mode in Phase 7. Everything else
below is this slice's own design.

---

## 1. What exists, and what 6.8 changes

Verified against `main` at `db91602`.

| Where                                   | Today                                                                 | After 6.8                                                                                                            |
| --------------------------------------- | --------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `drivers/virtio-input/`                 | does not exist; slot 13 has no ELF                                    | the driver: `main.rs`, pure `bringup.rs` / `events.rs`, `build.rs`, `user.ld`, branded; a workspace member (K2–K6)   |
| `kernel/build.rs`                       | 15 archive rows (14 ELFs); `vcon` sits after `vblk`                   | `+` a `minixrs-virtio-input` row for proc 13, after `vcon` (K2)                                                      |
| `kernel-shared`                         | `VINPUT_PROC_NR`, `VIRTIO_ID_INPUT`, the `vinput` driver row          | `+` `input.rs`: the 4-byte `KeyEvent` record; `+` `CDEV_MINOR_KBD`; neither emitted into the C headers (K6, K16)     |
| `drivers/driver-rt` `transport.rs`      | `config_read_raw`: aligned 32-bit reads only (6.2's debt 2)           | `+` `config_read_u8` / `config_write_u8` / `config_write_then_read_u8`, byte-wide on MMIO (K4)                       |
| `drivers/driver-rt`                     | `cookie_ok` and `reply` copied into `virtio-blk` and `virtio-console` | one copy each, used by all three virtio drivers (K5; 6.6's debt 10)                                                  |
| `drivers/tty` `main.rs`                 | a `NOTIFY` not from `HARDWARE` is dropped; no grant pool; no echo     | a keyboard arm that pulls until `EAGAIN` (K7, K8); a `GrantPool<1>`; echo of keyboard input (K10)                    |
| `drivers/tty` library half              | `grid`, `font`, `paint`, `reply`                                      | `+` `keymap`: evdev key code and modifier state → byte, pure and host-tested (K9)                                    |
| `servers/vfs`                           | sends `vinput` nothing                                                | `+` the `kbd.deny` probe, last in the prologue: its `CDEV_READ` to `vinput` must answer `EPERM` (K6)                 |
| `userland/init`                         | the `read(0)` child reads the serial probe, prints `stdin ok`, exits  | it then reads a second line — the keyboard's — prints `kbd ok n=14`, exits (K12)                                     |
| `tools/qemu-run.sh`                     | blk on bus 0, console on bus 8, `ramfb`, QMP                          | `+` `virtio-keyboard-device` on bus 16, on every boot (K1)                                                           |
| `tools/fbcheck`                         | `dump`, `check`, `dump-and-check [--scrolled]`                        | `+` `type <sock> <text>` (QMP `send-key`), `+` `--typed <row>` / `--was-typed <row>` on the checks (K13)             |
| `tools/screendump.sh`, `ci.yml`         | waits for `stdin ok`, then looks until a scrolled screen passes       | types the probe in init's quiet stretch, waits for `kbd ok`, requires a `typed=yes` dump, then looks as before (K13) |
| kernel, `Message`, call numbers, errnos | —                                                                     | unchanged (K16)                                                                                                      |

Facts the design rests on:

- **Slot 13 is already wired.** `VINPUT_PROC_NR`, its `BootEntry` row, priv slot, `ipc_to` bits,
  `VIRTIO_DRIVERS` row (`VIRTIO_ID_INPUT = 18`, name `vinput`) and DMA run all landed in 6.2 (H1).
  Every boot server is `SRV_T` with `ipc_to` over every active slot, so the two edges H8 names —
  `vinput` → TTY for the `NOTIFY` and the reply, TTY → `vinput` for the `SENDREC` — are already
  open. Nothing in `kernel/src` changes.
- **The kernel never delivers a notification as the reply to a `SENDREC`** (6.5's R9). TTY will
  `SENDREC` a driver that notifies it; this is the second process pair with that shape.
- **TTY drops any `NOTIFY_MESSAGE` that is not from `HARDWARE`**, ahead of its request dispatch
  (`main.rs`, the comment naming this slice). The keyboard arm replaces that drop for one source.
- **TTY has never been a grant-giving client.** It holds `SYS_SAFECOPY` and no `GrantPool`. A pull
  needs one writable grant on its staging buffer.
- **`DmaRegion::buf` hands out any number of disjoint handles from one page**, and `VirtQueue` keeps
  up to `QUEUE_SIZE` = 8 chains in flight. Eight 8-byte event buffers need no `driver-rt` queue
  change (6.2's debt 3 is not touched).
- **QEMU 11.0.3 has `virtio-keyboard-device`** on the virtio bus (`-device help`).
- **`fbcheck` already owns a QMP client** (`qmp.rs`: connect, capabilities, execute, classify).
- **QMP serves one client at a time.** Whatever types keys and whatever takes dumps must be one
  sequence, not two scripts.
- **A `CDEV_WRITE` is written to the console whole before TTY receives its next message**, so echo —
  which happens between messages — cannot split a line another process wrote in one write.

Not verified, because only running the slice can — each is a measure-first step (K15):

1. What edk2 and Limine do with a virtio keyboard: whether the firmware binds it (recent edk2 ships
   a `VirtioKeyboardDxe`), and what `Status` it holds when the kernel starts.
2. The device as QEMU presents it without negotiation beyond `VERSION_1`: `eventq` is queue 0; its
   `QueueNumMax`; that a key is one `EV_KEY` event and one `EV_SYN`, 8 bytes each, one per buffer;
   whether QEMU ever sends `value = 2`; what it does with an event when no buffer is posted; and
   that leaving `statusq` (queue 1) unconfigured is tolerated.
3. The configuration space: that `select` / `subsel` writes and `size` reads work byte-wide through
   the MMIO transport, and what `ID_NAME` and the `EV_BITS` bitmaps hold for a keyboard.
4. How `send-key` paces: whether a second command inside the first's hold time is queued or lost,
   and the smallest gap between keys that never drops one under a loaded TCG boot.
5. How busy the console is in the seconds after `stdin ok`: whether fourteen echoed bytes can land
   on one screen row with nothing else between them (K13's fallback depends on it).

---

## 2. Decisions

### K1 — the device: one `virtio-keyboard-device` on bus 16, attached to every boot

`qemu-run.sh` gains, unconditionally, `-device virtio-keyboard-device,bus=virtio-mmio-bus.16`, and
`BUS_VINPUT=16` joins `BUS_VBLK=0` and `BUS_VCON=8` under H2's one-device-per-page rule. Every boot
— disk, ramdisk, reboot, hand-run — has the keyboard, so `[virtio] slot=16 … drv=vinput` is a common
required marker and there is no keyboard-less configuration to keep green. With
`MINIXRS_DISPLAY=window` it is the machine's only keyboard, so keys typed into the window reach it;
`-serial stdio` is untouched.

*Rejected:* attaching it only for window boots (two machine shapes; CI would never run the driver);
`usb-kbd` (no USB stack); `virtio-keyboard-pci` (no PCI until Phase 8).

### K2 — the crate: `virtio-console`'s shape

`drivers/virtio-input`, binary `minixrs-virtio-input`, DS name `vinput`: a `main.rs` that owns every
device and IPC touch, and two pure host-tested modules — `bringup.rs` (the DMA layout, the
is-it-a-keyboard verdict) and `events.rs` (decoding a used buffer, the record ring). `build.rs` and
`user.ld` are byte copies of `virtio-console`'s. Its archive row follows `vcon`'s. It needs two
links in the start order: `ds < vinput`, because it publishes its name at start-up, and `vinput <
vfs`, because the denial probe §3 asks for is a blocking `CDEV_READ` from VFS's prologue to a peer
named by boot endpoint, so the driver has to be packed before VFS. Nothing looks it up (K7), and no
marker polices the row's place: a `vinput` packed later only keeps VFS waiting until it reaches its
receive loop.

It publishes to DS unconditionally, as `vcon` does (C4). What a caller hears is decided in this
order, device or no device: `EPERM` for any caller that is not TTY (K6) — the gate is first so that
a foreign caller learns nothing; `ENOSYS` for a request that is neither `CDEV_READ` nor
`CDEV_WRITE`, as `vcon` answers; and only then, without a working device — none assigned, or a
failed bring-up — `ENXIO` to every `CDEV_READ` and `CDEV_WRITE`, well-formed or not.

### K3 — bring-up: no features, `eventq` only, eight buffers

`negotiate(&mut t, 0)`: virtio-input defines no feature bits. Only `eventq` (queue 0) is sized and
enabled; `statusq` carries LED state toward the device and this driver sends none. The DMA layout is
two pages: the queue, and one page holding `min(QueueNumMax, 8)` event buffers of 8 bytes each, all
posted device-writable before `DRIVER_OK` is followed by the first notify. One verdict line: `virtio
ok features=… evq=… slot=… name=…`, or `virtio FAIL step=…`, or `no device`.

*Rejected:* enabling `statusq` and leaving it empty (a second queue page and a second walk in the
handler, for a queue nothing uses — to be revisited only if K15.2 finds QEMU requires it).

### K4 — configuration space is read, and 6.2's debt 2 is paid here

A mouse and a tablet are `DeviceID` 18 as well. The driver therefore asks the device what it is:
`select = EV_BITS`, `subsel = EV_KEY` must report a non-empty bitmap, and `subsel = EV_REL` and
`EV_ABS` must each report `size = 0`. Anything else is `virtio FAIL step=kind`. It also reads
`ID_NAME` for the verdict line. `select`, `subsel` and `size` are `u8` fields, and two of them are
*written* — so `Transport` gains `config_read_u8` and `config_write_u8`, implemented on MMIO as
byte-wide volatile accesses, with the generation-checked retry `config_read` already has. The bitmap
and the name are read byte by byte through the same call.

This is the first driver with a sub-word field it must touch, which is what the debt was waiting
for.

*Rejected:* trusting `DeviceID` alone (a mouse on bus 16 would be driven as a keyboard and its
button events mapped as keys); reading the bitmap with the existing 32-bit reads (virtio requires
the access width to match the field).

### K5 — `cookie_ok` and `reply` move into `driver-rt` (6.6's debt 10)

This is the third virtio driver; the two helpers get one home and `virtio-blk` and `virtio-console`
switch to it. Mechanical, behaviour-preserving, its own commit.

### K6 — what the driver serves: `KeyEvent` records, to TTY alone

The interrupt handler acknowledges, walks `eventq` to empty and re-arms in `driver-rt`'s order. Each
used buffer must be exactly 8 bytes — any other length, like any `QueueFault`, breaks the device
(`virtio FAIL step=io`, `EIO` from then on; this is also what stops a zero-length-element spin,
6.6's debt 11, from applying here). An `EV_KEY` event becomes one record in a 64-record ring; every
other type is discarded; the buffer is re-posted at once, with one queue notify per walk. A full
ring drops the newest record and counts it. The walk has no bound on its turns: it ends when the
used ring is empty, so a device that completes buffers as fast as they are re-posted keeps the
driver in it — a ruling of section 5, added at the whole-branch review.

The record is `kernel-shared::input::KeyEvent`, 4 bytes: `code` (`u16` LE, a Linux evdev key code),
`value` (`u8`: 0 release, 1 press, 2 repeat), one zero byte. evdev codes are the vocabulary because
they are what the device speaks and what any later keyboard source can be translated to — H8's "a
second keyboard source is a second driver, not a second keymap".

`CDEV_READ` on minor `CDEV_MINOR_KBD` (0) follows `driver-rt::cdev`'s order with one addition: the
copy is `min(want, buffered)` rounded **down** to whole records, peeked, copied, then consumed; a
non-zero request shorter than one record is `EINVAL`. `CDEV_WRITE` is `EINVAL` — a keyboard takes no
bytes. And **every request from an endpoint other than TTY's is `EPERM`**: keystrokes go to the
terminal driver and nowhere else. The waiter is therefore always TTY, and it is **seeded** with
TTY's endpoint at start-up, so the first key notifies without TTY having asked first.

*Rejected:* the 8-byte virtio event verbatim (binds TTY to one transport's framing and ships `SYN`
noise across IPC); bytes after a keymap in the driver (H8 locks the keymap in TTY); TTY priming the
waiter with a start-up `CDEV_READ` (a boot-order edge `vinput < tty` that the seeded waiter makes
unnecessary); serving any caller (the "last asker wins" waiter, 6.5's debt 6, would let any server
divert the keyboard).

### K7 — TTY identifies the keyboard by its boot endpoint

The arm fires for `m_type == NOTIFY_MESSAGE && m_source == boot_endpoint(VINPUT_PROC_NR)`. No DS
lookup: TTY starts before `vinput`, so a lookup could only happen lazily inside the notification
arm, and no Phase 6 driver can exit or restart, so the answer could never differ.

### K8 — the pull, and what TTY will not answer

On the keyboard's notification TTY loops: grant its staging buffer writable to `vinput`, `SENDREC` a
`CDEV_READ` for `CDEV_MAX_IO` bytes, revoke; feed each record through the keymap (K9) and push what
comes out into the input ring; stop at `EAGAIN`. Then, exactly as after a serial interrupt, the
waiter is notified if bytes arrived. The grant pool is a `main`-frame `GrantPool<1>`.

The first pull that returns records prints `[diag tty] kbd ok n=…`, once per boot. **`n` counts
record bytes, not typed bytes**: it is that `CDEV_READ`'s answer, a whole number of 4-byte records
and never zero. The probe's first key is Shift, which types nothing, so a count of typed bytes read
`n=0` on exactly the boots that work. It was 4 or 8 in the boots first measured and 12 or 16 in
boots on a loaded host, depending on how many key edges were queued, so the marker is asserted as a
prefix, up to `n=`.

A fault ends the walk short of `EAGAIN` and prints one `[diag tty] kbd FAIL …` line, once per boot.
There are five spellings: `grant rc=…`, `sendrec rc=…`, `revoke rc=…`, `pull rc=…` (any answer of
zero or below other than `EAGAIN`) and `pull count=…` (a count that is not whole records, or more
than was asked for). Each ends the keyboard for the boot as well: nothing re-primes `vinput`'s
waiter after a fault.

The walk runs to `EAGAIN` with no cap: stopping earlier would leave `vinput` owing no notification
and the keyboard dead — which is what a fault does, and why each one prints its line. It is bounded
by typing speed; `vinput` never blocks, so TTY's `SENDREC` returns at once.

**A message from `vinput` that is not a notification is dropped, never answered.** `vinput` is never
TTY's client, so nothing it sends outside a reply can be a request — and this takes TTY's side out
of the answer-each-other-for-ever exchange for the new pair (6.5's debt 9). That is a narrowing, not
the general fix: every other pair is as exposed as before, and the debt keeps its owner-less
"reply-shaped messages are never answered" change.

`CDEV_READ`'s `EIO` rule is unchanged: it follows the serial line alone. A boot whose PL011 line is
dead refuses reads even with a working keyboard. That is the serial-primary arrangement showing
through, and it is left for the slice that reverses it (K17).

### K9 — the keymap: US QWERTY, in TTY's library half

`minixrs_tty::keymap`: `Keymap::feed(code, value) -> Option<u8>`, pure, `unsafe`-free, host-tested.
It tracks left and right Shift, left and right Ctrl, and a Caps Lock toggle. A press (or repeat) of
a mapped key yields one byte: letters, digits and punctuation with their shifted forms; Space; Enter
→ `\n`; Tab → `0x09`; Esc → `0x1B`; Backspace → `0x7F`; Ctrl with a letter or one of `@ [ \ ] ^ _` →
the control code. Caps Lock inverts Shift for letters only. Releases matter only for modifiers.
Everything else — Alt, Meta, function and arrow keys, the keypad — yields nothing.

No auto-repeat is generated: QEMU sends none (to be confirmed, K15.2) and no user-space driver holds
an alarm.

*Rejected:* a loadable keymap (no consumer); arrow keys as escape sequences (Phase 7, with the line
discipline that would interpret them).

### K10 — echo: keyboard input only

A byte that came from the keyboard and that the input ring **accepted** is echoed through
`console_write` if it is printable ASCII (`0x20..=0x7E`) or `\n`. Nothing else is echoed: no `^X`
notation, no erase for Backspace, no `\r`. A byte the full ring dropped is not echoed, so the screen
never shows input no reader will get. The decision is a pure function in `input.rs`; the bytes of
one pull are echoed in a single `console_write`, called from the keyboard arm alone.

**Serial input is not echoed, and the PL011 receive path is not edited.** The serial line is the CI
and debugging path for now and the secondary console later (K17); its input is a host script's
probe, and echoing it would put that probe on the console of every fed boot for the sake of a path
that is due to be demoted. 6.5's debt 5 is therefore paid for the keyboard — the console somebody
types at — and its serial half passes to the slice K17 names.

*Rejected:* echoing both sources (new console text in every fed boot's log and screen, and a
measure-first step, to improve the temporary path); echoing control bytes (`fbcheck` reads
unprintable bytes and bare `\r` as failures, and their meaning belongs to Phase 7's line
discipline).

### K11 — `vinput`'s own proof lines

Beyond the bring-up verdict: `[diag vinput] key ok code=…` on the first `EV_KEY` event that decodes
to a record — one whose `value` fits the record's `u8` (K6) — once per boot. With TTY's `kbd ok`
(K8) these are what make the userland proof causal — the bytes `read(0)` returned came through the
driver and the pull, not down the serial line.

### K12 — the userland proof: the `read(0)` child reads a second line

After `stdin ok`, the same child reads until it holds 14 bytes, which must be `Minix.rs kbd!\n` —
`shift-m` and `shift-1` exercise the modifier, the rest letters, a period, a space and Enter. It
prints `minix.rs init: kbd ok n=14` (required in both full boots) or one `kbd FAIL …` line
(forbidden), and exits as it does today. There is **no prompt**: nothing the child writes at `stdin
ok` can be relied on to sit beside an echo that arrives later (K13), so the typed row is the typed
text alone. A host test pins the probe text to the copy the typing script holds, as for the serial
probes. A fed boot nobody types at leaves the child parked on this second read.

After that nothing reads the console until Phase 7's shell: a window boot echoes typing until 256
unread bytes fill the ring.

### K13 — the host proof: type over QMP, and find the typed row on the screen

`fbcheck type <qmp-sock> <text>` sends one `send-key` per character (with `shift` where the
character needs it). `fbcheck check` and `dump-and-check` gain `--typed <row>`: beyond the placement
check, some decoded row of the dump must equal `<row>` **exactly**, from column 0, trailing blanks
aside — read from the pixels alone. That is a part-payment of 6.7's debt 7 for the one row that is
nothing but typed letters. They also gain `--was-typed <row>`, which requires nothing of the screen
and only names the row for the exemption below: the typed row is still on the screen, moving up it,
when the screen first scrolls.

`screendump.sh` becomes one sequence on the one QMP socket: wait for `stdin ok` (two looks, as
today); wait for `minix.rs init: fs.hole ok`; `type` the probe; wait for `kbd ok`; `dump-and-check
--scrolled --typed 'Minix.rs kbd!'` at once, within its tries; then the scrolled looks, each with
`--was-typed 'Minix.rs kbd!'`. It exits 0 only with both a `typed=yes` and a `scrolled=yes` verdict.

**The typing is gated on the start of init's leak battery**, the stretch between `fs.hole ok` and
`fs.leak ok` in which init is the console's only writer and writes nothing (59–76 s, measured). A
typed row is clean only there. `stdin ok` is no gate: it is on the feeder's wall clock while init's
prologue is on the guest's, so on a slower host init's next lines land in the middle of the row. And
after the boot's last required marker the demo rotation prints for the rest of the boot, which is
why the fallback this decision first named — typing at the last marker — does not exist. It follows
that **the typed look needs a stubs-on boot**: stub-free, the rotation never leaves the console
quiet. Stub-free boots still prove the three serial lines.

**The pace has one lower bound and, by a rule added to the checker, no upper one.** Lower: `vinput`
posts 8 event buffers, with the stubs on it is serviced once per 50 ms scheduling round, and QEMU
drops silently an event that finds no buffer — a key every 49 ms lost nothing locally, every 38 ms
lost keys. Upper, as first built: TTY echoes one character per round and the kernel writes about
five tick bytes to the serial line per round, so the serial log holds the typed row with tick bytes
between its letters, and placement forgives 120 per row; at one key per 500 ms the row holds 415
(measured; 70 at a key every 79 ms). A pace squeezed between those two bounds on one machine is not
a CI gate, so **a row that is exactly the text `--typed` or `--was-typed` names is exempt from the
120 cap**: its content has been compared, cell for cell, with a string the caller supplied, and all
that placement still has to say is that it lies in the console stream, in order, where its
neighbours put it. Every other row keeps the cap. The dumper types at 100 ms down and 400 ms apart —
ten times the slowest period that dropped nothing — which is 7 s inside a window of at least 59.

*Rejected:* typing from `feed-console.sh` (a second QMP client); proving echo from the serial log
(echo arrives a byte at a time with kernel trace lines between the bytes, so no `grep` finds it —
the screen is the only place the row exists whole); a new host tool for `send-key` (`fbcheck`
already holds the QMP client); a prompt before the typed text (above); a fast pace under the
existing cap (35 ms down and 35 apart passed locally with about 1.6x to spare on each side, and
would drop keys on a slower runner); 64 event buffers (needs `driver-rt`'s queue depth, 6.2's debt
3, which 6.9 owns).

### K14 — the non-headless boot

`MINIXRS_DISPLAY=window cargo run …` is the sub-milestone: the console on the framebuffer, and keys
typed into the window echoed there and delivered to `read(0)`. It cannot be automated beyond K13 —
QMP `send-key` enters at the same input layer a window's key events do — so it is a hand check, by
the user, recorded in the phase file with its date.

### K15 — measure first

Task 0 of the plan boots with the device attached and no driver, then with a bring-up-only driver,
and records the five unverified facts of §1 in the phase file before any design above is built on. A
measurement that contradicts a decision corrects the spec's operative text in the same branch.

### K16 — D8: additive, and the generated headers do not move

`CDEV_MINOR_KBD`, `KeyEvent` and the evdev constants are Rust-only; no `Message` layout, call
number, endpoint or errno changes. The generated C headers are diffed against `origin/main` and must
be byte-identical.

### K17 — serial stays primary here; nothing in this slice leans further on it

The serial line being the primary console — every boot marker on it, the boot sequence shown there —
is temporary: it holds until x86_64 lands (Phase 8), after which the framebuffer becomes primary and
serial secondary. That reversal is deferred because it is hard to debug before both architectures
boot. This slice does not start it and does not build against it:

- nothing new is added to the PL011 path — no echo (K10), no change to its `EIO` rule (K8);
- the new proof's durable half is on the screen and through the keyboard (`typed=yes`, K13); its
  serial markers are the same scaffolding every other slice's are;
- two arrangements here are serial-primary and are recorded as debts owned by the reversal: reads
  answering `EIO` by the serial line alone (K8), and the keyboard proof running only after the
  serial probe has been fed (K12).

---

## 3. Verification

| Behaviour                                           | Proof                                                                                                                                               |
| --------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| The probe assigns the keyboard to slot 13           | marker `[virtio] slot=16 … id=18 ver=2 drv=vinput` (all boots)                                                                                      |
| Bring-up, the kind check, byte-wide config access   | marker `[diag vinput] virtio ok …` (all boots); host tests of the verdict; `driver-rt` mock-transport tests of `config_read_u8` / `config_write_u8` |
| Event decoding, the record ring, whole-record reads | host tests in `events.rs`                                                                                                                           |
| A key reaches the driver                            | marker `[diag vinput] key ok code=42` (fed boots with the dumper beside them)                                                                       |
| Notify-then-pull                                    | marker `[diag tty] kbd ok n=`, a prefix (fed boots with the dumper beside them)                                                                     |
| Keymap, modifiers                                   | host tests in `keymap`; the probe's `M` and `!`                                                                                                     |
| Bytes arrive from `read(0)`                         | marker `minix.rs init: kbd ok n=14` (fed boots with the dumper beside them)                                                                         |
| Echo is on the screen                               | `fbcheck: ok … typed=yes` on both full boots; host tests of the echo rule and of `--typed`                                                          |
| `send-key` commands are well formed                 | host tests in `fbcheck`'s `qmp.rs` against its mock server                                                                                          |
| Only TTY may read the keyboard                      | a VFS prologue probe: `CDEV_READ` to `vinput` answers `EPERM` (`[diag vfs] kbd.deny ok`)                                                            |
| Nothing regressed                                   | all eight marker files; both full boots, the reboot, `diff-backends.sh`; `scrolled=yes` on both                                                     |

Forbidden lines added: `[diag vinput] virtio FAIL`, `[diag tty] kbd FAIL`, `kbd FAIL`, `kbd.deny
FAIL`.

Mutations, each observed to move its marker or recorded as "nothing moves":

1. `vinput` does not re-post event buffers → the probe stalls inside its first shifted character
   (eight buffers hold two key edges); `kbd ok n=14` absent.
2. `vinput` does not re-arm its line → same.
3. `vinput` never notifies (waiter unseeded) → `[diag tty] kbd ok` absent.
4. TTY stops its pull after the first read instead of at `EAGAIN` → the keyboard goes quiet; `kbd ok
   n=14` absent.
5. TTY does not notify its waiter after a pull → `kbd ok n=14` absent, `[diag tty] kbd ok` present.
6. The keymap ignores Shift → `kbd FAIL`.
7. Echo off → `typed=yes` absent, `kbd ok n=14` present.
8. `vinput`'s source check removed → `kbd.deny FAIL`. Observed to move more than that: VFS's probe
   is answered `EAGAIN` and so replaces TTY as the recorded waiter, the first key notifies VFS, and
   `[diag tty] kbd ok` and init's `kbd ok` are absent too — the "last asker wins" hazard K6 rejects
   serving any caller for, seen in a boot.
9. The kind check removed, booted by hand with `virtio-mouse-device` on bus 16 → `virtio ok` where
   `virtio FAIL step=kind` is due.
10. TTY answers a non-notification from `vinput` → expected "nothing moves" (no such message is
    sent); recorded honestly.

Four more were run at Task 9, one for each of the plan's Review Focus items 1, 5, 12 and 13:

11. `vinput`'s `do_read` consumes the records before it copies them (the call site, not
    `events.rs`'s ring).
12. `vinput` acknowledges the interrupt after the used-ring walk instead of before it.
13. TTY's `accept_keyboard` echoes a byte the full ring refused → host tests of the echo rule.
14. `fbcheck`'s typed-row match is a substring instead of exact → host tests of `--typed`.

All fourteen results, predicted beside observed, are in the
[phase file](../../plans/phase-6-virtio.md#slice-68-virtio-input-keyboard--sub-milestone-non-headless-boot).

Boot budget: typing adds about 7 s of wall clock beside the boot, not inside it. No timeout was
raised. The measurement [`ci.md`](../../conventions/ci.md) prescribes — the last required marker's
byte position as a fraction of a fixed-timeout log, against the same number at the merge base — was
**not** taken: the host was loaded for the whole of Task 8 and both fixed-timeout boots starved.
What was taken instead is weaker: wall seconds to the last required marker, in boots with no fixed
timeout, one at a time, against the merge base in a worktree of its own. The branch's readings sit
inside the spread of two boots of one tree, so nothing shows the slice moving the budget; the
numbers are in the phase file's [Boot budget](../../plans/phase-6-virtio.md#boot-budget), and the
prescribed fraction is owed (6.8's debt 22 there).

---

## 4. Documentation owed in the same PR

- `book/src/drivers/overview.md`: a `### virtio-input` section in the drivers chapter, beside
  `virtio-blk`'s and `virtio-console`'s; the TTY material gains the keyboard arm, the keymap and
  echo; the chapter's driver list. `SUMMARY.md` does not change: the drivers are one chapter. Each
  touched chapter is re-read end to end.
- [`servers-and-drivers.md`](../../conventions/servers-and-drivers.md): TTY as a CDEV *client*; the
  keyboard's TTY-only rule; the narrowed Always-reply hazard.
- [`testing-and-markers.md`](../../conventions/testing-and-markers.md): the typed check and what it
  does and does not prove.
- [`build-and-boot.md`](../../conventions/build-and-boot.md): bus 16, typing in a window boot.
- `tools/qemu-run.sh`, `tools/screendump.sh` and the marker files' commentary.
- `docs/plan.md` and the phase file: 6.8's box, its measurements, what it settled, its debts, the
  dated hand check of K14, and the debts it paid (6.2's 2, 6.5's 5 for the keyboard, 6.6's 10)
  struck where they are listed.

---

## 5. Rulings to check

| #   | Ruling                                                                                 | If wrong                                                                                                                              |
| --- | -------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| K3  | `statusq` is never configured                                                          | Add a second queue page and enable it; bring-up only. No LED support either way.                                                      |
| K4  | A keyboard is "`EV_KEY` bits, no `EV_REL`, no `EV_ABS`"                                | A combined device is refused with `step=kind`; loosen one predicate in `bringup.rs`.                                                  |
| K6  | The wire format is a new 4-byte `KeyEvent` on evdev codes                              | Rust-only and two crates wide; changing it is one PR with no ABI bump.                                                                |
| K6  | `vinput` answers only TTY (`EPERM` otherwise), with a seeded waiter                    | A second consumer (a display server) needs the gate widened and the waiter made a set.                                                |
| K6  | `CDEV_WRITE` to the keyboard is `EINVAL`                                               | Change one arm; nothing writes to it.                                                                                                 |
| K7  | TTY names `vinput` by boot endpoint, not through DS                                    | When drivers can restart, the arm needs a DS lookup — as every boot-endpoint fallback then does.                                      |
| K8  | The pull has no iteration cap                                                          | A device flooding events keeps TTY in the walk; add a cap plus a self-notify to resume.                                               |
| K6  | `vinput`'s interrupt walk of `eventq` has no iteration cap either                      | A hostile or broken device that never lets the used ring empty stalls `vinput` and, if TTY is mid-pull, the console; add a cap.       |
| K8  | Debt 9 is narrowed for this pair, not paid                                             | The silent `ENOSYS` exchange stays one misplaced arm away in every other pair, as today.                                              |
| K8  | `EIO` on read still follows the serial line only                                       | A dead PL011 line disables keyboard reads until the primary/secondary reversal (K17); fold a keyboard-live flag into `can_receive`.   |
| K9  | US layout only; no arrows, function keys, Alt, or auto-repeat                          | Each is additive in `keymap`; auto-repeat needs an alarm source no driver has.                                                        |
| K10 | Only keyboard input echoes                                                             | Typing at a serial hand boot still shows nothing; echo is one call in the PL011 arm away.                                             |
| K10 | Control bytes, `\r` and Backspace are not echoed                                       | Typing Backspace shows nothing until Phase 7; revisit with canonical mode.                                                            |
| K12 | The keyboard proof extends the existing `read(0)` child rather than forking a third    | A keyboard failure cannot hide `stdin ok`, but the two share one reap marker; split into a second child.                              |
| K12 | Nothing reads the console after the proof                                              | A window boot stops echoing after 256 unread bytes until Phase 7.                                                                     |
| K13 | `send-key` lives in `fbcheck`, whose name says framebuffer                             | Rename or split the tool; no behaviour depends on the name.                                                                           |
| K13 | `screendump.sh` types the keys, so the dumper now *drives* the boot it used to observe | A typing fault fails the screen step rather than a feeder step; move typing into its own script and order them.                       |
| K13 | The typing is gated on `fs.hole ok`, the start of init's leak battery                  | A console line added inside that stretch, or a much shorter battery, breaks the typed row; move the gate.                             |
| K13 | The typed row is exempt from the checker's 120-stray cap                               | That one row is placed in the log by order alone; a wrong placement of it needs its exact letters, in order, elsewhere in the stream. |
| K13 | The typed look needs a stubs-on boot                                                   | Screen mutations and a stub-free fed boot cannot use `screendump.sh`'s typed stage.                                                   |
| K12 | No prompt before the typed line                                                        | The row proves the echo, not a prompt-then-echo; a prompt needs a handshake between init and the typist.                              |
| K14 | The window boot is proved by hand, once                                                | A window-only input regression is invisible to CI.                                                                                    |
| K17 | Serial-primary is treated as temporary: no new behaviour on the PL011 path             | If the reversal never comes, serial echo and a keyboard-aware `EIO` are each a small follow-up.                                       |

---

## 6. Out of scope

- Making the framebuffer the primary console and serial the secondary — after Phase 8 (K17).
- Serial echo.
- Canonical mode, erase/kill, signals from `^C`, `ICRNL` — Phase 7.
- A shell or any standing console reader — Phase 7.
- Mouse and tablet devices; LEDs; auto-repeat; non-US layouts.
- The general fix for 6.5's debt 9; TTY's one-waiter limit (6.5's debt 6); a driver exiting.
- `virtio-net` (6.9) and `virtio-gpu` (6.10).

---

## 7. Corrections found in implementation

The decisions above are as approved, apart from K12 and K13, which Task 6's measurements rewrote in
place; K2 and K8, whose operative paragraphs were rewritten after the recorded boots to state what
was built (their entries below keep what each first said); mutation 1's arithmetic, which Task 4
corrected; section 3's mutation list and budget paragraph, which Tasks 8 and 9 corrected; and three
things the whole-branch review corrected — K11's sentence, section 4's first item, and a row and a
sentence added to section 5 and K6. Everything else the built slice does differently is listed here;
the plan's [ledger](../plans/2026-11-27-virtio-input.md#ledger) has each ruling with what it costs
if it was wrong.

- **Section 4 promised "a `virtio-input` chapter" and an edit to `SUMMARY.md`; what was built is a
  section** (Task 10; found at the whole-branch review). The book has one drivers chapter,
  `book/src/drivers/overview.md`, and every driver is a `###` section of it, so the keyboard got
  `### virtio-input` there and `SUMMARY.md` was not touched. Section 4's text above says so.
- **Section 5 gained a ruling at the whole-branch review** (2026-11-28): `vinput`'s `on_interrupt`
  walks the used ring until it is empty, with no bound on its turns. K6 says only that the handler
  "walks `eventq` to empty"; that this is unbounded, and what it costs against a device that never
  lets the ring empty, was not in the approved table. The row sits beside K8's for TTY's walk.
- **K11 said "the first `EV_KEY` event"; it is the first that decodes to a record** (Task 4; found
  at the whole-branch review). An `EV_KEY` whose `value` does not fit a `u8` is discarded before the
  marker is considered. K11's text above says so.
- **K12 first had a prompt, `minix.rs init: kbd> `; there is none** (Task 6). `stdin ok` is on the
  feeder's wall clock and init's prologue on the guest's, so on any host slower than the one
  measured init's next lines land between the prompt and the echo. The typed row is the typed text
  alone, and K12's text above says so.
- **K13 was rewritten three times over** (Tasks 6 and 7, and the review of them). *The gate:* as
  first written the script typed at `stdin ok`, with typing at the boot's last required marker as
  its fallback. Neither moment is quiet — the first for the reason above, the second because the
  demo rotation prints for the rest of the boot — so the gate is init's `fs.hole ok` and the
  fallback is deleted. *The stubs:* a stub-free console is never quiet, so the typed look needs a
  stubs-on boot; the plan's Task 6 proof was corrected for it. *The pace and the cap:* as first
  built the dumper typed at 35 ms down and 35 apart — a key every 79 ms as measured, 70 tick bytes
  in the row — because the row had to fit under the checker's 120-stray cap. That left about 1.6x of
  margin on each side on one machine and was refused as a CI gate. The row named as typed is now
  exempt from the cap, the dumper types at 100 ms down and 400 apart (415 tick bytes in the row,
  measured), and `--was-typed` carries the exemption to the later looks, without which every screen
  still showing the row is refused until it has scrolled away. K13's text above is the rule as
  built.
- **Section 3's mutation 1 said the probe stalls "after 4 keys"** (Task 4). Eight buffers hold four
  *events*, which is two key edges — each edge is an `EV_KEY` and an `EV_SYN` — so without
  re-posting the probe stalls inside its first shifted character. The row above is corrected.
- **Section 3 called the three keyboard markers "fed boots" lines; they depend on the dumper, not
  the feeder** (Task 6). A fed boot run without `tools/screendump.sh` prints `stdin ok` and loses
  exactly those three. The table's cells now say so, and give the marker text as asserted: `key ok
  code=42` whole, `[diag tty] kbd ok n=` as a prefix.
- **K8's `[diag tty] kbd ok n=…` counts record bytes, not typed bytes, and is asserted as a prefix**
  (Task 5). K8 first said only that the first successful pull prints the line. The probe's first key
  is Shift, which types nothing: counted in ring bytes the line read `n=0` on exactly the boots that
  work. It is the first pull's `CDEV_READ` answer — 4 or 8 in the boots measured then, 12 and 16 in
  Task 8's and Task 9's on a loaded host, depending on how many key edges were queued. K8's text
  above says so.
- **K8 first named one fault spelling, `kbd FAIL pull rc=…`; there are five** (Task 5): `grant rc=`,
  `sendrec rc=`, `revoke rc=` and `pull count=` (a count that is not whole records, or more than was
  asked for) beside it. Each ends the walk, and with it the keyboard for the boot: nothing re-primes
  `vinput`'s waiter after a fault. K8's text above lists them.
- **K2 first said the only start order is `ds < vinput`; there is a second link, `vinput < vfs`**
  (Task 4). The denial probe section 3 asks for is a blocking `CDEV_READ` from VFS's prologue to a
  peer named by boot endpoint, so the driver has to be packed before VFS. No marker polices the
  row's place: a `vinput` packed later only keeps VFS waiting until it reaches its receive loop.
  K2's text above has both links.
- **K2 first said a driver with no working device answers `ENXIO` to every request; three answers
  come in order** (Task 4). `EPERM` for any caller that is not TTY, device or no device — the gate
  is first so that a foreign caller learns nothing; `ENOSYS` for a request that is neither
  `CDEV_READ` nor `CDEV_WRITE`, as `vcon` answers; and only then `ENXIO`. K2's text above gives the
  order.
- **K6's `CDEV_WRITE` is a flat `EINVAL`, unvalidated** (Task 4): a write to a wrong minor is
  `EINVAL`, not the `ENXIO` a driver that serves writes would give, and a write to a broken keyboard
  is `EINVAL`, not `EIO`.
- **K6's read order has the short-read `EINVAL` before the broken-device `EIO`** (Task 3): `Zero`,
  `Short`, `Stopped`, `Empty`, `Copy`. A read too short to hold a record must never park a waiter it
  cannot satisfy, so it is refused before the device is consulted.
- **K6 lists two faults that break the device — a used length that is not 8, and a `QueueFault`;
  there are three more** (Tasks 3 and 4): a used head that carries none of the driver's buffers
  (`events::InFlight`, the driver's own record of which buffer is under which head — a second
  refusal, independent of `driver-rt`'s), a buffer that will not chain back, and a line that will
  not re-arm. And an `EV_KEY` whose `value` does not fit the record's `u8` is discarded, not
  truncated: 256 would otherwise become a release.
- **K6 says a full ring "drops the newest record and counts it"; the count is printed nowhere**
  (Task 4). The driver has no line for dropped records, so keys lost behind a stalled TTY are
  invisible in the log.
- **K4's `config_read_u8` / `config_write_u8` are three functions and two trait methods** (Task 1).
  `Transport` gains the raw byte-wide pair; `config_read_u8` adds the generation-checked retry;
  `config_write_u8` has none, since a lone write reads nothing to check; and the driver uses
  `config_write_then_read_u8`, which writes the selectors and reads `size` and the payload as one
  attempt, sampling the generation **after** the writes. There is still no 16-bit accessor.
- **K4's refusal is `virtio FAIL step=kind why=<reason> key=… rel=… abs=…`** (Task 3), with the
  reasons `no-keys`, `rel-axes` and `abs-axes`; a configuration space that never holds still is
  `step=config`.
- **K3 does not say when the configuration space is read; it is before `DRIVER_OK`, and it has to
  be** (Task 4, K15.3). On QEMU 11.0.3 a selector write to a live device moves `ConfigGeneration`
  and raises the line with `InterruptStatus = 0x3`; before `DRIVER_OK` it does neither.
- **K9's Ctrl rule is fuller than its sentence** (Task 5's pure half). Ctrl with Space is `0x00`;
  the six of `@ [ \ ] ^ _` are resolved through Shift first, so `@`, `^` and `_` need it; and with
  Ctrl held a key yields its control code or nothing — never the byte it would have typed alone.
- **K11's `key ok` and K3's `virtio ok` assert more than the decisions say** (Tasks 4 and 6). `key
  ok code=42` is asserted whole: the first key of the probe is the Shift for `M`. `virtio ok …
  name=QEMU_Virtio_Keyboard` asserts the device's `ID_NAME`, made one token, so the marker is the
  boot's proof of the byte-wide reads — and moves if QEMU renames the device.
- **Section 3 lists four forbidden lines; seven were added** (Tasks 4 to 6): `[diag vinput] no
  device`, `[diag vinput] rx FAIL` and `[diag vinput] ds FAIL` beside the four. Nine expected lines
  were added, three of them beyond the table — `[as] vinput nr=13`, `[devmap] vinput … intid=64` and
  `[dma] vinput … pages=16`.
- **K13's `fbcheck` gained more than `type` and `--typed`** (Task 6's pure half): `--hold-ms` and
  `--gap-ms` on `type`, a `cli.rs` module, a lone `--` that ends the flags, and a refusal of any
  character no key of a US keyboard types — a tab among them — before anything is sent.
- **CI's step greps the verdict text as well as the exit status** (Task 7): an `ok` or `early` line
  ending `typed=yes`, and an `ok` line with `scrolled=yes`. A `FAIL typed row not on screen` line
  also holds the text `scrolled=yes`, which is why the second pattern is anchored on `ok`.
- **K15's five measurements were not all taken at Task 0** (Tasks 0, 4 and 6). Task 0 measured the
  slot and that the boot is undisturbed; the device's own behaviour was measured on the real
  driver's first boot rather than with a throwaway probe, and the typing gap and the quiet stretch
  on the first boot that could type. That is why K12 and K13 were corrected late.
- **Section 3 listed ten mutations; fourteen were run** (Task 9). The four added are the call-site
  and helper mutations of the plan's Review Focus items 1, 5, 12 and 13, and the list above now has
  them. Which of the fourteen moved a marker, which failed a host test and which moved nothing is
  the phase file's table.
- **Mutation 8 moves more than section 3 predicted** (Task 9). With the source gate off VFS's probe
  does not merely fail: it is answered `EAGAIN`, which records VFS as the waiter in TTY's place, so
  the first key's `NOTIFY` goes to VFS and the keyboard is dead for TTY — `[diag tty] kbd ok` and
  init's `kbd ok` absent beside `kbd.deny FAIL rc=-11`. That is the hazard K6 gives for refusing
  every caller but TTY, observed rather than argued.
- **Section 3 said the boot budget is measured "as `ci.md` prescribes"; it was not** (Task 8). Two
  fixed-timeout boots on a loaded host starved and were discarded, and the recorded boots ran with
  no fixed timeout, so there is no byte-position fraction to compare. The reading taken is wall
  seconds to the last required marker against the merge base, which shows no movement and is weaker
  than the one prescribed. Section 3's paragraph above says so.

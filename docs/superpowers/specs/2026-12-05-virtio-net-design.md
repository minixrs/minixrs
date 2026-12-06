# Slice 6.9 — `virtio-net`, packet I/O only: the Phase 6 milestone

**Status:** approved 2026-12-05. **Phase file:**
[`phase-6-virtio.md`](../../plans/phase-6-virtio.md#slice-69-virtio-net-packet-io-only--milestone).
Decisions here are labelled `N1…N15`; the phase's `H1…H12`, 6.2's `T1…T14`, 6.6's `C1…C14`, 6.7's
`F1…F13` and 6.8's `K1…K17` stay in force and are cited by their own labels.

**Goal:** a `virtio-net` driver on slot 14 that brings the device up with receive and transmit
queues, reads its MAC from configuration space, sends one frame of its own at boot, and reports the
frames it receives — with both directions proved from outside the guest, by a packet capture QEMU
writes.

The phase file locks this much: the driver is its own process on slot 14 (H1); it gets **no request
band** (H10), so nothing asks it to transmit and its one TX frame is built and sent by the driver
itself, once, at boot — a broadcast from its own MAC; the TX proof is QEMU's `filter-dump`; an
injected frame is reported in `[diag]` with its length and ethertype. Modern virtio-mmio only, no
`EVENT_IDX`, no indirect descriptors (H4). Everything else below is this slice's own design.

---

## 1. What exists, and what 6.9 changes

Verified against `main` at `80abd60`.

| Where                                   | Today                                                      | After 6.9                                                                                                                   |
| --------------------------------------- | ---------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| `drivers/virtio-net/`                   | a 5-line placeholder `main.rs`; slot 14 has no ELF         | the driver: `main.rs`, pure `bringup.rs` / `frames.rs`, `build.rs`, `user.ld`, branded (N2–N6)                              |
| `kernel/build.rs`                       | 15 archive rows; `vinput` the last driver                  | `+` a `minixrs-virtio-net` row for proc 14, after `vinput` (N2)                                                             |
| `kernel/src/proc/table.rs`              | comment: "`vnet` has none, so it is never loaded"          | comment corrected; no code change                                                                                           |
| `kernel-shared`                         | `VNET_PROC_NR`, `VIRTIO_ID_NET = 1`, the `vnet` driver row | unchanged (N14)                                                                                                             |
| `tools/qemu-run.sh`                     | blk bus 0, console bus 8, keyboard bus 16, `ramfb`, QMP    | `+` `virtio-net-device` on bus 24 with a fixed MAC, a `user` (slirp) backend, and a `filter-dump` capture, every boot (N1)  |
| `tools/`                                | —                                                          | `+` `check-netdump.py`: reads the capture and checks both directions (N9)                                                   |
| `ci.yml`                                | three boots; feeder and dumper beside the full ones        | `+` the capture as an artifact, and `check-netdump.py` after each full boot (N9)                                            |
| marker files                            | no `vnet` line                                             | `+` `[virtio] slot=24 … drv=vnet`, `virtio ok`, `tx ok`, `rx ok`, `getinfo.deny ok`; `+` their `FAIL` lines forbidden (N10) |
| kernel, `Message`, call numbers, errnos | —                                                          | unchanged (N14)                                                                                                             |

Facts the design rests on:

- **Slot 14 is already wired** (H1, slice 6.2): `VNET_PROC_NR`, its `BootEntry` row, priv slot,
  `ipc_to`, the `VIRTIO_DRIVERS` row (`VIRTIO_ID_NET = 1`, name `vnet`) and a 16-page (64 KiB) DMA
  run. Nothing in `kernel/src` needs to change for the driver to load once it has a boot module.
- **`driver-rt` has everything bring-up needs**: `MmioTransport`, `negotiate`, `config_read_u8`
  (6.8), `VirtQueue` (`QUEUE_SIZE` = 8), `DmaRegion::split_queue` / `buf`, `IrqLine`, `cookie_ok`,
  `reply`.
- **QEMU 11.0.3 has `virtio-net-device`**, the `user`, `dgram` and `socket` netdev backends, and
  `filter-dump`. CI installs Ubuntu's `qemu-system-arm`, which is built with slirp.
- **A `virtio-net-device` offers many features by default** (`csum`, `guest_csum`, `mrg_rxbuf`,
  `ctrl_vq`, `status`, `guest_announce`, …); none is negotiated here unless N3 says so.
- **Under `VIRTIO_F_VERSION_1` the per-frame header is 12 bytes** whether or not `MRG_RXBUF` is
  negotiated (`num_buffers` is always present). Without `MRG_RXBUF` and the `GUEST_TSO*` /
  `GUEST_UFO` features, a receive buffer of 12 + 1514 = 1526 bytes holds any frame the device may
  deliver.

Not verified, because only running the slice can — each is a Task 0 measurement (N13):

1. What edk2 does with a `virtio-net-device`: whether `VirtioNetDxe` binds it, whether the boot
   manager tries PXE/HTTP boot on it before the disk (a delay, or a changed boot), and what `Status`
   the kernel finds.
2. That `virtio-mmio-bus.24` is transport slot 24, PA `0xa003000` (inferred in `qemu-run.sh`, never
   measured).
3. The device's `QueueNumMax` for both queues.
4. Whether slirp, with `restrict=on`, answers an ARP request for its gateway, how long the reply
   frame is (42 bytes or padded to 60), and how soon it comes.
5. Whether `filter-dump` on the netdev records both directions, and in what pcap link type.
6. Whether slirp sends anything unsolicited (it should not), which would change what the first `rx
   ok` reports.

---

## 2. Decisions

### N1 — the device: one `virtio-net-device` on bus 24, a slirp backend, a capture, every boot

`qemu-run.sh` attaches, on every boot whatever the root backend:

```
-netdev user,id=net0,net=10.0.2.0/24,restrict=on,ipv6=off   # ipv6=off: §7
-device virtio-net-device,bus=virtio-mmio-bus.24,netdev=net0,mac=52:54:00:12:34:56
-object filter-dump,id=netdump,netdev=net0,file=<capture>
```

The capture defaults to `target/net.pcap` and moves with `MINIXRS_NETDUMP=<file>`, the `MINIXRS_QMP`
/ `MINIXRS_HVC0` pattern, so two boots at once do not share one; a stale capture is removed before
QEMU starts. `restrict=on` keeps the guest off the host's network: slirp's own gateway answers,
nothing else is reachable. The MAC is fixed so a marker can pin it.

*Rejected:* `-netdev dgram` or `socket` with a host script injecting frames — a third process beside
the boot, as the console feeder is, for a frame slirp provides by itself (N5); `tap` / `vmnet-*` —
root or entitlements, and not hermetic; attaching the NIC only to a dedicated boot — every other
virtio device is on every boot (K1), and a fourth CI boot costs far more than the driver's lines.

### N2 — the crate: `virtio-input`'s shape

`drivers/virtio-net` becomes a real driver crate: `[[bin]]`, `build.rs`, `user.ld`, the brand note,
`[lints] workspace = true`, the same dependencies as `virtio-input`. `main.rs` holds the kernel
calls and register accesses; `bringup.rs` (layout, feature word, configuration offsets) and
`frames.rs` (the boot frame, header and frame decoding, the report) are pure and host-tested.
`kernel/build.rs` gains its archive row after `vinput`. The driver publishes `vnet` to DS
unconditionally (K2's rule) and is always in its receive loop.

### N3 — bring-up: `VIRTIO_NET_F_MAC` only, two queues, eight receive buffers

`negotiate` requests `VIRTIO_NET_F_MAC` (bit 5) alone, so the accepted word is `MAC | VERSION_1` =
`0x100000020`. No checksum offload, no `MRG_RXBUF`, no control queue, no `STATUS`, no multiqueue. A
device that does not offer `MAC` is `virtio FAIL step=features`: a NIC with no address of its own
cannot send the frame N5 requires.

Queues: `receiveq1` = 0, `transmitq1` = 1, each `clamp_queue_size(QueueNumMax)` — 8 at most. The DMA
run is laid out by `bringup::vnet_layout`:

| Page | Holds                                                           |
| ---- | --------------------------------------------------------------- |
| 0    | `receiveq1`                                                     |
| 1    | `transmitq1`                                                    |
| 2–5  | eight 1526-byte receive buffers, two to a page, device-writable |
| 6    | one transmit buffer (header + frame), driver-written            |

Seven of sixteen pages. Every receive buffer is chained before `DRIVER_OK`, as `vinput`'s are; the
queue is notified after the IRQ claim. The order of steps is `vinput`'s (its module doc), with the
MAC read where `vinput` reads its kind: after `FEATURES_OK`, before `DRIVER_OK`.

**6.2's debt 3 (queue depth) is not paid here**: eight receive buffers are ample for a link with one
frame in each direction, and the const generic has no consumer until something can flood the receive
queue — a network stack. The debt's owner moves to the slice that allocates a network band.

### N4 — the MAC is read byte-wide from configuration space

Six `config_read_u8` calls at offsets 0–5, under `driver-rt`'s generation check, as `vinput`'s name
is read. The MAC appears in the `virtio ok` line, so the boot proves the bytes are the right ones
against the command line's `52:54:00:12:34:56`. `status` (offset 6) is not read: `STATUS` is not
negotiated.

### N5 — the boot frame is an ARP request for slirp's gateway

The one frame the driver sends is a 42-byte ARP request: destination `ff:ff:ff:ff:ff:ff`, source the
device's MAC, ethertype `0x0806`, "who has `10.0.2.2`, tell `10.0.2.15`". It meets the phase file's
words — a broadcast from its own MAC — and it is the one frame slirp **answers**: the ARP reply is
the frame injected from the host, so the RX half needs no host-side script. The two addresses are
slirp's documented defaults and are pinned by N1's `net=`; they live as constants in `frames.rs`,
which is the whole of the driver's knowledge of IP. It is sent once, after `DRIVER_OK` and the
claim, with a zeroed 12-byte header (no `NEEDS_CSUM`, no GSO).

This is the edge of H10. The driver does not answer ARP, does not resend, and holds no address
table; a slice that wants any of those is building a stack and allocates a band first.

*Rejected:* an experimental-ethertype (`0x88B5`) broadcast — slirp ignores it, so the RX proof would
need a host injector (N1's rejected alternative); a gratuitous ARP — slirp records it and sends
nothing back.

### N6 — what the driver reports

- `[diag vnet] virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56`
- `[diag vnet] tx ok len=42` — when `transmitq1` returns the boot frame's buffer. The transmit
  buffer is reclaimed and nothing else is ever sent.
- `[diag vnet] rx ok len=<n> type=0x0806 n=1` — for each of the **first four** frames received,
  `<n>` the frame's length after the 12-byte header, `n` the count so far; later frames are counted
  silently, so a chatty backend cannot flood the serial line. The type is printed for every frame;
  only the first reply is a required marker (N10), with `len` pinned to what Task 0 measures.
- `[diag vnet] getinfo.deny ok n=1` — N8.

The receive path: read `InterruptStatus`, acknowledge, walk `receiveq1` until empty, decode each
used element (`frames::decode_rx`: used length at least 12 + 14 and at most 1526, else a fault),
re-post the same buffer, notify once per walk if anything was re-posted, re-arm; then walk
`transmitq1` the same way for the boot frame's completion. A used length out of range, a head that
is not one of this driver's buffers, or a `QueueFault` is `virtio FAIL step=io`, printed once; the
device is left for dead and the driver keeps answering requests (N7). The walks have no iteration
cap — 6.8's ruling for `vinput`, with the same remedy owed if a device floods.

### N7 — what a caller hears

There is no band (H10), so the driver is a request-free process: a `NOTIFY_MESSAGE` from `HARDWARE`
is the interrupt path, any other notification is dropped, and **every** request is answered
`ENOSYS`, never left unanswered (the Always-reply rule). No VFS or TTY probe sends it anything.

### N8 — 6.7's debt 3 is paid: the driver's own `getinfo.deny` battery

`vnet` holds the two virtio selectors and is not TTY, so `GET_FRAMEBUFFER` (67) must answer it
`EPERM`. It asks once at start-up and prints `getinfo.deny ok n=1` or `getinfo.deny FAIL case=0
rc=<rc>` — the too-wide direction of the gate that 6.7's mutation 4 could not reach and 6.8 passed
over.

### N9 — the host proof: `tools/check-netdump.py`

A dependency-free Python script (the `check-md-links.py` precedent) reads the pcap and checks, in
order:

1. a frame from `52:54:00:12:34:56` to `ff:ff:ff:ff:ff:ff`, ethertype `0x0806`, ARP opcode 1, target
   `10.0.2.2` — the boot frame, byte for byte against what `frames.rs`'s host test builds;
2. after it, a frame to `52:54:00:12:34:56`, ethertype `0x0806`, opcode 2, sender `10.0.2.2` — the
   reply.

It prints one `netdump: ok tx=1 rx=<n>` or a `netdump: FAIL …` line naming the missing half, and
exits non-zero on failure. CI runs it after each full boot and uploads the captures with the boot
logs. Host tests: a `--self-test` mode over three captures built in memory (good, no reply, wrong
source), run by the same CI step that runs the link checker's.

Together with N6's `rx ok` this is the round trip the milestone names: the guest's frame left the
device (the capture), the host's answer entered it (the capture again), and the driver saw that
answer arrive (`rx ok … type=0x0806`).

### N10 — markers

Required, in `tests/qemu-boot.expected` (so on disk and ramdisk boots alike):

- `[virtio] slot=24 pa=0xa003000 id=1 ver=2 drv=vnet`
- `[diag vnet] virtio ok features=0x100000020 rxq=8 txq=8 slot=24 mac=52:54:00:12:34:56`
- `[diag vnet] getinfo.deny ok n=1`
- `[diag vnet] tx ok len=42`
- `[diag vnet] rx ok len=<measured> type=0x0806 n=1`

placed after `vinput`'s lines, as boot order puts them. The reboot's seven-line set does not grow.
Forbidden: `[diag vnet] virtio FAIL`, `[diag vnet] no device`, `[diag vnet] ds FAIL`, `[diag vnet]
getinfo.deny FAIL`, `[diag vnet] tx FAIL`. `diff-backends.sh` needs no change unless Task 0 shows
the `rx ok` timing varies by backend.

### N11 — the milestone boot is recorded by hand, once

Phase 6's milestone is a **window** boot with every device live. The closing task boots
`MINIXRS_DISPLAY=window` from the disk, types at the window, and records in the phase file, dated:
the console on the framebuffer, the typed line read back from `read(0)`, `vcon`'s and `vnet`'s round
trips, and the capture's `netdump: ok`. K14's argument holds — QMP and the window enter at the same
input layer — so CI's two full boots are the automated half and this is the by-hand half.

### N12 — the milestone lands here; Phase 6 closes with 6.10

The PR checks 6.9's box and records the milestone boot (N11), but **not** Phase 6's box: by the
user's ruling (2026-12-05), 6.10 (`virtio-gpu`) is built as the next slice, before Phase 7, and that
slice's PR closes the phase. 6.10 stops being labelled a stretch in `docs/plan.md` and the phase
file; it stays outside the milestone bar, which 6.9 meets. Debts whose owner was "6.9" are
re-pointed or struck.

### N13 — measure first

Task 0 boots the branch with the device attached and a stub driver that only prints what it reads,
and answers §1's six questions before anything is pinned. If edk2 attempts a network boot (question
1), the fix is boot order — `bootindex=0` on the disk, or `romfile=` / firmware settings — not
dropping the NIC; the cost lands in the boot budget reading.

### N14 — D8: nothing moves

No `Message` layout, call number, endpoint or errno changes; no header is regenerated. The
virtio-net constants (feature bits, queue indices, header size, configuration offsets) live in the
driver's `bringup.rs`, not `kernel-shared`, because nothing else — and no C — reads them.

### N15 — the boot budget is measured, not assumed

The NIC adds a driver, two queues, one frame each way and, possibly, an edk2 network attempt. The
reading [`ci.md`](../../conventions/ci.md) prescribes — the last required marker's byte position as
a fraction of a fixed-timeout log, branch against merge base — is taken in Task 0 and again at the
end; 6.8's debt 22 (that reading, owed) is paid in passing if the host is quiet enough to take it.
No timeout moves without the numbers.

---

## 3. Verification

| Behaviour                                       | Proof                                                                                         |
| ----------------------------------------------- | --------------------------------------------------------------------------------------------- |
| The probe assigns the NIC to slot 14            | marker `[virtio] slot=24 … drv=vnet` (all boots)                                              |
| Layout of the DMA run                           | host tests of `vnet_layout` (sizes, disjointness, refusals)                                   |
| Feature negotiation, MAC read                   | marker `virtio ok features=0x100000020 … mac=52:54:00:12:34:56`; host test of the word        |
| The boot frame's bytes                          | host test in `frames.rs` against a hand-written 42-byte ARP request; `check-netdump.py`       |
| TX completes                                    | marker `[diag vnet] tx ok len=42`                                                             |
| The frame left the device                       | `netdump: ok` — the request in the capture                                                    |
| A host frame reaches the driver                 | `netdump: ok` — the reply in the capture; marker `rx ok … type=0x0806 n=1`                    |
| RX decoding, length bounds, the report cap      | host tests of `decode_rx` and of the four-line cap                                            |
| `GET_FRAMEBUFFER` is refused to a virtio driver | marker `[diag vnet] getinfo.deny ok n=1`                                                      |
| Nothing regressed                               | all eight marker files; both full boots, the reboot, `diff-backends.sh`; both screen verdicts |

Mutations, each observed to move its marker or recorded as "nothing moves":

1. Receive buffers not chained before `DRIVER_OK` → `rx ok` absent; `netdump` still shows the reply
   (the device dropped it, not slirp).
2. A receive buffer not re-posted after use → expected nothing moves (one frame arrives; seven
   buffers remain); recorded honestly.
3. The line not re-armed after the first interrupt → `tx ok` or `rx ok` absent, whichever completes
   second.
4. `MAC` not requested → the `features=` word moves to `0x100000000`; the MAC read itself is
   predicted to still return QEMU's address (the field is only *defined* under `MAC`), so `mac=`
   does not move — predicted beside observed, recorded.
5. The boot frame's source MAC zeroed → `netdump: FAIL` (wrong source); slirp's reply absent too.
6. The 12-byte header dropped from the TX buffer → `netdump: FAIL` (shifted frame).
7. `decode_rx` not stripping the header → `rx ok` with `len` 12 longer and a wrong `type`.
8. `GET_FRAMEBUFFER` gate opened to every virtio driver (kernel) → `getinfo.deny FAIL`.
9. The `rx ok` cap removed → host test fails; boot unchanged (one frame).

---

## 4. Documentation owed in the same PR

- `book/src/drivers/overview.md`: a `### virtio-net` section beside the other virtio drivers, the
  driver list, and what "packet I/O only" means. Each touched chapter re-read end to end.
- `book/src/introduction.md` and `book/src/roadmap.md`: only what 6.9 makes false. Their Phase 6 /
  Phase 7 status lines are 6.8's debt 24 and belong to 6.10's closing PR.
- [`build-and-boot.md`](../../conventions/build-and-boot.md): bus 24, `MINIXRS_NETDUMP`, reading the
  capture.
- [`testing-and-markers.md`](../../conventions/testing-and-markers.md) and
  [`ci.md`](../../conventions/ci.md): the netdump check as a gate.
- [`servers-and-drivers.md`](../../conventions/servers-and-drivers.md): a request-free driver.
- `tools/qemu-run.sh`'s header and bus comment; the marker files' commentary.
- `docs/plan.md` and the phase file: 6.9's box, the milestone boot (N11), the measurements, the
  debts paid (6.7's 3) and re-pointed (6.2's 3, 6.8's 6), "Phase 6 complete" moved from 6.9's line
  to 6.10's, and 6.10's "stretch" label removed (N12).

---

## 5. Rulings to check

| #   | Ruling                                                                     | If wrong                                                                                                 |
| --- | -------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| N1  | slirp (`-netdev user,restrict=on`) is the backend, on every boot           | Swap to `dgram` plus a host injector script; `qemu-run.sh` and CI only, the driver is unchanged.         |
| N3  | Only `VIRTIO_NET_F_MAC` is negotiated; no checksum offload, no `MRG_RXBUF` | Each is additive in the feature word and `decode_rx`; a stack will want `CSUM` first.                    |
| N3  | 6.2's debt 3 (queue depth) is carried forward, not paid                    | The first slice with a network band pays it before it can receive under load.                            |
| N5  | The boot frame is an ARP request, and the driver knows two IPv4 addresses  | Replace with a raw broadcast and add the host injector (N1's alternative).                               |
| N6  | `rx ok` is printed for the first four frames only                          | A larger cap is one constant; a smaller one hides a second frame from the log.                           |
| N6  | No iteration cap on either queue walk                                      | A flooding device stalls `vnet`; nothing else waits on it (no clients), so the cost is the driver alone. |
| N7  | Every request is answered `ENOSYS`                                         | The band-allocating slice replaces the arm.                                                              |
| N9  | The host check is Python, not a Rust tool                                  | Port it into a `tools/` crate; the pcap parsing is ~60 lines.                                            |
| N10 | The `vnet` markers are required on both backends, not on the reboot        | Add them to the reboot set; seven lines become twelve.                                                   |
| N11 | The window milestone boot is proved by hand, once                          | A window-only regression is invisible to CI, as for K14.                                                 |

---

## 6. Out of scope

- Any protocol beyond the one ARP request: no ARP replies, no IP, no TCP/UDP, no sockets (H10).
- A network request band, a `/dev/net` node, or any client of the driver.
- Checksum and segmentation offloads, `MRG_RXBUF`, the control queue, link status, multiqueue.
- The const-generic queue depth (6.2's debt 3).
- `virtio-gpu` (6.10).

---

## 7. Corrections found in implementation

- **N1 gains `ipv6=off`** (Task 2, coordinator's ruling, 2026-12-05). §1's question 6 expected
  nothing unsolicited from slirp; a 600 s disk boot showed one IPv6 Router Advertisement
  (`52:56:00:00:00:02 > 33:33:00:00:00:01`, 110 bytes) about 438 s in, reported by the driver as `rx
  ok len=110 type=0x86dd n=2`. It moved no required marker, but it made the capture's contents and
  the driver's `n=` depend on how long a boot runs. With `ipv6=off` the argument list is
  `user,id=net0,net=10.0.2.0/24,restrict=on,ipv6=off`. *If wrong:* drop the option; the RA returns
  and nothing required changes. The report cap (N6) loses its only boot-time exercise, which the
  host tests still hold.
- **Mutations 3, 4 and 5 were mispredicted** (Task 6). 3: the boot frame's reply arrives before the
  first interrupt is taken, so both completions are walked in one call and no boot proves the re-arm
  — held by reading, and owed as a debt. 4: `vnet_features` refuses the word, so the boot prints
  `virtio FAIL step=features why=no-mac`; the spec's form needs the refusal bypassed too (observed
  as 4b). 5: slirp answers the zeroed source and the promiscuous device delivers it, so `rx ok`
  still prints and only the capture check fails. The ledger has the full table.

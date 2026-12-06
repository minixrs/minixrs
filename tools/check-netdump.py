#!/usr/bin/env python3
# SPDX-License-Identifier: BSD-3-Clause
# Copyright (c) 2026 The minix.rs Authors
"""Check a virtio-net boot's packet capture for both halves of the round trip.

QEMU's `filter-dump` writes every frame crossing the guest's NIC to a classic
pcap file. A boot of `vnet` must leave two frames in it, in this order:

  1. the boot frame (spec N5) -- the 42-byte ARP request the driver sends once,
     byte for byte: broadcast destination, the device's MAC as source and as
     ARP sender, "who has 10.0.2.2, tell 10.0.2.15";
  2. after it, slirp's answer -- a frame to the device's MAC, ethertype 0x0806,
     ARP opcode 2, sender 10.0.2.2, target 10.0.2.15 at the device's MAC.

The first proves the guest's frame left the device; the second that the host's
answer was delivered to it. A frame shorter than Ethernet's 60-byte minimum may
be padded, so bytes after the 42nd are accepted only up to 60 in all.

Usage:
    tools/check-netdump.py [--mac XX:XX:XX:XX:XX:XX] <capture.pcap>
    tools/check-netdump.py --self-test   # prove the check actually fails

Prints `netdump: ok tx=<boot frames> rx=<frames to the MAC>` and exits 0, or
one `netdump: FAIL <why>` line and exits 1. Usage errors exit 2.
"""

from __future__ import annotations

import struct
import sys

QEMU_MAC = bytes.fromhex("525400123456")
BROADCAST = b"\xff" * 6
ETHERTYPE_ARP = b"\x08\x06"
GUEST_IP = bytes([10, 0, 2, 15])
GATEWAY_IP = bytes([10, 0, 2, 2])
LINKTYPE_ETHERNET = 1
ARP_FRAME_LEN = 42
MIN_FRAME_LEN = 60

# The boot frame for QEMU's default MAC, written out by hand rather than built,
# so `boot_frame` is checked against something it did not produce. It matches
# `BOOT_TX_QEMU_MAC` in drivers/virtio-net/src/frames.rs minus the 12-byte
# virtio header.
BOOT_FRAME_QEMU_MAC = bytes.fromhex(
    "ffffffffffff" "525400123456" "0806"  # Ethernet: dst, src, type
    "0001" "0800" "06" "04" "0001"  # ARP: htype, ptype, hlen, plen, op 1
    "525400123456" "0a00020f"  # sha, spa 10.0.2.15
    "000000000000" "0a000202"  # tha (unknown), tpa 10.0.2.2
)

# Classic pcap magics, as the four bytes appear on disk, mapped to the
# struct byte-order prefix that reads the rest of the file.
MAGICS = {
    b"\xd4\xc3\xb2\xa1": "<",  # microsecond, little-endian
    b"\xa1\xb2\xc3\xd4": ">",  # microsecond, big-endian
    b"\x4d\x3c\xb2\xa1": "<",  # nanosecond, little-endian
    b"\xa1\xb2\x3c\x4d": ">",  # nanosecond, big-endian
}
GLOBAL_HEADER_LEN = 24
RECORD_HEADER_LEN = 16


class CaptureError(Exception):
    """The file is not a capture this check can read."""


def boot_frame(mac: bytes) -> bytes:
    """The 42-byte ARP request spec N5 says the driver sends from `mac`."""
    return (
        BROADCAST + mac + ETHERTYPE_ARP
        + bytes.fromhex("0001" "0800" "06" "04" "0001")
        + mac + GUEST_IP
        + b"\x00" * 6 + GATEWAY_IP
    )


def parse_pcap(data: bytes) -> list[bytes]:
    """The frames of a classic Ethernet pcap, in record order."""
    if len(data) < GLOBAL_HEADER_LEN:
        raise CaptureError(f"truncated pcap header ({len(data)} of {GLOBAL_HEADER_LEN} bytes)")
    order = MAGICS.get(data[:4])
    if order is None:
        raise CaptureError(f"not a classic pcap (magic {data[:4].hex()})")
    linktype = struct.unpack_from(order + "I", data, 20)[0] & 0x0FFFFFFF
    if linktype != LINKTYPE_ETHERNET:
        raise CaptureError(f"link type {linktype} is not Ethernet ({LINKTYPE_ETHERNET})")

    frames = []
    off = GLOBAL_HEADER_LEN
    while off < len(data):
        if len(data) - off < RECORD_HEADER_LEN:
            raise CaptureError(f"truncated record header at offset {off} (record {len(frames)})")
        incl_len = struct.unpack_from(order + "I", data, off + 8)[0]
        start = off + RECORD_HEADER_LEN
        if len(data) - start < incl_len:
            raise CaptureError(
                f"truncated record at offset {off} (record {len(frames)}: "
                f"{len(data) - start} of {incl_len} bytes)"
            )
        frames.append(data[start:start + incl_len])
        off = start + incl_len
    return frames


def is_boot_frame(frame: bytes, mac: bytes) -> bool:
    return (
        ARP_FRAME_LEN <= len(frame) <= max(ARP_FRAME_LEN, MIN_FRAME_LEN)
        and frame[:ARP_FRAME_LEN] == boot_frame(mac)
    )


def is_reply(frame: bytes, mac: bytes) -> bool:
    if len(frame) < ARP_FRAME_LEN:
        return False
    return (
        frame[0:6] == mac
        and frame[12:14] == ETHERTYPE_ARP
        and frame[20:22] == b"\x00\x02"  # ARP opcode 2, reply
        and frame[28:32] == GATEWAY_IP  # sender protocol address
        and frame[32:38] == mac  # target hardware address
        and frame[38:42] == GUEST_IP  # target protocol address
    )


def check(data: bytes, mac: bytes = QEMU_MAC) -> tuple[bool, str]:
    """Return (passed, the one verdict line) for a capture's bytes."""
    try:
        frames = parse_pcap(data)
    except CaptureError as e:
        return False, f"netdump: FAIL capture: {e}"

    shown = ":".join(f"{b:02x}" for b in mac)
    tx = [i for i, f in enumerate(frames) if is_boot_frame(f, mac)]
    rx = sum(1 for f in frames if f[0:6] == mac)
    if not tx:
        return False, (
            f"netdump: FAIL tx: no boot frame (ARP request from {shown} for 10.0.2.2) "
            f"in {len(frames)} frame(s)"
        )
    if len(tx) != 1:
        # N5: the driver sends its boot frame once and never again.
        return False, (
            f"netdump: FAIL tx: {len(tx)} boot frames from {shown} (records "
            f"{', '.join(str(i) for i in tx)}); the driver sends exactly one"
        )
    if not any(is_reply(f, mac) for f in frames[tx[0] + 1:]):
        return False, (
            f"netdump: FAIL rx: no ARP reply from 10.0.2.2 to {shown} after the boot frame "
            f"(record {tx[0]}; {rx} frame(s) to {shown} in all)"
        )
    return True, f"netdump: ok tx={len(tx)} rx={rx}"


# ---------------------------------------------------------------- self-test


def build_pcap(frames: list[bytes], order: str = "<", nano: bool = False,
               linktype: int = LINKTYPE_ETHERNET) -> bytes:
    """A classic pcap holding `frames`, the shape QEMU's filter-dump writes."""
    magic = 0xA1B23C4D if nano else 0xA1B2C3D4
    out = struct.pack(order + "IHHiIII", magic, 2, 4, 0, 0, 65536, linktype)
    for i, frame in enumerate(frames):
        out += struct.pack(order + "IIII", i, 0, len(frame), len(frame)) + frame
    return out


def arp_reply(mac: bytes = QEMU_MAC, op: int = 2) -> bytes:
    """slirp's answer to the boot frame, from its gateway's MAC."""
    gw_mac = bytes.fromhex("525500000202")
    return (
        mac + gw_mac + ETHERTYPE_ARP
        + bytes.fromhex("0001" "0800" "06" "04") + struct.pack(">H", op)
        + gw_mac + GATEWAY_IP
        + mac + GUEST_IP
    )


def pad(frame: bytes) -> bytes:
    return frame + b"\x00" * (MIN_FRAME_LEN - len(frame))


def self_test() -> int:
    """Prove the check fails on breakage it is supposed to catch.

    Each case is a capture built in memory and the start of the verdict line it
    must produce; a FAIL case names the half (or the file defect) that is wrong,
    so a check that fails for the wrong reason is caught too.
    """
    req = boot_frame(QEMU_MAC)
    rep = arp_reply()
    other = boot_frame(bytes.fromhex("02aabbccddee"))
    bad_op = arp_reply(op=1)
    noise = BROADCAST + bytes.fromhex("525500000202") + b"\x08\x00" + b"\x00" * 46

    good = build_pcap([req, rep])
    truncated = good[:-5]
    cases: list[tuple[str, bytes, str]] = [
        ("good: request then reply", good, "netdump: ok tx=1 rx=1"),
        ("good: both frames padded to 60 bytes",
         build_pcap([pad(req), pad(rep)]), "netdump: ok tx=1 rx=1"),
        ("good: unrelated traffic around them",
         build_pcap([noise, req, noise, rep, rep]), "netdump: ok tx=1 rx=2"),
        ("good: big-endian pcap", build_pcap([req, rep], order=">"), "netdump: ok tx=1 rx=1"),
        ("good: nanosecond magic", build_pcap([req, rep], nano=True), "netdump: ok tx=1 rx=1"),
        ("good: big-endian nanosecond magic",
         build_pcap([req, rep], order=">", nano=True), "netdump: ok tx=1 rx=1"),
        ("empty capture", build_pcap([]), "netdump: FAIL tx:"),
        ("no reply", build_pcap([req]), "netdump: FAIL rx:"),
        ("reply before request", build_pcap([rep, req]), "netdump: FAIL rx:"),
        ("boot frame sent twice", build_pcap([req, req, rep]), "netdump: FAIL tx: 2 boot frames"),
        ("wrong source MAC", build_pcap([other, rep]), "netdump: FAIL tx:"),
        ("wrong opcode in reply", build_pcap([req, bad_op]), "netdump: FAIL rx:"),
        ("boot frame shifted by a byte",
         build_pcap([b"\x00" + req, rep]), "netdump: FAIL tx:"),
        ("boot frame with trailing bytes past 60",
         build_pcap([req + b"\x00" * 19, rep]), "netdump: FAIL tx:"),
        ("truncated record", truncated, "netdump: FAIL capture: truncated record at"),
        ("truncated record header", good + b"\x00" * 8,
         "netdump: FAIL capture: truncated record header"),
        ("truncated pcap header", good[:20], "netdump: FAIL capture: truncated pcap header"),
        ("wrong link type", build_pcap([req, rep], linktype=101),
         "netdump: FAIL capture: link type 101"),
        ("not a pcap", b"\x0a\x0d\x0d\x0a" + good[4:], "netdump: FAIL capture: not a classic pcap"),
    ]

    failed = 0
    # The builder against this script's own hand-written literal, BOOT_FRAME_QEMU_MAC.
    # (frames.rs holds a second hand-written copy; nothing compares the two.)
    builder_ok = boot_frame(QEMU_MAC) == BOOT_FRAME_QEMU_MAC
    failed += 0 if builder_ok else 1
    print(f"  {'ok  ' if builder_ok else 'FAIL'} boot_frame matches the hand-written bytes")

    for name, data, expected in cases:
        _, got = check(data)
        ok = got.startswith(expected)
        failed += 0 if ok else 1
        print(f"  {'ok  ' if ok else 'FAIL'} {name}: expected `{expected}`")
        if not ok:
            print(f"        got `{got}`")

    total = len(cases) + 1
    print(f"check-netdump: self-test {total - failed}/{total} cases passed")
    return 1 if failed else 0


def parse_mac(text: str) -> bytes | None:
    parts = text.split(":")
    if len(parts) != 6 or not all(len(p) == 2 for p in parts):
        return None
    try:
        return bytes(int(p, 16) for p in parts)
    except ValueError:
        return None


USAGE = "usage: check-netdump.py [--mac XX:XX:XX:XX:XX:XX] <capture.pcap> | --self-test"


def main(argv: list[str]) -> int:
    args = argv[1:]
    if args == ["--self-test"]:
        return self_test()

    mac = QEMU_MAC
    paths = []
    i = 0
    while i < len(args):
        if args[i] == "--mac":
            parsed = parse_mac(args[i + 1]) if i + 1 < len(args) else None
            if parsed is None:
                print(USAGE, file=sys.stderr)
                return 2
            mac = parsed
            i += 2
        elif args[i].startswith("-"):
            print(USAGE, file=sys.stderr)
            return 2
        else:
            paths.append(args[i])
            i += 1
    if len(paths) != 1:
        print(USAGE, file=sys.stderr)
        return 2

    try:
        with open(paths[0], "rb") as f:
            data = f.read()
    except OSError as e:
        print(f"netdump: FAIL capture: cannot read {paths[0]}: {e.strerror}")
        return 1

    passed, line = check(data, mac)
    print(line)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))

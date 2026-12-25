#!/usr/bin/env bash
#
# tools/check-boot-log.sh -- verify a QEMU serial boot log against the
# checked-in marker lists.
#
#   usage: tools/check-boot-log.sh <gpu|ramfb|reboot|stubs> <qemu-log>
#
# The first argument names the boot the log came from, and so which marker
# files it is checked against. It is REQUIRED.
#
# `gpu` and `ramfb` are FULL boots, named for the MACHINE. A full boot is the
# default build -- the demo stubs off -- with its root on the boot disk
# (MINIXRS_ROOT=disk, tools/qemu-run.sh's default), fed by
# tools/feed-console.sh and typed at by tools/screendump.sh; the common
# expected file says which of its lines need which. Each is checked against
# TWO pairs, the common one (tests/qemu-boot.{expected,forbidden}) and its
# machine's: every substring in both expected files must appear in the log,
# and no substring in either forbidden file may.
#
#   gpu      the default machine: the display is the virtio GPU
#            (MINIXRS_FB=gpu, the runner's default), which shares the network
#            card's register page. Common + tests/qemu-boot.gpu.*.
#   ramfb    the firmware-framebuffer machine (MINIXRS_FB=ramfb): no GPU, and
#            the network card's page mapped. Common +
#            tests/qemu-boot.ramfb.*.
#
# The machine's pair is what makes the check two-sided: tests/qemu-boot.gpu.*
# requires what tests/qemu-boot.ramfb.forbidden forbids and forbids what
# tests/qemu-boot.ramfb.expected requires, so a `gpu` log fails `ramfb` and a
# `ramfb` log fails `gpu` -- a boot that lost its MINIXRS_FB on the way to
# QEMU cannot pass as the other machine. The common lists alone cannot tell
# the two apart, so there is no way to check them alone.
#
# TWO NAMES ARE REFUSED, each with a message of its own (pre-Phase-7 chunk 9,
# spec R8). `disk` was the default full boot's name while the second pair was
# per root backend; every full boot has a disk root now, so against `ramfb` it
# would name two different things -- say `gpu`. `ramdisk` was the checked boot
# of a disk with no root partition, on which MFS mounted a ramdisk root
# instead; that boot left CI with the chunk, its pair
# (tests/qemu-boot.ramdisk.*) is deleted, the disk root's pair
# (tests/qemu-boot.disk.*) is folded into the common one, and MFS mounts
# through the disk or not at all -- `[diag mfs] bdev.root FAIL`, which the
# common file forbids. So a boot with no root on its disk
# (MINIXRS_ROOT=rootless), or with no virtio-mmio disk at all
# (MINIXRS_ROOT=nodisk), has no check here and its log fails `gpu` by design.
#
# `reboot` is the second boot of the disk image a `gpu` boot left behind
# (MINIXRS_VBLK_IMAGE=target/disk.img, attached as-is). It is checked against
# tests/qemu-boot.reboot.expected and tests/qemu-boot.reboot.forbidden ONLY --
# neither the common lists nor a machine's are applied, because the write
# battery was designed against a fresh image and what it does on its own
# leftovers is not defined (tests/qemu-boot.reboot.expected says more). The
# pair requires what a fresh boot cannot print and forbids what a fresh boot
# must, so a `gpu` log fails `reboot` and a reboot's log fails `gpu`.
#
# `stubs` is the short boot of a kernel built with `--features boot-stubs`
# (the default machine, disk root, unfed, untyped). It is checked against
# tests/qemu-boot.stubs.expected -- the lines only the demo stubs cause, and
# NOT the common expected file, most of which a short unfed boot never reaches
# and one line of which (`[idle] wake ok`) a stubs-on boot cannot print -- and
# against tests/qemu-boot.forbidden, the COMMON forbidden file, whole, together
# with tests/qemu-boot.gpu.forbidden and tests/qemu-boot.stubs.forbidden: no
# panic and no `FAIL` line is any more legitimate with the stubs on. The `gpu`
# forbidden file is read here because its two lines (`[devmap] vnet`, `[diag
# vgpu] no device`) were in the common file, and so applied to this boot,
# until chunk 9 moved them out for the ramfb machine's sake; the stubs boot
# is of the default machine and must go on forbidding them. (The same chunk's
# fold ADDED lines to what this boot forbids -- the disk root's, MFS's
# `bdev.root FAIL` among them -- which a stubs boot, being a disk boot,
# must not print either.) A default boot's log fails `stubs` (the stubs' lines
# are missing and the idle line is forbidden), and a stubs-on log fails `gpu`
# (the idle line and everything past the point it was stopped at are missing).
#
# Blank lines and '#' comment lines are ignored. Every violation is reported
# (not just the first) before the non-zero exit, so one run shows the whole
# story.
#
# A boot kind whose expected files hold NO marker at all fails (exit 1), before
# the log is looked at: with nothing required, every log would pass. The
# `reboot` kind is why -- it leans on one three-line file and nothing else, so
# that file emptied, or reduced to comments, would otherwise read as PASS.
#
# grep needs -a (a boot log is not sure to be text: it can hold the firmware's
# escape sequences before the kernel's banner, and whatever bytes a guest
# program writes -- and grep says only "Binary file matches" of a file it
# takes for binary) and -F (the marker files hold literal substrings, not
# regexes). Until pre-Phase-7 chunk 4 the kernel also wrote a raw byte per
# tick into the log; that byte is now behind its `tick-trace` feature.

set -euo pipefail

USAGE="usage: $0 <gpu|ramfb|reboot|stubs> <qemu-log>"

if [[ $# -ne 2 ]]; then
    echo "$USAGE" >&2
    exit 64
fi

KIND="$1"
LOG="$2"
ROOT="$(git rev-parse --show-toplevel)"
T="$ROOT/tests/qemu-boot"

# Which lists apply. A full boot reads the common pair and its machine's; the
# reboot reads its own pair and nothing else; the stubs boot reads its own
# expected file, and the common and the default machine's forbidden files
# beside its own.
case "$KIND" in
    gpu | ramfb)
        EXPECTED=("$T.expected" "$T.$KIND.expected")
        FORBIDDEN=("$T.forbidden" "$T.$KIND.forbidden")
        ;;
    reboot)
        EXPECTED=("$T.reboot.expected")
        FORBIDDEN=("$T.reboot.forbidden")
        ;;
    stubs)
        EXPECTED=("$T.stubs.expected")
        FORBIDDEN=("$T.forbidden" "$T.gpu.forbidden" "$T.stubs.forbidden")
        ;;
    disk)
        echo "error: there is no 'disk' check any more: the boot it named is 'gpu' (the default machine, disk root)" >&2
        echo "       -- or 'ramfb' for a MINIXRS_FB=ramfb boot, which also has a disk root" >&2
        echo "$USAGE" >&2
        exit 64
        ;;
    ramdisk)
        echo "error: there is no 'ramdisk' check any more: the ramdisk root's checked boot and its marker pair" >&2
        echo "       were retired in pre-Phase-7 chunk 9, and no marker set describes a boot without a disk root" >&2
        echo "$USAGE" >&2
        exit 64
        ;;
    *)
        echo "error: the first argument must be 'gpu', 'ramfb', 'reboot' or 'stubs', got '$KIND'" >&2
        echo "$USAGE" >&2
        exit 64
        ;;
esac

if [[ ! -f "$LOG" ]]; then
    echo "error: log file not found: $LOG" >&2
    exit 66
fi
for f in "${EXPECTED[@]}" "${FORBIDDEN[@]}"; do
    if [[ ! -f "$f" ]]; then
        echo "error: marker file not found: $f" >&2
        exit 66
    fi
done

fail=0
checked=0
required=0

# How many markers this boot kind requires. Zero is a broken marker file, not a
# boot that passed: refuse it here rather than report `PASS` on nothing.
while IFS= read -r line; do
    if [[ -z "$line" || "$line" == \#* ]]; then continue; fi
    required=$((required + 1))
done < <(cat "${EXPECTED[@]}")
if [[ "$required" -eq 0 ]]; then
    echo "FAIL: no required marker for a $KIND boot -- ${EXPECTED[*]} hold(s) none, so any log would pass" >&2
    exit 1
fi

# Required markers: report every one that is missing.
while IFS= read -r line; do
    if [[ -z "$line" || "$line" == \#* ]]; then continue; fi
    checked=$((checked + 1))
    if ! grep -aqF -- "$line" "$LOG"; then
        echo "MISSING   $line"
        fail=1
    fi
done < <(cat "${EXPECTED[@]}")

# Forbidden markers: report every one that is present, with its first hit.
while IFS= read -r line; do
    if [[ -z "$line" || "$line" == \#* ]]; then continue; fi
    checked=$((checked + 1))
    if hit="$(grep -am1 -F -- "$line" "$LOG")"; then
        echo "FORBIDDEN $line"
        echo "    first hit: $hit"
        fail=1
    fi
done < <(cat "${FORBIDDEN[@]}")

if [[ "$fail" -ne 0 ]]; then
    echo "FAIL: $LOG failed the $KIND checks above ($checked markers checked)"
    exit 1
fi
echo "PASS: $LOG passed all $checked marker checks ($KIND)"

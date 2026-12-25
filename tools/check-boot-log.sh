#!/usr/bin/env bash
#
# tools/check-boot-log.sh -- verify a QEMU serial boot log against the
# checked-in marker lists.
#
#   usage: tools/check-boot-log.sh <gpu|ramfb|ramdisk|reboot|stubs> <qemu-log>
#
# The first argument names the boot the log came from, and so which marker
# files it is checked against. It is REQUIRED.
#
# `gpu`, `ramfb` and `ramdisk` are FULL boots. A full boot is the default
# build -- the demo stubs off -- fed by tools/feed-console.sh and typed at by
# tools/screendump.sh; the common expected file says which of its lines need
# which. Each is checked against THREE pairs: the common one
# (tests/qemu-boot.{expected,forbidden}), its root backend's and its
# machine's. Every substring in the three expected files must appear in the
# log; no substring in the three forbidden files may.
#
#   gpu      the default machine -- the display is the virtio GPU
#            (MINIXRS_FB=gpu) -- with the root on the disk (MINIXRS_ROOT=disk).
#            Both are tools/qemu-run.sh's defaults. Common + `disk` + `gpu`.
#   ramfb    the firmware-framebuffer machine (MINIXRS_FB=ramfb), disk root.
#            Common + `disk` + `ramfb`.
#   ramdisk  the default machine booted from a disk with no root partition
#            (MINIXRS_ROOT=ramdisk): MFS fell back to the ramdisk. Common +
#            `ramdisk` + `gpu`.
#
# The mode is named for the MACHINE since pre-Phase-7 chunk 9 (spec R8). Until
# then the first was called `disk`, the nine lines that tell the two machines
# apart were in the common pair, and no check existed for a ramfb boot. `disk`
# is now REFUSED, by name: against `ramfb` it would name two different things
# (every full boot but `ramdisk` has a disk root). Say `gpu`.
#
# The root backend's pair is still the per-backend one: all three boots attach
# the boot disk; `disk` means it carries the root partition and MFS mounted
# through it, `ramdisk` means it carries none and MFS fell back. The common
# lists alone cannot tell a disk boot that silently fell back to the ramdisk
# from a healthy one, nor one machine from the other, so there is no way to
# check them alone. (MINIXRS_ROOT=nodisk, the hand-run no-device boot, has no
# pair here.)
#
# The machine's pair is what makes the check two-sided: tests/qemu-boot.gpu.*
# requires what tests/qemu-boot.ramfb.forbidden forbids and forbids what
# tests/qemu-boot.ramfb.expected requires, so a `gpu` log fails `ramfb` and a
# `ramfb` log fails `gpu` -- a boot that lost its MINIXRS_FB on the way to
# QEMU cannot pass as the other machine.
#
# `reboot` is the second boot of the disk image a `gpu` boot left behind
# (MINIXRS_VBLK_IMAGE=target/disk.img, attached as-is). It is checked against
# tests/qemu-boot.reboot.expected and tests/qemu-boot.reboot.forbidden ONLY --
# the common lists are NOT applied, because the write battery was designed
# against a fresh image and what it does on its own leftovers is not defined
# (tests/qemu-boot.reboot.expected says more). The pair requires what a fresh
# boot cannot print and forbids what a fresh boot must, so a `gpu` log fails
# `reboot` and a reboot's log fails `gpu`.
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
# is of the default machine and must go on forbidding them. A default boot's
# log fails `stubs` (the stubs' lines are missing and the idle line is
# forbidden), and a stubs-on log fails `gpu` (the idle line and everything
# past the point it was stopped at are missing).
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

USAGE="usage: $0 <gpu|ramfb|ramdisk|reboot|stubs> <qemu-log>"

if [[ $# -ne 2 ]]; then
    echo "$USAGE" >&2
    exit 64
fi

KIND="$1"
LOG="$2"
ROOT="$(git rev-parse --show-toplevel)"
T="$ROOT/tests/qemu-boot"

# Which lists apply. A full boot reads the common pair, its root backend's and
# its machine's; the reboot reads its own pair and nothing else; the stubs boot
# reads its own expected file, and the common and the default machine's
# forbidden files beside its own.
case "$KIND" in
    gpu)
        EXPECTED=("$T.expected" "$T.disk.expected" "$T.gpu.expected")
        FORBIDDEN=("$T.forbidden" "$T.disk.forbidden" "$T.gpu.forbidden")
        ;;
    ramfb)
        EXPECTED=("$T.expected" "$T.disk.expected" "$T.ramfb.expected")
        FORBIDDEN=("$T.forbidden" "$T.disk.forbidden" "$T.ramfb.forbidden")
        ;;
    ramdisk)
        EXPECTED=("$T.expected" "$T.ramdisk.expected" "$T.gpu.expected")
        FORBIDDEN=("$T.forbidden" "$T.ramdisk.forbidden" "$T.gpu.forbidden")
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
    *)
        echo "error: the first argument must be 'gpu', 'ramfb', 'ramdisk', 'reboot' or 'stubs', got '$KIND'" >&2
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

#!/usr/bin/env bash
#
# tools/qemu-run.sh -- cargo runner for the aarch64 kernel target.
#
# Cargo invokes this with the kernel ELF path as $1. The machine boots from ONE
# disk: a GPT image written by the host tool tools/mkimage, holding a FAT32 ESP
# (Limine, its config, the kernel) and -- on a disk boot -- the MinixFS root
# partition. It is attached as a single modern virtio-blk device on
# virtio-mmio-bus.0; the firmware reads the kernel from it and minix.rs's
# `vblk` driver then brings the same device up. Nothing else on the machine
# holds a kernel, so a kernel banner in the log is itself the proof that edk2
# and Limine read the image (slice 6.4, spec P3/P4).
#
# The script attaches FOUR other devices, on every boot whatever MINIXRS_ROOT
# says. One is a virtio console (slice 6.6, spec C1/C2) -- a
# `virtio-serial-device` on virtio-mmio-bus.8 with a single `virtconsole` port
# -- which minix.rs's `vcon` driver serves as /dev/hvc0. Its host side is a pair
# of FIFOs, described at the console block below. The second is a keyboard
# (slice 6.8, spec K1): a `virtio-keyboard-device` on virtio-mmio-bus.16, which
# minix.rs's `vinput` driver reads key events from and hands to TTY. Its host
# side is QEMU's own input layer: keys typed into the window of a
# MINIXRS_DISPLAY=window boot, or sent over the QMP socket with `send-key`. It
# is described at the keyboard block below. The third is a network card (slice
# 6.9, spec N1): a `virtio-net-device` on virtio-mmio-bus.24 with a fixed MAC,
# on a `user` (slirp) backend that reaches nothing past slirp's own gateway,
# and a `filter-dump` writing every frame either way to a pcap capture.
# minix.rs's `vnet` driver sends one ARP request at boot and reports slirp's
# reply. It is described at the network block below. The fourth is a display.
#
# The display is ONE device (slice 6.10, spec G12), chosen by MINIXRS_FB. By
# default it is a GPU: a `virtio-gpu-device` on virtio-mmio-bus.25 asked for
# an 800x600 display, in the network card's register page, which minix.rs's
# `vgpu` driver scans the console out of (the kernel's GPU surface, which TTY
# draws on). Being a second device in that page, it makes the kernel's probe
# map the page to nobody, so `vnet` and `vgpu` both reach their registers
# through the kernel (`access=devio`). MINIXRS_FB=ramfb attaches 6.7's
# `ramfb` INSTEAD -- the framebuffer the firmware sets a mode on and Limine
# reports -- the other machine, with a marker pair of its own
# (tests/qemu-boot.ramfb.*) and a CI boot (pre-Phase-7 chunk 9). Nothing
# shows either display unless MINIXRS_DISPLAY=window is set; a QMP socket,
# there on every boot, is how a script takes a `screendump` of it. All of this
# is described at the display block below.
# (`-M virt`'s own default devices are still there: no
# -nodefaults -- all but its default NIC, a `virtio-net-pci` on an
# unrestricted slirp, which QEMU adds only when the command line names no
# network at all. This card's `-netdev` removes it: every boot before slice 6.9
# carried that hidden PCI NIC, and none since does -- `info network`, 6.9
# Task 4.)
#
# stdout is the guest's serial log, which callers redirect and grep. Everything
# the runner itself says -- the nested cargo's output, mkimage's summary, and
# one `qemu-run: ...` line holding the exact QEMU command line -- goes to stderr.
# The second console's bytes are on neither: they go to and come from the FIFOs.
#
# Environment (all optional; see the root block below for the three
# after the firmware, the console block for the fifth, the display block for
# the next three, and the network block for the last):
#   QEMU_EFI_AARCH64=<fw.fd>        the UEFI firmware, instead of the search below
#   MINIXRS_ROOT=disk|rootless|nodisk
#   MINIXRS_VBLK_IMAGE=<file>
#   MINIXRS_VBLK_DRIVE_OPTS=<opts>
#   MINIXRS_HVC0=<base>             the console's FIFO pair is <base>.in and
#                                   <base>.out, instead of target/hvc0.{in,out}
#   MINIXRS_QMP=<socket>            QEMU's QMP socket, instead of target/qmp.sock;
#                                   its path must be shorter than 104 bytes
#   MINIXRS_DISPLAY=none|window     `none` (the default) shows nothing; `window`
#                                   opens QEMU's own display window, scaled
#                                   to the window's size
#   MINIXRS_FB=gpu|ramfb            the display device: `gpu` (the default),
#                                   the virtio GPU on bus 25; `ramfb`, the
#                                   firmware framebuffer instead
#   MINIXRS_NETDUMP=<file>          the network card's pcap capture, instead of
#                                   target/net.pcap

set -euo pipefail

if [[ $# -lt 1 ]]; then
    echo "usage: $0 <kernel-elf> [extra qemu args...]" >&2
    exit 64
fi

KERNEL="$1"
shift

ROOT="$(git rev-parse --show-toplevel)"
LIMINE_BIN="$ROOT/external/limine/dist/BOOTAA64.EFI"

# Cargo hands over the ELF relative to the workspace root when it is run from
# there and absolute when run from a member directory. mkimage is run from
# $ROOT (below), so pin the path down against the directory we were started in
# first.
case "$KERNEL" in
    /*) ;;
    *) KERNEL="$PWD/$KERNEL" ;;
esac

# Bus pinning for the phase: one device per transport page (a page holds 8
# 0x200-byte slots), eight buses apart, so each driver's registers can be mapped
# on their own page. `virtio-mmio-bus.N` is transport slot N (measured for buses
# 0 and 8, slice 6.2 Task 0, and for bus 16, slice 6.8 Task 0). blk is bus 0,
# the console is bus 8 -- slot 8, the first slot of the second page (slice 6.6)
# -- and the keyboard is bus 16 -- slot 16, the first slot of the third page, PA
# 0xa002000 (slice 6.8) -- and the network card is bus 24 -- slot 24, the first
# slot of the fourth page, PA 0xa003000 (measured, slice 6.9 Task 0).
#
# The GPU breaks the one-per-page rule on purpose (slice 6.10, spec G2): it is
# bus 25 -- slot 25, the second slot of the fourth page, PA 0xa003200, DeviceID
# 16 (measured, slice 6.10 Task 0) -- and so shares the network card's page.
# The kernel maps a page holding two present devices to neither driver: both
# are assigned `access=devio` and reach their own 0x200-byte slot only through
# the SYS_DEVIO kernel call. The network card was chosen as the page-mate
# because its proofs read the wire, not the clock; the block device's hot path
# and the keyboard's typed proofs stay mapped.
BUS_VBLK=0
BUS_VCON=8
BUS_VINPUT=16
BUS_VNET=24
BUS_VGPU=25

# The display (slice 6.7, spec F1; slice 6.10, spec G12): one display device
# on EVERY boot, so that CI and a boot somebody watches run one code path -- a
# TTY with a framebuffer. MINIXRS_FB says which:
#
#   gpu     (default) the virtio GPU on bus 25 (SCREEN_ARGS, below). The firmware
#           does not drive it -- edk2 has no GOP for it, so Limine reports no
#           framebuffer -- and the kernel allocates the screen itself, at a
#           fixed 800x600, 32 bpp, pitch 3200 (spec G5): the GPU surface, which
#           TTY draws on and `vgpu` hands the device. Three of CI's four
#           boots are this one. Checked as `gpu` (tools/check-boot-log.sh).
#   ramfb   `-device ramfb` INSTEAD of the GPU: the firmware sets a mode on it
#           (800x600, 32 bpp with Homebrew's edk2 under QEMU 11.0.3: measured,
#           6.7 Task 0), Limine reports it, and TTY draws on it as in slice
#           6.7. With no GPU on bus 25 `vgpu` prints `no device`, `vnet`'s
#           page holds one device again and is mapped, and TTY notifies
#           nobody. CI's third boot since pre-Phase-7 chunk 9, and checked
#           as `ramfb`: tests/qemu-boot.ramfb.{expected,forbidden} hold what
#           this machine must and must not print, and a log of either
#           machine fails the other's check.
#
# Anything else is refused, as MINIXRS_DISPLAY is. Booting with no display at
# all (the kernel's `[fb] none`, TTY serial-only) is no longer a runner option;
# run QEMU by hand from the command line this script prints.
#
# MINIXRS_DISPLAY says whether anything SHOWS the display:
#
#   none    (default) `-display none`: no window. The framebuffer is still
#           there and still drawn on; QMP's `screendump` reads it.
#   window  QEMU opens a window, and the window SCALES: the guest's screen is
#           the GPU's 800x600, which a high-density display shows very
#           small, so the UI is asked to zoom the picture to whatever size the
#           window is dragged or maximised to (`zoom-to-fit=on`). The guest
#           still draws 800x600 -- nothing it prints and no screendump
#           changes. The UI is the first of cocoa (macOS) and gtk that this
#           QEMU was built with; with neither, `-display none` is simply left
#           off and QEMU picks its default, unscaled. The serial console stays
#           on stdio.
#
# Anything else is refused: a misspelt `window` would otherwise run as a
# perfectly good headless boot and look like a display that does not work.
#
# QMP is on EVERY boot too: a unix socket QEMU listens on (`server=on`) without
# waiting for a client (`wait=off`), so a boot nobody connects to runs exactly
# as before. It is the only way in to a headless display -- `stop`,
# `screendump`, `cont` -- and what the screen check is built on.
#
# MINIXRS_QMP=<socket> moves the socket, so that two boots run at once do not
# share one -- the MINIXRS_HVC0 pattern. A path of 104 bytes or more is refused
# here rather than left to QEMU: a unix socket's address holds 104 bytes on
# macOS including its terminator, QEMU's own message for it does not name the
# variable to change, and the default lives under the checkout, whose depth is
# not this script's to choose (measured, 6.7 Task 0). The limit is applied on
# Linux as well, where the address is 4 bytes longer, so that a path which works
# in CI works on a laptop.
#
# A socket left behind by an earlier boot is removed just before QEMU starts:
# QEMU unlinks it on a clean exit but not when it is killed, which is how every
# `timeout` boot ends, and it will not bind over one. Anything else in the
# socket's place is refused rather than replaced, as for the FIFOs below.
#
# All four checks run here, ahead of the root's and before the image
# is built, so a refused boot costs nothing and starts nothing. So does the
# network capture's one check, just below them (the network block further
# down has the why).
FB_MODE="${MINIXRS_FB:-gpu}"
case "$FB_MODE" in
    gpu | ramfb) ;;
    *)
        echo "error: MINIXRS_FB must be 'gpu' or 'ramfb', got '$FB_MODE'" >&2
        exit 64
        ;;
esac

DISPLAY_MODE="${MINIXRS_DISPLAY:-none}"
case "$DISPLAY_MODE" in
    none) DISPLAY_ARGS=(-display none) ;;
    window)
        DISPLAY_ARGS=()
        backends="$(qemu-system-aarch64 -display help 2>/dev/null || true)"
        for ui in cocoa gtk; do
            if grep -qx "$ui" <<<"$backends"; then
                DISPLAY_ARGS=(-display "$ui,zoom-to-fit=on")
                break
            fi
        done
        ;;
    *)
        echo "error: MINIXRS_DISPLAY must be 'none' or 'window', got '$DISPLAY_MODE'" >&2
        exit 64
        ;;
esac

QMP_SOCK="${MINIXRS_QMP:-$ROOT/target/qmp.sock}"
# Bytes, not characters: the limit is on the encoded path.
QMP_SOCK_BYTES=$(($(printf '%s' "$QMP_SOCK" | wc -c)))
if ((QMP_SOCK_BYTES >= 104)); then
    echo "error: the QMP socket path is $QMP_SOCK_BYTES bytes; a unix socket path must be shorter than 104: $QMP_SOCK" >&2
    echo "       set MINIXRS_QMP to a shorter path" >&2
    exit 64
fi
if [[ ! -S "$QMP_SOCK" && (-e "$QMP_SOCK" || -L "$QMP_SOCK") ]]; then
    echo "error: $QMP_SOCK exists and is not a socket; remove it, or set MINIXRS_QMP" >&2
    exit 73
fi

# The network capture (the network block below has the why): a regular file
# from an earlier boot is replaced; anything else in its place is refused.
NETDUMP="${MINIXRS_NETDUMP:-$ROOT/target/net.pcap}"
if [[ (-e "$NETDUMP" || -L "$NETDUMP") && (! -f "$NETDUMP" || -L "$NETDUMP") ]]; then
    echo "error: $NETDUMP exists and is not a regular file; remove it, or set MINIXRS_NETDUMP" >&2
    exit 73
fi

# The root (slice 6.4, spec P4: the machine always boots from the disk image,
# so what differs is whether the image carries a root partition and which
# transport it sits on). One driver serves a root, `vblk`, and MFS mounts
# through nothing else: the two modes without a root REACH A FAILURE MFS
# names, `[diag mfs] bdev.root FAIL ...`, mount nothing, and run on to the
# battery's keyboard wait with every file operation failing (pre-Phase-7
# chunk 9, spec R4/R5).
#
#   MINIXRS_ROOT=disk      (default) the image has the ESP and the root
#                          partition. `vblk` finds the root by its GPT type GUID
#                          and MFS mounts through it.
#   MINIXRS_ROOT=rootless  the SAME image without the root partition (same size,
#                          the root's range left unused). `vblk` brings the
#                          device up, finds no partition of the root type and
#                          prints `root FAIL no root partition`; MFS prints
#                          `bdev.root FAIL vblk rc=-6` and does not mount.
#                          Hand-run only: CI does not boot it, no marker pair
#                          exists for it, and its log fails every check
#                          tools/check-boot-log.sh has.
#   MINIXRS_ROOT=nodisk    the rootless image attached as virtio-blk-PCI instead:
#                          the firmware reads it, minix.rs has no PCI and sees no
#                          virtio-mmio device at all, so `vblk` prints `no
#                          device`, MFS finds no `vblk` in DS, prints `bdev.root
#                          FAIL vblk=absent` and does not mount. A machine with
#                          no disk has nothing to boot from, so this is the only
#                          way to reach the no-device state. Hand-run only, as
#                          `rootless` is.
#
# `ramdisk` is REFUSED by name. Until pre-Phase-7 chunk 9 it was what
# `rootless` is now, and that boot was healthy: MFS fell back to a ramdisk
# root served by `memory`. The ramdisk root is retired, so the name would
# promise a root the boot no longer has.
#
# The image is BUILT ON EVERY RUN, from the kernel ELF we were handed, Limine,
# tools/limine.conf and -- for `disk` -- `rootfs.img` beside the kernel ELF
# (kernel/build.rs writes the root filesystem image there). Rebuilt rather than
# reused because the boot WRITES to its root, and the driver flushes every
# write: a reused image would make the second run a different test from the
# first. The two flavours go to different files so a rootless boot does not
# destroy the image a disk boot left behind.
#
# MINIXRS_VBLK_IMAGE=<file> (disk only) attaches that file AS-IS: no build, no
# copy, and the boot's writes land in it. It is how a refusal boot attaches a
# prepared image, and how a "reboot" attaches the image the previous disk boot
# wrote (MINIXRS_VBLK_IMAGE=target/disk.img). The machine boots entirely from
# that file, so it needs its own ESP with a kernel on it -- the kernel ELF in $1
# is NOT used -- and a file without one (the raw rootfs.img, say) gives no
# kernel at all, only the firmware's boot-failure output.
#
# MINIXRS_VBLK_DRIVE_OPTS=<opts> (disk only) is appended to the -drive argument,
# e.g. `readonly=on`. Without MINIXRS_VBLK_IMAGE the fresh image is still built
# and the options apply to it.
ROOT_MODE="${MINIXRS_ROOT:-disk}"
DISK_IMAGE="$ROOT/target/disk.img"
ROOTLESS_IMAGE="$ROOT/target/disk-rootless.img"

BUILD_IMAGE=""  # the file mkimage writes; empty when nothing is built
BUILD_ROOTFS="" # its --root input; empty for a rootless image
case "$ROOT_MODE" in
    disk)
        if [[ -n "${MINIXRS_VBLK_IMAGE:-}" ]]; then
            ATTACH_IMAGE="$MINIXRS_VBLK_IMAGE"
            if [[ ! -f "$ATTACH_IMAGE" ]]; then
                echo "error: MINIXRS_VBLK_IMAGE not found: $ATTACH_IMAGE" >&2
                exit 66
            fi
        else
            BUILD_ROOTFS="$(dirname "$KERNEL")/rootfs.img"
            if [[ ! -f "$BUILD_ROOTFS" ]]; then
                echo "error: no root image at $BUILD_ROOTFS (kernel/build.rs writes it)" >&2
                exit 66
            fi
            BUILD_IMAGE="$DISK_IMAGE"
            ATTACH_IMAGE="$DISK_IMAGE"
        fi
        ;;
    rootless | nodisk)
        # The disk knobs mean nothing here, and a refusal boot started with the
        # wrong mode would otherwise run as a boot with no root at all.
        if [[ -n "${MINIXRS_VBLK_IMAGE:-}" || -n "${MINIXRS_VBLK_DRIVE_OPTS:-}" ]]; then
            echo "error: MINIXRS_VBLK_IMAGE / MINIXRS_VBLK_DRIVE_OPTS need MINIXRS_ROOT=disk" >&2
            exit 64
        fi
        BUILD_IMAGE="$ROOTLESS_IMAGE"
        ATTACH_IMAGE="$ROOTLESS_IMAGE"
        ;;
    ramdisk)
        echo "error: MINIXRS_ROOT=ramdisk is gone: the ramdisk root is retired (pre-Phase-7 chunk 9)," >&2
        echo "       and MFS mounts through 'vblk' or not at all. The boot that name ran -- the disk" >&2
        echo "       without its root partition -- is MINIXRS_ROOT=rootless, and it no longer mounts a root." >&2
        exit 64
        ;;
    *)
        echo "error: MINIXRS_ROOT must be 'disk', 'rootless' or 'nodisk', got '$ROOT_MODE'" >&2
        exit 64
        ;;
esac

# Locate aarch64 UEFI firmware. Honor explicit override first.
FIRMWARE_CANDIDATES=(
    "${QEMU_EFI_AARCH64:-}"
    "$(brew --prefix qemu 2>/dev/null || true)/share/qemu/edk2-aarch64-code.fd"
    "/opt/homebrew/share/qemu/edk2-aarch64-code.fd"
    "/usr/local/share/qemu/edk2-aarch64-code.fd"
    "/usr/share/edk2-aarch64/QEMU_EFI.fd"
    "/usr/share/AAVMF/AAVMF_CODE.fd"
)
FIRMWARE=""
for cand in "${FIRMWARE_CANDIDATES[@]}"; do
    if [[ -n "$cand" && -f "$cand" ]]; then
        FIRMWARE="$cand"
        break
    fi
done
if [[ -z "$FIRMWARE" ]]; then
    cat >&2 <<'EOF'
error: no aarch64 UEFI firmware found.
       Install QEMU (brew install qemu) or point QEMU_EFI_AARCH64 at an
       OVMF/edk2 firmware blob, e.g.:
           export QEMU_EFI_AARCH64=/path/to/QEMU_EFI.fd
EOF
    exit 69
fi

if [[ -n "$BUILD_IMAGE" ]]; then
    # Bring the Limine binary to the pin, on EVERY build of an image and not
    # only when the file is missing: a tree that booted before the pin moved
    # still holds the old loader, and the kernel refuses any loader that does
    # not grant its base revision -- but cannot tell apart two that do, so the
    # Makefile checks the extracted loader against its own hash every time.
    make -s -C "$ROOT/external/limine" >&2

    MKIMAGE_ARGS=("$BUILD_IMAGE")
    if [[ -n "$BUILD_ROOTFS" ]]; then
        MKIMAGE_ARGS+=(--root "$BUILD_ROOTFS")
    fi
    MKIMAGE_ARGS+=(
        "EFI/BOOT/BOOTAA64.EFI=$LIMINE_BIN"
        "limine.conf=$ROOT/tools/limine.conf"
        "boot/kernel=$KERNEL"
    )

    # mkimage is a HOST tool, built by a cargo nested inside the `cargo run`
    # that started us (measured, 6.4 Task 0: it does not wait on the build
    # lock). It runs from $ROOT so cargo finds the workspace whatever directory
    # we were started in, and with all of its output on stderr.
    #
    # The environment cargo gives a runner (measured: CARGO, CARGO_MANIFEST_*,
    # CARGO_PKG_*, the rustup toolchain variables) carries nothing that
    # retargets a build, and the kernel's linker-script rustflags live under
    # `[target.aarch64-unknown-none]` in .cargo/config.toml, which a host build
    # never reads. What WOULD misdirect it is a caller's own environment: flags
    # meant for the kernel, or a default target. Scrub those, the same reflex as
    # kernel/build.rs's nested server builds.
    mkdir -p "$ROOT/target"
    (
        cd "$ROOT"
        env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u CARGO_BUILD_RUSTFLAGS \
            -u CARGO_BUILD_TARGET \
            cargo run -q --release -p minixrs-mkimage -- "${MKIMAGE_ARGS[@]}"
    ) >&2
else
    echo "qemu-run: attaching $ATTACH_IMAGE as-is (not built, not copied; \$1 is unused)" >&2
fi

case "$ROOT_MODE" in
    nodisk)
        # virtio-blk-pci: edk2 has a driver for it, minix.rs has no PCI at all.
        DISK_ARGS=(-drive "file=$ATTACH_IMAGE,format=raw,if=virtio")
        ;;
    *)
        DISK_ARGS=(
            -drive "file=$ATTACH_IMAGE,format=raw,if=none,id=vblk0${MINIXRS_VBLK_DRIVE_OPTS:+,$MINIXRS_VBLK_DRIVE_OPTS}"
            -device "virtio-blk-device,drive=vblk0,bus=virtio-mmio-bus.$BUS_VBLK"
        )
        ;;
esac

# The second console (slice 6.6, spec C1/C2): one `virtconsole` port -- QEMU's
# port 0, the only port a driver without the multiport feature can see -- on a
# `pipe` chardev. QEMU appends `.in` and `.out` to the chardev's path itself:
# the host writes guest input to <base>.in and reads guest output from
# <base>.out. Both are FIFOs, made here when missing.
#
# Nobody has to be on either end. QEMU opens both read-write, so it starts with
# no peer (measured, 6.6 Task 0) and a guest write with no reader completes
# (measured, 6.6 Task 4): the bytes sit in the pipe. They are NOT reliably
# emptied when QEMU exits -- on macOS about 800 bytes of an unread boot were
# still in <base>.out with no process holding it (measured, 6.6 Task 5) -- so
# tools/feed-console.sh discards what it finds there before it starts looking,
# and unread boots with no fed boot between them accumulate. The firmware uses
# the port too -- edk2 and Limine put about 800 bytes of boot text on it before
# the kernel starts -- so whatever reads <base>.out must look for its line
# among other output, never at "the first bytes".
#
# MINIXRS_HVC0=<base> moves the pair, so that two boots run at once do not
# share one. A regular file in a FIFO's place is refused rather than replaced:
# QEMU would open it, the guest's output would land in it, and a feeder
# blocked on the FIFO it expected would wait for good.
HVC0_BASE="${MINIXRS_HVC0:-$ROOT/target/hvc0}"
for fifo in "$HVC0_BASE.in" "$HVC0_BASE.out"; do
    if [[ -p "$fifo" ]]; then
        continue
    fi
    if [[ -e "$fifo" || -L "$fifo" ]]; then
        echo "error: $fifo exists and is not a FIFO; remove it, or set MINIXRS_HVC0" >&2
        exit 73
    fi
    mkdir -p "$(dirname "$fifo")"
    mkfifo "$fifo"
done
# A comma in a QEMU option value is written doubled.
VCON_ARGS=(
    -chardev "pipe,id=hvc0,path=${HVC0_BASE//,/,,}"
    -device "virtio-serial-device,bus=virtio-mmio-bus.$BUS_VCON"
    -device "virtconsole,chardev=hvc0"
)

# The keyboard (slice 6.8, spec K1): one `virtio-keyboard-device`, on EVERY
# boot -- either machine, the reboot, a hand-run one -- so that there is no
# keyboard-less machine to keep working and CI runs the driver a window boot
# uses. It takes no option but its bus. Nothing has to type: a boot nobody sends
# a key to brings the device up and never hears from it. Keys reach it from
# QEMU's input layer, which has two ways in: the window of a
# MINIXRS_DISPLAY=window boot, where it is the machine's only keyboard, and
# QMP's `send-key` on the socket below (`fbcheck type`). `-serial stdio` is a
# different path altogether -- the PL011 -- and is untouched.
VINPUT_ARGS=(
    -device "virtio-keyboard-device,bus=virtio-mmio-bus.$BUS_VINPUT"
)

# The network card (slice 6.9, spec N1): one `virtio-net-device`, on EVERY
# boot -- either machine, the reboot, a hand-run one -- for the reason the
# keyboard is: there is no NIC-less machine to keep working, and CI runs the
# driver every other boot does. Three pieces:
#
#   -netdev user,...       slirp, QEMU's user-mode network. `restrict=on` keeps
#                          the guest off the host's network: slirp's own
#                          gateway answers, nothing else is reachable.
#                          `net=10.0.2.0/24` pins slirp's defaults -- the guest
#                          is 10.0.2.15, the gateway 10.0.2.2 -- which are the
#                          two addresses `vnet`'s one ARP request carries.
#                          `ipv6=off` silences slirp's one unsolicited frame:
#                          with IPv6 on it sends a Router Advertisement to
#                          ff02::1 several minutes into a boot (measured, 6.9
#                          Task 2: ~438 s into a 600 s disk boot), which would
#                          put a timing-dependent second frame in the capture.
#   -device virtio-net-device
#                          on bus 24, with a FIXED MAC, 52:54:00:12:34:56, so
#                          that the driver's `virtio ok ... mac=` line can be
#                          pinned in the marker files.
#   -object filter-dump    every frame through the netdev, either way, appended
#                          to a classic pcap file (link type 1, Ethernet;
#                          measured, 6.9 Task 0) as it passes. The capture is
#                          the proof from OUTSIDE the guest that the driver's
#                          frame left and slirp's reply came back.
#
# MINIXRS_NETDUMP=<file> moves the capture, so that two boots run at once do
# not share one -- the MINIXRS_HVC0 / MINIXRS_QMP pattern. It defaults to
# target/net.pcap. An earlier boot's capture is removed just before QEMU
# starts, so a capture never holds two boots' frames; anything that is not a
# regular file in its place was refused above, before the build.
#
# Homebrew's edk2 does nothing with the card that reaches the wire or delays
# the boot: no DHCP, no PXE or HTTP boot attempt, an empty capture (measured,
# 6.9 Task 0). Debian's edk2, CI's, sends two IPv6 frames from the card's MAC
# before the kernel starts (read from four CI runs, pre-Phase-7 chunk 5); it
# attempts no network boot either.
VNET_ARGS=(
    -netdev "user,id=net0,net=10.0.2.0/24,restrict=on,ipv6=off"
    -device "virtio-net-device,bus=virtio-mmio-bus.$BUS_VNET,netdev=net0,mac=52:54:00:12:34:56"
    -object "filter-dump,id=netdump,netdev=net0,file=${NETDUMP//,/,,}"
)

# The GPU (slice 6.10, spec G12): one `virtio-gpu-device`, on every boot but a
# MINIXRS_FB=ramfb one, on bus 25 beside the network card (the bus block above
# has why that page). `xres`/`yres` ask the device for the 800x600 display the
# kernel's fixed surface mode has (spec G5); until `vgpu`'s SET_SCANOUT a QMP
# `screendump` of it is QEMU's 800x600 "display output is not active"
# placeholder (measured, 6.10 Task 0), which the screen check refuses as it
# would any screen that is not the console. The two displays are never
# attached together: QMP's `screendump` with no device named dumps the FIRST
# graphic console in command-line order, and with the GPU ahead of `ramfb` the
# screen check dumped the placeholder (measured, 6.10 Task 2).
if [[ "$FB_MODE" == ramfb ]]; then
    SCREEN_ARGS=(-device ramfb)
else
    SCREEN_ARGS=(
        -device "virtio-gpu-device,bus=virtio-mmio-bus.$BUS_VGPU,xres=800,yres=600"
    )
fi

# The display and the QMP socket (the display block above has the why). The
# stale socket goes now, as late as possible, so that a run refused further up
# leaves an earlier boot's socket alone.
if [[ -S "$QMP_SOCK" ]]; then
    rm -f "$QMP_SOCK"
fi
# The stale capture goes now too, for the same reason.
if [[ -f "$NETDUMP" && ! -L "$NETDUMP" ]]; then
    rm -f "$NETDUMP"
fi
mkdir -p "$(dirname "$NETDUMP")"
mkdir -p "$(dirname "$QMP_SOCK")"
QMP_ARGS=(
    -qmp "unix:${QMP_SOCK//,/,,},server=on,wait=off"
)

# `force-legacy=false` makes the mmio transports modern (version 2); the
# drivers refuse version 1, and edk2 boots from a modern one (measured, 6.4
# P11.1). "$@" stays last so a later -global can override it for the refusal
# boots. `DISPLAY_ARGS` can be empty for a window boot, hence the `+` expansion:
# bash before 4.4 treats an empty array as unset under `set -u`.
QEMU=(
    qemu-system-aarch64
    -M "virt,gic-version=3" -cpu cortex-a72 -m 256M
    -bios "$FIRMWARE"
    -global virtio-mmio.force-legacy=false
    "${DISK_ARGS[@]}"
    "${VCON_ARGS[@]}"
    "${VINPUT_ARGS[@]}"
    "${VNET_ARGS[@]}"
    "${SCREEN_ARGS[@]}"
    "${QMP_ARGS[@]}"
    ${DISPLAY_ARGS[@]+"${DISPLAY_ARGS[@]}"}
    -serial stdio
    -no-reboot
    "$@"
)

# The command line, on one line, for the log: what was attached is the first
# thing to check when a boot surprises.
echo "qemu-run: ${QEMU[*]}" >&2

exec "${QEMU[@]}"

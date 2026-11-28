#!/usr/bin/env bash
#
# tools/screendump.sh -- type a line at a booting minix.rs's keyboard, and take
# pictures of its screen until one has shown that line as TTY echoed it and
# one has shown a console that has SCROLLED -- each picture proved to be the
# boot's own console (slice 6.7, spec F10/F11; slice 6.8, spec K13).
#
#   usage: tools/screendump.sh <qemu-log> <out.ppm>
#
# TTY writes every console byte to the UART and, since slice 6.7, draws it on
# the framebuffer Limine handed the kernel. The serial markers prove the first
# half. This script proves the second, from the host: it asks the running QEMU
# for a dump of the screen and hands it to tools/fbcheck, which decodes every
# character cell with the renderer that painted it and then places the whole
# screen in the serial log -- which the renderer never wrote.
#
# "Places" is not grep. The serial line has three writers and the console is
# one of them (measured, slice 6.7: 54 MB of log for some 60 KB of console):
#
#   * the kernel writes whole lines -- `[ipc 1414500] caller=17 ...`,
#     `[ksys ...`, `[diag vfs] ...`, `[pf ...` -- which can begin in the
#     MIDDLE of a console line, the console line carrying on after them;
#   * the kernel also writes one byte per 10 ms of guest time, the first
#     letter of the running process's name (kernel/src/clock.rs), singly or in
#     runs, anywhere: the log held `minix.rs hello: iov CCCCCCCCCC......` for
#     the screen row `minix.rs hello: iov ......`.
#
# So the checker cuts the log at TTY's own `[diag tty] fb ok` line, takes
# every kernel line out of the rest -- from a `[`, a lower-case name and a
# space or `]`, through the line end -- and requires the screen, read top to
# bottom, to be ONE UNBROKEN STRETCH of what is left: each row where the row
# above leaves off, a line ending where a row stops short of the last column,
# a line wrapping where it does not. Between the bytes of a row only tick
# bytes are forgiven -- ASCII letters or `?`, at most 120 per row, and any
# number in the one row this script names as typed (stage 4 says why). A row
# cut short, shifted, repeated, out of order or left over from before a
# scroll breaks the stretch. The verdict's `stray=<n>` counts the rows that
# needed tick bytes allowed and `worst=<n>` is the most one row needed of the
# rows held to the 120 -- watch it against that; the typed row counts in
# `stray=` and never in `worst=`. The rule in full, and what it still does
# not see (letters lost from a row, above all), is in
# tools/fbcheck/src/check.rs.
#
# WHY SCROLLED. Until the screen has scrolled, nothing has exercised the
# scroll path: the grid shifting up and the screen being repainted from it.
# In the default boot the line this script waits for (stage 2) appears with
# 22 of the screen's 37 rows written, and a check that passed there would
# pass a console whose scroll paints nothing (observed: slice 6.7, mutation
# 7). So only a scrolled screen counts as a pass. The checker tells the two
# apart from the log and the dump alone: a screen that has not scrolled
# begins with the first thing the console wrote; one that has begins later
# and is written down to its last rows. A screen that is right but has not
# scrolled yet is reported as `early`, and the script looks again. A scrolled
# screen is not long in coming: in the default disk boot the 38th console row
# is written about a third of the way through a 600 s log, and the boot's
# last required marker at 55% to 66% of it.
#
# WHY IT TYPES (slice 6.8). The machine has a virtio keyboard, and a key
# pressed on it is supposed to become a byte from read(0) AND a character on
# the screen: TTY echoes keyboard input. The serial log can show the first --
# init's `kbd ok` -- and cannot show the second: the echo reaches the UART a
# character at a time, a scheduling round apart, with the kernel's tick bytes
# between the characters, so no grep finds the line. The screen is the only
# place it exists whole. So this script, which used only to OBSERVE the boot,
# now DRIVES the keyboard half of it (spec section 5, ruling K13): it types
# init's keyboard probe over QMP, and asks the checker for a dump in which one
# row is that text EXACTLY -- `--typed`, read from the pixels alone, from
# column 0, with none of the forgiveness for tick bytes that placing the
# screen in the log allows. Typing and dumping are in ONE script because QMP
# serves one client at a time: nothing here ever runs two fbcheck commands at
# once, and nothing else may use the socket while this script runs. The
# price: a boot checked against the marker files now needs this script beside
# it as well as the feeder, or it loses the three lines only a key can cause
# (tests/qemu-boot.expected), and a typing fault fails the screen step.
#
# It runs BESIDE a boot, as a background job pointed at the log the same boot
# is writing, and is waited for after the boot's timeout:
#
#     tools/screendump.sh qemu.log screen.ppm &
#     dumper=$!
#     timeout 1200 cargo run -p minixrs-kernel --target aarch64-unknown-none \
#         --release < <(tools/feed-console.sh qemu.log) > qemu.log 2>&1 || true
#     wait "$dumper"
#
# The boot must be a FED one, and one with the demo stubs ON (the default
# build): stages 2 and 3 say why.
#
# What it does, in seven stages, in this order -- one sequence on the one QMP
# socket:
#
#   1. BUILDS the checker, once: `cargo build --release -p minixrs-fbcheck`,
#      and from then on runs target/release/minixrs-fbcheck directly. Never
#      `cargo run` in the loops below -- that would put a cargo invocation,
#      with its lock and its freshness walk, between a guest that is
#      scrolling and each look at it. MINIXRS_FBCHECK=<binary> skips the
#      build and uses that binary.
#
#      This cargo and the boot's own `cargo run` start at the same moment and
#      share target/, so one of them waits on the other's build-directory
#      lock. That is accepted, and bounded: the boot's cargo lets the lock go
#      before it starts its runner (measured, slice 6.4 Task 0, for the
#      runner's nested mkimage build -- tools/qemu-run.sh), so the wait is one
#      host-tool build at the longest, minutes before stage 2's line. When it
#      is the BOOT that waits, those seconds come out of its timeout: build
#      the checker beforehand where that matters (CI already does so for
#      mkimage), and this build is then only a freshness check.
#   2. POLLS <qemu-log> (which need not exist yet) for
#
#          minix.rs init: stdin ok
#
#      init's console-read child prints it when the serial probe
#      tools/feed-console.sh writes has arrived -- the last event the feeder
#      drives. The feeder gates on the same family of lines in the same log
#      (`[diag vfs] cons.beside ok`, `minix.rs init: hvc0 ok`); this one
#      comes after all of them, so nothing this script does to the guest --
#      its keys, the pauses of its looks -- can disturb the feeder's timed
#      exchanges. It is also the line after which that child reads fd 0 a
#      second time, for the keyboard: a key typed BEFORE it would land in the
#      read that is waiting for the serial probe and print `stdin FAIL`. An
#      UNFED boot never prints it: this script is for fed boots, and against
#      any other it waits out its ceiling and fails.
#
#      Like the feeder's lines, it must be seen on TWO consecutive polls. The
#      log path is usually one an earlier boot wrote, and this script starts
#      an instant before the boot's `> qemu.log` truncates it; one look could
#      find the OLD boot's line. A stale line is gone by the next poll.
#   3. POLLS the log for the line after which the console goes QUIET:
#
#          minix.rs init: fs.hole ok
#
#      The typed row has to come out clean: the echo of thirteen characters,
#      one row, from column 0, nothing else written into it. Every other
#      process writes whole lines, so one line from anybody during the typing
#      breaks the row -- and the console is busy exactly where the spec first
#      put the typing. `stdin ok` arrives on the FEEDER's clock (its settles
#      and gaps are wall-clock seconds), init's prologue on the GUEST's: on
#      the machine this was measured on `stdin ok` came 2.6 s after init's
#      `persist gen=0` with 40 s of silence behind it; slowed tenfold it came
#      BEFORE `fs.fd ok`, `open.deny ok` and the three `dev.*` lines, which
#      then print through the seconds after it. So the typing waits for a
#      line that init prints itself, that ends a row (leaving the cursor at
#      column 0), and that begins a long silence whatever the host's speed:
#      `fs.hole ok` is the last thing init prints before its leak battery,
#      256 doomed writes with nothing printed until `fs.leak ok` -- 59 to
#      76 s later in the default disk and ramdisk boots measured, and longer
#      on a slower host, against seven seconds of typing (measured, slice
#      6.8, K15.5; stage 4 has the margin). The two proof children have said
#      their lines by then and the rotation has not started, so init is the
#      only console writer there is. userland/init holds the line and the
#      leak battery together; its host test holds this script's copy of the
#      text to init's.
#
#      ONE look is enough here, and in stage 5: the two-looks rule defeats a
#      stale log, and stage 2 has already seen this boot's own `stdin ok`
#      twice, 0.2 s apart, in a log the shell truncated before the boot wrote
#      a byte. Everything in the file from then on is this boot's.
#
#      If the line is ALREADY there when stage 2 ends, the script types at
#      once. It cannot know how long ago the line was written; the typed look
#      is the judge of whether the row came out clean. That happens in a
#      STUB-FREE boot (`--no-default-features`), by design of that boot and
#      not of this script: without stub C's kernel-call flood init's whole
#      prologue is over in a fraction of a second, ten seconds before the
#      feeder has finished, and from then on the rotation's programs write
#      to the console without a pause: a dump taken a second after `kbd ok`
#      no longer held the row. No moment of such a boot can show a typed
#      row, so THIS SCRIPT FAILS AGAINST A STUB-FREE BOOT (measured) -- at
#      stage 6, having typed: the keys still arrive and init still prints
#      `kbd ok`, so the serial half of the keyboard's proof can be read
#      from such a boot's log. Judge its screen with `minixrs-fbcheck
#      dump-and-check --scrolled` by hand.
#   4. TYPES the probe, once:
#
#          minixrs-fbcheck type --hold-ms 100 --gap-ms 400 <qmp-sock> $'Minix.rs kbd!\n'
#
#      fourteen keys, one QMP `send-key` each, `M` and `!` with shift held;
#      the final newline is the return key. The text is init's KBD_PROBE --
#      a host test in userland/init reads the KBD_PROBE line below and
#      compares. A `type` that fails is fatal: half a line typed twice is
#      not the probe, so there is no second attempt. The guest is not
#      stopped while it types.
#
#      THE PACE: SLOW, ON PURPOSE. Each key is held 100 ms and the next
#      pressed 400 ms after its release -- a key every half second, seven
#      seconds for the fourteen. Three things bound it (measured, slice 6.8,
#      K15.4), and only the first is tight:
#
#        * NOT FASTER THAN THE DRIVER CAN TAKE, or keys are lost. The
#          keyboard's driver has eight event buffers, a key edge takes two
#          (four with shift), and QEMU drops, silently, an event that finds
#          none free. With the stubs on the driver gets the CPU once per
#          scheduling round -- 50 ms of guest time, stub C's quantum; an
#          interrupt does not preempt it -- so no round may hold more than
#          eight buffers' worth of edges. On the machine this was measured
#          on, a key every 49 ms (20/20) lost nothing in 90 keys; every
#          38 ms (15/15) lost one key in 21 and a shift, 10/10 four or five
#          in 21, and faster than that most of them. A lost key is fatal:
#          the child comes up short and `kbd ok` never prints. And the floor
#          MOVES WITH THE HOST: the round is guest time but QEMU delivers
#          keys on the host's clock, so a QEMU starved of host CPU fits
#          more keys into one round -- throttled tenfold, even a key every
#          200 ms (100/100) lost some. CI's runner is that kind of host
#          (its boots get 1200 s where this machine's take 600). Half a
#          second is ten times the slowest period that lost nothing here.
#        * NO SLOWER LIMIT FROM THE SCREEN CHECK -- there was one, and it is
#          why this script once typed a key every 79 ms. The echo reaches
#          the serial log a character per round with five of the kernel's
#          tick bytes behind it, and goes on collecting them until the next
#          key: the probe's row held 70 at a key every 79 ms and holds 415
#          at this pace (1400 at a key every 1.7 s), against the 120 the
#          checker allows inside a row (tools/fbcheck/src/check.rs,
#          MAX_STRAY). So the pace had a wall on each side, 1.6 times away
#          either way on one machine. The cap is there so that a row cannot
#          be read into the log by calling its missing letters tick bytes;
#          the typed row's letters are not taken from the log at all --
#          stage 6 compares its cells with KBD_ROW exactly -- so the checker
#          now places the row it is told was typed with no cap on the tick
#          bytes inside it (`--typed` in stage 6, `--was-typed` in stage 7,
#          where the row is still on the screen, moving up it). Every other
#          row keeps the 120.
#        * INSIDE THE QUIET STRETCH. Nothing else may write to the console
#          between the first key and stage 6's dump, and what guarantees
#          that is the silence stage 3 waits for: `fs.hole ok` to `fs.leak
#          ok`, 59 to 76 s in the boots measured. The typing takes 7 s of
#          it -- `kbd ok` prints as the return key lands, and the dump is
#          taken within the second -- so 7 s in at least 59; typed at a key
#          every 1.7 s (24 s) it still passed, with 50 s to spare. The
#          stretch and the dump are guest-paced and only the typing itself
#          is host-paced, so a slower host only widens the margin. A pace
#          set from the environment has to keep (hold + gap) x 14 well
#          inside that minute; nothing checks it but stage 6, which fails
#          when a line lands in the row.
#   5. POLLS the log for init's verdict on what it read from fd 0:
#
#          minix.rs init: kbd ok
#
#      for at most SCREENDUMP_KBD_WAIT seconds from the end of the typing
#      (`type` returns one gap after the last key's release, so every key
#      has been sent by then, however slow the pace; the line follows within
#      a second or two). Not there by then: a key was lost on the way (the
#      driver, TTY's pull, the keymap's modifier state) and the child is
#      parked one byte short -- exit 1. `minix.rs init: kbd FAIL` instead:
#      the count was right and the bytes were not -- exit 1 at once. The
#      line says the keys became bytes; it says nothing about the screen.
#   6. THE TYPED LOOK, at once -- nothing may scroll the row away first:
#
#          minixrs-fbcheck dump-and-check --scrolled --typed 'Minix.rs kbd!' \
#              <qmp-sock> <out.ppm> <qemu-log>
#
#      One dump, judged twice: it must be the boot's console (below), and one
#      of its rows must be the typed text exactly. With the row there the
#      checker says so either way -- `fbcheck: early ... (not scrolled yet)
#      typed=yes`, exit 2, which is what a default boot gives (the screen has
#      27 of its 37 rows written at `fs.hole ok`), or `fbcheck: ok ...
#      scrolled=yes typed=yes`, exit 0, which settles stage 7 as well. The
#      dump is copied to <out>.typed.ppm (<out.ppm> less its `.ppm`, plus
#      `.typed.ppm`), since the later looks overwrite <out.ppm>. Anything
#      else -- `FAIL typed row not on screen`, or a screen that is not the
#      boot's -- uses up one of SCREENDUMP_TYPED_TRIES, a second apart; when
#      they are gone the script exits 1. Few tries, because little here is
#      transient: the console is quiet, so only a dump taken mid-glyph can
#      differ from the next one.
#   7. LOOKS, every SCREENDUMP_GAP seconds:
#
#          minixrs-fbcheck dump-and-check --scrolled --was-typed 'Minix.rs kbd!' \
#              <qmp-sock> <out.ppm> <qemu-log>
#
#      Not `--typed` now: the typed row is on its way off the top, and is
#      no longer required. It is still THERE when the screen first scrolls,
#      though -- ten rows from the bottom at `fs.hole ok` -- so the checker
#      is told which row it was, or it would hold that row to the 120 and
#      refuse every screen until it had gone.
#
#      Each look, over QMP, stops the guest, has QEMU write the screen to
#      <out.ppm> as a PPM, lets the guest run again -- always, whatever the
#      dump did -- and then checks the dump against the log. Every look,
#      stage 6's included, therefore PAUSES THE GUEST for as long as QEMU
#      takes to write the dump (milliseconds for 800x600; the checker gives
#      each QMP step 10 s before giving up). Three things can come back:
#
#        * `fbcheck: ok ... scrolled=yes` (exit 0): a scrolled screen that is
#          the boot's. THE FIRST ONE WINS: it is printed and the script exits
#          0.
#        * `fbcheck: early ... (not scrolled yet)` (exit 2): right so far.
#          Not a pass and not a failure, and it does NOT use up a try: the
#          script looks again. One line is printed per change in the number
#          of rows on the screen, not per look.
#        * `fbcheck: FAIL ...` (exit 1; any other status counts the same): a
#          dump that is not the boot's console, or could not be taken. It
#          uses up one of SCREENDUMP_TRIES, and each says why on stderr.
#          When they are used up the script exits 1.
#
#      The tries are not politeness. The screen is never quiet, so a dump can
#      land with a glyph half-painted or a scroll half-repainted (the guest
#      is stopped between two pixel stores); the check refuses such a dump
#      and the next one is of a different instant. A screen that is WRONG
#      fails every try.
#
# It exits 0 only with BOTH verdicts: a `typed=yes` (stage 6) and a
# `scrolled=yes` (stage 6 or 7). Each is printed when it is given, as
#
#     screendump: look <n> ... : fbcheck: early ... (not scrolled yet) typed=yes
#     screendump: look <n> passed ... : fbcheck: ok ... scrolled=yes
#
# and the last line names both.
#
# The QMP socket is ${MINIXRS_QMP:-<repo root>/target/qmp.sock} -- the default
# tools/qemu-run.sh uses, computed the same way. Set MINIXRS_QMP for the boot
# and this script sees it too if it inherits the boot's environment.
#
# <out.ppm> is overwritten by every look, so when the script ends it holds the
# LAST dump taken -- the one the last message is about. It is never deleted:
# on failure it is the evidence (CI uploads it, and the typed look's copy
# beside it). If no dump was ever taken (QEMU gone, no socket) the file is
# absent, or is whatever was there before.
#
# It also gives up: SCREENDUMP_CEILING seconds after it started, whichever
# stage it is in, it exits 1 -- in stage 2 or 3 because the line never came,
# in stage 7 because the screen never scrolled (or never stopped failing) --
# so a boot that never gets that far, or never starts, cannot leave a poller
# behind for good. The ceiling is looked at between looks, so the script can
# outlast it by one look and one gap.
#
# stdout carries nothing. Every line -- the build's, each look's, the verdicts
# -- goes to stderr.
#
# Environment (optional):
#   SCREENDUMP_TRIES=<n>          FAILed looks allowed in stage 7 (default 10)
#   SCREENDUMP_TYPED_TRIES=<n>    FAILed looks allowed in stage 6 (default 3)
#   SCREENDUMP_GAP=<seconds>      between stage 7's looks (default 10; may be
#                                 fractional)
#   SCREENDUMP_KEY_HOLD_MS=<ms>   how long each key is held (default 100)
#   SCREENDUMP_KEY_GAP_MS=<ms>    from a key's release to the next key
#                                 (default 400). Stage 4 says what bounds
#                                 the pair: slower is safe while fourteen
#                                 keys still fit the quiet minute, faster
#                                 loses keys.
#   SCREENDUMP_KBD_WAIT=<seconds> how long stage 5 waits for `kbd ok` after
#                                 the typing (default 60)
#   SCREENDUMP_CEILING=<seconds>  give up this long after starting (default
#                                 1300: a 1200 s boot plus the build in front
#                                 of it)
#   MINIXRS_QMP=<socket>          the QMP socket, as for tools/qemu-run.sh
#   MINIXRS_FBCHECK=<binary>      a built minixrs-fbcheck; skips stage 1
#
# Exit status: 0 the typed row was seen and a dump of a scrolled screen
# passed; 1 a look's tries were used up, the typing failed or was not read
# back, the ceiling passed, or the checker could not be built or run; 64
# usage.

set -euo pipefail

# The line stage 2 waits for, without its count: init prints
# `minix.rs init: stdin ok n=15` (userland/init/src/main.rs). If it moves and
# this does not, the script waits out its ceiling -- loudly. userland/init's
# host test parses THIS LINE and the four below it: keep each one line,
# single-quoted.
GATE='minix.rs init: stdin ok'

# The line stage 3 waits for, whole: init's last before its leak battery.
QUIET='minix.rs init: fs.hole ok'

# What stage 4 types, as a printf %b string: `\n` is the only escape in it,
# and it is the return key. init's KBD_PROBE.
KBD_PROBE='Minix.rs kbd!\n'

# init's verdict on it, without its count, and the failure's spelling.
KBD_OK='minix.rs init: kbd ok'
KBD_FAIL='minix.rs init: kbd FAIL'

# The row stage 6 asks the screen for: the probe less the `\n` escape that
# ends it (two characters here, a backslash and an `n`).
KBD_ROW=${KBD_PROBE%\\n}

# The probe as bytes, for `minixrs-fbcheck type`, which reads no escapes.
# `printf -v`, not `$(printf ...)`: a command substitution strips the final
# newline, and the newline is a key.
printf -v KBD_TEXT '%b' "$KBD_PROBE"

# Seconds between looks at the log. As tools/feed-console.sh: short enough to
# be invisible in a boot's budget, long enough that a stale log is truncated
# between two of them.
POLL=0.2

# Seconds between stage 6's looks.
TYPED_GAP=1

# The checker's exit status for a screen that is right but has not scrolled.
EARLY=2

if [[ $# -ne 2 || -z "$1" || "$1" == -* || -z "$2" || "$2" == -* ]]; then
    echo "usage: $0 <qemu-log> <out.ppm>" >&2
    exit 64
fi
LOG="$1"
OUT="$2"
# Where stage 6's dump is kept: beside <out.ppm>, which later looks overwrite.
TYPED_OUT="${OUT%.ppm}.typed.ppm"

# A whole number of <what> from the environment, or exit 64. Base 10 whatever
# the digits: `08` is invalid octal in an arithmetic context.
whole() {
    if [[ ! "$2" =~ ^[0-9]+$ ]]; then
        echo "screendump: $1 must be a whole number, got '$2'" >&2
        exit 64
    fi
    echo $((10#$2))
}

TRIES="$(whole SCREENDUMP_TRIES "${SCREENDUMP_TRIES:-10}")"
TYPED_TRIES="$(whole SCREENDUMP_TYPED_TRIES "${SCREENDUMP_TYPED_TRIES:-3}")"
CEILING="$(whole SCREENDUMP_CEILING "${SCREENDUMP_CEILING:-1300}")"
KBD_WAIT="$(whole SCREENDUMP_KBD_WAIT "${SCREENDUMP_KBD_WAIT:-60}")"
KEY_HOLD_MS="$(whole SCREENDUMP_KEY_HOLD_MS "${SCREENDUMP_KEY_HOLD_MS:-100}")"
KEY_GAP_MS="$(whole SCREENDUMP_KEY_GAP_MS "${SCREENDUMP_KEY_GAP_MS:-400}")"
if ((TRIES < 1)); then
    echo "screendump: SCREENDUMP_TRIES must be at least 1" >&2
    exit 64
fi
if ((TYPED_TRIES < 1)); then
    echo "screendump: SCREENDUMP_TYPED_TRIES must be at least 1" >&2
    exit 64
fi
# The checker's own limits (tools/fbcheck/src/cli.rs), refused here so that a
# bad pace costs nothing instead of a boot.
if ((KEY_HOLD_MS < 1 || KEY_HOLD_MS > 60000 || KEY_GAP_MS > 60000)); then
    echo "screendump: SCREENDUMP_KEY_HOLD_MS must be 1 to 60000 and SCREENDUMP_KEY_GAP_MS 0 to 60000" >&2
    exit 64
fi
GAP="${SCREENDUMP_GAP:-10}"
if [[ ! "$GAP" =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
    echo "screendump: SCREENDUMP_GAP must be a number of seconds, got '$GAP'" >&2
    exit 64
fi

# The ceiling counts from here, the build included.
SECONDS=0

# The checkout this script is in, wherever it was started from: the runner's
# `git rev-parse --show-toplevel`, asked of the script's own directory.
ROOT="$(git -C "$(dirname -- "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
SOCK="${MINIXRS_QMP:-$ROOT/target/qmp.sock}"

# ---- Stage 1: the checker, built once. --------------------------------------

if [[ -n "${MINIXRS_FBCHECK:-}" ]]; then
    FBCHECK="$MINIXRS_FBCHECK"
else
    # A HOST tool, built from $ROOT so cargo finds the workspace whatever
    # directory we were started in, with all of its output on stderr. The
    # caller's environment may hold flags meant for the kernel, or a default
    # target; scrub those -- the same reflex, and the same list, as
    # tools/qemu-run.sh's nested mkimage build.
    if ! (
        cd "$ROOT"
        env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u CARGO_BUILD_RUSTFLAGS \
            -u CARGO_BUILD_TARGET \
            cargo build -q --release -p minixrs-fbcheck
    ) >&2; then
        echo "screendump: building minixrs-fbcheck failed; no dump was taken" >&2
        exit 1
    fi
    FBCHECK="$ROOT/target/release/minixrs-fbcheck"
fi
if [[ ! -x "$FBCHECK" ]]; then
    echo "screendump: $FBCHECK is not an executable; no dump was taken" >&2
    exit 1
fi

# ---- Stage 2: the gate line in the serial log, on two consecutive polls. ----

# grep needs -a (the log reads as binary: raw tick bytes) and -F (the pattern
# is a literal). A file that does not exist yet is a file without the line.
has_line() {
    grep -aqF -- "$1" "$2" 2>/dev/null
}

seen=0
while ((seen < 2)); do
    if has_line "$GATE" "$LOG"; then
        seen=$((seen + 1))
        if ((seen >= 2)); then
            break
        fi
    else
        seen=0
    fi
    if ((SECONDS >= CEILING)); then
        echo "screendump: gave up after ${CEILING}s: $LOG never showed '$GATE' (an unfed boot, or none?); nothing was typed and no dump was taken" >&2
        exit 1
    fi
    sleep "$POLL"
done
echo "screendump: saw '$GATE' after ${SECONDS}s" >&2

# ---- Stage 3: the line after which the console is quiet. One look. ----------

if has_line "$QUIET" "$LOG"; then
    # Nothing says how long ago: the typed look decides whether it mattered.
    echo "screendump: '$QUIET' was already in $LOG (a stub-free boot? this script needs the stubs on); typing at once" >&2
else
    until has_line "$QUIET" "$LOG"; do
        if ((SECONDS >= CEILING)); then
            echo "screendump: gave up after ${CEILING}s: $LOG never showed '$QUIET'; nothing was typed and no dump was taken" >&2
            exit 1
        fi
        sleep "$POLL"
    done
    echo "screendump: saw '$QUIET' after ${SECONDS}s; typing through $SOCK" >&2
fi

# ---- Stage 4: type the probe. Once; a failure is fatal. ---------------------

status=0
typed="$("$FBCHECK" type --hold-ms "$KEY_HOLD_MS" --gap-ms "$KEY_GAP_MS" "$SOCK" "$KBD_TEXT" 2>&1)" || status=$?
if ((status != 0)); then
    echo "screendump: FAIL typing '$KBD_ROW' and return did not work (status $status): $typed; no dump was taken" >&2
    exit 1
fi
typed_at=$SECONDS
echo "screendump: typed '$KBD_ROW' and return after ${SECONDS}s, ${KEY_HOLD_MS} ms down and ${KEY_GAP_MS} ms apart: $typed" >&2

# ---- Stage 5: init's verdict on what it read. One look. ---------------------

until has_line "$KBD_OK" "$LOG"; do
    if has_line "$KBD_FAIL" "$LOG"; then
        echo "screendump: FAIL $LOG shows '$KBD_FAIL': init read the right number of bytes from the keyboard and they were not the probe; no dump was taken" >&2
        exit 1
    fi
    if ((SECONDS - typed_at >= KBD_WAIT)); then
        echo "screendump: FAIL $LOG did not show '$KBD_OK' within ${KBD_WAIT}s of the typing (a key lost on the way to read(0)?); no dump was taken" >&2
        exit 1
    fi
    if ((SECONDS >= CEILING)); then
        echo "screendump: gave up after ${CEILING}s: $LOG never showed '$KBD_OK'; no dump was taken" >&2
        exit 1
    fi
    sleep "$POLL"
done
echo "screendump: saw '$KBD_OK' after ${SECONDS}s; dumping through $SOCK" >&2

# Say where the last dump is, if there is one.
kept() {
    if [[ -f "$OUT" ]]; then
        echo "$OUT is as the last look left it"
    else
        echo "no dump was ever written to $OUT"
    fi
}

# ---- Stage 6: the typed look, before anything can scroll the row away. ------

looks=0         # looks so far, of any outcome, stages 6 and 7 together
failed=0        # FAILed typed looks so far, of TYPED_TRIES
typed_verdict="" # the verdict line that said `typed=yes`
while :; do
    looks=$((looks + 1))
    # One line either way: `ok` and `early` on stdout, `FAIL` on stderr.
    status=0
    verdict="$("$FBCHECK" dump-and-check --scrolled --typed "$KBD_ROW" "$SOCK" "$OUT" "$LOG" 2>&1)" || status=$?
    # Both passing statuses say `typed=yes`; it is asked for all the same,
    # so that this script cannot record a verdict the checker did not give.
    if ((status == 0 || status == EARLY)) && [[ "$verdict" == *" typed=yes" ]]; then
        typed_verdict="$verdict"
        cp -- "$OUT" "$TYPED_OUT"
        if ((status == 0)); then
            # A scrolled screen that still shows the row: both at once.
            echo "screendump: look $looks passed after ${SECONDS}s: $verdict ($TYPED_OUT)" >&2
            echo "screendump: PASS typed=yes and scrolled=yes, both at look $looks ($OUT)" >&2
            exit 0
        fi
        echo "screendump: look $looks after ${SECONDS}s: $verdict ($TYPED_OUT)" >&2
        break
    fi
    failed=$((failed + 1))
    echo "screendump: look $looks after ${SECONDS}s, typed-look failure $failed/$TYPED_TRIES: $verdict" >&2
    if ((failed >= TYPED_TRIES)); then
        echo "screendump: FAIL $TYPED_TRIES looks did not show the typed row '$KBD_ROW' on a screen that is the boot's; $(kept)" >&2
        exit 1
    fi
    if ((SECONDS >= CEILING)); then
        echo "screendump: FAIL gave up after ${CEILING}s without the typed row '$KBD_ROW'; $(kept)" >&2
        exit 1
    fi
    sleep "$TYPED_GAP"
done
typed_look=$looks

# ---- Stage 7: dump and check, until a scrolled screen passes. ---------------

failed=0     # FAILed looks so far, of TRIES
last_rows="" # the `rows=<n>` of the last early line printed
last_early="$typed_verdict"
if [[ "$typed_verdict" =~ rows=([0-9]+) ]]; then
    last_rows="${BASH_REMATCH[1]}"
fi
while :; do
    if ((SECONDS >= CEILING)); then
        echo "screendump: FAIL gave up after ${CEILING}s and $looks looks ($failed failed) without a scrolled screen that passed (the typed row was seen at look $typed_look); last early result: $last_early; $(kept)" >&2
        exit 1
    fi
    sleep "$GAP"
    looks=$((looks + 1))
    # One line either way: `ok` and `early` on stdout, `FAIL` on stderr.
    status=0
    # `--was-typed`: the typed row, while it is still on the screen, is
    # placed without the cap on tick bytes. It asks for nothing.
    verdict="$("$FBCHECK" dump-and-check --scrolled --was-typed "$KBD_ROW" "$SOCK" "$OUT" "$LOG" 2>&1)" || status=$?
    if ((status == 0)); then
        echo "screendump: look $looks passed after ${SECONDS}s: $verdict ($OUT)" >&2
        echo "screendump: PASS typed=yes at look $typed_look ($TYPED_OUT) and scrolled=yes at look $looks ($OUT)" >&2
        exit 0
    elif ((status == EARLY)); then
        last_early="$verdict"
        rows=""
        if [[ "$verdict" =~ rows=([0-9]+) ]]; then
            rows="${BASH_REMATCH[1]}"
        fi
        # One line per change, not per look: a boot can sit unscrolled for
        # minutes.
        if [[ "$rows" != "$last_rows" ]]; then
            echo "screendump: look $looks after ${SECONDS}s: $verdict" >&2
            last_rows="$rows"
        fi
    else
        failed=$((failed + 1))
        echo "screendump: look $looks after ${SECONDS}s, failure $failed/$TRIES: $verdict" >&2
        if ((failed >= TRIES)); then
            echo "screendump: FAIL $TRIES looks failed (the typed row was seen at look $typed_look); $(kept)" >&2
            exit 1
        fi
    fi
done

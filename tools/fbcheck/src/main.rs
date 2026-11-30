// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `minixrs-fbcheck` — command-line front end for the screen check.
//!
//! ```text
//! minixrs-fbcheck check [--scrolled] [--typed <row> | --was-typed <row>] <dump.ppm> <qemu-log>
//! minixrs-fbcheck dump <qmp-sock> <out.ppm>
//! minixrs-fbcheck dump-and-check [--scrolled] [--typed <row> | --was-typed <row>]
//!                                <qmp-sock> <out.ppm> <qemu-log>
//! minixrs-fbcheck type [--hold-ms <n>] [--gap-ms <n>] <qmp-sock> <text>
//! ```
//!
//! * `check` applies F10 to a dump already taken.
//! * `dump` takes one from a running QEMU over its QMP socket (`stop`,
//!   `screendump`, `cont`).
//! * `dump-and-check` does both, reading the log after the dump.
//! * `type` types `<text>` into the running guest over the same socket, one
//!   QMP `send-key` per character (slice 6.8, decision K13).
//!
//! One line says what happened:
//!
//! | line                                           | on     | exit |
//! | ---------------------------------------------- | ------ | ---- |
//! | `fbcheck: ok <fields> scrolled=yes` (or `=no`) | stdout | 0    |
//! | `fbcheck: early <fields> (not scrolled yet)`   | stdout | 2    |
//! | `fbcheck: FAIL <reason>`                       | stderr | 1    |
//! | `fbcheck: dumped <file>` (`dump` only)         | stdout | 0    |
//! | `fbcheck: typed n=<keys>` (`type` only)        | stdout | 0    |
//!
//! With `--typed`, the `ok` and `early` lines end ` typed=yes`; without it
//! they are exactly as above.
//!
//! `<fields>` is `<w>x<h> <cols>x<rows> rows=<non-blank> wraps=<n> stray=<n>
//! worst=<n>`: the geometry, the screen's non-blank rows, the lines that
//! wrapped, the rows that matched the log only by allowing the kernel's tick
//! bytes inside them, and the most tick bytes one row needed of the rows
//! held to the cap (`check::MAX_STRAY`). A row named with `--typed` or
//! `--was-typed` is not held to it: it counts in `stray=` if it needed any
//! and never in `worst=`.
//!
//! **`--scrolled`** asks for a screen that has scrolled, which is the only
//! kind that proves the scroll path. Without it a screen that is right but
//! has not scrolled yet is `ok … scrolled=no`, exit 0. With it, that screen
//! is `early`, exit 2 — not a failure and not a pass: look again later. A
//! wrong screen is `FAIL`, exit 1, either way.
//!
//! **`--typed <row>`** asks, beyond all of that, for one row of the screen to
//! be `<row>` **exactly**: from column 0, character for character, with only
//! blanks after it (blanks at the end of `<row>` itself are not counted). It
//! is read from the decoded cells alone, with none of the allowance for tick
//! bytes that placing the screen in the log makes — a row one letter short is
//! not the row. A screen that is right and shows the row says so: `ok …
//! scrolled=no typed=yes`, or with `--scrolled` on a screen that has not
//! scrolled, `early … (not scrolled yet) typed=yes`, still exit 2. A screen
//! that is right and does **not** show it is `FAIL typed row not on screen:
//! "<row>" (the screen is otherwise right: <fields> scrolled=yes|no)`, exit
//! 1, scrolled or not. A screen that is wrong fails as it would without the
//! flag. `<row>` must be printable ASCII and not blank, or it is a usage
//! error.
//!
//! Naming the row does one thing to the placement step, and only for a row
//! of the screen that is `<row>` exactly: **that row is placed in the log
//! with no cap on the tick bytes inside it.** TTY echoes a typed line a
//! character at a time, and the kernel's tick bytes land between the
//! characters for as long as the typist takes — some 35 per character at
//! `type`'s default pace, 415 in a thirteen-character row measured, more
//! than three times the cap. The row's content is not in doubt (it was just compared, cell for
//! cell, with a string the caller gave); it must still lie in the log in
//! order, with nothing but tick bytes passed over, where the rows around it
//! say. Every other row keeps the cap. `check`'s module docs, "The typed
//! row", have the argument.
//!
//! **`--was-typed <row>`** is that exemption and nothing else, for the looks
//! that come after the typed one: the row was typed earlier in this boot
//! and is still on the screen, on its way off the top — or already gone.
//! Nothing is required of the screen and the verdict line is exactly as
//! without the flag; a row that is `<row>` is placed without the cap, as
//! under `--typed`. Without it, a screen still showing a slowly typed row
//! is `FAIL screen row … is not in the serial log's console text, even
//! allowing 120 tick bytes inside it` until that row has scrolled away. One
//! check takes `--typed` or `--was-typed`, not both.
//!
//! **`type`** sends each character of `<text>` as a press and release of
//! the key a US keyboard has for it, with `shift` held where it needs it:
//! every printable ASCII character, and a newline, which is the return key.
//! The text is taken as it is — no escapes are read, so a newline is typed by
//! passing one (`$'ok\n'` in a shell). A character with no key — a tab, any
//! other control character, anything outside ASCII — fails the whole command
//! before anything is sent: `FAIL no key of a US keyboard types …`, exit 1.
//! Each key is held for `--hold-ms` milliseconds (default 100, 1 to 60000)
//! and the next is sent `--gap-ms` milliseconds after its release (default
//! 400, 0 to 60000); the command returns that long after the last key, so
//! `type` takes about `(hold + gap) × keys`. The guest is not stopped. QMP
//! serves one client at a time, and `type` holds the socket only while it
//! runs. On success: `fbcheck: typed n=<keys>`.
//!
//! The pace has a floor and, for the check, no ceiling. Too fast and the
//! guest's keyboard driver runs out of event buffers, and QEMU drops what
//! finds none (`tools/screendump.sh`, stage 4, has the measurements). Slow
//! costs only time — but a row typed slowly gathers tick bytes in the serial
//! log, between its letters, far past what the placement step allows inside
//! a row, and it is `--typed` (and `--was-typed` afterwards) that lets a
//! screen showing such a row be placed.
//!
//! A flag may stand anywhere after the subcommand; one with a value takes
//! the next argument as it. A lone `--` ends the flags, so a text or file
//! name may begin with `--`.
//!
//! Exit status: 0 passed (or dumped, or typed); 1 failed; 2 right so far but
//! not scrolled (`--scrolled` only); 64 usage — and then the reason is on
//! stderr as `fbcheck: usage: <reason>`, above the synopsis.
//!
//! Argv parsing is hand-rolled because `deny.toml`'s allow-list keeps
//! third-party crates out of this workspace. Everything with logic worth
//! testing lives in the library — the parsing too (`cli`); this file is
//! dispatch and printing, and is Sonar-coverage-excluded by the
//! `tools/**/src/main.rs` glob.

use std::process::ExitCode;

use minixrs_fbcheck::cli::{self, Command};
use minixrs_fbcheck::qmp::{self, TIMEOUT};
use minixrs_fbcheck::{Outcome, check_files, dump_and_check, verdict};

const USAGE: &str = "usage: minixrs-fbcheck check [--scrolled] [--typed <row> | --was-typed <row>] <dump.ppm> <qemu-log>
       minixrs-fbcheck dump <qmp-sock> <out.ppm>
       minixrs-fbcheck dump-and-check [--scrolled] [--typed <row> | --was-typed <row>]
                                      <qmp-sock> <out.ppm> <qemu-log>
       minixrs-fbcheck type [--hold-ms <n>] [--gap-ms <n>] <qmp-sock> <text>

  --scrolled         only a screen that has scrolled passes; one that has not is `early`, exit 2
  --typed <row>      some row of the screen must be exactly <row>, trailing blanks aside; that
                     row may hold any number of tick bytes in the log
  --was-typed <row>  <row> was typed earlier: required of nothing, but a row that is exactly
                     <row> may hold any number of tick bytes in the log
  --hold-ms <n>      hold each key down for <n> ms (default 100)
  --gap-ms <n>       press the next key <n> ms after the last one's release (default 400)";

/// BSD's `EX_USAGE`, as the scripts in `tools/` use it.
const EX_USAGE: u8 = 64;
/// Right so far, but not what `--scrolled` asked for.
const EX_EARLY: u8 = 2;

fn main() -> ExitCode {
    let command = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(reason) => {
            eprintln!("fbcheck: usage: {reason}");
            eprintln!("{USAGE}");
            return ExitCode::from(EX_USAGE);
        }
    };

    let (checked, ask) = match command {
        Command::Check { dump, log, ask } => (check_files(&dump, &log, ask.typed_row()), ask),
        Command::DumpAndCheck {
            sock,
            out,
            log,
            ask,
        } => (
            dump_and_check(&sock, &out, &log, ask.typed_row(), TIMEOUT),
            ask,
        ),
        Command::Dump { sock, out } => {
            return match qmp::dump(&sock, &out, TIMEOUT) {
                Ok(()) => {
                    println!("fbcheck: dumped {}", out.display());
                    ExitCode::SUCCESS
                }
                Err(reason) => fail(&reason),
            };
        }
        Command::Type {
            sock,
            text,
            hold,
            gap,
        } => {
            return match qmp::type_text(&sock, &text, hold, gap, TIMEOUT) {
                Ok(keys) => {
                    println!("fbcheck: typed n={keys}");
                    ExitCode::SUCCESS
                }
                Err(reason) => fail(&reason),
            };
        }
    };

    match checked.and_then(|report| verdict(&report, ask.scrolled, ask.typed.as_deref())) {
        Ok(Outcome::Pass(line)) => {
            println!("fbcheck: {line}");
            ExitCode::SUCCESS
        }
        Ok(Outcome::Early(line)) => {
            println!("fbcheck: {line}");
            ExitCode::from(EX_EARLY)
        }
        Err(reason) => fail(&reason),
    }
}

fn fail(reason: &str) -> ExitCode {
    eprintln!("fbcheck: FAIL {reason}");
    ExitCode::FAILURE
}

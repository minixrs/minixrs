// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! `fbcheck` — proves a framebuffer console drew what the boot wrote (slice
//! 6.7, decisions F10 and F11).
//!
//! The console's screen is never quiet — init's rotation prints for ever — so
//! there is no fixed picture to compare a screen dump with. This tool instead
//! checks a dump against two things that *are* known: the renderer, and the
//! boot's own serial log.
//!
//! * [`ppm`] reads the dump: the binary PPM a QMP `screendump` writes.
//! * [`check`] is the proof. The dump is the size TTY reported; every cell is
//!   a glyph, decoded with the TTY library that painted it (`minixrs-tty`'s
//!   `paint::decode_cell`); and the text decoded is in the serial log, which
//!   `pl011` wrote and the renderer never touched. That last step is what
//!   makes this more than the renderer agreeing with itself. The serial
//!   line has other writers, so the log is read as it really is: the
//!   kernel's own lines are taken out, and the screen must then be one
//!   unbroken stretch of what is left — every row where the row above leaves
//!   off — with nothing in it but the kernel's per-tick bytes. The check
//!   also says whether the screen has scrolled yet ([`outcome`]): only a
//!   scrolled screen proves the scroll path. [`check`]'s module docs give
//!   the rule exactly, and what it does not see.
//! * [`qmp`] takes the dump from a running QEMU: `stop`, `screendump`, `cont`.
//!
//! Since slice 6.8 (decision K13) it also proves a keyboard: [`qmp`] types a
//! text into the guest, one `send-key` per character
//! ([`qmp::type_text`]), and a check can be asked for the row that typing
//! should have left on the screen ([`verdict`], `--typed`). That row is
//! matched **exactly** in the decoded cells, with none of the allowance the
//! placement step makes for tick bytes — so for that one row, a lost letter
//! is seen. And because its content is settled that way, the placement step
//! does not hold that row to its cap on tick bytes: a line typed slowly has
//! hundreds of them between its letters in the log ([`check`]'s "The typed
//! row").
//!
//! * [`cli`] reads the command line.
//!
//! The functions here join them for the binary, which is dispatch and
//! printing and nothing else (`src/main.rs`, coverage-excluded by the
//! `tools/**/src/main.rs` glob like every host tool's). `tools/screendump.sh`
//! is the caller that knows *when* to dump and how often to retry.
//!
//! Host-only, `std`, Unix-only (the QMP socket is a Unix socket), and — like
//! the library it leans on — free of `unsafe`.

#![forbid(unsafe_code)]

pub mod check;
pub mod cli;
pub mod ppm;
pub mod qmp;

use std::path::Path;
use std::time::Duration;

pub use check::{CheckError, MIN_ROWS, Report};

/// What a screen that is the boot's amounts to, given what was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A pass. The line is `ok <fields> scrolled=yes|no`, and from
    /// [`verdict`] with a typed row asked for, ` typed=yes` after that.
    Pass(String),
    /// Right so far, but a scrolled screen was asked for and this one has
    /// not scrolled yet. Neither a pass nor a failure: look again later. The
    /// line is `early <fields> (not scrolled yet)`, and from [`verdict`] with
    /// a typed row asked for (and found), ` typed=yes` after that.
    Early(String),
}

/// Judge a report: with `want_scrolled`, only a scrolled screen passes.
///
/// Until a screen has scrolled, nothing has exercised the scroll path — the
/// grid shifting and the screen being repainted from it — so a caller that
/// wants the console proved asks for a scrolled one and keeps looking while
/// it gets `Early`.
pub fn outcome(report: &Report, want_scrolled: bool) -> Outcome {
    if want_scrolled && !report.scrolled {
        Outcome::Early(format!("early {} (not scrolled yet)", report.fields()))
    } else {
        Outcome::Pass(report.to_string())
    }
}

/// Judge a report as [`outcome`] does, and — with `typed` — require that row
/// on the screen too (slice 6.8, decision K13).
///
/// The row is looked for with [`Report::shows_row`]: exactly, from column 0,
/// trailing blanks aside, in the decoded cells alone. Found, the verdict line
/// gains ` typed=yes` — on a pass and on an `early` alike, so a caller
/// waiting for a scroll can record that the row was seen. Not found, the
/// screen is refused whether or not it has scrolled, and the reason begins
/// `typed row not on screen`. Without `typed` this is [`outcome`], and its
/// lines are byte for byte what they were before the flag existed.
pub fn verdict(
    report: &Report,
    want_scrolled: bool,
    typed: Option<&str>,
) -> Result<Outcome, String> {
    let judged = outcome(report, want_scrolled);
    let Some(row) = typed else {
        return Ok(judged);
    };
    if !report.shows_row(row) {
        let scrolled = if report.scrolled { "yes" } else { "no" };
        return Err(format!(
            "typed row not on screen: {row:?} (the screen is otherwise right: {} \
             scrolled={scrolled})",
            report.fields()
        ));
    }
    Ok(match judged {
        Outcome::Pass(line) => Outcome::Pass(format!("{line} typed=yes")),
        Outcome::Early(line) => Outcome::Early(format!("{line} typed=yes")),
    })
}

/// Apply the check to a dump file and a serial-log file.
///
/// `typed` is the row the caller says a keyboard typed, if it says so
/// (`--typed` or `--was-typed`): [`check::check_typed`] places that row
/// without the cap on tick bytes. It requires nothing — [`verdict`] does.
pub fn check_files(dump: &Path, log: &Path, typed: Option<&str>) -> Result<Report, String> {
    let image = std::fs::read(dump).map_err(|e| format!("reading {}: {e}", dump.display()))?;
    let image = ppm::Ppm::parse(&image).map_err(|e| format!("{}: {e}", dump.display()))?;
    let log = std::fs::read(log).map_err(|e| format!("reading {}: {e}", log.display()))?;
    check::check_typed(&image, &log, typed.map(str::as_bytes)).map_err(|e| e.to_string())
}

/// Dump the running guest's screen to `out`, then check it against `log`.
///
/// The order matters: the log is read **after** the guest has been stopped
/// and dumped. TTY writes each byte to the UART before it draws it (F9), so
/// everything on the dumped screen was already on the serial line; reading the
/// log first could miss the newest rows.
pub fn dump_and_check(
    sock: &Path,
    out: &Path,
    log: &Path,
    typed: Option<&str>,
    timeout: Duration,
) -> Result<Report, String> {
    qmp::dump(sock, out, timeout)?;
    check_files(out, log, typed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qmp::testing::{GREETING, RETURN, Scratch, executed, healthy, serve};
    use minixrs_tty::grid::Grid;

    const SHORT: Duration = Duration::from_millis(300);
    const TEXT: &[u8] = b"one 1\ntwo 2\nthree 3\nfour 4\nfive 5\nsix 6\nseven 7\neight 8\n";
    const FB_OK: &[u8] = b"[diag tty] fb ok w=80 h=160 cols=10 rows=10\n";

    /// An 80×160 screen showing `text`, as a PPM file's bytes.
    fn screen(text: &[u8]) -> Vec<u8> {
        let fmt = check::dump_format(80, 160).unwrap();
        let mut grid = Grid::new(fmt.cols(), fmt.rows());
        for &byte in text {
            grid.put(byte);
        }
        check::render(&fmt, &grid).to_ppm()
    }

    fn log_file(scratch: &Scratch, body: &[u8]) -> std::path::PathBuf {
        let path = scratch.path("qemu.log");
        std::fs::write(&path, [FB_OK, body].concat()).unwrap();
        path
    }

    #[test]
    fn check_files_passes_a_dump_that_matches_its_log() {
        let scratch = Scratch::new();
        let dump = scratch.path("screen.ppm");
        std::fs::write(&dump, screen(TEXT)).unwrap();
        let report = check_files(&dump, &log_file(&scratch, TEXT), None).unwrap();
        assert_eq!(
            report.to_string(),
            "ok 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 scrolled=no"
        );
    }

    #[test]
    fn only_a_scrolled_screen_passes_when_one_is_asked_for() {
        let scratch = Scratch::new();
        let dump = scratch.path("screen.ppm");

        // Eight lines on ten rows: right, and not scrolled.
        std::fs::write(&dump, screen(TEXT)).unwrap();
        let report = check_files(&dump, &log_file(&scratch, TEXT), None).unwrap();
        assert!(!report.scrolled);
        assert_eq!(
            outcome(&report, false),
            Outcome::Pass("ok 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 scrolled=no".into())
        );
        assert_eq!(
            outcome(&report, true),
            Outcome::Early(
                "early 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 (not scrolled yet)".into()
            )
        );

        // Three more lines and it has scrolled: a pass either way.
        let more = [
            TEXT,
            b"nine 9
ten 10
eleven 11
",
        ]
        .concat();
        std::fs::write(&dump, screen(&more)).unwrap();
        let report = check_files(&dump, &log_file(&scratch, &more), None).unwrap();
        assert!(report.scrolled);
        let line = "ok 80x160 10x10 rows=9 wraps=0 stray=0 worst=0 scrolled=yes";
        assert_eq!(outcome(&report, true), Outcome::Pass(line.into()));
        assert_eq!(outcome(&report, false), Outcome::Pass(line.into()));
    }

    /// A screen that has not scrolled, its third row typed.
    const TYPED: &[u8] = b"one 1\ntwo 2\nkbd> Mi!\nfour 4\nfive 5\nsix 6\nseven 7\neight 8\n";

    fn report_of(scratch: &Scratch, text: &[u8]) -> Report {
        let dump = scratch.path("screen.ppm");
        std::fs::write(&dump, screen(text)).unwrap();
        check_files(&dump, &log_file(scratch, text), None).unwrap()
    }

    #[test]
    fn without_a_typed_row_the_verdict_is_what_it_always_was() {
        let scratch = Scratch::new();
        let report = report_of(&scratch, TYPED);
        for want_scrolled in [false, true] {
            assert_eq!(
                verdict(&report, want_scrolled, None),
                Ok(outcome(&report, want_scrolled))
            );
        }
        assert_eq!(
            verdict(&report, false, None),
            Ok(Outcome::Pass(
                "ok 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 scrolled=no".into()
            ))
        );
        assert_eq!(
            verdict(&report, true, None),
            Ok(Outcome::Early(
                "early 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 (not scrolled yet)".into()
            ))
        );
    }

    #[test]
    fn a_typed_row_on_the_screen_is_said_so_on_a_pass() {
        let scratch = Scratch::new();
        let report = report_of(&scratch, TYPED);
        assert_eq!(
            verdict(&report, false, Some("kbd> Mi!")),
            Ok(Outcome::Pass(
                "ok 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 scrolled=no typed=yes".into()
            ))
        );

        // Scrolled, with the typed row still on the screen: a pass with or
        // without `--scrolled`.
        let more = [TYPED, b"nine 9\nten 10\n"].concat();
        let report = report_of(&scratch, &more);
        assert!(report.scrolled);
        let line = "ok 80x160 10x10 rows=9 wraps=0 stray=0 worst=0 scrolled=yes typed=yes";
        for want_scrolled in [false, true] {
            assert_eq!(
                verdict(&report, want_scrolled, Some("kbd> Mi!")),
                Ok(Outcome::Pass(line.into()))
            );
        }
    }

    #[test]
    fn a_typed_row_on_a_screen_that_has_not_scrolled_is_early_and_says_it_was_seen() {
        let scratch = Scratch::new();
        let report = report_of(&scratch, TYPED);
        assert!(!report.scrolled);
        assert_eq!(
            verdict(&report, true, Some("kbd> Mi!")),
            Ok(Outcome::Early(
                "early 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 (not scrolled yet) typed=yes"
                    .into()
            ))
        );
    }

    #[test]
    fn a_missing_typed_row_is_a_failure_scrolled_or_not_asked_for_or_not() {
        let scratch = Scratch::new();
        // A right screen that has not scrolled: a pass, or `early`, until a
        // typed row it does not show is asked for.
        let report = report_of(&scratch, TEXT);
        assert!(!report.scrolled);
        for want_scrolled in [false, true] {
            let err = verdict(&report, want_scrolled, Some("kbd> Mi!")).unwrap_err();
            assert_eq!(
                err,
                "typed row not on screen: \"kbd> Mi!\" (the screen is otherwise right: \
                 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 scrolled=no)"
            );
        }
        // And a right screen that has: the row scrolled away, or never came.
        let more = [TEXT, b"nine 9\nten 10\neleven 11\n"].concat();
        let report = report_of(&scratch, &more);
        assert!(report.scrolled);
        for want_scrolled in [false, true] {
            let err = verdict(&report, want_scrolled, Some("kbd> Mi!")).unwrap_err();
            assert!(
                err.starts_with("typed row not on screen: \"kbd> Mi!\""),
                "{err}"
            );
            assert!(err.ends_with("scrolled=yes)"), "{err}");
        }
    }

    #[test]
    fn a_typed_row_is_matched_exactly() {
        let scratch = Scratch::new();
        let report = report_of(&scratch, TYPED);
        // Trailing blanks aside.
        assert!(verdict(&report, false, Some("kbd> Mi!   ")).is_ok());
        for near in [
            "kbd> M!",
            "kbd> Mii!",
            " kbd> Mi!",
            "bd> Mi!",
            "kbd> mi!",
            "kbd> Mi",
            "",
        ] {
            let err = verdict(&report, false, Some(near)).unwrap_err();
            assert!(
                err.starts_with("typed row not on screen"),
                "{near:?}: {err}"
            );
        }
        // Longer than the screen is wide.
        let err = verdict(&report, false, Some("kbd> Mi! and more")).unwrap_err();
        assert!(err.starts_with("typed row not on screen"), "{err}");
    }

    #[test]
    fn a_screen_the_placement_check_refuses_is_refused_for_that_typed_row_or_not() {
        // `--typed` is beyond the placement check, never instead of it: a
        // screen showing the typed row that the log does not explain fails
        // with the placement check's own reason.
        let scratch = Scratch::new();
        let dump = scratch.path("screen.ppm");
        std::fs::write(&dump, screen(TYPED)).unwrap();
        let err = check_files(&dump, &log_file(&scratch, TEXT), None).unwrap_err();
        assert!(
            err.starts_with("screen row 2 is not in the serial log"),
            "{err}"
        );
    }

    /// [`TYPED`]'s log as a slow typist leaves it: sixty tick bytes after
    /// each character of the typed row but the last, 420 in the row.
    fn slowly(scratch: &Scratch) -> std::path::PathBuf {
        let mut echo = Vec::new();
        for (i, &byte) in b"kbd> Mi!".iter().enumerate() {
            echo.push(byte);
            if i < 7 {
                echo.extend_from_slice(&[b'C'; 60]);
            }
        }
        let body = [b"one 1\ntwo 2\n".as_slice(), &echo, &TYPED[20..]].concat();
        assert_eq!(body.len(), TYPED.len() + 420);
        log_file(scratch, &body)
    }

    #[test]
    fn a_row_typed_slowly_passes_when_it_is_named_and_only_then() {
        let scratch = Scratch::new();
        let dump = scratch.path("screen.ppm");
        std::fs::write(&dump, screen(TYPED)).unwrap();
        let log = slowly(&scratch);

        // Unnamed: the placement check's refusal, in the words it always had.
        assert_eq!(
            check_files(&dump, &log, None).unwrap_err(),
            "screen row 2 is not in the serial log's console text, even allowing 120 tick bytes inside it: \"kbd> Mi!\""
        );
        // Named, the screen places, and the verdict lines are the lines
        // they were: `--typed`'s with its ` typed=yes`...
        let report = check_files(&dump, &log, Some("kbd> Mi!")).unwrap();
        assert_eq!(
            verdict(&report, false, Some("kbd> Mi!")),
            Ok(Outcome::Pass(
                "ok 80x160 10x10 rows=8 wraps=0 stray=1 worst=0 scrolled=no typed=yes".into()
            ))
        );
        assert_eq!(
            verdict(&report, true, Some("kbd> Mi!")),
            Ok(Outcome::Early(
                "early 80x160 10x10 rows=8 wraps=0 stray=1 worst=0 (not scrolled yet) typed=yes"
                    .into()
            ))
        );
        // ... and `--was-typed`'s, which requires nothing, without it.
        assert_eq!(
            verdict(&report, false, None),
            Ok(Outcome::Pass(
                "ok 80x160 10x10 rows=8 wraps=0 stray=1 worst=0 scrolled=no".into()
            ))
        );
        // Another row named: this one is a row like any other again.
        let err = check_files(&dump, &log, Some("two 2")).unwrap_err();
        assert!(
            err.starts_with("screen row 2 is not in the serial log"),
            "{err}"
        );
    }

    #[test]
    fn a_named_row_that_is_not_on_the_screen_changes_nothing_about_placement() {
        // What `--was-typed` is for: the row has scrolled away, and the
        // screen is judged as if nothing had been named.
        let scratch = Scratch::new();
        let report = report_of(&scratch, TEXT);
        let dump = scratch.path("screen.ppm");
        let named = check_files(&dump, &log_file(&scratch, TEXT), Some("kbd> Mi!")).unwrap();
        assert_eq!(named, report);
        assert_eq!(
            verdict(&named, false, None),
            Ok(Outcome::Pass(
                "ok 80x160 10x10 rows=8 wraps=0 stray=0 worst=0 scrolled=no".into()
            ))
        );
    }

    #[test]
    fn dump_and_check_hands_the_named_row_to_the_check() {
        let scratch = Scratch::new();
        let (sock, out) = (scratch.path("q.sock"), scratch.path("screen.ppm"));
        let log = slowly(&scratch);
        let server = serve(&sock, Some(GREETING), healthy(screen(TYPED)));
        let report = dump_and_check(&sock, &out, &log, Some("kbd> Mi!"), SHORT).unwrap();
        assert_eq!((report.stray, report.worst), (1, 0));
        server.join().unwrap();
        let sock = scratch.path("q2.sock");
        let server = serve(&sock, Some(GREETING), healthy(screen(TYPED)));
        let err = dump_and_check(&sock, &out, &log, None, SHORT).unwrap_err();
        assert!(err.contains("even allowing 120 tick bytes"), "{err}");
        server.join().unwrap();
    }

    #[test]
    fn check_files_names_the_file_it_could_not_use() {
        let scratch = Scratch::new();
        let log = log_file(&scratch, TEXT);

        let missing = scratch.path("missing.ppm");
        let err = check_files(&missing, &log, None).unwrap_err();
        assert!(err.contains("missing.ppm"), "{err}");

        let png = scratch.path("screen.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        let err = check_files(&png, &log, None).unwrap_err();
        assert!(err.contains("screen.png") && err.contains("P6"), "{err}");

        let dump = scratch.path("screen.ppm");
        std::fs::write(&dump, screen(TEXT)).unwrap();
        let err = check_files(&dump, &scratch.path("no.log"), None).unwrap_err();
        assert!(err.contains("no.log"), "{err}");

        // And the check's own refusal comes through as its message.
        let err = check_files(&dump, &log_file(&scratch, b"another boot\n"), None).unwrap_err();
        assert_eq!(
            err,
            "screen row 0 is not in the serial log's console text, even allowing 120 tick bytes inside it: \"one 1\""
        );
    }

    #[test]
    fn dump_and_check_takes_the_dump_and_passes_it() {
        let scratch = Scratch::new();
        let (sock, out) = (scratch.path("q.sock"), scratch.path("screen.ppm"));
        let server = serve(&sock, Some(GREETING), healthy(screen(TEXT)));

        let report = dump_and_check(&sock, &out, &log_file(&scratch, TEXT), None, SHORT).unwrap();
        assert_eq!(report.non_blank_rows, 8);
        assert_eq!(report.text[7], "eight 8");

        let commands = server.join().unwrap();
        assert_eq!(executed(&commands[1]), "stop");
        assert_eq!(executed(&commands[3]), "cont");
    }

    #[test]
    fn dump_and_check_refuses_a_screen_the_log_does_not_explain_and_keeps_the_dump() {
        let scratch = Scratch::new();
        let (sock, out) = (scratch.path("q.sock"), scratch.path("screen.ppm"));
        let image = screen(TEXT);
        let server = serve(&sock, Some(GREETING), healthy(image.clone()));

        let log = log_file(&scratch, b"one 1\ntwo 2\n");
        let err = dump_and_check(&sock, &out, &log, None, SHORT).unwrap_err();
        assert_eq!(
            err,
            "screen row 2 is not in the serial log's console text, even allowing 120 tick bytes inside it: \"three 3\""
        );
        assert_eq!(std::fs::read(&out).unwrap(), image, "the dump is kept");
        // The guest was let go before the check ran.
        assert_eq!(executed(server.join().unwrap().last().unwrap()), "cont");
    }

    #[test]
    fn dump_and_check_does_not_check_a_stale_dump_when_the_dump_fails() {
        let scratch = Scratch::new();
        let (sock, out) = (scratch.path("q.sock"), scratch.path("screen.ppm"));
        // An earlier try's passing dump is still on disk.
        std::fs::write(&out, screen(TEXT)).unwrap();
        let server = serve(&sock, Some(GREETING), |command| {
            match executed(command).as_str() {
                "screendump" => {
                    vec![r#"{"error": {"class": "GenericError", "desc": "no console"}}"#.into()]
                }
                _ => vec![RETURN.into()],
            }
        });
        let err = dump_and_check(&sock, &out, &log_file(&scratch, TEXT), None, SHORT).unwrap_err();
        assert!(err.contains("no console"), "{err}");
        server.join().unwrap();
    }
}

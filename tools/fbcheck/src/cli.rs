// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The command line, read: which subcommand, its operands, its flags.
//!
//! ```text
//! check [--scrolled] [--typed <row> | --was-typed <row>] <dump.ppm> <qemu-log>
//! dump <qmp-sock> <out.ppm>
//! dump-and-check [--scrolled] [--typed <row> | --was-typed <row>] <qmp-sock> <out.ppm> <qemu-log>
//! type [--hold-ms <n>] [--gap-ms <n>] <qmp-sock> <text>
//! ```
//!
//! [`parse`] turns the arguments after the program's name into a
//! [`Command`], or into the reason they are not one — a usage error, which
//! the binary reports with exit status 64. It is here and not in
//! `src/main.rs` so that it is tested: what is refused matters as much as
//! what is accepted.
//!
//! The rules:
//!
//! * The subcommand is the first argument. A flag may stand anywhere after
//!   it, among the operands.
//! * `--typed`, `--was-typed`, `--hold-ms` and `--gap-ms` each take the **next
//!   argument** as their value, whatever it looks like, and may be given once.
//!   `--scrolled` takes none.
//! * A lone `--` ends the flags: everything after it is an operand, so a text
//!   or a file name may begin with `--`.
//! * A flag is accepted only by a subcommand it means something to; an
//!   argument that is not one of the five flags is an operand, and each
//!   subcommand takes an exact number of those.
//! * `--typed`'s row must be something a screen row can be: printable ASCII
//!   (`0x20`–`0x7E`) with at least one character that is not a blank. An
//!   empty or blank row would "match" any empty row of any screen, so it is
//!   refused rather than checked. `--was-typed`'s row likewise.
//! * `--typed` and `--was-typed` name the same thing — the row a keyboard
//!   typed — and differ in what they ask ([`Ask`]), so one check takes one of
//!   them, not both.
//! * `type`'s text must be UTF-8 and not empty. Whether each of its
//!   characters has a key is **not** decided here: that is a failure of the
//!   typing (exit 1), reported by [`crate::qmp::type_text`].
//! * `--hold-ms` is 1 to [`MAX_MS`] and `--gap-ms` 0 to [`MAX_MS`], in
//!   decimal. A hold of 0 is refused because QEMU reads it as "the default".
//!
//! Hand-rolled, like the JSON: `deny.toml`'s allow-list keeps CLI crates out
//! of this workspace.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use crate::qmp::{GAP, HOLD};

/// The longest hold or gap `type` accepts, in milliseconds: a minute.
pub const MAX_MS: u64 = 60_000;

/// What a check is asked for beyond the screen being the boot's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ask {
    /// `--scrolled`: only a scrolled screen passes.
    pub scrolled: bool,
    /// `--typed <row>`: this row must be on the screen.
    pub typed: Option<String>,
    /// `--was-typed <row>`: this row was typed earlier in the boot and may or
    /// may not still be on the screen. Nothing is required and the verdict
    /// line says nothing of it; if it is there, it is placed in the log as
    /// `--typed`'s row is, exempt from the cap on tick bytes.
    pub was_typed: Option<String>,
}

impl Ask {
    /// The row the caller says a keyboard typed, under either flag: the one
    /// row the placement check does not hold to `check::MAX_STRAY`.
    pub fn typed_row(&self) -> Option<&str> {
        self.typed.as_deref().or(self.was_typed.as_deref())
    }
}

/// One invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `check`: judge a dump already taken.
    Check {
        dump: PathBuf,
        log: PathBuf,
        ask: Ask,
    },
    /// `dump`: take one.
    Dump { sock: PathBuf, out: PathBuf },
    /// `dump-and-check`: both.
    DumpAndCheck {
        sock: PathBuf,
        out: PathBuf,
        log: PathBuf,
        ask: Ask,
    },
    /// `type`: type a text into the guest.
    Type {
        sock: PathBuf,
        text: String,
        hold: Duration,
        gap: Duration,
    },
}

/// Read the arguments after the program's name. `Err` is a usage error: why
/// they are not a command.
pub fn parse<I: IntoIterator<Item = OsString>>(args: I) -> Result<Command, String> {
    let mut args = args.into_iter();
    let command = args.next().ok_or("no subcommand")?;
    let command = command
        .to_str()
        .ok_or_else(|| format!("unknown subcommand {}", command.display()))?;

    let mut operands: Vec<OsString> = Vec::new();
    let mut scrolled = false;
    let mut typed: Option<String> = None;
    let mut was_typed: Option<String> = None;
    let mut hold: Option<Duration> = None;
    let mut gap: Option<Duration> = None;
    let mut flags_ended = false;
    while let Some(arg) = args.next() {
        let flag = if flags_ended { None } else { arg.to_str() };
        match flag {
            Some("--") => flags_ended = true,
            Some("--scrolled") => scrolled = true,
            Some("--typed") => once(&mut typed, "--typed", typed_row("--typed", args.next())?)?,
            Some("--was-typed") => once(
                &mut was_typed,
                "--was-typed",
                typed_row("--was-typed", args.next())?,
            )?,
            Some("--hold-ms") => {
                once(&mut hold, "--hold-ms", millis("--hold-ms", args.next(), 1)?)?
            }
            Some("--gap-ms") => once(&mut gap, "--gap-ms", millis("--gap-ms", args.next(), 0)?)?,
            _ => operands.push(arg),
        }
    }

    // Which flags this subcommand has a use for.
    let (checks, types) = match command {
        "check" | "dump-and-check" => (true, false),
        "type" => (false, true),
        "dump" => (false, false),
        other => return Err(format!("unknown subcommand {other:?}")),
    };
    for (given, allowed, name) in [
        (scrolled, checks, "--scrolled"),
        (typed.is_some(), checks, "--typed"),
        (was_typed.is_some(), checks, "--was-typed"),
        (hold.is_some(), types, "--hold-ms"),
        (gap.is_some(), types, "--gap-ms"),
    ] {
        if given && !allowed {
            return Err(format!("{command} takes no {name}"));
        }
    }

    if typed.is_some() && was_typed.is_some() {
        return Err("--typed and --was-typed name the same row; give one of them".to_string());
    }

    let ask = Ask {
        scrolled,
        typed,
        was_typed,
    };
    let count = operands.len();
    let mut operands = operands.into_iter();
    let mut path = || operands.next().map(PathBuf::from).unwrap_or_default();
    match (command, count) {
        ("check", 2) => Ok(Command::Check {
            dump: path(),
            log: path(),
            ask,
        }),
        ("dump", 2) => Ok(Command::Dump {
            sock: path(),
            out: path(),
        }),
        ("dump-and-check", 3) => Ok(Command::DumpAndCheck {
            sock: path(),
            out: path(),
            log: path(),
            ask,
        }),
        ("type", 2) => {
            let sock = path();
            let text = operands
                .next()
                .unwrap_or_default()
                .into_string()
                .map_err(|_| "the text to type is not UTF-8".to_string())?;
            if text.is_empty() {
                return Err("the text to type is empty".to_string());
            }
            Ok(Command::Type {
                sock,
                text,
                hold: hold.unwrap_or(HOLD),
                gap: gap.unwrap_or(GAP),
            })
        }
        _ => Err(format!("{command} does not take {count} operands")),
    }
}

/// Set a flag's value, refusing a second one.
fn once<T>(slot: &mut Option<T>, name: &str, value: T) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{name} given twice"));
    }
    *slot = Some(value);
    Ok(())
}

/// `--typed`'s value, or `--was-typed`'s: a row a screen can show, and not a
/// blank one.
fn typed_row(name: &str, value: Option<OsString>) -> Result<String, String> {
    let row = value
        .ok_or_else(|| format!("{name} needs a row"))?
        .into_string()
        .map_err(|_| format!("{name}'s row is not UTF-8"))?;
    if !row.bytes().all(|byte| (0x20..=0x7E).contains(&byte)) {
        return Err(format!(
            "{name}'s row {row:?} holds a character no screen row can show \
             (printable ASCII only)"
        ));
    }
    if row.bytes().all(|byte| byte == b' ') {
        return Err(format!("{name} needs a row that is not empty or blank"));
    }
    Ok(row)
}

/// A flag's value in milliseconds: decimal digits only, `least` to
/// [`MAX_MS`].
fn millis(name: &str, value: Option<OsString>, least: u64) -> Result<Duration, String> {
    let value = value.ok_or_else(|| format!("{name} needs a number of milliseconds"))?;
    let bad = || {
        format!(
            "{name} takes {least} to {MAX_MS} milliseconds in decimal, not {}",
            value.display()
        )
    };
    let digits = value
        .to_str()
        .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or_else(bad)?;
    let ms: u64 = digits.parse().map_err(|_| bad())?;
    if (least..=MAX_MS).contains(&ms) {
        Ok(Duration::from_millis(ms))
    } else {
        Err(bad())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    fn ask(scrolled: bool, typed: Option<&str>) -> Ask {
        Ask {
            scrolled,
            typed: typed.map(str::to_string),
            was_typed: None,
        }
    }

    fn check(scrolled: bool, typed: Option<&str>) -> Command {
        Command::Check {
            dump: "d.ppm".into(),
            log: "q.log".into(),
            ask: ask(scrolled, typed),
        }
    }

    fn dump_and_check(scrolled: bool, typed: Option<&str>) -> Command {
        Command::DumpAndCheck {
            sock: "q.sock".into(),
            out: "d.ppm".into(),
            log: "q.log".into(),
            ask: ask(scrolled, typed),
        }
    }

    fn typing(text: &str, hold_ms: u64, gap_ms: u64) -> Command {
        Command::Type {
            sock: "q.sock".into(),
            text: text.into(),
            hold: Duration::from_millis(hold_ms),
            gap: Duration::from_millis(gap_ms),
        }
    }

    /// The reason `args` is refused; panics if it is accepted.
    fn refused(args: &[&str]) -> String {
        let reason = parse_strs(args).expect_err(&format!("{args:?} was accepted"));
        assert!(!reason.is_empty(), "{args:?} was refused without a reason");
        reason
    }

    // --- what there was before 6.8 ------------------------------------------------

    #[test]
    fn the_three_original_subcommands_read_as_they_always_did() {
        assert_eq!(
            parse_strs(&["check", "d.ppm", "q.log"]),
            Ok(check(false, None))
        );
        assert_eq!(
            parse_strs(&["dump", "q.sock", "d.ppm"]),
            Ok(Command::Dump {
                sock: "q.sock".into(),
                out: "d.ppm".into()
            })
        );
        assert_eq!(
            parse_strs(&["dump-and-check", "q.sock", "d.ppm", "q.log"]),
            Ok(dump_and_check(false, None))
        );
    }

    #[test]
    fn scrolled_may_stand_anywhere_after_the_subcommand() {
        for args in [
            ["check", "--scrolled", "d.ppm", "q.log"],
            ["check", "d.ppm", "--scrolled", "q.log"],
            ["check", "d.ppm", "q.log", "--scrolled"],
        ] {
            assert_eq!(parse_strs(&args), Ok(check(true, None)), "{args:?}");
        }
        assert_eq!(
            parse_strs(&["dump-and-check", "q.sock", "--scrolled", "d.ppm", "q.log"]),
            Ok(dump_and_check(true, None))
        );
        // Given twice it is still given, as it always was.
        assert_eq!(
            parse_strs(&["check", "--scrolled", "d.ppm", "q.log", "--scrolled"]),
            Ok(check(true, None))
        );
    }

    #[test]
    fn the_wrong_number_of_operands_or_no_subcommand_is_a_usage_error() {
        for args in [
            &[][..],
            &[""],
            &["--scrolled"],
            &["frobnicate", "a", "b"],
            &["check"],
            &["check", "d.ppm"],
            &["check", "d.ppm", "q.log", "extra"],
            &["dump"],
            &["dump", "q.sock"],
            &["dump", "q.sock", "d.ppm", "extra"],
            &["dump-and-check", "q.sock", "d.ppm"],
            &["dump-and-check", "q.sock", "d.ppm", "q.log", "extra"],
            &["type"],
            &["type", "q.sock"],
            &["type", "q.sock", "abc", "extra"],
        ] {
            refused(args);
        }
    }

    #[test]
    fn dump_takes_no_flags() {
        refused(&["dump", "--scrolled", "q.sock", "d.ppm"]);
        refused(&["dump", "q.sock", "d.ppm", "--typed", "abc"]);
        refused(&["dump", "--hold-ms", "5", "q.sock", "d.ppm"]);
    }

    // --- --typed --------------------------------------------------------------------

    #[test]
    fn typed_takes_the_next_argument_as_its_row() {
        assert_eq!(
            parse_strs(&["check", "--typed", "kbd> Mi!", "d.ppm", "q.log"]),
            Ok(check(false, Some("kbd> Mi!")))
        );
        assert_eq!(
            parse_strs(&["check", "d.ppm", "q.log", "--typed", "kbd> Mi!"]),
            Ok(check(false, Some("kbd> Mi!")))
        );
        assert_eq!(
            parse_strs(&[
                "dump-and-check",
                "q.sock",
                "--typed",
                "minix.rs init: kbd> Minix.rs kbd!",
                "d.ppm",
                "q.log"
            ]),
            Ok(dump_and_check(
                false,
                Some("minix.rs init: kbd> Minix.rs kbd!")
            ))
        );
        // Whatever it looks like: a flag's name is a row like any other.
        assert_eq!(
            parse_strs(&["check", "--typed", "--scrolled", "d.ppm", "q.log"]),
            Ok(check(false, Some("--scrolled")))
        );
        assert_eq!(
            parse_strs(&["check", "--typed", "--", "d.ppm", "q.log"]),
            Ok(check(false, Some("--")))
        );
        // Leading and trailing blanks are kept as given; the match trims
        // the trailing ones.
        assert_eq!(
            parse_strs(&["check", "--typed", "  a b  ", "d.ppm", "q.log"]),
            Ok(check(false, Some("  a b  ")))
        );
    }

    #[test]
    fn typed_combines_with_scrolled_in_either_order() {
        for args in [
            [
                "check",
                "--scrolled",
                "--typed",
                "kbd> Mi!",
                "d.ppm",
                "q.log",
            ],
            [
                "check",
                "--typed",
                "kbd> Mi!",
                "--scrolled",
                "d.ppm",
                "q.log",
            ],
            [
                "check",
                "d.ppm",
                "--typed",
                "kbd> Mi!",
                "q.log",
                "--scrolled",
            ],
        ] {
            assert_eq!(
                parse_strs(&args),
                Ok(check(true, Some("kbd> Mi!"))),
                "{args:?}"
            );
        }
        assert_eq!(
            parse_strs(&[
                "dump-and-check",
                "--scrolled",
                "--typed",
                "kbd> Mi!",
                "q.sock",
                "d.ppm",
                "q.log"
            ]),
            Ok(dump_and_check(true, Some("kbd> Mi!")))
        );
    }

    #[test]
    fn an_empty_typed_row_is_a_usage_error() {
        let reason = refused(&["check", "--typed", "", "d.ppm", "q.log"]);
        assert!(reason.contains("--typed"), "{reason}");
        refused(&["dump-and-check", "--typed", "", "q.sock", "d.ppm", "q.log"]);
        refused(&["check", "--scrolled", "--typed", "", "d.ppm", "q.log"]);
        // Nothing but blanks is as empty as a row gets.
        refused(&["check", "--typed", " ", "d.ppm", "q.log"]);
        refused(&["check", "--typed", "     ", "d.ppm", "q.log"]);
    }

    #[test]
    fn a_typed_row_no_screen_can_show_is_a_usage_error() {
        for row in ["caf\u{e9}", "a\tb", "line\n", "\u{7f}", "kbd> \u{1b}[A"] {
            let reason = refused(&["check", "--typed", row, "d.ppm", "q.log"]);
            assert!(reason.contains("--typed"), "{reason}");
        }
    }

    #[test]
    fn typed_without_a_row_or_given_twice_is_a_usage_error() {
        let reason = refused(&["check", "d.ppm", "q.log", "--typed"]);
        assert!(reason.contains("--typed"), "{reason}");
        // Its value is the next argument, so this is one operand short.
        refused(&["check", "--typed", "d.ppm", "q.log"]);
        let reason = refused(&["check", "--typed", "a", "--typed", "b", "d.ppm", "q.log"]);
        assert!(reason.contains("--typed"), "{reason}");
    }

    // --- --was-typed ------------------------------------------------------------------

    fn was(scrolled: bool, row: &str) -> Ask {
        Ask {
            scrolled,
            typed: None,
            was_typed: Some(row.to_string()),
        }
    }

    #[test]
    fn was_typed_takes_a_row_and_asks_nothing_of_the_screen() {
        for args in [
            ["check", "--was-typed", "kbd> Mi!", "d.ppm", "q.log"],
            ["check", "d.ppm", "--was-typed", "kbd> Mi!", "q.log"],
            ["check", "d.ppm", "q.log", "--was-typed", "kbd> Mi!"],
        ] {
            assert_eq!(
                parse_strs(&args),
                Ok(Command::Check {
                    dump: "d.ppm".into(),
                    log: "q.log".into(),
                    ask: was(false, "kbd> Mi!"),
                }),
                "{args:?}"
            );
        }
        assert_eq!(
            parse_strs(&[
                "dump-and-check",
                "--scrolled",
                "--was-typed",
                "Minix.rs kbd!",
                "q.sock",
                "d.ppm",
                "q.log"
            ]),
            Ok(Command::DumpAndCheck {
                sock: "q.sock".into(),
                out: "d.ppm".into(),
                log: "q.log".into(),
                ask: was(true, "Minix.rs kbd!"),
            })
        );
        // Either flag names the row the placement check exempts; only
        // `--typed` requires it.
        assert_eq!(was(true, "a b").typed_row(), Some("a b"));
        assert_eq!(was(true, "a b").typed, None);
        assert_eq!(ask(false, Some("a b")).typed_row(), Some("a b"));
        assert_eq!(ask(true, None).typed_row(), None);
    }

    #[test]
    fn was_typed_is_refused_as_typed_is_and_beside_it() {
        for row in ["", " ", "caf\u{e9}", "a\tb", "line\n"] {
            let reason = refused(&["check", "--was-typed", row, "d.ppm", "q.log"]);
            assert!(reason.contains("--was-typed"), "{reason}");
        }
        let reason = refused(&["check", "d.ppm", "q.log", "--was-typed"]);
        assert!(reason.contains("--was-typed"), "{reason}");
        let reason = refused(&[
            "check",
            "--was-typed",
            "a",
            "--was-typed",
            "b",
            "d.ppm",
            "q.log",
        ]);
        assert!(reason.contains("--was-typed"), "{reason}");
        // One row was typed; one flag says so.
        for args in [
            [
                "check",
                "--typed",
                "a",
                "--was-typed",
                "a",
                "d.ppm",
                "q.log",
            ],
            [
                "check",
                "--was-typed",
                "a",
                "--typed",
                "b",
                "d.ppm",
                "q.log",
            ],
        ] {
            let reason = refused(&args);
            assert!(
                reason.contains("--typed") && reason.contains("--was-typed"),
                "{reason}"
            );
        }
        refused(&["dump", "--was-typed", "a", "q.sock", "d.ppm"]);
        refused(&["type", "--was-typed", "a", "q.sock", "abc"]);
    }

    // --- type ---------------------------------------------------------------------

    #[test]
    fn type_reads_its_socket_and_text_with_the_default_pace() {
        assert_eq!(
            parse_strs(&["type", "q.sock", "Minix.rs kbd!\n"]),
            Ok(typing("Minix.rs kbd!\n", 100, 400))
        );
        // The text is taken as it is: a backslash is a backslash.
        assert_eq!(
            parse_strs(&["type", "q.sock", r"a\nb"]),
            Ok(typing(r"a\nb", 100, 400))
        );
        // A character with no key is not this module's to refuse.
        assert_eq!(
            parse_strs(&["type", "q.sock", "caf\u{e9}"]),
            Ok(typing("caf\u{e9}", 100, 400))
        );
    }

    #[test]
    fn type_takes_a_hold_and_a_gap_in_milliseconds() {
        assert_eq!(
            parse_strs(&[
                "type",
                "--hold-ms",
                "50",
                "--gap-ms",
                "250",
                "q.sock",
                "abc"
            ]),
            Ok(typing("abc", 50, 250))
        );
        assert_eq!(
            parse_strs(&["type", "q.sock", "--gap-ms", "0", "abc", "--hold-ms", "1"]),
            Ok(typing("abc", 1, 0))
        );
        assert_eq!(
            parse_strs(&["type", "--hold-ms", "60000", "q.sock", "abc"]),
            Ok(typing("abc", 60_000, 400))
        );
        assert_eq!(
            parse_strs(&["type", "--gap-ms", "60000", "q.sock", "abc"]),
            Ok(typing("abc", 100, 60_000))
        );
    }

    #[test]
    fn a_hold_or_gap_that_is_not_a_sensible_number_is_a_usage_error() {
        for value in [
            "",
            "abc",
            "-1",
            "+5",
            "1.5",
            "0x10",
            " 5",
            "5ms",
            "60001",
            "99999999999999999999999",
        ] {
            let reason = refused(&["type", "--hold-ms", value, "q.sock", "abc"]);
            assert!(reason.contains("--hold-ms"), "{value:?}: {reason}");
            let reason = refused(&["type", "--gap-ms", value, "q.sock", "abc"]);
            assert!(reason.contains("--gap-ms"), "{value:?}: {reason}");
        }
        // A hold of nothing is QEMU's word for "the default".
        refused(&["type", "--hold-ms", "0", "q.sock", "abc"]);
        // Without a value, or twice.
        refused(&["type", "q.sock", "abc", "--hold-ms"]);
        refused(&["type", "q.sock", "abc", "--gap-ms"]);
        refused(&["type", "--hold-ms", "5", "--hold-ms", "5", "q.sock", "abc"]);
        refused(&["type", "--gap-ms", "5", "--gap-ms", "5", "q.sock", "abc"]);
    }

    #[test]
    fn an_empty_text_is_a_usage_error() {
        let reason = refused(&["type", "q.sock", ""]);
        assert!(reason.contains("text"), "{reason}");
    }

    #[test]
    fn each_flag_is_accepted_only_where_it_means_something() {
        refused(&["type", "--scrolled", "q.sock", "abc"]);
        refused(&["type", "--typed", "abc", "q.sock", "abc"]);
        refused(&["check", "--hold-ms", "5", "d.ppm", "q.log"]);
        refused(&["check", "--gap-ms", "5", "d.ppm", "q.log"]);
        refused(&[
            "dump-and-check",
            "--hold-ms",
            "5",
            "q.sock",
            "d.ppm",
            "q.log",
        ]);
    }

    #[test]
    fn a_lone_double_dash_ends_the_flags() {
        assert_eq!(
            parse_strs(&["type", "q.sock", "--", "--scrolled"]),
            Ok(typing("--scrolled", 100, 400))
        );
        assert_eq!(
            parse_strs(&["type", "--gap-ms", "7", "--", "q.sock", "--hold-ms"]),
            Ok(typing("--hold-ms", 100, 7))
        );
        assert_eq!(
            parse_strs(&["check", "--scrolled", "--", "d.ppm", "q.log"]),
            Ok(check(true, None))
        );
        // After it, `--scrolled` is a file name, and one too many.
        refused(&["check", "--", "d.ppm", "q.log", "--scrolled"]);
        // Only the first one is the marker.
        assert_eq!(
            parse_strs(&["type", "q.sock", "--", "--"]),
            Ok(typing("--", 100, 400))
        );
    }

    #[cfg(unix)]
    #[test]
    fn text_that_is_not_utf8_is_a_usage_error_and_a_path_that_is_not_is_a_path() {
        use std::os::unix::ffi::OsStringExt;
        let raw = || OsString::from_vec(vec![b'a', 0xFF, b'b']);
        let args = |list: Vec<OsString>| parse(list);
        assert!(args(vec!["type".into(), "q.sock".into(), raw()]).is_err());
        assert!(
            args(vec![
                "check".into(),
                "--typed".into(),
                raw(),
                "d.ppm".into(),
                "q.log".into()
            ])
            .is_err()
        );
        assert!(args(vec![raw(), "d.ppm".into(), "q.log".into()]).is_err());
        assert_eq!(
            args(vec!["check".into(), raw(), "q.log".into()]),
            Ok(Command::Check {
                dump: PathBuf::from(raw()),
                log: "q.log".into(),
                ask: Ask::default()
            })
        );
    }
}

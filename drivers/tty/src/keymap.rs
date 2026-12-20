// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The keymap: an evdev key code and the modifier state become a byte (slice
//! 6.8, decision K9).
//!
//! A keyboard driver hands TTY [`KeyEvent`](minixrs_kernel_shared::input::KeyEvent)
//! records — a Linux evdev key code and whether the key went down, came up or
//! repeated. [`Keymap::feed`] is what one such record means: at most one byte
//! of input, and possibly a change to which modifiers are held. It is pure — no
//! IPC, no device, no allocation — so every rule below is pinned by a host test
//! rather than by a boot.
//!
//! ## The layout
//!
//! US QWERTY, the main block only. Each mapped key has a *plain* byte and a
//! *shifted* byte:
//!
//! | keys                  | plain                 | shifted                |
//! | --------------------- | --------------------- | ---------------------- |
//! | letters               | `a`–`z`               | `A`–`Z`                |
//! | digit row             | ``1234567890-=``      | `!@#$%^&*()_+`         |
//! | punctuation           | ``[]\;',./`` and `` ` `` | `{}\|:"<>?` and `~` |
//! | Space                 | `0x20`                | `0x20`                 |
//! | Enter                 | `\n` (`0x0A`)         | `\n`                   |
//! | Tab                   | `0x09`                | `0x09`                 |
//! | Esc                   | `0x1B`                | `0x1B`                 |
//! | Backspace             | `0x7F`                | `0x7F`                 |
//!
//! Everything else — Alt, Meta, the function and arrow keys, the keypad, and
//! any code `kernel-shared`'s table does not name — yields nothing, whatever is
//! held.
//!
//! ## Modifiers
//!
//! * **Shift.** The left and right keys are tracked separately and Shift is on
//!   while *either* is held, so releasing one while the other is still down
//!   leaves Shift on.
//! * **Caps Lock** is a toggle that flips on each *press* of the key — not on a
//!   repeat, not on a release. It inverts Shift **for letters only**: with Caps
//!   Lock on, `a` types `A` and Shift+`a` types `a`, but `1` still types `1`.
//! * **Ctrl.** Left and right are tracked separately, like Shift, and Ctrl is
//!   on while either is held.
//!
//! A press or a repeat of a modifier marks it held; a release marks it not
//! held. A repeat therefore repairs a missed press, and cannot do harm: a key
//! that repeats is, by definition, down.
//!
//! ## The Ctrl rule
//!
//! With Ctrl on, a key yields a byte only if it has a control code, and then it
//! yields that code and nothing else:
//!
//! 1. **A letter** yields `letter & 0x1F` — `0x01` (Ctrl+A) to `0x1A`
//!    (Ctrl+Z) — whatever Shift and Caps Lock say.
//! 2. **Space** yields `0x00`, with or without Shift.
//! 3. **Any other key** is first resolved with Shift exactly as it would be
//!    without Ctrl (Caps Lock plays no part: these are not letters). If the
//!    resulting character is one of `@ [ \ ] ^ _`, the key yields that
//!    character `& 0x1F`. That is six physical combinations and no more:
//!
//!    | combination      | character | byte   |
//!    | ---------------- | --------- | ------ |
//!    | Ctrl+Shift+`2`   | `@`       | `0x00` |
//!    | Ctrl+`[`         | `[`       | `0x1B` |
//!    | Ctrl+`\`         | `\`       | `0x1C` |
//!    | Ctrl+`]`         | `]`       | `0x1D` |
//!    | Ctrl+Shift+`6`   | `^`       | `0x1E` |
//!    | Ctrl+Shift+`-`   | `_`       | `0x1F` |
//!
//! 4. **Everything else yields nothing**: Ctrl+`2` and Ctrl+`6` without Shift,
//!    Ctrl+Shift+`[` (that is `{`, which has no control code), Ctrl with any
//!    other digit or punctuation key, and Ctrl with Enter, Tab, Esc or
//!    Backspace. Ctrl never falls back to the byte the key would have typed
//!    without it: a chord that means nothing must not type a character.
//!
//! ## What is not here
//!
//! No auto-repeat is generated — a repeat is honoured when the device sends
//! one, and nothing here invents one. No escape sequences: arrow keys wait for
//! the line discipline that would interpret them (Phase 7).

use minixrs_kernel_shared::input::{
    KEY_A, KEY_BACKSLASH, KEY_BACKSPACE, KEY_CAPSLOCK, KEY_ENTER, KEY_ESC, KEY_GRAVE, KEY_LEFTCTRL,
    KEY_LEFTSHIFT, KEY_PRESS, KEY_Q, KEY_RELEASE, KEY_REPEAT, KEY_RIGHTCTRL, KEY_RIGHTSHIFT,
    KEY_SLASH, KEY_SPACE,
};

/// The keyboard's modifier state, and the function from key events to bytes.
///
/// See the [module documentation](self) for the layout and the rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keymap {
    left_shift: bool,
    right_shift: bool,
    left_ctrl: bool,
    right_ctrl: bool,
    caps_lock: bool,
}

impl Keymap {
    /// A keymap with nothing held and Caps Lock off. `const`, so it can sit in
    /// a `static` or in `main`'s frame without a runtime constructor.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            left_shift: false,
            right_shift: false,
            left_ctrl: false,
            right_ctrl: false,
            caps_lock: false,
        }
    }

    /// Account for one key event; returns the byte it types, if any.
    ///
    /// `code` is an evdev key code and `value` is [`KEY_RELEASE`],
    /// [`KEY_PRESS`] or [`KEY_REPEAT`] — the two fields of a
    /// [`KeyEvent`](minixrs_kernel_shared::input::KeyEvent).
    ///
    /// * Any other `value` yields nothing and changes nothing.
    /// * A release yields nothing; it matters only for Shift and Ctrl.
    /// * A press or repeat of a mapped key yields exactly one byte, always in
    ///   `0x00..=0x7F`, unless Ctrl is on and the key has no control code.
    /// * Total: no `code` and no `value` panics.
    pub fn feed(&mut self, code: u16, value: u8) -> Option<u8> {
        if value != KEY_PRESS && value != KEY_REPEAT {
            // A release lifts a held modifier and does nothing else; any value
            // that is not one of the three named ones is not an event at all.
            if value == KEY_RELEASE {
                self.hold(code, false);
            }
            return None;
        }
        if self.hold(code, true) {
            return None;
        }
        if code == KEY_CAPSLOCK {
            // The toggle moves on the press alone: a held Caps Lock key that
            // repeats must not flicker.
            if value == KEY_PRESS {
                self.caps_lock = !self.caps_lock;
            }
            return None;
        }

        // `get`, not an index: `code` is whatever the device said.
        let &(plain, shifted) = TABLE.get(usize::from(code))?;
        if plain == UNMAPPED {
            return None;
        }
        let shift = self.left_shift || self.right_shift;
        let letter = plain.is_ascii_lowercase();

        if self.left_ctrl || self.right_ctrl {
            // Clauses 1 and 2 ignore Shift (and Caps Lock); clause 3 resolves
            // the key with Shift first, and asks whether what it would have
            // typed is one of the six characters that have a control code.
            let base = if letter || plain == b' ' || !shift {
                plain
            } else {
                shifted
            };
            return if letter || matches!(base, b' ' | b'@' | b'[' | b'\\' | b']' | b'^' | b'_') {
                Some(base & 0x1F)
            } else {
                None
            };
        }

        // Caps Lock inverts Shift for letters and is invisible to everything
        // else.
        let upper = if letter {
            shift != self.caps_lock
        } else {
            shift
        };
        Some(if upper { shifted } else { plain })
    }

    /// If `code` is a Shift or Ctrl key, record whether it is `held` and
    /// return `true`; otherwise change nothing and return `false`.
    fn hold(&mut self, code: u16, held: bool) -> bool {
        let slot = match code {
            KEY_LEFTSHIFT => &mut self.left_shift,
            KEY_RIGHTSHIFT => &mut self.right_shift,
            KEY_LEFTCTRL => &mut self.left_ctrl,
            KEY_RIGHTCTRL => &mut self.right_ctrl,
            _ => return false,
        };
        *slot = held;
        true
    }
}

/// [`TABLE`]'s mark for a code that types nothing. No key's plain byte is NUL
/// (`0x00` is only ever a control code), so it is free to mean "no key".
const UNMAPPED: u8 = 0;

/// `(plain, shifted)` for each evdev code from 0 up to `KEY_SPACE`, indexed by
/// the code; a code past the end is unmapped, as is a `(0, 0)` row.
///
/// The row order is evdev's, which is why the modifiers and the two unmapped
/// codes below Space (55, keypad `*`; 56, left Alt) appear as gaps. A key Shift
/// does not change carries the same byte twice. The `const` block below ties
/// the positions to `kernel-shared`'s constants.
const TABLE: [(u8, u8); 58] = [
    (0, 0),         // 0: KEY_RESERVED
    (0x1B, 0x1B),   // 1: Esc
    (b'1', b'!'),   // 2
    (b'2', b'@'),   // 3
    (b'3', b'#'),   // 4
    (b'4', b'$'),   // 5
    (b'5', b'%'),   // 6
    (b'6', b'^'),   // 7
    (b'7', b'&'),   // 8
    (b'8', b'*'),   // 9
    (b'9', b'('),   // 10
    (b'0', b')'),   // 11
    (b'-', b'_'),   // 12
    (b'=', b'+'),   // 13
    (0x7F, 0x7F),   // 14: Backspace
    (0x09, 0x09),   // 15: Tab
    (b'q', b'Q'),   // 16
    (b'w', b'W'),   // 17
    (b'e', b'E'),   // 18
    (b'r', b'R'),   // 19
    (b't', b'T'),   // 20
    (b'y', b'Y'),   // 21
    (b'u', b'U'),   // 22
    (b'i', b'I'),   // 23
    (b'o', b'O'),   // 24
    (b'p', b'P'),   // 25
    (b'[', b'{'),   // 26
    (b']', b'}'),   // 27
    (b'\n', b'\n'), // 28: Enter
    (0, 0),         // 29: left Ctrl
    (b'a', b'A'),   // 30
    (b's', b'S'),   // 31
    (b'd', b'D'),   // 32
    (b'f', b'F'),   // 33
    (b'g', b'G'),   // 34
    (b'h', b'H'),   // 35
    (b'j', b'J'),   // 36
    (b'k', b'K'),   // 37
    (b'l', b'L'),   // 38
    (b';', b':'),   // 39
    (b'\'', b'"'),  // 40
    (b'`', b'~'),   // 41
    (0, 0),         // 42: left Shift
    (b'\\', b'|'),  // 43
    (b'z', b'Z'),   // 44
    (b'x', b'X'),   // 45
    (b'c', b'C'),   // 46
    (b'v', b'V'),   // 47
    (b'b', b'B'),   // 48
    (b'n', b'N'),   // 49
    (b'm', b'M'),   // 50
    (b',', b'<'),   // 51
    (b'.', b'>'),   // 52
    (b'/', b'?'),   // 53
    (0, 0),         // 54: right Shift
    (0, 0),         // 55: keypad `*`, unmapped
    (0, 0),         // 56: left Alt, unmapped
    (b' ', b' '),   // 57: Space
];

// The table is positional, so pin a key from each row to its constant: a row
// inserted or lost anywhere above one of these fails the build, not a boot.
const _: () = {
    assert!(TABLE.len() == KEY_SPACE as usize + 1);
    assert!(TABLE[KEY_ESC as usize].0 == 0x1B);
    assert!(TABLE[KEY_BACKSPACE as usize].0 == 0x7F);
    assert!(TABLE[KEY_Q as usize].0 == b'q');
    assert!(TABLE[KEY_ENTER as usize].0 == b'\n');
    assert!(TABLE[KEY_A as usize].0 == b'a');
    assert!(TABLE[KEY_GRAVE as usize].1 == b'~');
    assert!(TABLE[KEY_BACKSLASH as usize].1 == b'|');
    assert!(TABLE[KEY_SLASH as usize].1 == b'?');
    assert!(TABLE[KEY_SPACE as usize].0 == b' ');
    assert!(TABLE[KEY_LEFTCTRL as usize].0 == UNMAPPED);
    assert!(TABLE[KEY_LEFTSHIFT as usize].0 == UNMAPPED);
    assert!(TABLE[KEY_RIGHTSHIFT as usize].0 == UNMAPPED);
};

impl Default for Keymap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minixrs_kernel_shared::input::*;

    /// Every letter key with the lowercase letter it types.
    const LETTERS: [(u16, u8); 26] = [
        (KEY_A, b'a'),
        (KEY_B, b'b'),
        (KEY_C, b'c'),
        (KEY_D, b'd'),
        (KEY_E, b'e'),
        (KEY_F, b'f'),
        (KEY_G, b'g'),
        (KEY_H, b'h'),
        (KEY_I, b'i'),
        (KEY_J, b'j'),
        (KEY_K, b'k'),
        (KEY_L, b'l'),
        (KEY_M, b'm'),
        (KEY_N, b'n'),
        (KEY_O, b'o'),
        (KEY_P, b'p'),
        (KEY_Q, b'q'),
        (KEY_R, b'r'),
        (KEY_S, b's'),
        (KEY_T, b't'),
        (KEY_U, b'u'),
        (KEY_V, b'v'),
        (KEY_W, b'w'),
        (KEY_X, b'x'),
        (KEY_Y, b'y'),
        (KEY_Z, b'z'),
    ];

    /// Every digit and punctuation key: (code, plain, shifted). Written out
    /// independently of the implementation's table.
    const SYMBOLS: [(u16, u8, u8); 21] = [
        (KEY_1, b'1', b'!'),
        (KEY_2, b'2', b'@'),
        (KEY_3, b'3', b'#'),
        (KEY_4, b'4', b'$'),
        (KEY_5, b'5', b'%'),
        (KEY_6, b'6', b'^'),
        (KEY_7, b'7', b'&'),
        (KEY_8, b'8', b'*'),
        (KEY_9, b'9', b'('),
        (KEY_0, b'0', b')'),
        (KEY_MINUS, b'-', b'_'),
        (KEY_EQUAL, b'=', b'+'),
        (KEY_LEFTBRACE, b'[', b'{'),
        (KEY_RIGHTBRACE, b']', b'}'),
        (KEY_BACKSLASH, b'\\', b'|'),
        (KEY_SEMICOLON, b';', b':'),
        (KEY_APOSTROPHE, b'\'', b'"'),
        (KEY_GRAVE, b'`', b'~'),
        (KEY_COMMA, b',', b'<'),
        (KEY_DOT, b'.', b'>'),
        (KEY_SLASH, b'/', b'?'),
    ];

    /// The keys Shift does not change.
    const SPECIALS: [(u16, u8); 5] = [
        (KEY_SPACE, 0x20),
        (KEY_ENTER, 0x0A),
        (KEY_TAB, 0x09),
        (KEY_ESC, 0x1B),
        (KEY_BACKSPACE, 0x7F),
    ];

    /// The four held modifiers.
    const HELD: [u16; 4] = [KEY_LEFTSHIFT, KEY_RIGHTSHIFT, KEY_LEFTCTRL, KEY_RIGHTCTRL];

    fn press(k: &mut Keymap, code: u16) -> Option<u8> {
        k.feed(code, KEY_PRESS)
    }

    fn release(k: &mut Keymap, code: u16) -> Option<u8> {
        k.feed(code, KEY_RELEASE)
    }

    /// Press and release: what typing the key yields.
    fn tap(k: &mut Keymap, code: u16) -> Option<u8> {
        let got = press(k, code);
        assert_eq!(release(k, code), None);
        got
    }

    /// A keymap in modifier state `bits`, reached through `feed` alone: bit 0
    /// left Shift, 1 right Shift, 2 left Ctrl, 3 right Ctrl, 4 Caps Lock.
    fn in_state(bits: u8) -> Keymap {
        let mut k = Keymap::new();
        for (i, code) in HELD.into_iter().enumerate() {
            if bits & (1 << i) != 0 {
                assert_eq!(press(&mut k, code), None);
            }
        }
        if bits & 0x10 != 0 {
            assert_eq!(tap(&mut k, KEY_CAPSLOCK), None);
        }
        k
    }

    const LSHIFT: u8 = 0x01;
    const RSHIFT: u8 = 0x02;
    const LCTRL: u8 = 0x04;
    const RCTRL: u8 = 0x08;
    const CAPS: u8 = 0x10;

    /// Whether `code` is one this keymap gives any meaning to.
    fn is_mapped(code: u16) -> bool {
        LETTERS.iter().any(|&(c, _)| c == code)
            || SYMBOLS.iter().any(|&(c, _, _)| c == code)
            || SPECIALS.iter().any(|&(c, _)| c == code)
            || HELD.contains(&code)
            || code == KEY_CAPSLOCK
    }

    /// The codes a sweep "over all of `u16`" visits. Natively, all 65 536.
    ///
    /// Under Miri, the first 256 — every code `kernel-shared` names and the
    /// whole of the keymap's table lie below 128 — and five from the rest of
    /// the range, its two ends among them. Measured (slice 6.8, Task 8):
    /// interpreted, the 256-code sweeps in this module cost up to ten minutes
    /// each, and the first of the two 65 536-code ones was stopped unfinished
    /// after 45 — together they are some 17 million calls, more than CI's
    /// Miri job has hours for, and since `cargo miri test` runs its packages
    /// in order they would take the packages after this one down with them.
    /// The library half is `#![forbid(unsafe_code)]`, so the full range has
    /// nothing to show Miri that 261 codes do not; `cargo test` and the
    /// coverage job still sweep it all.
    ///
    /// The Miri list is built, not filtered out of the whole range: a sweep
    /// asks for its codes once per modifier state and value, and 65 536
    /// interpreted closure calls each time is the cost this exists to avoid.
    fn sweep_codes() -> Vec<u16> {
        if cfg!(miri) {
            (0..256)
                .chain([256, 0x7FFF, 0x8000, 0xFFFE, 0xFFFF])
                .collect()
        } else {
            (0..=u16::MAX).collect()
        }
    }

    #[test]
    fn the_sweep_is_the_whole_range_natively_and_a_named_part_under_miri() {
        let codes = sweep_codes();
        assert_eq!(codes.len(), if cfg!(miri) { 261 } else { 65536 });
        // Whichever it is, it holds every code the keymap gives a meaning to,
        // and both ends of the range.
        for (code, _) in LETTERS {
            assert!(codes.contains(&code), "{code}");
        }
        for (code, _, _) in SYMBOLS {
            assert!(codes.contains(&code), "{code}");
        }
        for code in [KEY_CAPSLOCK, 0, 255, 256, u16::MAX] {
            assert!(codes.contains(&code), "{code}");
        }
    }

    #[test]
    fn the_test_tables_cover_the_whole_shared_table() {
        // 26 letters, 21 symbols, 5 specials, 4 held modifiers, Caps Lock: the
        // 57 codes `kernel-shared` names.
        let mapped = sweep_codes().into_iter().filter(|&c| is_mapped(c)).count();
        assert_eq!(mapped, 57);
    }

    #[test]
    fn every_letter_plain_shifted_caps_and_caps_shift() {
        for (code, lower) in LETTERS {
            let upper = lower.to_ascii_uppercase();
            assert_eq!(tap(&mut in_state(0), code), Some(lower), "plain {code}");
            for shift in [LSHIFT, RSHIFT, LSHIFT | RSHIFT] {
                assert_eq!(tap(&mut in_state(shift), code), Some(upper), "shift {code}");
                assert_eq!(
                    tap(&mut in_state(CAPS | shift), code),
                    Some(lower),
                    "caps+shift {code}"
                );
            }
            assert_eq!(tap(&mut in_state(CAPS), code), Some(upper), "caps {code}");
        }
    }

    #[test]
    fn every_digit_and_punctuation_key_plain_and_shifted() {
        for (code, plain, shifted) in SYMBOLS {
            assert_eq!(tap(&mut in_state(0), code), Some(plain), "plain {code}");
            for shift in [LSHIFT, RSHIFT, LSHIFT | RSHIFT] {
                assert_eq!(
                    tap(&mut in_state(shift), code),
                    Some(shifted),
                    "shift {code}"
                );
            }
        }
    }

    /// Review Focus 11: Caps Lock xor Shift, **for letters only**.
    #[test]
    fn caps_lock_does_not_shift_digits_or_punctuation() {
        for (code, plain, shifted) in SYMBOLS {
            assert_eq!(tap(&mut in_state(CAPS), code), Some(plain), "caps {code}");
            assert_eq!(
                tap(&mut in_state(CAPS | LSHIFT), code),
                Some(shifted),
                "caps+shift {code}"
            );
        }
    }

    #[test]
    fn the_specials_are_the_same_plain_shifted_and_under_caps() {
        for (code, byte) in SPECIALS {
            for bits in [0, LSHIFT, RSHIFT, CAPS, CAPS | LSHIFT] {
                assert_eq!(
                    tap(&mut in_state(bits), code),
                    Some(byte),
                    "{code} in {bits:#x}"
                );
            }
        }
    }

    #[test]
    fn enter_is_newline_and_backspace_is_del() {
        let mut k = Keymap::new();
        assert_eq!(tap(&mut k, KEY_ENTER), Some(b'\n'));
        assert_eq!(tap(&mut k, KEY_TAB), Some(b'\t'));
        assert_eq!(tap(&mut k, KEY_ESC), Some(0x1B));
        assert_eq!(tap(&mut k, KEY_BACKSPACE), Some(0x7F));
        assert_eq!(tap(&mut k, KEY_SPACE), Some(b' '));
    }

    /// Review Focus 11: either Shift's release does not clear the other's hold.
    #[test]
    fn releasing_one_shift_leaves_the_other_held() {
        for (first, second) in [
            (KEY_LEFTSHIFT, KEY_RIGHTSHIFT),
            (KEY_RIGHTSHIFT, KEY_LEFTSHIFT),
        ] {
            let mut k = Keymap::new();
            press(&mut k, first);
            press(&mut k, second);
            assert_eq!(tap(&mut k, KEY_A), Some(b'A'));
            // Released in the order pressed: the second still holds.
            release(&mut k, first);
            assert_eq!(tap(&mut k, KEY_A), Some(b'A'), "after releasing {first}");
            release(&mut k, second);
            assert_eq!(tap(&mut k, KEY_A), Some(b'a'));

            // And in the reverse order: the first still holds.
            press(&mut k, first);
            press(&mut k, second);
            release(&mut k, second);
            assert_eq!(tap(&mut k, KEY_1), Some(b'!'), "after releasing {second}");
            release(&mut k, first);
            assert_eq!(tap(&mut k, KEY_1), Some(b'1'));
        }
    }

    #[test]
    fn releasing_one_ctrl_leaves_the_other_held() {
        for (first, second) in [(KEY_LEFTCTRL, KEY_RIGHTCTRL), (KEY_RIGHTCTRL, KEY_LEFTCTRL)] {
            let mut k = Keymap::new();
            press(&mut k, first);
            press(&mut k, second);
            release(&mut k, first);
            assert_eq!(tap(&mut k, KEY_C), Some(0x03), "after releasing {first}");
            release(&mut k, second);
            assert_eq!(tap(&mut k, KEY_C), Some(b'c'));
        }
    }

    #[test]
    fn a_release_of_a_modifier_never_held_changes_nothing() {
        let mut k = Keymap::new();
        for code in HELD {
            assert_eq!(release(&mut k, code), None);
        }
        assert_eq!(k, Keymap::new());
        // One Shift held, the other released without ever being pressed.
        press(&mut k, KEY_LEFTSHIFT);
        release(&mut k, KEY_RIGHTSHIFT);
        assert_eq!(tap(&mut k, KEY_A), Some(b'A'));
    }

    #[test]
    fn caps_lock_toggles_on_press_only() {
        let mut k = Keymap::new();
        assert_eq!(press(&mut k, KEY_CAPSLOCK), None);
        assert_eq!(tap(&mut k, KEY_A), Some(b'A'), "on after the press");
        // Held down and repeating: still on, not flickering.
        for _ in 0..3 {
            assert_eq!(k.feed(KEY_CAPSLOCK, KEY_REPEAT), None);
            assert_eq!(tap(&mut k, KEY_A), Some(b'A'), "a repeat does not toggle");
        }
        assert_eq!(release(&mut k, KEY_CAPSLOCK), None);
        assert_eq!(tap(&mut k, KEY_A), Some(b'A'), "a release does not toggle");
        // The second press turns it off; the third, on again.
        assert_eq!(tap(&mut k, KEY_CAPSLOCK), None);
        assert_eq!(tap(&mut k, KEY_A), Some(b'a'));
        assert_eq!(tap(&mut k, KEY_CAPSLOCK), None);
        assert_eq!(tap(&mut k, KEY_A), Some(b'A'));
    }

    /// The Ctrl rule, clause 1 — and Review Focus 11's "Ctrl masks".
    #[test]
    fn ctrl_with_a_letter_is_the_control_code_whatever_shift_and_caps_say() {
        for ctrl in [LCTRL, RCTRL, LCTRL | RCTRL] {
            for extra in [0, LSHIFT, RSHIFT, CAPS, CAPS | LSHIFT, CAPS | RSHIFT] {
                for (code, lower) in LETTERS {
                    // Spelled as arithmetic, not as `& 0x1F`, so the test is
                    // not the implementation: Ctrl+A is 1, Ctrl+Z is 26.
                    let want = lower - b'a' + 1;
                    assert_eq!(
                        tap(&mut in_state(ctrl | extra), code),
                        Some(want),
                        "{code} in {:#x}",
                        ctrl | extra
                    );
                }
            }
        }
    }

    /// The Ctrl rule, clauses 2 and 3: each combination that has a code.
    #[test]
    fn each_ctrl_combination_with_a_control_code() {
        let combos: [(&str, u8, u16, u8); 8] = [
            ("ctrl+shift+2", LSHIFT, KEY_2, 0x00),
            ("ctrl+[", 0, KEY_LEFTBRACE, 0x1B),
            ("ctrl+\\", 0, KEY_BACKSLASH, 0x1C),
            ("ctrl+]", 0, KEY_RIGHTBRACE, 0x1D),
            ("ctrl+shift+6", LSHIFT, KEY_6, 0x1E),
            ("ctrl+shift+-", RSHIFT, KEY_MINUS, 0x1F),
            ("ctrl+space", 0, KEY_SPACE, 0x00),
            ("ctrl+shift+space", LSHIFT, KEY_SPACE, 0x00),
        ];
        for ctrl in [LCTRL, RCTRL] {
            for (name, shift, code, want) in combos {
                // Caps Lock plays no part: none of these is a letter.
                for caps in [0, CAPS] {
                    assert_eq!(
                        tap(&mut in_state(ctrl | shift | caps), code),
                        Some(want),
                        "{name}"
                    );
                }
            }
        }
    }

    /// The Ctrl rule, clause 4, exhaustively: over every non-letter mapped key
    /// and both Shift states, Ctrl yields a byte for exactly the eight
    /// (key, Shift) pairs above and nothing for the rest.
    #[test]
    fn ctrl_with_a_key_that_has_no_control_code_yields_nothing() {
        let with_code: [(u16, bool, u8); 8] = [
            (KEY_2, true, 0x00),
            (KEY_LEFTBRACE, false, 0x1B),
            (KEY_BACKSLASH, false, 0x1C),
            (KEY_RIGHTBRACE, false, 0x1D),
            (KEY_6, true, 0x1E),
            (KEY_MINUS, true, 0x1F),
            (KEY_SPACE, false, 0x00),
            (KEY_SPACE, true, 0x00),
        ];
        let keys = SYMBOLS
            .iter()
            .map(|&(c, _, _)| c)
            .chain(SPECIALS.iter().map(|&(c, _)| c));
        let mut silent = 0;
        for code in keys {
            for shifted in [false, true] {
                let want = with_code
                    .iter()
                    .find(|&&(c, s, _)| c == code && s == shifted)
                    .map(|&(_, _, b)| b);
                if want.is_none() {
                    silent += 1;
                }
                let shift = if shifted { LSHIFT } else { 0 };
                for ctrl in [LCTRL, RCTRL, LCTRL | RCTRL] {
                    assert_eq!(
                        tap(&mut in_state(ctrl | shift), code),
                        want,
                        "code {code} shifted={shifted}"
                    );
                }
            }
        }
        // 26 keys × 2 Shift states, less the eight that have a code.
        assert_eq!(silent, 44);
    }

    #[test]
    fn the_named_silent_ctrl_chords() {
        let silent: [(&str, u8, u16); 9] = [
            ("ctrl+2", 0, KEY_2),
            ("ctrl+6", 0, KEY_6),
            ("ctrl+-", 0, KEY_MINUS),
            ("ctrl+shift+[", LSHIFT, KEY_LEFTBRACE),
            ("ctrl+1", 0, KEY_1),
            ("ctrl+enter", 0, KEY_ENTER),
            ("ctrl+tab", 0, KEY_TAB),
            ("ctrl+esc", 0, KEY_ESC),
            ("ctrl+backspace", 0, KEY_BACKSPACE),
        ];
        for (name, shift, code) in silent {
            assert_eq!(tap(&mut in_state(LCTRL | shift), code), None, "{name}");
        }
    }

    #[test]
    fn a_release_yields_nothing_in_any_state() {
        for bits in 0..32u8 {
            for code in 0..=255u16 {
                let mut k = in_state(bits);
                assert_eq!(release(&mut k, code), None, "{code} in {bits:#x}");
            }
        }
    }

    #[test]
    fn a_release_of_a_character_key_changes_no_state() {
        for bits in 0..32u8 {
            let want = in_state(bits);
            for code in (0..=255u16).filter(|c| !HELD.contains(c)) {
                let mut k = in_state(bits);
                release(&mut k, code);
                assert_eq!(k, want, "{code} in {bits:#x}");
            }
        }
    }

    #[test]
    fn a_repeat_types_what_a_press_types() {
        for bits in 0..32u8 {
            for code in 0..=255u16 {
                if HELD.contains(&code) || code == KEY_CAPSLOCK {
                    continue;
                }
                let pressed = in_state(bits).feed(code, KEY_PRESS);
                let repeated = in_state(bits).feed(code, KEY_REPEAT);
                assert_eq!(repeated, pressed, "{code} in {bits:#x}");
            }
        }
        // And it is a real byte, not `None == None` all the way down.
        let mut k = Keymap::new();
        assert_eq!(press(&mut k, KEY_X), Some(b'x'));
        assert_eq!(k.feed(KEY_X, KEY_REPEAT), Some(b'x'));
        assert_eq!(k.feed(KEY_X, KEY_REPEAT), Some(b'x'));
    }

    #[test]
    fn a_repeat_of_a_held_modifier_keeps_it_held() {
        let mut k = Keymap::new();
        press(&mut k, KEY_LEFTSHIFT);
        assert_eq!(k.feed(KEY_LEFTSHIFT, KEY_REPEAT), None);
        assert_eq!(tap(&mut k, KEY_A), Some(b'A'));
        release(&mut k, KEY_LEFTSHIFT);
        assert_eq!(tap(&mut k, KEY_A), Some(b'a'));
    }

    #[test]
    fn a_value_that_is_not_release_press_or_repeat_does_nothing() {
        for bits in 0..32u8 {
            let want = in_state(bits);
            for value in [3u8, 4, 0x7F, 0x80, 0xFF] {
                for code in 0..=255u16 {
                    let mut k = in_state(bits);
                    assert_eq!(k.feed(code, value), None, "{code}/{value}");
                    assert_eq!(k, want, "{code}/{value} in {bits:#x}");
                }
            }
        }
    }

    /// Review Focus 11: an unmapped code yields nothing in every modifier
    /// state — all 2^5 of them, over every code of [`sweep_codes`] (all of
    /// `u16` natively), for every named value.
    #[test]
    fn an_unmapped_code_yields_nothing_in_every_modifier_state() {
        let unmapped: Vec<u16> = sweep_codes()
            .into_iter()
            .filter(|&c| !is_mapped(c))
            .collect();
        // All 57 mapped codes are in the sweep, whichever sweep it is.
        assert_eq!(unmapped.len(), sweep_codes().len() - 57);
        // Alt, Meta, F1, the arrows, the keypad: the ones a person would press.
        for named in [0u16, 55, 56, 59, 71, 96, 100, 103, 105, 106, 108, 125, 126] {
            assert!(unmapped.contains(&named), "{named}");
        }
        for bits in 0..32u8 {
            let want = in_state(bits);
            let mut k = in_state(bits);
            for &code in &unmapped {
                for value in [KEY_PRESS, KEY_REPEAT, KEY_RELEASE] {
                    assert_eq!(k.feed(code, value), None, "{code}/{value} in {bits:#x}");
                }
            }
            // Nor did any of them move a modifier.
            assert_eq!(k, want, "state {bits:#x}");
        }
    }

    /// Total, and 7-bit: whatever the code, value and state.
    #[test]
    fn every_code_yields_nothing_or_a_seven_bit_byte() {
        let mut bytes = 0u32;
        for bits in 0..32u8 {
            for value in [KEY_PRESS, KEY_REPEAT, KEY_RELEASE, 3, 0xFF] {
                let mut k = in_state(bits);
                for code in sweep_codes() {
                    if let Some(b) = k.feed(code, value) {
                        assert_eq!(b & 0x80, 0, "{code}/{value} gave {b:#x}");
                        bytes += 1;
                    }
                }
            }
        }
        // The sweep is only a proof if it produced bytes at all.
        assert_ne!(bytes, 0);
    }

    /// What the battery's keyboard probe types, as a keyboard would send it: Shift held around
    /// the capital and the `!`, every key pressed and released.
    #[test]
    fn typing_the_probe_yields_its_fourteen_bytes() {
        let mut events: Vec<(u16, u8)> = Vec::new();
        let mut key = |code: u16, shifted: bool| {
            if shifted {
                events.push((KEY_LEFTSHIFT, KEY_PRESS));
            }
            events.push((code, KEY_PRESS));
            events.push((code, KEY_RELEASE));
            if shifted {
                events.push((KEY_LEFTSHIFT, KEY_RELEASE));
            }
        };
        key(KEY_M, true);
        key(KEY_I, false);
        key(KEY_N, false);
        key(KEY_I, false);
        key(KEY_X, false);
        key(KEY_DOT, false);
        key(KEY_R, false);
        key(KEY_S, false);
        key(KEY_SPACE, false);
        key(KEY_K, false);
        key(KEY_B, false);
        key(KEY_D, false);
        key(KEY_1, true);
        key(KEY_ENTER, false);

        let mut k = Keymap::new();
        let typed: Vec<u8> = events
            .iter()
            .filter_map(|&(code, value)| k.feed(code, value))
            .collect();
        assert_eq!(typed, b"Minix.rs kbd!\n");
        assert_eq!(typed.len(), 14);
        // Everything was released again.
        assert_eq!(k, Keymap::new());
    }

    #[test]
    fn new_is_const_and_is_the_default() {
        const K: Keymap = Keymap::new();
        assert_eq!(K, Keymap::default());
    }
}

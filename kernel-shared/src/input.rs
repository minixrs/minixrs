// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The key record a keyboard driver hands the terminal driver.
//!
//! `virtio-input` (`vinput`, boot slot 13) turns each key event its device
//! reports into one 4-byte [`KeyEvent`] and serves the records to TTY over
//! `CDEV_READ` on minor [`crate::callnr::CDEV_MINOR_KBD`] (slice 6.8, K6). TTY
//! decodes them and runs its keymap; no byte of text crosses this boundary.
//!
//! **Linux evdev key codes are the vocabulary** (the `KEY_*` constants below).
//! They are what a virtio keyboard speaks, and what any later keyboard source
//! can be translated to — so a second keyboard source is a second driver, not a
//! second keymap (phase decision H8). The values are evdev's, which makes them
//! facts about the device protocol rather than choices made here.
//!
//! **Rust-only.** The record crosses IPC between two Rust drivers in this
//! repository and nothing here is emitted into the generated C headers, so
//! under D8 the whole module is additive and changing the record is one PR with
//! no ABI bump (K16).

/// Size of one encoded [`KeyEvent`], in bytes. A keyboard driver's `CDEV_READ`
/// moves whole records only, so every count it answers is a multiple of this.
pub const KEY_EVENT_SIZE: usize = 4;

/// [`KeyEvent::value`]: the key was released.
pub const KEY_RELEASE: u8 = 0;
/// [`KeyEvent::value`]: the key was pressed.
pub const KEY_PRESS: u8 = 1;
/// [`KeyEvent::value`]: the device repeated a key that is still held.
pub const KEY_REPEAT: u8 = 2;

/// evdev event type: the end of one report. Carries no key.
pub const EV_SYN: u16 = 0;
/// evdev event type: a key or button changed state — the only type that
/// becomes a [`KeyEvent`].
pub const EV_KEY: u16 = 1;
/// evdev event type: relative motion (a mouse). Discarded by a keyboard driver.
pub const EV_REL: u16 = 2;
/// evdev event type: absolute motion (a tablet). Discarded by a keyboard
/// driver.
pub const EV_ABS: u16 = 3;

/// One key changing state: what a keyboard driver serves and TTY's keymap
/// consumes.
///
/// On the wire it is [`KEY_EVENT_SIZE`] bytes — see [`KeyEvent::encode`]. The
/// struct itself is never read as a memory image, so its in-memory layout is
/// not part of the format.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// A Linux evdev key code — one of the `KEY_*` constants in this module,
    /// or a code this module does not name (the driver forwards every
    /// `EV_KEY` code; the keymap decides what means something).
    pub code: u16,
    /// [`KEY_RELEASE`], [`KEY_PRESS`] or [`KEY_REPEAT`]. Any other value is
    /// carried unchanged; what to make of it is the consumer's decision.
    pub value: u8,
}

impl KeyEvent {
    /// The wire form: `code` little-endian in bytes 0 and 1, `value` in byte
    /// 2, and one pad byte, always zero, in byte 3.
    #[must_use]
    pub const fn encode(&self) -> [u8; KEY_EVENT_SIZE] {
        let code = self.code.to_le_bytes();
        [code[0], code[1], self.value, 0]
    }

    /// The inverse of [`KeyEvent::encode`].
    ///
    /// **The fourth byte is ignored**: it is padding, and a record whose pad
    /// byte is not zero decodes exactly as one whose pad byte is. Every other
    /// bit pattern is a valid record, so decoding cannot fail.
    #[must_use]
    pub const fn decode(bytes: &[u8; KEY_EVENT_SIZE]) -> KeyEvent {
        KeyEvent {
            code: u16::from_le_bytes([bytes[0], bytes[1]]),
            value: bytes[2],
        }
    }
}

// Linux evdev key codes for a US keyboard's main block, in table order. A
// virtio keyboard reports these in `EV_KEY` events; the names follow evdev's so
// the table can be checked against any reference for it.

// The top row: Escape, the digits, and the keys right of them.
pub const KEY_ESC: u16 = 1;
pub const KEY_1: u16 = 2;
pub const KEY_2: u16 = 3;
pub const KEY_3: u16 = 4;
pub const KEY_4: u16 = 5;
pub const KEY_5: u16 = 6;
pub const KEY_6: u16 = 7;
pub const KEY_7: u16 = 8;
pub const KEY_8: u16 = 9;
pub const KEY_9: u16 = 10;
pub const KEY_0: u16 = 11;
pub const KEY_MINUS: u16 = 12;
pub const KEY_EQUAL: u16 = 13;
pub const KEY_BACKSPACE: u16 = 14;

// The QWERTY row.
pub const KEY_TAB: u16 = 15;
pub const KEY_Q: u16 = 16;
pub const KEY_W: u16 = 17;
pub const KEY_E: u16 = 18;
pub const KEY_R: u16 = 19;
pub const KEY_T: u16 = 20;
pub const KEY_Y: u16 = 21;
pub const KEY_U: u16 = 22;
pub const KEY_I: u16 = 23;
pub const KEY_O: u16 = 24;
pub const KEY_P: u16 = 25;
pub const KEY_LEFTBRACE: u16 = 26;
pub const KEY_RIGHTBRACE: u16 = 27;
pub const KEY_ENTER: u16 = 28;

// The home row.
pub const KEY_LEFTCTRL: u16 = 29;
pub const KEY_A: u16 = 30;
pub const KEY_S: u16 = 31;
pub const KEY_D: u16 = 32;
pub const KEY_F: u16 = 33;
pub const KEY_G: u16 = 34;
pub const KEY_H: u16 = 35;
pub const KEY_J: u16 = 36;
pub const KEY_K: u16 = 37;
pub const KEY_L: u16 = 38;
pub const KEY_SEMICOLON: u16 = 39;
pub const KEY_APOSTROPHE: u16 = 40;
pub const KEY_GRAVE: u16 = 41;

// The bottom row.
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_BACKSLASH: u16 = 43;
pub const KEY_Z: u16 = 44;
pub const KEY_X: u16 = 45;
pub const KEY_C: u16 = 46;
pub const KEY_V: u16 = 47;
pub const KEY_B: u16 = 48;
pub const KEY_N: u16 = 49;
pub const KEY_M: u16 = 50;
pub const KEY_COMMA: u16 = 51;
pub const KEY_DOT: u16 = 52;
pub const KEY_SLASH: u16 = 53;
pub const KEY_RIGHTSHIFT: u16 = 54;

// Space and Caps Lock (55 and 56, keypad `*` and left Alt, are not mapped).
pub const KEY_SPACE: u16 = 57;
pub const KEY_CAPSLOCK: u16 = 58;

// The right-hand Ctrl, far from its twin in the table.
pub const KEY_RIGHTCTRL: u16 = 97;
#[cfg(test)]
mod tests {
    use super::*;

    /// Every `value` a record carries by name.
    const VALUES: [u8; 3] = [KEY_RELEASE, KEY_PRESS, KEY_REPEAT];

    #[test]
    fn a_record_round_trips_over_the_edge_values() {
        let codes = [
            0u16,
            1,
            0x00FF,
            0x0100,
            0x7FFF,
            0x8000,
            0xFFFE,
            0xFFFF,
            KEY_A,
            KEY_RIGHTCTRL,
        ];
        for code in codes {
            for value in VALUES.into_iter().chain([3, 0x7F, 0x80, 0xFF]) {
                let event = KeyEvent { code, value };
                assert_eq!(KeyEvent::decode(&event.encode()), event);
            }
        }
    }

    #[test]
    fn the_value_constants_are_evdevs() {
        assert_eq!(KEY_RELEASE, 0);
        assert_eq!(KEY_PRESS, 1);
        assert_eq!(KEY_REPEAT, 2);
    }

    #[test]
    fn the_encoded_layout_is_code_le_then_value_then_zero() {
        // Asymmetric bytes, so a big-endian code or a swapped field cannot pass.
        let event = KeyEvent {
            code: 0x1234,
            value: 0xAB,
        };
        assert_eq!(event.encode(), [0x34, 0x12, 0xAB, 0x00]);
        assert_eq!(
            KeyEvent::decode(&[0x34, 0x12, 0xAB, 0x00]),
            KeyEvent {
                code: 0x1234,
                value: 0xAB
            }
        );
    }

    #[test]
    fn the_pad_byte_is_zero_on_encode() {
        for code in [0u16, KEY_A, 0xFFFF] {
            for value in [KEY_RELEASE, KEY_PRESS, KEY_REPEAT, 0xFF] {
                assert_eq!(KeyEvent { code, value }.encode()[3], 0);
            }
        }
    }

    #[test]
    fn the_pad_byte_is_ignored_on_decode() {
        let want = KeyEvent {
            code: KEY_ENTER,
            value: KEY_PRESS,
        };
        for pad in [0x00u8, 0x01, 0x7F, 0xFF] {
            assert_eq!(KeyEvent::decode(&[28, 0, 1, pad]), want);
        }
    }

    #[test]
    fn key_event_size_is_the_encoded_length() {
        let encoded = KeyEvent {
            code: KEY_A,
            value: KEY_PRESS,
        }
        .encode();
        assert_eq!(encoded.len(), KEY_EVENT_SIZE);
        assert_eq!(KEY_EVENT_SIZE, 4);
    }

    #[test]
    fn the_event_types_are_evdevs() {
        assert_eq!(EV_SYN, 0);
        assert_eq!(EV_KEY, 1);
        assert_eq!(EV_REL, 2);
        assert_eq!(EV_ABS, 3);
    }

    #[test]
    fn spot_checked_key_codes_match_the_evdev_table() {
        // Literals on the right, deliberately: these are the numbers a virtio
        // keyboard puts on the wire, checked against the table rather than
        // against each other.
        let table: [(&str, u16, u16); 16] = [
            ("ESC", KEY_ESC, 1),
            ("1", KEY_1, 2),
            ("0", KEY_0, 11),
            ("BACKSPACE", KEY_BACKSPACE, 14),
            ("TAB", KEY_TAB, 15),
            ("Q", KEY_Q, 16),
            ("P", KEY_P, 25),
            ("ENTER", KEY_ENTER, 28),
            ("LEFTCTRL", KEY_LEFTCTRL, 29),
            ("A", KEY_A, 30),
            ("LEFTSHIFT", KEY_LEFTSHIFT, 42),
            ("Z", KEY_Z, 44),
            ("M", KEY_M, 50),
            ("SPACE", KEY_SPACE, 57),
            ("CAPSLOCK", KEY_CAPSLOCK, 58),
            ("RIGHTCTRL", KEY_RIGHTCTRL, 97),
        ];
        for (name, got, want) in table {
            assert_eq!(got, want, "KEY_{name}");
        }
    }

    #[test]
    fn the_rows_are_contiguous_and_every_code_is_distinct() {
        // The whole main block, in evdev order: each run of adjacent keys is
        // consecutive, which pins every constant the spot check does not name.
        let runs: [(u16, &[u16]); 3] = [
            (
                1,
                &[
                    KEY_ESC,
                    KEY_1,
                    KEY_2,
                    KEY_3,
                    KEY_4,
                    KEY_5,
                    KEY_6,
                    KEY_7,
                    KEY_8,
                    KEY_9,
                    KEY_0,
                    KEY_MINUS,
                    KEY_EQUAL,
                    KEY_BACKSPACE,
                    KEY_TAB,
                    KEY_Q,
                    KEY_W,
                    KEY_E,
                    KEY_R,
                    KEY_T,
                    KEY_Y,
                    KEY_U,
                    KEY_I,
                    KEY_O,
                    KEY_P,
                    KEY_LEFTBRACE,
                    KEY_RIGHTBRACE,
                    KEY_ENTER,
                    KEY_LEFTCTRL,
                    KEY_A,
                    KEY_S,
                    KEY_D,
                    KEY_F,
                    KEY_G,
                    KEY_H,
                    KEY_J,
                    KEY_K,
                    KEY_L,
                    KEY_SEMICOLON,
                    KEY_APOSTROPHE,
                    KEY_GRAVE,
                    KEY_LEFTSHIFT,
                    KEY_BACKSLASH,
                    KEY_Z,
                    KEY_X,
                    KEY_C,
                    KEY_V,
                    KEY_B,
                    KEY_N,
                    KEY_M,
                    KEY_COMMA,
                    KEY_DOT,
                    KEY_SLASH,
                    KEY_RIGHTSHIFT,
                ],
            ),
            (57, &[KEY_SPACE, KEY_CAPSLOCK]),
            (97, &[KEY_RIGHTCTRL]),
        ];
        let mut seen = [false; 128];
        let mut count = 0;
        for (first, run) in runs {
            for (code, want) in run.iter().zip(first..) {
                assert_eq!(*code, want);
                assert!(!seen[usize::from(*code)], "code {code} appears twice");
                seen[usize::from(*code)] = true;
                count += 1;
            }
        }
        assert_eq!(count, 57);
    }
}

//! The driver's allow list as the simulated unit checks it: every command form of
//! `protocol::command`, by mnemonic, payload length, reply id and parameter ranges.
//!
//! It is written out here apart from the driver's own command types on purpose, so that a
//! mistake in them shows up as a violation instead of being mirrored.

use crate::protocol::frame::{COMMAND_ID, STREAM_ID};
use crate::sim::wire::{i32_at, u16_at};

/// Whether a frame is on the driver's allow list.
pub(super) fn on_allow_list(reply_id: u8, letters: [u8; 2], payload: &[u8]) -> bool {
    let stream = match reply_id {
        COMMAND_ID => false,
        STREAM_ID => true,
        _ => return false,
    };
    let byte = payload.first().copied().unwrap_or(u8::MAX);
    let word = |at: usize| u16_at(payload, at);
    let long = |at: usize| i32_at(payload, at);
    let band =
        |value: Option<u16>| value.is_some_and(|nm| (400..=700).contains(&nm) && nm % 20 == 0);
    let within_move_limit = |value: i32| value.unsigned_abs() <= 100_000;
    match (&letters, payload.len(), stream) {
        (
            b"MN" | b"SF" | b"GC" | b"MT" | b"XY" | b"AF" | b"SS" | b"HS" | b"SR" | b"LM" | b"GP"
            | b"EP" | b"MR",
            0,
            false,
        )
        | (b"GC", 4, false) => true,
        (b"VI" | b"IS", 1, false) => byte <= 2,
        (b"SN", 1, false) => byte <= 3,
        // ML 04 moves the head to the optics cleaning position; the unit answers it 00.
        (b"ML", 1, false) => byte <= 4,
        (b"FS" | b"LC" | b"LW", 2, false) => band(word(0)),
        (b"UR" | b"LM", 1, false) => byte <= 1,
        (b"GG" | b"LP", 1, false) => byte == 0,
        (b"HS", 2, false) => word(0).is_some_and(|speed| (50..=1000).contains(&speed)),
        (b"SR", 2, false) => word(0) == Some(100),
        (b"MH", 8, false) => match (long(0), long(4)) {
            (Some(dx), Some(dy)) => {
                (dx, dy) != (0, 0) && within_move_limit(dx) && within_move_limit(dy)
            }
            _ => false,
        },
        (b"CS", 2, true) => word(0).is_some_and(|count| (1..=500).contains(&count)),
        (b"MS", 8, true) => match (long(0), long(4)) {
            (Some(dx), Some(dy)) => dx != 0 && within_move_limit(dx) && within_move_limit(dy),
            _ => false,
        },
        (b"AS", 6, true) => {
            let steps = word(2).unwrap_or(0);
            let limit = match payload.get(4) {
                Some(0 | 1) => 240,
                Some(2 | 3) => 400,
                _ => 0,
            };
            word(0) == Some(540) && (1..=limit).contains(&steps) && payload.get(5) == Some(&0)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allow_list_is_the_documented_one() {
        assert!(on_allow_list(2, *b"MN", &[]));
        assert!(!on_allow_list(6, *b"MN", &[]));
        assert!(!on_allow_list(2, *b"SN", b"\x00123456"));
        assert!(on_allow_list(2, *b"FS", &[0x02, 0xBC]));
        assert!(!on_allow_list(2, *b"FS", &[0x02, 0xBD]));
        assert!(on_allow_list(2, *b"ML", &[4]));
        assert!(!on_allow_list(2, *b"ML", &[5]));
        assert!(!on_allow_list(2, *b"SN", &[4]));
        assert!(!on_allow_list(2, *b"LP", &[1]));
        assert!(!on_allow_list(2, *b"IS", &[]));
        assert!(!on_allow_list(2, *b"MH", &[0; 8]));
        assert!(on_allow_list(2, *b"MH", &[0, 0, 0, 1, 0, 0, 0, 0]));
        assert!(!on_allow_list(2, *b"MH", &[0, 1, 0x86, 0xA1, 0, 0, 0, 0]));
        assert!(!on_allow_list(2, *b"SR", &[0, 50]));
        assert!(on_allow_list(6, *b"AS", &[0x02, 0x1C, 0, 240, 1, 0]));
        assert!(!on_allow_list(6, *b"AS", &[0x02, 0x1C, 0, 241, 1, 0]));
        assert!(on_allow_list(6, *b"AS", &[0x02, 0x1C, 1, 0x90, 3, 0]));
        assert!(!on_allow_list(6, *b"AS", &[0x02, 0x1C, 0, 9, 3, 1]));
        assert!(!on_allow_list(6, *b"MS", &[0, 0, 0, 0, 0, 0, 0, 5]));
        assert!(!on_allow_list(2, *b"CS", &[0, 1]));
        assert!(!on_allow_list(0, *b"XY", &[]));
    }
}

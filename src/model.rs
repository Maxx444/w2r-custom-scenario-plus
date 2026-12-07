//! The decisions, with no host calls, so they are tested on any machine.
//!
//! What the game does (build 1.0.2.2818), found by reading its code:
//!
//! - The Custom Scenario screen is state 20. Its lists (race, resources, tileset, ...) are vectors
//!   of text keys; the choice shown is a string holding one of those keys. Start (state 20 to 5)
//!   turns each choice's place in its list into values in the pending game setup
//!   (`PendingGameSetup`): race at +0xF0 (0 Human, 1 Orc; Random decided there), and option bits at
//!   +8 for resources and tileset. A place past the game's own choices writes nothing, which is
//!   what the map's own setting (Map Default) also writes.
//! - Race 2 is the map's own race: the single-player map setup leaves each start location's race
//!   as the map has it. The race list only lacks the choice.
//! - The tileset list has no Random; the tileset bits are those in `TILESETS`.
//!
//! So while the screen is open the plugin adds Map Default to the end of the race list and Random
//! to the end of the tileset list (the game's choices keep their places), and at Start writes race
//! 2, or one of the four tilesets, into the pending setup.

/// Map load: what the Custom Scenario's Start button switches to.
pub const STATE_MAP_LOAD: i32 = 5;
/// The Custom Scenario screen.
pub const STATE_CUSTOM_SCREEN: i32 = 0x14;
/// The race value the single-player map setup leaves as the map has it.
pub const RACE_MAP_DEFAULT: u8 = 2;
/// The game's text key for "Map Default" (its Opponents list has it), without the nul.
pub const KEY_MAP_DEFAULT: &[u8] = b"customscenario_mapdefault";
/// The game's text key for Random (its race list has it), without the nul.
pub const KEY_RANDOM: &[u8] = b"customscenario_random";

/// Where the custom option bits and the race sit in `PendingGameSetup`.
pub const OPTIONS_AT: usize = 0x08;
pub const RACE_AT: usize = 0xF0;
/// The bytes of `PendingGameSetup` the plugin reads and writes.
pub const SETUP_SPAN: usize = RACE_AT + 1;

/// The option bits for the tileset: Forest, Winter, Wasteland, Swamp.
pub const TILESET_MASK: u32 = 0x1_C000;
pub const TILESETS: [u32; 4] = [0x4000, 0x8000, 0xC000, 0x1_C000];

/// The list with `key` added at the end (so the other choices keep their places, which Start
/// reads), or `None` if it has it already (`same` says whether a key has the same text).
pub fn with_added(list: &[usize], key: usize, same: impl Fn(usize) -> bool) -> Option<Vec<usize>> {
    if list.iter().any(|&k| k == key || same(k)) {
        return None;
    }
    let mut out = list.to_vec();
    out.push(key);
    Some(out)
}

/// `options` with the bits under `mask` replaced by one of `choices`, picked from a random number.
pub fn with_rolled(options: u32, mask: u32, choices: &[u32], bits: u64) -> u32 {
    let pick = choices[(bits % choices.len() as u64) as usize];
    (options & !mask) | pick
}

/// The name of the tileset in `options`, for the logs.
pub fn tileset_name(options: u32) -> &'static str {
    match options & TILESET_MASK {
        0x4000 => "Forest",
        0x8000 => "Winter",
        0xC000 => "Wasteland",
        0x1_C000 => "Swamp",
        0 => "Map Default",
        _ => "unknown",
    }
}

/// The custom option bits of a pending game setup.
pub fn options_of(setup: &[u8]) -> u32 {
    u32::from_le_bytes([setup[OPTIONS_AT], setup[OPTIONS_AT + 1], setup[OPTIONS_AT + 2], setup[OPTIONS_AT + 3]])
}

/// Writes the custom option bits of a pending game setup.
pub fn set_options(setup: &mut [u8], options: u32) {
    setup[OPTIONS_AT..OPTIONS_AT + 4].copy_from_slice(&options.to_le_bytes());
}

/// The game's name for a state number, for the debug log.
pub fn state_name(state: i32) -> &'static str {
    match state {
        3 => "in match",
        4 => "main menu",
        5 => "map load",
        7 => "victory/defeat",
        12 => "old custom setup screen",
        0x14 => "custom scenario screen",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_goes_last_and_only_once() {
        let none = |_: usize| false;
        assert_eq!(with_added(&[10, 11, 12], 99, none), Some(vec![10, 11, 12, 99]));
        assert_eq!(with_added(&[10, 11, 12, 99], 99, none), None);
        // The same text at another address counts too.
        assert_eq!(with_added(&[10, 11, 12, 98], 99, |k| k == 98), None);
        assert_eq!(with_added(&[], 99, none), Some(vec![99]));
    }

    #[test]
    fn rolls_only_the_tileset_bits() {
        let options = 0x2000 | 0x40;
        let t = with_rolled(options, TILESET_MASK, &TILESETS, 3);
        assert_eq!(t, 0x2000 | 0x1_C000 | 0x40);
        assert_eq!(tileset_name(t), "Swamp");
        assert_eq!(tileset_name(with_rolled(t, TILESET_MASK, &TILESETS, 4)), "Forest");
        assert_eq!(tileset_name(0x2000), "Map Default");
    }

    #[test]
    fn options_are_read_and_written_in_place() {
        let mut s = vec![0xAAu8; SETUP_SPAN];
        set_options(&mut s, 0x1_2345);
        assert_eq!(options_of(&s), 0x1_2345);
        assert_eq!(s[OPTIONS_AT - 1], 0xAA);
        assert_eq!(s[OPTIONS_AT + 4], 0xAA);
    }

    #[test]
    fn race_is_inside_the_span() {
        assert!(RACE_AT < SETUP_SPAN && OPTIONS_AT + 4 <= SETUP_SPAN);
    }
}

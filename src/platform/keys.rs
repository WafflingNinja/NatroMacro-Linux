//! Key naming: AHK key names / scancodes -> Linux evdev key codes.
//! PC scan-code set 1 (what AHK's `scXXX` means) equals the evdev code for
//! every non-extended key; extended (0xE0-prefixed, `sc1XX`) keys are mapped below.

pub const KEY_ESC: u16 = 1;
pub const KEY_ENTER: u16 = 28;
pub const KEY_LEFTCTRL: u16 = 29;
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_LEFTALT: u16 = 56;
pub const KEY_SPACE: u16 = 57;
pub const KEY_LEFTMETA: u16 = 125;
pub const KEY_F1: u16 = 59;
pub const KEY_F2: u16 = 60;
pub const KEY_F3: u16 = 61;

fn extended(sc: u16) -> Option<u16> {
    Some(match sc & 0xFF {
        0x1C => 96,  // KP Enter
        0x1D => 97,  // RCtrl
        0x35 => 98,  // KP /
        0x37 => 99,  // PrintScreen
        0x38 => 100, // RAlt
        0x47 => 102, // Home
        0x48 => 103, // Up
        0x49 => 104, // PgUp
        0x4B => 105, // Left
        0x4D => 106, // Right
        0x4F => 107, // End
        0x50 => 108, // Down
        0x51 => 109, // PgDn
        0x52 => 110, // Insert
        0x53 => 111, // Delete
        0x5B => 125, // LWin
        0x5C => 126, // RWin
        0x5D => 127, // Menu
        _ => return None,
    })
}

fn char_code(c: char) -> Option<u16> {
    let c = c.to_ascii_lowercase();
    Some(match c {
        'a' => 30, 'b' => 48, 'c' => 46, 'd' => 32, 'e' => 18, 'f' => 33, 'g' => 34,
        'h' => 35, 'i' => 23, 'j' => 36, 'k' => 37, 'l' => 38, 'm' => 50, 'n' => 49,
        'o' => 24, 'p' => 25, 'q' => 16, 'r' => 19, 's' => 31, 't' => 20, 'u' => 22,
        'v' => 47, 'w' => 17, 'x' => 45, 'y' => 21, 'z' => 44,
        '1' => 2, '2' => 3, '3' => 4, '4' => 5, '5' => 6, '6' => 7, '7' => 8, '8' => 9,
        '9' => 10, '0' => 11,
        '-' => 12, '=' => 13, '[' => 26, ']' => 27, ';' => 39, '\'' => 40, '`' => 41,
        '\\' => 43, ',' => 51, '.' => 52, '/' => 53, ' ' => KEY_SPACE, '\n' => KEY_ENTER,
        '\t' => 15,
        _ => return None,
    })
}

/// Characters that need shift on a US layout, with their unshifted key.
pub fn shifted_char(c: char) -> Option<char> {
    Some(match c {
        '!' => '1', '@' => '2', '#' => '3', '$' => '4', '%' => '5', '^' => '6', '&' => '7',
        '*' => '8', '(' => '9', ')' => '0', '_' => '-', '+' => '=', '{' => '[', '}' => ']',
        ':' => ';', '"' => '\'', '~' => '`', '|' => '\\', '<' => ',', '>' => '.', '?' => '/',
        c if c.is_ascii_uppercase() => c.to_ascii_lowercase(),
        _ => return None,
    })
}

pub fn char_to_code(c: char) -> Option<u16> {
    char_code(c)
}

/// Resolve an AHK key name ("sc011", "e", "Space", "PgUp", "F7", "LShift", "vk..." not supported).
pub fn key_code(name: &str) -> Option<u16> {
    let n = name.trim();
    let l = n.to_ascii_lowercase();
    if let Some(hex) = l.strip_prefix("sc") {
        if let Ok(sc) = u16::from_str_radix(hex, 16) {
            return if sc >= 0x100 { extended(sc) } else { Some(sc) };
        }
    }
    if let Some(num) = l.strip_prefix('f') {
        if let Ok(f) = num.parse::<u16>() {
            return match f {
                1..=10 => Some(58 + f),
                11 => Some(87),
                12 => Some(88),
                13..=24 => Some(183 + (f - 13)),
                _ => None,
            };
        }
    }
    let mut chars = n.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next()) {
        return char_code(c);
    }
    Some(match l.as_str() {
        "space" => KEY_SPACE,
        "enter" | "return" => KEY_ENTER,
        "esc" | "escape" => KEY_ESC,
        "tab" => 15,
        "backspace" | "bs" => 14,
        "shift" | "lshift" => KEY_LEFTSHIFT,
        "rshift" => 54,
        "ctrl" | "control" | "lctrl" | "lcontrol" => KEY_LEFTCTRL,
        "rctrl" | "rcontrol" => 97,
        "alt" | "lalt" => KEY_LEFTALT,
        "ralt" => 100,
        "lwin" => KEY_LEFTMETA,
        "rwin" => 126,
        "capslock" => 58,
        "pgup" | "pageup" => 104,
        "pgdn" | "pagedown" => 109,
        "home" => 102,
        "end" => 107,
        "ins" | "insert" => 110,
        "del" | "delete" => 111,
        "up" => 103,
        "down" => 108,
        "left" => 105,
        "right" => 106,
        "numpadenter" => 96,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natro_default_keys() {
        assert_eq!(key_code("sc011"), Some(17)); // w
        assert_eq!(key_code("sc01e"), Some(30)); // a
        assert_eq!(key_code("sc149"), Some(104)); // PgUp
        assert_eq!(key_code("sc151"), Some(109)); // PgDn
        assert_eq!(key_code("sc033"), Some(51)); // ,
        assert_eq!(key_code("Space"), Some(57));
        assert_eq!(key_code("e"), Some(18));
        assert_eq!(key_code("F7"), Some(65));
        assert_eq!(key_code("F14"), Some(184));
    }
}

//! AHK `Send` string syntax -> key events.

use crate::platform::keys::{char_to_code, key_code, shifted_char, KEY_LEFTALT, KEY_LEFTCTRL, KEY_LEFTMETA, KEY_LEFTSHIFT};
use anyhow::{bail, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum SendOp {
    Down(u16),
    Up(u16),
    /// press+release `n` times
    Tap(u16, u32),
    /// mouse click / move commands embedded as {Click ...}
    Click(String),
}

/// Keys the upstream macro uses for inter-script signalling; never sent to the game.
fn is_internal(code: u16) -> bool {
    (183..=186).contains(&code) // F13..F16
}

pub fn parse_send(s: &str) -> Result<Vec<SendOp>> {
    let chars: Vec<char> = s.chars().collect();
    let mut ops = Vec::new();
    let mut mods: Vec<u16> = Vec::new();
    let mut i = 0;
    let mut emit = |ops: &mut Vec<SendOp>, mods: &mut Vec<u16>, op: SendOp| {
        let m = std::mem::take(mods);
        for &k in &m {
            ops.push(SendOp::Down(k));
        }
        ops.push(op);
        for &k in m.iter().rev() {
            ops.push(SendOp::Up(k));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        match c {
            '^' => mods.push(KEY_LEFTCTRL),
            '+' => mods.push(KEY_LEFTSHIFT),
            '!' => mods.push(KEY_LEFTALT),
            '#' => mods.push(KEY_LEFTMETA),
            '{' => {
                // "{{}" and "{}}" are literal braces
                let close = if chars.get(i + 1) == Some(&'}') && chars.get(i + 2) == Some(&'}') {
                    i + 2
                } else {
                    match chars[i + 1..].iter().position(|&c| c == '}') {
                        Some(p) => i + 1 + p,
                        None => bail!("unterminated {{ in send string {s:?}"),
                    }
                };
                let inner: String = chars[i + 1..close].iter().collect();
                i = close + 1;
                let inner = inner.trim();
                let mut parts = inner.split_whitespace();
                let name = parts.next().unwrap_or("");
                if name.eq_ignore_ascii_case("click") {
                    let rest: Vec<&str> = parts.collect();
                    emit(&mut ops, &mut mods, SendOp::Click(rest.join(" ")));
                    continue;
                }
                let arg = parts.next().unwrap_or("");
                let (code, shift) = match key_code(name) {
                    Some(c) => (c, false),
                    None => {
                        let mut it = name.chars();
                        match (it.next(), it.next()) {
                            (Some(ch), None) => match shifted_char(ch).and_then(char_to_code) {
                                Some(c) => (c, true),
                                None => {
                                    log::warn!("send: ignoring unknown key {name:?}");
                                    mods.clear();
                                    continue;
                                }
                            },
                            _ => {
                                // AutoHotkey silently ignores invalid key names; so do we
                                log::warn!("send: ignoring unknown key {name:?}");
                                mods.clear();
                                continue;
                            }
                        }
                    }
                };
                if shift {
                    mods.push(KEY_LEFTSHIFT);
                }
                if is_internal(code) {
                    mods.clear();
                    continue;
                }
                let op = if arg.eq_ignore_ascii_case("down") || arg.eq_ignore_ascii_case("downtemp") {
                    SendOp::Down(code)
                } else if arg.eq_ignore_ascii_case("up") {
                    SendOp::Up(code)
                } else if arg.is_empty() {
                    SendOp::Tap(code, 1)
                } else {
                    let n = arg.parse::<f64>().map(|n| n.max(0.0) as u32).unwrap_or(1);
                    SendOp::Tap(code, n)
                };
                emit(&mut ops, &mut mods, op);
                continue;
            }
            _ => {
                let (base, shift) = match shifted_char(c) {
                    Some(b) => (b, true),
                    None => (c, false),
                };
                let Some(code) = char_to_code(base) else {
                    log::warn!("send: cannot type {c:?}");
                    i += 1;
                    continue;
                };
                if shift {
                    mods.push(KEY_LEFTSHIFT);
                }
                emit(&mut ops, &mut mods, SendOp::Tap(code, 1));
            }
        }
        i += 1;
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_natro_sends() {
        assert_eq!(parse_send("{sc011 down}{sc020 down}").unwrap(), vec![SendOp::Down(17), SendOp::Down(32)]);
        assert_eq!(parse_send("{sc033 4}").unwrap(), vec![SendOp::Tap(51, 4)]);
        assert_eq!(parse_send("{space 2}").unwrap(), vec![SendOp::Tap(57, 2)]);
        assert_eq!(
            parse_send("^{F7}").unwrap(),
            vec![SendOp::Down(29), SendOp::Tap(65, 1), SendOp::Up(29)]
        );
        assert_eq!(parse_send("{F14 down}").unwrap(), vec![]);
        assert_eq!(parse_send("{sc001}{sc013}{sc01c}").unwrap().len(), 3);
        assert_eq!(parse_send("{Click 100 200 0}").unwrap(), vec![SendOp::Click("100 200 0".into())]);
        assert_eq!(parse_send("/hi").unwrap().len(), 3);
    }
}

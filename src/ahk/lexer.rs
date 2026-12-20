//! Tokenizer for the AutoHotkey v2 subset used by Natro paths and patterns.

use anyhow::{bail, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Num(f64, bool), // value, is_float
    Str(String),
    Op(&'static str),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Newline,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
    /// whitespace (or line start) directly before the token
    pub space: bool,
}

const OPS: &[&str] = &[
    "//=", "**", "//", ":=", "+=", "-=", "*=", "/=", ".=", "|=", "&=", "^=", "!==", "==", "!=", "<=", ">=", "<<",
    ">>", "&&", "||", "~=", "++", "--", "<>", "=", "<", ">", "+", "-", "*", "/", ".", "!", "?", ":", "&", "|",
    "^", "~",
];

pub fn lex(src: &str) -> Result<Vec<Token>> {
    let src = src.trim_start_matches('\u{feff}');
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    let mut line = 1;
    let mut space = true;
    let mut line_start = true;
    let push = |out: &mut Vec<Token>, tok: Tok, line: usize, space: bool| out.push(Token { tok, line, space });

    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            push(&mut out, Tok::Newline, line, true);
            line += 1;
            i += 1;
            space = true;
            line_start = true;
            continue;
        }
        if c == ' ' || c == '\t' || c == '\r' {
            space = true;
            i += 1;
            continue;
        }
        // block comment: /* at line start
        if line_start && c == '/' && chars.get(i + 1) == Some(&'*') {
            while i < chars.len() {
                if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    i += 2;
                    break;
                }
                if chars[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            continue;
        }
        // line comment
        if c == ';' && space {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        line_start = false;
        let sp = space;
        space = false;
        if c == '"' || c == '\'' {
            let q = c;
            i += 1;
            let mut s = String::new();
            loop {
                if i >= chars.len() || chars[i] == '\n' {
                    bail!("line {line}: unterminated string");
                }
                let ch = chars[i];
                if ch == '`' && i + 1 < chars.len() {
                    i += 1;
                    s.push(match chars[i] {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        'b' => '\u{8}',
                        other => other,
                    });
                    i += 1;
                    continue;
                }
                if ch == q {
                    i += 1;
                    break;
                }
                s.push(ch);
                i += 1;
            }
            push(&mut out, Tok::Str(s), line, sp);
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).map_or(false, |d| d.is_ascii_digit()) && sp) {
            let start = i;
            if c == '0' && matches!(chars.get(i + 1), Some('x') | Some('X')) {
                i += 2;
                while i < chars.len() && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let s: String = chars[start + 2..i].iter().collect();
                push(&mut out, Tok::Num(i64::from_str_radix(&s, 16)? as f64, false), line, sp);
                continue;
            }
            let mut float = false;
            while i < chars.len() && (chars[i].is_ascii_digit() || (chars[i] == '.' && !float)) {
                if chars[i] == '.' {
                    // "1.5" yes, "x . y" handled by space rule
                    if !chars.get(i + 1).map_or(false, |d| d.is_ascii_digit()) {
                        break;
                    }
                    float = true;
                }
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') && chars.get(i + 1).map_or(false, |d| d.is_ascii_digit() || *d == '-' || *d == '+') {
                float = true;
                i += 2;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let s: String = chars[start..i].iter().collect();
            push(&mut out, Tok::Num(s.parse()?, float), line, sp);
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '#' && sp && chars.get(i + 1).map_or(false, |d| d.is_alphabetic()) {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            if s.starts_with('#') {
                // directive (#Include etc.) - skip the rest of the line
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            push(&mut out, Tok::Ident(s), line, sp);
            continue;
        }
        let simple = match c {
            '(' => Some(Tok::LParen),
            ')' => Some(Tok::RParen),
            '[' => Some(Tok::LBracket),
            ']' => Some(Tok::RBracket),
            '{' => Some(Tok::LBrace),
            '}' => Some(Tok::RBrace),
            ',' => Some(Tok::Comma),
            _ => None,
        };
        if let Some(t) = simple {
            push(&mut out, t, line, sp);
            i += 1;
            continue;
        }
        let rest: String = chars[i..chars.len().min(i + 3)].iter().collect();
        if let Some(op) = OPS.iter().find(|o| rest.starts_with(**o)) {
            push(&mut out, Tok::Op(op), line, sp);
            i += op.len();
            continue;
        }
        bail!("line {line}: unexpected character '{c}'");
    }
    out.push(Token { tok: Tok::Newline, line, space: true });
    out.push(Token { tok: Tok::Eof, line, space: true });
    Ok(out)
}

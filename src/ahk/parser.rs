//! Recursive-descent parser for the AHK v2 subset.

use super::lexer::{Tok, Token};
use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f64, bool),
    Str(String),
    Var(String),
    Array(Vec<Arg>),
    Call(String, Vec<Arg>),
    Index(Box<Expr>, Box<Expr>),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Assign(String, &'static str, Box<Expr>),
    /// &var  (or &var := expr)
    Ref(String, Option<Box<Expr>>),
    IncDec(String, &'static str, bool), // name, op, prefix
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub expr: Expr,
    pub spread: bool,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Exprs(Vec<Expr>, usize),
    Command(String, Vec<Option<Expr>>, usize),
    If(Expr, Block, Option<Block>),
    Loop(Option<Expr>, Block),
    While(Expr, Block),
    For(String, Option<String>, Expr, Block),
    Switch(Expr, Vec<(Vec<Expr>, Block)>, Option<Block>),
    Break,
    Continue,
    Return(Option<Expr>),
    Block(Block),
}

pub type Block = Vec<Stmt>;

#[derive(Debug)]
pub struct Func {
    pub params: Vec<(String, Option<Expr>)>,
    pub variadic: bool,
    pub body: Block,
}

#[derive(Debug, Default)]
pub struct Program {
    pub body: Block,
    pub funcs: HashMap<String, Rc<Func>>,
}

const KEYWORDS: &[&str] = &[
    "if", "else", "loop", "while", "for", "switch", "case", "default", "break", "continue", "return", "global",
    "local", "static", "until",
];

pub struct Parser {
    t: Vec<Token>,
    p: usize,
    funcs: HashMap<String, Rc<Func>>,
}

pub fn parse(tokens: Vec<Token>) -> Result<Program> {
    let mut p = Parser { t: tokens, p: 0, funcs: HashMap::new() };
    let mut body = Vec::new();
    loop {
        p.skip_nl();
        if p.peek() == &Tok::Eof {
            break;
        }
        if let Some(s) = p.statement()? {
            body.push(s);
        }
    }
    Ok(Program { body, funcs: p.funcs })
}

fn is_kw(s: &str, kw: &str) -> bool {
    s.eq_ignore_ascii_case(kw)
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.t[self.p].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        &self.t[(self.p + n).min(self.t.len() - 1)].tok
    }
    fn tok(&self) -> &Token {
        &self.t[self.p]
    }
    fn line(&self) -> usize {
        self.t[self.p].line
    }
    fn next(&mut self) -> Tok {
        let t = self.t[self.p].tok.clone();
        if self.p < self.t.len() - 1 {
            self.p += 1;
        }
        t
    }
    fn skip_nl(&mut self) {
        while self.peek() == &Tok::Newline {
            self.p += 1;
        }
    }
    fn expect(&mut self, t: Tok) -> Result<()> {
        if self.peek() == &t {
            self.next();
            Ok(())
        } else {
            bail!("line {}: expected {:?}, found {:?}", self.line(), t, self.peek())
        }
    }
    fn is_ident(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if is_kw(s, kw))
    }

    /// `{ ... }` or a single statement (optionally on the next line).
    fn body(&mut self) -> Result<Block> {
        let save = self.p;
        self.skip_nl();
        if self.peek() == &Tok::LBrace {
            return self.block();
        }
        if save == self.p && !matches!(self.peek(), Tok::Newline) {
            // same-line body
        }
        Ok(self.statement()?.into_iter().collect())
    }

    fn block(&mut self) -> Result<Block> {
        self.expect(Tok::LBrace)?;
        let mut v = Vec::new();
        loop {
            self.skip_nl();
            match self.peek() {
                Tok::RBrace => {
                    self.next();
                    return Ok(v);
                }
                Tok::Eof => bail!("unexpected end of file: missing '}}'"),
                _ => {
                    if let Some(s) = self.statement()? {
                        v.push(s);
                    }
                }
            }
        }
    }

    fn end_stmt(&mut self) -> Result<()> {
        match self.peek() {
            Tok::Newline | Tok::Eof | Tok::RBrace => Ok(()),
            t => bail!("line {}: unexpected {:?}", self.line(), t),
        }
    }

    /// Index of the ')' matching the '(' at self.p.
    fn matching_paren(&self, open: usize) -> Option<usize> {
        let mut depth = 0;
        for i in open..self.t.len() {
            match self.t[i].tok {
                Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RParen | Tok::RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                Tok::Eof => return None,
                _ => {}
            }
        }
        None
    }

    fn condition(&mut self) -> Result<Expr> {
        // `if (cond) statement` on one line: only the parenthesised group is the condition
        if self.peek() == &Tok::LParen {
            if let Some(close) = self.matching_paren(self.p) {
                let after = &self.t[close + 1];
                let starts_stmt = matches!(after.tok, Tok::Ident(ref s) if !["and", "or", "not", "is", "in", "contains"].iter().any(|k| is_kw(s, k)))
                    && after.space;
                if starts_stmt {
                    self.next();
                    let e = self.expr()?;
                    self.expect(Tok::RParen)?;
                    return Ok(e);
                }
            }
        }
        self.expr()
    }

    fn statement(&mut self) -> Result<Option<Stmt>> {
        let line = self.line();
        match self.peek().clone() {
            Tok::LBrace => return Ok(Some(Stmt::Block(self.block()?))),
            Tok::Ident(name) => {
                let l = name.to_ascii_lowercase();
                // function definition: name(params) {
                if !KEYWORDS.contains(&l.as_str()) && self.peek_at(1) == &Tok::LParen && !self.t[self.p + 1].space {
                    if let Some(close) = self.matching_paren(self.p + 1) {
                        let mut k = close + 1;
                        while self.t[k].tok == Tok::Newline {
                            k += 1;
                        }
                        if self.t[k].tok == Tok::LBrace {
                            self.func_def(&name)?;
                            return Ok(None);
                        }
                    }
                }
                match l.as_str() {
                    "if" => {
                        self.next();
                        let cond = self.condition()?;
                        let then = self.body()?;
                        let save = self.p;
                        self.skip_nl();
                        let els = if self.is_ident("else") {
                            self.next();
                            Some(self.body()?)
                        } else {
                            self.p = save;
                            None
                        };
                        return Ok(Some(Stmt::If(cond, then, els)));
                    }
                    "loop" => {
                        self.next();
                        let count = match self.peek() {
                            Tok::LBrace | Tok::Newline => None,
                            _ => Some(self.expr()?),
                        };
                        let body = self.body()?;
                        return Ok(Some(Stmt::Loop(count, body)));
                    }
                    "while" => {
                        self.next();
                        let cond = self.condition()?;
                        let body = self.body()?;
                        return Ok(Some(Stmt::While(cond, body)));
                    }
                    "for" => {
                        self.next();
                        let a = match self.next() {
                            Tok::Ident(s) => s,
                            t => bail!("line {line}: bad for variable {t:?}"),
                        };
                        let mut b = None;
                        if self.peek() == &Tok::Comma {
                            self.next();
                            if let Tok::Ident(s) = self.next() {
                                b = Some(s);
                            }
                        }
                        if !self.is_ident("in") {
                            bail!("line {line}: expected 'in'");
                        }
                        self.next();
                        let e = self.expr()?;
                        let body = self.body()?;
                        return Ok(Some(Stmt::For(a, b, e, body)));
                    }
                    "switch" => {
                        self.next();
                        let subject = self.expr()?;
                        if self.peek() == &Tok::Comma {
                            self.next();
                            self.expr()?; // case-sense flag: comparisons are case-insensitive anyway
                        }
                        self.skip_nl();
                        self.expect(Tok::LBrace)?;
                        let mut cases = Vec::new();
                        let mut default = None;
                        loop {
                            self.skip_nl();
                            if self.peek() == &Tok::RBrace {
                                self.next();
                                break;
                            }
                            let is_default = self.is_ident("default");
                            if !is_default && !self.is_ident("case") {
                                bail!("line {}: expected case/default in switch", self.line());
                            }
                            self.next();
                            let mut vals = Vec::new();
                            if !is_default {
                                loop {
                                    vals.push(self.binary(0)?);
                                    if self.peek() == &Tok::Comma {
                                        self.next();
                                        continue;
                                    }
                                    break;
                                }
                            }
                            self.expect(Tok::Op(":"))?;
                            let mut body = Vec::new();
                            loop {
                                self.skip_nl();
                                if self.is_ident("case") || self.is_ident("default") || self.peek() == &Tok::RBrace {
                                    break;
                                }
                                if let Some(s) = self.statement()? {
                                    body.push(s);
                                }
                            }
                            if is_default {
                                default = Some(body);
                            } else {
                                cases.push((vals, body));
                            }
                        }
                        return Ok(Some(Stmt::Switch(subject, cases, default)));
                    }
                    "break" | "continue" => {
                        self.next();
                        if !matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::RBrace) {
                            self.expr()?; // label / level: unsupported, ignored
                        }
                        self.end_stmt()?;
                        return Ok(Some(if l == "break" { Stmt::Break } else { Stmt::Continue }));
                    }
                    "return" => {
                        self.next();
                        let e = if matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::RBrace) {
                            None
                        } else {
                            Some(self.expr()?)
                        };
                        self.end_stmt()?;
                        return Ok(Some(Stmt::Return(e)));
                    }
                    "global" | "local" | "static" => {
                        self.next();
                        if matches!(self.peek(), Tok::Newline | Tok::Eof) {
                            return Ok(None);
                        }
                        // `static x := 1, y` -> assignments; bare names are declarations
                        let mut exprs = Vec::new();
                        loop {
                            let e = self.expr()?;
                            if matches!(e, Expr::Assign(..)) {
                                exprs.push(e);
                            }
                            if self.peek() == &Tok::Comma {
                                self.next();
                                continue;
                            }
                            break;
                        }
                        self.end_stmt()?;
                        return Ok(Some(Stmt::Exprs(exprs, line)));
                    }
                    _ => {}
                }
                // command syntax: `Send "x"`, `Sleep 100`, `ExitApp`
                let next = &self.t[self.p + 1];
                let command = match &next.tok {
                    Tok::Newline | Tok::Eof | Tok::RBrace => true,
                    Tok::Comma => true,
                    Tok::Str(_) | Tok::Num(..) | Tok::Ident(_) | Tok::LBracket => next.space,
                    Tok::LParen => next.space,
                    Tok::Op(o) => next.space && ["-", "!"].contains(o) && !self.t[self.p + 2].space,
                    _ => false,
                };
                if command {
                    self.next();
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::RBrace) {
                        loop {
                            if matches!(self.peek(), Tok::Comma) {
                                args.push(None);
                            } else {
                                args.push(Some(self.expr()?));
                            }
                            if self.peek() == &Tok::Comma {
                                self.next();
                                continue;
                            }
                            break;
                        }
                    }
                    self.end_stmt()?;
                    return Ok(Some(Stmt::Command(name, args, line)));
                }
            }
            _ => {}
        }
        let mut exprs = vec![self.expr()?];
        while self.peek() == &Tok::Comma {
            self.next();
            exprs.push(self.expr()?);
        }
        self.end_stmt()?;
        Ok(Some(Stmt::Exprs(exprs, line)))
    }

    fn func_def(&mut self, name: &str) -> Result<()> {
        self.next(); // name
        self.expect(Tok::LParen)?;
        let mut params = Vec::new();
        let mut variadic = false;
        while self.peek() != &Tok::RParen {
            if self.peek() == &Tok::Op("&") {
                self.next();
            }
            let p = match self.next() {
                Tok::Ident(s) => s,
                Tok::Op("*") => {
                    variadic = true;
                    continue;
                }
                t => bail!("line {}: bad parameter {t:?}", self.line()),
            };
            let mut default = None;
            if self.peek() == &Tok::Op(":=") {
                self.next();
                default = Some(self.binary(0)?);
            }
            if self.peek() == &Tok::Op("*") {
                self.next();
                variadic = true;
            }
            if self.peek() == &Tok::Op("?") {
                self.next();
            }
            params.push((p, default));
            if self.peek() == &Tok::Comma {
                self.next();
            }
        }
        self.next();
        self.skip_nl();
        let body = self.block()?;
        self.funcs.insert(name.to_ascii_lowercase(), Rc::new(Func { params, variadic, body }));
        Ok(())
    }

    // ------------------------------------------------------------ expressions

    pub fn expr(&mut self) -> Result<Expr> {
        self.assignment()
    }

    fn assignment(&mut self) -> Result<Expr> {
        if let Tok::Ident(name) = self.peek().clone() {
            if let Tok::Op(op) = self.peek_at(1) {
                let op = *op;
                if [":=", "+=", "-=", "*=", "/=", ".=", "//=", "|=", "&=", "^="].contains(&op) {
                    self.next();
                    self.next();
                    let rhs = self.assignment()?;
                    return Ok(Expr::Assign(name, op, Box::new(rhs)));
                }
            }
        }
        self.ternary()
    }

    fn ternary(&mut self) -> Result<Expr> {
        let c = self.binary(0)?;
        if self.peek() == &Tok::Op("?") {
            self.next();
            self.skip_nl();
            let a = self.assignment()?;
            self.skip_nl();
            self.expect(Tok::Op(":"))?;
            self.skip_nl();
            let b = self.assignment()?;
            return Ok(Expr::Ternary(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }

    fn bin_op(&self) -> Option<(&'static str, u8)> {
        let t = self.tok();
        let op: &'static str = match &t.tok {
            Tok::Op(o) => o,
            Tok::Ident(s) if is_kw(s, "and") => "&&",
            Tok::Ident(s) if is_kw(s, "or") => "||",
            _ => return None,
        };
        if op == "*" && matches!(self.peek_at(1), Tok::RParen | Tok::RBracket | Tok::Comma) {
            return None; // spread argument `name*`
        }
        let prec = match op {
            "||" => 1,
            "&&" => 2,
            "=" | "==" | "!=" | "!==" | "<>" => 4,
            "<" | ">" | "<=" | ">=" => 5,
            "~=" => 6,
            "." => 7,
            "|" => 8,
            "^" => 9,
            "&" => 10,
            "<<" | ">>" => 11,
            "+" | "-" => 12,
            "*" | "/" | "//" => 13,
            "**" => 15,
            _ => return None,
        };
        Some((op, prec))
    }

    /// An operand can start here and is separated by whitespace: implicit concat.
    fn implicit_concat(&self) -> bool {
        let t = self.tok();
        t.space
            && match &t.tok {
                Tok::Str(_) | Tok::Num(..) | Tok::LParen => true,
                Tok::Ident(s) => !["and", "or", "not", "in", "is", "contains"].iter().any(|k| is_kw(s, k)),
                _ => false,
            }
    }

    fn binary(&mut self, min: u8) -> Result<Expr> {
        let mut lhs = self.unary()?;
        loop {
            if let Some((op, prec)) = self.bin_op() {
                if prec < min {
                    break;
                }
                self.next();
                self.skip_nl_if_continuation();
                let rhs = if op == "**" { self.binary(prec)? } else { self.binary(prec + 1)? };
                lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
            } else if self.implicit_concat() && 7 >= min {
                let rhs = self.binary(8)?;
                lhs = Expr::Binary(".", Box::new(lhs), Box::new(rhs));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn skip_nl_if_continuation(&mut self) {
        // expression continued on the next line after a trailing operator
        self.skip_nl();
    }

    fn unary(&mut self) -> Result<Expr> {
        match self.peek().clone() {
            Tok::Op("-") => {
                self.next();
                let e = self.unary()?;
                Ok(match e {
                    Expr::Num(n, f) => Expr::Num(-n, f),
                    e => Expr::Unary("-", Box::new(e)),
                })
            }
            Tok::Op("+") => {
                self.next();
                self.unary()
            }
            Tok::Op("!") => {
                self.next();
                Ok(Expr::Unary("!", Box::new(self.unary()?)))
            }
            Tok::Op("~") => {
                self.next();
                Ok(Expr::Unary("~", Box::new(self.unary()?)))
            }
            Tok::Ident(s) if is_kw(&s, "not") => {
                self.next();
                Ok(Expr::Unary("!", Box::new(self.binary(3)?)))
            }
            Tok::Op("&") => {
                self.next();
                let name = match self.next() {
                    Tok::Ident(s) => s,
                    t => bail!("line {}: bad reference {t:?}", self.line()),
                };
                if self.peek() == &Tok::Op(":=") {
                    self.next();
                    let e = self.ternary()?;
                    return Ok(Expr::Ref(name, Some(Box::new(e))));
                }
                Ok(Expr::Ref(name, None))
            }
            Tok::Op(op @ ("++" | "--")) => {
                self.next();
                match self.next() {
                    Tok::Ident(s) => Ok(Expr::IncDec(s, op, true)),
                    t => bail!("line {}: bad {op} operand {t:?}", self.line()),
                }
            }
            _ => self.postfix(),
        }
    }

    fn args(&mut self, close: Tok) -> Result<Vec<Arg>> {
        let mut v = Vec::new();
        self.skip_nl();
        while self.peek() != &close {
            if self.peek() == &Tok::Comma {
                // omitted argument
                self.next();
                v.push(Arg { expr: Expr::Str(String::new()), spread: false });
                self.skip_nl();
                continue;
            }
            let e = self.expr()?;
            let mut spread = false;
            if self.peek() == &Tok::Op("*") && matches!(self.peek_at(1), Tok::RParen | Tok::RBracket | Tok::Comma) {
                self.next();
                spread = true;
            }
            v.push(Arg { expr: e, spread });
            self.skip_nl();
            if self.peek() == &Tok::Comma {
                self.next();
                self.skip_nl();
                if self.peek() == &close {
                    v.push(Arg { expr: Expr::Str(String::new()), spread: false });
                }
            } else if self.peek() != &close {
                bail!("line {}: expected ',' or {:?}, found {:?}", self.line(), close, self.peek());
            }
        }
        self.next();
        Ok(v)
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        loop {
            let t = self.tok();
            if t.tok == Tok::LBracket && !t.space {
                self.next();
                let idx = self.expr()?;
                self.expect(Tok::RBracket)?;
                e = Expr::Index(Box::new(e), Box::new(idx));
            } else if let (Tok::Op(op @ ("++" | "--")), Expr::Var(name)) = (&t.tok, &e) {
                let (op, name) = (*op, name.clone());
                self.next();
                e = Expr::IncDec(name, op, false);
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn primary(&mut self) -> Result<Expr> {
        let line = self.line();
        match self.next() {
            Tok::Num(n, f) => Ok(Expr::Num(n, f)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::LParen => {
                self.skip_nl();
                let mut e = self.expr()?;
                // (a, b) evaluates both, yields last
                while self.peek() == &Tok::Comma {
                    self.next();
                    let b = self.expr()?;
                    e = Expr::Binary(",", Box::new(e), Box::new(b));
                }
                self.skip_nl();
                self.expect(Tok::RParen)?;
                Ok(e)
            }
            Tok::LBracket => Ok(Expr::Array(self.args(Tok::RBracket)?)),
            Tok::Ident(name) => {
                let t = self.tok();
                if t.tok == Tok::LParen && !t.space {
                    self.next();
                    let args = self.args(Tok::RParen)?;
                    return Ok(Expr::Call(name, args));
                }
                // %name% dynamic references are not supported
                Ok(Expr::Var(name))
            }
            t => Err(anyhow!("line {line}: unexpected {t:?} in expression")),
        }
    }
}

//! Tree-walking evaluator. Game actions (keys, walking, image checks) are
//! delegated to a [`Host`].

use super::parser::{Arg, Block, Expr, Func, Program, Stmt};
use anyhow::{anyhow, bail, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub enum Value {
    Int(i64),
    Float(f64),
    Str(String),
    Array(Rc<RefCell<Vec<Value>>>),
    Ref(String),
}

impl Default for Value {
    fn default() -> Self {
        Value::Str(String::new())
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{x}"),
            Value::Str(s) => write!(f, "{s}"),
            Value::Array(_) => write!(f, ""),
            Value::Ref(n) => write!(f, "&{n}"),
        }
    }
}

impl Value {
    pub fn num(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(x) => Some(*x),
            Value::Str(s) => {
                let t = s.trim();
                if t.is_empty() {
                    return None;
                }
                if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    return i64::from_str_radix(h, 16).ok().map(|v| v as f64);
                }
                t.parse::<f64>().ok()
            }
            _ => None,
        }
    }
    pub fn f(&self) -> f64 {
        self.num().unwrap_or(0.0)
    }
    pub fn is_int(&self) -> bool {
        match self {
            Value::Int(_) => true,
            Value::Str(s) => s.trim().parse::<i64>().is_ok(),
            _ => false,
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Value::Int(i) => *i != 0,
            Value::Float(x) => *x != 0.0,
            Value::Str(s) => !(s.is_empty() || s == "0"),
            Value::Array(_) | Value::Ref(_) => true,
        }
    }
    pub fn s(&self) -> String {
        self.to_string()
    }
    fn from_f(x: f64, keep_int: bool) -> Value {
        if keep_int && x.fract() == 0.0 && x.abs() < 9.0e15 {
            Value::Int(x as i64)
        } else {
            Value::Float(x)
        }
    }
}

/// Raised to unwind a script when the macro is stopped/reset.
#[derive(Debug)]
pub struct Interrupted;
impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "interrupted")
    }
}
impl std::error::Error for Interrupted {}

pub trait Host {
    /// AHK Send syntax.
    fn send(&mut self, keys: &str) -> Result<()>;
    /// Walk `tiles` with movespeed correction (Walk.ahk semantics).
    fn walk(&mut self, tiles: f64, haste_cap: f64) -> Result<()>;
    fn sleep(&mut self, ms: f64) -> Result<()>;
    /// Called between statements: honour pause/stop.
    fn tick(&mut self) -> Result<()>;
    /// Game-specific functions (nm_gotoRamp, Click, ...). Ok(None) = unknown.
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>>;
    /// Names `call` understands (for static validation).
    fn knows(&self, name: &str) -> bool;
}

enum Flow {
    Normal,
    Break,
    Continue,
    Return(Value),
}

pub struct Interp<'h> {
    pub globals: HashMap<String, Value>,
    locals: Vec<HashMap<String, Value>>,
    funcs: HashMap<String, Rc<Func>>,
    index: Vec<i64>,
    host: &'h mut dyn Host,
    line: usize,
}

const BUILTINS: &[&str] = &[
    "walk", "nm_walk", "hypersleep", "sleep", "send", "sendinput", "sendevent", "sendplay", "sendtext", "abs", "ceil",
    "floor", "round", "sqrt", "max", "min", "mod", "exp", "log", "ln", "sin", "cos", "tan", "integer", "float",
    "number", "string", "strlen", "substr", "instr", "strreplace", "strlower", "strupper", "random", "isnumber",
    "isinteger", "isset", "dllcall", "exitapp", "keywait", "getkeystate", "setkeydelay", "tooltip", "msgbox",
    "coordmode", "detecthiddenwindows", "processsetpriority", "keyhistory", "listlines", "onexit",
    "outputdebug", "type", "array",
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
}

/// Every function a program calls that nobody defines.
pub fn unknown_calls(p: &Program, host: &dyn Host) -> Vec<String> {
    fn ex(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Call(n, a) => {
                out.push(n.to_ascii_lowercase());
                a.iter().for_each(|a| ex(&a.expr, out));
            }
            Expr::Array(a) => a.iter().for_each(|a| ex(&a.expr, out)),
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                ex(a, out);
                ex(b, out);
            }
            Expr::Unary(_, a) | Expr::Assign(_, _, a) => ex(a, out),
            Expr::Ref(_, Some(a)) => ex(a, out),
            Expr::Ternary(a, b, c) => {
                ex(a, out);
                ex(b, out);
                ex(c, out);
            }
            _ => {}
        }
    }
    fn st(b: &Block, out: &mut Vec<String>) {
        for s in b {
            match s {
                Stmt::Exprs(es, _) => es.iter().for_each(|e| ex(e, out)),
                Stmt::Command(n, a, _) => {
                    out.push(n.to_ascii_lowercase());
                    a.iter().flatten().for_each(|e| ex(e, out));
                }
                Stmt::If(c, t, e) => {
                    ex(c, out);
                    st(t, out);
                    if let Some(e) = e {
                        st(e, out);
                    }
                }
                Stmt::Loop(c, b) => {
                    if let Some(c) = c {
                        ex(c, out);
                    }
                    st(b, out);
                }
                Stmt::While(c, b) | Stmt::For(_, _, c, b) => {
                    ex(c, out);
                    st(b, out);
                }
                Stmt::Switch(c, cases, d) => {
                    ex(c, out);
                    for (v, b) in cases {
                        v.iter().for_each(|e| ex(e, out));
                        st(b, out);
                    }
                    if let Some(d) = d {
                        st(d, out);
                    }
                }
                Stmt::Return(Some(e)) => ex(e, out),
                Stmt::Block(b) => st(b, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    st(&p.body, &mut out);
    for f in p.funcs.values() {
        st(&f.body, &mut out);
    }
    out.sort();
    out.dedup();
    out.retain(|n| !is_builtin(n) && !p.funcs.contains_key(n) && !host.knows(n));
    out
}

fn filetime() -> i64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000
}

impl<'h> Interp<'h> {
    pub fn new(host: &'h mut dyn Host) -> Self {
        Interp { globals: HashMap::new(), locals: Vec::new(), funcs: HashMap::new(), index: Vec::new(), host, line: 0 }
    }

    pub fn set(&mut self, name: &str, v: Value) {
        self.globals.insert(name.to_ascii_lowercase(), v);
    }

    pub fn set_str(&mut self, name: &str, v: &str) {
        self.set(name, Value::Str(v.to_string()));
    }

    pub fn set_num(&mut self, name: &str, v: f64) {
        self.set(name, Value::from_f(v, true));
    }

    pub fn run(&mut self, p: &Program) -> Result<()> {
        for (k, f) in &p.funcs {
            self.funcs.insert(k.clone(), f.clone());
        }
        match self.block(&p.body) {
            Ok(_) => Ok(()),
            Err(e) if e.is::<ExitApp>() => Ok(()),
            Err(e) if e.is::<Interrupted>() => Err(e),
            Err(e) => Err(e.context(format!("script line {}", self.line))),
        }
    }

    fn get(&self, name: &str) -> Value {
        let l = name.to_ascii_lowercase();
        match l.as_str() {
            "a_index" => return Value::Int(*self.index.last().unwrap_or(&0)),
            "true" => return Value::Int(1),
            "false" => return Value::Int(0),
            "a_tickcount" => {
                let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                return Value::Int(d.as_millis() as i64);
            }
            "a_space" => return Value::Str(" ".into()),
            "a_tab" => return Value::Str("\t".into()),
            _ => {}
        }
        if let Some(scope) = self.locals.last() {
            if let Some(v) = scope.get(&l) {
                return v.clone();
            }
        }
        self.globals.get(&l).cloned().unwrap_or_default()
    }

    fn assign(&mut self, name: &str, v: Value) {
        let l = name.to_ascii_lowercase();
        if let Some(scope) = self.locals.last_mut() {
            if scope.contains_key(&l) || !self.globals.contains_key(&l) {
                scope.insert(l, v);
                return;
            }
        }
        self.globals.insert(l, v);
    }

    fn block(&mut self, b: &Block) -> Result<Flow> {
        for s in b {
            match self.stmt(s)? {
                Flow::Normal => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::Normal)
    }

    fn stmt(&mut self, s: &Stmt) -> Result<Flow> {
        self.host.tick()?;
        match s {
            Stmt::Exprs(es, line) => {
                self.line = *line;
                for e in es {
                    self.eval(e)?;
                }
            }
            Stmt::Command(name, args, line) => {
                self.line = *line;
                let mut vals = Vec::new();
                for a in args {
                    vals.push(match a {
                        Some(e) => self.eval(e)?,
                        None => Value::default(),
                    });
                }
                self.call(name, vals)?;
            }
            Stmt::If(c, t, e) => {
                if self.eval(c)?.truthy() {
                    return self.block(t);
                } else if let Some(e) = e {
                    return self.block(e);
                }
            }
            Stmt::Loop(count, body) => {
                let n = match count {
                    Some(c) => Some(self.eval(c)?.f().max(0.0) as i64),
                    None => None,
                };
                self.index.push(0);
                let r = (|| -> Result<Flow> {
                    let mut i = 0i64;
                    while n.map_or(true, |n| i < n) {
                        i += 1;
                        *self.index.last_mut().unwrap() = i;
                        match self.block(body)? {
                            Flow::Break => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                            _ => {}
                        }
                    }
                    Ok(Flow::Normal)
                })();
                self.index.pop();
                return r;
            }
            Stmt::While(c, body) => {
                self.index.push(0);
                let r = (|| -> Result<Flow> {
                    let mut i = 0i64;
                    loop {
                        i += 1;
                        *self.index.last_mut().unwrap() = i;
                        if !self.eval(c)?.truthy() {
                            break;
                        }
                        match self.block(body)? {
                            Flow::Break => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                            _ => {}
                        }
                    }
                    Ok(Flow::Normal)
                })();
                self.index.pop();
                return r;
            }
            Stmt::For(a, b, e, body) => {
                let coll = self.eval(e)?;
                let items: Vec<Value> = match &coll {
                    Value::Array(v) => v.borrow().clone(),
                    other => bail!("for-loop over non-array {other}"),
                };
                self.index.push(0);
                let mut flow = Flow::Normal;
                for (i, v) in items.into_iter().enumerate() {
                    *self.index.last_mut().unwrap() = i as i64 + 1;
                    match b {
                        Some(b) => {
                            self.assign(a, Value::Int(i as i64 + 1));
                            self.assign(b, v);
                        }
                        None => self.assign(a, v),
                    }
                    match self.block(body) {
                        Ok(Flow::Break) => break,
                        Ok(Flow::Return(v)) => {
                            flow = Flow::Return(v);
                            break;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            self.index.pop();
                            return Err(e);
                        }
                    }
                }
                self.index.pop();
                return Ok(flow);
            }
            Stmt::Switch(subject, cases, default) => {
                let v = self.eval(subject)?;
                for (vals, body) in cases {
                    for c in vals {
                        let cv = self.eval(c)?;
                        if loose_eq(&v, &cv) {
                            return self.block(body);
                        }
                    }
                }
                if let Some(d) = default {
                    return self.block(d);
                }
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
            Stmt::Return(e) => {
                let v = match e {
                    Some(e) => self.eval(e)?,
                    None => Value::default(),
                };
                return Ok(Flow::Return(v));
            }
            Stmt::Block(b) => return self.block(b),
        }
        Ok(Flow::Normal)
    }

    fn args(&mut self, args: &[Arg]) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for a in args {
            let v = self.eval(&a.expr)?;
            if a.spread {
                if let Value::Array(arr) = &v {
                    out.extend(arr.borrow().iter().cloned());
                    continue;
                }
            }
            out.push(v);
        }
        Ok(out)
    }

    pub fn eval(&mut self, e: &Expr) -> Result<Value> {
        Ok(match e {
            Expr::Num(n, f) => Value::from_f(*n, !*f),
            Expr::Str(s) => Value::Str(s.clone()),
            Expr::Var(n) => self.get(n),
            Expr::Array(items) => Value::Array(Rc::new(RefCell::new(self.args(items)?))),
            Expr::Call(name, args) => {
                if name.eq_ignore_ascii_case("isset") {
                    let set = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(v)) => {
                            let l = v.to_ascii_lowercase();
                            self.locals.last().map_or(false, |s| s.contains_key(&l)) || self.globals.contains_key(&l)
                        }
                        _ => true,
                    };
                    return Ok(Value::Int(set as i64));
                }
                let vals = self.args(args)?;
                self.call(name, vals)?
            }
            Expr::Index(a, i) => {
                let a = self.eval(a)?;
                let i = self.eval(i)?.f() as i64;
                match a {
                    Value::Array(v) => {
                        let v = v.borrow();
                        let idx = if i < 0 { v.len() as i64 + i } else { i - 1 };
                        v.get(idx as usize).cloned().ok_or_else(|| anyhow!("index {i} out of range"))?
                    }
                    Value::Str(s) => Value::Str(s.chars().nth((i - 1).max(0) as usize).map(String::from).unwrap_or_default()),
                    _ => bail!("cannot index value"),
                }
            }
            Expr::Unary(op, a) => {
                let v = self.eval(a)?;
                match *op {
                    "-" => Value::from_f(-v.f(), v.is_int()),
                    "!" => Value::Int(!v.truthy() as i64),
                    "~" => Value::Int(!(v.f() as i64)),
                    _ => unreachable!(),
                }
            }
            Expr::Binary(op, a, b) => self.binary(op, a, b)?,
            Expr::Ternary(c, a, b) => {
                if self.eval(c)?.truthy() {
                    self.eval(a)?
                } else {
                    self.eval(b)?
                }
            }
            Expr::Assign(name, op, rhs) => {
                let r = self.eval(rhs)?;
                let v = if *op == ":=" {
                    r
                } else {
                    let cur = self.get(name);
                    arith(&op[..op.len() - 1], &cur, &r)?
                };
                self.assign(name, v.clone());
                v
            }
            Expr::Ref(name, init) => {
                if let Some(init) = init {
                    let v = self.eval(init)?;
                    self.assign(name, v);
                }
                Value::Ref(name.clone())
            }
            Expr::IncDec(name, op, prefix) => {
                let cur = self.get(name);
                let n = Value::from_f(cur.f() + if *op == "++" { 1.0 } else { -1.0 }, cur.is_int() || cur.s().is_empty());
                self.assign(name, n.clone());
                if *prefix {
                    n
                } else {
                    cur
                }
            }
        })
    }

    fn binary(&mut self, op: &str, a: &Expr, b: &Expr) -> Result<Value> {
        match op {
            "&&" => {
                let l = self.eval(a)?;
                if !l.truthy() {
                    return Ok(l);
                }
                return self.eval(b);
            }
            "||" => {
                let l = self.eval(a)?;
                if l.truthy() {
                    return Ok(l);
                }
                return self.eval(b);
            }
            "," => {
                self.eval(a)?;
                return self.eval(b);
            }
            _ => {}
        }
        let l = self.eval(a)?;
        let r = self.eval(b)?;
        Ok(match op {
            "." => Value::Str(format!("{l}{r}")),
            "=" => Value::Int(loose_eq(&l, &r) as i64),
            "==" => Value::Int(match (l.num(), r.num()) {
                (Some(x), Some(y)) => x == y,
                _ => l.s() == r.s(),
            } as i64),
            "!=" | "<>" => Value::Int(!loose_eq(&l, &r) as i64),
            "!==" => Value::Int((l.s() != r.s()) as i64),
            "<" | ">" | "<=" | ">=" => {
                let ord = match (l.num(), r.num()) {
                    (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                    _ => l.s().to_ascii_lowercase().cmp(&r.s().to_ascii_lowercase()),
                };
                use std::cmp::Ordering::*;
                Value::Int(match op {
                    "<" => ord == Less,
                    ">" => ord == Greater,
                    "<=" => ord != Greater,
                    _ => ord != Less,
                } as i64)
            }
            "~=" => Value::Int(l.s().to_ascii_lowercase().contains(&r.s().to_ascii_lowercase()) as i64),
            _ => arith(op, &l, &r)?,
        })
    }

    pub fn call(&mut self, name: &str, args: Vec<Value>) -> Result<Value> {
        let l = name.to_ascii_lowercase();
        if let Some(f) = self.funcs.get(&l).cloned() {
            return self.call_user(&f, args);
        }
        let a = |i: usize| args.get(i).cloned().unwrap_or_default();
        let n = |i: usize| args.get(i).map(|v| v.f()).unwrap_or(0.0);
        let int = |x: f64| Value::from_f(x, true);
        Ok(match l.as_str() {
            "walk" => {
                self.host.walk(n(0), n(1))?;
                Value::default()
            }
            "nm_walk" => {
                let k1 = a(0 + 1).s();
                let k2 = a(2);
                let k2 = if k2.truthy() { Some(k2.s()) } else { None };
                let mut down = format!("{{{k1} down}}");
                let mut up = format!("{{{k1} up}}");
                if let Some(k2) = &k2 {
                    down.push_str(&format!("{{{k2} down}}"));
                    up.push_str(&format!("{{{k2} up}}"));
                }
                self.host.send(&down)?;
                let r = self.host.walk(n(0), 0.0);
                self.host.send(&up)?;
                r?;
                Value::default()
            }
            "hypersleep" | "sleep" => {
                self.host.sleep(n(0))?;
                Value::default()
            }
            "send" | "sendinput" | "sendevent" | "sendplay" => {
                self.host.send(&a(0).s())?;
                Value::default()
            }
            "sendtext" => {
                let t: String = a(0).s().chars().flat_map(|c| if "{}^+!#".contains(c) { vec!['{', c, '}'] } else { vec![c] }).collect();
                self.host.send(&t)?;
                Value::default()
            }
            "abs" => Value::from_f(n(0).abs(), a(0).is_int()),
            "ceil" => int(n(0).ceil()),
            "floor" => int(n(0).floor()),
            "round" => {
                let p = 10f64.powi(n(1) as i32);
                if n(1) > 0.0 {
                    Value::Float((n(0) * p).round() / p)
                } else {
                    int((n(0) * p).round() / p)
                }
            }
            "sqrt" => Value::Float(n(0).sqrt()),
            "exp" => Value::Float(n(0).exp()),
            "log" => Value::Float(n(0).log10()),
            "ln" => Value::Float(n(0).ln()),
            "sin" => Value::Float(n(0).sin()),
            "cos" => Value::Float(n(0).cos()),
            "tan" => Value::Float(n(0).tan()),
            "max" | "min" => {
                let mut best: Option<Value> = None;
                for v in &args {
                    best = Some(match best {
                        None => v.clone(),
                        Some(b) => {
                            if (l == "max") == (v.f() > b.f()) {
                                v.clone()
                            } else {
                                b
                            }
                        }
                    });
                }
                best.unwrap_or_default()
            }
            "mod" => {
                if a(0).is_int() && a(1).is_int() {
                    let d = n(1) as i64;
                    if d == 0 {
                        bail!("Mod by zero");
                    }
                    Value::Int((n(0) as i64) % d)
                } else {
                    Value::Float(n(0) % n(1))
                }
            }
            "integer" => Value::Int(n(0) as i64),
            "float" => Value::Float(n(0)),
            "number" => Value::from_f(n(0), a(0).is_int()),
            "string" => Value::Str(a(0).s()),
            "strlen" => Value::Int(a(0).s().chars().count() as i64),
            "strlower" => Value::Str(a(0).s().to_lowercase()),
            "strupper" => Value::Str(a(0).s().to_uppercase()),
            "substr" => {
                let s: Vec<char> = a(0).s().chars().collect();
                let start = n(1) as i64;
                let start = if start < 1 { (s.len() as i64 + start).max(0) } else { start - 1 } as usize;
                let len = if args.len() > 2 && !a(2).s().is_empty() { n(2) as i64 } else { i64::MAX };
                let end = if len < 0 { (s.len() as i64 + len).max(start as i64) as usize } else { start.saturating_add(len as usize).min(s.len()) };
                Value::Str(s.get(start.min(s.len())..end.max(start.min(s.len()))).map(|c| c.iter().collect()).unwrap_or_default())
            }
            "instr" => {
                let h = a(0).s().to_ascii_lowercase();
                let nd = a(1).s().to_ascii_lowercase();
                Value::Int(h.find(&nd).map(|p| h[..p].chars().count() as i64 + 1).unwrap_or(0))
            }
            "strreplace" => Value::Str(a(0).s().replace(&a(1).s(), &a(2).s())),
            "random" => {
                let (lo, hi) = if args.len() >= 2 { (n(0), n(1)) } else { (0.0, if args.is_empty() { 1.0 } else { n(0) }) };
                let seed = filetime() as u64;
                let r = (seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) >> 33) as f64 / (1u64 << 31) as f64;
                if a(0).is_int() && a(1).is_int() {
                    Value::Int((lo + (r * (hi - lo + 1.0)).floor()) as i64)
                } else {
                    Value::Float(lo + r * (hi - lo))
                }
            }
            "isnumber" => Value::Int(a(0).num().is_some() as i64),
            "isinteger" => Value::Int(a(0).is_int() as i64),
            "type" => Value::Str(
                match a(0) {
                    Value::Int(_) => "Integer",
                    Value::Float(_) => "Float",
                    Value::Str(_) => "String",
                    Value::Array(_) => "Array",
                    Value::Ref(_) => "VarRef",
                }
                .into(),
            ),
            "array" => Value::Array(Rc::new(RefCell::new(args.clone()))),
            "dllcall" => {
                let f = a(0).s().to_ascii_lowercase();
                if f.ends_with("getsystemtimeasfiletime") {
                    if let Some(Value::Ref(var)) = args.iter().find(|v| matches!(v, Value::Ref(_))) {
                        self.assign(var, Value::Int(filetime()));
                    }
                } else if f.ends_with("sleep") {
                    self.host.sleep(n(2))?;
                } else if f.ends_with("queryperformancecounter") || f.ends_with("queryperformancefrequency") {
                    if let Some(Value::Ref(var)) = args.iter().find(|v| matches!(v, Value::Ref(_))) {
                        let v = if f.ends_with("frequency") { 10_000_000 } else { filetime() };
                        self.assign(var, Value::Int(v));
                    }
                } else {
                    bail!("DllCall({}) is Windows-only and not supported", a(0));
                }
                Value::default()
            }
            "exitapp" => return Err(anyhow::Error::new(ExitApp)),
            "getkeystate" => Value::Int(0),
            "keywait" | "setkeydelay" | "tooltip" | "msgbox" | "coordmode" | "detecthiddenwindows"
            | "processsetpriority" | "keyhistory" | "listlines" | "onexit" | "outputdebug" => {
                if l == "msgbox" || l == "tooltip" {
                    log::info!("script: {}", a(0));
                }
                Value::default()
            }
            _ => match self.host.call(&l, &args)? {
                Some(v) => v,
                None => bail!("unknown function {name}()"),
            },
        })
    }

    fn call_user(&mut self, f: &Func, args: Vec<Value>) -> Result<Value> {
        let mut scope = HashMap::new();
        let mut it = args.into_iter();
        let n = f.params.len();
        for (i, (p, default)) in f.params.iter().enumerate() {
            if f.variadic && i == n - 1 {
                let rest: Vec<Value> = it.by_ref().collect();
                scope.insert(p.to_ascii_lowercase(), Value::Array(Rc::new(RefCell::new(rest))));
                break;
            }
            let v = match it.next() {
                Some(v) => v,
                None => match default {
                    Some(d) => self.eval(d)?,
                    None => Value::default(),
                },
            };
            scope.insert(p.to_ascii_lowercase(), v);
        }
        self.locals.push(scope);
        let saved = std::mem::take(&mut self.index);
        let r = self.block(&f.body);
        self.index = saved;
        self.locals.pop();
        Ok(match r? {
            Flow::Return(v) => v,
            _ => Value::default(),
        })
    }
}

#[derive(Debug)]
struct ExitApp;
impl fmt::Display for ExitApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExitApp")
    }
}
impl std::error::Error for ExitApp {}

fn loose_eq(a: &Value, b: &Value) -> bool {
    match (a.num(), b.num()) {
        (Some(x), Some(y)) => x == y,
        _ => a.s().eq_ignore_ascii_case(&b.s()),
    }
}

fn arith(op: &str, l: &Value, r: &Value) -> Result<Value> {
    if op == "." {
        return Ok(Value::Str(format!("{l}{r}")));
    }
    let (x, y) = (l.f(), r.f());
    let ints = l.is_int() && r.is_int();
    Ok(match op {
        "+" => Value::from_f(x + y, ints),
        "-" => Value::from_f(x - y, ints),
        "*" => Value::from_f(x * y, ints),
        "/" => {
            if y == 0.0 {
                bail!("division by zero");
            }
            Value::Float(x / y)
        }
        "//" => {
            if y == 0.0 {
                bail!("division by zero");
            }
            Value::from_f((x / y).floor(), ints)
        }
        "**" => Value::from_f(x.powf(y), ints && y >= 0.0),
        "&" => Value::Int(x as i64 & y as i64),
        "|" => Value::Int(x as i64 | y as i64),
        "^" => Value::Int(x as i64 ^ y as i64),
        "<<" => Value::Int((x as i64) << (y as i64)),
        ">>" => Value::Int((x as i64) >> (y as i64)),
        _ => bail!("unsupported operator {op}"),
    })
}

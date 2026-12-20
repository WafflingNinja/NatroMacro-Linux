//! A small AutoHotkey v2 interpreter: enough of the language to run the
//! upstream Natro paths/*.ahk and patterns/*.ahk files unmodified, plus
//! user-made patterns in the same format.

pub mod interp;
pub mod lexer;
pub mod parser;
pub mod send;

pub use interp::{Host, Interp, Interrupted, Value};
pub use parser::Program;

use anyhow::{Context, Result};
use std::rc::Rc;

pub fn compile(src: &str) -> Result<Rc<Program>> {
    let toks = lexer::lex(src)?;
    Ok(Rc::new(parser::parse(toks)?))
}

pub fn compile_named(name: &str, src: &str) -> Result<Rc<Program>> {
    compile(src).with_context(|| format!("parsing {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vision::{PATHS, PATTERNS};
    use anyhow::Result;

    #[derive(Default)]
    pub struct Mock {
        pub sent: Vec<String>,
        pub walked: f64,
        pub slept: f64,
        pub calls: Vec<String>,
        pub budget: usize,
    }

    impl Host for Mock {
        fn send(&mut self, k: &str) -> Result<()> {
            self.sent.push(k.to_string());
            send::parse_send(k)?;
            Ok(())
        }
        fn walk(&mut self, t: f64, _: f64) -> Result<()> {
            assert!(t.is_finite() && t >= 0.0, "bad walk {t}");
            self.walked += t;
            Ok(())
        }
        fn sleep(&mut self, ms: f64) -> Result<()> {
            self.slept += ms;
            Ok(())
        }
        fn tick(&mut self) -> Result<()> {
            self.budget += 1;
            anyhow::ensure!(self.budget < 200_000, "runaway script");
            Ok(())
        }
        fn call(&mut self, name: &str, _: &[Value]) -> Result<Option<Value>> {
            self.calls.push(name.to_string());
            Ok(matches!(name, "nm_gotoramp" | "nm_gotocannon" | "nm_reset" | "click" | "mousemove" | "nm_camerarotation")
                .then(Value::default))
        }
        fn knows(&self, name: &str) -> bool {
            matches!(name, "nm_gotoramp" | "nm_gotocannon" | "nm_reset" | "click" | "mousemove" | "nm_camerarotation")
        }
    }

    fn setup(i: &mut Interp, hive: i64, method: &str) {
        for (k, v) in [
            ("FwdKey", "sc011"), ("LeftKey", "sc01e"), ("BackKey", "sc01f"), ("RightKey", "sc020"),
            ("TCFBKey", "sc011"), ("AFCFBKey", "sc01f"), ("TCLRKey", "sc01e"), ("AFCLRKey", "sc020"),
            ("RotLeft", "sc033"), ("RotRight", "sc034"), ("RotUp", "sc149"), ("RotDown", "sc151"),
            ("ZoomIn", "sc017"), ("ZoomOut", "sc018"), ("SC_E", "sc012"), ("SC_R", "sc013"), ("SC_L", "sc026"),
            ("SC_Esc", "sc001"), ("SC_Enter", "sc01c"), ("SC_LShift", "sc02a"), ("SC_Space", "sc039"), ("SC_1", "sc002"),
            ("MoveMethod", method),
        ] {
            i.set_str(k, v);
        }
        i.set_num("HiveSlot", hive as f64);
        i.set_num("HiveBees", 50.0);
        i.set_num("KeyDelay", 20.0);
        i.set_num("size", 1.0);
        i.set_num("reps", 3.0);
        i.set_num("facingcorner", 0.0);
    }

    #[test]
    fn every_upstream_path_and_pattern_runs() {
        let mut failures = Vec::new();
        for (name, src) in PATHS.iter().chain(PATTERNS.iter()) {
            let prog = match compile_named(name, src) {
                Ok(p) => p,
                Err(e) => {
                    failures.push(format!("{name}: {e:#}"));
                    continue;
                }
            };
            let unknown = interp::unknown_calls(&prog, &Mock::default());
            if !unknown.is_empty() {
                failures.push(format!("{name}: unknown functions {unknown:?}"));
            }
            for (hive, method) in [(1, "Cannon"), (3, "Walk"), (6, "walk")] {
                let mut m = Mock::default();
                let r = {
                    let mut i = Interp::new(&mut m);
                    setup(&mut i, hive, method);
                    i.run(&prog)
                };
                if let Err(e) = r {
                    failures.push(format!("{name} (hive {hive}, {method}): {e:#}"));
                } else if m.walked == 0.0 && m.slept == 0.0 && m.sent.is_empty() {
                    failures.push(format!("{name}: did nothing"));
                }
            }
        }
        assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
        assert_eq!(PATHS.len(), 91);
        assert_eq!(PATTERNS.len(), 12);
    }

    #[test]
    fn expression_semantics() {
        let src = r#"
x := 5
y := x * 2 + 1
s := "a" x "b"
loop 3 {
    t .= A_Index
}
if (y = 11 && s = "A5B")
    ok := 1
else
    ok := 0
switch x {
    case 1, 2: z := "low"
    case 5:
        z := "five"
    default: z := "other"
}
f(a, b := 10) {
    return a + b
}
r := f(1)
arr := [1, [2, 3]]
for v in arr
    cnt := A_Index
q := Sqrt( ( ( 8 * 1 ) ** 2 ) + ( ( 8 * 1 ) ** 2 ) )
tern := x > 3 ? "big" : "small"
"#;
        let prog = compile(src).unwrap();
        let mut m = Mock::default();
        let mut i = Interp::new(&mut m);
        i.run(&prog).unwrap();
        let g = |k: &str| i.globals.get(k).cloned().unwrap_or_default().s();
        assert_eq!(g("y"), "11");
        assert_eq!(g("s"), "a5b");
        assert_eq!(g("t"), "123");
        assert_eq!(g("ok"), "1");
        assert_eq!(g("z"), "five");
        assert_eq!(g("r"), "11");
        assert_eq!(g("tern"), "big");
        assert!((i.globals["q"].f() - 128f64.sqrt()).abs() < 1e-9);
    }
}

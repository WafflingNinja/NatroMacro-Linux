// Embeds assets/bitmaps/*.png, paths/*.ahk, patterns/*.ahk and data/* into the
// binary so `natro` is a single self-contained executable.
use std::{env, fs, path::Path};

fn list(dir: &str, ext: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("reading {dir}: {e}"))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == ext).unwrap_or(false))
        .map(|p| {
            let stem = p.file_stem().unwrap().to_string_lossy().to_string();
            let abs = fs::canonicalize(&p).unwrap().to_string_lossy().to_string();
            (stem, abs)
        })
        .collect();
    v.sort();
    v
}

fn emit(out: &mut String, name: &str, items: &[(String, String)], bytes: bool) {
    let ty = if bytes { "&[u8]" } else { "&str" };
    let mac = if bytes { "include_bytes!" } else { "include_str!" };
    out.push_str(&format!("pub static {name}: &[(&str, {ty})] = &[\n"));
    for (k, p) in items {
        out.push_str(&format!("    ({k:?}, {mac}({p:?})),\n"));
    }
    out.push_str("];\n");
}

fn main() {
    let mut out = String::new();
    emit(&mut out, "BITMAPS", &list("assets/bitmaps", "png"), true);
    emit(&mut out, "PATHS", &list("paths", "ahk"), false);
    emit(&mut out, "PATTERNS", &list("patterns", "ahk"), false);
    let fd = fs::canonicalize("data/field_defaults.toml").unwrap();
    out.push_str(&format!(
        "pub static FIELD_DEFAULTS: &str = include_str!({:?});\n",
        fd.to_string_lossy()
    ));
    let dest = Path::new(&env::var("OUT_DIR").unwrap()).join("embedded.rs");
    fs::write(dest, out).unwrap();
    for d in ["assets/bitmaps", "paths", "patterns", "data"] {
        println!("cargo:rerun-if-changed={d}");
    }
}

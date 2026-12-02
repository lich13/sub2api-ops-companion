use std::{env, fs, path::Path};

/// Strip insignificant whitespace from a UTF-8 JSON payload without altering
/// string literals or requiring external build dependencies.
fn minify_json(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in src.chars() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if !ch.is_ascii_whitespace() {
            out.push(ch);
        }
    }
    out
}

fn main() {
    let source = Path::new("../src/account_creation_fields.json");
    println!("cargo:rerun-if-changed={}", source.display());
    let raw = fs::read_to_string(source).expect("read account_creation_fields.json");
    let minified = minify_json(&raw);
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    fs::write(Path::new(&out_dir).join("account_creation_fields.min.json"), minified)
        .expect("write account_creation_fields.min.json");
}

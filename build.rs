//! Embeds the bundled Agent Skills: every file under `skills/` becomes a
//! `(relative path, bytes)` entry in `$OUT_DIR/bundled_skills.rs`, which
//! `src/skills/bundled.rs` includes. Validation happens in the library (and
//! in `tests/skills.rs`), not here.
//!
//! Hidden entries (names starting with `.`, e.g. `.DS_Store`) are skipped.
//! Symlinks and non-UTF-8 names fail the build.

use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.join("skills");
    // A directory path makes Cargo rerun this script when anything below it
    // is added, removed or modified.
    println!("cargo:rerun-if-changed=skills");

    let mut files = Vec::new();
    if root.is_dir() {
        collect(&root, "", &mut files);
    }
    files.sort();

    let mut out = String::from("&[\n");
    for (relative, absolute) in &files {
        out.push_str(&format!(
            "    ({relative:?}, include_bytes!({absolute:?}) as &[u8]),\n"
        ));
    }
    out.push_str("]\n");

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("bundled_skills.rs"), out).expect("write bundled_skills.rs");
}

/// Every regular file below `dir`, as (`/`-separated path relative to
/// `skills/`, absolute path).
fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, String)>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
        let name = entry.file_name();
        let name = name
            .to_str()
            .unwrap_or_else(|| panic!("non-UTF-8 file name in {}", dir.display()));
        if name.starts_with('.') {
            continue;
        }
        let relative = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let kind = entry
            .file_type()
            .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
        if kind.is_dir() {
            collect(&path, &relative, files);
        } else if kind.is_file() {
            let absolute = path
                .to_str()
                .unwrap_or_else(|| panic!("non-UTF-8 path {}", path.display()))
                .to_string();
            files.push((relative, absolute));
        } else {
            panic!(
                "skills/{relative}: only regular files and directories are allowed (no symlinks)"
            );
        }
    }
}

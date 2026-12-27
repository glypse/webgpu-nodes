//! Writes the standard library's compact form (`src/library_format.rs`) from `src/library/*.json`
//! into `OUT_DIR`, where `library.rs` embeds it: the JSON files stay the source.

use std::fs;
use std::path::PathBuf;

#[path = "src/library_encode.rs"]
mod library_encode;
#[path = "src/library_format.rs"]
#[allow(
    dead_code,
    reason = "the library reads what this writes with more of it"
)]
mod library_format;

use library_encode::{SourceFile, encode};

/// The library's file ids, as `library.rs` lists them in `IDS`.
fn ids(source: &str) -> Vec<&str> {
    let list = source
        .split_once("const IDS")
        .and_then(|(_, rest)| rest.split_once("];"))
        .map_or("", |(list, _)| list);
    list.split('"').skip(1).step_by(2).collect()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/library");
    println!("cargo:rerun-if-changed=src/library.rs");
    println!("cargo:rerun-if-changed=src/library_encode.rs");
    println!("cargo:rerun-if-changed=src/library_format.rs");
    let root =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"));
    let source = fs::read_to_string(root.join("src/library.rs")).expect("library.rs is readable");
    let ids = ids(&source);
    assert!(!ids.is_empty(), "library.rs lists no library files");
    let values: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| {
            let path = root.join(format!("src/library/{id}.json"));
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{} isn't readable: {e}", path.display()));
            serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("{} isn't JSON: {e}", path.display()))
        })
        .collect();
    let files: Vec<SourceFile> = ids
        .iter()
        .zip(&values)
        .map(|(id, value)| SourceFile { id, value })
        .collect();
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets the output dir"));
    fs::write(out.join("library.bin"), encode(&files)).expect("library.bin is writable");
}

//! The WGSL each library group compiles to, for each case of its enum values
//! and type variables, against the recorded goldens in `tests/wgsl/`.
//!
//! A golden holds a hash and length per pass of each case: the programs run to
//! hundreds of kilobytes per group, too large to keep as text. Identifiers
//! derived from node ids are numbered by first appearance, so renaming nodes
//! alone doesn't move a golden. `UPDATE_WGSL=1` rewrites the goldens and keeps
//! the normalised text in the test's temporary directory; a later failing run
//! prints the diff against that text.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;

use stdlib::build::BuiltGroup;
use stdlib::{source, validate};

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/wgsl")
}

fn text_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wgsl")
}

#[test]
fn library_groups_compile_to_their_goldens() {
    let built = source::build_all().expect("the sources build");
    let update = std::env::var_os("UPDATE_WGSL").is_some();
    fs::create_dir_all(golden_dir()).expect("the golden directory");
    fs::create_dir_all(text_dir()).expect("the text directory");
    let mut moved = Vec::new();
    let mut problems = Vec::new();
    let mut total_bytes = 0;
    let targets: Vec<&BuiltGroup> = built.iter().collect();
    let all_cases = validate::cases_of_all(&built, &targets);
    let normals = normalise_all(&all_cases);
    for (group, cases) in built.iter().zip(&all_cases) {
        let id = &group.id;
        let (golden, bytes) = golden_of(cases, &normals);
        problems.extend(cases.iter().flat_map(validate::Case::problems));
        total_bytes += bytes;
        let path = golden_dir().join(format!("{id}.golden"));
        let text_path = text_dir().join(format!("{id}.wgsl"));
        if update {
            fs::write(&path, &golden).expect("the golden writes");
            fs::write(&text_path, text_of(cases, &normals)).expect("the text writes");
            continue;
        }
        if fs::read_to_string(&path).ok().as_deref() == Some(golden.as_str()) {
            continue;
        }
        moved.push(id.clone());
        println!("== {id}: WGSL differs from its golden");
        let text = text_of(cases, &normals);
        let recorded = fs::read_to_string(&text_path).ok();
        match recorded {
            Some(previous) => print_diff(&previous, &text),
            None => println!("no recorded text to diff against"),
        }
        fs::write(text_dir().join(format!("{id}.new.wgsl")), &text).expect("the new text writes");
    }
    println!(
        "{} groups, {total_bytes} bytes of normalised WGSL, {} distinct passes",
        built.len(),
        normals.len()
    );
    assert!(
        problems.is_empty(),
        "{} problems in the WGSL:\n{}",
        problems.len(),
        problems.join("\n\n")
    );
    assert!(
        moved.is_empty(),
        "{} groups differ from their goldens: {moved:?}. Review the diff; if it is intended, run with UPDATE_WGSL=1",
        moved.len()
    );
}

/// A pass normalised, and its hash.
struct Normal {
    text: String,
    hash: u64,
}

/// Each distinct pass of the cases, by its code.
type Normals = HashMap<Arc<str>, Normal>;

fn normalise_all(cases: &[Vec<validate::Case>]) -> Normals {
    let mut codes: Vec<Arc<str>> = cases
        .iter()
        .flatten()
        .filter_map(|case| case.passes.as_ref().ok())
        .flatten()
        .map(|pass| pass.code.clone())
        .collect();
    codes.sort_unstable();
    codes.dedup();
    let workers = thread::available_parallelism().map_or(1, usize::from);
    let codes = &codes;
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|worker| {
                scope.spawn(move || {
                    let own = codes.iter().skip(worker).step_by(workers);
                    own.map(|code| {
                        let text = normalise(code);
                        let hash = fnv1a(&text);
                        (code.clone(), Normal { text, hash })
                    })
                    .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("the passes normalise"))
            .collect()
    })
}

/// A group's golden, and the bytes of WGSL it stands for.
fn golden_of(cases: &[validate::Case], normals: &Normals) -> (String, usize) {
    let mut golden = String::new();
    let mut bytes = 0;
    for case in cases {
        let _ = writeln!(golden, "case {}", case.context);
        match &case.passes {
            Ok(passes) => {
                for (i, pass) in passes.iter().enumerate() {
                    let Normal { text, hash } = &normals[&pass.code];
                    bytes += text.len();
                    let _ = writeln!(golden, "pass {i} {hash:016x} {}", text.len());
                }
            }
            Err(e) => {
                let _ = writeln!(golden, "error {e}");
            }
        }
    }
    (golden, bytes)
}

fn text_of(cases: &[validate::Case], normals: &Normals) -> String {
    let mut text = String::new();
    for case in cases {
        let _ = writeln!(text, "// case: {}", case.context);
        match &case.passes {
            Ok(passes) => {
                for (i, pass) in passes.iter().enumerate() {
                    let _ = writeln!(text, "// pass {i}");
                    text.push_str(&normals[&pass.code].text);
                }
            }
            Err(e) => {
                let _ = writeln!(text, "// error: {e}");
            }
        }
    }
    text
}

/// Numbers the node-id identifiers of `code` (`name_<uuid with underscores>`)
/// by first appearance, and drops the `build` prefix and version hash from
/// the names of group functions, which follow the group's reference.
fn normalise(code: &str) -> String {
    let mut lines = Vec::new();
    for line in code.lines() {
        lines.push(
            if line.contains("group_h_") || line.contains("GroupOutputs_h_") {
                group_names(line)
            } else {
                line.to_owned()
            },
        );
    }
    let mut joined = lines.join("\n");
    if code.ends_with('\n') {
        joined.push('\n');
    }
    number_uuids(&joined)
}

/// The line with each group function's name stripped of `build_` and of its
/// 16-digit version hash.
fn group_names(line: &str) -> String {
    let line = line.replace("h_build_", "h_");
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        let hash_end = i + 17;
        let is_hash = bytes[i] == b'_'
            && hash_end <= bytes.len()
            && bytes[i + 1..hash_end]
                .iter()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && bytes
                .get(hash_end)
                .is_none_or(|b| !b.is_ascii_alphanumeric());
        if is_hash {
            i = hash_end;
        } else {
            out.push(char::from(bytes[i]));
            i += 1;
        }
    }
    out
}

fn number_uuids(code: &str) -> String {
    const UUID_LEN: usize = 36;
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len());
    let mut names: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if i + UUID_LEN <= bytes.len() && bytes[i + 8] == b'_' && is_uuid(&code[i..i + UUID_LEN]) {
            let uuid = &code[i..i + UUID_LEN];
            let index = match names.iter().position(|n| n == uuid) {
                Some(index) => index,
                None => {
                    names.push(uuid.to_owned());
                    names.len() - 1
                }
            };
            let _ = write!(out, "#{index}");
            i += UUID_LEN;
        } else {
            let ch = code[i..].chars().next().unwrap_or_default();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn is_uuid(s: &str) -> bool {
    let groups = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = s.split('_').collect();
    parts.len() == groups.len()
        && parts.iter().zip(groups).all(|(p, n)| {
            p.len() == n
                && p.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
}

/// FNV-1a, 64 bits: stable across toolchains, unlike `DefaultHasher`.
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Prints `diff -u` of the previous normalised text against the new one.
fn print_diff(previous: &str, new: &str) {
    let dir = text_dir();
    let old_path: &Path = &dir.join("previous.tmp");
    let new_path: &Path = &dir.join("current.tmp");
    fs::write(old_path, previous).expect("the previous text writes");
    fs::write(new_path, new).expect("the current text writes");
    match Command::new("diff")
        .arg("-u")
        .arg(old_path)
        .arg(new_path)
        .output()
    {
        Ok(output) => println!("{}", String::from_utf8_lossy(&output.stdout)),
        Err(e) => println!("diff failed: {e}"),
    }
}

//! Runs every fixture: `fixtures/ok/*.wgn` must parse to the AST in its `.ast`
//! file and give the notes in its `.notes` file, `fixtures/ok-lower/*.wgn` must
//! build with the notes in its `.notes` file, and `fixtures/err/*.wgn` must fail
//! with exactly the lines in its `.err` file. `UPDATE_FIXTURES=1 cargo test` rewrites the expected files.

use std::fs;
use std::path::{Path, PathBuf};

use group_text::{Note, parse};

fn fixture_inputs(kind: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(kind);
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "wgn"))
        .collect();
    paths.sort();
    paths
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .expect("fixture file name")
        .to_string_lossy()
        .into_owned()
}

/// Compares `actual` with the `.ext` file beside the fixture. An empty notes
/// file is not written, so a fixture without notes has none.
fn check_expected(path: &Path, ext: &str, actual: &str, update: bool, failures: &mut Vec<String>) {
    let expected_path = path.with_extension(ext);
    if update {
        if actual.is_empty() && ext == "notes" {
            let _ = fs::remove_file(&expected_path);
        } else {
            fs::write(&expected_path, actual).expect("write expected output");
        }
        return;
    }
    let expected = fs::read_to_string(&expected_path).unwrap_or_default();
    if expected != actual {
        failures.push(format!(
            "{}: {ext} differ\n--- expected\n{expected}--- actual\n{actual}",
            name_of(path)
        ));
    }
}

fn notes_text(notes: &[Note]) -> String {
    notes.iter().map(|n| format!("{n}\n")).collect()
}

#[test]
fn ok_fixtures_parse_to_their_ast_and_notes() {
    let update = std::env::var_os("UPDATE_FIXTURES").is_some();
    let inputs = fixture_inputs("ok");
    assert!(!inputs.is_empty(), "no ok fixtures found");
    let mut failures = Vec::new();
    for path in &inputs {
        let source = fs::read_to_string(path).expect("read fixture");
        let file = match parse(&source) {
            Ok(file) => file,
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                failures.push(format!(
                    "{}: unexpected errors\n{}",
                    name_of(path),
                    lines.join("\n")
                ));
                continue;
            }
        };
        check_expected(
            path,
            "ast",
            &crate::support::dump(&file),
            update,
            &mut failures,
        );
        check_expected(
            path,
            "notes",
            &notes_text(&file.notes),
            update,
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

/// Fixtures that parse and lower: the notes their build gives.
#[test]
fn ok_lower_fixtures_build_with_their_notes() {
    let update = std::env::var_os("UPDATE_FIXTURES").is_some();
    let inputs = fixture_inputs("ok-lower");
    assert!(!inputs.is_empty(), "no ok-lower fixtures found");
    let mut failures = Vec::new();
    for path in &inputs {
        let source = fs::read_to_string(path).expect("read fixture");
        match group_text::build(&source) {
            Ok(built) => {
                check_expected(
                    path,
                    "notes",
                    &notes_text(&built.notes),
                    update,
                    &mut failures,
                );
            }
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                failures.push(format!(
                    "{}: unexpected errors\n{}",
                    name_of(path),
                    lines.join("\n")
                ));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

/// Fixtures of errors the lowering finds: their groups are built, not parsed.
#[test]
fn err_lower_fixtures_report_their_errors() {
    let update = std::env::var_os("UPDATE_FIXTURES").is_some();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/err-lower");
    let mut inputs: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "wgn"))
        .collect();
    inputs.sort();
    assert!(!inputs.is_empty(), "no err-lower fixtures found");
    let mut failures = Vec::new();
    for path in &inputs {
        let source = fs::read_to_string(path).expect("read fixture");
        let actual = match group_text::build(&source) {
            Ok(_) => {
                failures.push(format!("{}: built without errors", name_of(path)));
                continue;
            }
            Err(errors) => errors.iter().map(|e| format!("{e}\n")).collect::<String>(),
        };
        let expected_path = path.with_extension("err");
        if update {
            fs::write(&expected_path, &actual).expect("write expected errors");
            continue;
        }
        let expected = fs::read_to_string(&expected_path).unwrap_or_default();
        if expected != actual {
            failures.push(format!(
                "{}: errors differ\n--- expected\n{expected}--- actual\n{actual}",
                name_of(path)
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

#[test]
fn err_fixtures_report_their_errors() {
    let update = std::env::var_os("UPDATE_FIXTURES").is_some();
    let inputs = fixture_inputs("err");
    assert!(!inputs.is_empty(), "no err fixtures found");
    let mut failures = Vec::new();
    for path in &inputs {
        let source = fs::read_to_string(path).expect("read fixture");
        let actual = match parse(&source) {
            Ok(_) => {
                failures.push(format!("{}: parsed without errors", name_of(path)));
                continue;
            }
            Err(errors) => {
                let mut text = String::new();
                for e in &errors {
                    text.push_str(&e.to_string());
                    text.push('\n');
                }
                text
            }
        };
        let expected_path = path.with_extension("err");
        if update {
            fs::write(&expected_path, &actual).expect("write expected errors");
            continue;
        }
        let expected = fs::read_to_string(&expected_path).unwrap_or_default();
        if expected != actual {
            failures.push(format!(
                "{}: errors differ\n--- expected\n{expected}--- actual\n{actual}",
                name_of(path)
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

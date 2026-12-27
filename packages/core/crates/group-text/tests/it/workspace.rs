//! Workspace features across files: a group defined in one file and called from another.

use std::collections::BTreeMap;

use group_text::analysis::position::LineIndex;
use group_text::analysis::{RenameError, Severity};
use group_text::ast::Pos;
use group_text::error::TextEdit;
use group_text::workspace::Workspace;

const LIB: &str = "group my-scale \"Scale\" {\n  in v: f32\n  out w = v * 2\n}\n";
const MAIN: &str = "group main-group {\n  in x: f32\n  out y = my_scale(x)\n}\n";

fn at(text: &str, needle: &str) -> Pos {
    LineIndex::new(text).pos(text.find(needle).expect("the needle is in the text"))
}

fn apply(text: &str, edits: &[TextEdit]) -> String {
    let index = LineIndex::new(text);
    let mut sorted = edits.to_vec();
    sorted.sort_by_key(|e| std::cmp::Reverse((e.start.line, e.start.column)));
    let mut out = text.to_owned();
    for edit in sorted {
        let (start, end) = (index.offset(edit.start), index.offset(edit.end));
        out = format!("{}{}{}", &out[..start], edit.text, &out[end..]);
    }
    out
}

fn two_files() -> Workspace {
    let mut workspace = Workspace::new();
    workspace.set("lib.wgn", LIB);
    workspace.set("main.wgn", MAIN);
    workspace
}

#[test]
fn a_call_in_another_file_builds_and_resolves_to_the_definition() {
    let workspace = two_files();
    assert!(
        workspace
            .analysis("main.wgn")
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let found = workspace
        .definition("main.wgn", at(MAIN, "my_scale(x)"))
        .expect("the group's definition");
    assert_eq!(found.path, "lib.wgn");
    assert_eq!(found.span.start, at(LIB, "my-scale"));
}

#[test]
fn hover_on_a_call_shows_the_group_signature_from_its_file() {
    let workspace = two_files();
    let hover = workspace
        .hover("main.wgn", at(MAIN, "my_scale(x)"))
        .expect("a hover");
    assert_eq!(hover.text, "group my-scale (v: f32) -> w");
}

#[test]
fn references_to_a_group_cover_every_file() {
    let workspace = two_files();
    let refs = workspace.references("lib.wgn", at(LIB, "my-scale"), true);
    let paths: Vec<&str> = refs.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(paths, ["lib.wgn", "main.wgn"]);
}

#[test]
fn renaming_a_group_changes_its_definition_and_every_call() {
    let workspace = two_files();
    let edits = workspace
        .rename("main.wgn", at(MAIN, "my_scale(x)"), "times-two")
        .expect("a group can be renamed");
    let by_path: BTreeMap<&str, &Vec<TextEdit>> =
        edits.iter().map(|(p, e)| (p.as_str(), e)).collect();
    assert_eq!(by_path.len(), 2);

    let lib = apply(LIB, by_path["lib.wgn"]);
    let main = apply(MAIN, by_path["main.wgn"]);
    assert!(lib.starts_with("group times-two \"Scale\""), "{lib}");
    assert!(main.contains("out y = times_two(x)"), "{main}");

    let mut renamed = Workspace::new();
    renamed.set("lib.wgn", &lib);
    renamed.set("main.wgn", &main);
    assert!(
        renamed
            .analysis("main.wgn")
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn renaming_a_group_refuses_an_id_in_use_or_not_kebab_case() {
    let workspace = two_files();
    assert!(matches!(
        workspace.rename("main.wgn", at(MAIN, "my_scale(x)"), "Times"),
        Err(RenameError::InvalidName(_))
    ));
    assert!(matches!(
        workspace.rename("main.wgn", at(MAIN, "my_scale(x)"), "main-group"),
        Err(RenameError::InvalidName(_))
    ));
}

#[test]
fn an_interface_input_is_not_renamed() {
    let workspace = two_files();
    assert!(matches!(
        workspace.rename("main.wgn", at(MAIN, "x)"), "input"),
        Err(RenameError::NotRenameable(name)) if name == "x"
    ));
}

#[test]
fn a_broken_file_does_not_stop_the_other_file_from_building() {
    let mut workspace = two_files();
    workspace.set("lib.wgn", "group my-scale {\n  in v: f32\n  out w = \n}\n");
    let main = workspace.analysis("main.wgn").unwrap();
    assert!(
        main.diagnostics().iter().any(|d| d.code == "unknown-node"),
        "{:?}",
        main.diagnostics()
    );
    workspace.set("lib.wgn", LIB);
    assert!(
        workspace
            .analysis("main.wgn")
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}

/// The library's sources, as the paths an editor gives and their texts.
fn library_files() -> Vec<(String, String)> {
    fn collect(dir: &std::path::Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("the library's folder") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                collect(&path, found);
            } else {
                let text = std::fs::read_to_string(&path).expect("a group file");
                // An editor gives `/` separators on every platform.
                found.push((path.display().to_string().replace('\\', "/"), text));
            }
        }
    }
    let mut found = Vec::new();
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../stdlib/groups");
    collect(std::path::Path::new(root), &mut found);
    found.sort();
    found
}

/// Each file builds without an error, as the entry the library ships.
fn assert_builds_the_library(workspace: &Workspace) {
    for path in workspace.paths() {
        let analysis = workspace.analysis(path).unwrap();
        let errors: Vec<_> = analysis
            .diagnostics()
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{path}: {errors:?}");
        for entry in analysis.entries() {
            let id = entry.id.split('@').next().unwrap();
            let shipped = shader_graph::library::entries()
                .iter()
                .find(|e| e.id == id)
                .expect("a library group");
            assert_eq!(entry.id, shipped.reference, "{path}");
        }
    }
}

#[test]
fn the_library_builds_whatever_order_its_files_come_in() {
    let files = library_files();
    let mut loaded = Workspace::new();
    loaded.load(files.clone());
    assert_builds_the_library(&loaded);

    let mut one_by_one = Workspace::new();
    for (path, text) in files.iter().rev() {
        one_by_one.set(path, text);
    }
    assert_builds_the_library(&one_by_one);
}

#[test]
fn an_edit_reaches_the_callers_of_its_callers() {
    let top = "group top-group {\n  in x: f32\n  out y = main_group(x)\n}\n";
    let mut workspace = two_files();
    workspace.set("top.wgn", top);
    let redone = workspace.set("lib.wgn", &LIB.replace("* 2", "* 3"));
    assert_eq!(redone, ["lib.wgn", "main.wgn", "top.wgn"]);
    for path in redone {
        let found = workspace.analysis(&path).unwrap().diagnostics();
        assert!(found.is_empty(), "{path}: {found:?}");
    }
}

#[test]
fn a_library_group_called_without_its_prefix_is_found_and_renamed() {
    let lib = LIB.replace("my-scale", "std-my-scale");
    let mut workspace = Workspace::new();
    workspace.set("main.wgn", MAIN);
    workspace.set("lib.wgn", &lib);
    let call = at(MAIN, "my_scale(x)");
    let found = workspace.definition("main.wgn", call).expect("its file");
    assert_eq!(found.path, "lib.wgn");
    let refs = workspace.references("lib.wgn", at(&lib, "std-my-scale"), true);
    assert_eq!(refs.len(), 2);
    let edits = workspace.rename("main.wgn", call, "std-times").unwrap();
    assert!(apply(&lib, &edits["lib.wgn"]).starts_with("group std-times "));
    assert!(apply(MAIN, &edits["main.wgn"]).contains("out y = times(x)"));
}

#[test]
fn a_group_defined_twice_is_the_one_nearest_the_call() {
    let mut workspace = Workspace::new();
    workspace.set("a/lib.wgn", LIB);
    workspace.set("b/lib.wgn", LIB);
    workspace.set("b/main.wgn", MAIN);
    let found = workspace.definition("b/main.wgn", at(MAIN, "my_scale(x)"));
    assert_eq!(found.expect("a definition").path, "b/lib.wgn");
    assert_eq!(
        workspace
            .references("a/lib.wgn", at(LIB, "my-scale"), false)
            .len(),
        0
    );
}

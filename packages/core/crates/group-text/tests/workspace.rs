//! Workspace features across files: a group defined in one file and called from another.

use std::collections::BTreeMap;

use group_text::analysis::RenameError;
use group_text::analysis::position::LineIndex;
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

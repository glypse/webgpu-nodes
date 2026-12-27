//! The Code pane's analysis: a text lowered against a model's project, as Apply does.

use group_text::analysis::position::LineIndex;
use group_text::analysis::{Analysis, Severity};
use group_text::ast::Pos;
use group_text::error::TextEdit;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn model() -> GraphModel {
    GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
}

fn analyze(text: &str) -> Analysis {
    Analysis::analyze_in_project(text, &model(), &[])
}

fn apply(text: &str, edit: &TextEdit) -> String {
    let index = LineIndex::new(text);
    let (start, end) = (index.offset(edit.start), index.offset(edit.end));
    format!("{}{}{}", &text[..start], edit.text, &text[end..])
}

#[test]
fn a_clean_text_has_no_diagnostics() {
    let analysis = analyze("let k = time().seconds\nfrag_output(color = k)");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn an_unknown_socket_is_reported_on_its_token() {
    let text = "let k = time().seconds\nfrag_output(colr = k)";
    let analysis = analyze(text);
    let error = analysis
        .diagnostics()
        .iter()
        .find(|d| d.severity == Severity::Error)
        .expect("an error");
    assert_eq!(
        error.span.start,
        LineIndex::new(text).pos(text.find("colr").unwrap())
    );
    assert_eq!(error.code, "unknown-socket");
}

#[test]
fn a_syntax_error_is_reported_and_lowering_is_skipped() {
    let analysis = analyze("let k = time().seconds\nlet = 2\nfrag_output(color = k)");
    assert!(
        analysis
            .diagnostics()
            .iter()
            .any(|d| d.severity == Severity::Error),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn a_colour_swizzle_note_applies_its_fix_and_then_checks_clean() {
    let text = "let c = vec4f(0.5)\nlet r = c.rgb\nfrag_output(color = r)";
    let analysis = analyze(text);
    let hint = analysis
        .diagnostics()
        .iter()
        .find(|d| d.severity == Severity::Hint)
        .expect("a note");
    let fixed = apply(text, hint.fix.as_ref().expect("a fix"));
    assert!(fixed.contains("c.xyz"), "{fixed}");
    assert!(
        analyze(&fixed).diagnostics().is_empty(),
        "{:?}",
        analyze(&fixed).diagnostics()
    );
}

#[test]
fn hover_and_definition_resolve_within_the_text() {
    let text = "let k = time().seconds\nfrag_output(color = k)";
    let analysis = analyze(text);
    let index = LineIndex::new(text);
    let at = Pos {
        line: 2,
        column: index.pos(text.rfind('k').unwrap()).column,
    };
    let hover = analysis.hover(at).expect("a hover on the name");
    assert_eq!(hover.text, "let k");
    let (_, target) = analysis.target_at(at).expect("a target");
    assert_eq!(target, group_text::analysis::Target::Def(0));
}

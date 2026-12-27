//! The analysis of one text: diagnostics with recovery, notes with their fixes,
//! semantic tokens, hover, rename and the outline.

use std::fs;
use std::path::Path;

use group_text::analysis::position::LineIndex;
use group_text::analysis::{Analysis, DefKind, RenameError, Severity, Target, TokenKind};
use group_text::ast::Pos;
use group_text::error::TextEdit;

const LUMA: &str = "@category(color)\ngroup std-luma \"Luma\" {\n  in rgb: vec3f \"Linear RGB\"\n  out luma = dot(rgb, vec3f(0.2126, 0.7152, 0.0722))\n}\n";

fn at(text: &str, needle: &str) -> Pos {
    LineIndex::new(text).pos(text.find(needle).expect("the needle is in the text"))
}

/// The text with `edit` applied, as the editor would apply it.
fn apply(text: &str, edit: &TextEdit) -> String {
    let index = LineIndex::new(text);
    let (start, end) = (index.offset(edit.start), index.offset(edit.end));
    format!("{}{}{}", &text[..start], edit.text, &text[end..])
}

#[test]
fn a_clean_group_has_no_diagnostics_and_builds() {
    let analysis = Analysis::analyze(LUMA, &[]);
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    assert_eq!(analysis.entries().len(), 1);
    assert_eq!(analysis.entries()[0].id.split('@').next(), Some("std-luma"));
}

#[test]
fn a_syntax_error_does_not_hide_the_statements_around_it() {
    let text = "group pair {\n  in a: f32\n  let b = a +\n  out c = a * 2\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    let errors: Vec<_> = analysis
        .diagnostics()
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(!errors.is_empty(), "the broken line is reported");
    // The `out` after it still parsed, so it is an outline entry and a definition.
    let outline = analysis.outline();
    assert!(outline[0].children.iter().any(|c| c.name == "c"));
    // The group has a syntax error, so it is not built, and its error is not repeated as a type error.
    assert!(analysis.entries().is_empty());
}

#[test]
fn a_type_error_in_one_group_is_reported_while_another_group_builds() {
    let text = "group good {\n  in x: f32\n  out y = x * 2\n}\n\ngroup bad {\n  in v: vec3f\n  out w = missing_value\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    assert_eq!(analysis.entries().len(), 1, "{:?}", analysis.diagnostics());
    assert_eq!(analysis.entries()[0].id.split('@').next(), Some("good"));
    assert!(
        analysis
            .diagnostics()
            .iter()
            .any(|d| d.severity == Severity::Error && d.span.start.line == 8),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn a_refused_spelling_is_an_error_at_its_token() {
    let text = "group g {\n  in x: f32\n  let y = sampleTexture\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    let error = analysis
        .diagnostics()
        .iter()
        .find(|d| d.severity == Severity::Error)
        .expect("an error");
    assert_eq!(error.span.start, at(text, "sampleTexture"));
    assert_eq!(
        error.span.end.column - error.span.start.column,
        "sampleTexture".len() as u32
    );
}

#[test]
fn an_accepted_swizzle_is_a_hint_whose_fix_applies_the_canonical_spelling() {
    let text = "group g {\n  in c: vec4f\n  out r = c.rgb\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    assert!(
        analysis
            .diagnostics()
            .iter()
            .all(|d| d.severity == Severity::Hint)
    );
    let hint = analysis.diagnostics().first().expect("a hint");
    assert_eq!(hint.code, "note");
    let fix = hint.fix.clone().expect("a fix");
    let fixed = apply(text, &fix);
    assert!(fixed.contains("c.xyz"), "{fixed}");
    let rechecked = Analysis::analyze(&fixed, &[]);
    assert!(
        rechecked.diagnostics().is_empty(),
        "{:?}",
        rechecked.diagnostics()
    );
}

#[test]
fn a_label_after_a_default_is_fixed_by_moving_it() {
    let text = "group g {\n  in x: f32 = 1 \"X\"\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    let hint = analysis
        .diagnostics()
        .iter()
        .find(|d| d.code == "note")
        .expect("a note");
    let fixed = apply(text, hint.fix.as_ref().expect("a fix"));
    assert!(fixed.contains("in x: f32 \"X\" = 1"), "{fixed}");
    assert!(Analysis::analyze(&fixed, &[]).diagnostics().is_empty());
}

#[test]
fn positions_after_non_ascii_text_are_counted_in_characters_and_utf16() {
    // The emoji is one character and two UTF-16 units; "σ" is one of each. Names are
    // ASCII, so the non-ASCII text sits in a comment and a label before the use.
    let prefix = "  @label(\"😀σ\") let k = ";
    let text = format!("group g {{\n  // 😀 σ\n  in x: f32\n{prefix}x * 2\n  out y = k\n}}\n");
    let analysis = Analysis::analyze(&text, &[]);
    let index = LineIndex::new(&text);
    let use_at = at(&text, "x * 2");
    let hover = analysis.hover(use_at).expect("a hover on the use");
    assert_eq!(hover.text, "input x: f32");
    let units = prefix.encode_utf16().count() as u32;
    assert_eq!(index.to_utf16(use_at), (3, units));
    assert_eq!(index.from_utf16(3, units), use_at);
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn rename_changes_a_let_and_its_uses_and_refuses_interface_names() {
    let text = "group g {\n  in x: f32\n  let t = x * 2\n  out y = t + t\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    let edits = analysis
        .rename(at(text, "t + t"), "scaled")
        .expect("a let can be renamed");
    assert_eq!(edits.len(), 3);
    // Edits don't overlap: applying them last first keeps every offset valid.
    let mut sorted = edits.clone();
    sorted.sort_by_key(|e| std::cmp::Reverse((e.start.line, e.start.column)));
    let mut renamed = text.to_owned();
    for edit in &sorted {
        renamed = apply(&renamed, edit);
    }
    assert!(
        renamed.contains("let scaled = x * 2") && renamed.contains("out y = scaled + scaled"),
        "{renamed}"
    );

    assert!(matches!(
        analysis.rename(at(text, "x * 2"), "z"),
        Err(RenameError::NotRenameable(name)) if name == "x"
    ));
    assert!(matches!(
        analysis.rename(at(text, "t + t"), "x"),
        Err(RenameError::InvalidName(_))
    ));
}

#[test]
fn renaming_a_compute_item_renames_the_domain_naming_it() {
    let text = "group g {\n  in b: f32\n  compute @domain(b) as cell {\n    state b: f32\n    b = cell.uv.x\n  }\n  out y = sample_texture(b, uv()).color\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let mut edits = analysis
        .rename(at(text, "b = cell"), "cost")
        .expect("an item can be renamed");
    edits.sort_by_key(|e| std::cmp::Reverse((e.start.line, e.start.column)));
    let mut renamed = text.to_owned();
    for edit in &edits {
        renamed = apply(&renamed, edit);
    }
    assert_eq!(
        renamed,
        "group g {\n  in b: f32\n  compute @domain(cost) as cell {\n    state cost: f32\n    cost = cell.uv.x\n  }\n  out y = sample_texture(cost, uv()).color\n}\n"
    );
}

#[test]
fn a_zone_state_is_bound_again_after_the_zone() {
    let text = "group g {\n  in n: i32\n  state total: f32 = 0\n  repeat n as i {\n    state total: f32 = 1\n    total += f32(i)\n  }\n  out sum = total\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    let (_, target) = analysis
        .target_at(at(text, "total\n}"))
        .expect("the use after the zone");
    let Target::Def(index) = target else {
        panic!("a binding, not {target:?}");
    };
    // The zone's state is on line 5; the state before the zone is on line 3.
    assert_eq!(analysis.symbols().defs[index].span.start.line, 5);
    let (_, inside) = analysis
        .target_at(at(text, "total += f32"))
        .expect("the use inside the zone");
    assert_eq!(inside, Target::Def(index));
}

#[test]
fn tokens_classify_keywords_types_calls_and_comments() {
    let analysis = Analysis::analyze(LUMA, &[]);
    let kinds: Vec<(TokenKind, u32)> = analysis
        .tokens()
        .iter()
        .map(|t| (t.kind, t.span.start.line))
        .collect();
    assert!(kinds.contains(&(TokenKind::Keyword, 2)));
    assert!(kinds.contains(&(TokenKind::Class, 2)));
    assert!(kinds.contains(&(TokenKind::Decorator, 1)));
    assert!(kinds.contains(&(TokenKind::Type, 3)));
    assert!(kinds.contains(&(TokenKind::Function, 4)));
    assert!(kinds.contains(&(TokenKind::Number, 4)));
    assert!(kinds.contains(&(TokenKind::String, 2)));
    assert!(
        analysis
            .tokens()
            .windows(2)
            .all(|w| w[0].span.start <= w[1].span.start)
    );
    let declaration = analysis
        .tokens()
        .iter()
        .find(|t| t.kind == TokenKind::Variable && t.span.start.line == 3)
        .expect("the input's name");
    assert!(declaration.declaration);
}

#[test]
fn hover_shows_a_group_signature_and_a_node_signature() {
    let text = "group g {\n  in a: f32\n  in b: f32\n  out y = mix(a, b, 0.5)\n}\n";
    let analysis = Analysis::analyze(text, &[]);
    let node = analysis.hover(at(text, "mix(")).expect("a node hover");
    assert!(node.text.contains("mix"), "{}", node.text);
    let group = analysis.hover(at(text, "g {")).expect("a group hover");
    assert_eq!(group.text, "group g (a: f32, b: f32) -> y");
}

#[test]
fn the_outline_lists_groups_with_their_interface_and_zones() {
    let text = "group a {\n  in x: f32\n  out y = x\n}\n\ngroup b {\n  repeat 3 as i {\n    state s: f32 = 0\n    s += 1\n  }\n}\n";
    let outline = Analysis::analyze(text, &[]).outline();
    assert_eq!(outline.len(), 2);
    assert_eq!(outline[0].name, "a");
    assert_eq!(
        outline[0]
            .children
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["x", "y"]
    );
    assert_eq!(outline[0].children[0].kind, DefKind::Input);
    assert_eq!(outline[1].children[0].name, "repeat");
    assert_eq!(outline[1].children[0].children[0].name, "s");
}

/// Every prefix of a real group, and the same text with a character removed, analyses
/// without a panic: an editor sends text in every state the user types through.
#[test]
fn malformed_text_never_panics() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ok/trail_example.wgn");
    let source = fs::read_to_string(&root).expect("the fixture");
    let boundaries: Vec<usize> = source
        .char_indices()
        .map(|(i, _)| i)
        .chain([source.len()])
        .collect();
    for &end in &boundaries {
        let _ = Analysis::analyze(&source[..end], &[]);
    }
    for (i, _) in source.char_indices().step_by(7) {
        let mut text = source.clone();
        let next = text[i..].chars().next().map_or(0, char::len_utf8);
        text.replace_range(i..i + next, "");
        let _ = Analysis::analyze(&text, &[]);
    }
    let junk = [
        "}}}",
        "group",
        "let = ",
        "@(",
        "\"unterminated",
        "repeat as {",
        "in : ",
        "\u{0}",
        "😀 σ 🚀",
    ];
    for text in junk {
        let _ = Analysis::analyze(text, &[]);
    }
}

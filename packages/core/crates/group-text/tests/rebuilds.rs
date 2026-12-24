//! Checks that keep their rebuilt groups answer as checks without them do, and that hover
//! and definition answered from a check's reads match a full check at every position.

use group_text::analysis::Analysis;
use group_text::analysis::position::LineIndex;
use group_text::complete::{Kind, complete};
use group_text::edit::{Edit, Rebuilds, compile, compile_with};
use serde_json::{Value, json};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

const SUM: &str = "group my-sum \"My Sum\" {\n  in a: f32\n  in b: f32\n  out total = a + b\n}";
const PRODUCT: &str = "group my-sum \"My Sum\" {\n  in a: f32\n  in b: f32\n  out total = a * b\n}";
const SCALED: &str =
    "group scaled \"Scaled\" {\n  in x: f32\n  let s = my_sum(a = x, b = 2.0)\n  out y = s\n}";

fn empty_model() -> GraphModel {
    GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
}

fn apply_text(model: &mut GraphModel, text: &str) {
    let edit = compile(text, model, &[]).expect("compiles");
    let command: Command = serde_json::from_value(json!({
        "kind": "batch",
        "args": { "ops": edit.commands, "dryRun": false }
    }))
    .expect("a batch");
    model.apply(&command).expect("applies");
}

/// The first variant the enum socket after `text` offers, which a let can be spelled as.
fn a_variant_after(model: &GraphModel, text: &str) -> String {
    complete(text, text.len(), model, &[])
        .into_iter()
        .find(|c| c.kind == Kind::Variant)
        .map(|c| c.label)
        .expect("a variant")
}

fn answer(edit: &Edit) -> (Vec<Value>, String) {
    (edit.commands.clone(), format!("{:?}", edit.report))
}

/// The same text compiled without and with a memo, twice with it: all three answers agree.
fn assert_memo_agrees(model: &GraphModel, memo: &Rebuilds, text: &str) {
    let plain = answer(&compile(text, model, &[]).expect("compiles"));
    let first = answer(&compile_with(text, model, &[], memo).expect("compiles"));
    let second = answer(&compile_with(text, model, &[], memo).expect("compiles"));
    assert_eq!(plain, first, "first memo check of {text:?}");
    assert_eq!(plain, second, "second memo check of {text:?}");
}

#[test]
fn a_memo_gives_the_same_commands_through_edit_undo_and_two_groups() {
    let mut model = empty_model();
    apply_text(&mut model, SUM);
    apply_text(&mut model, SCALED);
    let memo = Rebuilds::default();

    // Unchanged, then an edit to the group, checked against the memo as it was.
    assert_memo_agrees(&model, &memo, SUM);
    assert_memo_agrees(&model, &memo, PRODUCT);

    // Applying the edit moves the project on: the memo must not answer for the old one.
    apply_text(&mut model, PRODUCT);
    assert_memo_agrees(&model, &memo, SUM);
    assert_memo_agrees(&model, &memo, SCALED);

    // Undo: the project is the one it was before the edit.
    let undo: Command = serde_json::from_value(json!({ "kind": "undo" })).expect("undo");
    model.apply(&undo).expect("undoes");
    assert_memo_agrees(&model, &memo, PRODUCT);
    assert_memo_agrees(&model, &memo, SCALED);

    // The group that calls it is edited in turn, then the callee again.
    apply_text(&mut model, SCALED);
    assert_memo_agrees(&model, &memo, PRODUCT);
    assert_memo_agrees(&model, &memo, SCALED);
}

/// The hover and the definition at every character of `text`, as the answer comes out.
fn answers_everywhere(analysis: &Analysis, text: &str) -> Vec<String> {
    let index = LineIndex::new(text);
    text.char_indices()
        .map(|(byte, _)| {
            let pos = index.pos(byte);
            format!("{:?} {:?}", analysis.hover(pos), analysis.target_at(pos))
        })
        .collect()
}

#[test]
fn hover_and_definition_from_the_reads_match_a_full_check_everywhere() {
    let mut model = empty_model();
    apply_text(&mut model, SUM);
    let memo = Rebuilds::default();
    let variant_like_let = "let rgb = time().seconds\nlet c = color_ramp(space = rgb)";
    let texts = [
        SUM,
        SCALED,
        "let k = time().seconds\nfrag_output(color = k)",
        "let k = time().seconds\nfrag_output(colr = k)",
        "group broken \"Broken\" {\n  in a: f32\n  out total = a +\n}",
        variant_like_let,
    ];
    for text in texts {
        let (full, reads) = Analysis::analyze_in_project_reading(text, &model, &[], Some(&memo));
        let from_reads = Analysis::with_reads(text, &reads);
        assert_eq!(
            answers_everywhere(&full, text),
            answers_everywhere(&from_reads, text),
            "{text:?}"
        );
    }
}

#[test]
fn a_variant_spelled_like_a_let_is_not_hovered_as_the_let() {
    let model = empty_model();
    let variant = a_variant_after(&model, "let c = color_ramp(space = ");
    let text = format!("let {variant} = time()\nlet c = color_ramp(space = {variant})");
    let (full, reads) = Analysis::analyze_in_project_reading(&text, &model, &[], None);
    let at = text.rfind(variant.as_str()).expect("the variant");
    let pos = LineIndex::new(&text).pos(at);
    // The check reads the name as the variant, which has no hover. Without its reads the
    // name would hover as the let it is spelled like.
    assert_eq!(full.hover(pos), None);
    assert_eq!(Analysis::with_reads(&text, &reads).hover(pos), None);
    let without = Analysis::with_reads(&text, &[]);
    assert!(
        without
            .hover(pos)
            .is_some_and(|h| h.text.starts_with("let"))
    );
}

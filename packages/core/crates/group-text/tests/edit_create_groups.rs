//! Group blocks that name no group in the project create one: its definition is
//! added under its text name, and later blocks and statements of the same text
//! can call it.

use std::fs;
use std::path::Path;

use group_text::edit::{Edit, compile};
use serde_json::{Value, json};
use shader_graph::graph::group_text::node_handles;
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource, NODE_GROUP};

fn scenario() -> GraphModel {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text = fs::read_to_string(root.join("fixtures/scenarios/connect-keeps-every-operand.json"))
        .expect("the scenario");
    let scenario: Value = serde_json::from_str(&text).expect("JSON");
    GraphModel::with_ids(
        GraphProject::from_json(&scenario["project"].to_string()).expect("loads"),
        IdSource::sequential(),
    )
}

fn compiled(model: &GraphModel, text: &str) -> Edit {
    compile(text, model, &[]).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}", lines.join("\n"))
    })
}

fn apply(model: &mut GraphModel, edit: &Edit, dry_run: bool) {
    let command: Command = serde_json::from_value(json!({
        "kind": "batch",
        "args": { "ops": edit.commands, "dryRun": dry_run }
    }))
    .expect("a batch");
    model.apply(&command).expect("applies");
}

fn has_name(model: &GraphModel, name: &str) -> bool {
    let doc = model.project().root();
    let handles = node_handles(doc).expect("handles");
    doc.nodes().iter().any(|n| {
        n.data.name.as_deref() == Some(name) || handles.get(&n.id).map(String::as_str) == Some(name)
    })
}

const SUM: &str = "group my-sum \"My Sum\" {\n  in a: f32\n  in b: f32\n  out total = a + b\n}";

#[test]
fn a_new_group_block_adds_a_project_group_keyed_by_its_name() {
    let mut model = scenario();
    let edit = compiled(&model, SUM);
    assert_eq!(edit.report.created, vec!["my-sum".to_owned()]);
    assert!(edit.report.groups.is_empty());
    apply(&mut model, &edit, false);

    let definition = model
        .project()
        .definitions
        .get("my-sum")
        .expect("the group is keyed by its name");
    assert_eq!(definition.label.as_deref(), Some("My Sum"));
    assert!(!definition.locked);
    assert_eq!(definition.inputs.len(), 2);
    assert_eq!(definition.outputs.len(), 1);
}

#[test]
fn a_created_group_is_callable_by_a_later_block() {
    let mut model = scenario();
    let text = format!("{SUM}\ngroup sum-twice {{\n  in x: f32\n  out y = my_sum(x, x)\n}}");
    let edit = compiled(&model, &text);
    assert_eq!(
        edit.report.created,
        vec!["my-sum".to_owned(), "sum-twice".to_owned()]
    );
    apply(&mut model, &edit, false);

    let outer = model
        .project()
        .definitions
        .get("sum-twice")
        .expect("created");
    assert!(
        outer.nodes().iter().any(|n| n.node_type == NODE_GROUP
            && n.group
                .as_ref()
                .is_some_and(|g| g.definition_ref == "my-sum")),
        "sum-twice instances my-sum"
    );
}

#[test]
fn a_document_statement_can_call_a_group_created_in_the_same_text() {
    let mut model = scenario();
    let text = format!("{SUM}\nlet s = my_sum(1.0, 2.0)");
    let edit = compiled(&model, &text);
    apply(&mut model, &edit, false);
    assert!(has_name(&model, "s"));
    assert!(model.project().definitions.contains_key("my-sum"));
}

#[test]
fn undo_removes_the_created_groups() {
    let mut model = scenario();
    let before = model.project().definitions.len();
    let edit = compiled(&model, SUM);
    apply(&mut model, &edit, false);
    assert_eq!(model.project().definitions.len(), before + 1);
    model.apply(&Command::Undo).expect("undoes");
    assert_eq!(model.project().definitions.len(), before);
    assert!(!model.project().definitions.contains_key("my-sum"));
}

#[test]
fn a_dry_run_creates_nothing() {
    let mut model = scenario();
    let before = model.project().definitions.len();
    let edit = compiled(&model, SUM);
    assert_eq!(edit.report.created, vec!["my-sum".to_owned()]);
    apply(&mut model, &edit, true);
    assert_eq!(model.project().definitions.len(), before);
    assert!(!model.project().definitions.contains_key("my-sum"));
}

#[test]
fn a_name_defined_twice_in_one_text_is_refused() {
    let model = scenario();
    let text = format!("{SUM}\n{SUM}");
    let errors = compile(&text, &model, &[]).expect_err("refused");
    assert!(
        errors
            .iter()
            .any(|e| e.to_string().contains("defined twice")),
        "{errors:?}"
    );
}

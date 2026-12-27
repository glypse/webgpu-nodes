//! `batch`: ops applied in order as one command. All or nothing, one undo step,
//! `ref` names what an op creates for later ops, and a dry run changes nothing.

use serde_json::{Value, json};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource, command_schema};

const PROJECT: &str = r#"{
  "definitions": {
    "__root__": {
      "nodes": [
        { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
        { "id": "t", "type": "time", "data": {}, "position": { "x": 0, "y": 0 } },
        { "id": "sum", "type": "add", "data": {}, "position": { "x": 0, "y": 0 } }
      ],
      "edges": [
        { "id": "t.seconds->sum.operands", "source": "t", "sourceHandle": "seconds",
          "target": "sum", "targetHandle": "operands" }
      ]
    }
  }
}"#;

fn model() -> GraphModel {
    let project = GraphProject::from_json(PROJECT).expect("the project loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

fn batch(ops: Value, dry_run: bool) -> Command {
    serde_json::from_value(json!({
        "kind": "batch",
        "args": { "ops": ops, "dryRun": dry_run }
    }))
    .expect("the batch parses")
}

/// Three new nodes wired to each other and to the output: `sum` and `n` add, `t` is time.
fn wiring_ops() -> Value {
    json!([
        { "ref": "sum2", "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } },
        { "ref": "t2", "kind": "addNode", "args": { "nodeType": "time", "position": { "x": 0, "y": 0 } } },
        { "ref": "n", "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } },
        { "kind": "connect", "args": { "connection": {
            "source": { "ref": "t2" }, "sourceHandle": "seconds",
            "target": { "ref": "sum2" }, "targetHandle": "operands" } } },
        { "kind": "connect", "args": { "connection": {
            "source": { "ref": "sum2" }, "sourceHandle": "result",
            "target": { "ref": "n" }, "targetHandle": "operands" } } },
        { "kind": "connect", "args": { "connection": {
            "source": { "ref": "n" }, "sourceHandle": "result",
            "target": "out", "targetHandle": "color" } } }
    ])
}

fn root_nodes(model: &GraphModel) -> usize {
    model.project().root().nodes().len()
}

fn root_links(model: &GraphModel) -> usize {
    model.project().root().edges().len()
}

#[test]
fn refs_wire_new_nodes_and_one_undo_removes_them() {
    let mut model = model();
    let before = model.project().to_json();
    let undo_before = model.history_counts().undo;

    let applied = model
        .apply(&batch(wiring_ops(), false))
        .expect("the batch applies");

    let refs = &applied.result["refs"];
    for name in ["sum2", "t2", "n"] {
        let id = refs[name].as_str().expect("each named op has its id");
        assert!(
            model.project().root().node(id).is_some(),
            "{name} is a node of the root"
        );
    }
    assert_eq!(root_nodes(&model), 6);
    assert_eq!(root_links(&model), 4);
    assert_eq!(
        model.history_counts().undo,
        undo_before + 1,
        "the batch is one undo step"
    );

    assert!(model.undo());
    assert_eq!(model.project().to_json(), before);
    assert_eq!(model.history_counts().undo, undo_before);
}

#[test]
fn a_failing_op_leaves_the_model_as_it_was() {
    let mut model = model();
    let before = model.project().to_json();
    let counts = model.history_counts();
    model
        .apply(&Command::SelectNodes {
            node_ids: vec!["out".to_owned()],
        })
        .expect("selects");
    let selected = model.selected_node_ids().to_vec();

    let mut ops = wiring_ops().as_array().expect("an array").clone();
    ops.push(json!({ "kind": "setScreen", "args": { "screen": {} } }));
    let error = model
        .apply(&batch(Value::Array(ops), false))
        .expect_err("the third op of the batch fails")
        .to_string();

    assert!(error.contains("op 6"), "the error names the op: {error}");
    assert!(
        error.contains("areas"),
        "the error gives the op's error: {error}"
    );
    assert_eq!(model.project().to_json(), before);
    assert_eq!(model.selected_node_ids(), selected.as_slice());
    assert_eq!(model.history_counts(), counts);
}

#[test]
fn a_dry_run_reports_and_changes_nothing() {
    let mut model = model();
    let before = model.project().to_json();
    let counts = model.history_counts();

    let applied = model
        .apply(&batch(wiring_ops(), true))
        .expect("the dry run applies");

    let sum = applied.result["refs"]["sum2"]
        .as_str()
        .expect("the dry run names its refs")
        .to_owned();
    assert!(
        applied
            .to_json()
            .expect("the result serialises")
            .to_string()
            .contains(&sum),
        "the dry run's patch lists what it adds"
    );
    assert_eq!(model.project().to_json(), before);
    assert_eq!(model.history_counts(), counts);
}

#[test]
fn an_unknown_ref_is_an_error_naming_it() {
    let mut model = model();
    let before = model.project().to_json();
    let error = model
        .apply(&batch(
            json!([
                { "ref": "a", "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } },
                { "kind": "connect", "args": { "connection": {
                    "source": { "ref": "missing" }, "sourceHandle": "result",
                    "target": "out", "targetHandle": "color" } } }
            ]),
            false,
        ))
        .expect_err("the ref isn't named")
        .to_string();
    assert!(error.contains("missing"), "{error}");
    assert!(error.contains("op 1"), "{error}");
    assert_eq!(model.project().to_json(), before);
}

#[test]
fn a_ref_does_not_outlive_its_batch() {
    let mut model = model();
    model
        .apply(&batch(wiring_ops(), false))
        .expect("the first batch applies");
    let error = model
        .apply(&batch(
            json!([{ "kind": "deleteNodes", "args": { "nodeIds": [{ "ref": "sum2" }] } }]),
            false,
        ))
        .expect_err("refs are per batch")
        .to_string();
    assert!(error.contains("sum2"), "{error}");
}

#[test]
fn a_ref_on_an_op_that_makes_no_id_is_an_error() {
    let mut model = model();
    let before = model.project().to_json();
    let error = model
        .apply(&batch(
            json!([{ "ref": "link", "kind": "connect", "args": { "connection": {
                "source": "t", "sourceHandle": "seconds",
                "target": "out", "targetHandle": "color" } } }]),
            false,
        ))
        .expect_err("a connect makes no id")
        .to_string();
    assert!(error.contains("link"), "{error}");
    assert_eq!(model.project().to_json(), before);
}

#[test]
fn a_name_can_be_given_once() {
    let mut model = model();
    let error = model
        .apply(&batch(
            json!([
                { "ref": "a", "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } },
                { "ref": "a", "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } }
            ]),
            false,
        ))
        .expect_err("the second name is taken")
        .to_string();
    assert!(error.contains("\"a\""), "{error}");
}

#[test]
fn a_batch_holds_no_history_or_batch_commands() {
    let mut model = model();
    let before = model.project().to_json();
    for op in [
        json!({ "kind": "undo" }),
        json!({ "kind": "batch", "args": { "ops": [] } }),
    ] {
        assert!(
            model.apply(&batch(json!([op]), false)).is_err(),
            "a batch can't hold that op"
        );
    }
    assert_eq!(model.project().to_json(), before);
}

#[test]
fn an_op_keeps_its_unknown_field_refusal() {
    let mut model = model();
    let before = model.project().to_json();
    let error = model
        .apply(&batch(
            json!([{ "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 }, "posiiton": 1 } }]),
            false,
        ))
        .expect_err("the misspelt field is refused")
        .to_string();
    assert!(error.contains("op 0"), "{error}");
    assert_eq!(model.project().to_json(), before);
}

#[test]
fn the_command_schema_allows_ref_on_batch_ops() {
    let schema = command_schema();
    let validator = jsonschema::validator_for(&schema).expect("the schema compiles");
    let good = json!({ "kind": "batch", "args": { "ops": [
        { "ref": "n", "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } },
        { "kind": "connect", "args": { "connection": {
            "source": { "ref": "n" }, "sourceHandle": "result",
            "target": "out", "targetHandle": "color" } } }
    ] } });
    assert!(validator.is_valid(&good));
    let misspelt = json!({ "kind": "batch", "args": { "ops": [
        { "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 }, "posiiton": 1 } }
    ] } });
    assert!(!validator.is_valid(&misspelt));
}

/// The batch project, plus one user group `mygroup` with nothing in it.
fn model_with_group() -> GraphModel {
    let mut value: Value = serde_json::from_str(PROJECT).expect("the project is JSON");
    value["definitions"]["mygroup"] = json!({ "nodes": [], "edges": [] });
    let project = GraphProject::from_json(&value.to_string()).expect("the project loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

fn add_node_error(model: &mut GraphModel, node_type: &str) -> String {
    let command: Command = serde_json::from_value(json!({
        "kind": "addNode",
        "args": { "nodeType": node_type, "position": { "x": 0, "y": 0 } }
    }))
    .expect("a command");
    model
        .apply(&command)
        .expect_err("addNode refuses a type that is not a node")
        .to_string()
}

#[test]
fn add_node_names_a_user_group_and_its_menu_key() {
    let mut model = model_with_group();
    let before = model.project().to_json();
    let error = add_node_error(&mut model, "mygroup");
    assert!(error.contains("\"mygroup\""), "{error}");
    assert!(error.contains("addMenuEntry"), "{error}");
    assert!(error.contains("group:mygroup"), "{error}");
    assert_eq!(model.project().to_json(), before);
}

#[test]
fn add_node_names_a_library_group_by_its_menu_key() {
    let entries = shader_graph::library::entries();
    assert!(!entries.is_empty(), "the library has entries");
    let id = entries[0].id.clone();
    let error = add_node_error(&mut model(), &id);
    assert!(error.contains(&format!("group:{id}")), "{error}");
    assert!(error.contains("addMenuEntry"), "{error}");
}

#[test]
fn add_node_names_an_unknown_type_without_a_menu_hint() {
    let error = add_node_error(&mut model(), "nope");
    assert!(error.contains("\"nope\""), "{error}");
    assert!(!error.contains("addMenuEntry"), "{error}");
}

#[test]
fn a_batch_group_ref_reports_the_add_node_error() {
    let mut model = model_with_group();
    let error = model
        .apply(&batch(
            json!([{ "ref": "g", "kind": "addNode", "args": {
                "nodeType": "mygroup", "position": { "x": 0, "y": 0 } } }]),
            false,
        ))
        .expect_err("a group is not added by addNode")
        .to_string();
    assert!(error.contains("op 0 (addNode)"), "{error}");
    assert!(error.contains("group:mygroup"), "{error}");
    assert!(!error.contains("no id to name"), "{error}");
}

//! The shared scenarios' commands are valid against the checked-in command schema,
//! the one agents read from `fixtures/schema/command.schema.json`; the queries'
//! answers are valid against `query-results.schema.json`.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures")
}

fn command_schema() -> Value {
    let text = fs::read_to_string(fixtures().join("schema/command.schema.json"))
        .expect("the command schema is checked in");
    serde_json::from_str(&text).expect("the command schema is JSON")
}

#[test]
fn every_scenario_command_matches_the_command_schema() {
    let schema = command_schema();
    let validator = jsonschema::validator_for(&schema).expect("the command schema compiles");
    let mut problems = Vec::new();
    let mut count = 0;
    for entry in fs::read_dir(fixtures().join("scenarios")).expect("the scenarios are there") {
        let path = entry.expect("a scenario entry can be read").path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let name = path.display().to_string();
        let scenario: Value = serde_json::from_str(&fs::read_to_string(&path).expect("readable"))
            .expect("a scenario is JSON");
        for (index, command) in scenario["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            count += 1;
            for error in validator.iter_errors(command) {
                problems.push(format!("{name}, command {index}: {error}"));
            }
        }
    }
    assert!(count > 0, "the scenarios hold commands");
    assert!(
        problems.is_empty(),
        "{} of {count} commands don't match:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn the_command_schema_refuses_an_unknown_field() {
    let validator =
        jsonschema::validator_for(&command_schema()).expect("the command schema compiles");
    let misspelt = json!({
        "kind": "addNode",
        "args": { "nodeType": "add", "position": { "x": 0, "y": 0 }, "posiiton": 1 }
    });
    assert!(!validator.is_valid(&misspelt));
}

fn results_schema() -> Value {
    let text = fs::read_to_string(fixtures().join("schema/query-results.schema.json"))
        .expect("the query results schema is checked in");
    serde_json::from_str(&text).expect("the query results schema is JSON")
}

/// Each query's answer on a scenario's project is valid against its kind's result schema.
#[test]
fn query_answers_match_their_result_schemas() {
    let results = results_schema();
    let scenario: Value = serde_json::from_str(
        &fs::read_to_string(fixtures().join("scenarios/connect-keeps-every-operand.json"))
            .expect("the scenario is there"),
    )
    .expect("the scenario is JSON");
    let project =
        GraphProject::from_json(&scenario["project"].to_string()).expect("the project loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let first_node = scenario["project"]["definitions"]["__root__"]["nodes"][0]["id"]
        .as_str()
        .expect("the scenario's root has a node")
        .to_owned();

    let queries = [
        json!({ "kind": "resolveNode", "args": { "nodeId": first_node } }),
        json!({ "kind": "copyNodes", "args": { "nodeIds": [first_node] } }),
        json!({ "kind": "nodeSockets" }),
        json!({ "kind": "typesAt" }),
        json!({ "kind": "nodeLabels" }),
        json!({ "kind": "hiddenInputs" }),
        json!({ "kind": "typeChoices" }),
        json!({ "kind": "variableChoices" }),
        json!({ "kind": "pathLabels" }),
        json!({ "kind": "getPrunableGroups" }),
        json!({ "kind": "passLinks" }),
        json!({ "kind": "passRenders" }),
        json!({ "kind": "frameValueAnalysis" }),
        json!({ "kind": "zoneAnalysis" }),
        json!({ "kind": "frameAnalysis" }),
        json!({ "kind": "assetUsages" }),
        json!({ "kind": "hasUnsavedChanges" }),
        json!({ "kind": "isLocked" }),
        json!({ "kind": "editableScopes" }),
        json!({ "kind": "activeArea" }),
        json!({ "kind": "getProjectJson" }),
        json!({ "kind": "addMenuEntries" }),
        json!({ "kind": "searchEntries", "args": { "query": "add" } }),
        json!({ "kind": "compatibility" }),
        json!({ "kind": "props" }),
        json!({ "kind": "diagnostics" }),
        json!({ "kind": "documentAsText" }),
    ];
    let mut problems = Vec::new();
    for query in queries {
        let kind = query["kind"].as_str().expect("a kind").to_owned();
        let parsed: Query = serde_json::from_value(query.clone()).expect("the query parses");
        let answer = model
            .query(&parsed)
            .unwrap_or_else(|e| panic!("{kind} fails: {e}"));
        let mut schema = results["properties"][&kind].clone();
        schema["$defs"] = results["$defs"].clone();
        let validator = jsonschema::validator_for(&schema).expect("the result schema compiles");
        for error in validator.iter_errors(&answer) {
            problems.push(format!("{kind}: {error}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

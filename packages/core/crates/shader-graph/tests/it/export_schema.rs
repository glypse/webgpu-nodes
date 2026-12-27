//! Writes the JSON Schemas of the saved formats and of the command and query
//! surface into `fixtures/schema/`, generated from the serde types. Run with
//! `cargo test -p shader-graph --test it export_schema::`; `schemas_are_up_to_date`
//! fails when a checked-in schema is stale.

use std::fs;
use std::path::{Path, PathBuf};

use schemars::{Schema, SchemaGenerator, schema_for};
use serde_json::{Map, Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::query_results::result_schemas;
use shader_graph::graph::{BatchResult, GraphProject, GroupsFile, command_schema};

fn out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/schema")
}

/// The schemas that are checked in, by file name.
fn schemas() -> Vec<(&'static str, Value)> {
    let project = to_value(schema_for!(GraphProject));
    let groups = to_value(schema_for!(GroupsFile));
    let command = command_schema();
    let batch_result = to_value(schema_for!(BatchResult));
    let query = to_value(schema_for!(Query));
    vec![
        ("project.schema.json", project),
        ("groups.schema.json", groups),
        ("command.schema.json", command),
        ("batch-result.schema.json", batch_result),
        ("query.schema.json", query),
        ("query-results.schema.json", query_results()),
    ]
}

fn to_value(schema: Schema) -> Value {
    serde_json::to_value(schema).expect("a schema is JSON")
}

/// One property per query kind, each the schema of that kind's answer; the
/// definitions the answers share sit under `$defs`.
fn query_results() -> Value {
    let mut generator = SchemaGenerator::default();
    let schemas = result_schemas(&mut generator);
    let mut properties = Map::new();
    for (kind, schema) in schemas {
        properties.insert(kind.to_owned(), to_value(schema));
    }
    let required: Vec<&str> = properties.keys().map(String::as_str).collect();
    let mut root = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "QueryResults",
        "description": "The answer of each query kind, keyed by the kind's name.",
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    });
    let defs = generator.definitions().clone();
    if !defs.is_empty() {
        root["$defs"] = Value::Object(defs);
    }
    root
}

#[test]
fn export_schema() {
    let out = out_dir();
    fs::create_dir_all(&out).expect("the output directory can be created");
    for (name, schema) in schemas() {
        let text = serde_json::to_string_pretty(&schema).expect("a schema serialises");
        fs::write(out.join(name), text).unwrap_or_else(|e| panic!("{name} can't be written: {e}"));
    }
    crate::common::format(&out);
}

#[test]
fn schemas_are_up_to_date() {
    let stale: Vec<&str> = schemas()
        .into_iter()
        .filter_map(|(name, schema)| {
            let on_disk = fs::read_to_string(out_dir().join(name)).ok()?;
            let on_disk: Value = serde_json::from_str(&on_disk).ok()?;
            (on_disk != schema).then_some(name)
        })
        .collect();
    assert!(
        stale.is_empty(),
        "stale or missing schemas: {stale:?}; run `cargo test -p shader-graph --test it export_schema::`"
    );
}

/// The `kind` of each variant of an adjacently tagged enum's schema.
fn kinds(schema: &Value) -> Vec<String> {
    schema["oneOf"]
        .as_array()
        .expect("the enum's variants are a oneOf")
        .iter()
        .map(|variant| {
            variant["properties"]["kind"]["const"]
                .as_str()
                .expect("each variant names its kind")
                .to_owned()
        })
        .collect()
}

#[test]
fn every_query_kind_has_a_result_schema() {
    let query = to_value(schema_for!(Query));
    let mut query_kinds = kinds(&query);
    query_kinds.sort();
    let mut generator = SchemaGenerator::default();
    let mut result_kinds: Vec<String> = result_schemas(&mut generator)
        .into_keys()
        .map(str::to_owned)
        .collect();
    result_kinds.sort();
    assert_eq!(
        query_kinds, result_kinds,
        "each query kind has one result schema"
    );
}

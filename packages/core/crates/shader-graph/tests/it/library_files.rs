//! Every standard library file is a `GroupEntry`, the same shape a groups
//! bundle lists, so each file must validate against the groups schema. Its `version`,
//! which loading takes without hashing, is the hash of its definition.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use shader_graph::graph::{GraphDocument, normalise_document};

#[test]
fn every_library_file_validates_against_the_group_schema() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    let schema_text =
        fs::read_to_string(base.join("../../../../fixtures/schema/groups.schema.json"))
            .expect("the groups schema is checked in");
    let groups_schema: Value =
        serde_json::from_str(&schema_text).expect("the groups schema is JSON");
    let entry_schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$ref": "#/$defs/GroupEntry",
        "$defs": groups_schema["$defs"],
    });
    let validator =
        jsonschema::validator_for(&entry_schema).expect("the group entry schema compiles");

    let mut checked = 0;
    let mut problems = Vec::new();
    for file in fs::read_dir(base.join("src/library")).expect("the library directory exists") {
        let path = file.expect("a directory entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("a library file is readable");
        let mut value: Value = serde_json::from_str(&text).expect("a library file is JSON");
        checked += 1;
        let stored = value
            .as_object_mut()
            .and_then(|file| file.remove("version"))
            .and_then(|version| version.as_str().map(str::to_owned));
        let hashed = shader_graph::library::version_of(&value["definition"]);
        if stored.as_deref() != Some(hashed.as_str()) {
            problems.push(format!(
                "{}: its version {stored:?} isn't the hash of its definition, {hashed}",
                path.display()
            ));
        }
        // Loading takes the definition as the file holds it, so it must already be normalised.
        let stored: GraphDocument = serde_json::from_value(value["definition"].clone())
            .expect("a library definition is a document");
        let mut normalised = stored.clone();
        normalise_document(&mut normalised);
        if normalised != stored {
            problems.push(format!(
                "{}: its definition isn't normalised; `cargo run -p stdlib` writes it so",
                path.display()
            ));
        }
        let current: std::collections::BTreeSet<&str> = shader_graph::library::entries()
            .iter()
            .map(|entry| entry.reference.as_str())
            .collect();
        for reference in group_refs_in(&value["definition"]) {
            if !current.contains(reference.as_str()) {
                problems.push(format!(
                    "{}: it calls {reference}, which isn't the current version of that group; `cargo run -p stdlib` makes it current",
                    path.display()
                ));
            }
        }
        for error in validator.iter_errors(&value) {
            problems.push(format!("{}: {error}", path.display()));
        }
    }
    assert!(
        problems.is_empty(),
        "library files off the schema:\n{}",
        problems.join("\n")
    );
    assert_eq!(checked, shader_graph::library::entries().len());
}

/// Every group ref (`id@version`) written anywhere in `value`.
fn group_refs_in(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) if text.starts_with("std-") && text.contains('@') => {
            vec![text.clone()]
        }
        Value::Array(items) => items.iter().flat_map(group_refs_in).collect(),
        Value::Object(fields) => fields.values().flat_map(group_refs_in).collect(),
        _ => Vec::new(),
    }
}

//! Every standard library file is a `GroupEntry`, the same shape a groups
//! bundle lists, so each file must validate against the groups schema.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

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
        let value: Value = serde_json::from_str(&text).expect("a library file is JSON");
        checked += 1;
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

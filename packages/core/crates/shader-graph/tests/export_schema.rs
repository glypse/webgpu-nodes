//! Writes the JSON Schemas of the saved formats into `fixtures/schema/`, generated
//! from the serde types. Run with `cargo test -p shader-graph --test export_schema`.

use std::fs;
use std::path::Path;

use schemars::{Schema, schema_for};
use shader_graph::graph::{GraphProject, GroupsFile};

mod common;

#[test]
fn export_schema() {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/schema");
    fs::create_dir_all(&out).expect("the output directory can be created");
    write(&out.join("project.schema.json"), &schema_for!(GraphProject));
    write(&out.join("groups.schema.json"), &schema_for!(GroupsFile));
    common::format(&out);
}

fn write(path: &Path, schema: &Schema) {
    let text = serde_json::to_string_pretty(schema).expect("a schema serialises");
    fs::write(path, text).unwrap_or_else(|e| panic!("{} can't be written: {e}", path.display()));
}

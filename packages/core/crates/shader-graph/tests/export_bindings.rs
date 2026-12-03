//! Writes the TypeScript declarations of the wire types into
//! `packages/core/src/generated/`, formatted with `bun fmt`. Run with
//! `cargo test -p shader-graph export_bindings`.

use std::path::Path;

use shader_graph::graph::{
    AppliedWire, Command, GraphDocument, GraphEdge, GraphNode, GraphProject, ModelPatchWire, ProjectSettings,
};
use ts_rs::{Config, TS};

#[test]
fn export_bindings() {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/generated");
    std::fs::create_dir_all(&out).expect("the output directory can be created");
    // Counts and byte sizes cross the wire as JSON numbers, which `bigint` would not match.
    let config = Config::new().with_out_dir(&out).with_large_int("number");
    GraphProject::export_all(&config).expect("GraphProject exports");
    GraphDocument::export_all(&config).expect("GraphDocument exports");
    GraphNode::export_all(&config).expect("GraphNode exports");
    GraphEdge::export_all(&config).expect("GraphEdge exports");
    ProjectSettings::export_all(&config).expect("ProjectSettings exports");
    ModelPatchWire::export_all(&config).expect("ModelPatch exports");
    Command::export_all(&config).expect("Command exports");
    AppliedWire::export_all(&config).expect("the apply result exports");
    format(&out);
}

/// Formats the declarations as the repository's formatter does, so exporting
/// leaves checked-in files unchanged. Without Bun they stay as ts-rs writes them.
fn format(out: &Path) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    match std::process::Command::new("bun")
        .arg("fmt")
        .arg(out)
        .current_dir(&repo)
        .output()
    {
        Ok(output) => assert!(
            output.status.success(),
            "bun fmt failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => eprintln!("the bindings aren't formatted, as bun can't run: {error}"),
    }
}

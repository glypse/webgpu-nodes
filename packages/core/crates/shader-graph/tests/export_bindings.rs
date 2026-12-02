//! Writes the TypeScript declarations of the wire types into
//! `packages/core/src/generated/`. Run with `cargo test -p shader-graph export_bindings`.

use std::path::Path;

use shader_graph::graph::{
    AppliedWire, GraphDocument, GraphEdge, GraphNode, GraphProject, ModelPatchWire, ProjectSettings,
};
use ts_rs::{Config, TS};

#[test]
fn export_bindings() {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/generated");
    std::fs::create_dir_all(&out).expect("the output directory can be created");
    let config = Config::new().with_out_dir(&out);
    GraphProject::export_all(&config).expect("GraphProject exports");
    GraphDocument::export_all(&config).expect("GraphDocument exports");
    GraphNode::export_all(&config).expect("GraphNode exports");
    GraphEdge::export_all(&config).expect("GraphEdge exports");
    ProjectSettings::export_all(&config).expect("ProjectSettings exports");
    ModelPatchWire::export_all(&config).expect("ModelPatch exports");
    AppliedWire::export_all(&config).expect("the apply result exports");
}

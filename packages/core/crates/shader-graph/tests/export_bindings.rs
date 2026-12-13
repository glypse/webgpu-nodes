//! Writes the TypeScript declarations of the wire types into
//! `packages/core/src/generated/`, formatted with `bun fmt`. Run with
//! `cargo test -p shader-graph export_bindings`.

use std::path::Path;

use shader_graph::compatibility::{Incompatibility, NodePath, Requirement, Target};
use shader_graph::export::{
    Export, ExportAsset, ExportContents, ExportFile, ExportMode, ExportOptions, Framework,
    FrameworkInfo, InlinePlayer, Language, Renderer,
};
use shader_graph::graph::GroupsExport;
use shader_graph::graph::query_results::{
    EntryWire, FrameAnalysisWire, FrameLinkWire, FrameValueAnalysisWire, InputDefWire,
    OutdatedLibraryWire, OutputDefWire, PathLabelWire, PrunableGroupWire, SearchResultWire,
    SocketRefWire, SocketsWire, TextureLinkWire, TypeChoiceWire, TypesWire, UniformValueWire,
    VariableChoiceWire, ZoneAnalysisWire, ZoneItemWire,
};
use shader_graph::graph::{
    AppliedWire, BatchResult, Command, GraphDocument, GraphEdge, GraphNode, GraphProject,
    ModelPatchWire, ProjectSettings,
};
use shader_graph::props::PropsSchema;
use ts_rs::{Config, TS};

mod common;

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
    BatchResult::export_all(&config).expect("BatchResult exports");
    PrunableGroupWire::export_all(&config).expect("PrunableGroupWire exports");
    PathLabelWire::export_all(&config).expect("PathLabelWire exports");
    InputDefWire::export_all(&config).expect("InputDefWire exports");
    OutputDefWire::export_all(&config).expect("OutputDefWire exports");
    TypesWire::export_all(&config).expect("TypesWire exports");
    SocketsWire::export_all(&config).expect("SocketsWire exports");
    TypeChoiceWire::export_all(&config).expect("TypeChoiceWire exports");
    VariableChoiceWire::export_all(&config).expect("VariableChoiceWire exports");
    EntryWire::export_all(&config).expect("EntryWire exports");
    SearchResultWire::export_all(&config).expect("SearchResultWire exports");
    ZoneItemWire::export_all(&config).expect("ZoneItemWire exports");
    ZoneAnalysisWire::export_all(&config).expect("ZoneAnalysisWire exports");
    FrameAnalysisWire::export_all(&config).expect("FrameAnalysisWire exports");
    TextureLinkWire::export_all(&config).expect("TextureLinkWire exports");
    FrameLinkWire::export_all(&config).expect("FrameLinkWire exports");
    SocketRefWire::export_all(&config).expect("SocketRefWire exports");
    FrameValueAnalysisWire::export_all(&config).expect("FrameValueAnalysisWire exports");
    UniformValueWire::export_all(&config).expect("UniformValueWire exports");
    OutdatedLibraryWire::export_all(&config).expect("OutdatedLibraryWire exports");
    GroupsExport::export_all(&config).expect("GroupsExport exports");
    AppliedWire::export_all(&config).expect("the apply result exports");
    Target::export_all(&config).expect("Target exports");
    Requirement::export_all(&config).expect("Requirement exports");
    NodePath::export_all(&config).expect("NodePath exports");
    Incompatibility::export_all(&config).expect("Incompatibility exports");
    PropsSchema::export_all(&config).expect("PropsSchema exports");
    Export::export_all(&config).expect("Export exports");
    ExportFile::export_all(&config).expect("ExportFile exports");
    ExportContents::export_all(&config).expect("ExportContents exports");
    ExportAsset::export_all(&config).expect("ExportAsset exports");
    ExportOptions::export_all(&config).expect("ExportOptions exports");
    Renderer::export_all(&config).expect("Renderer exports");
    Language::export_all(&config).expect("Language exports");
    ExportMode::export_all(&config).expect("ExportMode exports");
    InlinePlayer::export_all(&config).expect("InlinePlayer exports");
    Framework::export_all(&config).expect("Framework exports");
    FrameworkInfo::export_all(&config).expect("FrameworkInfo exports");
    common::format(&out);
}

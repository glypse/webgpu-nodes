//! Writes the TypeScript declarations of the wire types into
//! `packages/core/src/generated/`, formatted with `bun fmt`. Run with
//! `cargo test -p shader-graph export_bindings`.

use std::path::Path;

use shader_graph::compatibility::{Incompatibility, NodePath, Requirement, Target};
use shader_graph::export::{
    BodyQuality, Export, ExportAsset, ExportContents, ExportFile, ExportMeta, ExportMode,
    ExportOptions, ExportPoints, ExportTracking, ExportedPlan, Framework, FrameworkInfo,
    InlinePlayer, Language, Renderer,
};
use shader_graph::graph::GroupsExport;
use shader_graph::graph::query_results::{
    EntryWire, FrameAnalysisWire, FrameLinkWire, FrameValueAnalysisWire, InputDefWire,
    LinkAnalysisWire, OutdatedLibraryWire, OutputDefWire, PathLabelWire, PrunableGroupWire,
    SearchResultWire, SocketRefWire, SocketsWire, TextureLinkWire, TypeChoiceWire, TypesWire,
    UniformValueWire, VariableChoiceWire, ZoneAnalysisWire, ZoneItemWire,
};
use shader_graph::graph::{
    AppliedWire, BatchResult, Command, GraphDocument, GraphEdge, GraphNode, GraphProject,
    ModelPatchWire, ProjectSettings,
};
use shader_graph::layout::LayoutGraph;
use shader_graph::props::PropsSchema;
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
    LinkAnalysisWire::export_all(&config).expect("LinkAnalysisWire exports");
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
    ExportTracking::export_all(&config).expect("ExportTracking exports");
    ExportPoints::export_all(&config).expect("ExportPoints exports");
    BodyQuality::export_all(&config).expect("BodyQuality exports");
    Framework::export_all(&config).expect("Framework exports");
    FrameworkInfo::export_all(&config).expect("FrameworkInfo exports");
    LayoutGraph::export_all(&config).expect("LayoutGraph exports");
    ExportedPlan::export_all(&config).expect("the render section exports");
    ExportMeta::export_all(&config).expect("the metadata section exports");
    crate::common::format(&out);
}

/// The export's generated types (the render section and the metadata) are as
/// the Rust that writes them makes them: a stale checked-in file fails here.
#[test]
fn export_types_are_current() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/generated");
    let dir = std::env::temp_dir().join(format!("wgn-export-types-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    let config = Config::new().with_out_dir(&dir).with_large_int("number");
    LayoutGraph::export_all(&config).expect("LayoutGraph exports");
    ExportedPlan::export_all(&config).expect("the render section exports");
    ExportMeta::export_all(&config).expect("the metadata section exports");
    let names: Vec<String> = std::fs::read_dir(&dir)
        .expect("the output")
        .map(|e| {
            e.expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    // Each checked-in file is copied beside the new one and formatted with it, so
    // only the declarations are compared.
    for name in &names {
        std::fs::copy(repo.join(name), dir.join(format!("checked-{name}")))
            .unwrap_or_else(|e| panic!("{name} is checked in: {e}"));
    }
    crate::common::format(&dir);
    for name in &names {
        let generated = std::fs::read_to_string(dir.join(name)).expect("generated");
        let checked = std::fs::read_to_string(dir.join(format!("checked-{name}"))).expect("copied");
        assert_eq!(
            generated, checked,
            "{name} is stale: run `cargo test -p shader-graph --test it export_bindings::`"
        );
    }
    std::fs::remove_dir_all(&dir).expect("the temporary directory is removed");
}

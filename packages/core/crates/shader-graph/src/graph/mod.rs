//! The document model: projects, documents, nodes and links, and the
//! `GraphModel` editing them.

mod batch;
mod commands;
mod document;
mod frames;
mod group_literals;
mod group_order;
pub mod group_text;
mod history;
mod hydrate;
mod ids;
pub use hydrate::normalise_document;
mod import_groups;
pub use import_groups::GroupsExport;
mod kept_answers;
mod limits;
mod link_analysis;
mod model;
mod model_assets;
mod model_custom;
mod model_diagnostics;
mod model_edits;
mod model_frames;
mod model_groups;
mod model_interface;
mod model_preview;
mod model_textures;
mod model_zones;
mod patch;
pub mod queries;
pub mod query_results;
pub use patch::{Applied, AppliedWire, ModelPatch, ModelPatchWire, PatchBase};
mod revisions;
mod settings;
pub mod static_data;
mod validate;

pub use batch::{BatchOp, BatchResult, command_schema};
pub use commands::{Command, CommandError, load_error_json};
pub use document::*;
pub use frames::*;
pub use history::{History, HistoryCounts};
pub use ids::IdSource;
pub use import_groups::*;
pub use limits::*;
pub use model::{
    CacheSizes, GraphModel, NodeClipboard, ProjectSnapshot, TypeChoice, clone_subgraph,
};
pub use model_assets::PlaybackChange;
pub use model_edits::VariableChoice;
pub use model_zones::ZoneNodes;
pub use revisions::DocumentPatch;
pub(crate) use revisions::{DocRecord, NodeRevisions, first_revisions};
pub use settings::*;
pub use validate::*;

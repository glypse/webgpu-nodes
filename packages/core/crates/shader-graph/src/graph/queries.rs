//! The model's reads: a `Query` per read, deserialised from
//! `{ "kind": <variant>, "args": { <named fields> } }` and answered with the
//! query's result as JSON. Fields are camelCase; an optional field may be
//! absent or `null`, and a query with no arguments has no `args`.
//!
//! JSON conventions for results, the same for every query:
//! - `Map<K, V>` is an object keyed by `K`; `Set<string>` is an array, sorted.
//! - `undefined` is an absent property, or `null` as a top-level result.
//! - A path is an array of group node ids, `[]` for the root. Where a query
//!   takes an optional `path`, absent or `null` means the model's current path.
//! - Callbacks become data: `missingAsset` takes the ids of the assets that
//!   have a file, and `searchEntries` searches the whole menu.
//! - Class instances become objects: `frameValueAnalysis` is `{ outputs, links }`,
//!   for the document at the path.
//! - `getProjectJson` returns the saved project as a string.

use rustc_hash::FxHashSet;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::query_results::{
    ById, DocumentTextWire, EntryWire, FrameAnalysisWire, FrameLinkWire, FrameValueAnalysisWire,
    InputDefWire, OutdatedLibraryWire, OutputDefWire, PathLabelWire, PrunableGroupWire,
    SearchResultWire, SocketRefWire, SocketsWire, TextureLinkWire, TypeChoiceWire, TypesWire,
    UniformValueWire, VariableChoiceWire, ZoneAnalysisWire, ZoneItemWire,
};

use super::{ColorSpace, Connection, GROUP_INPUT, GraphDocument, GraphModel, GraphNode, ROOT_ID};
use crate::catalog::{
    AddMenuEntry, Pending, add_menu_entries, connectable_entries, entry_handle_for, search_entries,
};
use crate::compatibility::{Incompatibility, of_plan};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use crate::codegen::{
    CodegenGraph, IgnoredValues, RenderPlan, ShaderOptions, UniformId, UniformValue,
    editable_scopes, generate_render_plan_reusing, has_curve_step, plan_uniform_pairs,
    plan_uniforms_text, reachable_shader_hash, reachable_shader_hash_of, render_plan_wire_json,
    render_plan_wire_text, render_plan_wire_text_shared, uniform_input_value, uniform_node,
};
use crate::evaluate::{Clock, EvalOptions, evaluate_with};
use crate::frame::FrameValueAnalysis;
use crate::types::ResolvedNodeTypes;
use crate::types::{NodeInputDef, NodeOutputDef, WgslType};

/// The arguments of a query that takes an optional path.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathArgs {
    #[serde(default)]
    path: Option<Vec<String>>,
}

/// The arguments of a query that takes an optional document.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentArgs {
    #[serde(default)]
    document: Option<DocumentRef>,
}

/// Variants hold their arguments in an `Option`: serde's adjacently tagged form
/// rejects a struct variant whose `args` is absent, and a query may omit them.
fn optional_path(args: &Option<PathArgs>) -> Option<&[String]> {
    args.as_ref().and_then(|a| a.path.as_deref())
}

fn optional_document(args: &Option<DocumentArgs>) -> Option<&DocumentRef> {
    args.as_ref().and_then(|a| a.document.as_ref())
}

/// One read of the model.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    deny_unknown_fields,
    content = "args",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Query {
    /// The node with this id, as the document stores it, or `null`.
    ResolveNode { node_id: String },
    /// The inputs of a node at a path, with their types and controls.
    ResolveNodeInputs {
        node_id: String,
        #[serde(default)]
        path: Option<Vec<String>>,
    },
    /// The outputs of a node at a path, with their types.
    ResolveNodeOutputs {
        node_id: String,
        #[serde(default)]
        path: Option<Vec<String>>,
    },
    /// The type an input of a node resolves to at a path.
    ResolveInputType {
        node_id: String,
        input_id: String,
        #[serde(default)]
        path: Option<Vec<String>>,
    },
    /// The type an output of a node resolves to at a path.
    ResolveOutputHandleType {
        node_id: String,
        handle_id: String,
        #[serde(default)]
        path: Option<Vec<String>>,
    },
    /// The resolved types of every node of the document at a path.
    TypesAt(Option<PathArgs>),
    /// The resolved sockets and handle types of every node of the document at a path.
    NodeSockets(Option<PathArgs>),
    /// Whether the document at the current or given path is locked.
    IsLocked(Option<PathArgs>),
    /// Whether the document at a group path is locked.
    IsLockedAt { path: Vec<String> },
    /// The inputs each node of the document at a path hides.
    HiddenInputs(Option<PathArgs>),
    /// The label each node of a document shows, by node id.
    NodeLabels(Option<DocumentArgs>),
    /// The label a node shows when it has none of its own.
    DefaultNodeLabel { node_id: String },
    /// The label and lock state of each group along a path.
    PathLabels(Option<PathArgs>),
    /// The types each input of a document at a path may take, and which are forced or inferred.
    TypeChoices(Option<PathArgs>),
    /// The type variables of a document at a path, with the types each may take.
    VariableChoices(Option<PathArgs>),
    /// The add menu entries that can connect to a dragged handle.
    ConnectableEntries { pending: Dragged },
    /// The handle an add menu entry connects to when a link is dragged from `pending`.
    EntryHandleFor { key: String, pending: Dragged },
    /// Whether a connection between two handles would be accepted.
    IsValidConnection { connection: Connection },
    /// A group definition as group text that builds it back (`{ source }`).
    GroupAsText { reference: String },
    /// Every node type and library group the group text can call, each as its signature.
    Signatures,
    /// Works out the output types of `count` library groups from the `from`th on, so the
    /// first menu to need them finds them done. Answers where to go on from.
    WarmLibraryTypes { from: usize, count: usize },
    /// Whether a label is free to use for a group definition.
    IsLabelAvailable {
        label: String,
        #[serde(default)]
        exclude_definition_ref: Option<String>,
    },
    /// The items of a zone, in order.
    GetZoneItems { zone_id: String },
    /// The kind of a zone, or `null` when no zone has this id.
    ZoneKind { zone_id: String },
    /// The outputs of a Render Texture node, in order.
    GetRenderItems { node_id: String },
    /// An asset by id, or `null`.
    Asset { id: String },
    /// How many nodes use each asset, by asset id.
    AssetUsages,
    /// Whether an asset is missing its file. `withFile` lists the ids of the assets that have one.
    MissingAsset { id: String, with_file: Vec<String> },
    /// The label of a library node's group when it instances an older version, or `null`.
    OutdatedLibraryVersion { node_id: String },
    /// Whether the content changed since it was last marked saved.
    HasUnsavedChanges,
    /// The group definitions nothing instances, with the nodes each holds.
    GetPrunableGroups,
    /// The saved project, as its JSON text.
    GetProjectJson,
    /// Every entry of the add menu.
    AddMenuEntries,
    /// The add menu entries that match a search, best first.
    SearchEntries { query: String },
    /// The zones of a document: their pairing, their links and what is invalid.
    ZoneAnalysis(Option<DocumentArgs>),
    /// The frames of a document and the nodes each holds.
    FrameAnalysis(Option<DocumentArgs>),
    /// The texture links of each edge of the document at a path, or `null` for a link that carries no texture.
    PassLinks(Option<PathArgs>),
    /// The render targets of the pass list, by node id.
    PassRenders,
    /// The texture links and frame values of the document at a path (`passLinks` and
    /// `frameValueAnalysis` in one): what changed since the answer with version `since`, or all of
    /// it when that isn't the last one given out for the path.
    LinkAnalysis {
        #[serde(default)]
        path: Option<Vec<String>>,
        #[serde(default)]
        since: Option<u64>,
    },
    /// Which outputs of a document carry a frame value, and which links carry one.
    FrameValueAnalysis(Option<PathArgs>),
    /// The edges of the document at a path that the current targets can't run.
    UnavailableLinks(Option<PathArgs>),
    /// A node's output evaluated on the CPU at a UV, with the given colour space, resolution and clock.
    CpuEvaluate {
        node_id: String,
        handle_id: String,
        color_space: ColorSpace,
        resolution: [f64; 2],
        uv: [f64; 2],
        #[serde(default)]
        clock: Option<Clock>,
    },
    /// The group definition as a groups file, with the assets it uses, or `null`.
    ExportGroups { definition_ref: String },
    /// The nodes and links of a copy of these nodes, or `null`.
    CopyNodes { node_ids: Vec<String> },
    /// Whether a link is invalid for its zone.
    IsEdgeInvalid { edge_id: String },
    /// Why a link is invalid for its zone, or `null` when it isn't.
    ZoneLinkReason { edge_id: String },
    /// The definitions whose unlinked inputs are uniforms the editor can set.
    EditableScopes,
    /// The active area's id, or `null`.
    ActiveArea,
    /// A hash of the shader code the project's reachable nodes generate, skipping `ignored` nodes.
    ReachableShaderHash {
        #[serde(default)]
        ignored: Option<Vec<String>>,
    },
    /// A hash of the shader code a render plan generates with these options.
    PlanShaderHash {
        #[serde(default)]
        options: ShaderOptions,
    },
    /// The render plan the project generates with these options, as its wire form.
    RenderPlan {
        #[serde(default)]
        options: ShaderOptions,
    },
    /// The uniform values of a render plan that changed since the last plan.
    PlanUniformChanges {
        #[serde(default)]
        options: ShaderOptions,
    },
    /// The uniform values of a render plan.
    PlanUniforms {
        #[serde(default)]
        options: ShaderOptions,
    },
    /// The targets the project can't run on, and the nodes that keep it from each.
    Compatibility,
    /// The props schema the project exposes.
    Props,
    /// Every problem the core can detect, in document order, inside the path given (the whole project by default).
    Diagnostics(Option<DiagnosticsArgs>),
    /// A document as group text: its nodes as statements, named or with handles. The document is a key of `definitions` (the root by default).
    DocumentAsText(Option<DocumentTextArgs>),
    /// A Custom Element export of the project (see `export::ExportOptions`).
    ExportProject {
        options: crate::export::ExportOptions,
    },
    /// The ELK graphs a layout command would send to the layout engine, for a build that has none. Laid out and given back in the command's `placements`, they make its layout.
    LayoutGraphs {
        #[schemars(with = "Value")]
        command: Box<super::commands::Command>,
    },
}

/// The arguments of `documentAsText`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentTextArgs {
    /// The document's key in the project's definitions; the root is `__root__`.
    #[serde(default)]
    pub document: Option<String>,
}

/// The arguments of `diagnostics`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiagnosticsArgs {
    /// The group path the problems must be inside. Absent or `[]` is the whole project.
    #[serde(default)]
    pub path: Option<Vec<String>>,
    /// The ids of the assets that have a file. Absent when the caller can't tell, and then no asset's file is reported missing.
    #[serde(default)]
    pub with_file: Option<Vec<String>>,
}

/// A document named by its definition key, or by the path leading to it.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum DocumentRef {
    Definition { definition: String },
    Path(Vec<String>),
}

/// The handle a link drag started from.
#[derive(Debug, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Dragged {
    node_id: String,
    handle_id: String,
    handle_type: HandleRole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HandleRole {
    Source,
    Target,
}

impl From<&Dragged> for Pending {
    fn from(dragged: &Dragged) -> Self {
        Self {
            node: dragged.node_id.clone(),
            handle: dragged.handle_id.clone(),
            from_output: dragged.handle_type == HandleRole::Source,
        }
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum QueryError {
    #[error("invalid query: {0}")]
    Invalid(String),
    #[error("could not serialise the result: {0}")]
    Serialise(String),
}

impl From<serde_json::Error> for QueryError {
    fn from(error: serde_json::Error) -> Self {
        Self::Serialise(error.to_string())
    }
}

pub(crate) fn ser<T: Serialize>(value: &T) -> Result<Value, QueryError> {
    Ok(serde_json::to_value(value)?)
}

/// An input of a node, as the saved-format wire answers it.
pub fn input_def_json(input: &NodeInputDef) -> Result<Value, QueryError> {
    ser(&InputDefWire::from(input))
}

/// An output of a node, as the wire answers it.
pub(crate) fn output_def_json(output: &NodeOutputDef) -> Result<Value, QueryError> {
    ser(&OutputDefWire::from(output))
}

/// An add menu entry, as the wire answers it.
pub fn entry_json(entry: &AddMenuEntry) -> Result<Value, QueryError> {
    ser(&EntryWire::from(entry))
}

pub fn project_json_text(model: &GraphModel) -> Result<String, QueryError> {
    use serde::Serialize as _;
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    model.project().serialize(&mut serializer)?;
    String::from_utf8(out).map_err(|e| QueryError::Serialise(e.to_string()))
}

impl GraphModel {
    /// Answers one read, as described in this module's docs.
    pub fn query(&self, query: &Query) -> Result<Value, QueryError> {
        let result = match query {
            Query::ResolveNode { node_id } => match self.node(node_id) {
                Some(node) => ser::<GraphNode>(node)?,
                None => Value::Null,
            },
            Query::ResolveNodeInputs { node_id, path } => {
                let path = self.path_arg(path.as_deref());
                let inputs: Vec<InputDefWire> = self
                    .resolve_node_inputs_at(node_id, &path)
                    .iter()
                    .map(InputDefWire::from)
                    .collect();
                ser(&inputs)?
            }
            Query::ResolveNodeOutputs { node_id, path } => {
                let path = self.path_arg(path.as_deref());
                let outputs: Vec<OutputDefWire> = self
                    .resolve_node_outputs_at(node_id, &path)
                    .iter()
                    .map(OutputDefWire::from)
                    .collect();
                ser(&outputs)?
            }
            Query::ResolveInputType {
                node_id,
                input_id,
                path,
            } => {
                let path = self.path_arg(path.as_deref());
                ser(&self.resolve_input_type_at(node_id, input_id, &path))?
            }
            Query::ResolveOutputHandleType {
                node_id,
                handle_id,
                path,
            } => {
                let path = self.path_arg(path.as_deref());
                ser(&self.resolve_output_handle_type_at(node_id, handle_id, &path))?
            }
            Query::TypesAt(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self.types_at(&path))?
            }
            Query::NodeSockets(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self.node_sockets(&path))?
            }
            Query::IsLocked(args) => ser(&self.is_locked_at(&self.path_arg(optional_path(args))))?,
            Query::IsLockedAt { path } => ser(&self.is_locked_at(path))?,
            Query::HiddenInputs(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&*self.hidden_inputs_kept(&path))?
            }
            Query::NodeLabels(args) => ser(&self.node_labels(optional_document(args))?)?,
            Query::DefaultNodeLabel { node_id } => ser(&self.default_node_label(node_id))?,
            Query::PathLabels(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self
                    .path_labels(&path)
                    .into_iter()
                    .map(|(id, label, locked)| PathLabelWire { id, label, locked })
                    .collect::<Vec<_>>())?
            }
            Query::TypeChoices(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self.type_choices(&path))?
            }
            Query::VariableChoices(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self.variable_choices_by_node(&path)?)?
            }
            Query::ConnectableEntries { pending } => {
                let entries = add_menu_entries(self);
                let found = connectable_entries(self, &entries, &Pending::from(pending));
                ser(&found.iter().map(EntryWire::from).collect::<Vec<_>>())?
            }
            Query::EntryHandleFor { key, pending } => {
                let entries = add_menu_entries(self);
                let entry = entries
                    .iter()
                    .find(|e| e.key == *key)
                    .ok_or_else(|| QueryError::Invalid(format!("names no menu entry \"{key}\"")))?;
                ser(&entry_handle_for(self, entry, &Pending::from(pending)))?
            }
            Query::IsValidConnection { connection } => ser(&self.is_valid_connection(connection))?,
            Query::GroupAsText { reference } => ser(&self.group_as_text(reference)?)?,
            Query::Signatures => ser(&crate::graph::group_text::signatures())?,
            Query::WarmLibraryTypes { from, count } => {
                ser(&crate::catalog::warm_library_types(self, *from, *count))?
            }
            Query::IsLabelAvailable {
                label,
                exclude_definition_ref,
            } => ser(&self.is_label_available(label, exclude_definition_ref.as_deref()))?,
            Query::GetZoneItems { zone_id } => {
                let items: Vec<ZoneItemWire> = self
                    .zone_items_of(zone_id)
                    .iter()
                    .map(ZoneItemWire::from)
                    .collect();
                ser(&items)?
            }
            Query::ZoneKind { zone_id } => {
                let kind = self
                    .active_zones()
                    .zones
                    .get(zone_id)
                    .map(|zone| zone.kind.id().to_owned());
                ser(&kind)?
            }
            Query::GetRenderItems { node_id } => {
                let items: Vec<ZoneItemWire> = self
                    .render_items_of(node_id)
                    .iter()
                    .map(ZoneItemWire::from)
                    .collect();
                ser(&items)?
            }
            Query::Asset { id } => match self.asset(id) {
                Some(asset) => ser(asset)?,
                None => Value::Null,
            },
            Query::AssetUsages => {
                let usages: ById<usize> = self.asset_usages().into_iter().collect();
                ser(&usages)?
            }
            Query::MissingAsset { id, with_file } => {
                let with_file: FxHashSet<String> = with_file.iter().cloned().collect();
                ser(&self.missing_asset(id, |id| with_file.contains(id)))?
            }
            Query::OutdatedLibraryVersion { node_id } => match self.outdated_library_label(node_id)
            {
                Some(label) => ser(&OutdatedLibraryWire {
                    label,
                    archived: false,
                })?,
                None => Value::Null,
            },
            Query::HasUnsavedChanges => ser(&self.has_unsaved_changes())?,
            Query::GetPrunableGroups => ser(&self
                .prunable_groups()
                .into_iter()
                .map(|g| PrunableGroupWire {
                    reference: g.reference,
                    label: g.label,
                    node_count: g.node_count,
                })
                .collect::<Vec<_>>())?,
            Query::GetProjectJson => ser(&project_json_text(self)?)?,
            Query::AddMenuEntries => {
                let entries: Vec<EntryWire> =
                    add_menu_entries(self).iter().map(EntryWire::from).collect();
                ser(&entries)?
            }
            Query::SearchEntries { query } => {
                let entries = add_menu_entries(self);
                let results: Vec<SearchResultWire> = search_entries(&entries, query, &|_| true)
                    .iter()
                    .map(SearchResultWire::from)
                    .collect();
                ser(&results)?
            }
            Query::ZoneAnalysis(args) => {
                let doc = self.analysed_document(optional_document(args))?;
                ser(&ZoneAnalysisWire::from(&*self.zone_analysis(doc)))?
            }
            Query::FrameAnalysis(args) => {
                let doc = self.analysed_document(optional_document(args))?;
                ser(&FrameAnalysisWire::from(&self.frame_analysis(doc)))?
            }
            Query::PassLinks(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self.pass_links(&path))?
            }
            Query::LinkAnalysis { path, since } => {
                let path = self.path_arg(path.as_deref());
                ser(&self.link_analysis(&path, *since))?
            }
            Query::PassRenders => {
                let renders: ById<SocketRefWire> = self
                    .pass_analysis()
                    .renders()
                    .iter()
                    .map(|(id, socket)| (id.clone(), SocketRefWire::from(socket)))
                    .collect();
                ser(&renders)?
            }
            Query::FrameValueAnalysis(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&self.frame_value_analysis(&path))?
            }
            Query::UnavailableLinks(args) => {
                let path = self.path_arg(optional_path(args));
                ser(&*self.unavailable_links_kept(&path))?
            }
            Query::CpuEvaluate {
                node_id,
                handle_id,
                color_space,
                resolution,
                uv,
                clock,
            } => {
                let options = EvalOptions {
                    color_space: *color_space,
                    resolution: *resolution,
                    clock: clock.unwrap_or_default(),
                };
                let value = evaluate_with(self, node_id, handle_id, &options, *uv)
                    .map_err(|e| QueryError::Serialise(e.to_string()))?;
                ser(&value)?
            }
            Query::ExportGroups { definition_ref } => match self.export_group(definition_ref) {
                Some(export) => ser(&export)?,
                None => Value::Null,
            },
            Query::CopyNodes { node_ids } => match self.copy_nodes(node_ids) {
                Some(clipboard) => ser(&clipboard)?,
                None => Value::Null,
            },
            Query::IsEdgeInvalid { edge_id } => {
                ser(&self.active_zones().invalid_edges.contains(edge_id))?
            }
            Query::ZoneLinkReason { edge_id } => ser(&self
                .active_zones()
                .reasons
                .get(edge_id)
                .map(|r| (*r).to_owned()))?,
            Query::EditableScopes => ser(&editable_scopes(&self.project))?,
            Query::ActiveArea => ser(&self.active_area_id().map(str::to_owned))?,
            Query::ReachableShaderHash { ignored } => {
                let ignored: rustc_hash::FxHashSet<String> =
                    ignored.iter().flatten().cloned().collect();
                ser(&reachable_shader_hash(
                    &self.project,
                    self.assets(),
                    &ignored,
                ))?
            }
            Query::PlanShaderHash { options } => ser(&self.plan_shader_hash(options)?)?,
            Query::RenderPlan { options } => {
                render_plan_wire_json(&self.render_plan(options)?.plan)
            }
            Query::PlanUniformChanges { options } => {
                let plan = self.render_plan(options)?;
                ser(&plan
                    .uniform_changes(&self.project)
                    .iter()
                    .map(|(name, value)| (name.clone(), UniformValueWire::from(value)))
                    .collect::<ById<UniformValueWire>>())?
            }
            Query::PlanUniforms { options } => {
                let plan = self.render_plan(options)?;
                ser(&plan_uniforms_text(&plan.plan, &self.project)
                    .iter()
                    .map(|(name, value)| (name.clone(), UniformValueWire::from(value)))
                    .collect::<ById<UniformValueWire>>())?
            }
            Query::Compatibility => ser(&self.compatibility()?)?,
            Query::Props => ser(&self.props()?)?,
            Query::Diagnostics(args) => {
                let scope = args
                    .as_ref()
                    .and_then(|a| a.path.clone())
                    .unwrap_or_default();
                let with_file: Option<FxHashSet<String>> = args
                    .as_ref()
                    .and_then(|a| a.with_file.as_ref())
                    .map(|ids| ids.iter().cloned().collect());
                ser(&self.diagnostics(&scope, with_file.as_ref()))?
            }
            Query::DocumentAsText(args) => {
                let key = args
                    .as_ref()
                    .and_then(|a| a.document.clone())
                    .unwrap_or_else(|| ROOT_ID.to_owned());
                ser(&self.document_as_text(&key)?)?
            }
            Query::ExportProject { options } => ser(&self
                .export_project(options)
                .map_err(|e| QueryError::Invalid(e.to_string()))?)?,
            Query::LayoutGraphs { command } => ser(&self
                .layout_graphs(command)
                .map_err(|e| QueryError::Invalid(e.to_string()))?)?,
        };
        Ok(result)
    }

    /// The path a query means when it's given none: the current one.
    fn path_arg(&self, path: Option<&[String]>) -> Vec<String> {
        path.map_or_else(|| self.path.clone(), <[String]>::to_vec)
    }

    /// The document a doc-only analysis reads: the one named, or the one at
    /// the path given, or the one at the model's current path when none is.
    fn analysed_document(
        &self,
        document: Option<&DocumentRef>,
    ) -> Result<&GraphDocument, QueryError> {
        match document {
            Some(DocumentRef::Definition { definition }) => {
                self.project.document(definition).ok_or_else(|| {
                    QueryError::Invalid(format!("names no definition \"{definition}\""))
                })
            }
            Some(DocumentRef::Path(path)) => Ok(self.document_at(path)),
            None => Ok(self.document_at(&self.path)),
        }
    }

    /// Every node of the document at `path` with the types it resolves to there.
    fn resolved_types_at(&self, path: &[String]) -> Vec<(String, Rc<ResolvedNodeTypes>)> {
        let doc_ref = self.definition_ref_at(path);
        let bindings = self.view_bindings(&doc_ref, path);
        self.document_at(path)
            .nodes()
            .iter()
            .map(|node| {
                (
                    node.id.clone(),
                    self.resolver.resolve(&self.project, node, &bindings),
                )
            })
            .collect()
    }

    fn types_at(&self, path: &[String]) -> ById<TypesWire> {
        self.resolved_types_at(path)
            .into_iter()
            .map(|(id, types)| (id, TypesWire::from(types.as_ref())))
            .collect()
    }

    /// Each node's inputs, outputs and the type of each handle, for the editor's sockets.
    fn node_sockets(&self, path: &[String]) -> ById<SocketsWire> {
        self.resolved_types_at(path)
            .into_iter()
            .map(|(id, types)| {
                let output_types: ById<WgslType> = types
                    .resolved_outputs
                    .iter()
                    .map(|output| (output.id.clone(), types.output_handle_type(&output.id)))
                    .collect();
                let wire = SocketsWire {
                    inputs: types
                        .resolved_inputs
                        .iter()
                        .map(InputDefWire::from)
                        .collect(),
                    outputs: types
                        .resolved_outputs
                        .iter()
                        .map(OutputDefWire::from)
                        .collect(),
                    input_types: types
                        .input_types
                        .iter()
                        .map(|(input, ty)| (input.clone(), *ty))
                        .collect(),
                    output_types,
                };
                (id, wire)
            })
            .collect()
    }

    /// The inputs each node of the document at `path` hides, for the nodes that hide any.
    pub(crate) fn hidden_inputs_by_node(&self, path: &[String]) -> ById<BTreeSet<String>> {
        let mut out = ById::new();
        for node in self.document_at(path).nodes() {
            let hidden = self.hidden_inputs_at(&node.id, path);
            if !hidden.is_empty() {
                out.insert(node.id.clone(), hidden.into_iter().collect());
            }
        }
        out
    }

    /// The label of each node of a document, the one named or the one at the current path.
    fn node_labels(&self, document: Option<&DocumentRef>) -> Result<ById<String>, QueryError> {
        let doc = self.analysed_document(document)?;
        Ok(doc
            .nodes()
            .iter()
            .map(|node| (node.id.clone(), self.node_label(&node.id)))
            .collect())
    }

    /// The type choice of each node of the document at `path`, for the nodes that have one.
    fn type_choices(&self, path: &[String]) -> ById<TypeChoiceWire> {
        let mut out = ById::new();
        for node in self.document_at(path).nodes() {
            if let Some(choice) = self.type_choice_at(&node.id, path) {
                out.insert(node.id.clone(), TypeChoiceWire::from(&choice));
            }
        }
        out
    }

    /// The variable choices of each node of the document at `path`, for the nodes that have any.
    fn variable_choices_by_node(
        &self,
        path: &[String],
    ) -> Result<ById<Vec<VariableChoiceWire>>, QueryError> {
        let mut out = ById::new();
        for node in self.document_at(path).nodes() {
            let choices = self.variable_choices_at(&node.id, path);
            if !choices.is_empty() {
                out.insert(
                    node.id.clone(),
                    choices.iter().map(VariableChoiceWire::from).collect(),
                );
            }
        }
        Ok(out)
    }

    /// The texture link of each edge of the document at `path`.
    fn pass_links(&self, path: &[String]) -> ById<Option<TextureLinkWire>> {
        let analysis = self.pass_analysis();
        self.document_at(path)
            .edges()
            .iter()
            .map(|edge| {
                let link = analysis
                    .link(path, edge)
                    .as_ref()
                    .map(TextureLinkWire::from);
                (edge.id.clone(), link)
            })
            .collect()
    }

    /// Which outputs of the document at `path` carry a frame value, and which links do.
    fn frame_value_analysis(&self, path: &[String]) -> FrameValueAnalysisWire {
        // What the last plan found of the nodes no edit since reached is not found again.
        let last = self
            .plans
            .0
            .borrow()
            .first()
            .map(|entry| entry.plan.clone());
        let analysis = FrameValueAnalysis::after(
            CodegenGraph {
                project: &self.project,
                resolver: &self.resolver,
            },
            last.as_deref()
                .map(|cached| (&cached.reuse.frame, &cached.plan.frame)),
        );
        let doc = self.document_at(path);
        let mut outputs = ById::new();
        for node in doc.nodes() {
            let mut handles = ById::new();
            for output in self.resolve_node_outputs_at(&node.id, path) {
                let frame = analysis.is_frame_value(path, &node.id, &output.id);
                handles.insert(output.id.clone(), frame);
            }
            outputs.insert(node.id.clone(), handles);
        }
        let links = doc
            .edges()
            .iter()
            .map(|edge| {
                let link = analysis.link(path, edge).as_ref().map(FrameLinkWire::from);
                (edge.id.clone(), link)
            })
            .collect();
        FrameValueAnalysisWire { outputs, links }
    }
}

/// The last render plans made, the latest first. One is reused while the
/// shader hash ignoring the plan's own uniform inputs is what it was made
/// with: an edit to those only changes their values, which `planUniforms`
/// reads from the model. The earlier ones are there for undo and redo, and
/// edits that go back to a graph seen a moment ago.
#[derive(Default)]
pub struct PlanCache(
    RefCell<Vec<CachedPlanEntry>>,
    /// The plan let go of last, dropped by `GraphModel::release_retired_plan` when the caller is
    /// idle, not by the plan that let it go: freeing a graph is work the next answer should not wait on.
    RefCell<Option<CachedPlanEntry>>,
);

impl PlanCache {
    /// The latest plan made.
    pub(crate) fn last(&self) -> Option<Rc<CachedPlan>> {
        self.0.borrow().first().map(|entry| entry.plan.clone())
    }

    /// Moves the plan whose graph is the project's now to the front, if one is kept: an edit
    /// after an undo then starts from the state the undo returned to, not the one it left.
    pub(crate) fn returned_to(
        &self,
        project: &super::GraphProject,
        assets: &[crate::assets::Asset],
    ) {
        let mut entries = self.0.borrow_mut();
        let found = entries.iter_mut().position(|entry| {
            let hash = entry.hash.clone();
            entry.current_hash(project, assets) == hash
        });
        if let Some(at) = found.filter(|&at| at > 0) {
            let entry = entries.remove(at);
            entries.insert(0, entry);
        }
    }

    /// The frame program steps of the plans kept.
    pub(crate) fn steps(&self) -> usize {
        self.0
            .borrow()
            .iter()
            .map(|entry| entry.plan.plan.frame.steps.len())
            .sum()
    }
}

/// How many plans `PlanCache` keeps.
const PLANS_KEPT: usize = 4;

/// The cached plan for `context` whose graph is the project's now, moved to the front.
fn find_plan(
    entries: &mut Vec<CachedPlanEntry>,
    context: &str,
    project: &super::GraphProject,
    assets: &[crate::assets::Asset],
) -> Option<Rc<CachedPlan>> {
    // Plans made with the same ignored values hash the project to the same text: once for them all.
    let mut hashed: Vec<(Rc<IgnoredValues>, String)> = Vec::new();
    let at = entries.iter_mut().position(|entry| {
        entry.context == context && {
            let revision = project.content_revision();
            if entry.current.0 != revision
                && let Some((_, hash)) = hashed
                    .iter()
                    .find(|(ignored, _)| Rc::ptr_eq(ignored, &entry.plan.ignored))
            {
                entry.current = (revision, hash.clone());
            }
            let known = entry.current.0 == revision;
            let current = entry.current_hash(project, assets).to_owned();
            if !known {
                hashed.push((entry.plan.ignored.clone(), current.clone()));
            }
            current == entry.hash
        }
    })?;
    let entry = entries.remove(at);
    let plan = entry.plan.clone();
    entries.insert(0, entry);
    Some(plan)
}

/// Finds uniforms in a list of `(uniform, value)` pairs. A uniform is looked for at the place after the
/// one found last, which is where it is when both lists were made in the same order; a table of
/// the places, by uniform number, is built on the first miss, and then looked in.
struct NameCursor<'a, T> {
    items: &'a [(UniformId, T)],
    next: usize,
    places: Option<Vec<u32>>,
}

impl<'a, T> NameCursor<'a, T> {
    fn new(items: &'a [(UniformId, T)]) -> Self {
        Self {
            items,
            next: 0,
            places: None,
        }
    }

    fn find(&mut self, name: UniformId) -> Option<&'a T> {
        if let Some((found, value)) = self.items.get(self.next)
            && *found == name
        {
            self.next += 1;
            return Some(value);
        }
        let items = self.items;
        let places = self.places.get_or_insert_with(|| {
            let size = items
                .iter()
                .map(|(id, _)| id.index() + 1)
                .max()
                .unwrap_or(0);
            let mut places = vec![u32::MAX; size];
            for (at, (id, _)) in items.iter().enumerate() {
                places[id.index()] = at as u32;
            }
            places
        });
        let at = *places.get(name.index())?;
        if at == u32::MAX {
            return None;
        }
        let at = at as usize;
        self.next = at + 1;
        Some(&items[at].1)
    }
}

struct CachedPlanEntry {
    /// The uniform scopes and settings the plan was made with.
    context: String,
    /// The shader hash with the plan's uniform inputs ignored, as of generation.
    hash: String,
    /// That hash as of the content revision paired with it.
    current: (u64, String),
    plan: Rc<CachedPlan>,
}

impl CachedPlanEntry {
    /// The hash ignoring the plan's uniform inputs, as the project is now.
    fn current_hash(
        &mut self,
        project: &super::GraphProject,
        assets: &[crate::assets::Asset],
    ) -> &str {
        let revision = project.content_revision();
        if self.current.0 != revision {
            let hash = reachable_shader_hash_of(project, assets, &self.plan.ignored);
            self.current = (revision, hash);
        }
        &self.current.1
    }
}

/// A render plan and its JSON. Its uniform values are those of generation;
/// `plan_uniforms` gives the current ones.
pub struct CachedPlan {
    pub plan: RenderPlan,
    /// What the next plan can reuse of this one's frame values.
    pub(crate) reuse: crate::codegen::PlanReuse,
    /// The uniform inputs the plan's hash ignores.
    ignored: Rc<IgnoredValues>,
    json: OnceCell<String>,
    compatibility: OnceCell<Vec<Incompatibility>>,
    /// The frame program lowered to run, made by `lowered_frame`, with what lowering a later
    /// plan's program takes up from.
    lowered: OnceCell<(Rc<frame_ir::Program>, crate::frame::Lowering)>,
    /// The plan this one was made from, whose lowering `lowered_frame` takes up from while that
    /// plan is still kept.
    lowered_from: RefCell<Option<std::rc::Weak<CachedPlan>>>,
    /// The places of the uniform inputs in `plan.uniform_inputs`, by node.
    inputs_by_node: Vec<(Rc<str>, Vec<usize>)>,
    /// The uniform inputs' values as the plan's JSON gives them.
    generated: Rc<UniformReport>,
    /// The uniform inputs' values as last given out, by the JSON or `uniform_changes`.
    reported: RefCell<Rc<UniformReport>>,
}

/// Uniform input values given out, and what they were read from.
#[derive(Clone)]
struct UniformReport {
    content: u64,
    /// The revision of each node of `inputs_by_node` the values were read at.
    revisions: Vec<Option<(u64, u64)>>,
    /// By place in `plan.uniform_inputs`; `None` for one not given out yet.
    values: Vec<Option<UniformValue>>,
}

impl CachedPlan {
    fn new(
        plan: RenderPlan,
        reuse: crate::codegen::PlanReuse,
        ignored: Rc<IgnoredValues>,
        project: &super::GraphProject,
        previous: Option<&Rc<CachedPlan>>,
    ) -> Self {
        let mut by_node: Vec<(Rc<str>, Vec<usize>)> = Vec::new();
        let mut places: rustc_hash::FxHashMap<&str, usize> = rustc_hash::FxHashMap::default();
        for (at, (_, input)) in plan.uniform_inputs.iter().enumerate() {
            let place = *places.entry(&*input.node).or_insert_with(|| {
                by_node.push((input.node.clone(), Vec::new()));
                by_node.len() - 1
            });
            by_node[place].1.push(at);
        }
        let mut given = NameCursor::new(&plan.uniforms);
        let generated = Rc::new(UniformReport {
            content: project.content_revision(),
            revisions: by_node
                .iter()
                .map(|(node, _)| node_revision(project, node))
                .collect(),
            values: plan
                .uniform_inputs
                .iter()
                .map(|(name, _)| given.find(*name).cloned())
                .collect(),
        });
        Self {
            reported: RefCell::new(generated.clone()),
            generated,
            inputs_by_node: by_node,
            plan,
            reuse,
            ignored,
            json: OnceCell::new(),
            compatibility: OnceCell::new(),
            lowered: OnceCell::new(),
            lowered_from: RefCell::new(previous.map(Rc::downgrade)),
        }
    }

    /// How many of the plan's passes were generated, the others being kept from the plan before.
    pub fn passes_made(&self) -> usize {
        self.reuse.made
    }

    /// The plan's frame program lowered to run. Lowered on first use and kept
    /// with the plan, since each player and frame program of it reads the same
    /// result; the steps it has from the plan it was made from are not lowered again when
    /// that plan was. A failure is not kept, so it is reported again on the next call.
    pub fn lowered_frame(&self) -> Result<Rc<frame_ir::Program>, crate::frame::FrameProgramError> {
        if let Some((program, _)) = self.lowered.get() {
            return Ok(program.clone());
        }
        let bodies = crate::frame::loop_bodies(&self.plan.frame);
        let from = self
            .lowered_from
            .borrow_mut()
            .take()
            .and_then(|w| w.upgrade());
        let earlier = from.as_ref().and_then(|from| {
            // Its steps name uniforms by the numbers of its own table.
            if !Rc::ptr_eq(&from.plan.frame.names, &self.plan.frame.names) {
                return None;
            }
            let (program, lowering) = from.lowered.get()?;
            Some(crate::frame::Lowered {
                program: &from.plan.frame,
                lowered: program,
                lowering,
            })
        });
        let (program, lowering) =
            crate::frame::lower_frame_after(&self.plan.frame, &bodies, earlier)?;
        Ok(self
            .lowered
            .get_or_init(|| (Rc::new(program), lowering))
            .0
            .clone())
    }

    /// Gives `plan`, made reusing this one, the project's values of its uniform inputs. A pass or
    /// a frame step it kept holds the values of the plan that first made it, maybe not this one.
    /// This plan's own are the project's for the nodes not edited since; the others are resolved.
    fn take_current_values(&self, plan: &mut RenderPlan, project: &super::GraphProject) {
        // A plan with a table of its own reused nothing, so its values are the project's already,
        // and its numbers mean other uniforms here.
        if !Rc::ptr_eq(&self.plan.frame.names, &plan.frame.names) {
            return;
        }
        let was: rustc_hash::FxHashMap<&str, Option<(u64, u64)>> = self
            .inputs_by_node
            .iter()
            .zip(&self.generated.revisions)
            .map(|((node, _), revision)| (&**node, *revision))
            .collect();
        let mut known = NameCursor::new(&self.plan.uniforms);
        // An input can become another type through a node upstream, with its own node as it was.
        let mut read = NameCursor::new(&self.plan.uniform_inputs);
        let mut inputs = NameCursor::new(&plan.uniform_inputs);
        let mut nodes: rustc_hash::FxHashMap<&str, (bool, Option<(&super::GraphNode, _)>)> =
            rustc_hash::FxHashMap::default();
        for (name, value) in &mut plan.uniforms {
            let Some(input) = inputs.find(*name) else {
                continue;
            };
            let node = &*input.node;
            let (same, resolved) = nodes.entry(node).or_insert_with(|| {
                let now = node_revision(project, node);
                let same = now.is_some() && was.get(node) == Some(&now);
                (same, (!same).then(|| uniform_node(project, node)).flatten())
            });
            match known.find(*name) {
                Some(known) if *same && read.find(*name) == Some(input) => {
                    if value != known {
                        *value = known.clone();
                    }
                }
                _ => {
                    if *same && resolved.is_none() {
                        *resolved = uniform_node(project, node);
                    }
                    *value = uniform_input_value(project, input, resolved.as_ref());
                }
            }
        }
    }

    /// The uniform inputs whose values changed since they were last given out,
    /// by the plan's JSON or by this, with their values now.
    pub fn uniform_changes(&self, project: &super::GraphProject) -> Vec<(String, UniformValue)> {
        let mut shared = self.reported.borrow_mut();
        let content = project.content_revision();
        if shared.content == content {
            return Vec::new();
        }
        let reported = Rc::make_mut(&mut shared);
        reported.content = content;
        let mut changes = Vec::new();
        for (place, (node, inputs)) in self.inputs_by_node.iter().enumerate() {
            let revision = node_revision(project, node);
            if revision.is_some() && reported.revisions[place] == revision {
                continue;
            }
            reported.revisions[place] = revision;
            let resolved = uniform_node(project, node);
            for &at in inputs {
                let (name, input) = &self.plan.uniform_inputs[at];
                let value = uniform_input_value(project, input, resolved.as_ref());
                if reported.values[at].as_ref() != Some(&value) {
                    reported.values[at] = Some(value.clone());
                    changes.push((self.plan.frame.names.name(*name).to_string(), value));
                }
            }
        }
        changes
    }
}

/// The document holding a node, told apart from earlier ones of its key, and
/// the revision the node last changed at in it.
fn node_revision(project: &super::GraphProject, node: &str) -> Option<(u64, u64)> {
    // A root interface input's value is its document's defaults, which no node's revision follows.
    if project.resolve_node(node)?.is(GROUP_INPUT) {
        return None;
    }
    let key = project.definition_ref_of(node)?;
    let record = project.tracker.docs.get(key)?;
    let revision = record.nodes.get(node)?;
    Some((record.born, *revision))
}

/// What a cached plan holds for besides the graph: the uniform scopes and settings.
fn plan_context(
    project: &super::GraphProject,
    options: &ShaderOptions,
) -> Result<String, QueryError> {
    Ok(format!(
        "{:?}|{}|{}|{}|{}|{}",
        options.uniform_scopes,
        options.interface_only,
        options.glsl,
        options.no_folding,
        options.no_hoisting,
        serde_json::to_string(&project.settings)
            .map_err(|e| QueryError::Serialise(e.to_string()))?,
    ))
}

impl Clone for PlanCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl GraphModel {
    /// The shader hash ignoring the uniform inputs of the render plan for
    /// `options`: it changes exactly when that plan has to be made again, so
    /// a front end can key its copy of the plan on it without sending the
    /// plan's uniform inputs back. Makes the plan when none is cached for `options`.
    pub fn plan_shader_hash(&self, options: &ShaderOptions) -> Result<String, QueryError> {
        let context = plan_context(&self.project, options)?;
        {
            let mut cached = self.plans.0.borrow_mut();
            if let Some(entry) = cached.first_mut()
                && entry.context == context
            {
                return Ok(entry.current_hash(&self.project, self.assets()).to_owned());
            }
        }
        self.render_plan(options)?;
        let mut cached = self.plans.0.borrow_mut();
        Ok(cached
            .first_mut()
            .map(|entry| entry.current_hash(&self.project, self.assets()).to_owned())
            .unwrap_or_default())
    }

    /// The render plan for `options`, reused while the shader hash, ignoring
    /// the plan's uniform inputs, is unchanged, as are the uniform scopes and settings.
    pub fn render_plan(&self, options: &ShaderOptions) -> Result<Rc<CachedPlan>, QueryError> {
        let context = plan_context(&self.project, options)?;
        let mut cached = self.plans.0.borrow_mut();
        if let Some(plan) = find_plan(&mut cached, &context, &self.project, self.assets()) {
            return Ok(plan);
        }
        let previous = cached
            .first()
            .filter(|entry| entry.context == context)
            .map(|entry| entry.plan.clone());
        let (mut plan, reuse) = generate_render_plan_reusing(
            CodegenGraph {
                project: &self.project,
                resolver: &self.resolver,
            },
            options,
            previous.as_deref().map(|p| (&p.reuse, &p.plan)),
        )
        .map_err(|e| QueryError::Serialise(e.to_string()))?;
        if let Some(previous) = previous.as_deref() {
            previous.take_current_values(&mut plan, &self.project);
        }
        /// Whether two plans have the same uniform inputs, in any order.
        fn same_inputs(a: &RenderPlan, b: &RenderPlan) -> bool {
            // Names are unique, so are the inputs' pairs: lists made in the same order agree there.
            if a.uniform_inputs.len() != b.uniform_inputs.len() {
                return false;
            }
            if a.uniform_inputs
                .iter()
                .zip(&b.uniform_inputs)
                .all(|((_, x), (_, y))| x.node == y.node && x.input == y.input)
            {
                return true;
            }
            let of_a: rustc_hash::FxHashSet<(&str, &str)> = a
                .uniform_inputs
                .iter()
                .map(|(_, input)| (&*input.node, &*input.input))
                .collect();
            of_a.len() == a.uniform_inputs.len()
                && b.uniform_inputs
                    .iter()
                    .all(|(_, input)| of_a.contains(&(&*input.node, &*input.input)))
        }
        // An edit mostly leaves the plan's uniform inputs as they were, and a Curve's numbers
        // are held by the frame program or not as they were.
        let ignored = match previous.as_deref() {
            Some(previous)
                if same_inputs(&previous.plan, &plan)
                    && !has_curve_step(&previous.plan)
                    && !has_curve_step(&plan) =>
            {
                previous.ignored.clone()
            }
            Some(previous) if same_inputs(&previous.plan, &plan) => {
                let now = IgnoredValues::of_pairs(plan_uniform_pairs(&plan));
                if now.id == previous.ignored.id {
                    previous.ignored.clone()
                } else {
                    Rc::new(now)
                }
            }
            _ => Rc::new(IgnoredValues::of_pairs(plan_uniform_pairs(&plan))),
        };
        let hash = reachable_shader_hash_of(&self.project, self.assets(), &ignored);
        let plan = Rc::new(CachedPlan::new(
            plan,
            reuse,
            ignored,
            &self.project,
            previous.as_ref(),
        ));
        cached.insert(
            0,
            CachedPlanEntry {
                context,
                current: (self.project.content_revision(), hash.clone()),
                hash,
                plan: plan.clone(),
            },
        );
        // At most one plan is let go per call, and it is held until the caller is idle. A second
        // one let go before then is dropped now: the cache never holds more than one of them.
        let kept = PLANS_KEPT.min(cached.len());
        let let_go = cached.split_off(kept);
        drop(cached);
        for entry in let_go {
            let held = self.plans.1.replace(Some(entry));
            drop(held);
        }
        Ok(plan)
    }

    /// Drops the plan the cache let go of last, which the plans kept do not hold. A front end calls
    /// it when it is idle, after the answers it waited for.
    pub fn release_retired_plan(&self) {
        let held = self.plans.1.take();
        drop(held);
    }

    /// The render plan for `options`, and the `renderPlan` query's answer, which is kept with it.
    pub fn render_plan_text(
        &self,
        options: &ShaderOptions,
    ) -> Result<(Rc<CachedPlan>, String), QueryError> {
        let cached = self.render_plan(options)?;
        *cached.reported.borrow_mut() = cached.generated.clone();
        if let Some(text) = cached.json.get() {
            let text = text.clone();
            return Ok((cached, text));
        }
        let text = render_plan_wire_text(&cached.plan)
            .map_err(|e| QueryError::Serialise(e.to_string()))?;
        let text = cached.json.get_or_init(|| text).clone();
        Ok((cached, text))
    }

    /// `render_plan_text` for a front end holding the passes of the plan it was given last, by
    /// serial: the text leaves those out, and the serials of every pass of this plan come back
    /// with it (see `render_plan_wire_text_shared`).
    pub fn render_plan_shared_text(
        &self,
        options: &ShaderOptions,
        kept: &std::collections::HashSet<u64>,
    ) -> Result<(Rc<CachedPlan>, String, Vec<u64>), QueryError> {
        let cached = self.render_plan(options)?;
        *cached.reported.borrow_mut() = cached.generated.clone();
        let (text, serials) = render_plan_wire_text_shared(&cached.plan, kept)
            .map_err(|e| QueryError::Serialise(e.to_string()))?;
        Ok((cached, text, serials))
    }

    /// The targets the project can't run on, and why: derived from the plan the
    /// project generates with its root's inputs as uniforms, as `generate` does.
    pub fn compatibility(&self) -> Result<Vec<Incompatibility>, QueryError> {
        let cached = self.render_plan(&ShaderOptions {
            glsl: false,
            uniform_scopes: vec![ROOT_ID.to_owned()],
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
        })?;
        Ok(cached
            .compatibility
            .get_or_init(|| of_plan(&cached.plan))
            .clone())
    }

    /// The props of the export: the root's interface inputs, with the
    /// bindings that write them, from the plan the project generates with its
    /// root's inputs as uniforms.
    pub fn props(&self) -> Result<crate::props::PropsSchema, QueryError> {
        let cached = self.render_plan(&ShaderOptions {
            glsl: false,
            uniform_scopes: vec![ROOT_ID.to_owned()],
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
        })?;
        Ok(crate::props::of_plan(&self.project, &cached.plan))
    }

    /// The document `key` as group text, with the library's and the project's groups it calls.
    fn document_as_text(&self, key: &str) -> Result<DocumentTextWire, QueryError> {
        let doc = self
            .project
            .document(key)
            .ok_or_else(|| QueryError::Invalid(format!("no document \"{key}\"")))?;
        let zones = self.zone_analysis(doc);
        let (nodes, mut layout) =
            crate::graph::group_text::arrange_document(doc, &zones).map_err(QueryError::Invalid)?;
        for node in doc.nodes().iter().filter(|n| n.node_type == "declare") {
            if !node.data.types.contains_key("declare") {
                let ty = self.resolve_node_output_type_at(&node.id, &[]);
                layout.declare_types.insert(node.id.clone(), ty);
            }
        }
        for node in doc
            .nodes()
            .iter()
            .filter(|n| crate::zones::is_zone_output(&n.node_type))
        {
            for item in node.data.items.iter().flatten() {
                if matches!(item.ty, crate::types::HandleType::Inferred) {
                    let ty = self.resolve_input_type_at(&node.id, &item.id, &[]);
                    layout
                        .item_types
                        .insert((node.id.clone(), item.id.clone()), ty);
                }
            }
        }
        let text = crate::graph::group_text::document_as_text(
            doc,
            &nodes,
            layout,
            &|r: &str| {
                crate::library::entry_for_ref(r)
                    .map(|entry| entry.definition().as_ref())
                    .or_else(|| self.project.document(r))
            },
            crate::graph::group_text::project_group_names(&self.project),
            &self.project.assets,
        )
        .map_err(QueryError::Invalid)?;
        Ok(DocumentTextWire { text })
    }

    fn group_as_text(&self, reference: &str) -> Result<Value, QueryError> {
        let names = crate::graph::group_text::project_group_names(&self.project);
        let own_name = names.get(reference).cloned();
        self.print_group(reference, move |meta, doc, lookup, assets| {
            let meta = crate::graph::group_text::GroupMeta {
                id: own_name.as_deref().unwrap_or(meta.id),
                label: meta.label,
                category: meta.category,
                aliases: meta.aliases,
                section: meta.section,
                search_section: meta.search_section,
            };
            crate::graph::group_text::group_as_text(&meta, doc, lookup, names, assets)
        })
    }

    /// The group `reference` printed by `print`, with its menu metadata, as `{ source }`.
    fn print_group<F>(&self, reference: &str, print: F) -> Result<Value, QueryError>
    where
        F: for<'d> FnOnce(
            &crate::graph::group_text::GroupMeta<'_>,
            &'d GraphDocument,
            crate::graph::group_text::Lookup<'d>,
            &'d [crate::assets::Asset],
        ) -> Result<String, String>,
    {
        let entry = crate::library::entry_for_ref(reference);
        // A library group's file is the definition its version was made from; the
        // project's copy has been normalised with defaults the file leaves out.
        let doc = match entry {
            Some(entry) => entry.definition(),
            None => self
                .project
                .document(reference)
                .ok_or_else(|| QueryError::Invalid(format!("no group \"{reference}\"")))?,
        };
        let id = crate::library::parse_ref(reference).map_or(reference, |(id, _)| id);
        let no_aliases: Vec<String> = Vec::new();
        let meta = crate::graph::group_text::GroupMeta {
            id,
            label: entry
                .map(|e| e.label.as_str())
                .or(doc.label.as_deref())
                .unwrap_or(id),
            category: entry.map_or(doc.category.as_deref().unwrap_or("custom"), |e| {
                e.category.as_str()
            }),
            aliases: entry.map_or(&no_aliases[..], |e| e.aliases.as_slice()),
            section: entry.map_or(&no_aliases[..], |e| e.section.as_slice()),
            search_section: entry.and_then(|e| e.search_section.as_deref()),
        };
        let source = print(
            &meta,
            doc,
            &|r: &str| {
                crate::library::entry_for_ref(r)
                    .map(|entry| entry.definition().as_ref())
                    .or_else(|| self.project.document(r))
            },
            &self.project.assets,
        )
        .map_err(QueryError::Invalid)?;
        Ok(serde_json::json!({ "source": source }))
    }

    /// The answer to a read as JSON text. A render plan's text is kept with the plan.
    pub fn query_text(&self, query: &Query) -> Result<String, QueryError> {
        if let Query::RenderPlan { options } = query {
            return Ok(self.render_plan_text(options)?.1);
        }
        serde_json::to_string(&self.query(query)?).map_err(|e| QueryError::Serialise(e.to_string()))
    }
}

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
use serde_json::{Map, Value, json};

use super::query_results::{OutdatedLibraryWire, PathLabelWire, PrunableGroupWire};
use super::{
    ColorSpace, Connection, GROUP_INPUT, GraphDocument, GraphModel, GraphNode, ROOT_ID, TypeChoice,
    VariableChoice,
};
use crate::catalog::{
    AddMenuEntry, EntryKind, EntryOption, Pending, SearchResult, add_menu_entries,
    connectable_entries, entry_handle_for, search_entries,
};
use crate::compatibility::{Incompatibility, of_plan};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use crate::codegen::{
    CodegenGraph, IgnoredValues, RenderPlan, ShaderOptions, UniformValue, editable_scopes,
    generate_render_plan_reusing, plan_uniforms, reachable_shader_hash, reachable_shader_hash_of,
    render_plan_wire_json, render_plan_wire_text, uniform_input_key, uniform_input_value,
    uniform_node, uniform_value_json,
};
use crate::evaluate::{Clock, EvalOptions, evaluate_with};
use crate::frame::{FrameLink, FrameValueAnalysis};
use crate::graph::FrameAnalysis;
use crate::passes::{SocketRef, TextureLink};
use crate::types::ResolvedNodeTypes;
use crate::types::{
    HandleType, InputControl, NodeInputDef, NodeOutputDef, TypeVariable, WgslType, ZoneItem,
};
use crate::zones::{Zone, ZoneAnalysis};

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
    /// A Custom Element export of the project (see `export::ExportOptions`).
    ExportProject {
        options: crate::export::ExportOptions,
    },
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

pub(crate) fn sorted(ids: impl IntoIterator<Item = String>) -> Value {
    let set: BTreeSet<String> = ids.into_iter().collect();
    json!(set)
}

fn opt_string(value: Option<&String>) -> Value {
    value.map_or(Value::Null, |s| json!(s))
}

/// A type by its saved name (`texture` stays `texture`, unlike its WGSL spelling).
pub(crate) fn wgsl(ty: WgslType) -> Value {
    json!(ty.id())
}

pub fn control_json(control: &InputControl) -> Result<Value, QueryError> {
    Ok(match control {
        InputControl::Number {
            min,
            max,
            soft_min,
            soft_max,
            compiled,
        } => {
            let mut object = Map::new();
            object.insert("kind".into(), json!("number"));
            for (key, value) in [
                ("min", min),
                ("max", max),
                ("softMin", soft_min),
                ("softMax", soft_max),
            ] {
                if let Some(value) = value {
                    object.insert(key.into(), json!(value));
                }
            }
            if *compiled {
                object.insert("compiled".into(), json!(true));
            }
            Value::Object(object)
        }
        InputControl::Toggle { compiled } => {
            let mut object = json!({ "kind": "toggle" });
            if *compiled {
                object["compiled"] = json!(true);
            }
            object
        }
        InputControl::Color => json!({ "kind": "color" }),
        InputControl::Wheel => json!({ "kind": "wheel" }),
        InputControl::Enum { variants } => json!({ "kind": "enum", "variants": ser(variants)? }),
    })
}

pub fn input_def_json(input: &NodeInputDef) -> Result<Value, QueryError> {
    let mut object = Map::new();
    object.insert("id".into(), json!(input.id));
    object.insert("label".into(), json!(input.label));
    object.insert(
        "types".into(),
        Value::Array(input.types.iter().map(|t| wgsl(*t)).collect()),
    );
    if let Some(family) = &input.family {
        object.insert("family".into(), json!(family));
    }
    if input.variadic {
        object.insert("variadic".into(), json!(true));
    }
    if let Some(control) = &input.control {
        object.insert("control".into(), control_json(control)?);
    }
    if input.frame {
        object.insert("frame".into(), json!(true));
    }
    if input.fallback {
        object.insert("fallback".into(), json!(true));
    }
    Ok(Value::Object(object))
}

pub(crate) fn output_def_json(output: &NodeOutputDef) -> Value {
    json!({ "id": output.id, "label": output.label, "type": wgsl(output.ty) })
}

/// A zone item's socket, as the saved format writes a handle without its
/// `type` when that is inferred.
pub(crate) fn zone_item_json(item: &ZoneItem) -> Value {
    let mut object = Map::new();
    object.insert("id".into(), json!(item.id));
    object.insert("label".into(), json!(item.label));
    match &item.ty {
        HandleType::Fixed(ty) => {
            object.insert("type".into(), wgsl(*ty));
        }
        HandleType::Variable { variable } => {
            object.insert("type".into(), json!({ "variable": variable }));
        }
        HandleType::Inferred => {}
    }
    if let Some(format) = &item.format {
        object.insert("format".into(), json!(format));
    }
    if let Some(size) = &item.size {
        object.insert("size".into(), json!(size));
    }
    Value::Object(object)
}

fn type_choice_json(choice: &TypeChoice) -> Value {
    let mut object = json!({
        "types": choice.types.iter().map(|t| wgsl(*t)).collect::<Vec<_>>(),
        "inferable": choice.inferable,
        "inferred": wgsl(choice.inferred),
    });
    if let Some(forced) = choice.forced {
        object["forced"] = wgsl(forced);
    }
    object
}

fn variable_choice_json(choice: &VariableChoice) -> Result<Value, QueryError> {
    let mut object = json!({
        "variable": type_variable_json(&choice.variable)?,
        "type": wgsl(choice.ty),
        "inferred": wgsl(choice.inferred),
        "inferable": choice.inferable,
    });
    if let Some(forced) = choice.forced {
        object["forced"] = wgsl(forced);
    }
    Ok(object)
}

fn type_variable_json(variable: &TypeVariable) -> Result<Value, QueryError> {
    Ok(json!({
        "id": variable.id,
        "name": variable.name,
        "types": variable.types.iter().map(|t| wgsl(*t)).collect::<Vec<_>>(),
    }))
}

pub fn entry_json(entry: &AddMenuEntry) -> Result<Value, QueryError> {
    let mut object = Map::new();
    object.insert("key".into(), json!(entry.key));
    object.insert("label".into(), json!(entry.label));
    object.insert("aliases".into(), json!(entry.aliases));
    if let Some(description) = &entry.description {
        object.insert("description".into(), json!(description));
    }
    object.insert("heading".into(), json!(entry.heading));
    if !entry.section.is_empty() {
        object.insert("section".into(), json!(entry.section));
    }
    if let Some(section) = &entry.search_section {
        object.insert("searchSection".into(), json!(section));
    }
    match &entry.kind {
        EntryKind::Node { node_type } => {
            object.insert("kind".into(), json!("node"));
            object.insert("type".into(), json!(node_type));
        }
        EntryKind::Group { definition_ref } => {
            object.insert("kind".into(), json!("group"));
            object.insert("definitionRef".into(), json!(definition_ref));
        }
        EntryKind::Zone(kind) => {
            object.insert("kind".into(), json!("zone"));
            object.insert("zone".into(), json!(kind.id()));
        }
        EntryKind::Link { source } => {
            object.insert("kind".into(), json!("link"));
            object.insert("source".into(), json!(source));
        }
    }
    if let Some(data) = &entry.data {
        object.insert("data".into(), ser(data)?);
    }
    let choices = entry
        .choices
        .iter()
        .map(|group| group.iter().map(option_json).collect::<Result<Vec<_>, _>>())
        .collect::<Result<Vec<_>, _>>()?;
    object.insert("choices".into(), json!(choices));
    object.insert("disabled".into(), json!(entry.disabled));
    object.insert("deletable".into(), json!(entry.deletable));
    Ok(Value::Object(object))
}

fn option_json(option: &EntryOption) -> Result<Value, QueryError> {
    Ok(json!({
        "label": option.label,
        "data": ser(&option.data)?,
        "isDefault": option.is_default,
    }))
}

pub fn search_result_json(result: &SearchResult) -> Result<Value, QueryError> {
    let mut object = Map::new();
    object.insert("entry".into(), entry_json(&result.entry)?);
    if let Some(alias) = &result.alias {
        object.insert("alias".into(), json!(alias));
    }
    object.insert("labelRanges".into(), flat_ranges(&result.label_ranges));
    object.insert("aliasRanges".into(), flat_ranges(&result.alias_ranges));
    Ok(Value::Object(object))
}

fn flat_ranges(ranges: &[(usize, usize)]) -> Value {
    Value::Array(
        ranges
            .iter()
            .flat_map(|(start, end)| [json!(start), json!(end)])
            .collect(),
    )
}

fn zone_json(zone: &Zone) -> Value {
    json!({
        "id": zone.id,
        "kind": zone.kind.id(),
        "inputId": zone.input_id,
        "outputId": zone.output_id,
        "parent": opt_string(zone.parent.as_ref()),
        "depth": zone.depth,
        "members": sorted(zone.members.iter().cloned()),
    })
}

fn zone_analysis_json(analysis: &ZoneAnalysis) -> Value {
    json!({
        "zones": analysis.zones.iter().map(|(id, zone)| (id.clone(), zone_json(zone))).collect::<Map<_, _>>(),
        "zoneOfBoundary": analysis.zone_of_boundary,
        "nodeZone": analysis.node_zone.iter().map(|(node, zone)| (node.clone(), opt_string(zone.as_ref()))).collect::<Map<_, _>>(),
        "invalidEdges": sorted(analysis.invalid_edges.iter().cloned()),
        "reasons": analysis.reasons.iter().map(|(edge, reason)| (edge.clone(), json!(reason))).collect::<Map<_, _>>(),
        "unpaired": sorted(analysis.unpaired.iter().cloned()),
    })
}

fn frame_analysis_json(analysis: &FrameAnalysis) -> Value {
    json!({
        "frames": analysis.frames.iter().map(|(id, frame)| (id.clone(), json!({
            "id": frame.id,
            "parent": opt_string(frame.parent.as_ref()),
            "depth": frame.depth,
            "children": frame.children,
            "descendants": sorted(frame.descendants.iter().cloned()),
        }))).collect::<Map<_, _>>(),
        "frameOf": analysis.frame_of,
    })
}

fn socket_ref_json(socket: &SocketRef) -> Value {
    json!({ "path": socket.path, "node": socket.node, "handle": socket.handle })
}

fn texture_link_json(link: &TextureLink) -> Value {
    match link {
        TextureLink::Sample => json!({ "kind": "sample" }),
        TextureLink::Render { id } => json!({ "kind": "render", "id": id }),
        TextureLink::Invalid { reason } => json!({ "kind": "invalid", "reason": reason }),
    }
}

fn frame_link_json(link: &FrameLink) -> Value {
    match link {
        FrameLink::Frame => json!({ "kind": "frame" }),
        FrameLink::Invalid { reason } => json!({ "kind": "invalid", "reason": reason }),
    }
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
                let inputs = self.resolve_node_inputs_at(node_id, &path);
                Value::Array(
                    inputs
                        .iter()
                        .map(input_def_json)
                        .collect::<Result<_, _>>()?,
                )
            }
            Query::ResolveNodeOutputs { node_id, path } => {
                let path = self.path_arg(path.as_deref());
                let outputs = self.resolve_node_outputs_at(node_id, &path);
                Value::Array(outputs.iter().map(output_def_json).collect())
            }
            Query::ResolveInputType {
                node_id,
                input_id,
                path,
            } => {
                let path = self.path_arg(path.as_deref());
                wgsl(self.resolve_input_type_at(node_id, input_id, &path))
            }
            Query::ResolveOutputHandleType {
                node_id,
                handle_id,
                path,
            } => {
                let path = self.path_arg(path.as_deref());
                wgsl(self.resolve_output_handle_type_at(node_id, handle_id, &path))
            }
            Query::TypesAt(args) => {
                let path = self.path_arg(optional_path(args));
                self.types_at_json(&path)?
            }
            Query::NodeSockets(args) => {
                let path = self.path_arg(optional_path(args));
                self.node_sockets_json(&path)?
            }
            Query::IsLocked(args) => json!(self.is_locked_at(&self.path_arg(optional_path(args)))),
            Query::IsLockedAt { path } => json!(self.is_locked_at(path)),
            Query::HiddenInputs(args) => {
                let path = self.path_arg(optional_path(args));
                self.hidden_inputs_json(&path)
            }
            Query::NodeLabels(args) => self.node_labels_json(optional_document(args))?,
            Query::DefaultNodeLabel { node_id } => json!(self.default_node_label(node_id)),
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
                self.type_choices_json(&path)
            }
            Query::VariableChoices(args) => {
                let path = self.path_arg(optional_path(args));
                self.variable_choices_json(&path)?
            }
            Query::ConnectableEntries { pending } => {
                let entries = add_menu_entries(self);
                let found = connectable_entries(self, &entries, &Pending::from(pending));
                Value::Array(found.iter().map(entry_json).collect::<Result<_, _>>()?)
            }
            Query::EntryHandleFor { key, pending } => {
                let entries = add_menu_entries(self);
                let entry = entries
                    .iter()
                    .find(|e| e.key == *key)
                    .ok_or_else(|| QueryError::Invalid(format!("names no menu entry \"{key}\"")))?;
                opt_string_value(entry_handle_for(self, entry, &Pending::from(pending)))
            }
            Query::IsValidConnection { connection } => json!(self.is_valid_connection(connection)),
            Query::IsLabelAvailable {
                label,
                exclude_definition_ref,
            } => {
                json!(self.is_label_available(label, exclude_definition_ref.as_deref()))
            }
            Query::GetZoneItems { zone_id } => {
                let items = self.zone_items_of(zone_id);
                Value::Array(items.iter().map(zone_item_json).collect())
            }
            Query::ZoneKind { zone_id } => match self.active_zones().zones.get(zone_id) {
                Some(zone) => json!(zone.kind.id()),
                None => Value::Null,
            },
            Query::GetRenderItems { node_id } => {
                let items = self.render_items_of(node_id);
                Value::Array(items.iter().map(zone_item_json).collect())
            }
            Query::Asset { id } => match self.asset(id) {
                Some(asset) => ser(asset)?,
                None => Value::Null,
            },
            Query::AssetUsages => self
                .asset_usages()
                .into_iter()
                .map(|(id, count)| (id, json!(count)))
                .collect::<Map<_, _>>()
                .into(),
            Query::MissingAsset { id, with_file } => {
                let with_file: FxHashSet<String> = with_file.iter().cloned().collect();
                json!(self.missing_asset(id, |id| with_file.contains(id)))
            }
            Query::OutdatedLibraryVersion { node_id } => match self.outdated_library_label(node_id)
            {
                Some(label) => ser(&OutdatedLibraryWire {
                    label,
                    archived: false,
                })?,
                None => Value::Null,
            },
            Query::HasUnsavedChanges => json!(self.has_unsaved_changes()),
            Query::GetPrunableGroups => ser(&self
                .prunable_groups()
                .into_iter()
                .map(|g| PrunableGroupWire {
                    reference: g.reference,
                    label: g.label,
                    node_count: g.node_count,
                })
                .collect::<Vec<_>>())?,
            Query::GetProjectJson => json!(project_json_text(self)?),
            Query::AddMenuEntries => Value::Array(
                add_menu_entries(self)
                    .iter()
                    .map(entry_json)
                    .collect::<Result<_, _>>()?,
            ),
            Query::SearchEntries { query } => {
                let entries = add_menu_entries(self);
                let results = search_entries(&entries, query, &|_| true);
                Value::Array(
                    results
                        .iter()
                        .map(search_result_json)
                        .collect::<Result<_, _>>()?,
                )
            }
            Query::ZoneAnalysis(args) => {
                let doc = self.analysed_document(optional_document(args))?;
                zone_analysis_json(&self.zone_analysis(doc))
            }
            Query::FrameAnalysis(args) => {
                let doc = self.analysed_document(optional_document(args))?;
                frame_analysis_json(&self.frame_analysis(doc))
            }
            Query::PassLinks(args) => {
                let path = self.path_arg(optional_path(args));
                let analysis = self.pass_analysis();
                let doc = self.document_at(&path);
                let links: Map<String, Value> = doc
                    .edges()
                    .iter()
                    .map(|edge| {
                        let link = analysis
                            .link(&path, edge)
                            .as_ref()
                            .map_or(Value::Null, texture_link_json);
                        (edge.id.clone(), link)
                    })
                    .collect();
                Value::Object(links)
            }
            Query::PassRenders => {
                let renders: Map<String, Value> = self
                    .pass_analysis()
                    .renders()
                    .iter()
                    .map(|(id, socket)| (id.clone(), socket_ref_json(socket)))
                    .collect();
                Value::Object(renders)
            }
            Query::FrameValueAnalysis(args) => {
                let path = self.path_arg(optional_path(args));
                let analysis = FrameValueAnalysis::of(CodegenGraph {
                    project: &self.project,
                    resolver: &self.resolver,
                });
                let doc = self.document_at(&path);
                let mut outputs = Map::new();
                for node in doc.nodes() {
                    let mut handles = Map::new();
                    for output in self.resolve_node_outputs_at(&node.id, &path) {
                        let frame = analysis.is_frame_value(&path, &node.id, &output.id);
                        handles.insert(output.id.clone(), json!(frame));
                    }
                    outputs.insert(node.id.clone(), Value::Object(handles));
                }
                let links: Map<String, Value> = doc
                    .edges()
                    .iter()
                    .map(|edge| {
                        let link = analysis
                            .link(&path, edge)
                            .as_ref()
                            .map_or(Value::Null, frame_link_json);
                        (edge.id.clone(), link)
                    })
                    .collect();
                json!({ "outputs": outputs, "links": links })
            }
            Query::UnavailableLinks(args) => {
                let path = self.path_arg(optional_path(args));
                let doc_ref = self.definition_ref_at(&path);
                sorted(self.unavailable_links(&doc_ref, &path))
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
                json!(self.active_zones().invalid_edges.contains(edge_id))
            }
            Query::ZoneLinkReason { edge_id } => opt_string_value(
                self.active_zones()
                    .reasons
                    .get(edge_id)
                    .map(|r| (*r).to_owned()),
            ),
            Query::EditableScopes => json!(editable_scopes(&self.project)),
            Query::ActiveArea => opt_string_value(self.active_area_id().map(str::to_owned)),
            Query::ReachableShaderHash { ignored } => {
                let ignored: rustc_hash::FxHashSet<String> =
                    ignored.iter().flatten().cloned().collect();
                json!(reachable_shader_hash(
                    &self.project,
                    self.assets(),
                    &ignored
                ))
            }
            Query::PlanShaderHash { options } => json!(self.plan_shader_hash(options)?),
            Query::RenderPlan { options } => {
                render_plan_wire_json(&self.render_plan(options)?.plan)
            }
            Query::PlanUniformChanges { options } => {
                let plan = self.render_plan(options)?;
                Value::Object(
                    plan.uniform_changes(&self.project)
                        .iter()
                        .map(|(name, value)| (name.clone(), uniform_value_json(value)))
                        .collect(),
                )
            }
            Query::PlanUniforms { options } => {
                let plan = self.render_plan(options)?;
                Value::Object(
                    plan_uniforms(&plan.plan, &self.project)
                        .iter()
                        .map(|(name, value)| {
                            (name.clone(), crate::codegen::uniform_value_json(value))
                        })
                        .collect(),
                )
            }
            Query::Compatibility => ser(&self.compatibility()?)?,
            Query::Props => ser(&self.props()?)?,
            Query::ExportProject { options } => ser(&self
                .export_project(options)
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

    fn types_at_json(&self, path: &[String]) -> Result<Value, QueryError> {
        let mut out = Map::new();
        for (id, types) in self.resolved_types_at(path) {
            let input_types: Map<String, Value> = types
                .input_types
                .iter()
                .map(|(input, ty)| (input.clone(), wgsl(*ty)))
                .collect();
            let mut object = json!({
                "inputTypes": input_types,
                "outputType": wgsl(types.output_type),
                "resolvedInputs": types.resolved_inputs.iter().map(input_def_json).collect::<Result<Vec<_>, _>>()?,
                "resolvedOutputs": types.resolved_outputs.iter().map(output_def_json).collect::<Vec<_>>(),
            });
            if let Some(bindings) = &types.bindings {
                object["bindings"] = bindings
                    .iter()
                    .map(|(variable, ty)| (variable.clone(), wgsl(*ty)))
                    .collect::<Map<_, _>>()
                    .into();
            }
            out.insert(id, object);
        }
        Ok(Value::Object(out))
    }

    /// The inputs each node of the document at `path` hides, for the nodes that hide any.
    fn hidden_inputs_json(&self, path: &[String]) -> Value {
        let mut out = Map::new();
        for node in self.document_at(path).nodes() {
            let hidden = self.hidden_inputs_at(&node.id, path);
            if !hidden.is_empty() {
                out.insert(node.id.clone(), sorted(hidden));
            }
        }
        Value::Object(out)
    }

    /// The label of each node of a document, the one named or the one at the current path.
    fn node_labels_json(&self, document: Option<&DocumentRef>) -> Result<Value, QueryError> {
        let doc = self.analysed_document(document)?;
        Ok(Value::Object(
            doc.nodes()
                .iter()
                .map(|node| (node.id.clone(), json!(self.node_label(&node.id))))
                .collect(),
        ))
    }

    /// The type choice of each node of the document at `path`, for the nodes that have one.
    fn type_choices_json(&self, path: &[String]) -> Value {
        let mut out = Map::new();
        for node in self.document_at(path).nodes() {
            if let Some(choice) = self.type_choice_at(&node.id, path) {
                out.insert(node.id.clone(), type_choice_json(&choice));
            }
        }
        Value::Object(out)
    }

    /// The variable choices of each node of the document at `path`, for the nodes that have any.
    fn variable_choices_json(&self, path: &[String]) -> Result<Value, QueryError> {
        let mut out = Map::new();
        for node in self.document_at(path).nodes() {
            let choices = self.variable_choices_at(&node.id, path);
            if !choices.is_empty() {
                let items = choices
                    .iter()
                    .map(variable_choice_json)
                    .collect::<Result<Vec<_>, _>>()?;
                out.insert(node.id.clone(), Value::Array(items));
            }
        }
        Ok(Value::Object(out))
    }

    /// Each node's inputs, outputs and the type of each handle, for the editor's sockets.
    fn node_sockets_json(&self, path: &[String]) -> Result<Value, QueryError> {
        let mut out = Map::new();
        for (id, types) in self.resolved_types_at(path) {
            let outputs: Map<String, Value> = types
                .resolved_outputs
                .iter()
                .map(|output| {
                    (
                        output.id.clone(),
                        wgsl(types.output_handle_type(&output.id)),
                    )
                })
                .collect();
            out.insert(
                id,
                json!({
                    "inputs": types.resolved_inputs.iter().map(input_def_json).collect::<Result<Vec<_>, _>>()?,
                    "outputs": types.resolved_outputs.iter().map(output_def_json).collect::<Vec<_>>(),
                    "inputTypes": types.input_types.iter().map(|(input, ty)| (input.clone(), wgsl(*ty))).collect::<Map<_, _>>(),
                    "outputTypes": outputs,
                }),
            );
        }
        Ok(Value::Object(out))
    }
}

fn opt_string_value(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

/// The last render plans made, the latest first. One is reused while the
/// shader hash ignoring the plan's own uniform inputs is what it was made
/// with: an edit to those only changes their values, which `planUniforms`
/// reads from the model. The earlier ones are there for undo and redo, and
/// edits that go back to a graph seen a moment ago.
#[derive(Default)]
pub struct PlanCache(RefCell<Vec<CachedPlanEntry>>);

impl PlanCache {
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
    let at = entries.iter_mut().position(|entry| {
        entry.context == context && {
            let hash = entry.hash.clone();
            entry.current_hash(project, assets) == hash
        }
    })?;
    let entry = entries.remove(at);
    let plan = entry.plan.clone();
    entries.insert(0, entry);
    Some(plan)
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
    reuse: crate::codegen::PlanReuse,
    /// The uniform inputs the plan's hash ignores.
    ignored: Rc<IgnoredValues>,
    json: OnceCell<String>,
    compatibility: OnceCell<Vec<Incompatibility>>,
    /// The places of the uniform inputs in `plan.uniform_inputs`, by node.
    inputs_by_node: Vec<(String, Vec<usize>)>,
    /// The uniform inputs' values as the plan's JSON gives them.
    generated: UniformReport,
    /// The uniform inputs' values as last given out, by the JSON or `uniform_changes`.
    reported: RefCell<UniformReport>,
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
    ) -> Self {
        let mut by_node: Vec<(String, Vec<usize>)> = Vec::new();
        let mut places: rustc_hash::FxHashMap<&str, usize> = rustc_hash::FxHashMap::default();
        for (at, (_, input)) in plan.uniform_inputs.iter().enumerate() {
            let place = *places.entry(input.node.as_str()).or_insert_with(|| {
                by_node.push((input.node.clone(), Vec::new()));
                by_node.len() - 1
            });
            by_node[place].1.push(at);
        }
        let given: rustc_hash::FxHashMap<&str, &UniformValue> = plan
            .uniforms
            .iter()
            .map(|(name, value)| (name.as_str(), value))
            .collect();
        let generated = UniformReport {
            content: project.content_revision(),
            revisions: by_node
                .iter()
                .map(|(node, _)| node_revision(project, node))
                .collect(),
            values: plan
                .uniform_inputs
                .iter()
                .map(|(name, _)| given.get(name.as_str()).map(|value| (*value).clone()))
                .collect(),
        };
        Self {
            reported: RefCell::new(generated.clone()),
            generated,
            inputs_by_node: by_node,
            plan,
            reuse,
            ignored,
            json: OnceCell::new(),
            compatibility: OnceCell::new(),
        }
    }

    /// The uniform inputs whose values changed since they were last given out,
    /// by the plan's JSON or by this, with their values now.
    pub fn uniform_changes(&self, project: &super::GraphProject) -> Vec<(String, UniformValue)> {
        let mut reported = self.reported.borrow_mut();
        let content = project.content_revision();
        if reported.content == content {
            return Vec::new();
        }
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
                    changes.push((name.clone(), value));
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
        "{:?}|{}|{}",
        options.uniform_scopes,
        options.glsl,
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
        let (plan, reuse) = generate_render_plan_reusing(
            CodegenGraph {
                project: &self.project,
                resolver: &self.resolver,
            },
            options,
            previous.as_deref().map(|p| (&p.reuse, &p.plan)),
        )
        .map_err(|e| QueryError::Serialise(e.to_string()))?;
        /// Whether two plans have the same uniform inputs, in any order.
        fn same_inputs(a: &RenderPlan, b: &RenderPlan) -> bool {
            if a.uniform_inputs.len() != b.uniform_inputs.len() {
                return false;
            }
            let of_a: rustc_hash::FxHashSet<(&str, &str)> = a
                .uniform_inputs
                .iter()
                .map(|(_, input)| (input.node.as_str(), input.input.as_str()))
                .collect();
            of_a.len() == a.uniform_inputs.len()
                && b.uniform_inputs
                    .iter()
                    .all(|(_, input)| of_a.contains(&(input.node.as_str(), input.input.as_str())))
        }
        // An edit mostly leaves the plan's uniform inputs as they were.
        let ignored = match previous.as_deref() {
            Some(previous) if same_inputs(&previous.plan, &plan) => previous.ignored.clone(),
            _ => Rc::new(IgnoredValues::new(
                &plan
                    .uniform_inputs
                    .iter()
                    .map(|(_, input)| uniform_input_key(&input.node, &input.input))
                    .collect(),
            )),
        };
        let hash = reachable_shader_hash_of(&self.project, self.assets(), &ignored);
        let plan = Rc::new(CachedPlan::new(plan, reuse, ignored, &self.project));
        cached.insert(
            0,
            CachedPlanEntry {
                context,
                current: (self.project.content_revision(), hash.clone()),
                hash,
                plan: plan.clone(),
            },
        );
        cached.truncate(PLANS_KEPT);
        Ok(plan)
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

    /// The targets the project can't run on, and why: derived from the plan the
    /// project generates with its root's inputs as uniforms, as `generate` does.
    pub fn compatibility(&self) -> Result<Vec<Incompatibility>, QueryError> {
        let cached = self.render_plan(&ShaderOptions {
            glsl: false,
            uniform_scopes: vec![ROOT_ID.to_owned()],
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
        })?;
        Ok(crate::props::of_plan(&self.project, &cached.plan))
    }

    /// The answer to a read as JSON text. A render plan's text is kept with the plan.
    pub fn query_text(&self, query: &Query) -> Result<String, QueryError> {
        if let Query::RenderPlan { options } = query {
            return Ok(self.render_plan_text(options)?.1);
        }
        serde_json::to_string(&self.query(query)?).map_err(|e| QueryError::Serialise(e.to_string()))
    }
}

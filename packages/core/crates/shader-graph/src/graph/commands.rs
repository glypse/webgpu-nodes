//! The model's edits as data: `{ "kind": <variant>, "args": { <named fields> } }`,
//! deserialised into a `Command` and applied by `GraphModel::apply`. Fields are
//! camelCase and named after the model method each command calls. An optional
//! field may be absent or `null`; a command with no arguments has no `args`, and
//! a command whose arguments are all optional may omit them.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use super::queries::Dragged;
use super::{
    Applied, Connection, GraphModel, GraphNode, GraphProject, GroupImport, GroupSide, GroupsFile,
    LoadError, NodeClipboard, PlaybackChange, Point,
};
use super::{GraphIssue, ProjectSettings, Viewport};
use crate::assets::Asset;
use crate::catalog::{AddMenuEntry, Pending};
use crate::curve::CurvePoint;
use crate::layout::{LayoutOptions, LayoutSpacing, NodeSize};
use crate::passes::{ItemSizeMode, TextureFormat};
use crate::types::{
    ColorDisplay, CustomSockets, EnumVariant, HandleFile, HandleType, InputOwner, InputValue,
    NodeData, SavedHandleType, TypeOwner, WgslType, ZoneItem,
};
use crate::zones::ZoneKind;
use graph_math::ramp::RampStop;

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CommandError {
    #[error("invalid command: {0}")]
    Invalid(String),
    #[error("{0}")]
    Layout(String),
    #[error("couldn't serialise the result: {0}")]
    Serialize(String),
}

/// Arguments of `setActiveArea`; an absent `id` means no active area.
#[derive(Debug, Deserialize, ts_rs::TS)]
pub struct SetActiveAreaArgs {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub id: Option<String>,
}

/// Arguments of `layoutDocument`.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct LayoutDocumentArgs {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub definition_ref: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub options: Option<LayoutRequest>,
}

/// Arguments of `layoutSelection` and `layoutProject`.
#[derive(Debug, Deserialize, ts_rs::TS)]
pub struct LayoutOptionsArgs {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub options: Option<LayoutRequest>,
}

/// A layout command's options: the nodes to lay out, the spacing over the
/// defaults, and the drawn sizes of nodes by id.
#[derive(Debug, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct LayoutRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub node_ids: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub spacing: Option<SpacingRequest>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub measured: BTreeMap<String, NodeSize>,
}

#[derive(Debug, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct SpacingRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub between_layers: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub between_nodes: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub zone_padding: Option<f64>,
}

/// A custom node's socket side.
#[derive(Clone, Copy, Debug, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
pub enum CustomSocketSide {
    Inputs,
    Outputs,
}

/// An `addHandle` command's optional variants and owner.
#[derive(Clone, Debug, Default, Deserialize, ts_rs::TS)]
pub struct AddHandleOptions {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub variants: Option<Vec<EnumVariant>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub owner: Option<InputOwner>,
}

/// The `range` of `setHandleRange`; an absent bound is unbounded.
#[derive(Debug, Deserialize, ts_rs::TS)]
pub struct HandleRange {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub min: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max: Option<f64>,
}

/// The fields `setTypeVariable` changes; absent ones are kept.
#[derive(Debug, Deserialize, ts_rs::TS)]
pub struct TypeVariablePatch {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub name: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub types: Option<Vec<WgslType>>,
}

/// The menu entry `addMenuEntry` names by its key, with the node data it's given
/// in place of the entry's own.
#[derive(Debug, Deserialize, ts_rs::TS)]
pub struct MenuEntryChoice {
    pub key: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub data: Option<NodeData>,
}

/// One cut `rerouteEdges` makes: an edge and the point it's rerouted through.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct EdgeCut {
    pub edge_id: String,
    pub position: Point,
}

/// `updateNodeData`'s options; `retype` defaults to on.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct RetypeOption {
    #[serde(default = "retype_default")]
    #[ts(optional = nullable)]
    pub retype: bool,
}

fn retype_default() -> bool {
    true
}

/// The fields of a node's data `updateNodeData` sets. A key that's absent keeps
/// the node's value; a nullable field given as `null` is cleared.
#[derive(Debug, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeDataPatch {
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    label: Option<Option<String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    values: Option<BTreeMap<String, InputValue>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    settings: Option<BTreeMap<String, String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    types: Option<BTreeMap<String, WgslType>>,
    #[ts(as = "Option<Vec<HandleFile<SavedHandleType>>>")]
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    items: Option<Option<Vec<ZoneItem>>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    paired_output: Option<Option<String>>,
    #[serde(default, deserialize_with = "given_max_iterations")]
    #[ts(optional)]
    max_iterations: Option<Option<u32>>,
    #[serde(default, deserialize_with = "given_cases")]
    #[ts(optional)]
    cases: Option<Option<u32>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    curve: Option<Option<Vec<CurvePoint>>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    ramp: Option<Option<Vec<RampStop>>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    code: Option<Option<String>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    sockets: Option<Option<CustomSockets>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    note: Option<Option<String>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    tint: Option<Option<crate::graph::FrameTint>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    hide_links: Option<Option<bool>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    hide_unlinked: Option<Option<bool>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    asset: Option<Option<String>>,
    #[serde(default, deserialize_with = "given")]
    #[ts(optional)]
    playback: Option<Option<crate::assets::VideoPlayback>>,
}

impl NodeDataPatch {
    fn apply_to(&self, data: &mut NodeData) {
        if let Some(value) = &self.label {
            data.label = value.clone();
        }
        if let Some(value) = &self.values {
            data.values = value.clone();
        }
        if let Some(value) = &self.settings {
            data.settings = value.clone();
        }
        if let Some(value) = &self.types {
            data.types = value.clone();
        }
        if let Some(value) = &self.items {
            data.items = value.clone();
        }
        if let Some(value) = &self.paired_output {
            data.paired_output = value.clone();
        }
        if let Some(value) = self.max_iterations {
            data.max_iterations = value;
        }
        if let Some(value) = self.cases {
            data.cases = value;
        }
        if let Some(value) = &self.curve {
            data.curve = value.clone();
        }
        if let Some(value) = &self.ramp {
            data.ramp = value.clone();
        }
        if let Some(value) = &self.code {
            data.code = value.clone();
        }
        if let Some(value) = &self.sockets {
            data.sockets = value.clone();
        }
        if let Some(value) = &self.note {
            data.note = value.clone();
        }
        if let Some(value) = self.tint {
            data.tint = value;
        }
        if let Some(value) = self.hide_links {
            data.hide_links = value;
        }
        if let Some(value) = self.hide_unlinked {
            data.hide_unlinked = value;
        }
        if let Some(value) = &self.asset {
            data.asset = value.clone();
        }
        if let Some(value) = self.playback {
            data.playback = value;
        }
    }
}

/// Deserialises a field that was given, even as `null`.
fn given<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn given_max_iterations<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<u32>>, D::Error> {
    crate::types::max_iterations_bound(deserializer).map(Some)
}

fn given_cases<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<u32>>, D::Error> {
    crate::types::cases_bound(deserializer).map(Some)
}

/// A socket type where `null` means an inferred one.
fn inferred_if_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<HandleType, D::Error> {
    Ok(Option::<HandleType>::deserialize(deserializer)?.unwrap_or(HandleType::Inferred))
}

/// One edit or action of the model.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(
    tag = "kind",
    content = "args",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Command {
    SetViewport {
        key: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        viewport: Option<Viewport>,
    },
    LoadFromString {
        text: String,
    },
    Undo,
    Redo,
    BeginGesture,
    EndGesture,
    RecordHistory,
    MarkSaved,
    SetActiveArea(Option<SetActiveAreaArgs>),
    UpdateSettings {
        settings: ProjectSettings,
    },
    SetScreen {
        #[ts(type = "unknown")]
        screen: Value,
    },
    SetAreaEditor {
        id: String,
        #[ts(type = "unknown")]
        editor: Value,
    },
    SetAreaPath {
        id: String,
        path: Vec<String>,
    },
    EnterGroup {
        group_node_id: String,
    },
    ExitGroup,
    JumpToPath {
        path: Vec<String>,
    },
    UpdateNodeData {
        node_id: String,
        patch: NodeDataPatch,
        #[serde(default)]
        #[ts(optional = nullable)]
        options: Option<RetypeOption>,
    },
    SetInputValue {
        node_id: String,
        input: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        value: Option<InputValue>,
    },
    SetCurve {
        node_id: String,
        curve: Vec<CurvePoint>,
    },
    SetSetting {
        node_id: String,
        key: String,
        value: String,
    },
    CreateZone {
        kind: ZoneKind,
        position: Point,
    },
    CreateRepeatZone {
        position: Point,
    },
    CreateSimulationZone {
        position: Point,
    },
    AddZoneItem {
        zone_id: String,
        #[serde(deserialize_with = "inferred_if_null")]
        #[ts(as = "Option<SavedHandleType>")]
        ty: HandleType,
        #[serde(default)]
        #[ts(optional = nullable)]
        label: Option<String>,
    },
    RemoveZoneItem {
        zone_id: String,
        item_id: String,
    },
    RenameZoneItem {
        zone_id: String,
        item_id: String,
        label: String,
    },
    SetZoneItemType {
        zone_id: String,
        item_id: String,
        #[serde(deserialize_with = "inferred_if_null")]
        #[ts(as = "Option<SavedHandleType>")]
        ty: HandleType,
    },
    SetZoneItemFormat {
        zone_id: String,
        item_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        format: Option<TextureFormat>,
    },
    SetZoneItemSize {
        zone_id: String,
        item_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        size: Option<ItemSizeMode>,
    },
    MoveZoneItem {
        zone_id: String,
        item_id: String,
        offset: isize,
    },
    SetZoneMaxIterations {
        zone_id: String,
        max: u32,
    },
    ConnectNewZoneItem {
        connection: Connection,
    },
    ImportGroups {
        files: Vec<GroupsFile>,
    },
    GroupSelection {
        selected: Vec<String>,
    },
    UngroupSelection {
        selected: Vec<String>,
    },
    DeepClone {
        node_id: String,
    },
    AddFromLibrary {
        definition_ref: String,
        position: Point,
        #[serde(default)]
        #[ts(optional = nullable)]
        data: Option<NodeData>,
    },
    CreateGroup {
        position: Point,
    },
    SetGroupLabel {
        node_id: String,
        label: String,
    },
    DeleteDefinition {
        definition_ref: String,
    },
    PruneUnusedDefinitions,
    SetHandleLabel {
        definition_ref: String,
        side: GroupSide,
        handle_id: String,
        label: String,
    },
    AddHandle {
        definition_ref: String,
        side: GroupSide,
        #[serde(deserialize_with = "inferred_if_null")]
        #[ts(as = "Option<SavedHandleType>")]
        ty: HandleType,
        #[serde(default)]
        #[ts(optional = nullable)]
        options: Option<AddHandleOptions>,
    },
    AddBoundaryHandle {
        node_id: String,
        #[serde(deserialize_with = "inferred_if_null")]
        #[ts(as = "Option<SavedHandleType>")]
        ty: HandleType,
    },
    SetHandleDisplay {
        definition_ref: String,
        handle_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        display: Option<ColorDisplay>,
    },
    SetHandleTypeOwner {
        definition_ref: String,
        handle_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        type_owner: Option<TypeOwner>,
    },
    SetVariantsBy {
        definition_ref: String,
        handle_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        variable_id: Option<String>,
    },
    SetVariantOffered {
        definition_ref: String,
        handle_id: String,
        #[ts(type = "number")]
        value: i64,
        ty: WgslType,
        offered: bool,
    },
    SetHandleCompiled {
        definition_ref: String,
        handle_id: String,
        compiled: bool,
    },
    SetHandleRange {
        definition_ref: String,
        handle_id: String,
        range: HandleRange,
    },
    SetHandleDefault {
        definition_ref: String,
        handle_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        value: Option<InputValue>,
    },
    SetHandleType {
        definition_ref: String,
        side: GroupSide,
        handle_id: String,
        #[serde(deserialize_with = "inferred_if_null")]
        #[ts(as = "Option<SavedHandleType>")]
        ty: HandleType,
    },
    AddTypeVariable {
        definition_ref: String,
        types: Vec<WgslType>,
    },
    SetTypeVariable {
        definition_ref: String,
        variable_id: String,
        patch: TypeVariablePatch,
    },
    RemoveTypeVariable {
        definition_ref: String,
        variable_id: String,
    },
    SetVariableType {
        node_id: String,
        variable_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        ty: Option<WgslType>,
    },
    SetHandleVariants {
        definition_ref: String,
        handle_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        variants: Option<Vec<EnumVariant>>,
    },
    RemoveHandle {
        definition_ref: String,
        side: GroupSide,
        handle_id: String,
    },
    SetCustomCode {
        node_id: String,
        code: String,
    },
    AddCustomSocket {
        node_id: String,
        side: CustomSocketSide,
        ty: WgslType,
    },
    RemoveCustomSocket {
        node_id: String,
        side: CustomSocketSide,
        socket_id: String,
    },
    RenameCustomSocket {
        node_id: String,
        side: CustomSocketSide,
        socket_id: String,
        label: String,
    },
    SetCustomSocketType {
        node_id: String,
        side: CustomSocketSide,
        socket_id: String,
        ty: WgslType,
    },
    MoveCustomSocket {
        node_id: String,
        side: CustomSocketSide,
        socket_id: String,
        offset: isize,
    },
    SetIndexSwitchCases {
        node_id: String,
        #[ts(type = "number")]
        count: i64,
    },
    SetColorRamp {
        node_id: String,
        stops: Vec<RampStop>,
        #[serde(default)]
        #[ts(optional = nullable)]
        colors: Option<BTreeMap<String, InputValue>>,
    },
    AddRenderItem {
        node_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        ty: Option<WgslType>,
        #[serde(default)]
        #[ts(optional = nullable)]
        format: Option<TextureFormat>,
    },
    RemoveRenderItem {
        node_id: String,
        item_id: String,
    },
    RenameRenderItem {
        node_id: String,
        item_id: String,
        label: String,
    },
    SetRenderItemFormat {
        node_id: String,
        item_id: String,
        format: TextureFormat,
    },
    SetRenderItemType {
        node_id: String,
        item_id: String,
        ty: WgslType,
    },
    MoveRenderItem {
        node_id: String,
        item_id: String,
        offset: isize,
    },
    PasteNodes {
        clipboard: NodeClipboard,
        #[serde(default)]
        #[ts(optional = nullable)]
        position: Option<Point>,
    },
    DuplicateNodes {
        node_ids: Vec<String>,
    },
    SelectNodes {
        node_ids: Vec<String>,
    },
    MoveNodes {
        from: BTreeMap<String, Point>,
        offset: Point,
    },
    DeleteNodes {
        node_ids: Vec<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        edge_ids: Option<Vec<String>>,
    },
    DissolveNodes {
        node_ids: Vec<String>,
    },
    ResetNodes {
        node_ids: Vec<String>,
    },
    ToggleUnlinkedSockets {
        node_ids: Vec<String>,
    },
    ToggleHiddenLinks {
        node_ids: Vec<String>,
    },
    SetNodeLabel {
        node_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        label: Option<String>,
    },
    RerouteEdges {
        cuts: Vec<EdgeCut>,
    },
    FrameNodes {
        node_ids: Vec<String>,
    },
    SetNodesFrame {
        node_ids: Vec<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        frame_id: Option<String>,
    },
    RemoveFromFrame {
        node_ids: Vec<String>,
    },
    PreviewNode {
        node_id: String,
    },
    AddAsset {
        asset: Asset,
    },
    RenameAsset {
        id: String,
        name: String,
    },
    ReplaceAsset {
        asset: Asset,
    },
    RemoveAsset {
        id: String,
    },
    SetNodeAsset {
        node_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        asset_id: Option<String>,
    },
    SetVideoPlayback {
        node_id: String,
        change: PlaybackChange,
    },
    Connect {
        connection: Connection,
    },
    AddNode {
        node_type: String,
        position: Point,
        #[serde(default)]
        #[ts(optional = nullable)]
        data: Option<NodeData>,
    },
    AddAssetNode {
        asset_id: String,
        position: Point,
    },
    DropAssets {
        asset_ids: Vec<String>,
        position: Point,
        #[serde(default)]
        #[ts(optional = nullable)]
        onto: Option<String>,
    },
    AddMenuEntry {
        entry: MenuEntryChoice,
        position: Point,
    },
    AddMenuEntryConnected {
        entry: MenuEntryChoice,
        position: Point,
        pending: Dragged,
    },
    SetNodeType {
        node_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        ty: Option<WgslType>,
    },
    LayoutDocument(Option<LayoutDocumentArgs>),
    LayoutSelection(Option<LayoutOptionsArgs>),
    LayoutProject(Option<LayoutOptionsArgs>),
}

impl Command {
    /// Whether the command is an edit that is one undo step. The gesture
    /// commands fold the edits between them into one; history, the camera and
    /// the active area aren't content, so they aren't steps at all.
    fn is_edit(&self) -> bool {
        !matches!(
            self,
            Self::SetViewport { .. }
                | Self::LoadFromString { .. }
                | Self::Undo
                | Self::Redo
                | Self::BeginGesture
                | Self::EndGesture
                | Self::RecordHistory
                | Self::MarkSaved
                | Self::SetActiveArea(_)
        )
    }
}

/// A load error on the wire.
pub fn load_error_json(error: &LoadError) -> Value {
    match error {
        LoadError::TooLarge => json!({ "kind": "too-large", "what": "the JSON" }),
        LoadError::InvalidJson => json!({ "kind": "invalid-json" }),
        LoadError::InvalidSchema(message) => json!({
            "kind": "invalid-schema",
            "issues": message.split("; ").collect::<Vec<_>>(),
        }),
        LoadError::InvalidGraph(issues) => json!({
            "kind": "invalid-graph",
            "issues": issues.iter().map(issue_json).collect::<Vec<_>>(),
        }),
    }
}

fn issue_json(issue: &GraphIssue) -> Value {
    match issue {
        GraphIssue::NoRoot => json!({ "kind": "no-root" }),
        GraphIssue::DuplicateId { definition, id } => {
            json!({ "kind": "duplicate-id", "definition": definition, "id": id })
        }
        GraphIssue::DuplicateAsset { id } => json!({ "kind": "duplicate-asset", "id": id }),
        GraphIssue::NodeIdInTwoDefinitions { id, definition } => {
            json!({ "kind": "node-id-in-two-definitions", "id": id, "definition": definition })
        }
        GraphIssue::DanglingEdge { definition, edge } => {
            json!({ "kind": "dangling-edge", "definition": definition, "edge": edge })
        }
        GraphIssue::EdgeCycle { definition } => {
            json!({ "kind": "edge-cycle", "definition": definition })
        }
        GraphIssue::ChainTooLong { definition } => {
            json!({ "kind": "chain-too-long", "definition": definition })
        }
        GraphIssue::GroupCycle => json!({ "kind": "group-cycle" }),
        GraphIssue::GroupsTooDeep => json!({ "kind": "groups-too-deep" }),
        GraphIssue::RootInstance { definition } => {
            json!({ "kind": "root-instance", "definition": definition })
        }
        GraphIssue::ReservedDefinition { definition } => {
            json!({ "kind": "reserved-definition", "definition": definition })
        }
        GraphIssue::UnknownNodeType {
            definition,
            node,
            node_type,
        } => json!({
            "kind": "unknown-node-type",
            "definition": definition,
            "node": node,
            "nodeType": node_type,
        }),
        GraphIssue::MissingDefinition {
            definition,
            node,
            reference,
        } => json!({
            "kind": "missing-definition",
            "definition": definition,
            "node": node,
            "reference": reference,
        }),
        GraphIssue::TooManyDefinitions => json!({ "kind": "too-many-definitions" }),
        GraphIssue::TooManyNodes => json!({ "kind": "too-many-nodes" }),
        GraphIssue::InvalidSocketNames { definition, node } => {
            json!({ "kind": "invalid-socket-names", "definition": definition, "node": node })
        }
    }
}

/// A groups import's result on the wire.
fn group_import_json(import: &GroupImport) -> Value {
    json!({
        "imported": import.imported,
        "missing": import.missing,
        "added": import
            .added
            .iter()
            .map(|added| json!({
                "asset": added.asset,
                "source": { "bundle": added.source.bundle, "path": added.source.path },
            }))
            .collect::<Vec<_>>(),
    })
}

/// `undefined` results and `void` methods both give `null`.
fn nothing() -> Value {
    Value::Null
}

fn to_json<T: serde::Serialize>(value: T) -> Result<Value, CommandError> {
    serde_json::to_value(value).map_err(|e| CommandError::Serialize(e.to_string()))
}

/// A node's id on the wire: `null` when the model made none.
fn maybe_id(id: Option<String>) -> Value {
    id.map_or(Value::Null, Value::String)
}

/// The menu entry a command names, with the node data it's given over the entry's.
fn menu_entry(model: &GraphModel, choice: &MenuEntryChoice) -> Result<AddMenuEntry, CommandError> {
    let mut entry = crate::catalog::add_menu_entries(model)
        .into_iter()
        .find(|e| e.key == choice.key)
        .ok_or_else(|| CommandError::Invalid(format!("names no menu entry \"{}\"", choice.key)))?;
    if choice.data.is_some() {
        entry.data = choice.data.clone();
    }
    Ok(entry)
}

/// The layout a command asks for, over the defaults.
struct LayoutArgs {
    node_ids: Option<Vec<String>>,
    spacing: LayoutSpacing,
    measured: BTreeMap<String, NodeSize>,
}

fn layout_args(request: Option<&LayoutRequest>) -> LayoutArgs {
    let defaults = LayoutSpacing::default();
    let spacing = request.and_then(|r| r.spacing.as_ref());
    LayoutArgs {
        node_ids: request.and_then(|r| r.node_ids.clone()),
        spacing: LayoutSpacing {
            between_layers: spacing
                .and_then(|s| s.between_layers)
                .unwrap_or(defaults.between_layers),
            between_nodes: spacing
                .and_then(|s| s.between_nodes)
                .unwrap_or(defaults.between_nodes),
            zone_padding: spacing
                .and_then(|s| s.zone_padding)
                .unwrap_or(defaults.zone_padding),
        },
        measured: request.map(|r| r.measured.clone()).unwrap_or_default(),
    }
}

impl GraphModel {
    /// Applies one command and reports what it changed.
    pub fn apply(&mut self, command: &Command) -> Result<Applied, CommandError> {
        let base = self.patch_base();
        let result = self.apply_command(command)?;
        let patch = self.patch_from(&base);
        // The patch has reported the removals. Kept, an id would be
        // remembered for every node and link ever removed.
        self.project.tracker.forget_removals();
        Ok(Applied { result, patch })
    }

    fn apply_command(&mut self, command: &Command) -> Result<Value, CommandError> {
        if command.is_edit() {
            self.batched(|model| model.dispatch(command))
        } else {
            self.dispatch(command)
        }
    }

    fn dispatch(&mut self, command: &Command) -> Result<Value, CommandError> {
        Ok(match command {
            Command::SetViewport { key, viewport } => {
                // Not an undo step: the camera isn't part of the content.
                if let Some(doc) = self.doc_mut(key) {
                    doc.viewport = *viewport;
                }
                nothing()
            }
            Command::LoadFromString { text } => match GraphProject::from_json(text) {
                Ok(project) => {
                    self.set_project(project);
                    json!({ "ok": true })
                }
                Err(error) => json!({ "ok": false, "error": load_error_json(&error) }),
            },
            Command::Undo => {
                self.undo();
                nothing()
            }
            Command::Redo => {
                self.redo();
                nothing()
            }
            Command::BeginGesture => {
                self.begin_gesture();
                nothing()
            }
            Command::EndGesture => {
                self.end_gesture();
                nothing()
            }
            // Kept so scenarios written for the debounced recording still run:
            // every command already records its own step.
            Command::RecordHistory => nothing(),
            Command::MarkSaved => {
                self.mark_saved();
                nothing()
            }
            // Not an undo step: which area commands act on isn't content.
            Command::SetActiveArea(args) => {
                self.set_active_area(args.as_ref().and_then(|a| a.id.as_deref()));
                nothing()
            }
            Command::UpdateSettings { settings } => json!(self.update_settings(*settings)),
            Command::SetScreen { screen } => {
                if !screen.get("areas").is_some_and(Value::is_array) {
                    return Err(CommandError::Invalid(
                        "the screen needs an \"areas\" list".to_owned(),
                    ));
                }
                self.set_screen(screen.clone());
                nothing()
            }
            Command::SetAreaEditor { id, editor } => {
                self.set_area_editor(id, editor.clone());
                nothing()
            }
            Command::SetAreaPath { id, path } => {
                self.set_area_path(id, path.clone());
                nothing()
            }
            Command::EnterGroup { group_node_id } => {
                self.enter_group(group_node_id);
                nothing()
            }
            Command::ExitGroup => {
                self.exit_group();
                nothing()
            }
            Command::JumpToPath { path } => {
                self.jump_to_path(path.clone());
                nothing()
            }
            Command::UpdateNodeData {
                node_id,
                patch,
                options,
            } => {
                let retype = options.as_ref().is_none_or(|o| o.retype);
                self.update_node_data_with(node_id, |data| patch.apply_to(data), retype);
                nothing()
            }
            Command::SetInputValue {
                node_id,
                input,
                value,
            } => {
                self.set_input_value(node_id, input, *value);
                nothing()
            }
            Command::SetCurve { node_id, curve } => {
                self.set_curve(node_id, curve.clone());
                nothing()
            }
            Command::SetSetting {
                node_id,
                key,
                value,
            } => {
                self.set_setting(node_id, key, value);
                nothing()
            }
            Command::CreateZone { kind, position } => maybe_id(self.create_zone(*kind, *position)),
            Command::CreateRepeatZone { position } => {
                maybe_id(self.create_zone(ZoneKind::Repeat, *position))
            }
            Command::CreateSimulationZone { position } => {
                maybe_id(self.create_zone(ZoneKind::Simulation, *position))
            }
            Command::AddZoneItem { zone_id, ty, label } => {
                to_json(self.add_zone_item(zone_id, ty.clone(), label.as_deref()))?
            }
            Command::RemoveZoneItem { zone_id, item_id } => {
                self.remove_zone_item(zone_id, item_id);
                nothing()
            }
            Command::RenameZoneItem {
                zone_id,
                item_id,
                label,
            } => json!(self.rename_zone_item(zone_id, item_id, label)),
            Command::SetZoneItemType {
                zone_id,
                item_id,
                ty,
            } => {
                self.set_zone_item_type(zone_id, item_id, ty.clone());
                nothing()
            }
            Command::SetZoneItemFormat {
                zone_id,
                item_id,
                format,
            } => {
                self.set_zone_item_format(zone_id, item_id, *format);
                nothing()
            }
            Command::SetZoneItemSize {
                zone_id,
                item_id,
                size,
            } => {
                self.set_zone_item_size(zone_id, item_id, *size);
                nothing()
            }
            Command::MoveZoneItem {
                zone_id,
                item_id,
                offset,
            } => {
                self.move_zone_item(zone_id, item_id, *offset);
                nothing()
            }
            Command::SetZoneMaxIterations { zone_id, max } => {
                self.set_zone_max_iterations(zone_id, *max);
                nothing()
            }
            Command::ConnectNewZoneItem { connection } => {
                json!(self.connect_new_zone_item(connection))
            }
            Command::ImportGroups { files } => match self.import_groups(files) {
                Ok(import) => json!({ "ok": true, "value": group_import_json(&import) }),
                Err(error) => json!({ "ok": false, "error": load_error_json(&error) }),
            },
            Command::GroupSelection { selected } => {
                self.group_selection(selected);
                nothing()
            }
            Command::UngroupSelection { selected } => {
                self.ungroup_selection(selected);
                nothing()
            }
            Command::DeepClone { node_id } => maybe_id(self.deep_clone_group(node_id)),
            Command::AddFromLibrary {
                definition_ref,
                position,
                data,
            } => {
                let id = self.add_group_instance(definition_ref, *position);
                if let Some(node) = id.as_deref() {
                    let data = data.clone().unwrap_or_default();
                    self.update_node_data(node, |d| *d = data);
                }
                maybe_id(id)
            }
            Command::CreateGroup { position } => maybe_id(self.create_group(*position)),
            Command::SetGroupLabel { node_id, label } => {
                self.set_group_label(node_id, label);
                nothing()
            }
            Command::DeleteDefinition { definition_ref } => {
                self.delete_definition(definition_ref);
                nothing()
            }
            Command::PruneUnusedDefinitions => to_json(self.prune_unused_definitions())?,
            Command::SetHandleLabel {
                definition_ref,
                side,
                handle_id,
                label,
            } => json!(self.set_handle_label(definition_ref, *side, handle_id, label)),
            Command::AddHandle {
                definition_ref,
                side,
                ty,
                options,
            } => {
                let options = options.clone().unwrap_or_default();
                to_json(self.add_handle(
                    definition_ref,
                    *side,
                    ty.clone(),
                    options.variants,
                    options.owner,
                ))?
            }
            Command::AddBoundaryHandle { node_id, ty } => {
                to_json(self.add_boundary_handle(node_id, ty.clone()))?
            }
            Command::SetHandleDisplay {
                definition_ref,
                handle_id,
                display,
            } => {
                self.set_handle_display(definition_ref, handle_id, *display);
                nothing()
            }
            Command::SetHandleTypeOwner {
                definition_ref,
                handle_id,
                type_owner,
            } => {
                self.set_handle_type_owner(definition_ref, handle_id, type_owner.clone());
                nothing()
            }
            Command::SetVariantsBy {
                definition_ref,
                handle_id,
                variable_id,
            } => {
                self.set_variants_by(definition_ref, handle_id, variable_id.as_deref());
                nothing()
            }
            Command::SetVariantOffered {
                definition_ref,
                handle_id,
                value,
                ty,
                offered,
            } => {
                self.set_variant_offered(definition_ref, handle_id, *value, *ty, *offered);
                nothing()
            }
            Command::SetHandleCompiled {
                definition_ref,
                handle_id,
                compiled,
            } => {
                self.set_handle_compiled(definition_ref, handle_id, *compiled);
                nothing()
            }
            Command::SetHandleRange {
                definition_ref,
                handle_id,
                range,
            } => {
                self.set_handle_range(definition_ref, handle_id, range.min, range.max);
                nothing()
            }
            Command::SetHandleDefault {
                definition_ref,
                handle_id,
                value,
            } => {
                self.set_handle_default(definition_ref, handle_id, *value);
                nothing()
            }
            Command::SetHandleType {
                definition_ref,
                side,
                handle_id,
                ty,
            } => {
                self.set_handle_type(definition_ref, *side, handle_id, ty.clone());
                nothing()
            }
            Command::AddTypeVariable {
                definition_ref,
                types,
            } => to_json(self.add_type_variable(definition_ref, types))?,
            Command::SetTypeVariable {
                definition_ref,
                variable_id,
                patch,
            } => {
                self.set_type_variable(
                    definition_ref,
                    variable_id,
                    patch.name.as_deref(),
                    patch.types.as_deref(),
                );
                nothing()
            }
            Command::RemoveTypeVariable {
                definition_ref,
                variable_id,
            } => {
                self.remove_type_variable(definition_ref, variable_id);
                nothing()
            }
            Command::SetVariableType {
                node_id,
                variable_id,
                ty,
            } => {
                self.set_variable_type(node_id, variable_id, *ty);
                nothing()
            }
            Command::SetHandleVariants {
                definition_ref,
                handle_id,
                variants,
            } => {
                self.set_handle_variants(definition_ref, handle_id, variants.clone());
                nothing()
            }
            Command::RemoveHandle {
                definition_ref,
                side,
                handle_id,
            } => {
                self.remove_handle(definition_ref, *side, handle_id);
                nothing()
            }
            Command::SetCustomCode { node_id, code } => {
                self.set_custom_code(node_id, code);
                nothing()
            }
            Command::AddCustomSocket { node_id, side, ty } => {
                to_json(self.add_custom_socket(node_id, is_input(*side), *ty))?
            }
            Command::RemoveCustomSocket {
                node_id,
                side,
                socket_id,
            } => {
                self.remove_custom_socket(node_id, is_input(*side), socket_id);
                nothing()
            }
            Command::RenameCustomSocket {
                node_id,
                side,
                socket_id,
                label,
            } => json!(self.rename_custom_socket(node_id, is_input(*side), socket_id, label,)),
            Command::SetCustomSocketType {
                node_id,
                side,
                socket_id,
                ty,
            } => {
                self.set_custom_socket_type(node_id, is_input(*side), socket_id, *ty);
                nothing()
            }
            Command::MoveCustomSocket {
                node_id,
                side,
                socket_id,
                offset,
            } => {
                self.move_custom_socket(node_id, is_input(*side), socket_id, *offset);
                nothing()
            }
            Command::SetIndexSwitchCases { node_id, count } => {
                self.set_index_switch_cases(node_id, *count);
                nothing()
            }
            Command::SetColorRamp {
                node_id,
                stops,
                colors,
            } => {
                let empty = BTreeMap::new();
                self.set_color_ramp(node_id, stops, colors.as_ref().unwrap_or(&empty));
                nothing()
            }
            Command::AddRenderItem {
                node_id,
                ty,
                format,
            } => to_json(self.add_render_item(node_id, ty.unwrap_or(WgslType::Vec4f), *format))?,
            Command::RemoveRenderItem { node_id, item_id } => {
                self.remove_render_item(node_id, item_id);
                nothing()
            }
            Command::RenameRenderItem {
                node_id,
                item_id,
                label,
            } => json!(self.rename_render_item(node_id, item_id, label)),
            Command::SetRenderItemFormat {
                node_id,
                item_id,
                format,
            } => {
                self.set_render_item_format(node_id, item_id, *format);
                nothing()
            }
            Command::SetRenderItemType {
                node_id,
                item_id,
                ty,
            } => {
                self.set_render_item_type(node_id, item_id, *ty);
                nothing()
            }
            Command::MoveRenderItem {
                node_id,
                item_id,
                offset,
            } => {
                self.move_render_item(node_id, item_id, *offset);
                nothing()
            }
            Command::PasteNodes {
                clipboard,
                position,
            } => to_json(self.paste_nodes(clipboard, *position))?,
            Command::DuplicateNodes { node_ids } => to_json(self.duplicate_nodes(node_ids))?,
            Command::SelectNodes { node_ids } => {
                self.set_selected_node_ids(node_ids.clone());
                nothing()
            }
            Command::MoveNodes { from, offset } => {
                self.move_nodes(from, *offset);
                nothing()
            }
            Command::DeleteNodes { node_ids, edge_ids } => {
                json!(self.delete_nodes(node_ids, edge_ids.as_deref().unwrap_or_default(),))
            }
            Command::DissolveNodes { node_ids } => json!(self.dissolve_nodes(node_ids)),
            Command::ResetNodes { node_ids } => {
                self.reset_nodes(node_ids);
                nothing()
            }
            Command::ToggleUnlinkedSockets { node_ids } => {
                self.toggle_unlinked_sockets(node_ids);
                nothing()
            }
            Command::ToggleHiddenLinks { node_ids } => {
                self.toggle_hidden_links(node_ids);
                nothing()
            }
            Command::SetNodeLabel { node_id, label } => {
                self.set_node_label(node_id, label.clone());
                nothing()
            }
            Command::RerouteEdges { cuts } => {
                let cuts: Vec<(String, Point)> = cuts
                    .iter()
                    .map(|c| (c.edge_id.clone(), c.position))
                    .collect();
                to_json(self.reroute_edges(&cuts))?
            }
            Command::FrameNodes { node_ids } => maybe_id(self.frame_nodes(node_ids)),
            Command::SetNodesFrame { node_ids, frame_id } => {
                json!(self.set_nodes_frame(node_ids, frame_id.as_deref()))
            }
            Command::RemoveFromFrame { node_ids } => json!(self.remove_from_frame(node_ids)),
            Command::PreviewNode { node_id } => json!(self.preview_node(node_id)),
            Command::AddAsset { asset } => {
                self.add_asset(asset.clone());
                nothing()
            }
            Command::RenameAsset { id, name } => {
                self.rename_asset(id, name);
                nothing()
            }
            Command::ReplaceAsset { asset } => {
                self.replace_asset(asset.clone());
                nothing()
            }
            Command::RemoveAsset { id } => {
                self.remove_asset(id);
                nothing()
            }
            Command::SetNodeAsset { node_id, asset_id } => {
                self.set_node_asset(node_id, asset_id.as_deref());
                nothing()
            }
            Command::SetVideoPlayback { node_id, change } => {
                self.set_video_playback(node_id, *change);
                nothing()
            }
            Command::Connect { connection } => json!(self.connect(connection.clone())),
            Command::AddNode {
                node_type,
                position,
                data,
            } => maybe_id(self.add_node_with(node_type, *position, data.clone())),
            Command::AddAssetNode { asset_id, position } => {
                maybe_id(self.add_asset_node(asset_id, *position))
            }
            Command::DropAssets {
                asset_ids,
                position,
                onto,
            } => to_json(self.drop_assets(asset_ids, *position, onto.as_deref()))?,
            Command::AddMenuEntry { entry, position } => {
                let entry = menu_entry(self, entry)?;
                maybe_id(crate::catalog::add_entry(self, &entry, *position))
            }
            Command::AddMenuEntryConnected {
                entry,
                position,
                pending,
            } => {
                let entry = menu_entry(self, entry)?;
                let pending = Pending::from(pending);
                maybe_id(crate::catalog::add_entry_connected(
                    self, &entry, *position, &pending,
                ))
            }
            Command::SetNodeType { node_id, ty } => {
                self.set_node_type(node_id, *ty);
                nothing()
            }
            Command::LayoutDocument(args) => {
                let definition = match args.as_ref().and_then(|a| a.definition_ref.as_deref()) {
                    Some(definition) => definition.to_owned(),
                    None => self.active_definition_ref(),
                };
                let layout = layout_args(args.as_ref().and_then(|a| a.options.as_ref()));
                let measure = |_: &str, node: &GraphNode| layout.measured.get(&node.id).copied();
                let options = LayoutOptions {
                    measure: Some(&measure),
                    spacing: layout.spacing,
                };
                to_json(
                    self.layout_document(&definition, layout.node_ids.as_deref(), &options)
                        .map_err(|e| CommandError::Layout(e.to_string()))?,
                )?
            }
            Command::LayoutSelection(args) => {
                let layout = layout_args(args.as_ref().and_then(|a| a.options.as_ref()));
                let measure = |_: &str, node: &GraphNode| layout.measured.get(&node.id).copied();
                let options = LayoutOptions {
                    measure: Some(&measure),
                    spacing: layout.spacing,
                };
                to_json(
                    self.layout_selection(&options)
                        .map_err(|e| CommandError::Layout(e.to_string()))?,
                )?
            }
            Command::LayoutProject(args) => {
                let layout = layout_args(args.as_ref().and_then(|a| a.options.as_ref()));
                let measure = |_: &str, node: &GraphNode| layout.measured.get(&node.id).copied();
                let options = LayoutOptions {
                    measure: Some(&measure),
                    spacing: layout.spacing,
                };
                to_json(
                    self.layout_project(&options)
                        .map_err(|e| CommandError::Layout(e.to_string()))?,
                )?
            }
        })
    }
}

/// Whether a custom node's socket side is its inputs.
fn is_input(side: CustomSocketSide) -> bool {
    matches!(side, CustomSocketSide::Inputs)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::graph::{GraphModel, GraphProject, IdSource};

    fn model() -> GraphModel {
        GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
    }

    fn command(value: Value) -> Command {
        serde_json::from_value(value).expect("a command")
    }

    fn add_node(model: &mut GraphModel) -> Value {
        model
            .apply(&Command::AddNode {
                node_type: "add".to_owned(),
                position: Point { x: 0.0, y: 0.0 },
                data: None,
            })
            .expect("adds")
            .result
    }

    fn root_nodes(model: &GraphModel) -> usize {
        model.project().root().nodes().len()
    }

    #[test]
    fn each_editing_command_is_one_undo_step() {
        let mut model = model();
        add_node(&mut model);
        add_node(&mut model);
        assert_eq!(model.history_counts().undo, 2);
        model.apply(&Command::Undo).expect("undoes");
        assert_eq!(root_nodes(&model), 2);
        model.apply(&Command::Undo).expect("undoes");
        assert_eq!(root_nodes(&model), 1);
    }

    #[test]
    fn a_gesture_folds_its_edits_into_one_step() {
        let mut model = model();
        model.apply(&Command::BeginGesture).expect("begins");
        add_node(&mut model);
        add_node(&mut model);
        add_node(&mut model);
        assert_eq!(model.history_counts().undo, 0);
        model.apply(&Command::EndGesture).expect("ends");
        assert_eq!(model.history_counts().undo, 1);
        model.apply(&Command::Undo).expect("undoes");
        assert_eq!(root_nodes(&model), 1);
    }

    #[test]
    fn undoing_during_a_gesture_closes_it_first() {
        let mut model = model();
        model.apply(&Command::BeginGesture).expect("begins");
        add_node(&mut model);
        model.apply(&Command::Undo).expect("undoes");
        assert_eq!(root_nodes(&model), 1);
        assert!(
            model.can_redo(),
            "the gesture was recorded, so undoing it leaves a redo step"
        );
    }

    #[test]
    fn selection_is_not_history() {
        let mut model = model();
        let id = add_node(&mut model);
        let undo = model.history_counts().undo;
        model
            .apply(&command(
                json!({ "kind": "selectNodes", "args": { "nodeIds": [id] } }),
            ))
            .expect("selects");
        assert_eq!(model.history_counts().undo, undo);
    }

    #[test]
    fn record_history_is_a_no_op() {
        let mut model = model();
        add_node(&mut model);
        let undo = model.history_counts().undo;
        assert_eq!(
            model
                .apply(&Command::RecordHistory)
                .map(|applied| applied.result),
            Ok(Value::Null)
        );
        assert_eq!(model.history_counts().undo, undo);
    }

    #[test]
    fn render_item_menu_and_layout_commands_dispatch() {
        let mut model = model();
        let key = crate::catalog::add_menu_entries(&model)
            .into_iter()
            .find(|e| e.key == "node:declare")
            .map(|e| e.key)
            .expect("a declare entry");
        let created = model
            .apply(&command(json!({
                "kind": "addMenuEntry",
                "args": { "entry": { "key": key }, "position": { "x": 10.0, "y": 20.0 } }
            })))
            .expect("the entry is added")
            .result;
        assert!(created.is_string());
        let moved = model
            .apply(&command(json!({
                "kind": "layoutDocument",
                "args": { "options": { "spacing": { "betweenLayers": 100.0 } } }
            })))
            .expect("the document lays out")
            .result;
        assert!(moved.is_boolean());
        assert_eq!(
            model
                .apply(&Command::LayoutSelection(None))
                .map(|applied| applied.result),
            Ok(json!(false))
        );
        assert!(matches!(
            model.apply(&command(json!({
                "kind": "addMenuEntry",
                "args": { "entry": { "key": "no-such-entry" }, "position": { "x": 0.0, "y": 0.0 } }
            }))),
            Err(CommandError::Invalid(_))
        ));
    }

    #[test]
    fn unknown_and_malformed_commands_are_rejected_when_read() {
        assert!(serde_json::from_value::<Command>(json!({ "kind": "nope" })).is_err());
        assert!(
            serde_json::from_value::<Command>(json!({
                "kind": "addNode",
                "args": { "nodeType": 42, "position": { "x": 0, "y": 0 } }
            }))
            .is_err()
        );
        assert!(serde_json::from_value::<Command>(json!({ "kind": "undo" })).is_ok());
    }

    #[test]
    fn a_null_handle_type_is_inferred() {
        let Command::AddBoundaryHandle { ty, .. } = command(json!({
            "kind": "addBoundaryHandle",
            "args": { "nodeId": "g", "ty": null }
        })) else {
            panic!("an add boundary handle command");
        };
        assert!(matches!(ty, HandleType::Inferred));
    }
}

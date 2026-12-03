//! The model's edits as data: `{ "kind": <name>, "args": [...] }`. Each name
//! dispatches to the method of the same name, with its positional arguments
//! read from JSON.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{
    Applied, Connection, GraphEdge, GraphModel, GraphNode, GraphProject, GroupImport, GroupSide,
    GroupsFile, LoadError, PlaybackChange, Point,
};
use super::{GraphIssue, ProjectSettings, Viewport};
use crate::assets::{Asset, VideoEnd};
use crate::catalog::AddMenuEntry;
use crate::curve::CurvePoint;
use crate::layout::{LayoutOptions, LayoutSpacing, NodeSize};
use crate::passes::{ItemSizeMode, TextureFormat};
use crate::types::{
    ColorDisplay, EnumVariant, HandleType, InputOwner, InputValue, NodeData, TypeOwner, WgslType,
};
use crate::zones::ZoneKind;
use graph_math::ramp::RampStop;

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CommandError {
    #[error("unknown command \"{0}\"")]
    Unknown(String),
    /// A name the command list knows but the model doesn't implement yet.
    #[error("command \"{0}\" isn't implemented by the Rust model yet")]
    Unsupported(String),
    #[error("{0}")]
    Layout(String),
    #[error("\"{kind}\": argument {index} {message}")]
    BadArgs {
        kind: String,
        index: usize,
        message: String,
    },
    #[error("a command needs a \"kind\" string and an \"args\" array")]
    Malformed,
    #[error("couldn't serialise the result: {0}")]
    Serialize(String),
}

/// `updateNodeData`'s options; `retype` defaults to on.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetypeOption {
    #[serde(default = "retype_default")]
    retype: bool,
}

fn retype_default() -> bool {
    true
}

/// The options of a layout command, as `layout_options` reads them.
struct LayoutArgs {
    node_ids: Option<Vec<String>>,
    spacing: LayoutSpacing,
    measured: BTreeMap<String, NodeSize>,
}

/// The arguments of one command, read by position.
struct Args<'a> {
    kind: &'a str,
    values: &'a [Value],
}

impl Args<'_> {
    fn bad(&self, index: usize, message: impl Into<String>) -> CommandError {
        CommandError::BadArgs {
            kind: self.kind.to_owned(),
            index,
            message: message.into(),
        }
    }

    fn raw(&self, index: usize) -> Result<&Value, CommandError> {
        self.values
            .get(index)
            .ok_or_else(|| self.bad(index, "is missing"))
    }

    fn required<T: DeserializeOwned>(&self, index: usize) -> Result<T, CommandError> {
        serde_json::from_value(self.raw(index)?.clone()).map_err(|e| self.bad(index, e.to_string()))
    }

    /// A missing or `null` argument is `None`.
    fn optional<T: DeserializeOwned>(&self, index: usize) -> Result<Option<T>, CommandError> {
        match self.values.get(index) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => self.required(index).map(Some),
        }
    }

    fn string(&self, index: usize) -> Result<String, CommandError> {
        self.required(index)
    }

    fn id(&self, index: usize) -> Result<String, CommandError> {
        self.string(index)
    }

    fn ids(&self, index: usize) -> Result<Vec<String>, CommandError> {
        self.required(index)
    }

    fn point(&self, index: usize) -> Result<Point, CommandError> {
        self.required(index)
    }

    /// The add-menu entry a command names by its key, with the `data` it's given over the entry's.
    fn menu_entry(&self, index: usize, model: &GraphModel) -> Result<AddMenuEntry, CommandError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Named {
            key: String,
            data: Option<NodeData>,
        }
        let named: Named = self.required(index)?;
        let mut entry = crate::catalog::add_menu_entries(model)
            .into_iter()
            .find(|e| e.key == named.key)
            .ok_or_else(|| self.bad(index, format!("names no menu entry \"{}\"", named.key)))?;
        if named.data.is_some() {
            entry.data = named.data;
        }
        Ok(entry)
    }

    fn pending(&self, index: usize) -> Result<crate::catalog::Pending, CommandError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Dragged {
            node_id: String,
            handle_id: String,
            handle_type: String,
        }
        let dragged: Dragged = self.required(index)?;
        Ok(crate::catalog::Pending {
            node: dragged.node_id,
            handle: dragged.handle_id,
            from_output: dragged.handle_type == "source",
        })
    }

    /// The layout options a command gives: the nodes to lay out, the spacing
    /// over the defaults, and the drawn sizes of nodes, by id.
    fn layout_options(&self, index: usize) -> Result<LayoutArgs, CommandError> {
        #[derive(Deserialize, Default)]
        #[serde(rename_all = "camelCase")]
        struct Spacing {
            between_layers: Option<f64>,
            between_nodes: Option<f64>,
            zone_padding: Option<f64>,
        }
        #[derive(Deserialize, Default)]
        #[serde(rename_all = "camelCase")]
        struct Options {
            node_ids: Option<Vec<String>>,
            spacing: Option<Spacing>,
            #[serde(default)]
            measured: BTreeMap<String, NodeSize>,
        }
        let options: Options = self.optional(index)?.unwrap_or_default();
        let defaults = LayoutSpacing::default();
        let spacing = options.spacing.unwrap_or_default();
        Ok(LayoutArgs {
            node_ids: options.node_ids,
            spacing: LayoutSpacing {
                between_layers: spacing.between_layers.unwrap_or(defaults.between_layers),
                between_nodes: spacing.between_nodes.unwrap_or(defaults.between_nodes),
                zone_padding: spacing.zone_padding.unwrap_or(defaults.zone_padding),
            },
            measured: options.measured,
        })
    }

    fn group_side(&self, index: usize) -> Result<GroupSide, CommandError> {
        match self.string(index)?.as_str() {
            "input" => Ok(GroupSide::Input),
            "output" => Ok(GroupSide::Output),
            other => Err(self.bad(
                index,
                format!("must be \"input\" or \"output\", not \"{other}\""),
            )),
        }
    }

    /// A custom node's socket side, `inputs` or `outputs`: whether it is an input.
    fn socket_is_input(&self, index: usize) -> Result<bool, CommandError> {
        match self.string(index)?.as_str() {
            "inputs" => Ok(true),
            "outputs" => Ok(false),
            other => Err(self.bad(
                index,
                format!("must be \"inputs\" or \"outputs\", not \"{other}\""),
            )),
        }
    }

    /// A socket type: a WGSL type name, `{ "variable": id }`, or `null` for inferred.
    fn handle_type(&self, index: usize) -> Result<HandleType, CommandError> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Fixed(WgslType),
            Variable { variable: String },
        }
        match self.raw(index)? {
            Value::Null => Ok(HandleType::Inferred),
            value => match serde_json::from_value::<Saved>(value.clone())
                .map_err(|e| self.bad(index, e.to_string()))?
            {
                Saved::Fixed(ty) => Ok(HandleType::Fixed(ty)),
                Saved::Variable { variable } => Ok(HandleType::Variable { variable }),
            },
        }
    }

    fn zone_kind(&self, index: usize) -> Result<ZoneKind, CommandError> {
        match self.string(index)?.as_str() {
            "repeat" => Ok(ZoneKind::Repeat),
            "simulation" => Ok(ZoneKind::Simulation),
            "passes" => Ok(ZoneKind::Passes),
            other => Err(self.bad(index, format!("is not a zone kind: \"{other}\""))),
        }
    }

    fn texture_format(&self, index: usize) -> Result<Option<TextureFormat>, CommandError> {
        match self.optional::<String>(index)? {
            None => Ok(None),
            Some(name) => TextureFormat::from_id(&name)
                .map(Some)
                .ok_or_else(|| self.bad(index, format!("is not a texture format: \"{name}\""))),
        }
    }

    fn item_size(&self, index: usize) -> Result<Option<ItemSizeMode>, CommandError> {
        let stored = self.optional::<String>(index)?;
        match stored {
            None => Ok(None),
            Some(name) => ItemSizeMode::parse(Some(&name))
                .map(Some)
                .ok_or_else(|| self.bad(index, format!("is not an item size: \"{name}\""))),
        }
    }

    fn connection(&self, index: usize) -> Result<Connection, CommandError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            source: String,
            source_handle: String,
            target: String,
            target_handle: String,
        }
        let wire: Wire = self.required(index)?;
        Ok(Connection::new(
            wire.source,
            wire.source_handle,
            wire.target,
            wire.target_handle,
        ))
    }
}

/// A load result on the wire: `{ ok: true }`, or `{ ok: false, error }`.
fn load_result(result: Result<(), LoadError>) -> Value {
    match result {
        Ok(()) => json!({ "ok": true }),
        Err(error) => json!({ "ok": false, "error": load_error_json(&error) }),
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

/// The name of every command.
pub const COMMAND_NAMES: &[&str] = &[
    "updateSettings",
    "setScreen",
    "setAreaEditor",
    "setAreaPath",
    "enterGroup",
    "exitGroup",
    "jumpToPath",
    "updateNodeData",
    "setInputValue",
    "setCurve",
    "setSetting",
    "createZone",
    "createRepeatZone",
    "createSimulationZone",
    "addZoneItem",
    "removeZoneItem",
    "renameZoneItem",
    "setZoneItemType",
    "setZoneItemFormat",
    "setZoneItemSize",
    "moveZoneItem",
    "setZoneMaxIterations",
    "connectNewZoneItem",
    "importGroups",
    "groupSelection",
    "ungroupSelection",
    "deepClone",
    "addFromLibrary",
    "createGroup",
    "setGroupLabel",
    "deleteDefinition",
    "pruneUnusedDefinitions",
    "setHandleLabel",
    "addHandle",
    "addBoundaryHandle",
    "setHandleDisplay",
    "setHandleTypeOwner",
    "setVariantsBy",
    "setVariantOffered",
    "setHandleCompiled",
    "setHandleRange",
    "setHandleDefault",
    "setHandleType",
    "addTypeVariable",
    "setTypeVariable",
    "removeTypeVariable",
    "setVariableType",
    "setHandleVariants",
    "removeHandle",
    "setCustomCode",
    "addCustomSocket",
    "removeCustomSocket",
    "renameCustomSocket",
    "setCustomSocketType",
    "moveCustomSocket",
    "setIndexSwitchCases",
    "setColorRamp",
    "addRenderItem",
    "removeRenderItem",
    "renameRenderItem",
    "setRenderItemFormat",
    "setRenderItemType",
    "moveRenderItem",
    "pasteNodes",
    "duplicateNodes",
    "selectNodes",
    "moveNodes",
    "deleteNodes",
    "dissolveNodes",
    "resetNodes",
    "toggleUnlinkedSockets",
    "toggleHiddenLinks",
    "setNodeLabel",
    "rerouteEdges",
    "frameNodes",
    "setNodesFrame",
    "removeFromFrame",
    "previewNode",
    "addAsset",
    "renameAsset",
    "replaceAsset",
    "removeAsset",
    "setNodeAsset",
    "setVideoPlayback",
    "recordHistory",
    "undo",
    "redo",
    "markSaved",
    "connect",
    "loadFromString",
    "addNode",
    "addAssetNode",
    "dropAssets",
    "addMenuEntry",
    "addMenuEntryConnected",
    "setNodeType",
    "layoutDocument",
    "layoutSelection",
    "layoutProject",
];

impl GraphModel {
    /// Applies one command. Each editing command is one undo step; the
    /// gesture commands fold the edits between them into one step.
    /// Applies one command and reports what it changed.
    pub fn apply(&mut self, command: &Value) -> Result<Applied, CommandError> {
        let base = self.patch_base();
        let result = self.apply_command(command)?;
        let patch = self.patch_from(&base);
        // The patch has reported the removals. Kept, an id would be
        // remembered for every node and link ever removed.
        self.project.tracker.forget_removals();
        Ok(Applied { result, patch })
    }

    fn apply_command(&mut self, command: &Value) -> Result<Value, CommandError> {
        let kind = command
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(CommandError::Malformed)?;
        let values: &[Value] = match command.get("args") {
            None => &[],
            Some(Value::Array(values)) => values,
            Some(_) => return Err(CommandError::Malformed),
        };
        let args = Args { kind, values };
        match kind {
            "setViewport" => {
                let key = args.id(0)?;
                let viewport = args.optional::<Viewport>(1)?;
                // Not an undo step: the camera isn't part of the content.
                if let Some(doc) = self.doc_mut(&key) {
                    doc.viewport = viewport;
                }
                Ok(nothing())
            }
            "loadFromString" => {
                let text = args.string(0)?;
                Ok(match GraphProject::from_json(&text) {
                    Ok(project) => {
                        self.set_project(project);
                        json!({ "ok": true })
                    }
                    Err(error) => json!({ "ok": false, "error": load_error_json(&error) }),
                })
            }
            "undo" => {
                self.undo();
                Ok(nothing())
            }
            "redo" => {
                self.redo();
                Ok(nothing())
            }
            "beginGesture" => {
                self.begin_gesture();
                Ok(nothing())
            }
            "endGesture" => {
                self.end_gesture();
                Ok(nothing())
            }
            // Kept so scenarios written for the debounced recording still run:
            // every command already records its own step.
            "recordHistory" => Ok(nothing()),
            "markSaved" => {
                self.mark_saved();
                Ok(nothing())
            }
            // Not an undo step: which area commands act on isn't content.
            "setActiveArea" => {
                self.set_active_area(args.optional::<String>(0)?.as_deref());
                Ok(nothing())
            }
            _ if !COMMAND_NAMES.contains(&kind) => Err(CommandError::Unknown(kind.to_owned())),
            _ => self.batched(|model| model.dispatch(&args)),
        }
    }

    fn dispatch(&mut self, a: &Args) -> Result<Value, CommandError> {
        Ok(match a.kind {
            "enterGroup" => {
                self.enter_group(&a.id(0)?);
                nothing()
            }
            "exitGroup" => {
                self.exit_group();
                nothing()
            }
            "jumpToPath" => {
                self.jump_to_path(a.ids(0)?);
                nothing()
            }
            "updateNodeData" => {
                let id = a.id(0)?;
                let patch: Map<String, Value> = a.required(1)?;
                let options: Option<RetypeOption> = a.optional(2)?;
                let retype = options.is_none_or(|o| o.retype);
                let current = self
                    .node(&id)
                    .map(|node| to_json(&node.data))
                    .transpose()?
                    .unwrap_or(Value::Null);
                let Value::Object(mut merged) = current else {
                    return Ok(nothing());
                };
                merged.extend(patch);
                let data: NodeData = serde_json::from_value(Value::Object(merged))
                    .map_err(|e| a.bad(1, e.to_string()))?;
                self.update_node_data_with(&id, |d| *d = data, retype);
                nothing()
            }
            "updateSettings" => {
                // An out-of-range setting is refused, not an error.
                let settings = a.required::<ProjectSettings>(0)?;
                json!(self.update_settings(settings))
            }
            "setScreen" => {
                let screen: Value = a.required(0)?;
                if !screen.get("areas").is_some_and(Value::is_array) {
                    return Err(a.bad(0, "needs an \"areas\" list"));
                }
                self.set_screen(screen);
                nothing()
            }
            "setAreaEditor" => {
                self.set_area_editor(&a.id(0)?, a.required(1)?);
                nothing()
            }
            "setAreaPath" => {
                self.set_area_path(&a.id(0)?, a.ids(1)?);
                nothing()
            }
            "setCurve" => {
                self.set_curve(&a.id(0)?, a.required::<Vec<CurvePoint>>(1)?);
                nothing()
            }
            "importGroups" => {
                let files: Vec<GroupsFile> = a.required(0)?;
                match self.import_groups(&files) {
                    Ok(import) => json!({ "ok": true, "value": group_import_json(&import) }),
                    Err(error) => json!({ "ok": false, "error": load_error_json(&error) }),
                }
            }
            "setInputValue" => {
                self.set_input_value(&a.id(0)?, &a.string(1)?, a.optional::<InputValue>(2)?);
                nothing()
            }
            "setSetting" => {
                self.set_setting(&a.id(0)?, &a.string(1)?, &a.string(2)?);
                nothing()
            }
            "createZone" => maybe_id(self.create_zone(a.zone_kind(0)?, a.point(1)?)),
            "createRepeatZone" => maybe_id(self.create_zone(ZoneKind::Repeat, a.point(0)?)),
            "createSimulationZone" => maybe_id(self.create_zone(ZoneKind::Simulation, a.point(0)?)),
            "addZoneItem" => {
                let label = a.optional::<String>(2)?;
                let item = self.add_zone_item(&a.id(0)?, a.handle_type(1)?, label.as_deref());
                to_json(item)?
            }
            "removeZoneItem" => {
                self.remove_zone_item(&a.id(0)?, &a.id(1)?);
                nothing()
            }
            "renameZoneItem" => json!(self.rename_zone_item(&a.id(0)?, &a.id(1)?, &a.string(2)?)),
            "setZoneItemType" => {
                self.set_zone_item_type(&a.id(0)?, &a.id(1)?, a.handle_type(2)?);
                nothing()
            }
            "setZoneItemFormat" => {
                self.set_zone_item_format(&a.id(0)?, &a.id(1)?, a.texture_format(2)?);
                nothing()
            }
            "setZoneItemSize" => {
                self.set_zone_item_size(&a.id(0)?, &a.id(1)?, a.item_size(2)?);
                nothing()
            }
            "moveZoneItem" => {
                self.move_zone_item(&a.id(0)?, &a.id(1)?, a.required::<isize>(2)?);
                nothing()
            }
            "setZoneMaxIterations" => {
                self.set_zone_max_iterations(&a.id(0)?, a.required::<u32>(1)?);
                nothing()
            }
            "connectNewZoneItem" => json!(self.connect_new_zone_item(&a.connection(0)?)),
            "groupSelection" => {
                self.group_selection(&a.ids(0)?);
                nothing()
            }
            "ungroupSelection" => {
                self.ungroup_selection(&a.ids(0)?);
                nothing()
            }
            "deepClone" => maybe_id(self.deep_clone_group(&a.id(0)?)),
            "addFromLibrary" => {
                let definition = a.id(0)?;
                let position = a.point(1)?;
                let data: NodeData = a.optional(2)?.unwrap_or_default();
                let id = self.add_group_instance(&definition, position);
                if let Some(node) = id.as_deref() {
                    self.update_node_data(node, |d| *d = data);
                }
                maybe_id(id)
            }
            "createGroup" => maybe_id(self.create_group(a.point(0)?)),
            "setGroupLabel" => {
                self.set_group_label(&a.id(0)?, &a.string(1)?);
                nothing()
            }
            "deleteDefinition" => {
                self.delete_definition(&a.id(0)?);
                nothing()
            }
            "pruneUnusedDefinitions" => to_json(self.prune_unused_definitions())?,
            "setHandleLabel" => {
                json!(self.set_handle_label(&a.id(0)?, a.group_side(1)?, &a.id(2)?, &a.string(3)?,))
            }
            "addHandle" => {
                let options: Map<String, Value> = a.optional(3)?.unwrap_or_default();
                let variants: Option<Vec<EnumVariant>> = options
                    .get("variants")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()
                    .map_err(|e| a.bad(3, e.to_string()))?;
                let owner: Option<InputOwner> = options
                    .get("owner")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()
                    .map_err(|e| a.bad(3, e.to_string()))?;
                to_json(self.add_handle(
                    &a.id(0)?,
                    a.group_side(1)?,
                    a.handle_type(2)?,
                    variants,
                    owner,
                ))?
            }
            "addBoundaryHandle" => to_json(self.add_boundary_handle(&a.id(0)?, a.handle_type(1)?))?,
            "setHandleDisplay" => {
                let display: Option<ColorDisplay> = a.optional(2)?;
                self.set_handle_display(&a.id(0)?, &a.id(1)?, display);
                nothing()
            }
            "setHandleTypeOwner" => {
                let owner: Option<TypeOwner> = a.optional(2)?;
                self.set_handle_type_owner(&a.id(0)?, &a.id(1)?, owner);
                nothing()
            }
            "setVariantsBy" => {
                let variable = a.optional::<String>(2)?;
                self.set_variants_by(&a.id(0)?, &a.id(1)?, variable.as_deref());
                nothing()
            }
            "setVariantOffered" => {
                self.set_variant_offered(
                    &a.id(0)?,
                    &a.id(1)?,
                    a.required::<i64>(2)?,
                    a.required::<WgslType>(3)?,
                    a.required::<bool>(4)?,
                );
                nothing()
            }
            "setHandleCompiled" => {
                self.set_handle_compiled(&a.id(0)?, &a.id(1)?, a.required::<bool>(2)?);
                nothing()
            }
            "setHandleRange" => {
                #[derive(Deserialize)]
                struct Range {
                    min: Option<f64>,
                    max: Option<f64>,
                }
                let range: Range = a.required(2)?;
                self.set_handle_range(&a.id(0)?, &a.id(1)?, range.min, range.max);
                nothing()
            }
            "setHandleDefault" => {
                self.set_handle_default(&a.id(0)?, &a.id(1)?, a.optional::<InputValue>(2)?);
                nothing()
            }
            "setHandleType" => {
                self.set_handle_type(&a.id(0)?, a.group_side(1)?, &a.id(2)?, a.handle_type(3)?);
                nothing()
            }
            "addTypeVariable" => {
                to_json(self.add_type_variable(&a.id(0)?, &a.required::<Vec<WgslType>>(1)?))?
            }
            "setTypeVariable" => {
                #[derive(Deserialize)]
                struct Patch {
                    name: Option<String>,
                    types: Option<Vec<WgslType>>,
                }
                let patch: Patch = a.required(2)?;
                self.set_type_variable(
                    &a.id(0)?,
                    &a.id(1)?,
                    patch.name.as_deref(),
                    patch.types.as_deref(),
                );
                nothing()
            }
            "removeTypeVariable" => {
                self.remove_type_variable(&a.id(0)?, &a.id(1)?);
                nothing()
            }
            "setVariableType" => {
                self.set_variable_type(&a.id(0)?, &a.id(1)?, a.optional::<WgslType>(2)?);
                nothing()
            }
            "setHandleVariants" => {
                let variants: Option<Vec<EnumVariant>> = a.optional(2)?;
                self.set_handle_variants(&a.id(0)?, &a.id(1)?, variants);
                nothing()
            }
            "removeHandle" => {
                self.remove_handle(&a.id(0)?, a.group_side(1)?, &a.id(2)?);
                nothing()
            }
            "setCustomCode" => {
                self.set_custom_code(&a.id(0)?, &a.string(1)?);
                nothing()
            }
            "addCustomSocket" => to_json(self.add_custom_socket(
                &a.id(0)?,
                a.socket_is_input(1)?,
                a.required::<WgslType>(2)?,
            ))?,
            "removeCustomSocket" => {
                self.remove_custom_socket(&a.id(0)?, a.socket_is_input(1)?, &a.id(2)?);
                nothing()
            }
            "renameCustomSocket" => json!(self.rename_custom_socket(
                &a.id(0)?,
                a.socket_is_input(1)?,
                &a.id(2)?,
                &a.string(3)?,
            )),
            "setCustomSocketType" => {
                self.set_custom_socket_type(
                    &a.id(0)?,
                    a.socket_is_input(1)?,
                    &a.id(2)?,
                    a.required::<WgslType>(3)?,
                );
                nothing()
            }
            "moveCustomSocket" => {
                self.move_custom_socket(
                    &a.id(0)?,
                    a.socket_is_input(1)?,
                    &a.id(2)?,
                    a.required::<isize>(3)?,
                );
                nothing()
            }
            "setIndexSwitchCases" => {
                self.set_index_switch_cases(&a.id(0)?, a.required::<i64>(1)?);
                nothing()
            }
            "setColorRamp" => {
                let stops: Vec<RampStop> = a.required(1)?;
                let colors: BTreeMap<String, InputValue> = a.optional(2)?.unwrap_or_default();
                self.set_color_ramp(&a.id(0)?, &stops, &colors);
                nothing()
            }
            "addRenderItem" => {
                let ty = a.optional::<WgslType>(1)?.unwrap_or(WgslType::Vec4f);
                let format = a.texture_format(2)?;
                to_json(self.add_render_item(&a.id(0)?, ty, format))?
            }
            "removeRenderItem" => {
                self.remove_render_item(&a.id(0)?, &a.id(1)?);
                nothing()
            }
            "renameRenderItem" => {
                json!(self.rename_render_item(&a.id(0)?, &a.id(1)?, &a.string(2)?))
            }
            "setRenderItemFormat" => {
                let format = a.texture_format(2)?.ok_or_else(|| a.bad(2, "is missing"))?;
                self.set_render_item_format(&a.id(0)?, &a.id(1)?, format);
                nothing()
            }
            "setRenderItemType" => {
                self.set_render_item_type(&a.id(0)?, &a.id(1)?, a.required::<WgslType>(2)?);
                nothing()
            }
            "pasteNodes" => {
                #[derive(Deserialize)]
                struct Clipboard {
                    #[serde(default)]
                    from: String,
                    nodes: Vec<GraphNode>,
                    edges: Vec<GraphEdge>,
                }
                let clipboard: Clipboard = a.required(0)?;
                let clipboard = super::NodeClipboard {
                    from: clipboard.from,
                    nodes: clipboard.nodes,
                    edges: clipboard.edges,
                };
                to_json(self.paste_nodes(&clipboard, a.optional::<Point>(1)?))?
            }
            "duplicateNodes" => to_json(self.duplicate_nodes(&a.ids(0)?))?,
            "selectNodes" => {
                self.set_selected_node_ids(a.ids(0)?);
                nothing()
            }
            "moveNodes" => {
                #[derive(Deserialize)]
                #[serde(transparent)]
                struct From(BTreeMap<String, Point>);
                let from: From = a.required(0)?;
                let offset = a.point(1)?;
                self.move_nodes(&from.0, offset);
                nothing()
            }
            "deleteNodes" => {
                let edges: Vec<String> = a.optional(1)?.unwrap_or_default();
                json!(self.delete_nodes(&a.ids(0)?, &edges))
            }
            "dissolveNodes" => json!(self.dissolve_nodes(&a.ids(0)?)),
            "resetNodes" => {
                self.reset_nodes(&a.ids(0)?);
                nothing()
            }
            "toggleUnlinkedSockets" => {
                self.toggle_unlinked_sockets(&a.ids(0)?);
                nothing()
            }
            "toggleHiddenLinks" => {
                self.toggle_hidden_links(&a.ids(0)?);
                nothing()
            }
            "setNodeLabel" => {
                self.set_node_label(&a.id(0)?, a.optional::<String>(1)?);
                nothing()
            }
            "rerouteEdges" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Cut {
                    edge_id: String,
                    position: Point,
                }
                let cuts: Vec<Cut> = a.required(0)?;
                let cuts: Vec<(String, Point)> =
                    cuts.into_iter().map(|c| (c.edge_id, c.position)).collect();
                to_json(self.reroute_edges(&cuts))?
            }
            "frameNodes" => maybe_id(self.frame_nodes(&a.ids(0)?)),
            "setNodesFrame" => {
                let frame = a.optional::<String>(1)?;
                json!(self.set_nodes_frame(&a.ids(0)?, frame.as_deref()))
            }
            "removeFromFrame" => json!(self.remove_from_frame(&a.ids(0)?)),
            "previewNode" => json!(self.preview_node(&a.id(0)?)),
            "addAsset" => {
                self.add_asset(a.required::<Asset>(0)?);
                nothing()
            }
            "renameAsset" => {
                self.rename_asset(&a.id(0)?, &a.string(1)?);
                nothing()
            }
            "replaceAsset" => {
                self.replace_asset(a.required::<Asset>(0)?);
                nothing()
            }
            "removeAsset" => {
                self.remove_asset(&a.id(0)?);
                nothing()
            }
            "setNodeAsset" => {
                let asset = a.optional::<String>(1)?;
                self.set_node_asset(&a.id(0)?, asset.as_deref());
                nothing()
            }
            "setVideoPlayback" => {
                #[derive(Deserialize)]
                struct Partial {
                    start: Option<f64>,
                    speed: Option<f64>,
                    end: Option<VideoEnd>,
                }
                let partial: Partial = a.required(1)?;
                let change = PlaybackChange {
                    start: partial.start,
                    speed: partial.speed,
                    end: partial.end,
                };
                self.set_video_playback(&a.id(0)?, change);
                nothing()
            }
            "connect" => json!(self.connect(a.connection(0)?)),
            "loadFromString" => match GraphProject::from_json(&a.string(0)?) {
                Ok(project) => {
                    self.set_project(project);
                    load_result(Ok(()))
                }
                Err(error) => load_result(Err(error)),
            },
            "addNode" => {
                let node_type = a.string(0)?;
                let position = a.point(1)?;
                let data = a.optional::<NodeData>(2)?;
                maybe_id(self.add_node_with(&node_type, position, data))
            }
            "addAssetNode" => maybe_id(self.add_asset_node(&a.id(0)?, a.point(1)?)),
            "moveRenderItem" => {
                self.move_render_item(&a.id(0)?, &a.id(1)?, a.required::<isize>(2)?);
                nothing()
            }
            "addMenuEntry" => {
                let entry = a.menu_entry(0, self)?;
                maybe_id(crate::catalog::add_entry(self, &entry, a.point(1)?))
            }
            "addMenuEntryConnected" => {
                let entry = a.menu_entry(0, self)?;
                let pending = a.pending(2)?;
                maybe_id(crate::catalog::add_entry_connected(
                    self,
                    &entry,
                    a.point(1)?,
                    &pending,
                ))
            }
            "layoutDocument" => {
                let definition = match a.optional::<String>(0)? {
                    Some(definition) => definition,
                    None => self.active_definition_ref(),
                };
                let layout = a.layout_options(1)?;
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
            "layoutSelection" => {
                let layout = a.layout_options(0)?;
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
            "layoutProject" => {
                let layout = a.layout_options(0)?;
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
            "dropAssets" => {
                let onto = a.optional::<String>(2)?;
                to_json(self.drop_assets(&a.ids(0)?, a.point(1)?, onto.as_deref()))?
            }
            "setNodeType" => {
                self.set_node_type(&a.id(0)?, a.optional::<WgslType>(1)?);
                nothing()
            }
            _ => return Err(CommandError::Unsupported(a.kind.to_owned())),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::graph::{GraphModel, GraphProject, IdSource};

    fn model() -> GraphModel {
        GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
    }

    fn add_node(model: &mut GraphModel) -> Value {
        model
            .apply(&json!({ "kind": "addNode", "args": ["add", { "x": 0, "y": 0 }] }))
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
        model
            .apply(&json!({ "kind": "undo", "args": [] }))
            .expect("undoes");
        assert_eq!(root_nodes(&model), 2);
        model
            .apply(&json!({ "kind": "undo", "args": [] }))
            .expect("undoes");
        assert_eq!(root_nodes(&model), 1);
    }

    #[test]
    fn a_gesture_folds_its_edits_into_one_step() {
        let mut model = model();
        model
            .apply(&json!({ "kind": "beginGesture", "args": [] }))
            .expect("begins");
        add_node(&mut model);
        add_node(&mut model);
        add_node(&mut model);
        assert_eq!(model.history_counts().undo, 0);
        model
            .apply(&json!({ "kind": "endGesture", "args": [] }))
            .expect("ends");
        assert_eq!(model.history_counts().undo, 1);
        model
            .apply(&json!({ "kind": "undo", "args": [] }))
            .expect("undoes");
        assert_eq!(root_nodes(&model), 1);
    }

    #[test]
    fn undoing_during_a_gesture_closes_it_first() {
        let mut model = model();
        model
            .apply(&json!({ "kind": "beginGesture", "args": [] }))
            .expect("begins");
        add_node(&mut model);
        model
            .apply(&json!({ "kind": "undo", "args": [] }))
            .expect("undoes");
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
            .apply(&json!({ "kind": "selectNodes", "args": [[id]] }))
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
                .apply(&json!({ "kind": "recordHistory", "args": [] }))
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
            .apply(&json!({ "kind": "addMenuEntry", "args": [{ "key": key }, { "x": 10.0, "y": 20.0 }] }))
            .expect("the entry is added")
            .result;
        assert!(created.is_string());
        let moved = model
            .apply(&json!({ "kind": "layoutDocument", "args": [null, { "spacing": { "betweenLayers": 100.0 } }] }))
            .expect("the document lays out")
            .result;
        assert!(moved.is_boolean());
        assert_eq!(
            model
                .apply(&json!({ "kind": "layoutSelection", "args": [] }))
                .map(|applied| applied.result),
            Ok(json!(false))
        );
        assert!(matches!(
            model.apply(&json!({ "kind": "addMenuEntry", "args": [{ "key": "no-such-entry" }, { "x": 0.0, "y": 0.0 }] })),
            Err(CommandError::BadArgs { .. })
        ));
    }

    #[test]
    fn unknown_and_unimplemented_commands_are_errors() {
        let mut model = model();
        assert_eq!(
            model.apply(&json!({ "kind": "nope", "args": [] })),
            Err(CommandError::Unknown("nope".to_owned()))
        );
        assert!(matches!(
            model.apply(&json!({ "kind": "addMenuEntry", "args": [] })),
            Err(CommandError::BadArgs { .. })
        ));
    }

    #[test]
    fn bad_arguments_name_the_command_and_position() {
        let mut model = model();
        let error = model
            .apply(&json!({ "kind": "addNode", "args": [42, { "x": 0, "y": 0 }] }))
            .expect_err("a number isn't a node type");
        assert!(matches!(
            error,
            CommandError::BadArgs { ref kind, index: 0, .. } if kind == "addNode"
        ));
    }
}

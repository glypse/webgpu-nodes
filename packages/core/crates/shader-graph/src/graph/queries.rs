//! The model's reads as JSON: `{ "kind": <TS member name>, "args": [...] }`
//! in, the value the TypeScript member returns out (`src/graph/model*.ts`,
//! `src/catalog/add-menu.ts`, `src/codegen/`).
//!
//! JSON conventions, the same for every query:
//! - `Map<K, V>` is an object keyed by `K`; `Set<string>` is an array, sorted.
//! - `undefined` is an absent property, or `null` as a top-level result.
//! - A path is an array of group node ids, `[]` for the root. Where a query
//!   takes an optional path, it's the last argument; absent or `null` means
//!   the model's current path.
//! - Callbacks become data: `missingAsset` takes the ids of the assets that
//!   have a file, and `searchEntries` searches the whole menu.
//! - Class instances become objects: `passAnalysis` is `{ links, renders }` and
//!   `frameValueAnalysis` is `{ outputs, links }`, each for the document at
//!   the path.
//! - `getProjectJson` returns the saved project as a string.

use std::collections::{BTreeSet, HashSet};

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::static_data::default_screen;
use super::{Connection, GraphDocument, GraphEdge, GraphModel, GraphNode};
use crate::catalog::{
    AddMenuEntry, EntryKind, EntryOption, Pending, SearchResult, add_menu_entries,
    connectable_entries, entry_handle_for, search_entries,
};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::codegen::{
    CodegenGraph, IgnoredValues, RenderPlan, ShaderOptions, UniformValue, editable_scopes,
    generate_render_plan_reusing, plan_uniforms, reachable_shader_hash, reachable_shader_hash_of,
    render_plan_wire_json, render_plan_wire_text, uniform_input_key, uniform_input_value, uniform_node,
    uniform_value_json,
};
use crate::evaluate::{Clock, EvalOptions, evaluate_with};
use crate::frame::{FrameLink, FrameValueAnalysis};
use crate::graph::FrameAnalysis;
use crate::passes::{SocketRef, TextureLink};
use crate::types::{
    HandleType, InputControl, NodeInputDef, NodeOutputDef, TypeVariable, WgslType, ZoneItem,
};
use crate::types::ResolvedNodeTypes;
use crate::zones::{Zone, ZoneAnalysis};

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum QueryError {
    #[error("a query needs a \"kind\" string and an optional \"args\" array")]
    Malformed,
    #[error("unknown query \"{0}\"")]
    Unknown(String),
    #[error("\"{kind}\": argument {index} {message}")]
    BadArgs {
        kind: String,
        index: usize,
        message: String,
    },
    #[error("could not serialise the result: {0}")]
    Serialise(String),
}

impl From<serde_json::Error> for QueryError {
    fn from(error: serde_json::Error) -> Self {
        Self::Serialise(error.to_string())
    }
}

/// The arguments of one query, read by position.
struct Args<'a> {
    kind: &'a str,
    values: &'a [Value],
}

impl Args<'_> {
    fn bad(&self, index: usize, message: impl Into<String>) -> QueryError {
        QueryError::BadArgs {
            kind: self.kind.to_owned(),
            index,
            message: message.into(),
        }
    }

    fn raw(&self, index: usize) -> Result<&Value, QueryError> {
        self.values
            .get(index)
            .ok_or_else(|| self.bad(index, "is missing"))
    }

    fn text(&self, index: usize) -> Result<String, QueryError> {
        self.raw(index)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| self.bad(index, "must be a string"))
    }

    fn texts(&self, index: usize) -> Result<Vec<String>, QueryError> {
        self.raw(index)?
            .as_array()
            .ok_or_else(|| self.bad(index, "must be an array of strings"))?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| self.bad(index, "must be an array of strings"))
            })
            .collect()
    }

    fn pair(&self, index: usize) -> Result<[f64; 2], QueryError> {
        let values: Vec<f64> = serde_json::from_value(self.raw(index)?.clone())
            .map_err(|e| self.bad(index, e.to_string()))?;
        <[f64; 2]>::try_from(values).map_err(|_| self.bad(index, "must be a pair of numbers"))
    }

    /// The optional path at `index`: absent or `null` is `None`.
    fn path(&self, index: usize) -> Result<Option<Vec<String>>, QueryError> {
        match self.values.get(index) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => self.texts(index).map(Some),
        }
    }

    fn pending(&self, index: usize) -> Result<Pending, QueryError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Dragged {
            node_id: String,
            handle_id: String,
            handle_type: String,
        }
        let dragged: Dragged = serde_json::from_value(self.raw(index)?.clone())
            .map_err(|e| self.bad(index, e.to_string()))?;
        Ok(Pending {
            node: dragged.node_id,
            handle: dragged.handle_id,
            from_output: dragged.handle_type == "source",
        })
    }

    fn connection(&self, index: usize) -> Result<Connection, QueryError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Link {
            source: String,
            source_handle: String,
            target: String,
            target_handle: String,
        }
        let link: Link = serde_json::from_value(self.raw(index)?.clone())
            .map_err(|e| self.bad(index, e.to_string()))?;
        Ok(Connection {
            source: link.source,
            source_handle: link.source_handle,
            target: link.target,
            target_handle: link.target_handle,
        })
    }

    /// The `ShaderOptions` of a render plan query: `{ uniformScopes }`, both optional.
    fn shader_options(&self, index: usize) -> Result<ShaderOptions, QueryError> {
        #[derive(serde::Deserialize, Default)]
        #[serde(rename_all = "camelCase", default)]
        struct Options {
            uniform_scopes: Vec<String>,
        }
        match self.values.get(index) {
            None | Some(Value::Null) => Ok(ShaderOptions::default()),
            Some(value) => {
                let options: Options = serde_json::from_value(value.clone())
                    .map_err(|e| self.bad(index, e.to_string()))?;
                Ok(ShaderOptions {
                    uniform_scopes: options.uniform_scopes,
                })
            }
        }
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
    // A project saved without a screen layout is shown with the default one.
    let mut project = model.project().clone();
    project.layout.get_or_insert_with(default_screen);
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    project.serialize(&mut serializer)?;
    String::from_utf8(out).map_err(|e| QueryError::Serialise(e.to_string()))
}

impl GraphModel {
    /// Answers one read, as described in this module's docs. Results are
    /// JSON in the shape the TypeScript member returns.
    pub fn query(&self, query: &Value) -> Result<Value, QueryError> {
        let kind = query
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(QueryError::Malformed)?;
        let values: &[Value] = match query.get("args") {
            None => &[],
            Some(Value::Array(values)) => values,
            Some(_) => return Err(QueryError::Malformed),
        };
        let a = Args { kind, values };
        let result = match kind {
            "resolveNode" => match self.node(&a.text(0)?) {
                Some(node) => ser::<GraphNode>(node)?,
                None => Value::Null,
            },
            "resolveNodeInputs" => {
                let path = self.path_arg(a.path(1)?);
                let inputs = self.resolve_node_inputs_at(&a.text(0)?, &path);
                Value::Array(inputs.iter().map(input_def_json).collect::<Result<_, _>>()?)
            }
            "resolveNodeOutputs" => {
                let path = self.path_arg(a.path(1)?);
                let outputs = self.resolve_node_outputs_at(&a.text(0)?, &path);
                Value::Array(outputs.iter().map(output_def_json).collect())
            }
            "resolveInputType" => {
                let path = self.path_arg(a.path(2)?);
                wgsl(self.resolve_input_type_at(&a.text(0)?, &a.text(1)?, &path))
            }
            "resolveOutputHandleType" => {
                let path = self.path_arg(a.path(2)?);
                wgsl(self.resolve_output_handle_type_at(&a.text(0)?, &a.text(1)?, &path))
            }
            "typesAt" => {
                let path = self.path_arg(a.path(0)?);
                self.types_at_json(&path)?
            }
            "nodeSockets" => {
                let path = self.path_arg(a.path(0)?);
                self.node_sockets_json(&path)?
            }
            "isLocked" => json!(self.is_locked_at(&self.path_arg(a.path(0)?))),
            "isLockedAt" => json!(self.is_locked_at(&a.texts(0)?)),
            "hiddenInputs" => {
                let path = self.path_arg(a.path(1)?);
                sorted(self.hidden_inputs_at(&a.text(0)?, &path))
            }
            "nodeLabel" => json!(self.node_label(&a.text(0)?)),
            "defaultNodeLabel" => json!(self.default_node_label(&a.text(0)?)),
            "pathLabels" => {
                let path = self.path_arg(a.path(0)?);
                Value::Array(
                    self.path_labels(&path)
                        .into_iter()
                        .map(|(id, label, locked)| json!({ "id": id, "label": label, "locked": locked }))
                        .collect(),
                )
            }
            "typeChoice" => {
                let path = self.path_arg(a.path(1)?);
                match self.type_choice_at(&a.text(0)?, &path) {
                    Some(choice) => {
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
                    None => Value::Null,
                }
            }
            "variableChoices" => {
                let path = self.path_arg(a.path(1)?);
                let mut out = Vec::new();
                for choice in self.variable_choices_at(&a.text(0)?, &path) {
                    let mut object = json!({
                        "variable": type_variable_json(&choice.variable)?,
                        "type": wgsl(choice.ty),
                        "inferred": wgsl(choice.inferred),
                        "inferable": choice.inferable,
                    });
                    if let Some(forced) = choice.forced {
                        object["forced"] = wgsl(forced);
                    }
                    out.push(object);
                }
                Value::Array(out)
            }
            "connectableEntries" => {
                let entries = add_menu_entries(self);
                let found = connectable_entries(self, &entries, &a.pending(0)?);
                Value::Array(found.iter().map(entry_json).collect::<Result<_, _>>()?)
            }
            "entryHandleFor" => {
                let key = a.text(0)?;
                let entries = add_menu_entries(self);
                let entry = entries
                    .iter()
                    .find(|e| e.key == key)
                    .ok_or_else(|| a.bad(0, format!("names no menu entry \"{key}\"")))?;
                opt_string_value(entry_handle_for(self, entry, &a.pending(1)?))
            }
            "isValidConnection" => json!(self.is_valid_connection(&a.connection(0)?)),
            "isLabelAvailable" => {
                let exclude = match a.values.get(1) {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(a.text(1)?),
                };
                json!(self.is_label_available(&a.text(0)?, exclude.as_deref()))
            }
            "getZoneItems" => {
                let items = self.zone_items_of(&a.text(0)?);
                Value::Array(items.iter().map(zone_item_json).collect())
            }
            "zoneKind" => match self.active_zones().zones.get(&a.text(0)?) {
                Some(zone) => json!(zone.kind.id()),
                None => Value::Null,
            },
            "getRenderItems" => {
                let items = self.render_items_of(&a.text(0)?);
                Value::Array(items.iter().map(zone_item_json).collect())
            }
            "asset" => match self.asset(&a.text(0)?) {
                Some(asset) => ser(asset)?,
                None => Value::Null,
            },
            "assetUsages" => self
                .asset_usages()
                .into_iter()
                .map(|(id, count)| (id, json!(count)))
                .collect::<Map<_, _>>()
                .into(),
            "missingAsset" => {
                let with_file: HashSet<String> = a.texts(1)?.into_iter().collect();
                json!(self.missing_asset(&a.text(0)?, |id| with_file.contains(id)))
            }
            "outdatedLibraryVersion" => match self.outdated_library_label(&a.text(0)?) {
                Some(label) => json!({ "label": label, "archived": false }),
                None => Value::Null,
            },
            "hasUnsavedChanges" => json!(self.has_unsaved_changes()),
            "getPrunableGroups" => Value::Array(
                self.prunable_groups()
                    .into_iter()
                    .map(|g| json!({ "ref": g.reference, "label": g.label, "nodeCount": g.node_count }))
                    .collect(),
            ),
            "getProjectJson" => json!(project_json_text(self)?),
            "addMenuEntries" => Value::Array(
                add_menu_entries(self)
                    .iter()
                    .map(entry_json)
                    .collect::<Result<_, _>>()?,
            ),
            "searchEntries" => {
                let entries = add_menu_entries(self);
                let results = search_entries(&entries, &a.text(0)?, &|_| true);
                Value::Array(results.iter().map(search_result_json).collect::<Result<_, _>>()?)
            }
            "zoneAnalysis" => {
                let doc = self.analysed_document(&a, 0)?;
                zone_analysis_json(&self.zone_analysis(doc))
            }
            "frameAnalysis" => {
                let doc = self.analysed_document(&a, 0)?;
                frame_analysis_json(&self.frame_analysis(doc))
            }
            "passAnalysis" => {
                let path = self.path_arg(a.path(0)?);
                let analysis = self.pass_analysis();
                let doc = self.document_at(&path);
                let links: Map<String, Value> = doc
                    .edges()
                    .iter()
                    .map(|edge| {
                        let link = analysis.link(&path, edge).as_ref().map_or(Value::Null, texture_link_json);
                        (edge.id.clone(), link)
                    })
                    .collect();
                let renders: Map<String, Value> = analysis
                    .renders()
                    .iter()
                    .map(|(id, socket)| (id.clone(), socket_ref_json(socket)))
                    .collect();
                json!({ "links": links, "renders": renders })
            }
            "frameValueAnalysis" => {
                let path = self.path_arg(a.path(0)?);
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
                        let link = analysis.link(&path, edge).as_ref().map_or(Value::Null, frame_link_json);
                        (edge.id.clone(), link)
                    })
                    .collect();
                json!({ "outputs": outputs, "links": links })
            }
            "unavailableLinks" => {
                let path = self.path_arg(a.path(0)?);
                let doc_ref = self.definition_ref_at(&path);
                sorted(self.unavailable_links(&doc_ref, &path))
            }
            "cpuEvaluate" => {
                let options = EvalOptions {
                    color_space: serde_json::from_value(a.raw(2)?.clone())
                        .map_err(|e| a.bad(2, e.to_string()))?,
                    resolution: a.pair(3)?,
                    clock: match a.raw(5) {
                        Ok(clock) => serde_json::from_value::<Clock>(clock.clone())
                            .map_err(|e| a.bad(5, e.to_string()))?,
                        Err(_) => Clock::default(),
                    },
                };
                let value = evaluate_with(self, &a.text(0)?, &a.text(1)?, &options, a.pair(4)?)
                    .map_err(|e| QueryError::Serialise(e.to_string()))?;
                ser(&value)?
            }
            "exportGroups" => match self.export_group(&a.text(0)?) {
                Some(export) => json!({
                    "name": export.name,
                    "json": export.json,
                    "assets": export.assets.iter().map(ser::<crate::assets::Asset>).collect::<Result<Vec<_>, _>>()?,
                }),
                None => Value::Null,
            },
            "copyNodes" => match self.copy_nodes(&a.texts(0)?) {
                Some(clipboard) => json!({
                    "nodes": clipboard.nodes.iter().map(ser::<GraphNode>).collect::<Result<Vec<_>, _>>()?,
                    "edges": clipboard.edges.iter().map(ser::<GraphEdge>).collect::<Result<Vec<_>, _>>()?,
                    "from": clipboard.from,
                }),
                None => Value::Null,
            },
            "isEdgeInvalid" => json!(self.active_zones().invalid_edges.contains(&a.text(0)?)),
            "zoneLinkReason" => {
                let edge = a.text(0)?;
                opt_string_value(self.active_zones().reasons.get(&edge).map(|r| (*r).to_owned()))
            }
            "editableScopes" => json!(editable_scopes(&self.project)),
            "activeArea" => opt_string_value(self.active_area_id().map(str::to_owned)),
            "reachableShaderHash" => {
                let ignored: rustc_hash::FxHashSet<String> = match a.values.first() {
                    None | Some(Value::Null) => rustc_hash::FxHashSet::default(),
                    Some(_) => a.texts(0)?.into_iter().collect(),
                };
                json!(reachable_shader_hash(&self.project, self.assets(), &ignored))
            }
            "planShaderHash" => {
                let options = a.shader_options(0)?;
                json!(self.plan_shader_hash(&options)?)
            }
            "renderPlan" => {
                let options = a.shader_options(0)?;
                render_plan_wire_json(&self.render_plan(&options)?.plan)
            }
            "planUniformChanges" => {
                let options = a.shader_options(0)?;
                let plan = self.render_plan(&options)?;
                Value::Object(
                    plan.uniform_changes(&self.project)
                        .iter()
                        .map(|(name, value)| (name.clone(), uniform_value_json(value)))
                        .collect(),
                )
            }
            "planUniforms" => {
                let options = a.shader_options(0)?;
                let plan = self.render_plan(&options)?;
                Value::Object(
                    plan_uniforms(&plan.plan, &self.project)
                        .iter()
                        .map(|(name, value)| (name.clone(), crate::codegen::uniform_value_json(value)))
                        .collect(),
                )
            }
            other => return Err(QueryError::Unknown(other.to_owned())),
        };
        Ok(result)
    }

    /// The path a query means when it's given none: the current one.
    fn path_arg(&self, path: Option<Vec<String>>) -> Vec<String> {
        path.unwrap_or_else(|| self.path.clone())
    }

    /// The document a doc-only analysis reads: named by its definition key, as
    /// `{ "definition": key }`, or by the path leading to it.
    fn analysed_document(&self, a: &Args, index: usize) -> Result<&GraphDocument, QueryError> {
        match a.values.get(index) {
            Some(Value::Object(named)) => {
                let key = named
                    .get("definition")
                    .and_then(Value::as_str)
                    .ok_or_else(|| a.bad(index, "names no \"definition\" key"))?;
                self.project
                    .document(key)
                    .ok_or_else(|| a.bad(index, format!("names no definition \"{key}\"")))
            }
            _ => Ok(self.document_at(&self.path_arg(a.path(index)?))),
        }
    }

    /// Every node of the document at `path` with the types it resolves to there.
    fn resolved_types_at(&self, path: &[String]) -> Vec<(String, Arc<ResolvedNodeTypes>)> {
        let doc_ref = self.definition_ref_at(path);
        let bindings = self.view_bindings(&doc_ref, path);
        self.document_at(path)
            .nodes()
            .iter()
            .map(|node| (node.id.clone(), self.resolver.resolve(&self.project, node, &bindings)))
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

    /// Each node's inputs, outputs and the type of each handle, for the editor's sockets.
    fn node_sockets_json(&self, path: &[String]) -> Result<Value, QueryError> {
        let mut out = Map::new();
        for (id, types) in self.resolved_types_at(path) {
            let outputs: Map<String, Value> = types
                .resolved_outputs
                .iter()
                .map(|output| (output.id.clone(), wgsl(types.output_handle_type(&output.id))))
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
pub struct PlanCache(Mutex<Vec<CachedPlanEntry>>);

impl PlanCache {
    /// The frame program steps of the plans kept.
    pub(crate) fn steps(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
) -> Option<Arc<CachedPlan>> {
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
    plan: Arc<CachedPlan>,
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
    ignored: Arc<IgnoredValues>,
    json: OnceLock<String>,
    /// The places of the uniform inputs in `plan.uniform_inputs`, by node.
    inputs_by_node: Vec<(String, Vec<usize>)>,
    /// The uniform inputs' values as the plan's JSON gives them.
    generated: UniformReport,
    /// The uniform inputs' values as last given out, by the JSON or `uniform_changes`.
    reported: Mutex<UniformReport>,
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
        ignored: Arc<IgnoredValues>,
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
        let given: rustc_hash::FxHashMap<&str, &UniformValue> =
            plan.uniforms.iter().map(|(name, value)| (name.as_str(), value)).collect();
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
            reported: Mutex::new(generated.clone()),
            generated,
            inputs_by_node: by_node,
            plan,
            reuse,
            ignored,
            json: OnceLock::new(),
        }
    }

    /// The uniform inputs whose values changed since they were last given out,
    /// by the plan's JSON or by this, with their values now.
    pub fn uniform_changes(&self, project: &super::GraphProject) -> Vec<(String, UniformValue)> {
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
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
                let value = uniform_input_value(input, resolved.as_ref());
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
        "{:?}|{}",
        options.uniform_scopes,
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
            let mut cached = self.plans.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = cached.first_mut()
                && entry.context == context
            {
                return Ok(entry.current_hash(&self.project, self.assets()).to_owned());
            }
        }
        self.render_plan(options)?;
        let mut cached = self.plans.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(cached
            .first_mut()
            .map(|entry| entry.current_hash(&self.project, self.assets()).to_owned())
            .unwrap_or_default())
    }

    /// The render plan for `options`, reused while the shader hash, ignoring
    /// the plan's uniform inputs, is unchanged, as are the uniform scopes and settings.
    pub fn render_plan(
        &self,
        options: &ShaderOptions,
    ) -> Result<Arc<CachedPlan>, QueryError> {
        let context = plan_context(&self.project, options)?;
        let mut cached = self.plans.0.lock().unwrap_or_else(PoisonError::into_inner);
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
            _ => Arc::new(IgnoredValues::new(
                &plan
                    .uniform_inputs
                    .iter()
                    .map(|(_, input)| uniform_input_key(&input.node, &input.input))
                    .collect(),
            )),
        };
        let hash = reachable_shader_hash_of(&self.project, self.assets(), &ignored);
        let plan = Arc::new(CachedPlan::new(plan, reuse, ignored, &self.project));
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
    ) -> Result<(Arc<CachedPlan>, String), QueryError> {
        let cached = self.render_plan(options)?;
        *cached.reported.lock().unwrap_or_else(PoisonError::into_inner) = cached.generated.clone();
        if let Some(text) = cached.json.get() {
            let text = text.clone();
            return Ok((cached, text));
        }
        let text = render_plan_wire_text(&cached.plan)
            .map_err(|e| QueryError::Serialise(e.to_string()))?;
        let text = cached.json.get_or_init(|| text).clone();
        Ok((cached, text))
    }

    /// The answer to a read as JSON text. A render plan's text is kept with the plan.
    pub fn query_text(&self, query: &Value) -> Result<String, QueryError> {
        if query.get("kind").and_then(Value::as_str) == Some("renderPlan") {
            let values: &[Value] = match query.get("args") {
                None => &[],
                Some(Value::Array(values)) => values,
                Some(_) => return Err(QueryError::Malformed),
            };
            let options = Args {
                kind: "renderPlan",
                values,
            }
            .shader_options(0)?;
            return Ok(self.render_plan_text(&options)?.1);
        }
        serde_json::to_string(&self.query(query)?).map_err(|e| QueryError::Serialise(e.to_string()))
    }
}

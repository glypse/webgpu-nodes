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

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::static_data::default_screen;
use super::{Connection, GraphDocument, GraphModel, GraphNode};
use crate::catalog::{
    AddMenuEntry, EntryKind, EntryOption, Pending, SearchResult, add_menu_entries,
    connectable_entries, entry_handle_for, search_entries,
};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::codegen::{
    CodegenGraph, RenderPlan, ShaderOptions, editable_scopes, generate_render_plan, plan_uniforms,
    reachable_shader_hash, render_plan_json,
};
use crate::frame::{FrameLink, FrameValueAnalysis};
use crate::graph::FrameAnalysis;
use crate::passes::{SocketRef, TextureLink};
use crate::types::{
    HandleType, InputControl, NodeInputDef, NodeOutputDef, TypeVariable, WgslType, ZoneItem,
};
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

pub(crate) fn control_json(control: &InputControl) -> Result<Value, QueryError> {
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

pub(crate) fn input_def_json(input: &NodeInputDef) -> Result<Value, QueryError> {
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

pub(crate) fn entry_json(entry: &AddMenuEntry) -> Result<Value, QueryError> {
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

fn search_result_json(result: &SearchResult) -> Result<Value, QueryError> {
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
    /// The model at `path`: this one when the path is the current one or none
    /// is given, otherwise a copy looking at that path.
    fn at_path(&self, path: Option<Vec<String>>) -> Cow<'_, GraphModel> {
        match path {
            Some(path) if path != self.path => {
                let mut copy = self.clone();
                copy.path = path;
                Cow::Owned(copy)
            }
            _ => Cow::Borrowed(self),
        }
    }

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
                let model = self.at_path(a.path(1)?);
                let inputs = model.resolve_node_inputs(&a.text(0)?);
                Value::Array(inputs.iter().map(input_def_json).collect::<Result<_, _>>()?)
            }
            "resolveNodeOutputs" => {
                let model = self.at_path(a.path(1)?);
                let outputs = model.resolve_node_outputs(&a.text(0)?);
                Value::Array(outputs.iter().map(output_def_json).collect())
            }
            "resolveInputType" => {
                let model = self.at_path(a.path(2)?);
                wgsl(model.resolve_input_type(&a.text(0)?, &a.text(1)?))
            }
            "resolveOutputHandleType" => {
                let model = self.at_path(a.path(2)?);
                wgsl(model.resolve_output_handle_type(&a.text(0)?, &a.text(1)?))
            }
            "isLocked" => json!(self.is_locked_at(&self.path_arg(a.path(0)?))),
            "isLockedAt" => json!(self.is_locked_at(&a.texts(0)?)),
            "hiddenInputs" => {
                let model = self.at_path(a.path(1)?);
                sorted(model.hidden_inputs(&a.text(0)?))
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
                let model = self.at_path(a.path(1)?);
                match model.type_choice(&a.text(0)?) {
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
                let model = self.at_path(a.path(1)?);
                let mut out = Vec::new();
                for choice in model.variable_choices(&a.text(0)?) {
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
                let model = self.at_path(a.path(0)?);
                zone_analysis_json(&model.zone_analysis(model.document_here()))
            }
            "frameAnalysis" => {
                let model = self.at_path(a.path(0)?);
                frame_analysis_json(&model.frame_analysis(model.document_here()))
            }
            "passAnalysis" => {
                let model = self.at_path(a.path(0)?);
                let analysis = model.pass_analysis();
                let doc = model.document_here();
                let links: Map<String, Value> = doc
                    .edges()
                    .iter()
                    .map(|edge| {
                        let link = analysis.link(&model.path, edge).as_ref().map_or(Value::Null, texture_link_json);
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
                let model = self.at_path(a.path(0)?);
                let analysis = FrameValueAnalysis::of(CodegenGraph {
                    project: &model.project,
                    resolver: &model.resolver,
                });
                let doc = model.document_here();
                let mut outputs = Map::new();
                for node in doc.nodes() {
                    let mut handles = Map::new();
                    for output in model.resolve_node_outputs(&node.id) {
                        let frame = analysis.is_frame_value(&model.path, &node.id, &output.id);
                        handles.insert(output.id.clone(), json!(frame));
                    }
                    outputs.insert(node.id.clone(), Value::Object(handles));
                }
                let links: Map<String, Value> = doc
                    .edges()
                    .iter()
                    .map(|edge| {
                        let link = analysis.link(&model.path, edge).as_ref().map_or(Value::Null, frame_link_json);
                        (edge.id.clone(), link)
                    })
                    .collect();
                json!({ "outputs": outputs, "links": links })
            }
            "unavailableLinks" => {
                let path = a.path(0)?;
                let model = self.at_path(path.clone());
                let path = model.path.clone();
                let doc_ref = model.definition_ref_at(&path);
                sorted(model.unavailable_links(&doc_ref, &path))
            }
            "isEdgeInvalid" => json!(self.active_zones().invalid_edges.contains(&a.text(0)?)),
            "zoneLinkReason" => {
                let edge = a.text(0)?;
                opt_string_value(self.active_zones().reasons.get(&edge).map(|r| (*r).to_owned()))
            }
            "editableScopes" => json!(editable_scopes(&self.project)),
            "reachableShaderHash" => {
                let ignored: rustc_hash::FxHashSet<String> = match a.values.first() {
                    None | Some(Value::Null) => rustc_hash::FxHashSet::default(),
                    Some(_) => a.texts(0)?.into_iter().collect(),
                };
                json!(reachable_shader_hash(&self.project, self.assets(), &ignored))
            }
            "renderPlan" => {
                let options = a.shader_options(0)?;
                render_plan_json(&self.render_plan(&options)?.plan)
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

    /// The document at this model's path.
    fn document_here(&self) -> &GraphDocument {
        self.document_at(&self.path)
    }
}

fn opt_string_value(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

/// The last render plan made, with the state it was made from. Plans are
/// costly to generate and the editor asks for them on every edit.
#[derive(Default)]
pub struct PlanCache(Mutex<Option<(String, Arc<CachedPlan>)>>);

/// A render plan and its JSON, made once while the state it was made from holds.
pub struct CachedPlan {
    pub plan: RenderPlan,
    json: OnceLock<String>,
}

impl Clone for PlanCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl GraphModel {
    /// The render plan for `options`, reused while nothing it reads has changed.
    /// Every document's revision is part of the key, as are the assets, the
    /// settings and the uniform scopes.
    pub(crate) fn render_plan(&self, options: &ShaderOptions) -> Result<Arc<CachedPlan>, QueryError> {
        let serialise = |e: serde_json::Error| QueryError::Serialise(e.to_string());
        let revisions: Vec<(&str, u64)> = self
            .project
            .definitions
            .keys()
            .map(|key| (key.as_str(), self.project.revision(key)))
            .collect();
        let key = format!(
            "{revisions:?}|{:?}|{}|{}",
            options.uniform_scopes,
            serde_json::to_string(&self.project.assets).map_err(serialise)?,
            serde_json::to_string(&self.project.settings).map_err(serialise)?,
        );
        let mut cached = self.plans.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((known, plan)) = cached.as_ref()
            && *known == key
        {
            return Ok(plan.clone());
        }
        let plan = generate_render_plan(
            CodegenGraph {
                project: &self.project,
                resolver: &self.resolver,
            },
            options,
        )
        .map_err(|e| QueryError::Serialise(e.to_string()))?;
        let plan = Arc::new(CachedPlan {
            plan,
            json: OnceLock::new(),
        });
        *cached = Some((key, plan.clone()));
        Ok(plan)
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
            let cached = self.render_plan(&options)?;
            if let Some(text) = cached.json.get() {
                return Ok(text.clone());
            }
            let text = serde_json::to_string(&render_plan_json(&cached.plan))
                .map_err(|e| QueryError::Serialise(e.to_string()))?;
            return Ok(cached.json.get_or_init(|| text).clone());
        }
        serde_json::to_string(&self.query(query)?).map_err(|e| QueryError::Serialise(e.to_string()))
    }
}

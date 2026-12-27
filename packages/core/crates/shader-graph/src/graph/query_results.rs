//! The JSON answers of `Query`: one serialisable type per answer, and the
//! JSON Schema of each kind's answer, generated from those types into
//! `query-results.schema.json`. Each `Query` kind has one entry.
//!
//! The answers are built by `queries`, from these types, so the shape a
//! type serialises to is the shape its schema describes. Maps keyed by an id
//! are `IndexMap`s, which keep the order the model iterates them in.

use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use super::import_groups::GroupsExport;
use super::{GraphNode, NodeClipboard, TypeChoice, VariableChoice};
use crate::assets::Asset;
use crate::catalog::{AddMenuEntry, EntryKind, EntryOption, SearchResult};
use crate::codegen::UniformValue;
use crate::compatibility::{Incompatibility, Target};
use crate::export::Export;
use crate::frame::FrameLink;
use crate::graph::FrameAnalysis;
use crate::passes::{SocketRef, TextureLink};
use crate::props::PropsSchema;
use crate::types::{
    BufferMode, EnumVariant, HandleType, InputControl, NodeData, NodeInputDef, NodeOutputDef,
    ResolvedNodeTypes, TypeVariable, WgslType, ZoneItem,
};
use crate::zones::{Zone, ZoneAnalysis};

fn is_false(value: &bool) -> bool {
    !*value
}

/// A group definition nothing instances, as `getPrunableGroups` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct PrunableGroupWire {
    #[serde(rename = "ref")]
    pub reference: String,
    pub label: String,
    pub node_count: usize,
}

/// A group on a path, with its label and whether it is locked.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct PathLabelWire {
    pub id: String,
    pub label: String,
    pub locked: bool,
}

/// A library node's group when it instances an older version: the group's label, and whether that version is archived.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct OutdatedLibraryWire {
    pub label: String,
    pub archived: bool,
}

/// How a value of an unlinked input is edited.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ControlWire {
    Number {
        #[serde(skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        #[serde(rename = "softMin", skip_serializing_if = "Option::is_none")]
        soft_min: Option<f64>,
        #[serde(rename = "softMax", skip_serializing_if = "Option::is_none")]
        soft_max: Option<f64>,
        #[serde(default, skip_serializing_if = "is_false")]
        compiled: bool,
    },
    Toggle {
        #[serde(default, skip_serializing_if = "is_false")]
        compiled: bool,
    },
    Color,
    Wheel,
    Enum {
        variants: Vec<EnumVariant>,
    },
}

impl From<&InputControl> for ControlWire {
    fn from(control: &InputControl) -> Self {
        match control {
            InputControl::Number {
                min,
                max,
                soft_min,
                soft_max,
                compiled,
            } => Self::Number {
                min: *min,
                max: *max,
                soft_min: *soft_min,
                soft_max: *soft_max,
                compiled: *compiled,
            },
            InputControl::Toggle { compiled } => Self::Toggle {
                compiled: *compiled,
            },
            InputControl::Color => Self::Color,
            InputControl::Wheel => Self::Wheel,
            InputControl::Enum { variants } => Self::Enum {
                variants: variants.clone(),
            },
        }
    }
}

/// An input of a node, as `resolveNodeInputs` and the sockets answer it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct InputDefWire {
    pub id: String,
    pub label: String,
    pub types: Vec<WgslType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub variadic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<ControlWire>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub frame: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fallback: bool,
}

impl From<&NodeInputDef> for InputDefWire {
    fn from(input: &NodeInputDef) -> Self {
        Self {
            id: input.id.clone(),
            label: input.label.clone(),
            types: input.types.clone(),
            family: input.family.clone(),
            variadic: input.variadic,
            control: input.control.as_ref().map(ControlWire::from),
            frame: input.frame,
            fallback: input.fallback,
        }
    }
}

/// An output of a node, as `resolveNodeOutputs` and the sockets answer it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct OutputDefWire {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub ty: WgslType,
}

impl From<&NodeOutputDef> for OutputDefWire {
    fn from(output: &NodeOutputDef) -> Self {
        Self {
            id: output.id.clone(),
            label: output.label.clone(),
            ty: output.ty,
        }
    }
}

/// A node's resolved types, as `typesAt` answers them.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct TypesWire {
    #[ts(as = "BTreeMap<String, WgslType>")]
    pub input_types: IndexMap<String, WgslType>,
    pub output_type: WgslType,
    pub resolved_inputs: Vec<InputDefWire>,
    pub resolved_outputs: Vec<OutputDefWire>,
    #[ts(as = "BTreeMap<String, WgslType>")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bindings: Option<IndexMap<String, WgslType>>,
}

impl From<&ResolvedNodeTypes> for TypesWire {
    fn from(types: &ResolvedNodeTypes) -> Self {
        Self {
            input_types: types
                .input_types
                .iter()
                .map(|(input, ty)| (input.clone(), *ty))
                .collect(),
            output_type: types.output_type,
            resolved_inputs: types
                .resolved_inputs
                .iter()
                .map(InputDefWire::from)
                .collect(),
            resolved_outputs: types
                .resolved_outputs
                .iter()
                .map(OutputDefWire::from)
                .collect(),
            bindings: types.bindings.as_ref().map(|bindings| {
                bindings
                    .iter()
                    .map(|(variable, ty)| (variable.clone(), *ty))
                    .collect()
            }),
        }
    }
}

/// A node's inputs, outputs and handle types, as `nodeSockets` answers them.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SocketsWire {
    pub inputs: Vec<InputDefWire>,
    pub outputs: Vec<OutputDefWire>,
    #[ts(as = "BTreeMap<String, WgslType>")]
    pub input_types: IndexMap<String, WgslType>,
    #[ts(as = "BTreeMap<String, WgslType>")]
    pub output_types: IndexMap<String, WgslType>,
}

/// What the editor offers for a node's type picker, as `typeChoices` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct TypeChoiceWire {
    pub types: Vec<WgslType>,
    pub inferable: bool,
    pub inferred: WgslType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced: Option<WgslType>,
}

impl From<&TypeChoice> for TypeChoiceWire {
    fn from(choice: &TypeChoice) -> Self {
        Self {
            types: choice.types.clone(),
            inferable: choice.inferable,
            inferred: choice.inferred,
            forced: choice.forced,
        }
    }
}

/// A type variable of a document, as `variableChoices` shows it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct TypeVariableWire {
    pub id: String,
    pub name: String,
    pub types: Vec<WgslType>,
}

impl From<&TypeVariable> for TypeVariableWire {
    fn from(variable: &TypeVariable) -> Self {
        Self {
            id: variable.id.clone(),
            name: variable.name.clone(),
            types: variable.types.clone(),
        }
    }
}

/// What a group node's type variable takes, as `variableChoices` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct VariableChoiceWire {
    pub variable: TypeVariableWire,
    #[serde(rename = "type")]
    pub ty: WgslType,
    pub inferred: WgslType,
    pub inferable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced: Option<WgslType>,
}

impl From<&VariableChoice> for VariableChoiceWire {
    fn from(choice: &VariableChoice) -> Self {
        Self {
            variable: TypeVariableWire::from(&choice.variable),
            ty: choice.ty,
            inferred: choice.inferred,
            inferable: choice.inferable,
            forced: choice.forced,
        }
    }
}

/// The kind of an add menu entry, and what it adds, flattened into the entry.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum EntryKindWire {
    Node {
        #[serde(rename = "type")]
        node_type: String,
    },
    Group {
        #[serde(rename = "definitionRef")]
        definition_ref: String,
    },
    Zone {
        zone: String,
    },
    Link {
        source: String,
    },
}

impl From<&EntryKind> for EntryKindWire {
    fn from(kind: &EntryKind) -> Self {
        match kind {
            EntryKind::Node { node_type } => Self::Node {
                node_type: node_type.clone(),
            },
            EntryKind::Group { definition_ref } => Self::Group {
                definition_ref: definition_ref.clone(),
            },
            EntryKind::Zone(kind) => Self::Zone {
                zone: kind.id().to_owned(),
            },
            EntryKind::Link { source } => Self::Link {
                source: source.clone(),
            },
        }
    }
}

/// One of an entry's choices, as the add menu lists it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct EntryOptionWire {
    pub label: String,
    pub data: NodeData,
    pub is_default: bool,
}

impl From<&EntryOption> for EntryOptionWire {
    fn from(option: &EntryOption) -> Self {
        Self {
            label: option.label.clone(),
            data: option.data.clone(),
            is_default: option.is_default,
        }
    }
}

/// An add menu entry, as `addMenuEntries`, `connectableEntries` and `searchEntries` answer it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct EntryWire {
    pub key: String,
    pub label: String,
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub heading: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub section: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_section: Option<String>,
    #[serde(flatten)]
    #[ts(flatten)]
    pub kind: EntryKindWire,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<NodeData>,
    pub choices: Vec<Vec<EntryOptionWire>>,
    pub disabled: bool,
    pub deletable: bool,
}

impl From<&AddMenuEntry> for EntryWire {
    fn from(entry: &AddMenuEntry) -> Self {
        Self {
            key: entry.key.clone(),
            label: entry.label.clone(),
            aliases: entry.aliases.clone(),
            description: entry.description.clone(),
            heading: entry.heading.clone(),
            section: entry.section.clone(),
            search_section: entry.search_section.clone(),
            kind: EntryKindWire::from(&entry.kind),
            data: entry.data.clone(),
            choices: entry
                .choices
                .iter()
                .map(|group| group.iter().map(EntryOptionWire::from).collect())
                .collect(),
            disabled: entry.disabled,
            deletable: entry.deletable,
        }
    }
}

/// An entry a search found: where the query matched, as flat `[start, end, ...]` byte ranges.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SearchResultWire {
    pub entry: EntryWire,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[ts(type = "number[]")]
    pub label_ranges: Vec<usize>,
    #[ts(type = "number[]")]
    pub alias_ranges: Vec<usize>,
}

impl From<&SearchResult> for SearchResultWire {
    fn from(result: &SearchResult) -> Self {
        Self {
            entry: EntryWire::from(&result.entry),
            alias: result.alias.clone(),
            label_ranges: flat_ranges(&result.label_ranges),
            alias_ranges: flat_ranges(&result.alias_ranges),
        }
    }
}

fn flat_ranges(ranges: &[(usize, usize)]) -> Vec<usize> {
    ranges
        .iter()
        .flat_map(|(start, end)| [*start, *end])
        .collect()
}

/// A handle's type: a fixed one, or the type variable it follows.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(untagged)]
pub enum HandleTypeWire {
    Fixed(WgslType),
    Variable { variable: String },
}

/// A zone item or Render Texture output, as its socket: the saved format writes a handle
/// without its `type` when that is inferred.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct ZoneItemWire {
    pub id: String,
    pub label: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<HandleTypeWire>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// Set on a compute zone's buffer item, whose `type` is then its element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffer: Option<BufferMode>,
}

impl From<&ZoneItem> for ZoneItemWire {
    fn from(item: &ZoneItem) -> Self {
        Self {
            id: item.id.clone(),
            label: item.label.clone(),
            ty: match &item.ty {
                HandleType::Fixed(ty) => Some(HandleTypeWire::Fixed(*ty)),
                HandleType::Variable { variable } => Some(HandleTypeWire::Variable {
                    variable: variable.clone(),
                }),
                HandleType::Inferred => None,
            },
            format: item.format.clone(),
            size: item.size.clone(),
            buffer: item.buffer,
        }
    }
}

/// A zone, as `zoneAnalysis` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoneWire {
    pub id: String,
    pub kind: String,
    pub input_id: String,
    pub output_id: String,
    pub parent: Option<String>,
    pub depth: usize,
    pub members: BTreeSet<String>,
}

impl From<&Zone> for ZoneWire {
    fn from(zone: &Zone) -> Self {
        Self {
            id: zone.id.clone(),
            kind: zone.kind.id().to_owned(),
            input_id: zone.input_id.clone(),
            output_id: zone.output_id.clone(),
            parent: zone.parent.clone(),
            depth: zone.depth,
            members: zone.members.iter().cloned().collect(),
        }
    }
}

/// The zones of a document, as `zoneAnalysis` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoneAnalysisWire {
    #[ts(as = "BTreeMap<String, ZoneWire>")]
    pub zones: IndexMap<String, ZoneWire>,
    #[ts(type = "Record<string, string>")]
    pub zone_of_boundary: IndexMap<String, String>,
    #[ts(type = "Record<string, string | null>")]
    pub node_zone: IndexMap<String, Option<String>>,
    pub invalid_edges: BTreeSet<String>,
    #[ts(type = "Record<string, string>")]
    pub reasons: IndexMap<String, String>,
    pub unpaired: BTreeSet<String>,
}

impl From<&ZoneAnalysis> for ZoneAnalysisWire {
    fn from(analysis: &ZoneAnalysis) -> Self {
        Self {
            zones: analysis
                .zones
                .iter()
                .map(|(id, zone)| (id.clone(), ZoneWire::from(zone)))
                .collect(),
            zone_of_boundary: analysis
                .zone_of_boundary
                .iter()
                .map(|(node, zone)| (node.clone(), zone.clone()))
                .collect(),
            node_zone: analysis
                .node_zone
                .iter()
                .map(|(node, zone)| (node.clone(), zone.clone()))
                .collect(),
            invalid_edges: analysis.invalid_edges.iter().cloned().collect(),
            reasons: analysis
                .reasons
                .iter()
                .map(|(edge, reason)| (edge.clone(), (*reason).to_owned()))
                .collect(),
            unpaired: analysis.unpaired.iter().cloned().collect(),
        }
    }
}

/// A frame, as `frameAnalysis` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct FrameWire {
    pub id: String,
    pub parent: Option<String>,
    pub depth: usize,
    pub children: Vec<String>,
    pub descendants: BTreeSet<String>,
}

/// The frames of a document, as `frameAnalysis` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct FrameAnalysisWire {
    #[ts(as = "BTreeMap<String, FrameWire>")]
    pub frames: IndexMap<String, FrameWire>,
    #[ts(type = "Record<string, string>")]
    pub frame_of: IndexMap<String, String>,
}

impl From<&FrameAnalysis> for FrameAnalysisWire {
    fn from(analysis: &FrameAnalysis) -> Self {
        Self {
            frames: analysis
                .frames
                .iter()
                .map(|(id, frame)| {
                    (
                        id.clone(),
                        FrameWire {
                            id: frame.id.clone(),
                            parent: frame.parent.clone(),
                            depth: frame.depth,
                            children: frame.children.clone(),
                            descendants: frame.descendants.clone(),
                        },
                    )
                })
                .collect(),
            frame_of: analysis
                .frame_of
                .iter()
                .map(|(node, frame)| (node.clone(), frame.clone()))
                .collect(),
        }
    }
}

/// How a link carries a texture, as `passLinks` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TextureLinkWire {
    Sample,
    Render { id: String },
    Invalid { reason: String },
}

impl From<&TextureLink> for TextureLinkWire {
    fn from(link: &TextureLink) -> Self {
        match link {
            TextureLink::Sample => Self::Sample,
            TextureLink::Render { id } => Self::Render { id: id.clone() },
            TextureLink::Invalid { reason } => Self::Invalid {
                reason: reason.to_string(),
            },
        }
    }
}

/// An output of a node computed at a path, as `passRenders` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct SocketRefWire {
    pub path: Vec<String>,
    pub node: String,
    pub handle: String,
}

impl From<&SocketRef> for SocketRefWire {
    fn from(socket: &SocketRef) -> Self {
        Self {
            path: socket.path.clone(),
            node: socket.node.clone(),
            handle: socket.handle.clone(),
        }
    }
}

/// How a link carries a frame value, as `frameValueAnalysis` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FrameLinkWire {
    Frame,
    Invalid { reason: String },
}

impl From<&FrameLink> for FrameLinkWire {
    fn from(link: &FrameLink) -> Self {
        match link {
            FrameLink::Frame => Self::Frame,
            FrameLink::Invalid { reason } => Self::Invalid {
                reason: reason.to_string(),
            },
        }
    }
}

/// Which outputs of a document carry a frame value, and which links carry one.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct FrameValueAnalysisWire {
    #[ts(type = "Record<string, Record<string, boolean>>")]
    pub outputs: IndexMap<String, IndexMap<String, bool>>,
    #[ts(as = "BTreeMap<String, Option<FrameLinkWire>>")]
    pub links: IndexMap<String, Option<FrameLinkWire>>,
}

/// What `linkAnalysis` answers: the texture links and the frame values of the document at a
/// path, as what changed since the answer the caller holds (`version`), or the whole answer
/// when `full`. An entry in `pass` or `frame` that is `null` is a link doing nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct LinkAnalysisWire {
    /// The version the caller holds once it applies this, and sends back as `since`.
    pub version: u64,
    /// Whether this replaces what the caller holds, not changes it.
    pub full: bool,
    /// Links (by edge id) whose texture link is new or changed.
    #[ts(as = "BTreeMap<String, Option<TextureLinkWire>>")]
    pub pass: IndexMap<String, Option<TextureLinkWire>>,
    /// Edges gone.
    pub pass_removed: Vec<String>,
    /// Nodes (by id) whose outputs' frame values are new or changed, by output handle.
    #[ts(type = "Record<string, Record<string, boolean>>")]
    pub outputs: IndexMap<String, IndexMap<String, bool>>,
    /// Nodes gone.
    pub outputs_removed: Vec<String>,
    /// Links (by edge id) whose frame link is new or changed.
    #[ts(as = "BTreeMap<String, Option<FrameLinkWire>>")]
    pub frame: IndexMap<String, Option<FrameLinkWire>>,
    /// Edges gone.
    pub frame_removed: Vec<String>,
}

/// A uniform's value: one number, or its components.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(untagged)]
pub enum UniformValueWire {
    Scalar(f64),
    Components(Vec<f64>),
}

impl From<&UniformValue> for UniformValueWire {
    fn from(value: &UniformValue) -> Self {
        match value.values.as_slice() {
            [one] => Self::Scalar(*one),
            many => Self::Components(many.to_vec()),
        }
    }
}

/// A map keyed by id, in the order the model iterates the ids.
pub type ById<T> = IndexMap<String, T>;

/// A group written as group text: the text that builds it.
#[derive(Serialize, JsonSchema)]
pub struct GroupSource {
    pub source: String,
}

/// The schema of each query kind's answer, keyed by the kind.
pub fn result_schemas(generator: &mut SchemaGenerator) -> BTreeMap<&'static str, Schema> {
    let mut schemas = BTreeMap::new();
    let mut put = |name: &'static str, schema: Schema| {
        schemas.insert(name, schema);
    };
    put(
        "resolveNode",
        generator.subschema_for::<Option<GraphNode>>(),
    );
    put("resolveInputType", generator.subschema_for::<WgslType>());
    put(
        "resolveOutputHandleType",
        generator.subschema_for::<WgslType>(),
    );
    put(
        "resolveNodeInputs",
        generator.subschema_for::<Vec<InputDefWire>>(),
    );
    put(
        "resolveNodeOutputs",
        generator.subschema_for::<Vec<OutputDefWire>>(),
    );
    put("typesAt", generator.subschema_for::<ById<TypesWire>>());
    put(
        "nodeSockets",
        generator.subschema_for::<ById<SocketsWire>>(),
    );
    put("isLocked", generator.subschema_for::<bool>());
    put("isLockedAt", generator.subschema_for::<bool>());
    put(
        "hiddenInputs",
        generator.subschema_for::<ById<BTreeSet<String>>>(),
    );
    put("nodeLabels", generator.subschema_for::<ById<String>>());
    put("defaultNodeLabel", generator.subschema_for::<String>());
    put(
        "pathLabels",
        generator.subschema_for::<Vec<PathLabelWire>>(),
    );
    put(
        "typeChoices",
        generator.subschema_for::<ById<TypeChoiceWire>>(),
    );
    put(
        "variableChoices",
        generator.subschema_for::<ById<Vec<VariableChoiceWire>>>(),
    );
    put(
        "connectableEntries",
        generator.subschema_for::<Vec<EntryWire>>(),
    );
    put(
        "entryHandleFor",
        generator.subschema_for::<Option<String>>(),
    );
    put("isValidConnection", generator.subschema_for::<bool>());
    put("isLabelAvailable", generator.subschema_for::<bool>());
    put("groupAsText", generator.subschema_for::<GroupSource>());
    put("signatures", generator.subschema_for::<Vec<String>>());
    put("warmLibraryTypes", generator.subschema_for::<usize>());
    put(
        "getZoneItems",
        generator.subschema_for::<Vec<ZoneItemWire>>(),
    );
    put("zoneKind", generator.subschema_for::<Option<String>>());
    put(
        "getRenderItems",
        generator.subschema_for::<Vec<ZoneItemWire>>(),
    );
    put("asset", generator.subschema_for::<Option<Asset>>());
    put("assetUsages", generator.subschema_for::<ById<usize>>());
    put("missingAsset", generator.subschema_for::<bool>());
    put(
        "outdatedLibraryVersion",
        generator.subschema_for::<Option<OutdatedLibraryWire>>(),
    );
    put("hasUnsavedChanges", generator.subschema_for::<bool>());
    put(
        "getPrunableGroups",
        generator.subschema_for::<Vec<PrunableGroupWire>>(),
    );
    put("getProjectJson", generator.subschema_for::<String>());
    put(
        "addMenuEntries",
        generator.subschema_for::<Vec<EntryWire>>(),
    );
    put(
        "searchEntries",
        generator.subschema_for::<Vec<SearchResultWire>>(),
    );
    put(
        "zoneAnalysis",
        generator.subschema_for::<ZoneAnalysisWire>(),
    );
    put(
        "frameAnalysis",
        generator.subschema_for::<FrameAnalysisWire>(),
    );
    put(
        "passLinks",
        generator.subschema_for::<ById<Option<TextureLinkWire>>>(),
    );
    put(
        "passRenders",
        generator.subschema_for::<ById<SocketRefWire>>(),
    );
    put(
        "frameValueAnalysis",
        generator.subschema_for::<FrameValueAnalysisWire>(),
    );
    put(
        "linkAnalysis",
        generator.subschema_for::<LinkAnalysisWire>(),
    );
    put(
        "unavailableLinks",
        generator.subschema_for::<BTreeSet<String>>(),
    );
    put("cpuEvaluate", generator.subschema_for::<Vec<f64>>());
    put(
        "exportGroups",
        generator.subschema_for::<Option<GroupsExport>>(),
    );
    put(
        "copyNodes",
        generator.subschema_for::<Option<NodeClipboard>>(),
    );
    put("isEdgeInvalid", generator.subschema_for::<bool>());
    put(
        "zoneLinkReason",
        generator.subschema_for::<Option<String>>(),
    );
    put("editableScopes", generator.subschema_for::<Vec<String>>());
    put("activeArea", generator.subschema_for::<Option<String>>());
    put("reachableShaderHash", generator.subschema_for::<String>());
    put("planShaderHash", generator.subschema_for::<String>());
    // The render plan's wire form is built by `codegen::wire`, which has no type
    // for it; its shape is a JSON object, which is all the schema can say.
    put("renderPlan", generator.subschema_for::<Value>());
    put(
        "planUniformChanges",
        generator.subschema_for::<ById<UniformValueWire>>(),
    );
    put(
        "planUniforms",
        generator.subschema_for::<ById<UniformValueWire>>(),
    );
    put(
        "compatibility",
        generator.subschema_for::<Vec<Incompatibility>>(),
    );
    put("props", generator.subschema_for::<PropsSchema>());
    put(
        "diagnostics",
        generator.subschema_for::<Vec<DiagnosticWire>>(),
    );
    put(
        "documentAsText",
        generator.subschema_for::<DocumentTextWire>(),
    );
    put("exportProject", generator.subschema_for::<Export>());
    put(
        "layoutGraphs",
        generator.subschema_for::<Vec<crate::layout::LayoutGraph>>(),
    );
    schemas
}

/// How serious a diagnostic is: an error breaks the project, a warning limits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A problem the core can detect, as `diagnostics` answers it. `path` is the
/// group path of the document it sits in (`[]` for the root and for project-wide
/// problems); the other fields name what it is about.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticWire {
    pub severity: Severity,
    /// A stable kebab-case name for the kind of problem.
    pub code: String,
    pub message: String,
    pub path: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    /// The renderer that can't run the problem's part, when it is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderer: Option<Target>,
}

/// A document as group text, as `documentAsText` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema, TS)]
pub struct DocumentTextWire {
    pub text: String,
}

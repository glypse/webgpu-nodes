//! The JSON answers of `Query`, as JSON Schema for `query-results.schema.json`.
//! An answer with a Rust type is derived from it; the rest are described inline,
//! in the shape `queries` writes them. Each `Query` kind has one entry.

use std::collections::BTreeMap;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Serialize;
use ts_rs::TS;

use super::import_groups::GroupsExport;
use super::{GraphNode, NodeClipboard};
use crate::assets::Asset;
use crate::compatibility::Incompatibility;
use crate::export::Export;
use crate::props::PropsSchema;
use crate::zones::ZoneKind;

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

/// The schema of each query kind's answer, keyed by the kind.
pub fn result_schemas(generator: &mut SchemaGenerator) -> BTreeMap<&'static str, Schema> {
    let mut schemas = BTreeMap::new();
    let mut add = |name: &'static str, schema: Schema| {
        schemas.insert(name, schema);
    };
    let node = generator.subschema_for::<Option<GraphNode>>();
    add("resolveNode", node);
    add(
        "resolveInputType",
        json_schema!({ "type": "string", "description": "A type's saved name." }),
    );
    add(
        "resolveOutputHandleType",
        json_schema!({ "type": "string", "description": "A type's saved name." }),
    );
    add(
        "resolveNodeInputs",
        json_schema!({
            "type": "array",
            "items": {
                "type": "object",
                "required": ["id", "label", "types"],
                "properties": {
                    "id": { "type": "string" },
                    "label": { "type": "string" },
                    "types": { "type": "array", "items": { "type": "string" } },
                    "family": { "type": "string" },
                    "variadic": { "const": true },
                    "control": { "type": "object", "required": ["kind"], "properties": { "kind": { "type": "string" } } },
                    "frame": { "const": true },
                    "fallback": { "const": true }
                }
            }
        }),
    );
    add(
        "resolveNodeOutputs",
        json_schema!({
            "type": "array",
            "items": {
                "type": "object",
                "required": ["id", "label", "type"],
                "properties": {
                    "id": { "type": "string" },
                    "label": { "type": "string" },
                    "type": { "type": "string" }
                }
            }
        }),
    );
    add(
        "typesAt",
        json_schema!({ "type": "object", "description": "Each node's resolved types, by node id." }),
    );
    add(
        "nodeSockets",
        json_schema!({
            "type": "object",
            "description": "Each node's sockets and handle types, by node id.",
            "additionalProperties": {
                "type": "object",
                "required": ["inputs", "outputs", "inputTypes", "outputTypes"],
                "properties": {
                    "inputs": { "type": "array" },
                    "outputs": { "type": "array" },
                    "inputTypes": { "type": "object", "additionalProperties": { "type": "string" } },
                    "outputTypes": { "type": "object", "additionalProperties": { "type": "string" } }
                }
            }
        }),
    );
    add("isLocked", json_schema!({ "type": "boolean" }));
    add("isLockedAt", json_schema!({ "type": "boolean" }));
    add(
        "hiddenInputs",
        json_schema!({
            "type": "object",
            "additionalProperties": { "type": "array", "items": { "type": "string" } }
        }),
    );
    add(
        "nodeLabels",
        json_schema!({ "type": "object", "additionalProperties": { "type": "string" } }),
    );
    add("defaultNodeLabel", json_schema!({ "type": "string" }));
    add(
        "pathLabels",
        generator.subschema_for::<Vec<PathLabelWire>>(),
    );
    add(
        "typeChoices",
        json_schema!({
            "type": "object",
            "additionalProperties": {
                "type": "object",
                "required": ["types", "inferable", "inferred"],
                "properties": {
                    "types": { "type": "array", "items": { "type": "string" } },
                    "inferable": { "type": "boolean" },
                    "inferred": { "type": "string" },
                    "forced": { "type": "string" }
                }
            }
        }),
    );
    add(
        "variableChoices",
        json_schema!({
            "type": "object",
            "additionalProperties": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["variable", "type", "inferred", "inferable"],
                    "properties": {
                        "variable": { "type": "object" },
                        "type": { "type": "string" },
                        "inferred": { "type": "string" },
                        "forced": { "type": "string" },
                        "inferable": { "type": "boolean" }
                    }
                }
            }
        }),
    );
    add(
        "connectableEntries",
        json_schema!({ "type": "array", "items": { "type": "object" } }),
    );
    add(
        "entryHandleFor",
        json_schema!({ "type": ["string", "null"] }),
    );
    add("isValidConnection", json_schema!({ "type": "boolean" }));
    add("isLabelAvailable", json_schema!({ "type": "boolean" }));
    add("getZoneItems", zone_items());
    add("zoneKind", generator.subschema_for::<Option<ZoneKind>>());
    add("getRenderItems", zone_items());
    add("asset", generator.subschema_for::<Option<Asset>>());
    add(
        "assetUsages",
        json_schema!({ "type": "object", "additionalProperties": { "type": "integer", "minimum": 0 } }),
    );
    add("missingAsset", json_schema!({ "type": "boolean" }));
    add(
        "outdatedLibraryVersion",
        generator.subschema_for::<Option<OutdatedLibraryWire>>(),
    );
    add("hasUnsavedChanges", json_schema!({ "type": "boolean" }));
    add(
        "getPrunableGroups",
        generator.subschema_for::<Vec<PrunableGroupWire>>(),
    );
    add(
        "getProjectJson",
        json_schema!({ "type": "string", "description": "The saved project, as JSON text." }),
    );
    add(
        "addMenuEntries",
        json_schema!({ "type": "array", "items": { "type": "object" } }),
    );
    add(
        "searchEntries",
        json_schema!({ "type": "array", "items": { "type": "object" } }),
    );
    add("zoneAnalysis", json_schema!({ "type": "object" }));
    add("frameAnalysis", json_schema!({ "type": "object" }));
    add(
        "passLinks",
        json_schema!({
            "type": "object",
            "additionalProperties": {
                "oneOf": [
                    { "type": "null" },
                    {
                        "type": "object",
                        "required": ["kind"],
                        "properties": {
                            "kind": { "enum": ["sample", "render", "invalid"] },
                            "id": { "type": "string" },
                            "reason": { "type": "string" }
                        }
                    }
                ]
            }
        }),
    );
    add(
        "passRenders",
        json_schema!({
            "type": "object",
            "additionalProperties": {
                "type": "object",
                "required": ["path", "node", "handle"],
                "properties": {
                    "path": { "type": "array", "items": { "type": "string" } },
                    "node": { "type": "string" },
                    "handle": { "type": "string" }
                }
            }
        }),
    );
    add(
        "frameValueAnalysis",
        json_schema!({
            "type": "object",
            "required": ["outputs", "links"],
            "properties": {
                "outputs": {
                    "type": "object",
                    "additionalProperties": { "type": "object", "additionalProperties": { "type": "boolean" } }
                },
                "links": { "type": "object", "additionalProperties": { "type": ["object", "null"] } }
            }
        }),
    );
    add(
        "unavailableLinks",
        json_schema!({ "type": "array", "items": { "type": "string" } }),
    );
    add(
        "cpuEvaluate",
        json_schema!({ "description": "The value of the output, as a number or an array of numbers." }),
    );
    add(
        "exportGroups",
        generator.subschema_for::<Option<GroupsExport>>(),
    );
    add(
        "copyNodes",
        generator.subschema_for::<Option<NodeClipboard>>(),
    );
    add("isEdgeInvalid", json_schema!({ "type": "boolean" }));
    add(
        "zoneLinkReason",
        json_schema!({ "type": ["string", "null"] }),
    );
    add(
        "editableScopes",
        json_schema!({ "type": "array", "items": { "type": "string" } }),
    );
    add("activeArea", json_schema!({ "type": ["string", "null"] }));
    add("reachableShaderHash", json_schema!({ "type": "string" }));
    add("planShaderHash", json_schema!({ "type": "string" }));
    add(
        "renderPlan",
        json_schema!({ "type": "object", "description": "The render plan's wire form." }),
    );
    add("planUniformChanges", uniform_values());
    add("planUniforms", uniform_values());
    add(
        "compatibility",
        generator.subschema_for::<Vec<Incompatibility>>(),
    );
    add("props", generator.subschema_for::<PropsSchema>());
    add("exportProject", generator.subschema_for::<Export>());
    schemas
}

fn zone_items() -> Schema {
    json_schema!({
        "type": "array",
        "items": {
            "type": "object",
            "required": ["id", "label"],
            "properties": {
                "id": { "type": "string" },
                "label": { "type": "string" },
                "type": {},
                "format": { "type": "string" },
                "size": {}
            }
        }
    })
}

fn uniform_values() -> Schema {
    json_schema!({ "type": "object", "description": "Each uniform's value, by name." })
}

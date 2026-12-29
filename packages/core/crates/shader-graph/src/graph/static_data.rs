//! Values the app starts from: the screen layout a project without one is
//! shown with.

use serde_json::{Value, json};

use super::queries::{QueryError, input_def_json, output_def_json};
use super::{MAX_CANVAS_SIZE, MAX_FPS, MAX_ITERATIONS, ProjectSettings};
use crate::library;
use crate::nodes::registered_nodes;
use crate::types::NodeCategory;
use crate::zones::{
    DOMAIN_OF_SIZE, DOMAIN_SETTING, NEW_ITEM_HANDLE, TEXELS_SETTING, WORKGROUP_SETTING,
};

pub fn default_screen() -> Value {
    json!({
        "areas": [
            {
                "id": "preview",
                "rect": { "left": 0.0, "top": 0.0, "right": 0.3, "bottom": 0.92 },
                "editor": { "type": "preview" },
            },
            {
                "id": "graph",
                "rect": { "left": 0.3, "top": 0.0, "right": 1.0, "bottom": 0.92 },
                "editor": { "type": "graph", "path": [] },
            },
            {
                "id": "timeline",
                "rect": { "left": 0.0, "top": 0.92, "right": 1.0, "bottom": 1.0 },
                "editor": { "type": "timeline" },
            },
        ],
    })
}

/// The node types the editor lists, with the sockets and settings they start with.
pub fn node_registry_json() -> Result<Value, QueryError> {
    let mut nodes = Vec::new();
    for descriptor in registered_nodes() {
        nodes.push(json!({
            "type": descriptor.type_id,
            "label": descriptor.label,
            "aliases": descriptor.aliases,
            "category": descriptor.category.id(),
            "hidden": descriptor.hidden,
            "dev": descriptor.dev,
            "inputs": descriptor.inputs.iter().map(input_def_json).collect::<Result<Vec<_>, _>>()?,
            "outputs": descriptor.outputs.iter().map(output_def_json).collect::<Result<Vec<_>, _>>()?,
            "defaultData": serde_json::to_value(&descriptor.default_data)?,
            "settings": descriptor.settings.iter().map(|setting| json!({
                "key": setting.key,
                "label": setting.label,
                "options": setting.options.iter().enumerate().map(|(at, (value, label))| option_json(setting, at, value, label)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "staticOutputTypes": descriptor.static_output_types,
        }));
    }
    Ok(Value::Array(nodes))
}

/// The standard library's current entries, in menu order.
pub fn standard_library_json() -> Value {
    Value::Array(
        library::entries()
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "version": entry.version,
                    "ref": entry.reference,
                    "label": entry.label,
                    "aliases": entry.aliases,
                    "category": entry.category,
                    "section": entry.section,
                    "searchSection": entry.search_section,
                })
            })
            .collect(),
    )
}

pub fn default_settings_json() -> Result<Value, QueryError> {
    Ok(serde_json::to_value(ProjectSettings::default())?)
}

/// The limits the editor checks its inputs against.
pub fn limits_json() -> Value {
    json!({
        "maxCanvasSize": MAX_CANVAS_SIZE,
        "maxFps": MAX_FPS,
        "maxIterations": MAX_ITERATIONS,
        "newItemHandle": NEW_ITEM_HANDLE,
        "workgroupSetting": WORKGROUP_SETTING,
        "texelsSetting": TEXELS_SETTING,
        "domainSetting": DOMAIN_SETTING,
        "domainOfSize": DOMAIN_OF_SIZE,
        "categories": NodeCategory::ALL.iter().map(|c| c.id()).collect::<Vec<_>>(),
    })
}

/// One option of a node's menu as the front end reads it: its value and label, and its group when
/// the menu has groups.
pub fn option_json(
    setting: &crate::types::NodeSetting,
    at: usize,
    value: &str,
    label: &str,
) -> Value {
    match setting.group_of(at) {
        Some(group) => json!({ "value": value, "label": label, "group": group }),
        None => json!({ "value": value, "label": label }),
    }
}

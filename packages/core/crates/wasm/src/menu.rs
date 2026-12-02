//! The add menu: its entries and search, as the editor lists them. The rules
//! (which entries exist, what a link can connect to, how a query matches) are
//! shader-graph's; its JSON writers are private to it, so `entry_json` mirrors
//! them and must change with them.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use shader_graph::catalog::{
    AddMenuEntry, EntryKind, EntryOption, Pending, SearchResult, add_menu_entries_with,
    connectable_entries, entry_handle_for, search_entries,
};
use wasm_bindgen::prelude::*;

use crate::{Core, js_error, parse, to_text};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraggedWire {
    node_id: String,
    handle_id: String,
    handle_type: String,
}

/// The link a dragged connection started from, or none for a menu opened in empty space.
fn pending_arg(text: &str) -> Result<Option<Pending>, JsError> {
    let dragged: Option<DraggedWire> = parse(text, "the pending connection")?;
    Ok(dragged.map(|d| Pending {
        node: d.node_id,
        handle: d.handle_id,
        from_output: d.handle_type == "source",
    }))
}

fn entry_json(entry: &AddMenuEntry) -> Result<Value, JsError> {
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
        object.insert("data".into(), serde_json::to_value(data).map_err(js_error)?);
    }
    let choices: Vec<Vec<Value>> = entry
        .choices
        .iter()
        .map(|group| group.iter().map(option_json).collect::<Result<_, _>>())
        .collect::<Result<_, _>>()?;
    object.insert("choices".into(), json!(choices));
    object.insert("disabled".into(), json!(entry.disabled));
    object.insert("deletable".into(), json!(entry.deletable));
    Ok(Value::Object(object))
}

fn option_json(option: &EntryOption) -> Result<Value, JsError> {
    Ok(json!({
        "label": option.label,
        "data": serde_json::to_value(&option.data).map_err(js_error)?,
        "isDefault": option.is_default,
    }))
}

fn flat_ranges(ranges: &[(usize, usize)]) -> Value {
    Value::Array(
        ranges
            .iter()
            .flat_map(|(start, end)| [json!(start), json!(end)])
            .collect(),
    )
}

fn search_result_json(result: &SearchResult) -> Result<Value, JsError> {
    let mut object = Map::new();
    object.insert("entry".into(), entry_json(&result.entry)?);
    if let Some(alias) = &result.alias {
        object.insert("alias".into(), json!(alias));
    }
    object.insert("labelRanges".into(), flat_ranges(&result.label_ranges));
    object.insert("aliasRanges".into(), flat_ranges(&result.alias_ranges));
    Ok(Value::Object(object))
}

#[wasm_bindgen]
impl Core {
    /// The add menu's entries; developer entries too when `developer_tools` is set.
    #[wasm_bindgen(js_name = addMenuEntries)]
    pub fn add_menu_entries(&self, developer_tools: bool) -> Result<String, JsError> {
        let entries = add_menu_entries_with(&self.model, developer_tools);
        let json: Vec<Value> = entries.iter().map(entry_json).collect::<Result<_, _>>()?;
        to_text(&Value::Array(json))
    }

    /// The menu's entries a pending connection can connect to (all of them for `null`).
    #[wasm_bindgen(js_name = connectableMenu)]
    pub fn connectable_menu(
        &self,
        pending_json: &str,
        developer_tools: bool,
    ) -> Result<String, JsError> {
        let entries = add_menu_entries_with(&self.model, developer_tools);
        let found = match pending_arg(pending_json)? {
            None => entries,
            Some(pending) => connectable_entries(&self.model, &entries, &pending),
        };
        let json: Vec<Value> = found.iter().map(entry_json).collect::<Result<_, _>>()?;
        to_text(&Value::Array(json))
    }

    /// The menu's entries a query finds, best first. With a pending connection
    /// (`null` for none) only those a link from it can connect to are searched,
    /// and an entry with options picked must still connect.
    #[wasm_bindgen(js_name = searchMenu)]
    pub fn search_menu(
        &self,
        query: &str,
        pending_json: &str,
        developer_tools: bool,
    ) -> Result<String, JsError> {
        let entries = add_menu_entries_with(&self.model, developer_tools);
        let results = match pending_arg(pending_json)? {
            None => search_entries(&entries, query, &|_| true),
            Some(pending) => {
                let connectable = connectable_entries(&self.model, &entries, &pending);
                search_entries(&connectable, query, &|entry| {
                    entry_handle_for(&self.model, entry, &pending).is_some()
                })
            }
        };
        let json: Vec<Value> = results.iter().map(search_result_json).collect::<Result<_, _>>()?;
        to_text(&Value::Array(json))
    }
}

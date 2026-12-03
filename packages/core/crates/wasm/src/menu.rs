//! The add menu: its entries and search, as the editor lists them. The rules
//! (which entries exist, what a link can connect to, how a query matches) and
//! their JSON are shader-graph's.

use serde::Deserialize;
use serde_json::Value;
use shader_graph::catalog::{
    AddMenuEntry, Pending, add_menu_entries_with, connectable_entries, entry_handle_for,
    search_entries,
};
use shader_graph::graph::queries::{entry_json, search_result_json};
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

/// The menu's entries as JSON values, for `entry_json`'s errors to reach JS.
fn entries_json<'a>(
    entries: impl IntoIterator<Item = &'a AddMenuEntry>,
) -> Result<Vec<Value>, JsError> {
    entries
        .into_iter()
        .map(|entry| entry_json(entry).map_err(js_error))
        .collect()
}

#[wasm_bindgen]
impl Core {
    /// The add menu's entries; developer entries too when `developer_tools` is set.
    #[wasm_bindgen(js_name = addMenuEntries)]
    pub fn add_menu_entries(&self, developer_tools: bool) -> Result<String, JsError> {
        let entries = add_menu_entries_with(&self.model, developer_tools);
        to_text(&Value::Array(entries_json(&entries)?))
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
        to_text(&Value::Array(entries_json(&found)?))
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
        let json = results
            .iter()
            .map(|result| search_result_json(result).map_err(js_error))
            .collect::<Result<Vec<_>, _>>()?;
        to_text(&Value::Array(json))
    }
}

//! Node groups described from TypeScript. A `GroupBuilderHandle` is the
//! WebAssembly face of `group_builder::describe::Describer`: each method is one
//! call, and `finish` returns the definition or throws its failure as JSON.

use group_builder::describe::{CallError, Describer, failure, failure_json};
use wasm_bindgen::prelude::*;

/// A group being described from JavaScript: calls return handles, `finish` returns
/// `{ entry, diagnostics }` as JSON, or throws the JSON of a `GroupFailure`.
#[wasm_bindgen]
pub struct GroupBuilderHandle {
    describer: Describer,
}

/// A call's error as the JSON of a failure, so the facade can type it.
fn thrown(error: CallError) -> JsError {
    JsError::new(&failure_json(failure(vec![error], vec![])))
}

#[wasm_bindgen]
impl GroupBuilderHandle {
    #[wasm_bindgen(constructor)]
    pub fn new(
        id: &str,
        label: &str,
        category: &str,
        meta_json: &str,
    ) -> Result<GroupBuilderHandle, JsError> {
        Ok(GroupBuilderHandle {
            describer: Describer::new(id, label, category, meta_json)
                .map_err(|e| JsError::new(&e))?,
        })
    }

    #[wasm_bindgen(js_name = typeVariable)]
    pub fn type_variable(
        &mut self,
        key: &str,
        name: &str,
        types_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .type_variable(key, name, types_json)
            .map_err(thrown)
    }

    pub fn input(&mut self, key: &str, options_json: &str) -> Result<u32, JsError> {
        self.describer.input(key, options_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = enumInput)]
    pub fn enum_input(&mut self, key: &str, options_json: &str) -> Result<u32, JsError> {
        self.describer.enum_input(key, options_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = toggleInput)]
    pub fn toggle_input(&mut self, key: &str, options_json: &str) -> Result<u32, JsError> {
        self.describer
            .toggle_input(key, options_json)
            .map_err(thrown)
    }

    pub fn output(
        &mut self,
        key: &str,
        source_json: &str,
        options_json: &str,
    ) -> Result<(), JsError> {
        self.describer
            .output(key, source_json, options_json)
            .map_err(thrown)
    }

    pub fn op(&mut self, node_type: &str, operands_json: &str) -> Result<u32, JsError> {
        self.describer.op(node_type, operands_json).map_err(thrown)
    }

    pub fn node(&mut self, node_type: &str, spec_json: &str) -> Result<u32, JsError> {
        self.describer.node(node_type, spec_json).map_err(thrown)
    }

    pub fn out(&mut self, socket: u32, name: &str) -> Result<u32, JsError> {
        self.describer.out(socket, name).map_err(thrown)
    }

    pub fn constant(&mut self, ty_json: &str, value_json: &str) -> Result<u32, JsError> {
        self.describer.constant(ty_json, value_json).map_err(thrown)
    }

    pub fn vec(&mut self, ty_json: &str, components_json: &str) -> Result<u32, JsError> {
        self.describer.vec(ty_json, components_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = widthSwitch)]
    pub fn width_switch(&mut self, value_json: &str, cases_json: &str) -> Result<u32, JsError> {
        self.describer
            .width_switch(value_json, cases_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = widthSwitchAs)]
    pub fn width_switch_as(
        &mut self,
        ty_json: &str,
        value_json: &str,
        cases_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .width_switch_as(ty_json, value_json, cases_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = match)]
    pub fn match_on(
        &mut self,
        selector: u32,
        cases_json: &str,
        options_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .match_on(selector, cases_json, options_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = indexSwitch)]
    pub fn index_switch(
        &mut self,
        index_json: &str,
        ty_json: &str,
        cases_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .index_switch(index_json, ty_json, cases_json)
            .map_err(thrown)
    }

    pub fn wireless(&mut self, label: &str, source_json: &str) -> Result<u32, JsError> {
        self.describer.wireless(label, source_json).map_err(thrown)
    }

    pub fn call(
        &mut self,
        target_json: &str,
        feeds_json: &str,
        label: Option<String>,
    ) -> Result<Vec<u32>, JsError> {
        self.describer
            .call(target_json, feeds_json, label)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = renderTexture)]
    pub fn render_texture(
        &mut self,
        items_json: &str,
        options_json: &str,
    ) -> Result<Vec<u32>, JsError> {
        self.describer
            .render_texture(items_json, options_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = openZone)]
    pub fn open_zone(&mut self, kind: &str, iterations_json: &str) -> Result<u32, JsError> {
        self.describer
            .open_zone(kind, iterations_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneItem)]
    pub fn zone_item(&mut self, zone: u32, item_json: &str) -> Result<u32, JsError> {
        self.describer.zone_item(zone, item_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneIteration)]
    pub fn zone_iteration(&mut self, zone: u32) -> Result<u32, JsError> {
        self.describer.zone_iteration(zone).map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneState)]
    pub fn zone_state(&mut self, zone: u32, label: &str) -> Result<u32, JsError> {
        self.describer.zone_state(zone, label).map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneSet)]
    pub fn zone_set(&mut self, zone: u32, label: &str, operand_json: &str) -> Result<(), JsError> {
        self.describer
            .zone_set(zone, label, operand_json)
            .map_err(thrown)
    }

    /// The final value handles of the zone's items, in item order.
    #[wasm_bindgen(js_name = closeZone)]
    pub fn close_zone(&mut self, zone: u32) -> Result<Vec<u32>, JsError> {
        self.describer.close_zone(zone).map_err(thrown)
    }

    #[wasm_bindgen(js_name = beginFrame)]
    pub fn begin_frame(&mut self, frame_json: &str) -> Result<(), JsError> {
        self.describer.begin_frame(frame_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = endFrame)]
    pub fn end_frame(&mut self) -> Result<(), JsError> {
        self.describer.end_frame().map_err(thrown)
    }

    pub fn finish(&mut self) -> Result<String, JsError> {
        match self.describer.finish() {
            Ok(described) => serde_json::to_string(&serde_json::json!({
                "entry": described.entry,
                "diagnostics": described.diagnostics,
            }))
            .map_err(|e| JsError::new(&e.to_string())),
            Err(failure) => Err(JsError::new(&failure_json(failure))),
        }
    }
}

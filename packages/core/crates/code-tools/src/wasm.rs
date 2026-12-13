//! The WebAssembly exports the code pane calls. Each returns JSON, as the core's
//! boundary does, and a problem is data (`error`), not an exception, so the pane can
//! show it at its line.

use serde_json::json;
use wasm_bindgen::prelude::*;

/// `{ code, map }` when the script strips, else `{ error: { message, line } }`.
#[wasm_bindgen]
pub fn strip(source: &str) -> String {
    match crate::strip::strip("script.ts", source) {
        Ok(stripped) => json!({ "code": stripped.code, "map": stripped.map }).to_string(),
        Err(error) => {
            json!({ "error": { "message": error.message, "line": error.line } }).to_string()
        }
    }
}

/// The diagnostics of `source`, as an array (see `lint::Diagnostic`).
#[cfg(feature = "lint")]
#[wasm_bindgen]
pub fn lint(source: &str) -> String {
    serde_json::to_string(&crate::lint::lint(source)).unwrap_or_else(|_| String::from("[]"))
}

/// `{ code }` with the formatted script, else `{ error: { message } }`.
#[cfg(feature = "format")]
#[wasm_bindgen]
pub fn format(source: &str) -> String {
    match crate::format::format_source(source) {
        Ok(code) => json!({ "code": code }).to_string(),
        Err(error) => json!({ "error": { "message": error.message } }).to_string(),
    }
}

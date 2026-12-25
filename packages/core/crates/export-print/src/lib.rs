//! Printing generated modules: TypeScript is parsed and printed by Oxc, so
//! every export is formatted the same way; JavaScript is that output with its
//! types stripped by Oxc's transformer, its JSDoc kept. Text in, text out, so
//! the printer can be a module of its own that the page loads on first use.

use std::path::Path;

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use serde::{Deserialize, Serialize};

/// What to print a file as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// TypeScript, parsed and printed again.
    Typescript,
    /// JavaScript: the TypeScript printed, then with its types removed.
    Javascript,
}

/// One file to print.
#[derive(Debug, Deserialize)]
pub struct File {
    pub file: String,
    pub source: String,
    pub mode: Mode,
}

/// What printing a file gave: its text, or why it doesn't parse.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Printed {
    Text(String),
    Error(String),
}

fn typescript(source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    if let Some(first) = parsed.diagnostics.first() {
        return Err(first.to_string());
    }
    Ok(Codegen::new().build(&parsed.program).code)
}

fn javascript(file: &str, source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    if let Some(first) = parsed.diagnostics.first() {
        return Err(first.to_string());
    }
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new()
        .build(&program)
        .semantic
        .into_scoping();
    // The text is TypeScript whatever the file it becomes is named.
    let name = Path::new(file).with_extension("ts");
    let returned = Transformer::new(&allocator, &name, &TransformOptions::default())
        .build_with_scoping(scoping, &mut program);
    if let Some(first) = returned.diagnostics.first() {
        return Err(first.to_string());
    }
    Ok(Codegen::new().build(&program).code)
}

/// `source`, a TypeScript module, printed as `mode` says; the error is the parser's first.
pub fn print(file: &str, source: &str, mode: Mode) -> Result<String, String> {
    let formatted = typescript(source)?;
    match mode {
        Mode::Typescript => Ok(formatted),
        Mode::Javascript => javascript(file, &formatted),
    }
}

/// `print` over a JSON array of `File`s, answering a JSON array of `Printed` in the same order.
pub fn print_all(files: &str) -> Result<String, String> {
    let files: Vec<File> = serde_json::from_str(files).map_err(|e| e.to_string())?;
    let printed: Vec<Printed> = files
        .iter()
        .map(|f| match print(&f.file, &f.source, f.mode) {
            Ok(text) => Printed::Text(text),
            Err(message) => Printed::Error(message),
        })
        .collect();
    serde_json::to_string(&printed).map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
mod module {
    use wasm_bindgen::prelude::*;

    /// `print_all`, for the page.
    #[wasm_bindgen(js_name = printFiles)]
    pub fn print_files(files: &str) -> Result<String, JsError> {
        super::print_all(files).map_err(|e| JsError::new(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_is_printed_and_javascript_loses_its_types() {
        let source = "export const a:number=1;";
        let ts = print("a.ts", source, Mode::Typescript).expect("prints");
        assert!(ts.contains("a: number = 1"), "{ts}");
        let js = print("a.ts", source, Mode::Javascript).expect("prints");
        assert!(js.contains("a = 1") && !js.contains("number"), "{js}");
    }

    #[test]
    fn text_that_does_not_parse_is_an_error_not_a_panic() {
        let printed = print_all(r#"[{"file":"a.ts","source":"const =","mode":"typescript"}]"#)
            .expect("answers");
        assert!(printed.contains("\"error\""), "{printed}");
    }
}

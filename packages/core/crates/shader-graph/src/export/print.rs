//! Printing generated modules: TypeScript is parsed and printed by Oxc, so
//! every export is formatted the same way; JavaScript is that output with its
//! types stripped by Oxc's transformer, its JSDoc kept.

use std::path::Path;

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use serde_json::Value;

use super::ExportError;

fn parse_error(file: &str, message: impl ToString) -> ExportError {
    ExportError::Parse {
        file: file.to_owned(),
        message: message.to_string(),
    }
}

/// `source`, a TypeScript module, parsed and printed again.
pub fn format_typescript(file: &str, source: &str) -> Result<String, ExportError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    if let Some(first) = parsed.diagnostics.first() {
        return Err(parse_error(file, first));
    }
    Ok(Codegen::new().build(&parsed.program).code)
}

/// `source`, a TypeScript module, as JavaScript: its types removed, its comments kept.
pub fn javascript(file: &str, source: &str) -> Result<String, ExportError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    if let Some(first) = parsed.diagnostics.first() {
        return Err(parse_error(file, first));
    }
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new()
        .build(&program)
        .semantic
        .into_scoping();
    let returned = Transformer::new(&allocator, Path::new(file), &TransformOptions::default())
        .build_with_scoping(scoping, &mut program);
    if let Some(first) = returned.diagnostics.first() {
        return Err(parse_error(file, first));
    }
    Ok(Codegen::new().build(&program).code)
}

/// A string as a JavaScript literal. Text with line breaks is a template
/// literal, so shader code reads as it is written.
pub fn string(text: &str) -> String {
    let plain = text
        .chars()
        .all(|c| !c.is_control() || c == '\n' || c == '\t');
    if text.contains('\n') && plain {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('`', "\\`")
            .replace("${", "\\${");
        format!("`{escaped}`")
    } else {
        serde_json::to_string(text).unwrap_or_default()
    }
}

/// Project text inside a block comment. A `*/` would end the comment and a line break
/// would leave it, so both are escaped; `</script` is escaped too, for a comment in a
/// `<script>` block.
pub fn comment(text: &str) -> String {
    let flat = text.replace(['\n', '\r'], " ").replace("*/", "*\\/");
    escape_markup(&flat, false)
}

/// The body of a `<script>` block. Project text in it must not close the block with
/// `</script`, nor open an HTML comment with `<!--`, which would make the browser skip
/// the real closing tag.
pub fn script_block(source: &str) -> String {
    escape_markup(source, true)
}

/// Escapes `</script` in any letter case, and `<!--` too when `comments` is set.
fn escape_markup(text: &str, comments: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if tail
            .as_bytes()
            .get(..8)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"</script"))
        {
            out.push_str("<\\/script");
            rest = &tail[8..];
        } else if comments && tail.starts_with("<!--") {
            out.push_str("<\\!--");
            rest = &tail[4..];
        } else {
            out.push('<');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// A JSON value as a JavaScript expression.
pub fn literal(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => string(s),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(literal).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(map) => object(
            &map.iter()
                .map(|(k, v)| (k.as_str(), literal(v)))
                .collect::<Vec<_>>(),
        ),
    }
}

/// An object literal from entries whose values are already expressions.
pub fn object(entries: &[(&str, String)]) -> String {
    let fields: Vec<String> = entries
        .iter()
        .map(|(key, value)| format!("{}: {value}", key_text(key)))
        .collect();
    format!("{{ {} }}", fields.join(", "))
}

fn key_text(key: &str) -> String {
    let identifier = key.chars().enumerate().all(|(i, c)| {
        c == '_' || c == '$' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
    });
    if identifier && !key.is_empty() {
        key.to_owned()
    } else {
        serde_json::to_string(key).unwrap_or_default()
    }
}

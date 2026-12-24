//! A library file's JSON: tab indentation, and arrays of scalars on one line.

use std::sync::Arc;

use serde::Serialize;
use serde_json::{Number, Value};
use shader_graph::graph::{GroupEntry, normalise_document};
use thiserror::Error;

use crate::build::BuiltGroup;

#[derive(Debug, Error)]
pub enum JsonError {
    #[error("the file isn't valid JSON: {0}")]
    Invalid(#[from] serde_json::Error),
}

/// The group as its library file holds it: the shared `GroupEntry`, whose
/// definition carries the label and locked flag the library derives on load.
fn group_entry(group: &BuiltGroup) -> GroupEntry {
    let mut entry = group.entry.clone();
    entry.id.clone_from(&group.id);
    let definition = Arc::make_mut(&mut entry.definition);
    definition.label = Some(entry.label.clone());
    definition.locked = true;
    // The file holds the document as loading uses it: its node data with the defaults filled in.
    normalise_document(definition);
    entry
}

/// `value` with whole floats as integers, as the files spell them.
fn normalize(value: Value) -> Value {
    match value {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 9e15 => {
                Value::Number(Number::from(f as i64))
            }
            _ => Value::Number(n),
        },
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, normalize(v))).collect())
        }
        other => other,
    }
}

fn to_value(value: &impl Serialize) -> Result<Value, JsonError> {
    Ok(normalize(serde_json::to_value(value)?))
}

/// The `definition` of a library file, as reading the file gives it.
pub fn definition_value(group: &BuiltGroup) -> Value {
    file_value(group)
        .ok()
        .and_then(|file| file.get("definition").cloned())
        .unwrap_or(Value::Null)
}

/// The whole library file of `group`, as reading it gives it: its version, the hash of its
/// definition, written before the definition.
pub fn file_value(group: &BuiltGroup) -> Result<Value, JsonError> {
    let Value::Object(map) = to_value(&group_entry(group))? else {
        return Err(JsonError::Invalid(serde::ser::Error::custom(
            "a group entry isn't an object",
        )));
    };
    let version = shader_graph::library::version_of(map.get("definition").unwrap_or(&Value::Null));
    let mut file = serde_json::Map::new();
    for (key, value) in map {
        if key == "definition" {
            file.insert("version".to_owned(), Value::String(version.clone()));
        }
        file.insert(key, value);
    }
    Ok(Value::Object(file))
}

/// `file` (a library file's value) with every node at the origin: where nodes are is the layout's business.
pub fn unplaced(mut file: Value) -> Value {
    let nodes = file
        .get_mut("definition")
        .and_then(|d| d.get_mut("nodes"))
        .and_then(Value::as_array_mut);
    for node in nodes.into_iter().flatten() {
        if let Some(position) = node.get_mut("position") {
            *position = serde_json::json!({ "x": 0, "y": 0 });
        }
    }
    file
}

/// The text of the library file of `group`.
pub fn render(group: &BuiltGroup) -> Result<String, JsonError> {
    let mut out = String::new();
    print(&file_value(group)?, 0, &mut out)?;
    out.push('\n');
    Ok(out)
}

fn print(value: &Value, depth: usize, out: &mut String) -> Result<(), JsonError> {
    let indent = |out: &mut String, depth: usize| (0..depth).for_each(|_| out.push('\t'));
    match value {
        Value::Array(items)
            if items
                .iter()
                .all(|i| !matches!(i, Value::Array(_) | Value::Object(_))) =>
        {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                print(item, depth, out)?;
            }
            out.push(']');
        }
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                indent(out, depth + 1);
                print(item, depth + 1, out)?;
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            indent(out, depth);
            out.push(']');
        }
        Value::Object(entries) if entries.is_empty() => out.push_str("{}"),
        Value::Object(entries) => {
            out.push_str("{\n");
            for (i, (key, value)) in entries.iter().enumerate() {
                indent(out, depth + 1);
                out.push_str(&serde_json::to_string(key)?);
                out.push_str(": ");
                print(value, depth + 1, out)?;
                out.push_str(if i + 1 < entries.len() { ",\n" } else { "\n" });
            }
            indent(out, depth);
            out.push('}');
        }
        scalar => out.push_str(&serde_json::to_string(scalar)?),
    }
    Ok(())
}

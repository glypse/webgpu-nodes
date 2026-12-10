//! A library file's JSON: tab indentation, and arrays of scalars on one line.

use serde::Serialize;
use serde_json::{Number, Value};
use shader_graph::graph::{GraphDocument, GraphEdge, GraphNode, GroupWidget};
use shader_graph::types::{GroupHandleDef, InputValue, TypeVariable};
use thiserror::Error;

use crate::build::BuiltGroup;

#[derive(Debug, Error)]
pub enum JsonError {
    #[error("the file isn't valid JSON: {0}")]
    Invalid(#[from] serde_json::Error),
}

/// An edge as the files spell it: `sourceHandle` after `source`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EdgeOut<'a> {
    id: &'a str,
    source: &'a str,
    source_handle: &'a str,
    target: &'a str,
    target_handle: &'a str,
}

impl<'a> From<&'a GraphEdge> for EdgeOut<'a> {
    fn from(e: &'a GraphEdge) -> Self {
        Self {
            id: &e.id,
            source: &e.source,
            source_handle: &e.source_handle,
            target: &e.target,
            target_handle: &e.target_handle,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DefinitionOut<'a> {
    nodes: &'a [GraphNode],
    edges: Vec<EdgeOut<'a>>,
    inputs: &'a [GroupHandleDef],
    outputs: &'a [GroupHandleDef],
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    defaults: &'a std::collections::BTreeMap<String, InputValue>,
    #[serde(skip_serializing_if = "<[TypeVariable]>::is_empty")]
    type_variables: &'a [TypeVariable],
}

impl<'a> From<&'a GraphDocument> for DefinitionOut<'a> {
    fn from(d: &'a GraphDocument) -> Self {
        Self {
            nodes: d.nodes(),
            edges: d.edges().iter().map(Into::into).collect(),
            inputs: &d.inputs,
            outputs: &d.outputs,
            defaults: &d.defaults,
            type_variables: &d.type_variables,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileOut<'a> {
    id: &'a str,
    name: &'a str,
    aliases: &'a [&'a str],
    category: &'a str,
    #[serde(skip_serializing_if = "<[&str]>::is_empty")]
    section: &'a [&'a str],
    #[serde(skip_serializing_if = "Option::is_none")]
    search_section: Option<&'a str>,
    dependencies: &'a [String],
    definition: DefinitionOut<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    widget: Option<&'a GroupWidget>,
}

fn file_out(group: &BuiltGroup) -> FileOut<'_> {
    FileOut {
        id: group.spec.id,
        name: group.spec.name,
        aliases: group.spec.aliases,
        category: group.spec.category,
        section: &group.spec.section,
        search_section: group.spec.search_section,
        dependencies: &group.dependencies,
        definition: (&group.definition).into(),
        widget: group.widget.as_ref(),
    }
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
pub fn definition_value(definition: &GraphDocument) -> Value {
    to_value(&DefinitionOut::from(definition)).unwrap_or(Value::Null)
}

/// The whole library file of `group`, as reading it gives it.
pub fn file_value(group: &BuiltGroup) -> Result<Value, JsonError> {
    to_value(&file_out(group))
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

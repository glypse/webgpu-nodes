//! The compact text view of a document, for agents: one line per node, in an
//! order where every node comes after the nodes it reads, with its links and
//! its non-default literal inputs, and a header line for the document's
//! interface and for each zone.
//!
//! A node line reads `<id> <type>[<type params>][<settings>] <inputs> → <targets>`:
//! `n3 add<f32> a=n1.result b=0.5 → n5.color`. An input is `name=<source>.<socket>`
//! when linked, or `name=<value>` when unlinked and not at its default; an
//! unlinked input at its default is left out. Targets read `<node>.<socket>`,
//! prefixed by the output socket when the node has more than one.

use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{GraphDocument, GraphModel, GraphNode};
use crate::types::{GroupHandleDef, HandleType, InputValue, ScalarValue};

fn handle_text(handle: &GroupHandleDef) -> String {
    let ty = match &handle.ty {
        HandleType::Fixed(ty) => ty.wgsl_name(),
        HandleType::Variable { variable } => format!("T({variable})"),
        HandleType::Inferred => "?".to_owned(),
    };
    format!("{}:{ty}", handle.id)
}

fn scalar_text(value: ScalarValue) -> String {
    match value {
        ScalarValue::Bool(b) => b.to_string(),
        ScalarValue::Num(n) => n.to_string(),
    }
}

/// A literal as the text view writes it: a number, a bool, or `[x,y,z,w]`
/// with `_` for a component that is unset.
fn value_text(value: &InputValue) -> String {
    match value {
        InputValue::Scalar(scalar) => scalar_text(*scalar),
        InputValue::Vector(vector) => {
            let parts: Vec<String> = (0..4)
                .map(|i| vector.component(i).map_or("_".to_owned(), scalar_text))
                .collect();
            format!("[{}]", parts.join(","))
        }
    }
}

/// The nodes of a document, each after the nodes it reads, ties by id. A cycle
/// (which validation refuses) leaves its nodes at the end, in id order.
fn topological_order(doc: &GraphDocument) -> Vec<&GraphNode> {
    let ids: BTreeSet<&str> = doc.nodes().iter().map(|n| n.id.as_str()).collect();
    let mut waiting: BTreeMap<&str, usize> = ids.iter().map(|id| (*id, 0)).collect();
    let mut next: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in doc.edges() {
        if ids.contains(edge.source.as_str()) && ids.contains(edge.target.as_str()) {
            *waiting.entry(edge.target.as_str()).or_insert(0) += 1;
            next.entry(edge.source.as_str())
                .or_default()
                .push(edge.target.as_str());
        }
    }
    let mut ready: BTreeSet<&str> = waiting
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut order: Vec<&str> = Vec::with_capacity(ids.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        for target in next.get(id).into_iter().flatten() {
            if let Some(count) = waiting.get_mut(target) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(target);
                }
            }
        }
    }
    let placed: BTreeSet<&str> = order.iter().copied().collect();
    let mut rest: Vec<&str> = ids
        .iter()
        .copied()
        .filter(|id| !placed.contains(id))
        .collect();
    order.append(&mut rest);
    order.iter().filter_map(|id| doc.node(id)).collect()
}

impl GraphModel {
    /// The text view of the document at `path` (the root by default).
    pub fn text_view(&self, path: &[String]) -> String {
        let doc = self.document_at(path);
        let mut lines = Vec::new();
        let label = doc.label.clone();
        lines.push(match (path.is_empty(), label) {
            (true, _) => "graph root".to_owned(),
            (false, Some(label)) => format!("graph \"{label}\" path {}", path.join("/")),
            (false, None) => format!("graph path {}", path.join("/")),
        });
        if !doc.inputs.is_empty() {
            let inputs: Vec<String> = doc.inputs.iter().map(handle_text).collect();
            lines.push(format!("in {}", inputs.join(" ")));
        }
        if !doc.outputs.is_empty() {
            let outputs: Vec<String> = doc.outputs.iter().map(handle_text).collect();
            lines.push(format!("out {}", outputs.join(" ")));
        }
        let order = topological_order(doc);
        let zones = self.zone_analysis(doc);
        for zone in zones.zones.values() {
            let members: Vec<&str> = order
                .iter()
                .map(|n| n.id.as_str())
                .filter(|id| zone.members.contains(*id))
                .collect();
            lines.push(format!(
                "zone {} in={} out={} nodes={}",
                zone.kind.id(),
                zone.input_id,
                zone.output_id,
                members.join(",")
            ));
        }
        for node in &order {
            lines.push(self.node_line(doc, node, path));
        }
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    /// The default of an unlinked input of a node: a group's own default, or the node type's.
    fn default_value(&self, node: &GraphNode, input: &str) -> Option<InputValue> {
        match node.definition_ref().and_then(|r| self.project.document(r)) {
            Some(def) => def.defaults.get(input).copied(),
            None => self
                .resolve_descriptor(node)
                .default_data
                .values
                .get(input)
                .copied(),
        }
    }

    fn node_line(&self, doc: &GraphDocument, node: &GraphNode, path: &[String]) -> String {
        let descriptor = self.resolve_descriptor(node);
        let types = self.types_of(&node.id, Some(path));
        let head = match node.definition_ref() {
            Some(reference) => {
                match self
                    .project
                    .document(reference)
                    .and_then(|d| d.label.clone())
                {
                    Some(label) => format!("group \"{label}\""),
                    None => format!("group {reference}"),
                }
            }
            None => node.node_type.clone(),
        };
        let params = match (&types, descriptor.type_family.is_some()) {
            (Some(types), true) => format!("<{}>", types.output_type.wgsl_name()),
            _ => String::new(),
        };
        let settings: Vec<String> = node
            .data
            .settings
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        let settings = if settings.is_empty() {
            String::new()
        } else {
            format!("[{}]", settings.join(","))
        };
        let mut parts = vec![node.id.clone(), format!("{head}{params}{settings}")];

        if let Some(types) = &types {
            for input in &types.resolved_inputs {
                let sources: Vec<String> = doc
                    .edges_into(&node.id)
                    .filter(|e| e.target_handle == input.id)
                    .map(|e| format!("{}.{}", e.source, e.source_handle))
                    .collect();
                if !sources.is_empty() {
                    parts.push(format!("{}={}", input.id, sources.join(",")));
                    continue;
                }
                let Some(value) = node.data.values.get(&input.id) else {
                    continue;
                };
                if self.default_value(node, &input.id) == Some(*value) {
                    continue;
                }
                parts.push(format!("{}={}", input.id, value_text(value)));
            }
        }

        let several_outputs = types.as_ref().is_some_and(|t| t.resolved_outputs.len() > 1);
        let targets: Vec<String> = doc
            .edges_from(&node.id)
            .map(|e| {
                let socket = if several_outputs {
                    format!("{}:", e.source_handle)
                } else {
                    String::new()
                };
                format!("{socket}{}.{}", e.target, e.target_handle)
            })
            .collect();
        if !targets.is_empty() {
            parts.push(format!("→ {}", targets.join(", ")));
        }
        parts.join(" ")
    }
}

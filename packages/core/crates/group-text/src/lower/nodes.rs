//! Adding nodes: the one path every node the text makes goes through, and the
//! Separate Vector that a value's swizzles share.

use group_builder::{Operand, Ref};
use shader_graph::nodes::registered;
use shader_graph::types::WgslType;

use super::{Lowerer, Val};
use crate::ast::Pos;

/// The inputs of one node: what feeds each, its settings and types, and its label.
pub(super) struct NodeSpec {
    pub node_type: String,
    pub positional: Vec<Operand>,
    pub named: Vec<(String, Operand)>,
    pub settings: Vec<(String, String)>,
    pub types: Vec<(String, WgslType)>,
    pub label: Option<String>,
}

impl NodeSpec {
    pub(super) fn new(node_type: &str) -> Self {
        Self {
            node_type: node_type.to_owned(),
            positional: Vec::new(),
            named: Vec::new(),
            settings: Vec::new(),
            types: Vec::new(),
            label: None,
        }
    }
}

/// The output ids of a registered node type, in order.
pub(super) fn output_ids(node_type: &str) -> Vec<String> {
    registered(node_type)
        .map(|d| d.outputs.iter().map(|o| o.id.clone()).collect())
        .unwrap_or_default()
}

/// What a node's outputs make: its outputs, read by name (or as a value when there's one).
pub(super) fn value_of(node: &str, any: Ref, outputs: Vec<String>) -> Val {
    Val::Multi {
        node: node.to_owned(),
        any,
        outputs,
    }
}

impl Lowerer<'_> {
    pub(super) fn add_node(&mut self, pos: Pos, spec: NodeSpec) -> Option<Val> {
        let outputs = output_ids(&spec.node_type);
        if outputs.is_empty() && self.edit.is_some() {
            return self.add_sink(pos, spec);
        }
        let Some(first) = outputs.first().cloned() else {
            self.error(
                pos,
                crate::error::Code::Type,
                format!("{} has no output to make a value of", spec.node_type),
            );
            return None;
        };
        let node_type = spec.node_type.clone();
        let any = self.record(pos, |g| {
            let mut builder = g.node(&spec.node_type).args(spec.positional);
            for (name, operand) in spec.named {
                builder = builder.input(&name, vec![operand]);
            }
            for (key, value) in &spec.settings {
                builder = builder.setting(key, value);
            }
            for (family, ty) in &spec.types {
                builder = builder.typed(family, *ty);
            }
            if let Some(label) = &spec.label {
                builder = builder.label(label);
            }
            builder.add().out(&first)
        });
        Some(value_of(&node_type, any, outputs))
    }

    /// A node with no output, such as a sink: made for its inputs, with no value to read.
    fn add_sink(&mut self, pos: Pos, spec: NodeSpec) -> Option<Val> {
        self.record(pos, |g| {
            let mut builder = g
                .node(&spec.node_type)
                .document_node()
                .args(spec.positional);
            for (name, operand) in spec.named {
                builder = builder.input(&name, vec![operand]);
            }
            for (key, value) in &spec.settings {
                builder = builder.setting(key, value);
            }
            for (family, ty) in &spec.types {
                builder = builder.typed(family, *ty);
            }
            if let Some(label) = &spec.label {
                builder = builder.label(label);
            }
            builder.add();
        });
        Some(Val::Op(Operand::Ref(group_builder::Ref::INVALID)))
    }

    /// The Separate Vector of `value`, made by its first swizzle and shared by the rest.
    pub(super) fn separate_of(&mut self, value: Operand, pos: Pos) -> Option<Ref> {
        if let Some((_, any)) = self.swizzles.iter().find(|(v, _)| *v == value) {
            return Some(*any);
        }
        let any = self.record(pos, |g| g.op("separate-vector", value).out("x"));
        self.swizzles.push((value, any));
        Some(any)
    }
}

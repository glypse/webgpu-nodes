//! Adding nodes: the one path every node the text makes goes through, and the
//! Separate Vector that a value's swizzles share.

use group_builder::{Operand, Ref};
use shader_graph::nodes::registered;
use shader_graph::types::{InputValue, WgslType};

use super::held::HeldSpec;
use super::{Lowerer, Val};
use crate::ast::Pos;
use crate::error::Code;

pub(super) const COMPONENTS: [&str; 4] = ["x", "y", "z", "w"];

/// The inputs of one node: what feeds each, its settings and types, and its label.
pub(super) struct NodeSpec {
    pub node_type: String,
    pub positional: Vec<Operand>,
    pub named: Vec<(String, Operand)>,
    pub settings: Vec<(String, String)>,
    pub types: Vec<(String, WgslType)>,
    pub label: Option<String>,
    pub held: HeldSpec,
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
            held: HeldSpec::default(),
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
            if let Some(points) = spec.held.curve.clone() {
                builder = builder.curve(points);
            }
            if let Some(stops) = spec.held.ramp.clone() {
                builder = builder.ramp(stops);
            }
            if let Some(asset) = &spec.held.asset {
                builder = builder.asset(asset);
            }
            if let Some(playback) = spec.held.playback {
                builder = builder.playback(playback);
            }
            builder.add().out(&first)
        });
        Some(value_of(&node_type, any, outputs))
    }

    /// A node with no output, such as a sink: made for its inputs, with no value to read.
    fn add_sink(&mut self, pos: Pos, spec: NodeSpec) -> Option<Val> {
        let shown = std::mem::take(&mut self.sink_shown);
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
            builder.shown(shown).add();
        });
        Some(Val::Op(Operand::Ref(group_builder::Ref::INVALID)))
    }

    /// Checks that the components `indices` (into `COMPONENTS`) of `value` are
    /// read from a vector of the core's type: a scalar has none, and each index
    /// must be inside the vector's width. `text` is the swizzle as written.
    pub(super) fn check_components(
        &mut self,
        value: Operand,
        text: &str,
        indices: &[usize],
        pos: Pos,
    ) -> Option<()> {
        let ty = match value {
            Operand::Ref(socket) => match self.g.type_of(socket) {
                Some(ty) => ty,
                None => {
                    self.error(
                        pos,
                        Code::Type,
                        "the type of this value isn't known here (a type variable decides it); give the value a fixed type first",
                    );
                    return None;
                }
            },
            Operand::Stated(_, Some(ty)) => ty,
            Operand::Value(InputValue::Vector(vector))
            | Operand::Stated(InputValue::Vector(vector), None) => {
                match (0..4)
                    .take_while(|i| vector.component(*i).is_some())
                    .count()
                {
                    2 => WgslType::Vec2f,
                    3 => WgslType::Vec3f,
                    4 => WgslType::Vec4f,
                    _ => WgslType::F32,
                }
            }
            Operand::Value(InputValue::Scalar(_))
            | Operand::Stated(InputValue::Scalar(_), None) => WgslType::F32,
        };
        let width = ty.components();
        if width == 1 {
            self.error(
                pos,
                Code::Type,
                format!("`.{text}` reads components, and a {ty} has none"),
            );
            return None;
        }
        if indices.iter().any(|i| *i >= width) {
            self.error(
                pos,
                Code::Type,
                format!(
                    "`.{text}` reads past the {width} components of a {ty}: they are {}",
                    COMPONENTS[..width].join(", ")
                ),
            );
            return None;
        }
        Some(())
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

//! Calls: constructors, registry nodes, and groups (library and in this file).

use std::sync::Arc;

use group_builder::Operand;
use shader_graph::nodes::{registered, registered_nodes};
use shader_graph::types::{InputControl, NodeDescriptor, WgslType};

use super::literal::{Lit, constructed_operand, element, fold};
use super::names;
use super::nodes::{COMPONENTS, NodeSpec, value_of};
use super::{Callee, Lowerer, Val, library_group};
use crate::ast::{Arg, Expr, ExprKind, Ident, Type};
use crate::error::Code;

/// Names the registry keeps for the editor's own nodes: written as calls, they
/// wait for their syntax (sections 2 and 3 of the spec).
const NOT_YET: &[&str] = &[
    "switch",
    "match",
    "index_switch",
    "width_switch",
    "custom_wgsl",
    "render_texture",
    "reroute",
    "frag_output",
    "layout_frame",
];

/// Spellings from other shading languages, refused with the registry's name.
const REFUSED: &[(&str, &str)] = &[
    ("textureSample", "sample_texture(texture, uv)"),
    ("texture", "sample_texture(texture, uv)"),
];

impl Lowerer<'_> {
    pub(super) fn call(
        &mut self,
        e: &Expr,
        callee: &Ident,
        type_args: &[Type],
        args: &[Arg],
        label: Option<&str>,
    ) -> Option<Val> {
        let name = callee.text.as_str();
        if let Some(ty) = WgslType::from_id(name).filter(|t| *t != WgslType::Texture) {
            if !type_args.is_empty() {
                self.error(
                    callee.pos,
                    Code::Syntax,
                    format!("{name} takes no type arguments"),
                );
                return None;
            }
            return if ty.components() > 1 {
                self.vector_ctor(e, ty, args, label)
            } else {
                self.scalar_ctor(e, ty, args, label)
            };
        }
        if let Some((_, hint)) = REFUSED.iter().find(|(n, _)| *n == name) {
            self.fail(
                callee.pos,
                Code::UnknownNode,
                format!("no node \"{name}\" in this language"),
                format!("use {hint}"),
            );
            return None;
        }
        if name == "select" {
            return self.select(e, args, label);
        }
        if super::is_list_item(name) && self.group_named(name).is_none() {
            let (list, owner, example) = if name == "point" {
                (
                    "points",
                    "curve",
                    "curve(value = x, points = [point(0, 0), point(1, 1)])",
                )
            } else {
                (
                    "stops",
                    "color ramp",
                    "color_ramp(factor = x, stops = [stop(0, vec4f(0, 0, 0, 1)), stop(1, vec4f(1))])",
                )
            };
            self.fail(
                callee.pos,
                Code::UnknownNode,
                format!("{name}(…) is only valid inside the `{list}` list of a {owner}"),
                format!("write `{example}`"),
            );
            return None;
        }
        // A sink is a node of the document: edits make and set them.
        let sink_in_edit = self.edit.is_some() && name == "frag_output";
        if NOT_YET.contains(&name) && !sink_in_edit {
            return self.not_yet(callee.pos, &format!("{name}()"));
        }
        let kebab = names::kebab(name);
        if let Some(desc) = registered(&kebab).filter(|d| !d.dev) {
            return self.node_call(e, &desc, type_args, args, label);
        }
        if let Some(callee) = self.group_named(name) {
            return self.group_call(e, name, callee, args, label);
        }
        let choices = self.callable_names();
        let hint = names::hint(name, &choices, "nodes");
        self.fail(
            callee.pos,
            Code::UnknownNode,
            format!("no node \"{name}\""),
            hint,
        );
        None
    }

    /// `select(false, true, condition)`: the Switch node, its inputs named as
    /// WGSL's `select` takes them.
    fn select(&mut self, e: &Expr, args: &[Arg], label: Option<&str>) -> Option<Val> {
        let [false_value, true_value, condition] = args else {
            self.error(
                e.pos,
                Code::Type,
                format!(
                    "select takes three values, given {}: select(false, true, condition)",
                    args.len()
                ),
            );
            return None;
        };
        if let Some(named) = args.iter().find(|a| a.name.is_some()) {
            let at = named.name.as_ref().map_or(e.pos, |n| n.pos);
            self.error(
                at,
                Code::Syntax,
                "select takes its values in order: select(false, true, condition)",
            );
            return None;
        }
        // The operands are made in the order they're written; the links follow the node's inputs.
        let when_false = self.operand_of_expr(&false_value.value)?;
        let when_true = self.operand_of_expr(&true_value.value)?;
        let chosen = self.operand_of_expr(&condition.value)?;
        let mut spec = NodeSpec::new("switch");
        spec.named.push(("condition".to_owned(), chosen));
        spec.named.push(("false".to_owned(), when_false));
        spec.named.push(("true".to_owned(), when_true));
        spec.label = label.map(str::to_owned);
        self.add_node(e.pos, spec)
    }

    /// Every name a call can be, for near misses.
    fn callable_names(&self) -> Vec<String> {
        let nodes = registered_nodes()
            .iter()
            .filter(|d| !d.dev && !d.hidden)
            .map(|d| names::snake(&d.type_id));
        let groups = self.known.iter().map(|(id, _)| names::snake(id));
        let library = shader_graph::library::entries()
            .iter()
            .map(|e| names::snake(e.id.trim_start_matches("std-")));
        nodes.chain(groups).chain(library).collect()
    }

    /// The group a call names: one in this file before it, or a library group.
    pub(super) fn group_named(&self, name: &str) -> Option<Callee> {
        let kebab = names::kebab(name);
        if let Some((_, callee)) = self.known.iter().find(|(id, _)| names::calls(&kebab, id)) {
            return Some(callee.clone());
        }
        library_group(name)
    }

    /// `vec3f(…)`: a literal value, or a Declare of components. A vector argument
    /// contributes its components, as a swizzle would: `vec4f(v.xyz, 1)` and `vec3f(v, 1)`
    /// (with `v` a vec2) both split `v` through one Separate Vector.
    fn vector_ctor(
        &mut self,
        e: &Expr,
        ty: WgslType,
        args: &[Arg],
        label: Option<&str>,
    ) -> Option<Val> {
        if let Some(arg) = args.iter().find(|a| a.name.is_some()) {
            let at = arg.name.as_ref().map_or(e.pos, |n| n.pos);
            self.error(
                at,
                Code::Syntax,
                "a constructor takes values in order, not names",
            );
            return None;
        }
        if let Some(lits) = args
            .iter()
            .map(|a| fold(&a.value))
            .collect::<Option<Vec<Lit>>>()
        {
            if label.is_some() {
                self.error(e.pos, Code::Type, "a label names a node, and this constructor is a literal; bind it with let to make a Constant node");
                return None;
            }
            return match constructed_operand(ty, &lits) {
                Ok(operand) => Some(Val::Op(operand)),
                Err(message) => {
                    self.error(e.pos, Code::Type, message);
                    None
                }
            };
        }
        let element_ty = element(ty);
        let mut parts: Vec<Operand> = Vec::new();
        for arg in args {
            match &arg.value.kind {
                ExprKind::Member { base, member }
                    if member.text.len() > 1 && member.text.chars().all(|c| "xyzw".contains(c)) =>
                {
                    let base = self.expr(base)?;
                    let base = self.operand(base, arg.value.pos)?;
                    let indices: Vec<usize> =
                        member.text.chars().filter_map(|c| "xyzw".find(c)).collect();
                    self.check_components(base, &member.text, &indices, arg.value.pos)?;
                    let separate = self.separate_of(base, arg.value.pos)?;
                    for c in member.text.chars() {
                        parts.push(Operand::Ref(self.g.output_of(separate, &c.to_string())));
                    }
                }
                _ if fold(&arg.value).is_some() => {
                    parts.push(self.operand_as(&arg.value, Some(element_ty))?);
                }
                _ => {
                    let val = self.expr(&arg.value)?;
                    let operand = self.operand(val, arg.value.pos)?;
                    let Operand::Ref(socket) = operand else {
                        parts.push(operand);
                        continue;
                    };
                    let Some(ty) = self.g.type_of(socket) else {
                        self.error(
                            arg.value.pos,
                            Code::Type,
                            "the type of this value isn't known here (a type variable decides it); give the value a fixed type first",
                        );
                        return None;
                    };
                    if ty.components() == 1 {
                        parts.push(operand);
                        continue;
                    }
                    let width = ty.components();
                    let indices: Vec<usize> = (0..width).collect();
                    self.check_components(operand, "", &indices, arg.value.pos)?;
                    let separate = self.separate_of(operand, arg.value.pos)?;
                    for component in COMPONENTS.iter().take(width) {
                        parts.push(Operand::Ref(self.g.output_of(separate, component)));
                    }
                }
            }
        }
        let components = ty.components();
        if let [single] = parts.as_slice() {
            parts = vec![*single; components];
        }
        if parts.len() != components {
            self.error(
                e.pos,
                Code::Type,
                format!("{ty} takes {components} values, given {}", parts.len()),
            );
            return None;
        }
        let mut spec = NodeSpec::new("declare");
        spec.positional = parts;
        spec.types.push(("declare".to_owned(), ty));
        spec.label = label.map(str::to_owned);
        self.add_node(e.pos, spec)
    }

    /// `f32(x)`, `i32(x)`, `u32(x)`, `bool(x)`: a conversion node, or the converted literal.
    fn scalar_ctor(
        &mut self,
        e: &Expr,
        ty: WgslType,
        args: &[Arg],
        label: Option<&str>,
    ) -> Option<Val> {
        let [arg] = args else {
            self.error(
                e.pos,
                Code::Type,
                format!("{ty} takes one value, given {}", args.len()),
            );
            return None;
        };
        if let Some(lit) = fold(&arg.value) {
            if label.is_some() {
                self.error(
                    e.pos,
                    Code::Type,
                    "a label names a node, and this conversion is a literal",
                );
                return None;
            }
            return match constructed_operand(ty, &[lit]) {
                Ok(operand) => Some(Val::Op(operand)),
                Err(message) => {
                    self.error(e.pos, Code::Type, message);
                    None
                }
            };
        }
        let node = match ty {
            WgslType::F32 => "to-float",
            WgslType::I32 => "to-int",
            WgslType::U32 => "to-uint",
            _ => "to-bool",
        };
        let value = self.operand_of_expr(&arg.value)?;
        let mut spec = NodeSpec::new(node);
        spec.positional.push(value);
        spec.label = label.map(str::to_owned);
        self.add_node(e.pos, spec)
    }

    /// A registry node: positional arguments in the node's socket order, named ones
    /// by socket or setting, and a type argument for its type family.
    fn node_call(
        &mut self,
        e: &Expr,
        desc: &Arc<NodeDescriptor>,
        type_args: &[Type],
        args: &[Arg],
        label: Option<&str>,
    ) -> Option<Val> {
        let (kept, held) = self.split_held(desc, args);
        let args = kept.as_slice();
        let mut spec = NodeSpec::new(&desc.type_id);
        spec.label = label.map(str::to_owned);
        let input_ids: Vec<String> = desc.inputs.iter().map(|i| i.id.clone()).collect();
        let variadic = desc.inputs.last().is_some_and(|i| i.variadic);
        let last_positional = if variadic {
            input_ids.len() - 1
        } else {
            input_ids.len()
        };

        // Positional arguments fill the inputs in order; a variadic one takes the rest.
        let mut filled: Vec<String> = Vec::new();
        let mut routes: Vec<Route> = Vec::new();
        for (next, arg) in args.iter().filter(|a| a.name.is_none()).enumerate() {
            if next < last_positional {
                filled.push(input_ids[next].clone());
            } else if !variadic {
                self.error(
                    arg.value.pos,
                    Code::Type,
                    format!(
                        "{} takes {} inputs, given more",
                        desc.type_id,
                        input_ids.len()
                    ),
                );
                return None;
            }
        }

        let mut next_positional = 0;
        for arg in args {
            let Some(name) = &arg.name else {
                let input = input_ids[next_positional.min(input_ids.len() - 1)].clone();
                next_positional += 1;
                routes.push(Route::Positional(input));
                continue;
            };
            if input_ids.contains(&name.text) {
                if filled.contains(&name.text) {
                    self.error(
                        name.pos,
                        Code::Type,
                        format!("input \"{}\" is given twice", name.text),
                    );
                    return None;
                }
                filled.push(name.text.clone());
                routes.push(Route::Named(name.text.clone()));
            } else if let Some(setting) = desc.setting(&name.text) {
                let options: Vec<String> = setting
                    .options
                    .iter()
                    .map(|(v, _)| (*v).to_owned())
                    .collect();
                match setting_value(&arg.value) {
                    Some(value) if options.contains(&value) => {
                        routes.push(Route::Setting(name.text.clone(), value));
                    }
                    given => {
                        let given = given.unwrap_or_default();
                        let hint = names::hint(&given, &options, "options");
                        self.fail(
                            arg.value.pos,
                            Code::UnknownOption,
                            format!(
                                "\"{given}\" isn't an option of {}'s {}",
                                names::snake(&desc.type_id),
                                setting.key
                            ),
                            hint,
                        );
                        return None;
                    }
                }
            } else if !desc.settings.is_empty() {
                let keys: Vec<String> = desc.settings.iter().map(|s| s.key.to_owned()).collect();
                let hint = names::hint(&name.text, &keys, "settings");
                self.fail(
                    name.pos,
                    Code::UnknownSetting,
                    format!(
                        "{} has no setting \"{}\"",
                        names::snake(&desc.type_id),
                        name.text
                    ),
                    hint,
                );
                return None;
            } else {
                let hint = names::hint(&name.text, &input_ids, "inputs");
                self.fail(
                    name.pos,
                    Code::UnknownSocket,
                    format!(
                        "{} has no input \"{}\"",
                        names::snake(&desc.type_id),
                        name.text
                    ),
                    hint,
                );
                return None;
            }
        }

        match type_args {
            [] => {}
            [ty] => {
                let Some(family) = desc.type_family.as_ref() else {
                    self.error(
                        ty.pos,
                        Code::Type,
                        format!("{} has no type to set", names::snake(&desc.type_id)),
                    );
                    return None;
                };
                let found = self.value_type(ty)?;
                spec.types.push((family.key.clone(), found));
            }
            _ => {
                self.error(
                    e.pos,
                    Code::Syntax,
                    format!("{} takes one type argument", names::snake(&desc.type_id)),
                );
                return None;
            }
        }

        for (arg, route) in args.iter().zip(routes) {
            match route {
                Route::Positional(input) => {
                    let operand = self.socket_operand(desc, &input, &arg.value)?;
                    spec.positional.push(operand);
                }
                Route::Named(name) => {
                    let operand = self.socket_operand(desc, &name, &arg.value)?;
                    spec.named.push((name, operand));
                }
                Route::Setting(key, value) => spec.settings.push((key, value)),
            }
        }
        if !held.is_empty() {
            let (held_spec, stops) = self.held_spec(desc, &held)?;
            spec.held = held_spec;
            spec.named.extend(stops);
        }
        self.add_node(e.pos, spec)
    }

    /// The operand of an argument given to a registry node's input.
    pub(super) fn socket_operand(
        &mut self,
        desc: &NodeDescriptor,
        input: &str,
        value: &Expr,
    ) -> Option<Operand> {
        let variants = desc
            .inputs
            .iter()
            .find(|i| i.id == input)
            .and_then(|i| match &i.control {
                Some(InputControl::Enum { variants }) => Some(variants.clone()),
                _ => None,
            });
        match variants {
            Some(variants) => {
                let owner = names::snake(&desc.type_id);
                self.variant_operand(value, &variants, &owner, input)
            }
            None => self.operand_as(value, input_type(desc, input)),
        }
    }

    /// A group call: its inputs by key, positional ones in the order the group declares them.
    fn group_call(
        &mut self,
        e: &Expr,
        name: &str,
        callee: Callee,
        args: &[Arg],
        label: Option<&str>,
    ) -> Option<Val> {
        let operands = self.group_operands(name, &callee, args)?;
        let group = callee.resolved;
        let outputs: Vec<String> = group.outputs.iter().map(|(k, _)| k.clone()).collect();
        let Some(first) = outputs.first().cloned() else {
            self.error(e.pos, Code::Type, format!("{name} has no output"));
            return None;
        };
        let label = label.map(str::to_owned);
        let any = self.record(e.pos, |g| {
            let mut builder = g.call_resolved(group);
            for (key, operand) in operands {
                builder = builder.input(&key, vec![operand]);
            }
            if let Some(label) = &label {
                builder = builder.label(label);
            }
            builder.add().out(&first)
        });
        Some(value_of(name, any, outputs))
    }

    /// A call of a group with no output, as a statement: it's a sink, made for its inputs.
    pub(super) fn group_sink(
        &mut self,
        pos: crate::ast::Pos,
        name: &str,
        callee: Callee,
        args: &[Arg],
        label: Option<&str>,
        shown: group_builder::Shown,
    ) {
        let Some(operands) = self.group_operands(name, &callee, args) else {
            return;
        };
        let group = callee.resolved;
        self.record(pos, |g| {
            let mut builder = g.call_resolved(group).shown(shown);
            for (key, operand) in operands {
                builder = builder.input(&key, vec![operand]);
            }
            if let Some(label) = label {
                builder = builder.label(label);
            }
            builder.add();
        });
    }

    /// The operand of each input a group call gives, by the input's key.
    fn group_operands(
        &mut self,
        name: &str,
        callee: &Callee,
        args: &[Arg],
    ) -> Option<Vec<(String, Operand)>> {
        let group = &callee.resolved;
        let keys: Vec<String> = group.inputs.iter().map(|(k, _)| k.clone()).collect();
        let mut filled: Vec<String> = Vec::new();
        let mut routed: Vec<(usize, String)> = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let key = match &arg.name {
                None => match keys.get(index) {
                    Some(key) => key.clone(),
                    None => {
                        self.error(
                            arg.value.pos,
                            Code::Type,
                            format!("{name} takes {} inputs, given more", keys.len()),
                        );
                        return None;
                    }
                },
                Some(ident) if keys.contains(&ident.text) => ident.text.clone(),
                Some(ident) => {
                    let hint = names::hint(&ident.text, &keys, "inputs");
                    self.fail(
                        ident.pos,
                        Code::UnknownSocket,
                        format!("{name} has no input \"{}\"", ident.text),
                        hint,
                    );
                    return None;
                }
            };
            if filled.contains(&key) {
                self.error(
                    arg.value.pos,
                    Code::Type,
                    format!("input \"{key}\" is given twice"),
                );
                return None;
            }
            filled.push(key.clone());
            routed.push((index, key));
        }
        let mut operands = Vec::new();
        for (index, key) in routed {
            let value = &args[index].value;
            let operand = match callee.enums.iter().find(|(k, _)| *k == key) {
                Some((_, variants)) => self.variant_operand(value, variants, name, &key)?,
                None => self.operand_of_expr(value)?,
            };
            operands.push((key, operand));
        }
        Some(operands)
    }
}

/// Where an argument of a node call goes.
enum Route {
    /// The next positional argument, to this input.
    Positional(String),
    /// A named argument, to this input.
    Named(String),
    Setting(String, String),
}

/// The type a node's input takes, when it takes exactly one.
fn input_type(desc: &NodeDescriptor, id: &str) -> Option<WgslType> {
    let input = desc.inputs.iter().find(|i| i.id == id)?;
    match input.types.as_slice() {
        [ty] => Some(*ty),
        _ => None,
    }
}

/// A setting's option, written as a name (`floored`) or a string (`"<="`).
fn setting_value(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name(name) => Some(name.clone()),
        ExprKind::Str(text) => Some(text.clone()),
        _ => None,
    }
}

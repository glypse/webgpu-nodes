//! The interface of a group: its types, inputs and outputs, and the names they bind.

use group_builder::{Input, Operand, Output, TypeVar, Variant};
use shader_graph::graph::MAX_ARRAY_LENGTH;
use shader_graph::types::{BufferElement, HandleType, InputValue, WgslType};

use super::attrs::{InputAttrs, ShowIf};
use super::literal::{Lit, constructed, constructor_literal, element, fit, fold};
use super::names;
use super::{Lowerer, Role, Val, Variants};
use crate::ast::{AttrArg, Expr, ExprKind, Ident, Pos, Type, TypeKind};
use crate::error::Code;

/// The variants of a bool input: off and on.
pub(super) fn is_toggle(variants: &[(String, i64)]) -> bool {
    matches!(variants, [(off, 0), (on, 1)] if off == "off" && on == "on")
}

/// `vec3<f32>` is `vec3f`: the scalar's letter goes on the vector's name.
fn generic_id(name: &str, scalar: &Type) -> Option<String> {
    let TypeKind::Named(scalar) = &scalar.kind else {
        return None;
    };
    let letter = match scalar.as_str() {
        "f32" => 'f',
        "i32" => 'i',
        "u32" => 'u',
        "bool" => 'b',
        _ => return None,
    };
    Some(format!("{name}{letter}"))
}

impl Lowerer<'_> {
    fn array_type(&mut self, pos: Pos, element: &Type, length: &str) -> Option<WgslType> {
        if !matches!(&element.kind, TypeKind::Named(name) if name == "f32") {
            self.error(element.pos, Code::Type, "an array's elements are f32");
            return None;
        }
        match length.parse::<u32>() {
            Ok(n) if (1..=MAX_ARRAY_LENGTH).contains(&n) => Some(WgslType::Array(n)),
            _ => {
                self.error(
                    pos,
                    Code::Type,
                    format!("an array's length is a whole number from 1 to {MAX_ARRAY_LENGTH}, not {length}"),
                );
                None
            }
        }
    }

    fn buffer_type(&mut self, pos: Pos, args: &[Type]) -> Option<WgslType> {
        let element = match args {
            [element] => self.concrete_type(element)?,
            _ => {
                self.error(pos, Code::Syntax, "buffer<…> takes one element type");
                return None;
            }
        };
        match BufferElement::of(element) {
            Some(element) => Some(WgslType::Buffer(element)),
            None => {
                self.error(
                    pos,
                    Code::Type,
                    "a buffer's elements are numbers or vectors of them",
                );
                None
            }
        }
    }

    /// `concrete_type` where a buffer has no place: only a group's inputs and
    /// outputs carry one.
    pub(super) fn value_type(&mut self, ty: &Type) -> Option<WgslType> {
        let found = self.concrete_type(ty)?;
        if found.is_buffer() {
            self.error(
                ty.pos,
                Code::Type,
                "only a group's inputs and outputs can be buffers",
            );
            return None;
        }
        Some(found)
    }

    /// The WGSL type a type names, which isn't a type variable or a union.
    pub(super) fn concrete_type(&mut self, ty: &Type) -> Option<WgslType> {
        let id = match &ty.kind {
            TypeKind::Array { element, length } => return self.array_type(ty.pos, element, length),
            TypeKind::Named(name) => name.clone(),
            TypeKind::Generic { name, args } if name == "buffer" => {
                return self.buffer_type(ty.pos, args);
            }
            TypeKind::Generic { name, args } => match args.as_slice() {
                [scalar] => match generic_id(name, scalar) {
                    Some(id) => id,
                    None => {
                        self.error(ty.pos, Code::UnknownName, format!("no type {name}<…> with that scalar; write it like vec3<f32> or vec3f"));
                        return None;
                    }
                },
                _ => {
                    self.error(
                        ty.pos,
                        Code::Syntax,
                        format!("{name}<…> takes one scalar type"),
                    );
                    return None;
                }
            },
            TypeKind::Union(_) | TypeKind::Enum { .. } => {
                self.error(
                    ty.pos,
                    Code::Type,
                    "a union or enum isn't a single type here",
                );
                return None;
            }
        };
        match WgslType::from_id(&id) {
            Some(found) => Some(found),
            None => {
                let all: Vec<String> = WgslType::ALL
                    .iter()
                    .map(|t| t.id().to_owned())
                    .chain(std::iter::once("texture".to_owned()))
                    .collect();
                let hint = names::hint(&id, &all, "types");
                self.error(
                    ty.pos,
                    Code::UnknownName,
                    format!("no type \"{id}\"; {hint}"),
                );
                None
            }
        }
    }

    /// A type as a socket's: a type variable's name, or a WGSL type.
    pub(super) fn handle_type(&mut self, ty: &Type) -> Option<HandleType> {
        if let TypeKind::Named(name) = &ty.kind
            && let Some((_, var)) = self.types.iter().find(|(n, _)| n == name)
        {
            return Some(HandleType::from(var));
        }
        self.concrete_type(ty).map(HandleType::from)
    }

    pub(super) fn type_var(&mut self, name: &str, pos: Pos) -> Option<TypeVar> {
        match self.types.iter().find(|(n, _)| n == name) {
            Some((_, var)) => Some(var.clone()),
            None => {
                let choices: Vec<String> = self.types.iter().map(|(n, _)| n.clone()).collect();
                let hint = names::hint(name, &choices, "type variables");
                self.error(
                    pos,
                    Code::UnknownName,
                    format!("no type variable \"{name}\"; {hint}"),
                );
                None
            }
        }
    }

    pub(super) fn type_decl(&mut self, name: &Ident, ty: &Type) {
        if self.types.iter().any(|(n, _)| *n == name.text) {
            self.error(
                name.pos,
                Code::Reassign,
                format!(
                    "\"{}\" is already a type variable; a type variable can't be redeclared",
                    name.text
                ),
            );
            return;
        }
        let types = match &ty.kind {
            TypeKind::Union(members) => members
                .iter()
                .map(|m| self.value_type(m))
                .collect::<Option<Vec<_>>>(),
            _ => self.value_type(ty).map(|t| vec![t]),
        };
        let Some(types) = types else { return };
        let key = name.text.to_lowercase();
        let var = self.record(name.pos, |g| g.type_variable(&key, &name.text, &types));
        self.types.push((name.text.clone(), var));
    }

    /// Binds `name` in the current scope, or reports that it already is there. A
    /// name bound in an outer scope is shadowed, not an error.
    pub(super) fn bind(
        &mut self,
        name: &str,
        pos: Pos,
        val: Val,
        variants: Option<Variants>,
    ) -> bool {
        self.bind_as(name, pos, val, variants, Role::Value)
    }

    /// `bind`, with the role the name plays.
    pub(super) fn bind_as(
        &mut self,
        name: &str,
        pos: Pos,
        val: Val,
        variants: Option<Variants>,
        role: Role,
    ) -> bool {
        // A zone's result is the state name bound after its block, so it may replace
        // a name the enclosing scope already has (the block's state did the same).
        let previous = match role {
            Role::Result => None,
            _ => self.bindings[self.scope..]
                .iter()
                .rev()
                .find(|b| b.name == name),
        };
        if let Some(previous) = previous {
            let line = previous.pos.line;
            self.error(
                pos,
                Code::Reassign,
                format!(
                    "\"{name}\" is already bound on line {line}; only zone state can be reassigned"
                ),
            );
            return false;
        }
        self.bindings.push(super::Binding {
            name: name.to_owned(),
            pos,
            val,
            variants,
            role,
            assigned: false,
        });
        true
    }

    pub(super) fn input(&mut self, input: &crate::ast::Input, attrs: &[crate::ast::Attr]) {
        let key = input.name.text.clone();
        let pos = input.name.pos;
        if self.inputs.contains(&key) {
            self.error(
                pos,
                Code::Reassign,
                format!("input \"{key}\" is declared twice"),
            );
            return;
        }
        if let Some((_, owner, variant_pos)) =
            self.variant_names.iter().find(|(name, _, _)| *name == key)
        {
            let line = variant_pos.line;
            self.error(
                pos,
                Code::Reassign,
                format!(
                    "input \"{key}\" has the name of variant \"{key}\" of \"{owner}\" (line {line}): a comparison would read the input; rename one"
                ),
            );
        }
        let found = self.input_attrs(attrs);
        match &input.ty.kind {
            TypeKind::Enum { param, variants } => {
                self.enum_input(input, &found, param.as_ref(), variants, pos);
            }
            TypeKind::Named(name) if name == "bool" => self.toggle_input(input, &found, pos),
            _ => self.plain_input(input, &found, pos),
        }
    }

    fn plain_input(&mut self, input: &crate::ast::Input, found: &InputAttrs, pos: Pos) {
        let key = input.name.text.clone();
        let Some(handle) = self.handle_type(&input.ty) else {
            return;
        };
        let socket_type = match &handle {
            HandleType::Fixed(ty) => Some(*ty),
            _ => None,
        };
        let mut socket = Input::new(handle);
        if let Some(default) = &input.default {
            match default_value(default, socket_type) {
                Ok(value) => socket = socket.default(value),
                Err(message) => {
                    self.error(default.pos, Code::Type, message);
                    return;
                }
            }
        }
        if let Some(label) = &input.label {
            socket = socket.label(label.clone());
        }
        let Some(socket) = self.apply_input_attrs(socket, found) else {
            return;
        };
        let r = self.record(pos, |g| g.input(&key, socket));
        if self.bind(&input.name.text, pos, Val::Op(Operand::Ref(r)), None) {
            self.inputs.push(key);
        }
    }

    /// A `bool` input: a toggle, edited as a switch between off and on.
    fn toggle_input(&mut self, input: &crate::ast::Input, found: &InputAttrs, pos: Pos) {
        let key = input.name.text.clone();
        let initial = match input.default.as_ref().map(|d| (d, fold(d))) {
            None => false,
            Some((_, Some(Lit::Bool(b)))) => b,
            Some((default, _)) => {
                self.error(
                    default.pos,
                    Code::Type,
                    "a toggle's default is true or false",
                );
                return;
            }
        };
        let mut socket = Input::toggle(initial);
        if let Some(label) = &input.label {
            socket = socket.label(label.clone());
        }
        let Some(socket) = self.apply_input_attrs(socket, found) else {
            return;
        };
        let handle = self.record(pos, |g| g.enum_input(&key, socket));
        let variants = Variants {
            handle: handle.clone(),
            variants: vec![("off".to_owned(), 0), ("on".to_owned(), 1)],
        };
        if self.bind(
            &input.name.text,
            pos,
            Val::Op(Operand::Ref(handle.value())),
            Some(variants),
        ) {
            self.inputs.push(key);
        }
    }

    fn enum_input(
        &mut self,
        input: &crate::ast::Input,
        found: &InputAttrs,
        param: Option<&Ident>,
        variants: &[crate::ast::Variant],
        pos: Pos,
    ) {
        let key = input.name.text.clone();
        let mut next = 0;
        let mut listed = Vec::new();
        let mut fallbacks: Vec<(usize, Ident)> = Vec::new();
        let mut values: Vec<(String, i64)> = Vec::new();
        for variant in variants {
            if self.inputs.contains(&variant.name.text) {
                let line = pos.line;
                self.error(
                    variant.name.pos,
                    Code::Reassign,
                    format!(
                        "variant \"{0}\" of \"{key}\" has the name of input \"{0}\" (line {line}): a comparison would read the input; rename one",
                        variant.name.text
                    ),
                );
            }
            self.variant_names
                .push((variant.name.text.clone(), key.clone(), variant.name.pos));
            let value = match &variant.value {
                None => next,
                Some(e) => match fold(e) {
                    Some(Lit::Int(n) | Lit::Sized(_, n)) => n,
                    Some(Lit::Num(n)) => n as i64,
                    _ => {
                        self.error(e.pos, Code::Type, "a variant's value is a number");
                        next
                    }
                },
            };
            next = value + 1;
            let label = variant
                .label
                .clone()
                .unwrap_or_else(|| names::title(&variant.name.text));
            let derived = names::variant(&label) == variant.name.text;
            let mut listing = Variant::new(value, label);
            if !derived {
                listing = listing.key(variant.name.text.clone());
            }
            if let Some(shown_for) = &variant.shown_for {
                let Some(types) = self.union_types(shown_for) else {
                    return;
                };
                listing = listing.types(&types);
            }
            if let Some(fallback) = self.variant_fallback(variant, &key) {
                fallbacks.push((listed.len(), fallback));
            }
            listed.push(listing);
            values.push((variant.name.text.clone(), value));
        }
        for (at, name) in fallbacks {
            let Some((_, value)) = values.iter().find(|(n, _)| n.as_str() == name.text) else {
                let choices: Vec<String> = values.iter().map(|(n, _)| n.clone()).collect();
                let hint = names::hint(&name.text, &choices, "variants");
                self.error(
                    name.pos,
                    Code::UnknownOption,
                    format!("no variant \"{}\" in \"{key}\"; {hint}", name.text),
                );
                return;
            };
            if *value == listed[at].value {
                self.error(
                    name.pos,
                    Code::Type,
                    format!("a variant can't fall back to itself: {}", name.text),
                );
                return;
            }
            listed[at].falls_back_to = Some(*value);
        }
        let initial = match &input.default {
            None => values.first().map_or(0, |(_, v)| *v),
            Some(Expr {
                kind: crate::ast::ExprKind::Name(name),
                pos,
            }) => match values.iter().find(|(n, _)| n == name) {
                Some((_, v)) => *v,
                None => {
                    let choices: Vec<String> = values.iter().map(|(n, _)| n.clone()).collect();
                    let hint = names::hint(name, &choices, "variants");
                    self.error(
                        *pos,
                        Code::UnknownOption,
                        format!("no variant \"{name}\"; {hint}"),
                    );
                    return;
                }
            },
            Some(e) => match fold(e) {
                Some(Lit::Int(n) | Lit::Sized(_, n)) => n,
                Some(Lit::Num(n)) => n as i64,
                _ => {
                    self.error(
                        e.pos,
                        Code::Type,
                        "an enum's default is one of its variants",
                    );
                    return;
                }
            },
        };
        let mut socket = Input::enumeration(listed, initial);
        if let Some(label) = &input.label {
            socket = socket.label(label.clone());
        }
        if let Some(param) = param {
            let Some(var) = self.type_var(&param.text, param.pos) else {
                return;
            };
            socket = socket.variants_by(&var);
        }
        let Some(socket) = self.apply_input_attrs(socket, found) else {
            return;
        };
        let handle = self.record(pos, |g| g.enum_input(&key, socket));
        let variants = Variants {
            handle: handle.clone(),
            variants: values,
        };
        if self.bind(
            &input.name.text,
            pos,
            Val::Op(Operand::Ref(handle.value())),
            Some(variants),
        ) {
            self.inputs.push(key);
        }
    }

    /// The variant a variant's `@falls_back_to` names, reporting any other attribute.
    fn variant_fallback(&mut self, variant: &crate::ast::Variant, key: &str) -> Option<Ident> {
        let mut found = None;
        for attr in &variant.attrs {
            let name = attr.name.text.as_str();
            if name != "falls_back_to" {
                self.error(
                    attr.pos,
                    Code::UnknownName,
                    format!("no variant attribute @{name}; variant attributes: falls_back_to"),
                );
                continue;
            }
            match attr.args.as_deref() {
                Some([AttrArg::Value(Expr {
                    kind: ExprKind::Name(target),
                    pos,
                })]) => {
                    found = Some(Ident {
                        text: target.clone(),
                        pos: *pos,
                    });
                }
                _ => self.error(
                    attr.pos,
                    Code::Syntax,
                    format!(
                        "@falls_back_to takes the name of another variant of {key}, such as @falls_back_to(exact)"
                    ),
                ),
            }
        }
        found
    }

    /// The attributes of an input, on its builder input. Fails when a `@show_if` names
    /// nothing in scope.
    fn apply_input_attrs(&mut self, mut socket: Input, found: &InputAttrs) -> Option<Input> {
        if let Some(min) = found.min {
            socket = socket.min(min);
        }
        if let Some(max) = found.max {
            socket = socket.max(max);
        }
        if found.compiled {
            socket = socket.compiled();
        }
        if let Some(display) = found.display {
            socket = socket.display(display);
        }
        match &found.show_if {
            None => {}
            Some(ShowIf::Variant {
                pos,
                enum_name,
                variants,
            }) => {
                let owner = self.lookup(enum_name).and_then(|b| b.variants.clone());
                let Some(owner) = owner else {
                    self.error(
                        *pos,
                        Code::UnknownName,
                        format!("no enum input \"{enum_name}\" to show this for"),
                    );
                    return None;
                };
                if is_toggle(&owner.variants) {
                    self.error(
                        *pos,
                        Code::Type,
                        format!("{enum_name} is a bool input; show this for it with @show_if({enum_name}) or @show_if(!{enum_name})"),
                    );
                    return None;
                }
                let mut values = Vec::with_capacity(variants.len());
                for variant in variants {
                    let Some((_, value)) = owner.variants.iter().find(|(n, _)| n == variant) else {
                        let choices: Vec<String> =
                            owner.variants.iter().map(|(n, _)| n.clone()).collect();
                        let hint = names::hint(variant, &choices, "variants");
                        self.error(
                            *pos,
                            Code::UnknownOption,
                            format!("no variant \"{variant}\" of {enum_name}; {hint}"),
                        );
                        return None;
                    };
                    values.push(*value);
                }
                socket = socket.owner(&owner.handle, &values);
            }
            Some(ShowIf::Toggle { pos, name, on }) => {
                let owner = self.lookup(name).and_then(|b| b.variants.clone());
                let Some(owner) = owner.filter(|o| is_toggle(&o.variants)) else {
                    self.error(
                        *pos,
                        Code::Type,
                        format!("@show_if({}{name}) needs a bool input, and {name} isn't one; show it for a variant with @show_if({name} == variant)", if *on { "" } else { "!" }),
                    );
                    return None;
                };
                socket = socket.owner(&owner.handle, &[i64::from(*on)]);
            }
            Some(ShowIf::Types { pos, var, types }) => {
                let var = self.type_var(var, *pos)?;
                socket = socket.type_owner(&var, types);
            }
        }
        Some(socket)
    }

    pub(super) fn output(
        &mut self,
        name: &Ident,
        ty: Option<&Type>,
        label: Option<&String>,
        value: &Expr,
    ) {
        let key = name.text.clone();
        let declared = match ty {
            Some(ty) => match self.handle_type(ty) {
                Some(handle) => Some(handle),
                None => return,
            },
            None => None,
        };
        let socket_type = match &declared {
            Some(HandleType::Fixed(ty)) => Some(*ty),
            _ => None,
        };
        let Some(source) = self.operand_as(value, socket_type) else {
            return;
        };
        let mut socket = match declared {
            Some(handle) => Output::new(handle),
            None => Output::inferred(),
        };
        if let Some(label) = label {
            socket = socket.label(label.clone());
        }
        self.record(name.pos, |g| g.output(&key, source, socket));
        self.outputs.push(key);
    }
}

/// A default value: a number checked against the socket's type (when it has one), or a
/// constructor of numbers.
pub(super) fn default_value(e: &Expr, socket: Option<WgslType>) -> Result<InputValue, String> {
    if let Some(lit) = fold(e) {
        let lit = match socket {
            Some(ty) => fit(lit, element(ty))?,
            None => match lit.fault() {
                Some(fault) => return Err(fault),
                None => lit,
            },
        };
        return Ok(InputValue::Scalar(lit.scalar()));
    }
    let (ty, lits) = constructor_literal(e).ok_or_else(|| {
        "a default is a number or a constructor of numbers, such as vec2f(0.5, 0.5)".to_owned()
    })?;
    constructed(ty, &lits)
}

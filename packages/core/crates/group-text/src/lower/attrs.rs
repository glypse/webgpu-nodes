//! Attributes: the menu metadata of a group, and the settings of an input, a
//! `let` and a frame.

use std::collections::BTreeMap;

use shader_graph::color::ColorMode;
use shader_graph::graph::{ColorWidgetMode, GroupWidget};
use shader_graph::types::{ColorDisplay, WgslType};

use super::literal::{Lit, fold};
use super::{Lowerer, names};
use crate::ast::{Attr, AttrArg, BinOp, Expr, ExprKind, Ident, Pos, TypeKind, UnOp};
use crate::error::Code;
use group_builder::{Shown, ZoneNode};

/// The attributes of a `let`.
#[derive(Default)]
pub(super) struct LetAttrs {
    pub label: Option<String>,
    pub wireless: bool,
    pub shown: Shown,
    /// Where `@hide_links` was written, which only a wireless reroute takes.
    pub hide_links_at: Option<Pos>,
}

/// A group's `@widget(mode, rgb(red, green, blue), …)`: the enum input that picks
/// the colour mode, and one entry per mode with its three component inputs.
pub(super) struct WidgetSpec {
    pub mode: Ident,
    pub modes: Vec<(Ident, [Ident; 3])>,
}

/// A widget with its names checked against the group's inputs and variants, its
/// inputs still by key.
pub(super) struct WidgetPlan {
    mode: String,
    modes: Vec<(i64, String, [String; 3])>,
}

impl WidgetPlan {
    /// The widget with its inputs' handle ids, from the keys the group was given.
    pub(super) fn resolve(self, input_keys: &[(String, String)]) -> GroupWidget {
        let id = |key: &str| {
            input_keys
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, id)| id.clone())
                .unwrap_or_default()
        };
        GroupWidget::Color {
            mode: id(&self.mode),
            modes: self
                .modes
                .iter()
                .map(|(value, space, [a, b, c])| {
                    (
                        value.to_string(),
                        ColorWidgetMode {
                            space: space.clone(),
                            components: [id(a), id(b), id(c)],
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>(),
        }
    }
}

/// The text an argument spells: a string, or a bare name such as `color`.
fn text_of(arg: &AttrArg) -> Option<String> {
    match arg {
        AttrArg::Value(Expr {
            kind: ExprKind::Str(s),
            ..
        }) => Some(s.clone()),
        AttrArg::Value(Expr {
            kind: ExprKind::Name(n),
            ..
        }) => Some(n.clone()),
        _ => None,
    }
}

fn texts(attr: &Attr) -> Option<Vec<String>> {
    attr.args
        .as_ref()?
        .iter()
        .map(text_of)
        .collect::<Option<Vec<_>>>()
}

#[derive(Default)]
pub(super) struct InputAttrs {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub compiled: bool,
    pub display: Option<ColorDisplay>,
    pub show_if: Option<ShowIf>,
}

pub(super) enum ShowIf {
    /// Shown while the enum input `enum_name` has one of `variants`.
    Variant {
        pos: Pos,
        enum_name: String,
        variants: Vec<String>,
    },
    /// Shown while the bool input `name` is on (`@show_if(name)`), or off (`@show_if(!name)`).
    Toggle { pos: Pos, name: String, on: bool },
    /// Shown while the type variable `var` is one of `types`.
    Types {
        pos: Pos,
        var: String,
        types: Vec<WgslType>,
    },
}

impl Lowerer<'_> {
    pub(super) fn group_attr(&mut self, attr: &Attr) {
        let name = attr.name.text.as_str();
        if name == "widget" {
            self.widget = self.widget_spec(attr);
            return;
        }
        let value = texts(attr);
        match (name, value) {
            ("category", Some(v)) if v.len() == 1 => self.category = v[0].clone(),
            ("aliases", Some(v)) => self.menu.aliases.extend(v),
            ("section", Some(v)) if v.len() == 1 => {
                self.menu.section = v[0].split('/').map(str::to_owned).collect();
            }
            ("helper", Some(v)) if v.len() == 1 => {
                self.menu.section = std::iter::once("Helpers".to_owned())
                    .chain(v[0].split('/').map(str::to_owned))
                    .collect();
                self.menu.search_section = Some("Helpers".to_owned());
            }
            ("search", Some(v)) if v.len() == 1 => {
                self.menu.search_section = Some(v[0].clone());
            }
            ("category" | "section" | "helper" | "search", _) => {
                self.error(
                    attr.pos,
                    Code::Syntax,
                    format!("@{name} takes one string, such as @{name}(\"A/B\")"),
                );
            }
            ("aliases", None) => {
                self.error(attr.pos, Code::Syntax, "@aliases takes strings: @aliases(\"Blur\")");
            }
            _ => self.error(
                attr.pos,
                Code::UnknownName,
                format!(
                    "no group attribute @{name}; group attributes: category, aliases, section, helper, search, widget"
                ),
            ),
        }
    }

    /// `@widget(mode, rgb(red, green, blue), hsv(…), oklch(…))`: the mode input,
    /// then one entry per colour mode (named as its variant) with its components.
    fn widget_spec(&mut self, attr: &Attr) -> Option<WidgetSpec> {
        const SHAPE: &str = "@widget takes the mode input, then one entry per colour mode: @widget(mode, rgb(red, green, blue))";
        let args = attr.args.as_deref().unwrap_or(&[]);
        let [AttrArg::Value(mode), entries @ ..] = args else {
            self.error(attr.pos, Code::Syntax, SHAPE);
            return None;
        };
        let ExprKind::Name(mode_name) = &mode.kind else {
            self.error(mode.pos, Code::Syntax, SHAPE);
            return None;
        };
        let mut modes = Vec::new();
        for entry in entries {
            let AttrArg::Value(Expr {
                kind: ExprKind::Call { callee, args, .. },
                ..
            }) = entry
            else {
                self.error(attr.pos, Code::Syntax, SHAPE);
                return None;
            };
            let mut components = Vec::new();
            for arg in args {
                match (&arg.name, &arg.value.kind) {
                    (None, ExprKind::Name(component)) => components.push(Ident {
                        pos: arg.value.pos,
                        text: component.clone(),
                    }),
                    _ => {
                        self.error(arg.value.pos, Code::Syntax, SHAPE);
                        return None;
                    }
                }
            }
            let [a, b, c] = <[Ident; 3]>::try_from(components).ok().or_else(|| {
                self.error(
                    callee.pos,
                    Code::Syntax,
                    "a colour mode takes three components: rgb(red, green, blue)",
                );
                None
            })?;
            modes.push((callee.clone(), [a, b, c]));
        }
        Some(WidgetSpec {
            mode: Ident {
                pos: mode.pos,
                text: mode_name.clone(),
            },
            modes,
        })
    }

    /// The group's widget, checked against its inputs: the mode is an enum input,
    /// each entry names one of its variants and a colour space, and each
    /// component is an input. `None` when there's no widget or it has errors.
    pub(super) fn widget_plan(&mut self) -> Option<WidgetPlan> {
        let spec = self.widget.take()?;
        let mode = spec.mode.text.clone();
        if !self.inputs.contains(&mode) {
            self.error(
                spec.mode.pos,
                Code::UnknownName,
                format!("@widget names no input \"{mode}\""),
            );
            return None;
        }
        let Some(variants) = self.lookup(&mode).and_then(|b| b.variants.clone()) else {
            self.error(
                spec.mode.pos,
                Code::Type,
                format!("@widget's mode {mode} is not an enum input"),
            );
            return None;
        };
        let choices: Vec<String> = variants.variants.iter().map(|(n, _)| n.clone()).collect();
        let mut failed = false;
        let mut modes = Vec::new();
        for (head, components) in &spec.modes {
            let Some(space) = ColorMode::parse(&head.text) else {
                self.error(
                    head.pos,
                    Code::UnknownOption,
                    format!(
                        "\"{}\" isn't a colour mode; the modes are rgb, hsv and oklch",
                        head.text
                    ),
                );
                failed = true;
                continue;
            };
            let Some((_, value)) = variants.variants.iter().find(|(n, _)| *n == head.text) else {
                let hint = names::hint(&head.text, &choices, "variants");
                self.fail(
                    head.pos,
                    Code::UnknownOption,
                    format!("\"{}\" isn't a variant of {mode}", head.text),
                    hint,
                );
                failed = true;
                continue;
            };
            let mut keys = Vec::new();
            for component in components {
                if self.inputs.contains(&component.text) {
                    keys.push(component.text.clone());
                } else {
                    self.error(
                        component.pos,
                        Code::UnknownSocket,
                        format!("@widget names no input \"{}\"", component.text),
                    );
                    failed = true;
                }
            }
            if let [a, b, c] = <[String; 3]>::try_from(keys).ok()?.as_slice() {
                modes.push((
                    *value,
                    space.name().to_owned(),
                    [a.clone(), b.clone(), c.clone()],
                ));
            }
        }
        if failed {
            return None;
        }
        Some(WidgetPlan { mode, modes })
    }

    /// The input attributes of `attrs`, reporting any that the input can't take.
    pub(super) fn input_attrs(&mut self, attrs: &[Attr]) -> InputAttrs {
        let mut found = InputAttrs::default();
        for attr in attrs {
            let name = attr.name.text.as_str();
            let args = attr.args.as_deref().unwrap_or(&[]);
            match name {
                "min" | "max" => match self.single_number(attr, args) {
                    Some(n) if name == "min" => found.min = Some(n),
                    Some(n) => found.max = Some(n),
                    None => {}
                },
                "compiled" => found.compiled = true,
                "display" => {
                    found.display = match texts(attr).as_deref() {
                        Some([v]) if v == "swatch" => Some(ColorDisplay::Swatch),
                        Some([v]) if v == "wheel" => Some(ColorDisplay::Wheel),
                        _ => {
                            self.error(
                                attr.pos,
                                Code::UnknownOption,
                                "@display takes a colour widget: \"swatch\" or \"wheel\"",
                            );
                            None
                        }
                    }
                }
                "show_if" => found.show_if = self.show_if(attr, args),
                _ => self.error(
                    attr.pos,
                    Code::UnknownName,
                    format!(
                        "no input attribute @{name}; input attributes: min, max, compiled, display, show_if"
                    ),
                ),
            }
        }
        found
    }

    pub(super) fn single_number(&mut self, attr: &Attr, args: &[AttrArg]) -> Option<f64> {
        if let [AttrArg::Value(e)] = args
            && let Some(n) = fold(e).and_then(Lit::as_f64)
        {
            return Some(n);
        }
        self.error(
            attr.pos,
            Code::Syntax,
            format!(
                "@{} takes one number, such as @{}(0)",
                attr.name.text, attr.name.text
            ),
        );
        None
    }

    fn show_if(&mut self, attr: &Attr, args: &[AttrArg]) -> Option<ShowIf> {
        match args {
            [
                AttrArg::Value(Expr {
                    pos,
                    kind: ExprKind::Name(name),
                }),
            ] => Some(ShowIf::Toggle {
                pos: *pos,
                name: name.clone(),
                on: true,
            }),
            [
                AttrArg::Value(Expr {
                    pos,
                    kind:
                        ExprKind::Unary {
                            op: UnOp::Not,
                            operand,
                        },
                }),
            ] => match &operand.kind {
                ExprKind::Name(name) => Some(ShowIf::Toggle {
                    pos: *pos,
                    name: name.clone(),
                    on: false,
                }),
                _ => {
                    self.error(
                        *pos,
                        Code::Syntax,
                        "@show_if(!name) negates a bool input: @show_if(!direction)",
                    );
                    None
                }
            },
            [
                AttrArg::Value(Expr {
                    pos,
                    kind:
                        ExprKind::Binary {
                            op: BinOp::Eq,
                            lhs,
                            rhs,
                        },
                }),
            ] => match (&lhs.kind, &rhs.kind) {
                (ExprKind::Name(enum_name), ExprKind::Name(variant)) => Some(ShowIf::Variant {
                    pos: *pos,
                    enum_name: enum_name.clone(),
                    variants: vec![variant.clone()],
                }),
                _ => {
                    self.error(
                        *pos,
                        Code::Syntax,
                        "@show_if compares an enum input with one of its variants: @show_if(mode == linear); a bool input is @show_if(name) or @show_if(!name)",
                    );
                    None
                }
            },
            // `name: a | b` names a type variable's types, or an enum input's variants.
            [AttrArg::TypeMatch { name, ty }] if self.is_enum_input(&name.text) => {
                let variants = union_names(ty).or_else(|| {
                    self.error(
                        name.pos,
                        Code::Syntax,
                        format!("@show_if({0}: a | b) names variants of {0}", name.text),
                    );
                    None
                })?;
                Some(ShowIf::Variant {
                    pos: name.pos,
                    enum_name: name.text.clone(),
                    variants,
                })
            }
            [AttrArg::TypeMatch { name, ty }] => {
                let types = self.union_types(ty)?;
                Some(ShowIf::Types {
                    pos: name.pos,
                    var: name.text.clone(),
                    types,
                })
            }
            _ => {
                self.error(
                    attr.pos,
                    Code::Syntax,
                    "@show_if takes `enum == variant`, `enum: variant | variant`, `name` or `!name` for a bool, or `T: type | type`",
                );
                None
            }
        }
    }

    /// The attributes of a `let`: its label, whether it's a wireless reroute, and how the
    /// editor draws its node.
    pub(super) fn let_attrs(&mut self, attrs: &[Attr], name: &str) -> LetAttrs {
        let mut found = LetAttrs::default();
        for attr in attrs {
            match attr.name.text.as_str() {
                "label" => match texts(attr).as_deref() {
                    Some([text]) => found.label = Some(text.clone()),
                    _ => self.error(attr.pos, Code::Syntax, "@label takes one string"),
                },
                "wireless" => {
                    found.wireless = true;
                    if let Some(args) = &attr.args {
                        match args.as_slice() {
                            [arg] => found.label = text_of(arg),
                            _ => self.error(attr.pos, Code::Syntax, "@wireless takes one name"),
                        }
                    }
                    found
                        .label
                        .get_or_insert_with(|| names::title(name));
                }
                "hide_unlinked_sockets" => {
                    found.shown.hide_unlinked = self.flag(attr).or(found.shown.hide_unlinked);
                }
                "hide_links" => {
                    found.shown.hide_links = self.flag(attr).or(found.shown.hide_links);
                    found.hide_links_at = Some(attr.pos);
                }
                other => self.error(
                    attr.pos,
                    Code::UnknownName,
                    format!(
                        "no attribute @{other} on a let; use @label, @wireless, @hide_unlinked_sockets or @hide_links"
                    ),
                ),
            }
        }
        found
    }

    /// A switch an attribute turns on, or off when it's written `@name(false)`.
    pub(super) fn flag(&mut self, attr: &Attr) -> Option<bool> {
        match attr.args.as_deref() {
            None => Some(true),
            Some(
                [
                    AttrArg::Value(Expr {
                        kind: ExprKind::Bool(on),
                        ..
                    }),
                ],
            ) => Some(*on),
            Some(_) => {
                self.error(
                    attr.pos,
                    Code::Syntax,
                    format!(
                        "@{0} takes no arguments, or false to show what it hides: @{0}(false)",
                        attr.name.text
                    ),
                );
                None
            }
        }
    }

    /// The attributes of a zone block that state its two nodes: `@label(input = "…", output = "…")`
    /// and `@hide_unlinked_sockets`, which names the nodes it hides the unlinked sockets of (`input`,
    /// `output`, both when it names neither), or is `(false)` to show them all.
    pub(super) fn zone_nodes(&mut self, attrs: &[Attr]) -> Option<[ZoneNode; 2]> {
        let mut nodes = [ZoneNode::default(), ZoneNode::default()];
        let mut stated = false;
        for attr in attrs {
            match attr.name.text.as_str() {
                "label" => {
                    stated = true;
                    for arg in attr.args.as_deref().unwrap_or(&[]) {
                        let side = match arg {
                            AttrArg::Named {
                                name,
                                value:
                                    Expr {
                                        kind: ExprKind::Str(text),
                                        ..
                                    },
                            } if name.text == "input" => Some((0, text.clone())),
                            AttrArg::Named {
                                name,
                                value:
                                    Expr {
                                        kind: ExprKind::Str(text),
                                        ..
                                    },
                            } if name.text == "output" => Some((1, text.clone())),
                            _ => None,
                        };
                        match side {
                            Some((at, text)) => nodes[at].label = Some(text),
                            None => self.error(
                                attr.pos,
                                Code::Syntax,
                                "a zone has two nodes: @label(input = \"…\", output = \"…\")",
                            ),
                        }
                    }
                    if attr.args.is_none() {
                        self.error(
                            attr.pos,
                            Code::Syntax,
                            "a zone has two nodes: @label(input = \"…\", output = \"…\")",
                        );
                    }
                }
                "hide_unlinked_sockets" => {
                    stated = true;
                    let args = attr.args.as_deref().unwrap_or(&[]);
                    let names: Vec<&str> = args
                        .iter()
                        .filter_map(|arg| match arg {
                            AttrArg::Value(Expr {
                                kind: ExprKind::Name(name),
                                ..
                            }) if name == "input" || name == "output" => Some(name.as_str()),
                            _ => None,
                        })
                        .collect();
                    if !names.is_empty() && names.len() == args.len() {
                        for name in names {
                            nodes[usize::from(name == "output")].shown.hide_unlinked = Some(true);
                        }
                    } else if let Some(on) = self.flag(attr) {
                        for node in &mut nodes {
                            node.shown.hide_unlinked = Some(on);
                        }
                    }
                }
                _ => {}
            }
        }
        stated.then_some(nodes)
    }

    /// The `@tint` of a frame, one of the frame tints the editor draws, its `@hide_unlinked_sockets`, and
    /// its `@note`, which is how a frame with no title states one.
    pub(super) fn frame_attrs(
        &mut self,
        attrs: &[Attr],
    ) -> (
        Option<shader_graph::graph::FrameTint>,
        Option<bool>,
        Option<(Pos, String)>,
    ) {
        let mut tint = None;
        let mut hide_unlinked = None;
        let mut note = None;
        for attr in attrs {
            if attr.name.text == "hide_unlinked_sockets" {
                hide_unlinked = self.flag(attr).or(hide_unlinked);
                continue;
            }
            if attr.name.text == "note" {
                match texts(attr).as_deref() {
                    Some([text]) => note = Some((attr.pos, text.clone())),
                    _ => self.error(attr.pos, Code::Syntax, "@note takes one string"),
                }
                continue;
            }
            match (attr.name.text.as_str(), texts(attr).as_deref()) {
                ("tint", Some([name])) => {
                    tint = shader_graph::graph::FrameTint::ALL
                        .iter()
                        .copied()
                        .find(|t| t.id() == name);
                    if tint.is_none() {
                        let choices: Vec<String> = shader_graph::graph::FrameTint::ALL
                            .iter()
                            .map(|t| t.id().to_owned())
                            .collect();
                        let hint = names::hint(name, &choices, "tints");
                        self.error(
                            attr.pos,
                            Code::UnknownOption,
                            format!("no tint \"{name}\"; {hint}"),
                        );
                    }
                }
                ("tint", _) => self.error(
                    attr.pos,
                    Code::Syntax,
                    "@tint takes one colour: @tint(blue)",
                ),
                (other, _) => self.error(
                    attr.pos,
                    Code::UnknownName,
                    format!("no attribute @{other} on a frame; use @tint, @note or @hide_unlinked_sockets"),
                ),
            }
        }
        (tint, hide_unlinked, note)
    }

    /// A union of WGSL types, as `f32 | vec2f`; a type is named by its id.
    /// Whether `name` is an enum input of the group, which isn't a bool's.
    fn is_enum_input(&self, name: &str) -> bool {
        self.lookup(name)
            .and_then(|b| b.variants.as_ref())
            .is_some_and(|owner| !super::interface::is_toggle(&owner.variants))
    }

    pub(super) fn union_types(&mut self, ty: &crate::ast::Type) -> Option<Vec<WgslType>> {
        let members: Vec<&crate::ast::Type> = match &ty.kind {
            TypeKind::Union(members) => members.iter().collect(),
            _ => vec![ty],
        };
        members
            .into_iter()
            .map(|member| self.value_type(member))
            .collect()
    }
}

/// The names a union of plain names lists, `None` when one of them is another type.
fn union_names(ty: &crate::ast::Type) -> Option<Vec<String>> {
    let members = match &ty.kind {
        TypeKind::Union(members) => members.as_slice(),
        _ => std::slice::from_ref(ty),
    };
    members
        .iter()
        .map(|member| match &member.kind {
            TypeKind::Named(name) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

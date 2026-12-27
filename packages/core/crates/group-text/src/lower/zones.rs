//! Zones: `repeat`, `passes` and `simulate` blocks, lowered through the builder's
//! zone calls. The block's state items are declared as the builder's items are
//! made; each assignment rebinds its name from that line on, and the block's
//! final values are bound to the same names after it.

use std::collections::BTreeMap;

use group_builder::{OpenZone, Operand, Ref, RepeatItem, Size};
use shader_graph::passes::TextureFormat;
use shader_graph::types::{BufferMode, HandleType, InputValue, ScalarValue, WgslType};
use shader_graph::zones::{
    DEFAULT_MAX_ITERATIONS, DEFAULT_WORKGROUP, MAX_ITERATIONS, MAX_PASS_ITERATIONS, TEXEL_HANDLE,
    TEXELS_PER_WORKGROUP, TEXELS_SETTING, UV_HANDLE, WORKGROUP_SETTING, WORKGROUP_SIZES, ZoneKind,
    check_compute_settings,
};

use super::{Lowerer, Role, Val, names};
use crate::ast::{
    Arg, Attr, AttrArg, Expr, ExprKind, Ident, Pos, Stmt, StmtKind, Zone, ZoneKind as Kind,
};
use crate::error::Code;

/// A state item as the block declares it: its type, and its initial value, which
/// is `None` for a texture that starts transparent black.
struct Prepared {
    ty: HandleType,
    initial: Option<Operand>,
}

/// A buffer item's attributes apart from the ones any item has.
pub(super) fn buffer_attrs(attrs: &[Attr], buffer: bool) -> (Vec<Attr>, Vec<Attr>) {
    attrs
        .iter()
        .cloned()
        .partition(|a| !(buffer && matches!(a.name.text.as_str(), "mode" | "length")))
}

/// A compute zone's attributes as written, each with its attribute's position.
#[derive(Default)]
pub(super) struct ComputeAttrs {
    workgroup: Option<(Pos, [u32; 2])>,
    texels: Option<(Pos, [u32; 2])>,
    pub(super) domain: Option<(Pos, String)>,
    /// `@domain(px(…))`: texels of the zone's own.
    pub(super) domain_size: Option<(Pos, Expr)>,
}

impl Lowerer<'_> {
    /// The cap `@max_iterations(n)` states, where the zone has one.
    fn max_iterations(&mut self, kind: ZoneKind, attr: &Attr) -> Option<u32> {
        if kind != ZoneKind::Repeat {
            let message = match kind {
                ZoneKind::Passes => format!(
                    "@max_iterations is for repeat zones: a passes zone always runs at most {MAX_PASS_ITERATIONS} times"
                ),
                _ => "@max_iterations is for repeat zones".to_owned(),
            };
            self.error(attr.pos, Code::Unsupported, message);
            return None;
        }
        let args = attr.args.as_deref().unwrap_or(&[]);
        let n = self.single_number(attr, args)?;
        if n.fract() != 0.0 || !(0.0..=f64::from(MAX_ITERATIONS)).contains(&n) {
            self.error(
                attr.pos,
                Code::Type,
                format!("@max_iterations takes a whole number from 0 to {MAX_ITERATIONS}"),
            );
            return None;
        }
        Some(n as u32)
    }

    /// Refuses a count written out that the zone would silently cut.
    fn check_count(&mut self, kind: ZoneKind, pos: Pos, count: &InputValue, max: Option<u32>) {
        let InputValue::Scalar(ScalarValue::Num(count)) = *count else {
            return;
        };
        let message = match kind {
            ZoneKind::Repeat if max.is_none() && count > f64::from(DEFAULT_MAX_ITERATIONS) => {
                format!(
                    "repeat {count} is over the zone's maximum of {DEFAULT_MAX_ITERATIONS} iterations; write @max_iterations({count}) before repeat"
                )
            }
            ZoneKind::Passes if count > f64::from(MAX_PASS_ITERATIONS) => {
                format!("passes runs at most {MAX_PASS_ITERATIONS} times, not {count}")
            }
            _ => return,
        };
        self.error(pos, Code::Type, message);
    }

    pub(super) fn zone(&mut self, stmt: &Stmt, zone: &Zone) {
        let kind = match zone.kind {
            Kind::Repeat => ZoneKind::Repeat,
            Kind::Passes => ZoneKind::Passes,
            Kind::Simulate => ZoneKind::Simulation,
            Kind::Compute => return self.compute_zone(stmt, zone),
        };
        let mut unroll = None;
        let mut max = None;
        for attr in &stmt.attrs {
            if attr.name.text == "unroll" && attr.args.is_none() {
                unroll = Some(attr.pos);
            } else if attr.name.text == "max_iterations" {
                max = self.max_iterations(kind, attr);
            } else if matches!(attr.name.text.as_str(), "label" | "hide_unlinked_sockets") {
                // Stated with the zone's nodes, below.
            } else {
                self.error(
                    attr.pos,
                    Code::Unsupported,
                    format!("@{} on a zone isn't implemented yet", attr.name.text),
                );
            }
        }
        let Some(clock) = zone.clock.as_ref() else {
            self.error(stmt.pos, Code::Syntax, "a zone names its clock: `as i`");
            return;
        };
        let count = match (kind, zone.count.as_ref()) {
            (ZoneKind::Simulation, _) => None,
            (_, Some(count)) => Some(
                self.operand_as(count, Some(WgslType::I32))
                    .unwrap_or(Operand::Ref(Ref::INVALID)),
            ),
            (_, None) => Some(Operand::Ref(Ref::INVALID)),
        };
        // Initial values are made before the zone starts, as the builder makes them,
        // and they read the names outside the block.
        let mut prepared = Vec::new();
        for item in &zone.body {
            if let StmtKind::State { ty, init, .. } = &item.kind {
                prepared.push(self.prepare_state(kind, ty, init.as_ref()));
            }
        }
        if let (Some(written), Some(Operand::Value(value) | Operand::Stated(value, _))) =
            (zone.count.as_ref(), count.as_ref())
        {
            self.check_count(kind, written.pos, value, max);
        }
        let zone_id = self.zone_ids;
        self.zone_ids += 1;
        let outer_scope = std::mem::replace(&mut self.scope, self.bindings.len());
        let base = self.bindings.len();
        self.zones.push(zone_id);

        let mut open = self.record(stmt.pos, |g| g.start_zone(kind, count));
        if let Some([input, output]) = self.zone_nodes(&stmt.attrs) {
            self.g.show_zone(&open, input, output);
        }
        if let Some(max) = max {
            self.record(stmt.pos, |g| g.cap_zone(&open, max));
        }
        if let Some(at) = unroll {
            if kind == ZoneKind::Repeat {
                self.record(stmt.pos, |g| g.unroll_zone(&open));
            } else {
                self.error(
                    at,
                    Code::Unsupported,
                    "@unroll is for repeat zones: a passes or simulate zone steps once per pass or frame, so its body can't be unrolled",
                );
            }
        }
        self.bind(
            &clock.text,
            clock.pos,
            Val::Op(Operand::Ref(open.iteration())),
            None,
        );

        // Each state: its name, its label (what the builder keys it by), and its binding.
        let mut states: Vec<(Ident, String, usize)> = Vec::new();
        let mut prepared = prepared.into_iter();
        for item in &zone.body {
            match &item.kind {
                StmtKind::State { name, .. } => {
                    let Some(prepared) = prepared.next() else {
                        continue;
                    };
                    if let Some(label) = self.zone_state(&mut open, zone_id, item, name, prepared) {
                        states.push((name.clone(), label, self.bindings.len() - 1));
                    }
                }
                _ => self.statement(item),
            }
        }

        // Each state's value at the end: its binding's, which assignments rebind.
        let mut next = Vec::new();
        for (name, label, binding) in &states {
            if !self.bindings[*binding].assigned {
                continue;
            }
            let val = self.bindings[*binding].val.clone();
            let operand = self.operand(val, name.pos);
            next.push((label.clone(), operand.unwrap_or(Operand::Ref(Ref::INVALID))));
        }
        let labels: Vec<String> = states.iter().map(|(_, label, _)| label.clone()).collect();
        let results = self.record(stmt.pos, |g| {
            let closed = g.close_zone(open, next);
            labels
                .iter()
                .map(|label| closed.get(label))
                .collect::<Vec<Ref>>()
        });

        self.bindings.truncate(base);
        self.scope = outer_scope;
        self.zones.pop();
        for ((name, _, _), result) in states.iter().zip(results) {
            self.bind_as(
                &name.text,
                name.pos,
                Val::Op(Operand::Ref(result)),
                None,
                Role::Result,
            );
        }
    }

    /// The type and initial value of a state item, lowered outside its block.
    fn prepare_state(
        &mut self,
        kind: ZoneKind,
        ty: &crate::ast::Type,
        init: Option<&Expr>,
    ) -> Prepared {
        let mut handle = self
            .handle_type(ty)
            .unwrap_or(HandleType::from(WgslType::F32));
        if kind == ZoneKind::Repeat && handle.fixed().is_some_and(WgslType::is_buffer) {
            self.error(ty.pos, Code::Type, "a repeat zone's item can't be a buffer");
            handle = HandleType::from(WgslType::F32);
        }
        let fixed = match &handle {
            HandleType::Fixed(fixed) => Some(*fixed),
            _ => None,
        };
        // Without an initial value the item's input is left unlinked, which reads as the type's default.
        let initial = init.map(|init| {
            self.operand_as(init, fixed)
                .unwrap_or(Operand::Ref(Ref::INVALID))
        });
        Prepared {
            ty: handle,
            initial,
        }
    }

    /// Declares one state item of the open zone, and binds its name to its value at the start of an iteration.
    fn zone_state(
        &mut self,
        open: &mut OpenZone,
        zone_id: usize,
        item: &Stmt,
        name: &Ident,
        prepared: Prepared,
    ) -> Option<String> {
        let texture = prepared.ty == HandleType::from(WgslType::Texture);
        let buffer = prepared.ty.fixed().is_some_and(WgslType::is_buffer);
        let (plain, own) = buffer_attrs(&item.attrs, buffer);
        let (mode, length) = self.buffer_item_attrs(&own);
        if mode.is_some() {
            self.error(
                item.pos,
                Code::Type,
                "@mode is for a compute zone's buffer: a state's is copied into",
            );
        }
        let (format, size, label) = self.item_attrs(&plain, texture);
        let label = label.unwrap_or_else(|| name.text.clone());
        let mut repeat_item = match prepared.initial {
            Some(initial) => RepeatItem::new(label.clone(), prepared.ty.clone(), initial),
            None => RepeatItem::unlinked(label.clone(), prepared.ty.clone()),
        };
        if let Some(format) = format {
            repeat_item = repeat_item.format(format);
        }
        if let Some(size) = size {
            repeat_item = repeat_item.size(size);
        }
        if let Some(length) = length {
            repeat_item = repeat_item.length(length);
        }
        let value = self.record(name.pos, |g| g.zone_item(open, repeat_item));
        self.bind_as(
            &name.text,
            name.pos,
            Val::Op(Operand::Ref(value)),
            None,
            Role::State(zone_id),
        );
        Some(label)
    }

    /// The `@label`, `@format` and `@size` of a state item. The label is the
    /// state's name unless one is given, as a name can't hold capitals or spaces.
    /// `@format` and `@size` are for a texture item.
    pub(super) fn item_attrs(
        &mut self,
        attrs: &[Attr],
        texture: bool,
    ) -> (Option<TextureFormat>, Option<Size>, Option<String>) {
        let mut format = None;
        let mut size = None;
        let mut label = None;
        for attr in attrs {
            let args = attr.args.as_deref().unwrap_or(&[]);
            match (attr.name.text.as_str(), args) {
                (
                    "label",
                    [
                        AttrArg::Value(Expr {
                            kind: ExprKind::Str(text),
                            ..
                        }),
                    ],
                ) => {
                    label = Some(text.clone());
                }
                ("label", _) => self.error(attr.pos, Code::Syntax, "@label takes one string"),
                (
                    "format",
                    [
                        AttrArg::Value(Expr {
                            kind: ExprKind::Name(id),
                            ..
                        }),
                    ],
                ) => {
                    if !texture {
                        self.error(attr.pos, Code::Type, "@format is for a texture item");
                        continue;
                    }
                    match TextureFormat::from_id(id) {
                        Some(found) => format = Some(found),
                        None => {
                            let choices: Vec<String> = TextureFormat::ALL
                                .iter()
                                .map(|f| f.id().to_owned())
                                .collect();
                            let hint = names::hint(id, &choices, "formats");
                            self.fail(
                                attr.pos,
                                Code::UnknownOption,
                                format!("no texture format \"{id}\""),
                                hint,
                            );
                        }
                    }
                }
                ("size", [AttrArg::Value(expr)]) => {
                    if !texture {
                        self.error(attr.pos, Code::Type, "@size is for a texture item");
                        continue;
                    }
                    size = self.item_size(expr);
                }
                ("format" | "size", _) => self.error(
                    attr.pos,
                    Code::Syntax,
                    format!(
                        "@{} takes one value, such as @{}(…)",
                        attr.name.text, attr.name.text
                    ),
                ),
                (other, _) => self.error(
                    attr.pos,
                    Code::UnknownName,
                    format!("no attribute @{other} on a state; use @format or @size"),
                ),
            }
        }
        (format, size, label)
    }

    /// A compute zone: its items are the textures its dispatch writes, one texel per
    /// invocation, each assigned in the block. `as` names its Compute Input, whose
    /// `texel` and `uv` read as the invocation's.
    fn compute_zone(&mut self, stmt: &Stmt, zone: &Zone) {
        let attrs = self.compute_attrs(&stmt.attrs);
        let sizes = self.compute_sizes(&attrs);
        // The header's size is made ahead of the zone, where printed text makes it.
        let domain_size = attrs
            .domain_size
            .as_ref()
            .and_then(|(pos, size)| Some((*pos, self.domain_size(size)?)));
        let zone_id = self.zone_ids;
        self.zone_ids += 1;
        let outer_scope = std::mem::replace(&mut self.scope, self.bindings.len());
        let base = self.bindings.len();
        self.zones.push(zone_id);

        let mut open = self.record(stmt.pos, |g| g.start_zone(ZoneKind::Compute, None));
        if let Some([input, output]) = self.zone_nodes(&stmt.attrs) {
            self.g.show_zone(&open, input, output);
        }
        if let Some(clock) = &zone.clock {
            let texel = self.record(clock.pos, |g| g.compute_input(&open, TEXEL_HANDLE));
            let uv = self.record(clock.pos, |g| g.compute_input(&open, UV_HANDLE));
            let items = vec![(TEXEL_HANDLE.to_owned(), texel), (UV_HANDLE.to_owned(), uv)];
            let val = Val::Items {
                node: "compute-input".to_owned(),
                items,
            };
            self.bind(&clock.text, clock.pos, val, None);
        }

        let mut states: Vec<(Ident, String, usize)> = Vec::new();
        for item in &zone.body {
            match &item.kind {
                StmtKind::State { name, ty, init } => {
                    if let Some(init) = init {
                        self.error(
                            init.pos,
                            Code::Syntax,
                            "a compute item takes no initial value: the block writes each texel, as `name = …`",
                        );
                    }
                    let Some(handle) = self.handle_type(ty) else {
                        continue;
                    };
                    let fixed = handle.fixed();
                    let buffer = fixed.is_some_and(WgslType::is_buffer);
                    if !buffer && fixed.is_some_and(WgslType::is_resource) {
                        self.error(
                            item.pos,
                            Code::Type,
                            "a compute item is one texel's value, a number or a vector, or a buffer of them",
                        );
                        continue;
                    }
                    let (plain, own) = buffer_attrs(&item.attrs, buffer);
                    let (mode, length) = self.buffer_item_attrs(&own);
                    let (format, size, label) = self.item_attrs(&plain, !buffer);
                    let label = label.unwrap_or_else(|| name.text.clone());
                    let mut repeat_item = RepeatItem::unlinked(label.clone(), handle);
                    if let Some(format) = format {
                        repeat_item = repeat_item.format(format);
                    }
                    if let Some(size) = size {
                        repeat_item = repeat_item.size(size);
                    }
                    if let Some(mode) = mode {
                        repeat_item = repeat_item.mode(mode);
                    }
                    if let Some(length) = length {
                        repeat_item = repeat_item.length(length);
                    }
                    self.record(name.pos, |g| g.compute_item(&mut open, repeat_item));
                    let role = if buffer {
                        Role::Element(zone_id)
                    } else {
                        Role::Texel(zone_id)
                    };
                    self.bind_as(
                        &name.text,
                        name.pos,
                        Val::Op(Operand::Ref(Ref::INVALID)),
                        None,
                        role,
                    );
                    states.push((name.clone(), label, self.bindings.len() - 1));
                }
                _ => self.statement(item),
            }
        }

        let labels: Vec<String> = states.iter().map(|(_, label, _)| label.clone()).collect();
        if states.is_empty() {
            self.error(
                stmt.pos,
                Code::Syntax,
                "a compute zone writes at least one item: declare one with `state`",
            );
        }
        // `@domain` names an item as the block does, and the builder takes its label.
        let domain = match &attrs.domain {
            Some((pos, item)) => match states.iter().find(|(name, _, _)| name.text == *item) {
                Some((_, label, _)) => Some(label.clone()),
                None => {
                    let choices: Vec<String> = states
                        .iter()
                        .map(|(name, _, _)| name.text.clone())
                        .collect();
                    let hint = names::hint(item, &choices, "items");
                    self.fail(
                        *pos,
                        Code::UnknownName,
                        format!("no item \"{item}\" in this compute zone"),
                        hint,
                    );
                    None
                }
            },
            None => None,
        };
        if let Some((workgroup, texels)) = &sizes {
            self.record(stmt.pos, |g| {
                g.compute_settings(&open, workgroup, texels, domain.as_deref())
            });
        }
        if let Some((pos, size)) = domain_size {
            self.record(pos, |g| g.compute_domain_size(&open, size));
        }

        // Each item's value is the last one the block gives it.
        let mut next = Vec::new();
        for (name, label, binding) in &states {
            if !self.bindings[*binding].assigned {
                self.error(
                    name.pos,
                    Code::Syntax,
                    format!(
                        "\"{0}\" is never given a value: the block writes each item, as `{0} = …`",
                        name.text
                    ),
                );
                continue;
            }
            let val = self.bindings[*binding].val.clone();
            let operand = self.operand(val, name.pos);
            next.push((label.clone(), operand.unwrap_or(Operand::Ref(Ref::INVALID))));
            if let Some(at) = self.element_indices.iter().rposition(|(b, _)| b == binding) {
                let (_, index) = self.element_indices.remove(at);
                if matches!(self.bindings[*binding].role, Role::Element(_)) {
                    self.record(name.pos, |g| g.buffer_index(&open, label, index));
                } else {
                    self.record(name.pos, |g| g.texture_position(&open, label, index));
                }
            }
        }
        let results = self.record(stmt.pos, |g| {
            let closed = g.close_zone(open, next);
            labels
                .iter()
                .map(|label| closed.get(label))
                .collect::<Vec<Ref>>()
        });

        self.bindings.truncate(base);
        self.scope = outer_scope;
        self.zones.pop();
        for ((name, _, _), result) in states.iter().zip(results) {
            self.bind_as(
                &name.text,
                name.pos,
                Val::Op(Operand::Ref(result)),
                None,
                Role::Result,
            );
        }
    }

    pub(super) fn compute_attrs(&mut self, attrs: &[Attr]) -> ComputeAttrs {
        let mut found = ComputeAttrs::default();
        for attr in attrs {
            let args = attr.args.as_deref().unwrap_or(&[]);
            let name = attr.name.text.as_str();
            match (name, args) {
                ("workgroup" | "texels", [AttrArg::Value(x), AttrArg::Value(y)]) => {
                    let (Some(w), Some(h)) = (self.whole_number(x), self.whole_number(y)) else {
                        continue;
                    };
                    if name == "workgroup" {
                        found.workgroup = Some((attr.pos, [w, h]));
                    } else {
                        found.texels = Some((attr.pos, [w, h]));
                    }
                }
                (
                    "domain",
                    [
                        AttrArg::Value(Expr {
                            kind: ExprKind::Name(item),
                            ..
                        }),
                    ],
                ) => {
                    found.domain = Some((attr.pos, item.clone()));
                }
                (
                    "domain",
                    [
                        AttrArg::Value(
                            expr @ Expr {
                                kind: ExprKind::Call { callee, .. },
                                ..
                            },
                        ),
                    ],
                ) if callee.text == "px" => {
                    found.domain_size = Some((attr.pos, expr.clone()));
                }
                ("label" | "hide_unlinked_sockets", _) => {}
                ("workgroup" | "texels", _) => self.error(
                    attr.pos,
                    Code::Syntax,
                    format!("@{name} takes two whole numbers, such as @{name}(8, 8)"),
                ),
                ("domain", _) => self.error(
                    attr.pos,
                    Code::Syntax,
                    "@domain takes a texture item's name or a size, such as @domain(vectors) or @domain(px(256, 256))",
                ),
                (other, _) => self.fail(
                    attr.pos,
                    Code::UnknownName,
                    format!("no attribute @{other} on a compute zone"),
                    "use @workgroup, @texels, @domain, @label or @hide_unlinked_sockets".to_owned(),
                ),
            }
        }
        found
    }

    /// The `@mode` and `@length` of a buffer item.
    pub(super) fn buffer_item_attrs(
        &mut self,
        attrs: &[Attr],
    ) -> (Option<BufferMode>, Option<Operand>) {
        let mut mode = None;
        let mut length = None;
        for attr in attrs {
            match (attr.name.text.as_str(), attr.args.as_deref().unwrap_or(&[])) {
                (
                    "mode",
                    [
                        AttrArg::Value(Expr {
                            kind: ExprKind::Name(id),
                            ..
                        }),
                    ],
                ) => match BufferMode::ALL.into_iter().find(|m| m.id() == id) {
                    Some(found) => mode = Some(found),
                    None => {
                        let choices: Vec<String> =
                            BufferMode::ALL.iter().map(|m| m.id().to_owned()).collect();
                        let hint = names::hint(id, &choices, "modes");
                        self.fail(
                            attr.pos,
                            Code::UnknownOption,
                            format!("no buffer mode \"{id}\""),
                            hint,
                        );
                    }
                },
                ("length", [AttrArg::Value(expr)]) => {
                    length = self.operand_as(expr, Some(WgslType::I32));
                }
                (name, _) => self.error(
                    attr.pos,
                    Code::Syntax,
                    format!("@{name} takes one value, such as @mode(add) or @length(256)"),
                ),
            }
        }
        (mode, length)
    }

    /// `px(w, h)` or `px(v)` as the vec2i a dispatch covers.
    pub(super) fn domain_size(&mut self, e: &Expr) -> Option<Operand> {
        let ExprKind::Call { callee, args, .. } = &e.kind else {
            return None;
        };
        match args.as_slice() {
            [Arg { name: None, value }] => self.operand_as(value, Some(WgslType::Vec2i)),
            [w @ Arg { name: None, .. }, h @ Arg { name: None, .. }] => {
                let vector = Expr {
                    pos: e.pos,
                    kind: ExprKind::Call {
                        callee: Ident {
                            pos: callee.pos,
                            text: "vec2i".to_owned(),
                        },
                        type_args: Vec::new(),
                        args: vec![w.clone(), h.clone()],
                    },
                };
                self.operand_as(&vector, Some(WgslType::Vec2i))
            }
            _ => {
                self.error(e.pos, Code::Syntax, "a domain is px(w, h) or px(v)");
                None
            }
        }
    }

    fn whole_number(&mut self, e: &Expr) -> Option<u32> {
        if let ExprKind::Number(text) = &e.kind
            && let Ok(n) = text.parse::<u32>()
        {
            return Some(n);
        }
        self.error(
            e.pos,
            Code::Syntax,
            "a compute zone's size is whole numbers, such as 8",
        );
        None
    }

    /// The workgroup and the texels it covers as the model's settings, or `None` when
    /// either is refused: texels are the workgroup's size unless given. Each refusal
    /// is the model's reason, at its attribute.
    pub(super) fn compute_sizes(&mut self, attrs: &ComputeAttrs) -> Option<(String, String)> {
        let mut valid = true;
        let workgroup = match attrs.workgroup {
            Some((pos, [w, h])) => {
                let value = format!("{w}x{h}");
                let settings = BTreeMap::from([(WORKGROUP_SETTING.to_owned(), value.clone())]);
                if let Err(reason) = check_compute_settings(&settings, &[]) {
                    let choices: Vec<&str> = WORKGROUP_SIZES.iter().map(|(v, _)| *v).collect();
                    self.fail(
                        pos,
                        Code::UnknownOption,
                        reason,
                        format!("workgroup sizes: {}", choices.join(", ")),
                    );
                    valid = false;
                }
                value
            }
            None => DEFAULT_WORKGROUP.to_owned(),
        };
        let texels = match attrs.texels {
            Some((pos, [w, h])) => {
                let value = format!("{w}x{h}");
                if valid {
                    let settings = BTreeMap::from([
                        (WORKGROUP_SETTING.to_owned(), workgroup.clone()),
                        (TEXELS_SETTING.to_owned(), value.clone()),
                    ]);
                    if let Err(reason) = check_compute_settings(&settings, &[]) {
                        let choices: Vec<&str> =
                            TEXELS_PER_WORKGROUP.iter().map(|(v, _)| *v).collect();
                        let hint = if choices.contains(&value.as_str()) {
                            String::new()
                        } else {
                            format!("texel counts: {}", choices.join(", "))
                        };
                        self.fail(pos, Code::UnknownOption, reason, hint);
                        valid = false;
                    }
                }
                value
            }
            None => workgroup.clone(),
        };
        valid.then_some((workgroup, texels))
    }

    /// `px(w, h)`, `px(v)`, `scale(s)` or `scale(s, like = tex)`.
    fn item_size(&mut self, e: &Expr) -> Option<Size> {
        let ExprKind::Call { callee, args, .. } = &e.kind else {
            self.error(
                e.pos,
                Code::Syntax,
                "a size is px(w, h), px(v), scale(s) or scale(s, like = tex)",
            );
            return None;
        };
        match (callee.text.as_str(), args.as_slice()) {
            ("px", [Arg { name: None, value }]) => self.operand_of_expr(value).map(Size::Pixels),
            (
                "px",
                [
                    Arg {
                        name: None,
                        value: w,
                    },
                    Arg {
                        name: None,
                        value: h,
                    },
                ],
            ) => {
                let vector = Expr {
                    pos: e.pos,
                    kind: ExprKind::Call {
                        callee: Ident {
                            pos: callee.pos,
                            text: "vec2f".to_owned(),
                        },
                        type_args: Vec::new(),
                        args: vec![
                            Arg {
                                name: None,
                                value: w.clone(),
                            },
                            Arg {
                                name: None,
                                value: h.clone(),
                            },
                        ],
                    },
                };
                self.operand_of_expr(&vector).map(Size::Pixels)
            }
            ("scale", [first, rest @ ..]) if first.name.is_none() => {
                let scale = self.operand_as(&first.value, Some(WgslType::F32))?;
                let like = match rest {
                    [] => None,
                    [
                        Arg {
                            name: Some(key),
                            value,
                        },
                    ] if key.text == "like" => Some(self.operand_of_expr(value)?),
                    _ => {
                        self.error(
                            e.pos,
                            Code::Syntax,
                            "scale takes a scale, and optionally like = texture",
                        );
                        return None;
                    }
                };
                Some(Size::Scale { scale, like })
            }
            _ => {
                self.error(
                    e.pos,
                    Code::Syntax,
                    "a size is px(w, h), px(v), scale(s) or scale(s, like = tex)",
                );
                None
            }
        }
    }
}

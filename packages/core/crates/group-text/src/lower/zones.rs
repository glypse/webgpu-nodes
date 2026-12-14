//! Zones: `repeat`, `passes` and `simulate` blocks, lowered through the builder's
//! zone calls. The block's state items are declared as the builder's items are
//! made; each assignment rebinds its name from that line on, and the block's
//! final values are bound to the same names after it.

use group_builder::{OpenZone, Operand, Ref, RepeatItem, Size};
use shader_graph::passes::TextureFormat;
use shader_graph::types::{HandleType, WgslType};
use shader_graph::zones::ZoneKind;

use super::{Lowerer, Role, Val, names};
use crate::ast::{Arg, AttrArg, Expr, ExprKind, Ident, Stmt, StmtKind, Zone, ZoneKind as Kind};
use crate::error::Code;

/// A state item as the block declares it: its type, and its initial value, which
/// is `None` for a texture that starts transparent black.
struct Prepared {
    ty: HandleType,
    initial: Option<Operand>,
}

impl Lowerer<'_> {
    pub(super) fn zone(&mut self, stmt: &Stmt, zone: &Zone) {
        let mut unroll = None;
        for attr in &stmt.attrs {
            if attr.name.text == "unroll" && attr.args.is_none() {
                unroll = Some(attr.pos);
            } else {
                self.error(
                    attr.pos,
                    Code::Unsupported,
                    format!("@{} on a zone isn't implemented yet", attr.name.text),
                );
            }
        }
        let kind = match zone.kind {
            Kind::Repeat => ZoneKind::Repeat,
            Kind::Passes => ZoneKind::Passes,
            Kind::Simulate => ZoneKind::Simulation,
            Kind::Compute => {
                self.error(
                    stmt.pos,
                    Code::Unsupported,
                    "compute zones aren't implemented yet",
                );
                return;
            }
        };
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
            if let StmtKind::State { name, ty, init } = &item.kind {
                prepared.push(self.prepare_state(&name.text, item.pos, ty, init.as_ref()));
            }
        }
        let zone_id = self.zone_ids;
        self.zone_ids += 1;
        let outer_scope = std::mem::replace(&mut self.scope, self.bindings.len());
        let base = self.bindings.len();
        self.zones.push(zone_id);

        let mut open = self.record(stmt.pos, |g| g.start_zone(kind, count));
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
        name: &str,
        pos: crate::ast::Pos,
        ty: &crate::ast::Type,
        init: Option<&Expr>,
    ) -> Prepared {
        let handle = self
            .handle_type(ty)
            .unwrap_or(HandleType::from(WgslType::F32));
        let fixed = match &handle {
            HandleType::Fixed(fixed) => Some(*fixed),
            _ => None,
        };
        let initial = match (init, fixed) {
            (Some(init), _) => Some(
                self.operand_as(init, fixed)
                    .unwrap_or(Operand::Ref(Ref::INVALID)),
            ),
            (None, Some(WgslType::Texture)) => None,
            (None, _) => {
                self.error(
                    pos,
                    Code::Syntax,
                    format!(
                        "state {name} has no initial value; write `state {name}: … = initial` (only a texture may leave it out)"
                    ),
                );
                Some(Operand::Ref(Ref::INVALID))
            }
        };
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
        let (format, size, label) = self.item_attrs(&item.attrs, &prepared.ty);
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
    fn item_attrs(
        &mut self,
        attrs: &[crate::ast::Attr],
        ty: &HandleType,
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
                    if *ty != HandleType::from(WgslType::Texture) {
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
                    if *ty != HandleType::from(WgslType::Texture) {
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

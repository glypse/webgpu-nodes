//! The expressions that make a node with outputs of their own: `render`, which
//! draws its outputs into textures, and `wgsl(…)`, a Custom WGSL node.

use group_builder::{CustomCompute, CustomWgsl, Operand, Ref, RenderItem, RenderOptions};
use shader_graph::nodes::DEFAULT_RENDER_FORMAT;
use shader_graph::passes::TextureFormat;
use shader_graph::types::WgslType;

use super::literal::fold;
use super::nodes::value_of;
use super::zones::buffer_attrs;
use super::{Lowerer, Val, names};
use crate::ast::{Arg, Attr, AttrArg, Expr, ExprKind, Param, Pos, Stmt, StmtKind};
use crate::error::Code;

impl Lowerer<'_> {
    /// `render @size(…) [@mips] { out name [: T] = value; @format(f) out … }`: a
    /// Render Texture, whose outputs are read by name.
    pub(super) fn render(
        &mut self,
        pos: Pos,
        attrs: &[Attr],
        body: &[Stmt],
        label: Option<&str>,
    ) -> Option<Val> {
        if label.is_some() {
            return self.not_yet(pos, "a label on a render");
        }
        let mut options = RenderOptions::default();
        let mut failed = false;
        for attr in attrs {
            match (attr.name.text.as_str(), attr.args.as_deref()) {
                ("size", Some([AttrArg::Value(size)])) => match self.render_size(size) {
                    Some(sizing) => {
                        options.pixels = sizing.pixels;
                        options.scale = sizing.scale;
                        options.like = sizing.like;
                    }
                    None => failed = true,
                },
                ("mips", None) => options.mips = true,
                ("size", _) => {
                    self.error(
                        attr.pos,
                        Code::Syntax,
                        "@size takes one size: @size(px(w, h)) or @size(scale(s, like = tex))",
                    );
                    failed = true;
                }
                ("mips", Some(_)) => {
                    self.error(attr.pos, Code::Syntax, "@mips takes no arguments");
                    failed = true;
                }
                (other, _) => {
                    self.error(
                        attr.pos,
                        Code::UnknownName,
                        format!("no attribute @{other} on a render; use @size or @mips"),
                    );
                    failed = true;
                }
            }
        }
        let mut items: Vec<(String, String, WgslType, TextureFormat, Operand)> = Vec::new();
        for stmt in body {
            let StmtKind::Output(output) = &stmt.kind else {
                self.error(
                    stmt.pos,
                    Code::Unsupported,
                    "a render's body is its outputs: `out name = value`",
                );
                failed = true;
                continue;
            };
            let key = output.name.text.clone();
            if items.iter().any(|(n, ..)| *n == key) {
                self.error(
                    output.name.pos,
                    Code::Reassign,
                    format!("output \"{key}\" is declared twice"),
                );
                failed = true;
                continue;
            }
            let label = output.label.clone().unwrap_or_else(|| key.clone());
            let ty = match &output.ty {
                Some(ty) => match self.value_type(ty) {
                    Some(ty) => ty,
                    None => {
                        failed = true;
                        continue;
                    }
                },
                None => WgslType::Vec4f,
            };
            let format = match self.item_format(&stmt.attrs) {
                Some(format) => format,
                None => {
                    failed = true;
                    continue;
                }
            };
            let Some(value_expr) = &output.value else {
                self.error(
                    output.name.pos,
                    Code::Syntax,
                    format!(
                        "a render's output takes its value on the declaring line: `out {} = …`",
                        output.name.text
                    ),
                );
                failed = true;
                continue;
            };
            let value = match &output.ty {
                Some(_) => self.operand_as(value_expr, Some(ty)),
                None => self.operand_of_expr(value_expr),
            };
            match value {
                Some(value) => items.push((key, label, ty, format, value)),
                None => failed = true,
            }
        }
        if items.is_empty() && !failed {
            self.error(
                pos,
                Code::Syntax,
                "a render has at least one output: `out color = …`",
            );
            return None;
        }
        if failed {
            return None;
        }
        let names: Vec<String> = items.iter().map(|(n, ..)| n.clone()).collect();
        let labels: Vec<String> = items.iter().map(|(_, l, ..)| l.clone()).collect();
        let refs: Vec<Ref> = self.record(pos, move |g| {
            let drawn: Vec<RenderItem> = items
                .into_iter()
                .map(|(_, label, ty, format, value)| {
                    RenderItem::new(label, value).ty(ty).format(format)
                })
                .collect();
            let rendered = g.render_texture(drawn, options);
            labels.iter().map(|l| rendered.get(l)).collect()
        });
        Some(Val::Items {
            node: "render".to_owned(),
            items: names.into_iter().zip(refs).collect(),
        })
    }

    /// The `@format` of a render's output, the default when it has none.
    fn item_format(&mut self, attrs: &[Attr]) -> Option<TextureFormat> {
        let mut format = DEFAULT_RENDER_FORMAT;
        for attr in attrs {
            match (attr.name.text.as_str(), attr.args.as_deref()) {
                (
                    "format",
                    Some(
                        [
                            AttrArg::Value(Expr {
                                kind: ExprKind::Name(id),
                                ..
                            }),
                        ],
                    ),
                ) => match TextureFormat::from_id(id) {
                    Some(found) => format = found,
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
                        return None;
                    }
                },
                ("format", _) => {
                    self.error(
                        attr.pos,
                        Code::Syntax,
                        "@format takes one format, such as @format(r32float)",
                    );
                    return None;
                }
                (other, _) => {
                    self.error(
                        attr.pos,
                        Code::UnknownName,
                        format!("no attribute @{other} on a render's output; use @format"),
                    );
                    return None;
                }
            }
        }
        Some(format)
    }

    /// `px(w, h)`, `px(v)`, or `scale(s)` with `like = tex`; `scale` alone may take
    /// only `like`, which leaves the scale at its default.
    fn render_size(&mut self, size: &Expr) -> Option<Sizing> {
        let ExprKind::Call { callee, args, .. } = &size.kind else {
            self.error(
                size.pos,
                Code::Syntax,
                "a size is px(w, h), px(v), or scale(s) with an optional like = tex",
            );
            return None;
        };
        match (callee.text.as_str(), args.as_slice()) {
            ("px", [Arg { name: None, value }]) => Some(Sizing {
                pixels: self.operand_of_expr(value),
                ..Sizing::default()
            }),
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
                    pos: size.pos,
                    kind: ExprKind::Call {
                        callee: crate::ast::Ident {
                            pos: callee.pos,
                            text: "vec2u".to_owned(),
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
                Some(Sizing {
                    pixels: self.operand_of_expr(&vector),
                    ..Sizing::default()
                })
            }
            ("scale", args) => {
                let mut sizing = Sizing::default();
                for (index, arg) in args.iter().enumerate() {
                    match (&arg.name, index) {
                        (None, 0) => {
                            sizing.scale = Some(self.operand_as(&arg.value, Some(WgslType::F32))?);
                        }
                        (Some(key), _) if key.text == "like" => {
                            sizing.like = Some(self.operand_of_expr(&arg.value)?);
                        }
                        _ => {
                            self.error(
                                arg.value.pos,
                                Code::Syntax,
                                "scale takes a scale first, then like = texture",
                            );
                            return None;
                        }
                    }
                }
                if args.is_empty() {
                    self.error(
                        size.pos,
                        Code::Syntax,
                        "scale takes a scale, or like = texture",
                    );
                    return None;
                }
                Some(sizing)
            }
            _ => {
                self.error(
                    size.pos,
                    Code::Syntax,
                    "a size is px(w, h), px(v), or scale(s) with an optional like = tex",
                );
                None
            }
        }
    }

    /// `wgsl(name = value, …) -> (name: type, …) [module """…"""] """code"""`: a
    /// Custom WGSL node whose inputs are named as its code uses them and whose
    /// types are the values' types. With `compute` and its attributes, a Custom
    /// Compute node, whose outputs are textures and buffers.
    pub(super) fn wgsl(
        &mut self,
        pos: Pos,
        compute: Option<&[Attr]>,
        args: &[Arg],
        outputs: &[Param],
        code: &WgslCode<'_>,
        label: Option<&str>,
    ) -> Option<Val> {
        let mut failed = false;
        let mut inputs: Vec<(String, WgslType, Operand)> = Vec::new();
        for arg in args {
            let Some(name) = &arg.name else {
                self.error(
                    arg.value.pos,
                    Code::Syntax,
                    "wgsl's inputs are named: wgsl(n = normal) -> (…) \"\"\"…\"\"\"",
                );
                failed = true;
                continue;
            };
            let Some(operand) = self.operand_of_expr(&arg.value) else {
                failed = true;
                continue;
            };
            let ty = match operand {
                Operand::Ref(socket) => self.g.type_of(socket),
                Operand::Value(_) => super::literal::constructor_literal(&arg.value)
                    .map(|(ty, _)| ty)
                    .or_else(|| {
                        fold(&arg.value).map(|lit| match lit {
                            super::literal::Lit::Bool(_) => WgslType::Bool,
                            _ => WgslType::F32,
                        })
                    }),
            };
            match ty {
                Some(ty) => inputs.push((name.text.clone(), ty, operand)),
                None => {
                    self.error(
                        arg.value.pos,
                        Code::Type,
                        format!(
                            "the type of {} isn't known here; give the value a fixed type first",
                            name.text
                        ),
                    );
                    failed = true;
                }
            }
        }
        let mut outs: Vec<(String, WgslType)> = Vec::new();
        for output in outputs {
            // Only a kernel's output can be a buffer.
            let ty = if compute.is_some() {
                self.concrete_type(&output.ty)
            } else {
                self.value_type(&output.ty)
            };
            match ty {
                Some(ty) => outs.push((output.name.text.clone(), ty)),
                None => failed = true,
            }
        }
        if outs.is_empty() && !failed {
            self.error(
                pos,
                Code::Syntax,
                "wgsl has at least one output: -> (name: type)",
            );
            return None;
        }
        if failed {
            return None;
        }
        if let Some(attrs) = compute {
            return self.kernel(pos, attrs, inputs, (outputs, outs), code, label);
        }
        for output in outputs {
            if let Some(attr) = output.attrs.first() {
                self.error(
                    attr.pos,
                    Code::Syntax,
                    "only a compute wgsl(…)'s outputs, which are textures, take attributes",
                );
                return None;
            }
        }
        let output_names: Vec<String> = outs.iter().map(|(n, _)| n.clone()).collect();
        let module = code.module.map(str::to_owned);
        let code = code.body.to_owned();
        let label = label.map(str::to_owned);
        let refs: Vec<Ref> = self.record(pos, move |g| {
            let mut custom = CustomWgsl::new(code);
            if let Some(module) = module {
                custom = custom.module(module);
            }
            for (name, ty, _) in &inputs {
                custom = custom.input(name, *ty);
            }
            for (name, ty) in &outs {
                custom = custom.output(name, *ty);
            }
            let node = g.custom_wgsl(
                custom,
                inputs.iter().map(|(name, _, op)| (name.as_str(), *op)),
            );
            let node = match &label {
                Some(label) => g.label(node, label),
                None => node,
            };
            outs_refs(&node, &output_names)
        });
        let any = *refs.first()?;
        Some(value_of(
            "wgsl",
            any,
            outputs.iter().map(|p| p.name.text.clone()).collect(),
        ))
    }

    /// The Custom Compute node of a `compute wgsl(…)`, its inputs and its outputs' types known.
    fn kernel(
        &mut self,
        pos: Pos,
        attrs: &[Attr],
        inputs: Vec<(String, WgslType, Operand)>,
        (written, types): (&[Param], Vec<(String, WgslType)>),
        code: &WgslCode<'_>,
        label: Option<&str>,
    ) -> Option<Val> {
        let attrs = self.compute_attrs(attrs);
        let (workgroup, texels) = self.compute_sizes(&attrs)?;
        let names: Vec<String> = types.iter().map(|(name, _)| name.clone()).collect();
        let textures: Vec<String> = types
            .iter()
            .filter(|(_, ty)| !ty.is_buffer())
            .map(|(name, _)| name.clone())
            .collect();
        let domain = match &attrs.domain {
            Some((pos, item)) if !textures.contains(item) => {
                let hint = names::hint(item, &textures, "texture outputs");
                self.fail(
                    *pos,
                    Code::UnknownName,
                    format!("no texture output \"{item}\" for the dispatch to cover"),
                    hint,
                );
                return None;
            }
            domain => domain.as_ref().map(|(_, item)| item.clone()),
        };
        let mut kernel = CustomCompute::new(code.body);
        if let Some(module) = code.module {
            kernel = kernel.module(module);
        }
        for (name, ty, _) in &inputs {
            kernel = kernel.input(name, *ty);
        }
        for (output, (name, ty)) in written.iter().zip(&types) {
            if let WgslType::Buffer(element) = *ty {
                let (plain, own) = buffer_attrs(&output.attrs, true);
                let (mode, length) = self.buffer_item_attrs(&own);
                self.item_attrs(&plain, false);
                kernel = kernel.buffer(name, element, mode.unwrap_or_default(), length);
                continue;
            }
            if ty.is_resource() {
                self.error(
                    output.ty.pos,
                    Code::Type,
                    "a compute output is one texel's value, a number or a vector, or a buffer of them",
                );
                return None;
            }
            let (format, size, _) = self.item_attrs(&output.attrs, true);
            kernel = kernel.output(name, *ty, format.unwrap_or(DEFAULT_RENDER_FORMAT), size);
        }
        if let Some((pos, size)) = &attrs.domain_size
            && let Some(size) = self.domain_size(size)
        {
            if attrs.domain.is_some() {
                self.error(*pos, Code::Syntax, "a dispatch covers one @domain");
            }
            kernel = kernel.domain_size(size);
        }
        let kernel = kernel.dispatch(&workgroup, &texels, domain.as_deref());
        let label = label.map(str::to_owned);
        let output_names = names.clone();
        let refs: Vec<Ref> = self.record(pos, move |g| {
            let node = g.custom_compute(
                kernel,
                inputs.iter().map(|(name, _, op)| (name.as_str(), *op)),
            );
            let node = match &label {
                Some(label) => g.label(node, label),
                None => node,
            };
            outs_refs(&node, &output_names)
        });
        Some(value_of("compute wgsl", *refs.first()?, names))
    }
}

/// The code of a `wgsl(…)`.
pub(super) struct WgslCode<'a> {
    pub module: Option<&'a str>,
    pub body: &'a str,
}

/// The outputs of a node, read by name.
fn outs_refs(node: &group_builder::Node<'_>, names: &[String]) -> Vec<Ref> {
    names.iter().map(|n| node.out(n)).collect()
}

/// What a render's size gives its textures.
#[derive(Default)]
struct Sizing {
    pixels: Option<Operand>,
    scale: Option<Operand>,
    like: Option<Operand>,
}

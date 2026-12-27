//! A compact, stable text form of the syntax tree, for the fixture `.ast` files.
//! One statement or group per line, its children indented beneath it. Each
//! statement line ends with its position. Expressions print inline.

use std::fmt::Write;

use group_text::ast::*;

pub fn dump(file: &File) -> String {
    let mut out = String::new();
    for item in &file.items {
        match item {
            Item::Group(group) => dump_group(&mut out, group),
            Item::Stmt(stmt) => dump_stmt(&mut out, stmt, 0),
        }
    }
    out
}

fn dump_group(out: &mut String, group: &Group) {
    let label = group
        .label
        .as_ref()
        .map(|l| format!(" {l:?}"))
        .unwrap_or_default();
    let _ = writeln!(out, "group {}{} @{}", group.id, label, pos(group.pos));
    for attr in &group.attrs {
        let _ = writeln!(out, "  attr {}", attr_text(attr));
    }
    if let Some(note) = &group.note {
        let _ = writeln!(out, "  note {note:?}");
    }
    for stmt in &group.body {
        dump_stmt(out, stmt, 1);
    }
}

fn dump_stmt(out: &mut String, stmt: &Stmt, depth: usize) {
    let indent = "  ".repeat(depth);
    for attr in &stmt.attrs {
        let _ = writeln!(out, "{indent}attr {}", attr_text(attr));
    }
    if let Some(note) = &stmt.note {
        let _ = writeln!(out, "{indent}note {note:?}");
    }
    let head = stmt_head(&stmt.kind);
    let _ = writeln!(out, "{indent}{head} @{}", pos(stmt.pos));
    let children: &[Stmt] = match &stmt.kind {
        StmtKind::Frame(frame) => &frame.body,
        StmtKind::Zone(zone) => &zone.body,
        _ => &[],
    };
    for child in children {
        dump_stmt(out, child, depth + 1);
    }
}

fn stmt_head(kind: &StmtKind) -> String {
    match kind {
        StmtKind::Input(input) => {
            let label = opt_str(&input.label);
            let default = input
                .default
                .as_ref()
                .map(|e| format!(" = {}", expr(e)))
                .unwrap_or_default();
            format!("in {}: {}{label}{default}", input.name.text, ty(&input.ty))
        }
        StmtKind::Output(output) => {
            let ty_part = output
                .ty
                .as_ref()
                .map(|t| format!(": {}", ty(t)))
                .unwrap_or_default();
            let value = output
                .value
                .as_ref()
                .map(|v| format!(" = {}", expr(v)))
                .unwrap_or_default();
            format!(
                "out {}{ty_part}{}{value}",
                output.name.text,
                opt_str(&output.label),
            )
        }
        StmtKind::TypeDecl { name, ty: t } => format!("type {} = {}", name.text, ty(t)),
        StmtKind::Let { name, value } => format!("let {} = {}", name.text, expr(value)),
        StmtKind::Frame(frame) => format!("frame{}{}", opt_str(&frame.title), opt_str(&frame.text)),
        StmtKind::State { name, ty: t, init } => {
            let init = init
                .as_ref()
                .map(|e| format!(" = {}", expr(e)))
                .unwrap_or_default();
            format!("state {}: {}{init}", name.text, ty(t))
        }
        StmtKind::Assign { target, op, value } => {
            let socket = target
                .socket
                .as_ref()
                .map(|s| format!(".{}", s.text))
                .unwrap_or_default();
            format!(
                "assign {}{socket} {} {}",
                target.name.text,
                assign_op(*op),
                expr(value)
            )
        }
        StmtKind::Zone(zone) => {
            let count = zone
                .count
                .as_ref()
                .map(|e| format!(" {}", expr(e)))
                .unwrap_or_default();
            let clock = zone
                .clock
                .as_ref()
                .map(|c| format!(" as {}", c.text))
                .unwrap_or_default();
            format!("zone {}{count}{clock}", zone_name(zone.kind))
        }
        StmtKind::Expr(e) => format!("expr {}", expr(e)),
        StmtKind::Delete(name) => format!("delete {}", name.text),
        StmtKind::Rename { from, to } => format!("rename {} to {}", from.text, to.text),
    }
}

fn zone_name(kind: ZoneKind) -> &'static str {
    match kind {
        ZoneKind::Repeat => "repeat",
        ZoneKind::Passes => "passes",
        ZoneKind::Simulate => "simulate",
        ZoneKind::Compute => "compute",
    }
}

fn assign_op(op: AssignOp) -> &'static str {
    match op {
        AssignOp::Set => "=",
        AssignOp::Compound(b) => match b {
            BinOp::Add => "+=",
            BinOp::Sub => "-=",
            BinOp::Mul => "*=",
            BinOp::Div => "/=",
            BinOp::Rem => "%=",
            BinOp::BitAnd => "&=",
            BinOp::BitOr => "|=",
            BinOp::BitXor => "^=",
            BinOp::Shl => "<<=",
            _ => ">>=",
        },
    }
}

fn opt_str(s: &Option<String>) -> String {
    s.as_ref().map(|s| format!(" {s:?}")).unwrap_or_default()
}

fn pos(p: Pos) -> String {
    format!("{}:{}", p.line, p.column)
}

fn attr_text(attr: &Attr) -> String {
    let args = match &attr.args {
        None => String::new(),
        Some(args) => {
            let parts: Vec<String> = args
                .iter()
                .map(|arg| match arg {
                    AttrArg::Value(e) => expr(e),
                    AttrArg::Named { name, value } => format!("{} = {}", name.text, expr(value)),
                    AttrArg::TypeMatch { name, ty: t } => format!("{}: {}", name.text, ty(t)),
                })
                .collect();
            format!("({})", parts.join(", "))
        }
    };
    format!("@{}{args}", attr.name.text)
}

fn ty(t: &Type) -> String {
    match &t.kind {
        TypeKind::Named(name) => name.clone(),
        TypeKind::Generic { name, args } => {
            let parts: Vec<String> = args.iter().map(ty).collect();
            format!("{name}<{}>", parts.join(", "))
        }
        TypeKind::Array { element, length } => format!("array<{}, {length}>", ty(element)),
        TypeKind::Union(members) => {
            let parts: Vec<String> = members.iter().map(ty).collect();
            format!("({})", parts.join(" | "))
        }
        TypeKind::Enum { param, variants } => {
            let param = param
                .as_ref()
                .map(|p| format!("({})", p.text))
                .unwrap_or_default();
            let parts: Vec<String> = variants.iter().map(variant).collect();
            format!("enum{param} {{ {} }}", parts.join(", "))
        }
    }
}

fn variant(v: &Variant) -> String {
    let shown = v
        .shown_for
        .as_ref()
        .map(|t| format!("({})", ty(t)))
        .unwrap_or_default();
    let value = v
        .value
        .as_ref()
        .map(|e| format!(" = {}", expr(e)))
        .unwrap_or_default();
    let attrs: String = v
        .attrs
        .iter()
        .map(|a| format!("{} ", attr_text(a)))
        .collect();
    format!("{attrs}{}{shown}{value}{}", v.name.text, opt_str(&v.label))
}

fn expr(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Name(n) => n.clone(),
        ExprKind::Number(n) => n.clone(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) => format!("{s:?}"),
        ExprKind::Unary { op, operand } => {
            let sym = match op {
                UnOp::Neg => "-",
                UnOp::Not => "!",
                UnOp::BitNot => "~",
            };
            format!("({sym} {})", expr(operand))
        }
        ExprKind::Binary { op, lhs, rhs } => {
            format!("({} {} {})", bin_sym(*op), expr(lhs), expr(rhs))
        }
        ExprKind::Paren(inner) => format!("(paren {})", expr(inner)),
        ExprKind::Call {
            callee,
            type_args,
            args,
        } => {
            let targs = if type_args.is_empty() {
                String::new()
            } else {
                let parts: Vec<String> = type_args.iter().map(ty).collect();
                format!("<{}>", parts.join(", "))
            };
            format!("{}{targs}({})", callee.text, args_text(args))
        }
        ExprKind::Member { base, member } => format!("(. {} {})", expr(base), member.text),
        ExprKind::List(items) => {
            let parts: Vec<String> = items.iter().map(expr).collect();
            format!("[{}]", parts.join(", "))
        }
        ExprKind::IndexSwitch { cases, index } => {
            let parts: Vec<String> = cases.iter().map(expr).collect();
            format!("[{}][{}]", parts.join(", "), expr(index))
        }
        ExprKind::Match {
            scrutinee,
            ty: as_ty,
            arms,
        } => {
            let arms: Vec<String> = arms
                .iter()
                .map(|arm| {
                    let pats: Vec<String> = arm
                        .patterns
                        .iter()
                        .map(|p| match p {
                            Pattern::Wildcard(_) => "_".to_string(),
                            Pattern::Value(e) => expr(e),
                        })
                        .collect();
                    format!("{} => {}", pats.join(" | "), expr(&arm.value))
                })
                .collect();
            let as_ty = as_ty
                .as_ref()
                .map_or(String::new(), |t| format!(" as {}", ty(t)));
            format!(
                "(match {}{as_ty} {{ {} }})",
                expr(scrutinee),
                arms.join(", ")
            )
        }
        ExprKind::Render { attrs, body } => {
            let attrs: Vec<String> = attrs.iter().map(attr_text).collect();
            let body: Vec<String> = body.iter().map(stmt_inline).collect();
            format!("render[{}] {{ {} }}", attrs.join(" "), body.join("; "))
        }
        ExprKind::Wgsl {
            compute,
            args,
            outputs,
            module,
            code,
        } => {
            let outs: Vec<String> = outputs
                .iter()
                .map(|p| {
                    let attrs: String = p.attrs.iter().map(|a| attr_text(a) + " ").collect();
                    format!("{attrs}{}: {}", p.name.text, ty(&p.ty))
                })
                .collect();
            let module = module
                .as_ref()
                .map_or(String::new(), |m| format!(" module {m:?}"));
            let compute = compute.as_ref().map_or(String::new(), |attrs| {
                let attrs: Vec<String> = attrs.iter().map(attr_text).collect();
                format!("compute[{}] ", attrs.join(" "))
            });
            format!(
                "{compute}wgsl({}) -> ({}){module} {code:?}",
                args_text(args),
                outs.join(", ")
            )
        }
    }
}

fn args_text(args: &[Arg]) -> String {
    let parts: Vec<String> = args
        .iter()
        .map(|a| match &a.name {
            Some(n) => format!("{} = {}", n.text, expr(&a.value)),
            None => expr(&a.value),
        })
        .collect();
    parts.join(", ")
}

fn stmt_inline(stmt: &Stmt) -> String {
    let attrs: Vec<String> = stmt.attrs.iter().map(attr_text).collect();
    let attrs = if attrs.is_empty() {
        String::new()
    } else {
        format!("{} ", attrs.join(" "))
    };
    let children: &[Stmt] = match &stmt.kind {
        StmtKind::Frame(frame) => &frame.body,
        StmtKind::Zone(zone) => &zone.body,
        _ => &[],
    };
    let body = if children.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = children.iter().map(stmt_inline).collect();
        format!(" {{ {} }}", parts.join("; "))
    };
    format!("{attrs}{}{body}", stmt_head(&stmt.kind))
}

fn bin_sym(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::AndAnd => "&&",
        BinOp::OrOr => "||",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
    }
}

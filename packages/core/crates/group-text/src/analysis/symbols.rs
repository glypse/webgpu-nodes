//! Definitions and references of a parsed file. Names resolve as the lowering binds
//! them: a group's bindings are visible in its body, a zone's names in its block (a
//! zone's state is bound again after it), and frames don't scope. A call resolves to a
//! group of the file, or to a registry node; anything else stays unresolved.

use std::collections::HashMap;

use shader_graph::nodes::registered;

use crate::ast::*;
use crate::lower::names;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Group,
    Input,
    Output,
    Let,
    State,
    /// The index of a repeat or passes zone (`as i`), or the clock of a simulation or compute zone.
    Iterator,
    TypeVar,
    Variant,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    pub kind: DefKind,
    pub name: String,
    pub span: Span,
    /// The index of the group's item in `File::items`, for a group.
    pub item: Option<usize>,
    /// The type as written, for an interface socket or state item that has one.
    pub ty: Option<String>,
}

/// What a reference names: a definition of this file, a group by its kebab-case id
/// (possibly in another file of the workspace), or a registry node by its text name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Def(usize),
    Group(String),
    Node(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Read,
    Write,
    Call,
    /// A named argument or attribute argument: a socket or setting.
    Socket,
    /// The member after a `.`: a swizzle or a socket.
    Member,
    Type,
    Variant,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ref {
    pub span: Span,
    pub kind: RefKind,
    pub target: Option<Target>,
}

impl Symbols {
    /// Retargets the reads of bound names that mean variants.
    pub(crate) fn read_as_variants(&mut self, reads: &[(Pos, String)]) {
        for (pos, name) in reads {
            let span = name_span(*pos, name);
            for r in &mut self.refs {
                if r.span == span && r.kind == RefKind::Read {
                    r.kind = RefKind::Variant;
                    r.target = None;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Symbols {
    pub defs: Vec<Def>,
    pub refs: Vec<Ref>,
}

pub(crate) fn collect(file: &File) -> Symbols {
    let mut walker = Walker::new(file);
    walker.run();
    walker.out
}

/// The span of a name written at `pos`, which is on one line.
pub(crate) fn name_span(pos: Pos, name: &str) -> Span {
    Span {
        start: pos,
        end: Pos {
            line: pos.line,
            column: pos.column + name.chars().count() as u32,
        },
    }
}

pub(crate) fn ident_span(ident: &Ident) -> Span {
    name_span(ident.pos, &ident.text)
}

struct Walker<'a> {
    file: &'a File,
    out: Symbols,
    /// Each group of the file by its kebab-case id, as its definition.
    groups: HashMap<String, usize>,
    /// Innermost last. Each scope holds the definitions it binds, latest last.
    scopes: Vec<Vec<usize>>,
}

impl<'a> Walker<'a> {
    fn new(file: &'a File) -> Self {
        Self {
            file,
            out: Symbols::default(),
            groups: HashMap::new(),
            scopes: vec![Vec::new()],
        }
    }

    fn run(&mut self) {
        for (item, entry) in self.file.items.iter().enumerate() {
            if let Item::Group(group) = entry {
                let span = name_span(group.id_pos, &group.id);
                let index = self.define(DefKind::Group, &group.id, span, Some(item), None);
                self.groups.insert(group.id.clone(), index);
            }
        }
        for entry in &self.file.items {
            match entry {
                Item::Group(group) => {
                    self.scopes = vec![Vec::new()];
                    self.block(&group.body);
                    for attr in &group.attrs {
                        self.attr(attr);
                    }
                }
                // A document's statements share one scope, as its lines build one graph.
                Item::Stmt(stmt) => self.stmt(stmt),
            }
        }
    }

    fn define(
        &mut self,
        kind: DefKind,
        name: &str,
        span: Span,
        item: Option<usize>,
        ty: Option<String>,
    ) -> usize {
        self.out.defs.push(Def {
            kind,
            name: name.to_owned(),
            span,
            item,
            ty,
        });
        self.out.defs.len() - 1
    }

    fn bind(&mut self, kind: DefKind, ident: &Ident, ty: Option<&Type>) -> usize {
        let ty = ty.map(ToString::to_string);
        let index = self.define(kind, &ident.text, ident_span(ident), None, ty);
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(index);
        }
        index
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.iter().rev())
            .copied()
            .find(|&index| self.out.defs[index].name == name)
    }

    fn push_ref(&mut self, span: Span, kind: RefKind, target: Option<Target>) {
        self.out.refs.push(Ref { span, kind, target });
    }

    fn read(&mut self, name: &str, span: Span) {
        let target = self.lookup(name).map(Target::Def);
        self.push_ref(span, RefKind::Read, target);
    }

    fn block(&mut self, body: &[Stmt]) {
        for stmt in body {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        let compute = matches!(&stmt.kind, StmtKind::Zone(zone) if zone.kind == ZoneKind::Compute);
        for attr in &stmt.attrs {
            if !(compute && attr.name.text == "domain") {
                self.attr(attr);
            }
        }
        match &stmt.kind {
            StmtKind::Input(input) => {
                self.ty(&input.ty);
                if let Some(default) = &input.default {
                    match (&input.ty.kind, &default.kind) {
                        (TypeKind::Enum { .. }, ExprKind::Name(name)) => {
                            self.push_ref(name_span(default.pos, name), RefKind::Variant, None);
                        }
                        _ => self.expr(default),
                    }
                }
                self.bind(DefKind::Input, &input.name, Some(&input.ty));
            }
            StmtKind::Output(output) => {
                if let Some(ty) = &output.ty {
                    self.ty(ty);
                }
                if let Some(value) = &output.value {
                    self.expr(value);
                }
                self.bind(DefKind::Output, &output.name, output.ty.as_ref());
            }
            StmtKind::TypeDecl { name, ty } => {
                self.ty(ty);
                self.bind(DefKind::TypeVar, name, Some(ty));
            }
            StmtKind::Let { name, value } => {
                self.expr(value);
                self.bind(DefKind::Let, name, None);
            }
            StmtKind::Frame(frame) => self.block(&frame.body),
            StmtKind::State { name, ty, init } => {
                self.ty(ty);
                if let Some(init) = init {
                    self.expr(init);
                }
                self.bind(DefKind::State, name, Some(ty));
            }
            StmtKind::Assign { target, value, .. } => {
                self.expr(value);
                if let Some(index) = &target.index {
                    self.expr(index);
                }
                let span = ident_span(&target.name);
                let found = self.lookup(&target.name.text).map(Target::Def);
                self.push_ref(span, RefKind::Write, found);
                if let Some(socket) = &target.socket {
                    self.push_ref(ident_span(socket), RefKind::Socket, None);
                }
            }
            StmtKind::Zone(zone) => {
                self.zone(zone);
                // `@domain` names an item its block declares, bound in this scope once the block ends.
                if compute {
                    for attr in stmt.attrs.iter().filter(|a| a.name.text == "domain") {
                        self.attr(attr);
                    }
                }
            }
            StmtKind::Expr(expr) => self.expr(expr),
            StmtKind::Delete(name) => self.read(&name.text, ident_span(name)),
            StmtKind::Rename { from, .. } => self.read(&from.text, ident_span(from)),
        }
    }

    /// A zone's count is outside it. Its block is a scope, and the state items it
    /// declares are bound again in the enclosing scope after the block.
    fn zone(&mut self, zone: &Zone) {
        if let Some(count) = &zone.count {
            self.expr(count);
        }
        self.scopes.push(Vec::new());
        if let Some(clock) = &zone.clock {
            self.bind(DefKind::Iterator, clock, None);
        }
        self.block(&zone.body);
        let inner = self.scopes.pop().unwrap_or_default();
        for index in inner {
            if self.out.defs[index].kind == DefKind::State
                && let Some(scope) = self.scopes.last_mut()
            {
                scope.push(index);
            }
        }
    }

    fn attr(&mut self, attr: &Attr) {
        for arg in attr.args.iter().flatten() {
            match arg {
                AttrArg::Value(expr) => self.expr(expr),
                AttrArg::Named { name, value } => {
                    self.push_ref(ident_span(name), RefKind::Socket, None);
                    self.expr(value);
                }
                AttrArg::TypeMatch { name, ty } => {
                    self.type_ref(name);
                    self.ty(ty);
                }
            }
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Name(name) => self.read(name, name_span(expr.pos, name)),
            ExprKind::Number(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
            ExprKind::Unary { operand, .. } => self.expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Paren(inner) => self.expr(inner),
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                for ty in type_args {
                    self.ty(ty);
                }
                self.call(callee);
                for arg in args {
                    if let Some(name) = &arg.name {
                        self.push_ref(ident_span(name), RefKind::Socket, None);
                    }
                    self.expr(&arg.value);
                }
            }
            ExprKind::Member { base, member } => {
                self.expr(base);
                self.push_ref(ident_span(member), RefKind::Member, None);
            }
            ExprKind::List(items) => {
                for item in items {
                    match &item.kind {
                        // `point(…)` and `stop(…)` name no node or group: they are the list's items.
                        ExprKind::Call { callee, args, .. }
                            if crate::lower::is_list_item(&callee.text) =>
                        {
                            self.push_ref(
                                ident_span(callee),
                                RefKind::Call,
                                Some(Target::Node(callee.text.clone())),
                            );
                            for arg in args {
                                if let Some(name) = &arg.name {
                                    self.push_ref(ident_span(name), RefKind::Socket, None);
                                }
                                self.expr(&arg.value);
                            }
                        }
                        _ => self.expr(item),
                    }
                }
            }
            ExprKind::IndexSwitch { cases, index } => {
                for case in cases {
                    self.expr(case);
                }
                self.expr(index);
            }
            ExprKind::Match {
                scrutinee,
                ty,
                arms,
            } => {
                self.expr(scrutinee);
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                for arm in arms {
                    for pattern in &arm.patterns {
                        match pattern {
                            Pattern::Wildcard(_) => {}
                            Pattern::Value(value) => match &value.kind {
                                ExprKind::Name(name) => {
                                    self.push_ref(
                                        name_span(value.pos, name),
                                        RefKind::Variant,
                                        None,
                                    );
                                }
                                _ => self.expr(value),
                            },
                        }
                    }
                    self.expr(&arm.value);
                }
            }
            ExprKind::Render { attrs, body } => {
                for attr in attrs {
                    self.attr(attr);
                }
                self.scopes.push(Vec::new());
                self.block(body);
                self.scopes.pop();
            }
            ExprKind::Wgsl {
                compute,
                args,
                outputs,
                ..
            } => {
                for attr in compute.iter().flatten() {
                    self.attr(attr);
                }
                for arg in args {
                    if let Some(name) = &arg.name {
                        self.push_ref(ident_span(name), RefKind::Socket, None);
                    }
                    self.expr(&arg.value);
                }
                for output in outputs {
                    for attr in &output.attrs {
                        self.attr(attr);
                    }
                    self.ty(&output.ty);
                }
            }
        }
    }

    /// A callee: a group of this file (by its id in kebab case), else a registry node.
    fn call(&mut self, callee: &Ident) {
        let kebab = names::kebab(&callee.text);
        let target = if self.groups.contains_key(&kebab) {
            Some(Target::Group(kebab))
        } else if registered(&kebab).is_some() {
            Some(Target::Node(callee.text.clone()))
        } else {
            Some(Target::Group(kebab))
        };
        self.push_ref(ident_span(callee), RefKind::Call, target);
    }

    fn type_ref(&mut self, name: &Ident) {
        if let Some(index) = self.lookup(&name.text)
            && self.out.defs[index].kind == DefKind::TypeVar
        {
            self.push_ref(ident_span(name), RefKind::Type, Some(Target::Def(index)));
        }
    }

    fn ty(&mut self, ty: &Type) {
        match &ty.kind {
            TypeKind::Named(name) => {
                let span = name_span(ty.pos, name);
                if let Some(index) = self.lookup(name)
                    && self.out.defs[index].kind == DefKind::TypeVar
                {
                    self.push_ref(span, RefKind::Type, Some(Target::Def(index)));
                }
            }
            TypeKind::Generic { args, .. } => {
                for arg in args {
                    self.ty(arg);
                }
            }
            TypeKind::Array { element, .. } => self.ty(element),
            TypeKind::Union(members) => {
                for member in members {
                    self.ty(member);
                }
            }
            TypeKind::Enum { param, variants } => {
                if let Some(param) = param {
                    self.type_ref(param);
                }
                for variant in variants {
                    for attr in &variant.attrs {
                        match attr.args.as_deref() {
                            Some(
                                [
                                    AttrArg::Value(Expr {
                                        kind: ExprKind::Name(name),
                                        pos,
                                    }),
                                ],
                            ) => {
                                self.push_ref(name_span(*pos, name), RefKind::Variant, None);
                            }
                            _ => self.attr(attr),
                        }
                    }
                    if let Some(value) = &variant.value {
                        self.expr(value);
                    }
                    if let Some(shown) = &variant.shown_for {
                        self.ty(shown);
                    }
                    self.define(
                        DefKind::Variant,
                        &variant.name.text,
                        ident_span(&variant.name),
                        None,
                        None,
                    );
                    self.push_ref(
                        ident_span(&variant.name),
                        RefKind::Variant,
                        Some(Target::Def(self.out.defs.len() - 1)),
                    );
                }
            }
        }
    }
}

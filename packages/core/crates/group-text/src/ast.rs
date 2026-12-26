//! The syntax tree. Every node carries the position of its first token.

use crate::error::Note;

/// A place in the text: a 1-based line and a 1-based column in Unicode scalar values.
/// Transports convert to their encoding (UTF-16 for LSP and the editor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

/// A range of the text: `end` is the first position after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: Pos,
    pub end: Pos,
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub items: Vec<Item>,
    /// Accepted spellings, in the order they appear.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Group(Group),
    /// A statement outside any group: a document's binding, edit or sink call.
    Stmt(Stmt),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub pos: Pos,
    pub note: Option<String>,
    pub attrs: Vec<Attr>,
    pub id: String,
    /// Where the id is written.
    pub id_pos: Pos,
    pub label: Option<String>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub pos: Pos,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub pos: Pos,
    pub name: Ident,
    /// `None` for an attribute written without parentheses, such as `@mips`.
    pub args: Option<Vec<AttrArg>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttrArg {
    Value(Expr),
    Named {
        name: Ident,
        value: Expr,
    },
    /// `T: vec3f | vec2f`, a type variable's match.
    TypeMatch {
        name: Ident,
        ty: Type,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub pos: Pos,
    pub note: Option<String>,
    pub attrs: Vec<Attr>,
    pub kind: StmtKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Input(Input),
    Output(Output),
    TypeDecl {
        name: Ident,
        ty: Type,
    },
    Let {
        name: Ident,
        value: Expr,
    },
    Frame(Frame),
    State {
        name: Ident,
        ty: Type,
        init: Option<Expr>,
    },
    Assign {
        target: Target,
        op: AssignOp,
        value: Expr,
    },
    Zone(Zone),
    /// A call or bare expression: a sink such as `frag_output(color = x)`.
    Expr(Expr),
    Delete(Ident),
    Rename {
        from: Ident,
        to: Ident,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub name: Ident,
    pub ty: Type,
    pub label: Option<String>,
    pub default: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub name: Ident,
    pub ty: Option<Type>,
    pub label: Option<String>,
    /// `None` when the value is given by a later `name = …` at the top level.
    pub value: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub title: Option<String>,
    pub text: Option<String>,
    pub body: Vec<Stmt>,
}

/// `name` or `name.socket` on the left of an assignment.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub name: Ident,
    pub socket: Option<Ident>,
    /// `name[index] = …`: the element of a buffer item written.
    pub index: Option<Box<Expr>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Compound(BinOp),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    pub kind: ZoneKind,
    /// The count of `repeat` and `passes`.
    pub count: Option<Expr>,
    /// The `as` name: the iteration index, the clock of a simulation, or a compute zone's Compute Input.
    pub clock: Option<Ident>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneKind {
    Repeat,
    Passes,
    Simulate,
    Compute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub pos: Pos,
    pub kind: ExprKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Name(String),
    /// A numeric literal as written, suffix included.
    Number(String),
    Bool(bool),
    Str(String),
    Unary {
        op: UnOp,
        operand: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Paren(Box<Expr>),
    Call {
        callee: Ident,
        type_args: Vec<Type>,
        args: Vec<Arg>,
    },
    /// A swizzle or a socket access; which one is decided by the registry.
    Member {
        base: Box<Expr>,
        member: Ident,
    },
    /// `[a, b, c]` without an index: the items of a node's `points` or `stops`.
    List(Vec<Expr>),
    /// `[a, b, c][i]`.
    IndexSwitch {
        cases: Vec<Expr>,
        index: Box<Expr>,
    },
    /// `match scrutinee [as T] { arms }`: `ty` is the type the cases are converted to.
    Match {
        scrutinee: Box<Expr>,
        ty: Option<Type>,
        arms: Vec<Arm>,
    },
    Render {
        attrs: Vec<Attr>,
        body: Vec<Stmt>,
    },
    /// `wgsl(…)`, a Custom WGSL node, or `compute wgsl(…)`, a Custom Compute one.
    Wgsl {
        /// The attributes after `compute`, if it's written.
        compute: Option<Vec<Attr>>,
        args: Vec<Arg>,
        outputs: Vec<Param>,
        /// The module-scope code after `module`, if written.
        module: Option<String>,
        code: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub name: Option<Ident>,
    pub value: Expr,
}

/// An output of custom code.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub attrs: Vec<Attr>,
    pub name: Ident,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arm {
    pub pos: Pos,
    pub patterns: Vec<Pattern>,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Wildcard(Pos),
    Value(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Type {
    pub pos: Pos,
    pub kind: TypeKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    /// `f32`, `vec3f`, `texture`, or a type variable such as `T`.
    Named(String),
    /// `vec3<f32>`.
    Generic {
        name: String,
        args: Vec<Type>,
    },
    /// `array<f32, 512>`: the length as written, a whole number.
    Array {
        element: Box<Type>,
        length: String,
    },
    Union(Vec<Type>),
    Enum {
        param: Option<Ident>,
        variants: Vec<Variant>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    /// `@falls_back_to(exact)`: what an instance acts as where this variant can't be used.
    pub attrs: Vec<Attr>,
    pub name: Ident,
    pub value: Option<Expr>,
    /// `fast(vec3f | vec4f)`: the variant shows only for these types of a type variable.
    pub shown_for: Option<Type>,
    pub label: Option<String>,
}

/// The type as written, for a message that quotes a declaration.
impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            TypeKind::Named(name) => f.write_str(name),
            TypeKind::Generic { name, args } => {
                let args: Vec<String> = args.iter().map(ToString::to_string).collect();
                write!(f, "{name}<{}>", args.join(", "))
            }
            TypeKind::Array { element, length } => write!(f, "array<{element}, {length}>"),
            TypeKind::Union(members) => {
                let members: Vec<String> = members.iter().map(ToString::to_string).collect();
                f.write_str(&members.join(" | "))
            }
            TypeKind::Enum { variants, .. } => {
                let names: Vec<&str> = variants.iter().map(|v| v.name.text.as_str()).collect();
                write!(f, "enum {{ {} }}", names.join(", "))
            }
        }
    }
}

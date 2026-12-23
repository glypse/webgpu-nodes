//! Recursive descent over the tokens. Statements are the recovery points: a
//! statement that fails is reported, skipped to its end, and parsing goes on.
//! Expressions, types and attributes live in the submodules.

mod expr;
mod types;

use crate::ast::*;
use crate::error::{Code, Error, Note, TextEdit};
use crate::lexer::{Comment, Tok, Token, lex};

pub(crate) type R<T> = Result<T, Error>;

const ASSIGN_OPS: [&str; 11] = [
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=",
];

/// Parses a whole text. Every error in it is returned, sorted by position.
pub fn parse(source: &str) -> Result<File, Vec<Error>> {
    match parse_recovering(source) {
        (file, errors) if errors.is_empty() => Ok(file),
        (_, errors) => Err(errors),
    }
}

/// Parses a whole text and keeps what parsed: a statement that fails is reported and
/// skipped, so the file holds every statement around it. The errors are sorted by position.
pub fn parse_recovering(source: &str) -> (File, Vec<Error>) {
    let lexed = lex(source);
    let mut parser = Parser {
        source,
        toks: lexed.tokens,
        pos: 0,
        comments: lexed.comments,
        errors: lexed.errors,
        notes: Vec::new(),
        nl_ignore: Vec::new(),
        depth: 0,
    };
    let items = parser.items();
    let mut errors = parser.errors;
    errors.sort_by_key(|e| (e.line, e.column));
    (
        File {
            items,
            notes: parser.notes,
        },
        errors,
    )
}

pub(crate) struct Parser<'a> {
    source: &'a str,
    toks: Vec<Token>,
    pos: usize,
    comments: Vec<Comment>,
    errors: Vec<Error>,
    notes: Vec<Note>,
    /// One entry per open bracket: true when newlines don't end a statement inside it.
    nl_ignore: Vec<bool>,
    /// How many expressions and unary operators are open around the one being parsed.
    depth: usize,
}

/// A printer's handle: `_` and two or three lower-case letters.
fn is_handle(name: &str) -> bool {
    matches!(name.len(), 3 | 4)
        && name.starts_with('_')
        && name[1..].bytes().all(|b| b.is_ascii_lowercase())
}

pub(crate) fn syntax(pos: Pos, message: impl Into<String>) -> Error {
    Error::new(pos, Code::Syntax, message)
}

pub(crate) fn unsupported(pos: Pos, message: impl Into<String>) -> Error {
    Error::new(pos, Code::Unsupported, message)
}

pub(crate) fn describe(tok: &Tok) -> String {
    match tok {
        Tok::Ident(s) => format!("\"{s}\""),
        Tok::Number(s) => format!("the number {s}"),
        Tok::Str(_) | Tok::RawStr(_) => "a string".to_string(),
        Tok::Op(o) => format!("\"{o}\""),
        Tok::Newline => "the end of the line".to_string(),
        Tok::Eof => "the end of the text".to_string(),
    }
}

impl Parser<'_> {
    fn ignoring(&self) -> bool {
        self.nl_ignore.last().copied().unwrap_or(false)
    }

    /// Skips newlines when the innermost bracket ignores them.
    fn sync(&mut self) {
        if self.ignoring() {
            self.skip_newlines();
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.toks[self.pos].tok, Tok::Newline) {
            self.pos += 1;
        }
    }

    fn cur(&mut self) -> &Token {
        self.sync();
        &self.toks[self.pos]
    }

    fn tok(&mut self) -> &Tok {
        &self.cur().tok
    }

    /// The token `offset` places after the current one, without skipping newlines.
    fn raw_ahead(&self, offset: usize) -> Option<&Tok> {
        self.toks.get(self.pos + offset).map(|t| &t.tok)
    }

    fn next(&mut self) -> Token {
        self.sync();
        let t = self.toks[self.pos].clone();
        if !matches!(t.tok, Tok::Eof) {
            self.pos += 1;
        }
        t
    }

    fn nl_ignore_push(&mut self) {
        self.nl_ignore.push(true);
    }

    fn nl_ignore_pop(&mut self) {
        self.nl_ignore.pop();
    }

    fn is_op(&mut self, op: &str) -> bool {
        matches!(self.tok(), Tok::Op(o) if *o == op)
    }

    fn is_kw(&mut self, kw: &str) -> bool {
        matches!(self.tok(), Tok::Ident(s) if s == kw)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.next();
            true
        } else {
            false
        }
    }

    fn expect_op(&mut self, op: &str, fix: &str) -> R<Token> {
        if self.is_op(op) {
            return Ok(self.next());
        }
        let t = self.cur().clone();
        Err(syntax(
            t.pos,
            format!("expected \"{op}\", found {}; {fix}", describe(&t.tok)),
        ))
    }

    fn expect_kw(&mut self, kw: &str, fix: &str) -> R<Token> {
        if self.is_kw(kw) {
            return Ok(self.next());
        }
        let t = self.cur().clone();
        Err(syntax(
            t.pos,
            format!("expected \"{kw}\", found {}; {fix}", describe(&t.tok)),
        ))
    }

    fn ident(&mut self, what: &str) -> R<Ident> {
        let t = self.cur().clone();
        match &t.tok {
            Tok::Ident(s) => {
                self.next();
                Ok(Ident {
                    pos: t.pos,
                    text: s.clone(),
                })
            }
            other => Err(syntax(
                t.pos,
                format!(
                    "expected {what}, found {}; write a name such as `x`",
                    describe(other)
                ),
            )),
        }
    }

    /// A name a text binds. Names starting with `_` belong to the printer's handles, which a text may
    /// bind back as they were printed.
    fn binding(&mut self, what: &str) -> R<Ident> {
        let id = self.ident(what)?;
        if id.text.starts_with('_') && !is_handle(&id.text) {
            self.errors.push(Error::new(
                id.pos,
                Code::ReservedName,
                format!(
                    "\"{}\" is reserved for the printer's handles; choose a name without a leading \"_\"",
                    id.text
                ),
            ));
        }
        Ok(id)
    }

    fn opt_str(&mut self) -> Option<String> {
        if let Tok::Str(s) = self.tok() {
            let s = s.clone();
            self.next();
            Some(s)
        } else {
            None
        }
    }

    fn report(&mut self, e: Error) {
        self.errors.push(e);
    }

    fn note(&mut self, pos: Pos, message: impl Into<String>) {
        self.notes.push(Note::new(pos, message));
    }

    fn note_with_edit(&mut self, pos: Pos, message: impl Into<String>, edit: TextEdit) {
        self.notes.push(Note::with_edit(pos, message, edit));
    }

    /// The position of the token that starts at byte `start`.
    fn pos_at(&self, start: usize) -> Option<Pos> {
        self.toks.iter().find(|t| t.start == start).map(|t| t.pos)
    }

    /// Skips a failed statement, from its first token, to its end: a newline outside
    /// brackets, or the `}` that closes the enclosing block (left in place). The
    /// caller rewinds to the statement's start first, so a statement that failed after
    /// consuming the next line's keyword still leaves that line to parse.
    fn recover(&mut self, base: usize) {
        self.nl_ignore.truncate(base);
        let mut depth = 0usize;
        loop {
            let kind = self.toks[self.pos].tok.clone();
            match kind {
                Tok::Eof => return,
                Tok::Newline if depth == 0 => {
                    self.pos += 1;
                    return;
                }
                Tok::Op("}") if depth == 0 => return,
                Tok::Op("(") | Tok::Op("[") | Tok::Op("{") => depth += 1,
                Tok::Op(")") | Tok::Op("]") | Tok::Op("}") => depth = depth.saturating_sub(1),
                _ => {}
            }
            self.pos += 1;
        }
    }

    /// The comment lines directly above `line`, when they are own-line comments with no gap.
    fn note_before(&self, line: u32) -> Option<String> {
        let mut want = line.checked_sub(1)?;
        let mut lines = Vec::new();
        for c in self
            .comments
            .iter()
            .rev()
            .skip_while(|c| c.pos.line >= line)
        {
            if c.pos.line != want || !c.own_line {
                break;
            }
            lines.push(c.text.clone());
            want -= 1;
        }
        if lines.is_empty() {
            return None;
        }
        lines.reverse();
        Some(lines.join("\n"))
    }

    /// Consumes the newline that ends a statement, or accepts `}` and the end of the text.
    fn end_statement(&mut self) -> R<()> {
        let t = self.cur().clone();
        match t.tok {
            Tok::Newline => {
                self.next();
                Ok(())
            }
            Tok::Eof | Tok::Op("}") => Ok(()),
            Tok::Op(";") => {
                self.next();
                self.report(unsupported(
                    t.pos,
                    "a trailing \";\" isn't supported; remove it",
                ));
                self.end_statement()
            }
            other => Err(syntax(
                t.pos,
                format!(
                    "expected the end of the statement, found {}; start a new line for it",
                    describe(&other)
                ),
            )),
        }
    }

    fn items(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.tok(), Tok::Eof) {
                break;
            }
            if self.is_op("}") {
                let t = self.next();
                self.report(syntax(
                    t.pos,
                    "unexpected \"}\"; remove it, or open a block before it",
                ));
                continue;
            }
            let pos = self.cur().pos;
            let note = self.note_before(pos.line);
            let base = self.nl_ignore.len();
            let start = self.pos;
            match self.item(pos, note) {
                Ok(item) => items.push(item),
                Err(e) => {
                    self.report(e);
                    self.pos = start;
                    self.recover(base);
                }
            }
        }
        items
    }

    fn item(&mut self, pos: Pos, note: Option<String>) -> R<Item> {
        let attrs = self.attrs()?;
        if self.is_kw("group") {
            let group = self.group(pos, note, attrs)?;
            self.end_statement()?;
            return Ok(Item::Group(group));
        }
        Ok(Item::Stmt(self.statement(pos, note, attrs)?))
    }

    fn group(&mut self, pos: Pos, note: Option<String>, attrs: Vec<Attr>) -> R<Group> {
        self.next();
        let id_pos = self.cur().pos;
        let id = self.group_id()?;
        let label = self.opt_str();
        let body = self.block()?;
        Ok(Group {
            pos,
            note,
            attrs,
            id,
            id_pos,
            label,
            body,
        })
    }

    /// A kebab-case id such as `std-luma`. It is read from the source so the
    /// dashes need no tokens of their own.
    fn group_id(&mut self) -> R<String> {
        let start_tok = self.cur().clone();
        if !matches!(start_tok.tok, Tok::Ident(_)) {
            return Err(syntax(
                start_tok.pos,
                format!(
                    "expected a group id, found {}; write it in kebab case, such as `std-luma`",
                    describe(&start_tok.tok)
                ),
            ));
        }
        let bytes = self.source.as_bytes();
        let mut end = start_tok.start;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-' || bytes[end] == b'_')
        {
            end += 1;
        }
        let id = &self.source[start_tok.start..end];
        while self.pos < self.toks.len() && self.toks[self.pos].start < end {
            self.pos += 1;
        }
        let kebab = !id.is_empty()
            && !id.starts_with('-')
            && !id.ends_with('-')
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !kebab {
            return Err(syntax(
                start_tok.pos,
                format!("group id \"{id}\" isn't kebab case; write it like `std-luma`"),
            ));
        }
        Ok(id.to_string())
    }

    /// `{ statements }`, with the braces. Newlines separate the statements.
    fn block(&mut self) -> R<Vec<Stmt>> {
        self.expect_op("{", "a block starts with \"{\"")?;
        self.nl_ignore.push(false);
        let mut body = Vec::new();
        loop {
            self.skip_newlines();
            if self.is_op("}") {
                self.next();
                break;
            }
            if matches!(self.tok(), Tok::Eof) {
                // Keeps the statements before the end, so the group still has its interface.
                let t = self.cur().clone();
                self.report(syntax(
                    t.pos,
                    "the block isn't closed; add a \"}\" after its last statement",
                ));
                break;
            }
            let pos = self.cur().pos;
            let note = self.note_before(pos.line);
            let base = self.nl_ignore.len();
            let start = self.pos;
            match self.block_item(pos, note) {
                Ok(stmt) => body.push(stmt),
                Err(e) => {
                    self.report(e);
                    self.pos = start;
                    self.recover(base);
                }
            }
        }
        self.nl_ignore.pop();
        Ok(body)
    }

    fn block_item(&mut self, pos: Pos, note: Option<String>) -> R<Stmt> {
        let attrs = self.attrs()?;
        self.statement(pos, note, attrs)
    }

    fn statement(&mut self, pos: Pos, note: Option<String>, mut attrs: Vec<Attr>) -> R<Stmt> {
        let start = self.cur().start;
        let kind = self.statement_kind(&mut attrs)?;
        if self.is_op("@") {
            let (at, fix) = self.attribute_fix(start);
            if !matches!(kind, StmtKind::Input(_)) {
                return Err(syntax(at, fix));
            }
            self.note(at, fix);
            while self.is_op("@") {
                attrs.push(self.attr()?);
            }
        }
        self.end_statement()?;
        Ok(Stmt {
            pos,
            note,
            attrs,
            kind,
        })
    }

    fn statement_kind(&mut self, attrs: &mut Vec<Attr>) -> R<StmtKind> {
        let t = self.cur().clone();
        let Tok::Ident(kw) = &t.tok else {
            return self.expr_statement();
        };
        match kw.as_str() {
            "in" => self.input(),
            "out" => self.output(),
            "type" => self.type_decl(),
            "let" => self.let_statement(),
            "frame" => self.frame(),
            "state" => self.state(),
            "repeat" => self.counted_zone(ZoneKind::Repeat),
            "passes" => self.counted_zone(ZoneKind::Passes),
            "simulate" => self.simulate(),
            "compute" => self.compute(attrs),
            "delete" => {
                self.next();
                Ok(StmtKind::Delete(self.ident("the name to delete")?))
            }
            "rename" => self.rename(),
            "group" => Err(syntax(
                t.pos,
                "a group can't be inside another; close the group with \"}\" first",
            )),
            _ => {
                if let Some(message) = refused_keyword(kw) {
                    return Err(unsupported(t.pos, message));
                }
                if self.assign_ahead() {
                    return self.assignment();
                }
                self.expr_statement()
            }
        }
    }

    fn expr_statement(&mut self) -> R<StmtKind> {
        Ok(StmtKind::Expr(self.expr()?))
    }

    /// The fix for an attribute that follows a statement: attributes come before
    /// it, so the message shows the line with the attribute moved in front.
    fn attribute_fix(&mut self, start: usize) -> (Pos, String) {
        let at = self.cur().clone();
        let line_end = self.source[at.start..]
            .find('\n')
            .map_or(self.source.len(), |i| at.start + i);
        let attr = self.source[at.start..line_end]
            .split("//")
            .next()
            .unwrap_or_default()
            .trim_end();
        let head = self.source[start..at.start].trim_end();
        (
            at.pos,
            format!("attributes go before the statement, not after it; write `{attr} {head}`"),
        )
    }

    /// The fix for a label written after an input's default: the label comes
    /// before it, so the message shows the line in that order.
    /// The edit rewrites the line from its start through the label, to the fixed order.
    fn label_fix(&mut self, start: usize, equals: Option<usize>) -> (Pos, String, TextEdit) {
        let label = self.cur().clone();
        let head_end = equals.unwrap_or(label.start);
        let head = self.source[start..head_end].trim_end();
        let label_text = &self.source[label.start..label.end];
        let fixed = match equals {
            Some(at) => {
                let default = self.source[at + 1..label.start].trim();
                format!("{head} {label_text} = {default}")
            }
            None => format!("{head} {label_text}"),
        };
        let start_pos = self.pos_at(start).unwrap_or(label.pos);
        let label_end = Pos {
            line: label.pos.line,
            column: label.pos.column + label_text.chars().count() as u32,
        };
        let edit = TextEdit {
            start: start_pos,
            end: label_end,
            text: fixed.clone(),
        };
        (
            label.pos,
            format!("the label comes before the default; write `{fixed}`"),
            edit,
        )
    }

    fn input(&mut self) -> R<StmtKind> {
        let start = self.next().start;
        let name = self.binding("a name for the input")?;
        self.expect_op(":", "write `in name: type`")?;
        let ty = self.ty()?;
        let mut label = self.opt_str();
        let mut equals = None;
        let default = if self.is_op("=") {
            equals = Some(self.next().start);
            Some(self.expr()?)
        } else {
            None
        };
        if equals.is_some() && matches!(self.tok(), Tok::Str(_)) {
            let (at, fix, edit) = self.label_fix(start, equals);
            if label.is_some() {
                return Err(syntax(
                    at,
                    "an input has one label; keep the one before the default",
                ));
            }
            self.note_with_edit(at, fix, edit);
            label = self.opt_str();
        }
        Ok(StmtKind::Input(Input {
            name,
            ty,
            label,
            default,
        }))
    }

    fn output(&mut self) -> R<StmtKind> {
        self.next();
        let name = self.binding("a name for the output")?;
        let ty = if self.eat_op(":") {
            let ty = self.ty()?;
            Some(ty)
        } else {
            None
        };
        let label = self.opt_str();
        let value = if self.eat_op("=") {
            Some(self.expr()?)
        } else {
            None
        };
        Ok(StmtKind::Output(Output {
            name,
            ty,
            label,
            value,
        }))
    }

    fn type_decl(&mut self) -> R<StmtKind> {
        self.next();
        let name = self.binding("a name for the type")?;
        self.expect_op("=", "write `type T = f32 | vec3f`")?;
        let ty = self.ty()?;
        Ok(StmtKind::TypeDecl { name, ty })
    }

    fn let_statement(&mut self) -> R<StmtKind> {
        let let_tok = self.next();
        if self.is_kw("mut") {
            return Err(unsupported(
                let_tok.pos,
                "\"let mut\" isn't supported; use `let`, or `state` inside a zone",
            ));
        }
        let name = self.binding("a name after \"let\"")?;
        self.expect_op("=", "write `let name = value`")?;
        let value = self.expr()?;
        Ok(StmtKind::Let { name, value })
    }

    fn frame(&mut self) -> R<StmtKind> {
        self.next();
        let title = self.opt_str();
        let text = self.opt_str();
        let body = self.block()?;
        Ok(StmtKind::Frame(Frame { title, text, body }))
    }

    fn state(&mut self) -> R<StmtKind> {
        self.next();
        let name = self.binding("a name for the state")?;
        self.expect_op(":", "write `state name: type = initial`")?;
        let ty = self.ty()?;
        let init = if self.eat_op("=") {
            Some(self.expr()?)
        } else {
            None
        };
        Ok(StmtKind::State { name, ty, init })
    }

    fn counted_zone(&mut self, kind: ZoneKind) -> R<StmtKind> {
        self.next();
        let count = self.expr()?;
        self.expect_kw("as", "write `repeat <count> as i { … }`")?;
        let clock = self.binding("a name after \"as\"")?;
        let body = self.block()?;
        Ok(StmtKind::Zone(Zone {
            kind,
            count: Some(count),
            clock: Some(clock),
            body,
        }))
    }

    fn simulate(&mut self) -> R<StmtKind> {
        self.next();
        self.expect_kw("as", "write `simulate as dt { … }`")?;
        let clock = self.binding("a name after \"as\"")?;
        let body = self.block()?;
        Ok(StmtKind::Zone(Zone {
            kind: ZoneKind::Simulate,
            count: None,
            clock: Some(clock),
            body,
        }))
    }

    fn compute(&mut self, attrs: &mut Vec<Attr>) -> R<StmtKind> {
        self.next();
        attrs.extend(self.attrs()?);
        let clock = if self.is_kw("as") {
            self.next();
            Some(self.binding("a name after \"as\"")?)
        } else {
            None
        };
        let body = self.block()?;
        Ok(StmtKind::Zone(Zone {
            kind: ZoneKind::Compute,
            count: None,
            clock,
            body,
        }))
    }

    fn rename(&mut self) -> R<StmtKind> {
        self.next();
        let from = self.ident("the name to rename")?;
        self.expect_kw("to", "write `rename old to new`")?;
        let to = self.binding("the new name")?;
        Ok(StmtKind::Rename { from, to })
    }

    /// True when the statement starts `name = …`, `name += …`, `name.socket = …`
    /// or `name[index] = …`.
    fn assign_ahead(&self) -> bool {
        let mut i = self.pos;
        if !matches!(self.toks[i].tok, Tok::Ident(_)) {
            return false;
        }
        i += 1;
        if matches!(self.toks.get(i).map(|t| &t.tok), Some(Tok::Op("."))) {
            if !matches!(self.toks.get(i + 1).map(|t| &t.tok), Some(Tok::Ident(_))) {
                return false;
            }
            i += 2;
        } else if matches!(self.toks.get(i).map(|t| &t.tok), Some(Tok::Op("["))) {
            let mut depth = 0usize;
            while let Some(tok) = self.toks.get(i).map(|t| &t.tok) {
                i += 1;
                match tok {
                    Tok::Op("[") => depth += 1,
                    Tok::Op("]") => depth -= 1,
                    Tok::Eof => return false,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
            }
        }
        matches!(self.toks.get(i).map(|t| &t.tok), Some(Tok::Op(op)) if ASSIGN_OPS.contains(op))
    }

    fn assignment(&mut self) -> R<StmtKind> {
        let name = self.ident("a name")?;
        let socket = if self.eat_op(".") {
            Some(self.ident("a socket name")?)
        } else {
            None
        };
        let index = if self.eat_op("[") {
            self.nl_ignore_push();
            let index = self.expr()?;
            self.expect_op("]", "close the index with \"]\"")?;
            self.nl_ignore_pop();
            Some(Box::new(index))
        } else {
            None
        };
        let t = self.next();
        let Tok::Op(op) = t.tok else {
            unreachable!("assign_ahead checked the operator");
        };
        let op = match op {
            "=" => AssignOp::Set,
            "+=" => AssignOp::Compound(BinOp::Add),
            "-=" => AssignOp::Compound(BinOp::Sub),
            "*=" => AssignOp::Compound(BinOp::Mul),
            "/=" => AssignOp::Compound(BinOp::Div),
            "%=" => AssignOp::Compound(BinOp::Rem),
            "&=" => AssignOp::Compound(BinOp::BitAnd),
            "|=" => AssignOp::Compound(BinOp::BitOr),
            "^=" => AssignOp::Compound(BinOp::BitXor),
            "<<=" => AssignOp::Compound(BinOp::Shl),
            _ => AssignOp::Compound(BinOp::Shr),
        };
        let value = self.expr()?;
        Ok(StmtKind::Assign {
            target: Target {
                name,
                socket,
                index,
            },
            op,
            value,
        })
    }
}

/// Keywords that are refused wherever they start an expression or a statement.
pub(crate) fn refused_keyword(kw: &str) -> Option<&'static str> {
    Some(match kw {
        "const" => "\"const\" isn't supported; use `let name = value`",
        "for" => "\"for\" loops aren't supported; use `repeat <count> as i { … }`",
        "while" => "\"while\" loops aren't supported; use `repeat <count> as i { … }`",
        "loop" => "\"loop\" isn't supported; use `repeat <count> as i { … }`",
        "if" => "\"if\" isn't supported; use `select(f, t, cond)` or `match`",
        "fn" => "\"fn\" isn't supported; define a group",
        "var" => "\"var\" isn't supported; use `let`, or `state` inside a zone",
        "struct" => "\"struct\" isn't supported; use several outputs",
        _ => return None,
    })
}

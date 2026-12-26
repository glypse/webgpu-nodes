//! The analysis of one text: its diagnostics, the groups it builds, its semantic
//! tokens, and the answers an editor asks for (hover, definition, references, rename,
//! outline, quick fixes). It reads one text and knows nothing of transports; the
//! workspace (`crate::workspace`) joins the files of a project.
//!
//! Every position is a `Pos`: a 1-based line and a 1-based column in Unicode scalar
//! values. `position::LineIndex` converts to byte offsets and UTF-16 units.

pub mod position;
mod symbols;
mod tokens;

use std::collections::HashMap;
use std::sync::OnceLock;

use shader_graph::graph::{GraphModel, GroupEntry};
use shader_graph::nodes::registered;

use crate::ast::{File, Group, Item, Pos, Span, StmtKind};
use crate::edit::{self, Rebuilds};
use crate::error::{Code, Error, Note, TextEdit};
use crate::lexer::{Tok, Token, lex};
use crate::lower::{VariantReads, lower_file, names};
use crate::parser::parse_recovering;

pub use symbols::{Def, DefKind, Ref, RefKind, Symbols, Target};
pub use tokens::{SemanticToken, TokenKind};

use self::position::{LineIndex, contains};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    /// An accepted spelling: the text builds, and the hint names the editor's form.
    Hint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub span: Span,
    pub severity: Severity,
    /// The error's code, as `Code::as_str`, or `note`.
    pub code: &'static str,
    pub message: String,
    /// The edit that applies the form the message names.
    pub fix: Option<TextEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    pub span: Span,
    /// Plain text: a declaration or a signature, one line each.
    pub text: String,
}

/// One entry of a file's outline: a group with its interface and bindings, or a
/// binding, with the span of its whole statement and of its name.
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    pub name: String,
    pub kind: DefKind,
    pub span: Span,
    pub selection: Span,
    pub children: Vec<Outline>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameError {
    /// The name at the position isn't a binding that can be renamed.
    NotRenameable(String),
    /// The new name isn't a valid binding name, or it's taken.
    InvalidName(String),
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameError::NotRenameable(name) if name.is_empty() => {
                f.write_str("nothing to rename here: put the cursor on a let, state or index")
            }
            RenameError::NotRenameable(name) => {
                write!(
                    f,
                    "\"{name}\" is the group's interface, and renaming it would change its socket; rename a let or state instead"
                )
            }
            RenameError::InvalidName(message) => f.write_str(message),
        }
    }
}

#[derive(Debug)]
pub struct Analysis {
    text: String,
    file: File,
    symbols: Symbols,
    diagnostics: Vec<Diagnostic>,
    entries: Vec<GroupEntry>,
    tokens: Vec<SemanticToken>,
}

impl Analysis {
    /// Analyses a group file. Its groups may call the groups in `earlier`, the entries
    /// of the other files of its project. Never fails: whatever parses is kept, and a
    /// group with a syntax error is not built, so its errors stand alone.
    pub fn analyze(text: &str, earlier: &[GroupEntry]) -> Analysis {
        Self::of(text, Some(earlier))
    }

    /// The analysis of a text whose groups aren't built: its syntax errors, names and
    /// tokens, and no entries.
    pub(crate) fn unbuilt(text: &str) -> Analysis {
        Self::of(text, None)
    }

    fn of(text: &str, earlier: Option<&[GroupEntry]>) -> Analysis {
        let index = LineIndex::new(text);
        let lexed = lex(text);
        let (file, errors) = parse_recovering(text);
        let mut symbols = symbols::collect(&file);

        let broken = broken_groups(&file, &errors);
        let mut reads = Vec::new();
        let (entries, notes, lowering_errors) = match earlier {
            Some(earlier) => lower_file(
                &file,
                earlier,
                |group| broken.contains(&group.id),
                &mut reads,
            ),
            None => Default::default(),
        };
        symbols.read_as_variants(&reads);
        let tokens = tokens::classify(&index, &lexed, &symbols);
        let broken_snake: Vec<String> = broken.iter().map(|id| names::snake(id)).collect();

        let mut diagnostics = Vec::new();
        for error in &errors {
            diagnostics.push(error_diagnostic(&index, &lexed.tokens, error));
        }
        for note in &notes {
            diagnostics.push(note_diagnostic(&index, &lexed.tokens, note));
        }
        for error in &lowering_errors {
            if is_unknown_call(&index, error, &broken_snake) {
                continue;
            }
            diagnostics.push(error_diagnostic(&index, &lexed.tokens, error));
        }
        diagnostics.sort_by_key(|d| (d.span.start, d.severity == Severity::Hint));

        Analysis {
            text: text.to_owned(),
            file,
            symbols,
            diagnostics,
            entries,
            tokens,
        }
    }

    /// Analyses a text edited in the Code pane: a document or a group block, lowered
    /// against the model's project at `path` exactly as `edit::compile` applies it, so
    /// the diagnostics are the ones Apply would report. Lowering runs only when the
    /// text parses; otherwise its syntax errors stand alone. Builds no entries.
    pub fn analyze_in_project(text: &str, model: &GraphModel, path: &[String]) -> Analysis {
        Self::analyze_in_project_reading(text, model, path, None).0
    }

    /// `analyze_in_project`, also returning the variant reads the check found: what
    /// `with_reads` needs to answer hover and definition without a check. `rebuilds`
    /// keeps the rebuilt groups for the next check of the same project.
    pub fn analyze_in_project_reading(
        text: &str,
        model: &GraphModel,
        path: &[String],
        rebuilds: Option<&Rebuilds>,
    ) -> (Analysis, VariantReads) {
        let index = LineIndex::new(text);
        let lexed = lex(text);
        let (file, errors) = parse_recovering(text);
        let mut symbols = symbols::collect(&file);

        let mut diagnostics: Vec<Diagnostic> = errors
            .iter()
            .map(|error| error_diagnostic(&index, &lexed.tokens, error))
            .collect();
        let mut notes = file.notes.clone();
        let mut reads = Vec::new();
        if errors.is_empty() {
            match edit::compile_reading(text, model, path, &mut reads, rebuilds) {
                Ok(edit) => notes = edit.notes,
                Err(found) => diagnostics.extend(
                    found
                        .iter()
                        .map(|error| error_diagnostic(&index, &lexed.tokens, error)),
                ),
            }
        }
        diagnostics.extend(
            notes
                .iter()
                .map(|note| note_diagnostic(&index, &lexed.tokens, note)),
        );
        symbols.read_as_variants(&reads);
        let tokens = tokens::classify(&index, &lexed, &symbols);
        diagnostics.sort_by_key(|d| (d.span.start, d.severity == Severity::Hint));

        let analysis = Analysis {
            text: text.to_owned(),
            file,
            symbols,
            diagnostics,
            entries: Vec::new(),
            tokens,
        };
        (analysis, reads)
    }

    /// The names of `text` with the variant `reads` of a check of the same text: what
    /// hover and definition resolve, without lowering the text again. No diagnostics,
    /// entries or tokens.
    pub fn with_reads(text: &str, reads: &[(Pos, String)]) -> Analysis {
        let (file, _) = parse_recovering(text);
        let mut symbols = symbols::collect(&file);
        symbols.read_as_variants(reads);
        Analysis {
            text: text.to_owned(),
            file,
            symbols,
            diagnostics: Vec::new(),
            entries: Vec::new(),
            tokens: Vec::new(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn symbols(&self) -> &Symbols {
        &self.symbols
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The groups this text builds, in order. A group with a syntax error is left out.
    pub fn entries(&self) -> &[GroupEntry] {
        &self.entries
    }

    /// Every token that has a kind, sorted by start. A token spanning lines (a raw
    /// string) is one entry; transports that need one line per token split it.
    pub fn tokens(&self) -> &[SemanticToken] {
        &self.tokens
    }

    /// The definition or reference under `pos`: the name it resolves to, and its span.
    pub fn target_at(&self, pos: Pos) -> Option<(Span, Target)> {
        for reference in &self.symbols.refs {
            if contains(reference.span, pos)
                && let Some(target) = &reference.target
            {
                return Some((reference.span, target.clone()));
            }
        }
        self.symbols
            .defs
            .iter()
            .enumerate()
            .find(|(_, def)| contains(def.span, pos))
            .map(|(index, def)| (def.span, Target::Def(index)))
    }

    /// Hover text for the name under `pos`: a binding's declaration, a group's
    /// signature, or a registry node's signature.
    pub fn hover(&self, pos: Pos) -> Option<Hover> {
        let (span, target) = self.target_at(pos)?;
        let text = match target {
            Target::Def(index) => self.describe_def(index),
            Target::Group(id) => self.describe_group(&id)?,
            Target::Node(name) => node_signature(&name)?,
        };
        Some(Hover { span, text })
    }

    fn describe_def(&self, index: usize) -> String {
        let def = &self.symbols.defs[index];
        let kind = match def.kind {
            DefKind::Group => return self.describe_group(&def.name).unwrap_or_default(),
            DefKind::Input => "input",
            DefKind::Output => "output",
            DefKind::Let => "let",
            DefKind::State => "state",
            DefKind::Iterator => "index",
            DefKind::TypeVar => "type",
            DefKind::Variant => "variant",
        };
        match &def.ty {
            Some(ty) => format!("{kind} {}: {ty}", def.name),
            None => format!("{kind} {}", def.name),
        }
    }

    /// `group std-luma (rgb: vec3f) -> luma`, from the group's interface.
    pub fn describe_group(&self, id: &str) -> Option<String> {
        let Item::Group(group) = self.group_item(id)? else {
            return None;
        };
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for stmt in &group.body {
            match &stmt.kind {
                StmtKind::Input(input) => inputs.push(format!("{}: {}", input.name.text, input.ty)),
                StmtKind::Output(output) => outputs.push(output.name.text.clone()),
                _ => {}
            }
        }
        let outputs = if outputs.is_empty() {
            String::new()
        } else {
            format!(" -> {}", outputs.join(", "))
        };
        Some(format!(
            "group {} ({}){outputs}",
            group.id,
            inputs.join(", ")
        ))
    }

    fn group_item(&self, id: &str) -> Option<&Item> {
        self.file.items.iter().find(|item| match item {
            Item::Group(group) => group.id == id,
            Item::Stmt(_) => false,
        })
    }

    /// The spans of every reference to the definition `index`, and of the definition itself.
    pub fn references_to(&self, index: usize, include_declaration: bool) -> Vec<Span> {
        let mut spans: Vec<Span> = self
            .symbols
            .refs
            .iter()
            .filter(|r| r.target == Some(Target::Def(index)))
            .map(|r| r.span)
            .collect();
        if include_declaration {
            spans.push(self.symbols.defs[index].span);
        }
        spans.sort();
        spans
    }

    /// The span of the binding a rename at `pos` would change: a `let`, a `state` or a
    /// zone's index. Inputs and outputs are the group's interface, and renaming one
    /// changes its socket, so they are refused.
    pub fn rename_target(&self, pos: Pos) -> Result<Span, RenameError> {
        let Some((_, Target::Def(index))) = self.target_at(pos) else {
            return Err(RenameError::NotRenameable(String::new()));
        };
        let def = &self.symbols.defs[index];
        match def.kind {
            DefKind::Let | DefKind::State | DefKind::Iterator => Ok(def.span),
            _ => Err(RenameError::NotRenameable(def.name.clone())),
        }
    }

    /// The edits renaming the binding at `pos` to `new_name`, its declaration included.
    pub fn rename(&self, pos: Pos, new_name: &str) -> Result<Vec<TextEdit>, RenameError> {
        let Some((_, Target::Def(index))) = self.target_at(pos) else {
            return Err(RenameError::NotRenameable(String::new()));
        };
        self.rename_target(pos)?;
        if !is_binding_name(new_name) {
            return Err(RenameError::InvalidName(format!(
                "\"{new_name}\" isn't a name; use letters, digits and _, starting with a letter"
            )));
        }
        if self.symbols.defs.iter().any(|d| d.name == new_name) {
            return Err(RenameError::InvalidName(format!(
                "\"{new_name}\" is already bound in this text; choose another name"
            )));
        }
        Ok(self
            .references_to(index, true)
            .into_iter()
            .map(|span| TextEdit::replacing(span, new_name))
            .collect())
    }

    /// The outline: each group with its interface, lets, states and zones.
    pub fn outline(&self) -> Vec<Outline> {
        let mut out = Vec::new();
        for (item_index, item) in self.file.items.iter().enumerate() {
            let Item::Group(group) = item else {
                continue;
            };
            let span = self.item_span(item_index);
            out.push(Outline {
                name: group.id.clone(),
                kind: DefKind::Group,
                span,
                selection: Span {
                    start: group.id_pos,
                    end: Pos {
                        line: group.id_pos.line,
                        column: group.id_pos.column + group.id.chars().count() as u32,
                    },
                },
                children: group_children(group),
            });
        }
        out
    }

    /// The span from an item's start to the next item's start, or to the text's end.
    fn item_span(&self, item_index: usize) -> Span {
        let start = match &self.file.items[item_index] {
            Item::Group(group) => group.pos,
            Item::Stmt(stmt) => stmt.pos,
        };
        let index = LineIndex::new(&self.text);
        let end = match self.file.items.get(item_index + 1) {
            Some(Item::Group(group)) => Pos {
                line: group.pos.line,
                column: 1,
            },
            Some(Item::Stmt(stmt)) => Pos {
                line: stmt.pos.line,
                column: 1,
            },
            None => index.pos(self.text.len()),
        };
        Span { start, end }
    }
}

/// The semantic tokens of `text`, without building its groups: what an editor highlights
/// on every keystroke. The same tokens as `Analysis::tokens`.
pub fn highlights(text: &str) -> Vec<SemanticToken> {
    let index = LineIndex::new(text);
    let lexed = lex(text);
    let (file, _) = parse_recovering(text);
    let symbols = symbols::collect(&file);
    tokens::classify(&index, &lexed, &symbols)
}

/// The kebab-case ids of the groups whose text has a syntax error. A group is
/// broken when an error lies from its line to the line of the item after it.
fn broken_groups(file: &File, errors: &[Error]) -> Vec<String> {
    let mut broken = Vec::new();
    for (index, item) in file.items.iter().enumerate() {
        let Item::Group(group) = item else {
            continue;
        };
        let start = group.pos;
        let end = match file.items.get(index + 1) {
            Some(Item::Group(next)) => next.pos,
            Some(Item::Stmt(next)) => next.pos,
            None => Pos {
                line: u32::MAX,
                column: 1,
            },
        };
        let hit = errors.iter().any(|e| {
            let at = Pos {
                line: e.line,
                column: e.column,
            };
            start <= at && at < end
        });
        if hit {
            broken.push(group.id.clone());
        }
    }
    broken
}

/// Whether an unknown-name error is a call to a group this text left out because it
/// is broken: the error's reason is the broken group, not the caller.
fn is_unknown_call(index: &LineIndex, error: &Error, broken_snake: &[String]) -> bool {
    if !matches!(error.code, Code::UnknownNode | Code::UnknownName) {
        return false;
    }
    let text = index.text();
    let offset = index.offset(Pos {
        line: error.line,
        column: error.column,
    });
    let word: String = text[offset..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    broken_snake.contains(&word)
}

fn error_diagnostic(index: &LineIndex, tokens: &[Token], error: &Error) -> Diagnostic {
    let at = Pos {
        line: error.line,
        column: error.column,
    };
    Diagnostic {
        span: token_span_in(index, tokens, at),
        severity: Severity::Error,
        code: error.code.as_str(),
        message: error.message.clone(),
        fix: None,
    }
}

fn note_diagnostic(index: &LineIndex, tokens: &[Token], note: &Note) -> Diagnostic {
    let at = Pos {
        line: note.line,
        column: note.column,
    };
    Diagnostic {
        span: token_span_in(index, tokens, at),
        severity: Severity::Hint,
        code: "note",
        message: note.message.clone(),
        fix: note.edit.clone(),
    }
}

/// The token that starts at `at`, or a point at `at` for a newline, the end of the
/// text, or a position between tokens.
fn token_span_in(index: &LineIndex, tokens: &[Token], at: Pos) -> Span {
    let token = tokens.iter().find(|t| t.pos == at);
    match token {
        Some(token) if !matches!(token.tok, Tok::Newline | Tok::Eof) => {
            index.span(token.start, token.end)
        }
        _ => Span { start: at, end: at },
    }
}

fn group_children(group: &Group) -> Vec<Outline> {
    let mut out = Vec::new();
    for stmt in &group.body {
        let (name, kind, ident) = match &stmt.kind {
            StmtKind::Input(input) => (input.name.text.clone(), DefKind::Input, &input.name),
            StmtKind::Output(output) => (output.name.text.clone(), DefKind::Output, &output.name),
            StmtKind::Let { name, .. } => (name.text.clone(), DefKind::Let, name),
            StmtKind::State { name, .. } => (name.text.clone(), DefKind::State, name),
            StmtKind::Zone(zone) => {
                let children: Vec<Outline> = zone
                    .body
                    .iter()
                    .filter_map(|s| match &s.kind {
                        StmtKind::State { name, .. } => Some(Outline {
                            name: name.text.clone(),
                            kind: DefKind::State,
                            span: stmt_span(s.pos, name.pos, name.text.chars().count()),
                            selection: symbols::ident_span(name),
                            children: Vec::new(),
                        }),
                        _ => None,
                    })
                    .collect();
                if children.is_empty() {
                    continue;
                }
                let head = zone_name(zone.kind);
                out.push(Outline {
                    name: head.to_owned(),
                    kind: DefKind::Iterator,
                    span: stmt_span(stmt.pos, stmt.pos, head.len()),
                    selection: Span {
                        start: stmt.pos,
                        end: stmt.pos,
                    },
                    children,
                });
                continue;
            }
            _ => continue,
        };
        out.push(Outline {
            name,
            kind,
            span: stmt_span(stmt.pos, ident.pos, ident.text.chars().count()),
            selection: symbols::ident_span(ident),
            children: Vec::new(),
        });
    }
    out
}

fn zone_name(kind: crate::ast::ZoneKind) -> &'static str {
    use crate::ast::ZoneKind;
    match kind {
        ZoneKind::Repeat => "repeat",
        ZoneKind::Passes => "passes",
        ZoneKind::Simulate => "simulate",
        ZoneKind::Compute => "compute",
    }
}

/// A statement's span: from its start to the end of its name, which is all an outline needs.
fn stmt_span(start: Pos, name: Pos, name_len: usize) -> Span {
    Span {
        start,
        end: Pos {
            line: name.line,
            column: name.column + name_len as u32,
        },
    }
}

/// The signature of each node type by its snake-case name. Built once: the registry
/// doesn't change while the process runs, and hover asks for one name at a time.
fn node_signatures() -> &'static HashMap<String, String> {
    static SIGNATURES: OnceLock<HashMap<String, String>> = OnceLock::new();
    SIGNATURES.get_or_init(|| {
        shader_graph::graph::group_text::signature_entries()
            .into_iter()
            .filter(|(_, key, _)| key.starts_with("node:"))
            .map(|(label, _, signature)| (label, signature))
            .collect()
    })
}

fn node_signature(name: &str) -> Option<String> {
    // The items of a curve's `points` and a ramp's `stops` are no nodes.
    match name {
        "point" => return Some("point(x, y, kind, left, right)".to_owned()),
        "stop" => return Some("stop(position, color)".to_owned()),
        _ => {}
    }
    let snake = names::snake(name);
    registered(&names::kebab(&snake))?;
    node_signatures().get(&snake).cloned()
}

/// A name a text may bind: a letter, then letters, digits and underscores, without
/// the reserved leading `_`, and not a keyword the grammar reads.
fn is_binding_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(
            name,
            "let"
                | "state"
                | "frame"
                | "repeat"
                | "passes"
                | "simulate"
                | "compute"
                | "render"
                | "match"
                | "type"
                | "delete"
                | "rename"
                | "as"
                | "to"
                | "enum"
                | "wgsl"
                | "group"
                | "in"
                | "out"
                | "true"
                | "false"
        )
}

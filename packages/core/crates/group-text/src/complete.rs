//! Completions for group text at a position: the nodes and library groups a
//! position can call, the sockets of the call it sits in, the variants of an enum
//! socket, and the names in scope. The text is read as tokens rather than parsed,
//! so a line that isn't finished yet still completes.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde_json::{Value, json};
use shader_graph::graph::GraphDocument;
use shader_graph::graph::GraphModel;
use shader_graph::graph::group_text::{
    node_handles, project_group_names, project_signature_entries, signature_entries, variant_key,
};
use shader_graph::library;
use shader_graph::nodes::registered;
use shader_graph::ramp::is_ramp_stop_id;
use shader_graph::types::{EnumVariant, InputControl, toggle_variants};

use crate::lexer::{Tok, Token, lex};
use crate::lower::names;

/// Keywords that take an expression after them, so a name or call may follow.
const EXPRESSION_KEYWORDS: [&str; 5] = ["repeat", "passes", "simulate", "compute", "match"];

/// Keywords that bind a name, which the word after them is.
const BINDING_KEYWORDS: [&str; 4] = ["let", "state", "in", "out"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Node,
    Group,
    Socket,
    Variant,
    Name,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Node => "node",
            Kind::Group => "group",
            Kind::Socket => "socket",
            Kind::Variant => "variant",
            Kind::Name => "name",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub kind: Kind,
    pub detail: Option<String>,
}

impl Completion {
    /// `{ label, kind, detail? }`.
    pub fn to_json(&self) -> Value {
        let mut out = json!({ "label": self.label, "kind": self.kind.as_str() });
        if let Some(detail) = &self.detail {
            out["detail"] = json!(detail);
        }
        out
    }
}

/// The byte offset of a UTF-16 offset, as editors count positions. `None` when it
/// is past the text or inside a character.
pub fn byte_offset(text: &str, utf16: usize) -> Option<usize> {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units == utf16 {
            return Some(byte);
        }
        if units > utf16 {
            return None;
        }
        units += ch.len_utf16();
    }
    (units == utf16).then_some(text.len())
}

/// The completions at byte `offset` of `text`, for an edit of the document at `path`.
/// Nothing in a comment, and nothing after a `.` or a `:`.
pub fn complete(text: &str, offset: usize, model: &GraphModel, path: &[String]) -> Vec<Completion> {
    if !text.is_char_boundary(offset) {
        return Vec::new();
    }
    let before = &text[..offset];
    let lexed = lex(before);
    let line = u32::try_from(before.matches('\n').count() + 1).unwrap_or(u32::MAX);
    if lexed.comments.iter().any(|c| c.pos.line == line) {
        return Vec::new();
    }
    let mut tokens: Vec<Token> = lexed
        .tokens
        .into_iter()
        .filter(|t| t.tok != Tok::Eof)
        .collect();
    if let Some(last) = tokens.last()
        && matches!(last.tok, Tok::Ident(_))
        && last.end == offset
    {
        tokens.pop();
    }
    let significant: Vec<&Token> = tokens.iter().filter(|t| t.tok != Tok::Newline).collect();

    let mut out = Vec::new();
    match context(&tokens, &significant, model) {
        Context::None => {}
        Context::Variants(variants) => out.extend(variants.iter().map(|v| Completion {
            label: variant_key(v),
            kind: Kind::Variant,
            detail: Some(v.label.clone()),
        })),
        Context::Statement => {
            out.extend(callables().iter().cloned());
            out.extend(project_groups(model, path));
        }
        Context::Expression => {
            out.extend(callables().iter().cloned());
            out.extend(project_groups(model, path));
            out.extend(names_in_scope(&significant, model, path));
        }
        Context::Arguments { callee } => {
            out.extend(sockets(&callee, model));
            out.extend(names_in_scope(&significant, model, path));
        }
        Context::Items { item } => out.push(Completion {
            label: item.to_owned(),
            kind: Kind::Node,
            detail: Some(item_signature(item).to_owned()),
        }),
        Context::Words(words) => out.extend(words.iter().map(|word| Completion {
            label: (*word).to_owned(),
            kind: Kind::Variant,
            detail: None,
        })),
    }
    out
}

/// What a curve's `points` and a ramp's `stops` list.
fn item_signature(item: &str) -> &'static str {
    if item == "point" {
        "point(x, y, kind, left, right)"
    } else {
        "stop(position, color)"
    }
}

/// The kinds of a curve's point, and the ends of a video, as names.
const POINT_KINDS: &[&str] = &["vector", "free", "aligned", "mirrored"];
const VIDEO_ENDS: &[&str] = &["loop", "hold", "transparent"];

/// The arguments a node takes besides its inputs and settings: what it holds.
fn held_arguments(callee: &str) -> &'static [(&'static str, &'static str)] {
    match callee {
        "curve" => &[("points", "the curve's points")],
        "color_ramp" => &[("stops", "the ramp's stops")],
        "image" | "audio_in" => &[("asset", "the asset, by id")],
        "video" => &[
            ("asset", "the asset, by id"),
            ("start", "project seconds at which the video starts"),
            ("speed", "video seconds per project second"),
            ("end", "what shows past its end"),
        ],
        _ => &[],
    }
}

enum Context {
    None,
    /// The start of a statement: a call that makes a node.
    Statement,
    /// A value: a call or a name.
    Expression,
    /// Inside the parentheses of `callee`, where a socket or a value goes.
    Arguments {
        callee: String,
    },
    /// After `socket =` for an enum socket.
    Variants(Vec<EnumVariant>),
    /// In a curve's `points` or a ramp's `stops`: the item that goes there.
    Items {
        item: &'static str,
    },
    /// Names that are not a node's variants: a point's kind, a video's end.
    Words(&'static [&'static str]),
}

fn context(raw: &[Token], significant: &[&Token], model: &GraphModel) -> Context {
    if let Some(open) = open_call(significant) {
        let Tok::Ident(callee) = &significant[open - 1].tok else {
            return Context::None;
        };
        let args = &significant[open + 1..];
        let n = args.len();
        if n >= 2
            && let (Tok::Ident(socket), Tok::Op("=")) = (&args[n - 2].tok, &args[n - 1].tok)
        {
            if callee == "video" && socket == "end" {
                return Context::Words(VIDEO_ENDS);
            }
            return match enum_variants(callee, socket, model) {
                Some(variants) => Context::Variants(variants),
                None => Context::Expression,
            };
        }
        // A point's third argument is its kind.
        let commas = args
            .iter()
            .filter(|t| matches!(t.tok, Tok::Op(",")))
            .count();
        if callee == "point"
            && commas == 2
            && matches!(args.last().map(|t| &t.tok), Some(Tok::Op(",")))
        {
            return Context::Words(POINT_KINDS);
        }
        return match args.last().map(|t| &t.tok) {
            None | Some(Tok::Op("(" | ",")) => Context::Arguments {
                callee: callee.clone(),
            },
            _ => Context::Expression,
        };
    }
    if let Some(item) = open_list(significant) {
        return Context::Items { item };
    }
    match raw.last().map(|t| &t.tok) {
        None | Some(Tok::Newline | Tok::Op("{" | "}" | ";")) => Context::Statement,
        Some(Tok::Op("." | ":" | ")" | "]")) => Context::None,
        Some(Tok::Op(_)) => Context::Expression,
        Some(Tok::Ident(word)) if EXPRESSION_KEYWORDS.contains(&word.as_str()) => {
            Context::Expression
        }
        _ => Context::None,
    }
}

/// The item a list the tokens end inside holds, when it is `points = [` or `stops = [`.
fn open_list(significant: &[&Token]) -> Option<&'static str> {
    let mut depth = 0usize;
    for (i, token) in significant.iter().enumerate().rev() {
        match token.tok {
            Tok::Op(")" | "]") => depth += 1,
            Tok::Op("[") if depth == 0 => {
                let named = i >= 2 && significant[i - 1].tok == Tok::Op("=");
                return match &significant[i.checked_sub(2)?].tok {
                    Tok::Ident(name) if named && name == "points" => Some("point"),
                    Tok::Ident(name) if named && name == "stops" => Some("stop"),
                    _ => None,
                };
            }
            Tok::Op("(" | "[") if depth == 0 => return None,
            Tok::Op("(" | "[") => depth -= 1,
            Tok::Op("{" | "}") => return None,
            _ => {}
        }
    }
    None
}

/// The index of the unclosed `(` the tokens end inside, when a name precedes it.
fn open_call(significant: &[&Token]) -> Option<usize> {
    let mut depth = 0usize;
    for (i, token) in significant.iter().enumerate().rev() {
        match token.tok {
            Tok::Op(")" | "]") => depth += 1,
            Tok::Op("(") if depth == 0 => {
                let named = i > 0 && matches!(significant[i - 1].tok, Tok::Ident(_));
                return named.then_some(i);
            }
            Tok::Op("[") if depth == 0 => return None,
            Tok::Op("(" | "[") => depth -= 1,
            Tok::Op("{" | "}") => return None,
            _ => {}
        }
    }
    None
}

/// The nodes and library groups a position can call. They don't change while the program
/// runs, so they're listed once.
static CALLABLES: LazyLock<Vec<Completion>> = LazyLock::new(|| {
    signature_entries()
        .into_iter()
        .map(|(name, key, signature)| Completion {
            label: name,
            kind: if key.starts_with("node:") {
                Kind::Node
            } else {
                Kind::Group
            },
            detail: Some(signature),
        })
        .collect()
});

fn callables() -> &'static [Completion] {
    &CALLABLES
}

/// The project's groups a call in the group at `path` can name: each group's signature,
/// except the group itself and those whose call would make a cycle with it.
fn project_groups(model: &GraphModel, path: &[String]) -> Vec<Completion> {
    let edited = model.definition_ref_at(path);
    project_signature_entries(model.project())
        .into_iter()
        .filter(|(_, key, _)| *key != edited && !reaches_group(model, key, &edited))
        .map(|(name, _, signature)| Completion {
            label: spelled_as_call(&name),
            kind: Kind::Group,
            detail: Some(signature),
        })
        .collect()
}

/// A group's text name spelled as a call: `my-sum` is `my_sum`.
fn spelled_as_call(name: &str) -> String {
    name.replace('-', "_")
}

/// Whether the group `from` contains a call to `target`, directly or through other groups.
fn reaches_group(model: &GraphModel, from: &str, target: &str) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![from.to_owned()];
    while let Some(current) = stack.pop() {
        if current == target {
            return true;
        }
        if !seen.insert(current.clone()) {
            continue;
        }
        if let Some(doc) = model.project().document(&current) {
            stack.extend(doc.group_refs().map(str::to_owned));
        }
    }
    false
}

/// The definition of the project's group that a call of `name` names.
fn project_definition<'a>(model: &'a GraphModel, name: &str) -> Option<&'a GraphDocument> {
    let key = project_group_names(model.project())
        .into_iter()
        .find(|(_, group)| *group == names::kebab(name))
        .map(|(key, _)| key)?;
    model.project().document(&key)
}

/// The sockets of a project group, a registry node or a library group, by the name the text uses.
fn sockets(callee: &str, model: &GraphModel) -> Vec<Completion> {
    if let Some(doc) = project_definition(model, callee) {
        return doc
            .inputs
            .iter()
            .filter_map(|h| {
                Some(Completion {
                    label: h.key.clone()?,
                    kind: Kind::Socket,
                    detail: Some(h.label.clone()),
                })
            })
            .collect();
    }
    if let Some(desc) = registered(&names::kebab(callee)).filter(|d| !d.dev) {
        // A ramp's stops are written in `stops`.
        let inputs = desc
            .inputs
            .iter()
            .filter(|input| !(desc.type_id == "color-ramp" && is_ramp_stop_id(&input.id)))
            .map(|input| Completion {
                label: input.id.clone(),
                kind: Kind::Socket,
                detail: Some(input.label.clone()),
            });
        let held = held_arguments(callee)
            .iter()
            .map(|(name, detail)| Completion {
                label: (*name).to_owned(),
                kind: Kind::Socket,
                detail: Some((*detail).to_owned()),
            });
        return inputs.chain(held).collect();
    }
    library_definition(callee)
        .map(|doc| {
            doc.inputs
                .iter()
                .filter_map(|h| {
                    Some(Completion {
                        label: h.key.clone()?,
                        kind: Kind::Socket,
                        detail: Some(h.label.clone()),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The variants of the enum socket `socket` of `callee`, when it is one.
fn enum_variants(callee: &str, socket: &str, model: &GraphModel) -> Option<Vec<EnumVariant>> {
    if let Some(doc) = project_definition(model, callee) {
        return doc
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(socket))
            .and_then(|h| h.variants.clone())
            .filter(|variants| *variants != toggle_variants());
    }
    if let Some(desc) = registered(&names::kebab(callee)).filter(|d| !d.dev) {
        return desc
            .inputs
            .iter()
            .find(|i| i.id.as_str() == socket)
            .and_then(|i| match &i.control {
                Some(InputControl::Enum { variants }) => Some(variants.clone()),
                _ => None,
            });
    }
    let doc = library_definition(callee)?;
    doc.inputs
        .iter()
        .find(|h| h.key.as_deref() == Some(socket))
        .and_then(|h| h.variants.clone())
        .filter(|variants| *variants != toggle_variants())
}

fn library_definition(callee: &str) -> Option<GraphDocument> {
    let id = format!("std-{}", names::kebab(callee));
    library::entries()
        .iter()
        .find(|e| e.id == id)
        .map(|e| GraphDocument::clone(e.definition()))
}

/// The names a binding in the text declares before the cursor, then the names and
/// handles of the nodes of the document at `path`.
fn names_in_scope(significant: &[&Token], model: &GraphModel, path: &[String]) -> Vec<Completion> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |label: &str| {
        if seen.insert(label.to_owned()) {
            out.push(Completion {
                label: label.to_owned(),
                kind: Kind::Name,
                detail: None,
            });
        }
    };
    for pair in significant.windows(2) {
        if let (Tok::Ident(keyword), Tok::Ident(name)) = (&pair[0].tok, &pair[1].tok)
            && BINDING_KEYWORDS.contains(&keyword.as_str())
        {
            push(name);
        }
    }
    let key = model.definition_ref_at(path);
    if let Some(doc) = model.project().document(&key) {
        let handles = node_handles(doc).unwrap_or_default();
        for node in doc.nodes() {
            if let Some(name) = &node.data.name {
                push(name);
            }
            if let Some(handle) = handles.get(&node.id) {
                push(handle);
            }
        }
    }
    out
}

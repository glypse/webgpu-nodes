//! Semantic tokens: what each piece of text is, for highlighting. Names take their
//! kind from what they resolve to; the rest comes from the lexer.

use std::collections::HashMap;

use crate::analysis::position::LineIndex;
use crate::analysis::symbols::{DefKind, RefKind, Symbols};
use crate::ast::{Pos, Span};
use crate::lexer::{Lexed, Tok};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    Type,
    TypeParameter,
    Number,
    String,
    Comment,
    Operator,
    Decorator,
    Function,
    Variable,
    Parameter,
    Property,
    EnumMember,
    Class,
}

impl TokenKind {
    /// The name the editor and LSP clients use for the kind.
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Keyword => "keyword",
            TokenKind::Type => "type",
            TokenKind::TypeParameter => "typeParameter",
            TokenKind::Number => "number",
            TokenKind::String => "string",
            TokenKind::Comment => "comment",
            TokenKind::Operator => "operator",
            TokenKind::Decorator => "decorator",
            TokenKind::Function => "function",
            TokenKind::Variable => "variable",
            TokenKind::Parameter => "parameter",
            TokenKind::Property => "property",
            TokenKind::EnumMember => "enumMember",
            TokenKind::Class => "class",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticToken {
    pub span: Span,
    pub kind: TokenKind,
    /// Where the name is declared, not used.
    pub declaration: bool,
}

/// The words the grammar reserves where a statement or expression can start with them.
const KEYWORDS: [&str; 20] = [
    "group", "in", "out", "let", "state", "frame", "repeat", "passes", "simulate", "compute",
    "render", "match", "type", "delete", "rename", "as", "to", "enum", "wgsl", "true",
];

const OPERATORS: [&str; 30] = [
    "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "!", "&", "|", "^", "~",
    "<<", ">>", "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "->",
];

pub(crate) fn classify(index: &LineIndex, lexed: &Lexed, symbols: &Symbols) -> Vec<SemanticToken> {
    let resolved = resolved_kinds(symbols);
    let mut out = Vec::new();
    let mut previous: Option<&Tok> = None;
    for token in &lexed.tokens {
        let kind = match &token.tok {
            Tok::Ident(text) => {
                let at = index.pos(token.start);
                if let Some(found) = resolved.get(&at) {
                    Some(*found)
                } else if matches!(previous, Some(Tok::Op("@"))) {
                    Some((TokenKind::Decorator, false))
                } else if KEYWORDS.contains(&text.as_str()) {
                    Some((TokenKind::Keyword, false))
                } else if is_type_name(text) {
                    Some((TokenKind::Type, false))
                } else {
                    None
                }
            }
            Tok::Number(_) => Some((TokenKind::Number, false)),
            Tok::Str(_) | Tok::RawStr(_) => Some((TokenKind::String, false)),
            Tok::Op(op) if OPERATORS.contains(op) => Some((TokenKind::Operator, false)),
            _ => None,
        };
        previous = Some(&token.tok);
        if let Some((kind, declaration)) = kind {
            out.push(SemanticToken {
                span: index.span(token.start, token.end),
                kind,
                declaration,
            });
        }
    }
    for comment in &lexed.comments {
        out.push(SemanticToken {
            span: Span {
                start: comment.pos,
                end: index.line_end_pos(comment.pos.line),
            },
            kind: TokenKind::Comment,
            declaration: false,
        });
    }
    out.sort_by_key(|t| t.span.start);
    out
}

fn is_type_name(text: &str) -> bool {
    matches!(
        text,
        "f32" | "i32" | "u32" | "bool" | "texture" | "array" | "buffer" | "f16"
    ) || text.strip_prefix("vec").is_some_and(|rest| {
        rest.len() == 2 && rest.starts_with(['2', '3', '4']) && rest.ends_with(['f', 'i', 'u', 'h'])
    })
}

/// The kind of every name the symbols resolved, by where it starts.
fn resolved_kinds(symbols: &Symbols) -> HashMap<Pos, (TokenKind, bool)> {
    let mut kinds = HashMap::new();
    for def in &symbols.defs {
        let kind = match def.kind {
            DefKind::Group => TokenKind::Class,
            DefKind::Input
            | DefKind::Output
            | DefKind::Let
            | DefKind::State
            | DefKind::Iterator => TokenKind::Variable,
            DefKind::TypeVar => TokenKind::TypeParameter,
            DefKind::Variant => TokenKind::EnumMember,
        };
        kinds.entry(def.span.start).or_insert((kind, true));
    }
    for reference in &symbols.refs {
        let kind = match reference.kind {
            RefKind::Read | RefKind::Write => TokenKind::Variable,
            RefKind::Call => TokenKind::Function,
            RefKind::Socket => TokenKind::Parameter,
            RefKind::Member => TokenKind::Property,
            RefKind::Type => TokenKind::TypeParameter,
            RefKind::Variant => TokenKind::EnumMember,
        };
        kinds.entry(reference.span.start).or_insert((kind, false));
    }
    kinds
}

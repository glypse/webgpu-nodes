//! Conversions between the core's positions and LSP's: a core `Pos` is a line and a
//! scalar-value column from 1, LSP's `Position` a line and a UTF-16 column from 0.

use group_text::analysis::position::LineIndex;
use group_text::analysis::{Diagnostic, Outline, SemanticToken, Severity, TokenKind};
use group_text::ast::{Pos, Span};
use lsp_types::{DocumentSymbol, Position, Range, SemanticToken as LspToken, SymbolKind};

/// The token types the server declares, in the order their indices are sent.
pub const TOKEN_TYPES: [&str; 14] = [
    "keyword",
    "type",
    "typeParameter",
    "number",
    "string",
    "comment",
    "operator",
    "decorator",
    "function",
    "variable",
    "parameter",
    "property",
    "enumMember",
    "class",
];

const DECLARATION: u32 = 1;

pub fn to_position(index: &LineIndex, pos: Pos) -> Position {
    let (line, character) = index.to_utf16(pos);
    Position { line, character }
}

pub fn from_position(index: &LineIndex, position: Position) -> Pos {
    index.from_utf16(position.line, position.character)
}

pub fn to_range(index: &LineIndex, span: Span) -> Range {
    Range {
        start: to_position(index, span.start),
        end: to_position(index, span.end),
    }
}

pub fn to_diagnostic(index: &LineIndex, diagnostic: &Diagnostic) -> lsp_types::Diagnostic {
    lsp_types::Diagnostic {
        range: to_range(index, diagnostic.span),
        severity: Some(match diagnostic.severity {
            Severity::Error => lsp_types::DiagnosticSeverity::ERROR,
            Severity::Hint => lsp_types::DiagnosticSeverity::HINT,
        }),
        code: Some(lsp_types::NumberOrString::String(
            diagnostic.code.to_owned(),
        )),
        source: Some("wgn".to_owned()),
        message: diagnostic.message.clone(),
        ..Default::default()
    }
}

/// The tokens as LSP's relative encoding: one entry per line a token covers, with
/// deltas from the previous token and lengths in UTF-16 units.
pub fn encode_tokens(index: &LineIndex, tokens: &[SemanticToken]) -> Vec<LspToken> {
    let mut data = Vec::new();
    let (mut last_line, mut last_start) = (0u32, 0u32);
    for token in tokens {
        let Some(kind) = type_index(token.kind) else {
            continue;
        };
        let modifiers = if token.declaration { DECLARATION } else { 0 };
        for line in token.span.start.line..=token.span.end.line {
            let first = if line == token.span.start.line {
                token.span.start
            } else {
                Pos { line, column: 1 }
            };
            let last = if line == token.span.end.line {
                token.span.end
            } else {
                index.line_end_pos(line)
            };
            let start = to_position(index, first);
            let end = to_position(index, last);
            let length = end.character.saturating_sub(start.character);
            if length == 0 {
                continue;
            }
            let delta_line = start.line - last_line;
            let delta_start = if delta_line == 0 {
                start.character - last_start
            } else {
                start.character
            };
            data.push(LspToken {
                delta_line,
                delta_start,
                length,
                token_type: kind,
                token_modifiers_bitset: modifiers,
            });
            last_line = start.line;
            last_start = start.character;
        }
    }
    data
}

fn type_index(kind: TokenKind) -> Option<u32> {
    TOKEN_TYPES
        .iter()
        .position(|name| *name == kind.as_str())
        .map(|index| index as u32)
}

pub fn to_symbols(index: &LineIndex, outline: &[Outline]) -> Vec<DocumentSymbol> {
    outline
        .iter()
        .map(|entry| {
            #[allow(deprecated)]
            DocumentSymbol {
                name: entry.name.clone(),
                detail: None,
                kind: symbol_kind(entry),
                tags: None,
                deprecated: None,
                range: to_range(index, entry.span),
                selection_range: to_range(index, entry.selection),
                children: Some(to_symbols(index, &entry.children)),
            }
        })
        .collect()
}

fn symbol_kind(entry: &Outline) -> SymbolKind {
    use group_text::analysis::DefKind;
    match entry.kind {
        DefKind::Group => SymbolKind::CLASS,
        DefKind::Input | DefKind::Output => SymbolKind::PROPERTY,
        DefKind::Iterator => SymbolKind::NAMESPACE,
        _ => SymbolKind::VARIABLE,
    }
}

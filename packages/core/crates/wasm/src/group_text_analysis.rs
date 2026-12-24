//! The group text analysis the Code pane reads. Positions cross as UTF-16 code units,
//! the editor's units, and each answer is JSON.

use group_text::Analysis;
use group_text::analysis::highlights;
use group_text::analysis::position::LineIndex;
use group_text::ast::Pos;
use group_text::complete::byte_offset;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

use crate::{Core, parse, to_text};

/// The variant reads of a text's last full check, kept while the text, its path and the
/// project's content stay the same: hover and definition answer from them without a check.
pub(crate) struct TextReads {
    text: String,
    path: Vec<String>,
    revision: u64,
    reads: Vec<(Pos, String)>,
}

/// The highlighting tokens of `text` as `[from, to, kind, declaration]` tuples, sorted,
/// where `kind` is the token kind's name (`keyword`, `variable`, `comment`, ...).
#[wasm_bindgen(js_name = groupTextHighlights)]
pub fn group_text_highlights(text: &str) -> String {
    let index = LineIndex::new(text);
    let tokens: Vec<Value> = highlights(text)
        .iter()
        .map(|token| {
            json!([
                index.utf16_offset(token.span.start),
                index.utf16_offset(token.span.end),
                token.kind.as_str(),
                token.declaration,
            ])
        })
        .collect();
    Value::Array(tokens).to_string()
}

#[wasm_bindgen]
impl Core {
    /// The analysis of `text` at `path` by a full check, which is kept for `named`.
    fn checked(&self, text: &str, path: &[String]) -> Analysis {
        let (analysis, reads) =
            Analysis::analyze_in_project_reading(text, &self.model, path, Some(&self.rebuilds));
        *self.text_reads.borrow_mut() = Some(TextReads {
            text: text.to_owned(),
            path: path.to_vec(),
            revision: self.model.project().content_revision(),
            reads,
        });
        analysis
    }

    /// The names of `text` at `path` for hover and definition: the kept reads of the last
    /// check when it was of this text, path and content; a full check otherwise.
    fn named(&self, text: &str, path: &[String]) -> Analysis {
        let revision = self.model.project().content_revision();
        if let Some(held) = self.text_reads.borrow().as_ref()
            && held.text == text
            && held.path == path
            && held.revision == revision
        {
            return Analysis::with_reads(text, &held.reads);
        }
        self.checked(text, path)
    }

    /// The diagnostics of `text` at the document or group `path_json`, lowered as Apply
    /// lowers them: `[{ from, to, severity: "error" | "hint", code, message, fix? }]`,
    /// where `fix` is `{ from, to, text }` replacing the spelling with the one it names.
    #[wasm_bindgen(js_name = groupTextDiagnostics)]
    pub fn group_text_diagnostics(&self, text: &str, path_json: &str) -> Result<String, JsError> {
        let path: Vec<String> = parse(path_json, "path")?;
        let analysis = self.checked(text, &path);
        let index = LineIndex::new(text);
        let items: Vec<Value> = analysis
            .diagnostics()
            .iter()
            .map(|d| {
                let mut out = json!({
                    "from": index.utf16_offset(d.span.start),
                    "to": index.utf16_offset(d.span.end),
                    "severity": match d.severity {
                        group_text::analysis::Severity::Error => "error",
                        group_text::analysis::Severity::Hint => "hint",
                    },
                    "code": d.code,
                    "message": d.message,
                });
                if let Some(fix) = &d.fix {
                    out["fix"] = json!({
                        "from": index.utf16_offset(fix.start),
                        "to": index.utf16_offset(fix.end),
                        "text": fix.text,
                    });
                }
                out
            })
            .collect();
        to_text(&Value::Array(items))
    }

    /// The hover at the UTF-16 `offset` of `text`: `{ from, to, text }`, or `null`.
    #[wasm_bindgen(js_name = groupTextHover)]
    pub fn group_text_hover(
        &self,
        text: &str,
        offset: u32,
        path_json: &str,
    ) -> Result<String, JsError> {
        let path: Vec<String> = parse(path_json, "path")?;
        let Some(at) = position_at(text, offset) else {
            return to_text(&Value::Null);
        };
        let analysis = self.named(text, &path);
        let index = LineIndex::new(text);
        match analysis.hover(at) {
            Some(hover) => to_text(&json!({
                "from": index.utf16_offset(hover.span.start),
                "to": index.utf16_offset(hover.span.end),
                "text": hover.text,
            })),
            None => to_text(&Value::Null),
        }
    }

    /// The definition of the name at the UTF-16 `offset` of `text`, within the text:
    /// `{ from, to }` of the binding it resolves to, or `null`.
    #[wasm_bindgen(js_name = groupTextDefinition)]
    pub fn group_text_definition(
        &self,
        text: &str,
        offset: u32,
        path_json: &str,
    ) -> Result<String, JsError> {
        let path: Vec<String> = parse(path_json, "path")?;
        let Some(at) = position_at(text, offset) else {
            return to_text(&Value::Null);
        };
        let analysis = self.named(text, &path);
        let index = LineIndex::new(text);
        match analysis.target_at(at) {
            Some((_, group_text::analysis::Target::Def(found))) => {
                let span = analysis.symbols().defs[found].span;
                to_text(&json!({
                    "from": index.utf16_offset(span.start),
                    "to": index.utf16_offset(span.end),
                }))
            }
            _ => to_text(&Value::Null),
        }
    }
}

/// The position of a UTF-16 offset of `text`, or `None` when it falls inside a character.
fn position_at(text: &str, offset: u32) -> Option<Pos> {
    let byte = byte_offset(text, offset as usize)?;
    Some(LineIndex::new(text).pos(byte))
}

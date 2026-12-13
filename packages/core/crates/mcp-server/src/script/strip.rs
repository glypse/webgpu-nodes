//! TypeScript to JavaScript: the types are removed with the Oxc parser and
//! transformer, and the printed code keeps a source map back to the
//! TypeScript, so a runtime error can name the script's own line.

use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_codegen::{Codegen, CodegenOptions};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};

/// JavaScript printed from TypeScript, with its line positions.
#[derive(Debug)]
pub struct Stripped {
    pub code: String,
    /// Each mapping token as `(generated line, generated column, source line)`,
    /// all zero-based.
    tokens: Vec<(u32, u32, u32)>,
}

impl Stripped {
    /// The one-based source line a one-based position in `code` came from.
    pub fn source_line(&self, line: u32, column: u32) -> Option<u32> {
        let at = (line.checked_sub(1)?, column.saturating_sub(1));
        self.tokens
            .iter()
            .filter(|(l, c, _)| (*l, *c) <= at)
            .max_by_key(|(l, c, _)| (*l, *c))
            .map(|(_, _, source)| source + 1)
    }
}

/// A TypeScript error: its message and the one-based line it is on.
#[derive(Debug)]
pub struct StripError {
    pub message: String,
    pub line: Option<u32>,
}

/// Strips the types of `source`, a module named `name`.
pub fn strip(name: &str, source: &str) -> Result<Stripped, StripError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts().with_module(true)).parse();
    if let Some(error) = parsed.diagnostics.first() {
        let line = error
            .labels
            .first()
            .map(|label| line_of(source, label.offset()));
        return Err(StripError {
            message: error.message.to_string(),
            line,
        });
    }
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new()
        .build(&program)
        .semantic
        .into_scoping();
    let transformed = Transformer::new(&allocator, Path::new(name), &TransformOptions::default())
        .build_with_scoping(scoping, &mut program);
    if let Some(error) = transformed.diagnostics.first() {
        return Err(StripError {
            message: error.message.to_string(),
            line: None,
        });
    }
    let options = CodegenOptions {
        source_map_path: Some(PathBuf::from(name)),
        ..CodegenOptions::default()
    };
    let printed = Codegen::new().with_options(options).build(&program);
    let tokens = printed
        .map
        .map(|map| {
            map.get_tokens()
                .map(|t| (t.get_dst_line(), t.get_dst_col(), t.get_src_line()))
                .collect()
        })
        .unwrap_or_default();
    Ok(Stripped {
        code: printed.code,
        tokens,
    })
}

/// The one-based line of a byte offset.
fn line_of(source: &str, offset: u32) -> u32 {
    let end = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(source.len());
    let newlines = source.as_bytes()[..end]
        .iter()
        .filter(|b| **b == b'\n')
        .count();
    u32::try_from(newlines + 1).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_types_and_keeps_lines() {
        let source = "import type { X } from \"./x\";\nconst a: number = 1;\nexport function f(p: string): string {\n  return p + a;\n}\n";
        let stripped = strip("script.ts", source).expect("strips");
        assert!(!stripped.code.contains(": number"));
        assert!(!stripped.code.contains("import"));
        assert!(stripped.code.contains("function f(p)"));
        // `return p + a` is on line 4 of the TypeScript.
        let line = stripped
            .code
            .lines()
            .position(|l| l.contains("return"))
            .expect("the return") as u32
            + 1;
        assert_eq!(stripped.source_line(line, 3), Some(4));
    }

    #[test]
    fn a_parse_error_names_its_line() {
        let error = strip("script.ts", "const a = 1;\nconst = ;\n").expect_err("fails");
        assert_eq!(error.line, Some(2));
    }
}

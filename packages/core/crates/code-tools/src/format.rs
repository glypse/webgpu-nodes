//! Formatting with Oxc's formatter and its default options.

use oxc_allocator::Allocator;
use oxc_formatter::{JsFormatOptions, format};
use oxc_parser::Source;
use oxc_span::SourceType;

/// A formatting failure: the parser's message.
#[derive(Debug)]
pub struct FormatError {
    pub message: String,
}

/// Formats `source`, a TypeScript module, with the formatter's defaults.
pub fn format_source(source: &str) -> Result<String, FormatError> {
    let allocator = Allocator::default();
    let source_type = SourceType::ts().with_module(true);
    let parsed = Source::from_str(source, source_type, &allocator);
    let formatted = format(parsed, JsFormatOptions::default())
        .result
        .map_err(|error| FormatError {
            message: error.to_string(),
        })?;
    let printer = formatted.print().map_err(|error| FormatError {
        message: error.to_string(),
    })?;
    Ok(printer.into_code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_typescript_script() {
        let formatted =
            format_source("const a:number=1\nexport   function f(p:string){return p+a}\n")
                .expect("formats");
        assert_eq!(
            formatted,
            "const a: number = 1;\nexport function f(p: string) {\n  return p + a;\n}\n"
        );
    }

    #[test]
    fn formatting_is_stable() {
        let once = format_source("const a:number=1\n").expect("formats");
        assert_eq!(format_source(&once).expect("formats"), once);
    }

    #[test]
    fn a_syntax_error_is_an_error() {
        assert!(format_source("const = ;").is_err());
    }
}

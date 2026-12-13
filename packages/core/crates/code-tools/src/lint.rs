//! Linting with Oxc's linter and its default rules (the `correctness` category).
//! Only a script that parses is linted, as the Oxc playground does.

use std::path::Path;
use std::sync::Arc;

use oxc_allocator::Allocator;
use oxc_linter::{
    ConfigStore, ConfigStoreBuilder, ContextSubHost, ContextSubHostOptions, ExternalPluginStore,
    LintOptions, Linter, ModuleRecord,
};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use serde::Serialize;

/// One problem a rule found, positioned in the editor's UTF-16 offsets.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    pub message: String,
    /// `error`, `warning` or `info`, as CodeMirror's lint shows them.
    pub severity: &'static str,
    /// The rule's name, such as `eslint(no-debugger)`, when it has one.
    pub rule: Option<String>,
    /// The one-based line the problem starts on.
    pub line: u32,
    pub from: u32,
    pub to: u32,
}

/// Lints `source`, a TypeScript module. Syntax errors come back as the
/// diagnostics, and no rule runs on a script that doesn't parse.
pub fn lint(source: &str) -> Vec<Diagnostic> {
    let allocator = Allocator::default();
    let source_type = SourceType::ts().with_module(true);
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        return parsed
            .diagnostics
            .iter()
            .map(|error| diagnostic(source, error, false))
            .collect();
    }
    let semantic = SemanticBuilder::new_linter()
        .build(&parsed.program)
        .semantic;
    let module_record = Arc::new(ModuleRecord::new(
        Path::new("script.ts"),
        &parsed.module_record,
        &semantic,
    ));
    let mut plugins = ExternalPluginStore::default();
    let config = ConfigStoreBuilder::default()
        .build(&mut plugins)
        .expect("the default lint config builds");
    let linter = Linter::new(
        LintOptions::default(),
        ConfigStore::new(config, Default::default(), plugins),
        None,
    );
    linter
        .run(
            Path::new("script.ts"),
            vec![ContextSubHost::new(
                semantic,
                module_record,
                0,
                ContextSubHostOptions::default(),
            )],
            &allocator,
        )
        .iter()
        .map(|message| diagnostic(source, &message.error, true))
        .collect()
}

/// The editor's view of an Oxc diagnostic: its span in UTF-16 offsets, and its line.
fn diagnostic(source: &str, error: &oxc_diagnostics::OxcDiagnostic, linted: bool) -> Diagnostic {
    let label = error.labels.first();
    let (start, end) = label.map_or((0, 0), |label| {
        let start = label.offset();
        (start, start + label.len())
    });
    let rule = linted.then(|| error.code.to_string());
    Diagnostic {
        message: error.message.to_string(),
        severity: match error.severity {
            oxc_diagnostics::Severity::Error => "error",
            oxc_diagnostics::Severity::Warning => "warning",
            oxc_diagnostics::Severity::Advice => "info",
        },
        rule,
        line: crate::line_of(source, start),
        from: crate::utf16_offset(source, start),
        to: crate::utf16_offset(source, end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_script_has_no_diagnostics() {
        let source = "export const a: number = 1;\n";
        assert!(lint(source).is_empty());
    }

    #[test]
    fn a_debugger_statement_is_reported_on_its_line() {
        let diagnostics = lint("export const a = 1;\ndebugger;\n");
        let found = diagnostics
            .iter()
            .find(|d| d.rule.as_deref().is_some_and(|r| r.contains("no-debugger")))
            .expect("no-debugger reports");
        assert_eq!(found.line, 2);
        assert_eq!(found.severity, "warning");
    }

    #[test]
    fn a_syntax_error_is_reported_and_no_rule_runs() {
        let diagnostics = lint("const = ;\ndebugger;\n");
        assert!(!diagnostics.is_empty());
        assert!(diagnostics.iter().all(|d| d.rule.is_none()));
        assert_eq!(diagnostics[0].line, 1);
    }

    #[test]
    fn offsets_count_utf16_units() {
        let source = "export const s = \"🙂\";\ndebugger;\n";
        let found = lint(source)
            .into_iter()
            .find(|d| d.rule.as_deref().is_some_and(|r| r.contains("no-debugger")))
            .expect("no-debugger reports");
        let line_start = source.find("debugger").expect("debugger");
        let expected = crate::utf16_offset(source, u32::try_from(line_start).expect("fits"));
        assert_eq!(found.from, expected);
        // The statement's span includes its semicolon.
        assert_eq!(found.to, expected + 9);
    }
}

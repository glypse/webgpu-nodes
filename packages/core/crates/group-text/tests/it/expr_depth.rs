//! Expressions nested past the parser's limit are an error, not a stack overflow.

fn nesting_errors(depth: usize) -> Vec<String> {
    let source = format!("group probe {{ out result = {}0.5 }}", "- ".repeat(depth));
    let (_, errors) = group_text::parse_recovering(&source);
    errors
        .into_iter()
        .map(|e| e.message)
        .filter(|message| message.contains("nested too deeply"))
        .collect()
}

#[test]
fn an_expression_nested_past_the_limit_is_an_error() {
    assert!(!nesting_errors(100_000).is_empty());
}

#[test]
fn an_expression_within_the_limit_parses() {
    assert!(nesting_errors(100).is_empty());
}

//! Lowering rules that the library's groups don't exercise on their own.

use group_text::build;
use shader_graph::types::InputValue;

fn defaults_of(source: &str) -> Vec<InputValue> {
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    entries[0].definition.defaults.values().copied().collect()
}

#[test]
fn integer_literals_fold_in_integers() {
    let defaults = defaults_of("group fold \"Fold\" {\n  in k: i32 = 7 / 2\n}\n");
    assert_eq!(defaults, vec![InputValue::from(3)]);
}

#[test]
fn float_literals_fold_in_floats() {
    let defaults = defaults_of("group fold \"Fold\" {\n  in k: f32 = 7 / 2.0\n}\n");
    assert_eq!(defaults, vec![InputValue::from(3.5)]);
}

#[test]
fn a_vector_argument_of_a_constructor_is_split_by_its_width() {
    let source = "group ctor \"Ctor\" {\n  in v: vec2f\n  out w = vec3f(v, 1)\n}\n";
    assert!(build(source).is_ok());
}

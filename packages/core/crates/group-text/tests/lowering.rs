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

#[test]
fn a_constructor_splits_a_vector_expression_by_the_type_the_core_infers() {
    let source = "group widths \"Widths\" {\n  in color: vec4f\n  in k: f32\n  out a = vec4f(color.xyz * k, color.w)\n  let s = color.xyz * k\n  out b = vec4f(s, 1)\n}\n";
    assert!(build(source).is_ok(), "{:?}", build(source).err());
}

#[test]
fn a_constructor_of_a_type_variable_says_its_type_isnt_known() {
    let source = "group generic \"Generic\" {\n  type T = f32 | vec2f\n  in v: T\n  out w = vec3f(v, 1)\n}\n";
    let errors = build(source).expect_err("the type of v isn't known here");
    assert!(
        errors[0].to_string().contains("isn't known"),
        "{}",
        errors[0]
    );
}

fn definition_of(source: &str) -> serde_json::Value {
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    serde_json::to_value(&entries[0].definition).expect("a definition serialises")
}

#[test]
fn a_single_output_read_by_name_is_the_same_value() {
    let bare = definition_of("group n \"N\" {\n  out x = resolution()\n}\n");
    let named = definition_of("group n \"N\" {\n  out x = resolution().resolution\n}\n");
    assert_eq!(bare, named);
}

#[test]
fn a_library_call_with_one_output_is_read_by_that_output() {
    let bare = definition_of("group n \"N\" {\n  in t: vec2f\n  out x = aspect_uv(t)\n}\n");
    let named =
        definition_of("group n \"N\" {\n  in t: vec2f\n  out x = aspect_uv(t).coordinates\n}\n");
    assert_eq!(bare, named);
}

fn errors_of(source: &str) -> Vec<String> {
    match build(source) {
        Ok(_) => panic!("built without errors"),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

const SAMPLE: &str = "group s \"S\" {\n  in tex: texture\n  out x = sample_texture(tex, uv(), ";

#[test]
fn an_enum_socket_takes_its_variant_by_name() {
    let by_name = definition_of(&format!("{SAMPLE}extension = mirror).color\n}}\n"));
    let by_value = definition_of(&format!("{SAMPLE}extension = 2).color\n}}\n"));
    assert_eq!(by_name, by_value);
}

#[test]
fn an_enum_socket_takes_its_variant_by_name_positionally() {
    let by_name = definition_of(&format!("{SAMPLE}0, mirror).color\n}}\n"));
    let by_value = definition_of(&format!("{SAMPLE}0, 2).color\n}}\n"));
    assert_eq!(by_name, by_value);
}

#[test]
fn an_unknown_variant_lists_the_choices() {
    let errors = errors_of(&format!("{SAMPLE}extension = wrap).color\n}}\n"));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("3:"), "{errors:?}");
    assert!(errors[0].contains(" unknown-option: "), "{errors:?}");
    assert!(
        errors[0].contains("clamp, repeat, mirror, transparent"),
        "{errors:?}"
    );
}

#[test]
fn an_enum_input_of_a_group_takes_its_variant_by_name() {
    let head = "group pick \"Pick\" {\n  in mode: enum { linear, squared = 4 } = linear\n  out m = mode\n}\n";
    let by_name = definition_of(&format!(
        "{head}group use \"Use\" {{\n  out x = pick(mode = squared).m\n}}\n"
    ));
    let by_value = definition_of(&format!(
        "{head}group use \"Use\" {{\n  out x = pick(mode = 4).m\n}}\n"
    ));
    assert_eq!(by_name, by_value);
}

#[test]
fn a_link_of_the_wrong_type_names_the_input_and_its_types() {
    let errors = errors_of("group n \"N\" {\n  in v: vec4f\n  out x = oklch_to_linear_rgb(v)\n}\n");
    assert_eq!(
        errors,
        vec!["3:11 type: oklch_to_linear_rgb's input \"oklch\" takes vec3f, not vec4f".to_owned()]
    );
}

#[test]
fn a_zone_item_size_can_read_the_clock() {
    let source = "group shrink \"Shrink\" {\n  in tex: texture\n  passes 3 as i {\n    @format(rgba16float) @size(scale(pow(0.5, f32(i)))) state image: texture = tex\n    image = sample_texture(image, uv()).color\n  }\n  out color = image\n}\n";
    assert!(build(source).is_ok(), "{:?}", build(source).err());
}

#[test]
fn sibling_zones_may_reuse_a_state_name() {
    let source = "group twice \"Twice\" {\n  in a: f32\n  repeat 2 as i {\n    state sum: f32 = a\n    sum += 1\n  }\n  repeat 3 as i {\n    state sum: f32 = a\n    sum += 2\n  }\n  out r = sum\n}\n";
    assert!(build(source).is_ok(), "{:?}", build(source).err());
}

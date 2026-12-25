//! Lowering rules that the library's groups don't exercise on their own.

use group_text::build;
use shader_graph::types::InputValue;

fn defaults_of(source: &str) -> Vec<InputValue> {
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    entries.entries[0]
        .definition
        .defaults
        .values()
        .copied()
        .collect()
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
    serde_json::to_value(&entries.entries[0].definition).expect("a definition serialises")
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

const PICK: &str = "group pick \"Pick\" {\n  in mode: enum { linear, squared, cubic } = linear\n  in x: f32 = 1\n  in v: vec3f\n  in i: i32\n  in direction: bool\n";

#[test]
fn a_match_on_an_enum_input_builds_with_alternatives_and_a_wildcard() {
    let source =
        format!("{PICK}  out r = match mode {{ linear => x, squared | cubic => x * x }}\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
    let source = format!("{PICK}  out r = match mode {{ squared => x * x, _ => 0 }}\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
}

#[test]
fn a_wildcard_gives_the_variants_it_is_left_with_the_same_value_as_writing_them() {
    let wild = definition_of(&format!(
        "{PICK}  out r = match mode {{ squared => x * x, _ => 0 }}\n}}\n"
    ));
    let written = definition_of(&format!(
        "{PICK}  out r = match mode {{ squared => x * x, linear => 0, cubic => 0 }}\n}}\n"
    ));
    assert_eq!(wild, written);
}

#[test]
fn a_match_without_a_wildcard_may_leave_variants_unlinked() {
    let source = format!("{PICK}  out r = match mode {{ squared => x }}\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
}

#[test]
fn a_match_names_its_variants_it_doesnt_have() {
    let errors = errors_of(&format!(
        "{PICK}  out r = match mode {{ quartic => x, _ => 0 }}\n}}\n"
    ));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("\"quartic\" isn't a variant of mode"),
        "{errors:?}"
    );
    assert!(errors[0].contains("linear, squared, cubic"), "{errors:?}");
}

#[test]
fn a_match_on_something_that_isnt_an_enum_is_refused() {
    let errors = errors_of(&format!(
        "{PICK}  out r = match x {{ linear => x, _ => 0 }}\n}}\n"
    ));
    assert!(
        errors[0].contains("match takes an enum input or width(v)"),
        "{errors:?}"
    );
}

#[test]
fn a_match_on_a_bool_input_takes_off_and_on() {
    let source = format!("{PICK}  out r = match direction {{ off => x, on => 0 }}\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
}

#[test]
fn a_width_match_builds_with_alternatives_and_a_wildcard() {
    let source = format!("{PICK}  out r = match width(v) {{ 1 => x, 2 | 3 | 4 => x * 2 }}\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
    let source = format!("{PICK}  out r = match width(v) {{ 1 => x, _ => 0 }}\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
}

#[test]
fn a_width_match_without_a_case_for_each_width_says_which_are_missing() {
    let errors = errors_of(&format!(
        "{PICK}  out r = match width(v) {{ 1 => x, 2 => x }}\n}}\n"
    ));
    assert!(
        errors[0].contains("no case for 3, 4 components"),
        "{errors:?}"
    );
}

#[test]
fn a_width_outside_one_to_four_is_refused() {
    let errors = errors_of(&format!(
        "{PICK}  out r = match width(v) {{ 5 => x, _ => 0 }}\n}}\n"
    ));
    assert!(errors[0].contains("a width is 1, 2, 3 or 4"), "{errors:?}");
}

#[test]
fn an_index_switch_builds_over_an_integer_index() {
    let source = format!("{PICK}  out r = [x, x * 2, 3][i]\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
}

#[test]
fn an_index_switch_with_a_fractional_index_is_refused() {
    let errors = errors_of(&format!("{PICK}  out r = [x, x * 2][x]\n}}\n"));
    assert!(
        errors[0].contains("an index is an i32 or u32, and this is f32"),
        "{errors:?}"
    );
}

#[test]
fn an_index_switch_with_cases_of_different_types_is_refused() {
    let errors = errors_of(&format!("{PICK}  out r = [x, v][i]\n}}\n"));
    assert!(errors[0].contains("different types"), "{errors:?}");
}

#[test]
fn select_builds_a_switch_and_takes_three_values() {
    let source = format!("{PICK}  out r = select(x, x * 2, direction)\n}}\n");
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
    let errors = errors_of(&format!("{PICK}  out r = select(x, x * 2)\n}}\n"));
    assert!(
        errors[0].contains("select takes three values"),
        "{errors:?}"
    );
}

#[test]
fn a_render_is_read_by_the_name_of_its_outputs() {
    let source = "group offscreen \"Offscreen\" {\n  in tint: vec3f = vec3f(1)\n  let rt = render @size(px(256, 256)) @mips {\n    out color = vec4f(tint, 1)\n    @format(r32float) out depth: f32 = 0.5\n  }\n  out result = rt.color\n  out other = rt.depth\n}\n";
    assert!(build(source).is_ok(), "{:?}", build(source).err());
    let errors = errors_of(
        "group n \"N\" {\n  let rt = render {\n    out color = vec4f(1)\n  }\n  out r = rt.depth\n}\n",
    );
    assert!(errors[0].contains("has no output \"depth\""), "{errors:?}");
}

#[test]
fn a_render_size_may_be_a_scale_of_a_texture() {
    let source = "group scaled \"Scaled\" {\n  in tex: texture\n  let rt = render @size(scale(like = tex)) {\n    out color = sample_texture(tex, uv()).color\n  }\n  out result = rt.color\n}\n";
    assert!(build(source).is_ok(), "{:?}", build(source).err());
}

#[test]
fn a_custom_wgsl_node_takes_its_inputs_by_name_and_its_outputs_by_name() {
    let source = "group shade \"Shade\" {\n  in n: vec3f\n  in l: vec3f\n  let lit = wgsl(n = n, l = l) -> (shade: f32) \"\"\"\n    shade = max(dot(n, l), 0.0);\n  \"\"\"\n  out result = lit.shade\n}\n";
    assert!(build(source).is_ok(), "{:?}", build(source).err());
    let errors = errors_of(
        "group s \"S\" {\n  in n: vec3f\n  let lit = wgsl(n) -> (shade: f32) \"\"\"shade = 1.0;\"\"\"\n  out r = lit.shade\n}\n",
    );
    assert!(errors[0].contains("inputs are named"), "{errors:?}");
}

#[test]
fn a_colour_widget_names_its_mode_input_and_its_components() {
    let source = "@widget(mode, rgb(red, green, blue), hsv(hue, saturation, value))\ngroup colour \"Colour\" {\n  in mode: enum { rgb, hsv } = rgb\n  in red: f32\n  in green: f32\n  in blue: f32\n  in hue: f32\n  in saturation: f32\n  in value: f32\n  out color = vec3f(red, green, blue)\n}\n";
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    let widget = entries.entries[0]
        .definition
        .widget
        .clone()
        .expect("a widget");
    let shader_graph::graph::GroupWidget::Color { modes, .. } = widget;
    assert_eq!(modes.len(), 2);
    assert_eq!(modes["0"].space, "rgb");
    assert_eq!(modes["1"].space, "hsv");
}

#[test]
fn a_colour_widget_names_only_colour_modes_that_are_variants() {
    let errors = errors_of(
        "@widget(mode, lab(red, green, blue))\ngroup colour \"Colour\" {\n  in mode: enum { rgb, hsv } = rgb\n  in red: f32\n  in green: f32\n  in blue: f32\n  out color = vec3f(red, green, blue)\n}\n",
    );
    assert!(
        errors[0].contains("\"lab\" isn't a colour mode"),
        "{errors:?}"
    );
    let errors = errors_of(
        "@widget(mode, rgb(red, green, alpha))\ngroup colour \"Colour\" {\n  in mode: enum { rgb, hsv } = rgb\n  in red: f32\n  in green: f32\n  out color = vec3f(red, green, 0)\n}\n",
    );
    assert!(
        errors[0].contains("@widget names no input \"alpha\""),
        "{errors:?}"
    );
}

#[test]
fn a_bool_show_if_is_its_input_or_its_negation() {
    let source = format!(
        "{PICK}  @show_if(direction) in k: f32 = 1\n  @show_if(!direction) in j: f32 = 2\n  out r = k + j\n}}\n"
    );
    assert!(build(&source).is_ok(), "{:?}", build(&source).err());
    let errors = errors_of(&format!(
        "{PICK}  @show_if(direction == on) in k: f32 = 1\n  out r = k\n}}\n"
    ));
    assert!(errors[0].contains("is a bool input"), "{errors:?}");
}

#[test]
fn a_list_case_of_another_type_is_named_and_placed() {
    let source = "group odd \"Odd\" {\n  in x: f32\n  out r = [x, i32(1), x][0]\n}\n";
    let errors = errors_of(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("3:"), "{errors:?}");
    assert!(errors[0].contains("case 2 is i32"), "{errors:?}");
    assert!(errors[0].contains("f32"), "{errors:?}");
}

#[test]
fn a_list_whose_first_case_is_the_odd_one_points_at_that_case() {
    let source = "group odd \"Odd\" {\n  in x: f32\n  out r = [i32(1), x, x][0]\n}\n";
    let errors = errors_of(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("3:"), "{errors:?}");
    assert!(errors[0].contains("case 1 is i32"), "{errors:?}");
    assert!(errors[0].contains("cases are f32"), "{errors:?}");
}

/// The type the core gives the input `v` of the first Separate Vector in the group.
fn separate_input_type(source: &str) -> shader_graph::types::WgslType {
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    let definition = entries.entries[0].definition.clone();
    let node = definition
        .nodes()
        .iter()
        .find(|n| n.node_type == "separate-vector")
        .expect("a separate vector")
        .id
        .clone();
    let mut project = shader_graph::graph::GraphProject::default();
    project
        .definitions
        .insert_shared(shader_graph::graph::ROOT_ID.to_owned(), definition);
    let model = shader_graph::graph::GraphModel::with_ids(
        project,
        shader_graph::graph::IdSource::sequential(),
    );
    model.resolve_input_type(&node, "v")
}

#[test]
fn a_swizzle_separates_a_vector_expression_at_its_own_width() {
    let source =
        "group sep \"Sep\" {\n  in a: f32\n  in b: f32\n  out r = (vec3f(a, b, 1) - 0.5).y\n}\n";
    assert_eq!(
        separate_input_type(source),
        shader_graph::types::WgslType::Vec3f
    );
}

#[test]
fn a_swizzle_of_a_scalar_is_refused() {
    let errors = errors_of("group sc \"Sc\" {\n  in a: f32\n  out r = (a * 2.0).x\n}\n");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("f32"), "{errors:?}");
}

#[test]
fn a_swizzle_past_the_width_of_a_vector_expression_is_refused() {
    let source =
        "group wide \"Wide\" {\n  in a: f32\n  in b: f32\n  out r = (vec2f(a, b) - 0.5).z\n}\n";
    let errors = errors_of(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("4:"), "{errors:?}");
    assert!(errors[0].contains("vec2f"), "{errors:?}");
    let errors = errors_of(
        "group wide \"Wide\" {\n  in a: f32\n  in b: f32\n  out r = (vec2f(a, b) - 0.5).xyz\n}\n",
    );
    assert!(errors[0].contains("vec2f"), "{errors:?}");
}

#[test]
fn a_call_to_a_std_group_earlier_in_the_file_uses_that_group() {
    let source = "group std-first \"First\" {\n  in x: f32\n  out y = x * 2\n}\n\ngroup std-second \"Second\" {\n  in x: f32\n  out y = std_first(x)\n}\n";
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    let first = entries.entries[0].id.clone();
    let second = &entries.entries[1];
    let reference = second
        .definition
        .nodes()
        .iter()
        .find_map(|n| n.definition_ref().map(str::to_owned));
    assert_eq!(reference.as_deref(), Some(first.as_str()));
}

#[test]
fn an_array_group_input_takes_its_length_from_the_type() {
    let definition = definition_of("group arr \"Arr\" {\n  in xs: array<f32, 512>\n}\n");
    let text = definition.to_string();
    assert!(text.contains("\"array<f32, 512>\""), "{text}");
}

#[test]
fn a_groups_inputs_and_outputs_may_be_buffers() {
    let definition = definition_of(
        "group pass \"Pass\" {\n  in xs: buffer<vec3<f32>>\n  in n: buffer<u32>\n  out ys = xs\n  out m = n\n}\n",
    );
    let text = definition.to_string();
    assert!(text.contains("\"buffer<vec3f>\""), "{text}");
    assert!(text.contains("\"buffer<u32>\""), "{text}");
    for (source, message) in [
        (
            "group g \"G\" {\n  in x: buffer<bool>\n}\n",
            "numbers or vectors",
        ),
        (
            "group g \"G\" {\n  type T = buffer<u32> | f32\n}\n",
            "inputs and outputs",
        ),
    ] {
        let errors = errors_of(source);
        assert!(errors.iter().any(|e| e.contains(message)), "{errors:?}");
    }
}

#[test]
fn an_input_named_as_a_variant_of_an_enum_input_is_refused_either_way_round() {
    let input_first = "group clash \"Clash\" {\n  in key_texture: texture\n  in key: enum { red, key_texture } = red\n  out r = key == key_texture\n}\n";
    let enum_first = "group clash \"Clash\" {\n  in key: enum { red, key_texture } = red\n  in key_texture: texture\n  out r = key == key_texture\n}\n";
    for source in [input_first, enum_first] {
        let errors = errors_of(source);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("\"key_texture\""), "{errors:?}");
        assert!(errors[0].contains("\"key\""), "{errors:?}");
        assert!(errors[0].contains("rename one"), "{errors:?}");
    }
}

#[test]
fn a_show_if_names_variants_of_its_enum() {
    let errors = errors_of(&format!(
        "{PICK}  @show_if(mode: linear | quartic) in k: f32 = 1\n  out r = k\n}}\n"
    ));
    assert!(
        errors[0].contains("no variant \"quartic\" of mode"),
        "{errors:?}"
    );
    let errors = errors_of(&format!(
        "{PICK}  @show_if(mode: vec3<f32>) in k: f32 = 1\n  out r = k\n}}\n"
    ));
    assert!(errors[0].contains("names variants of mode"), "{errors:?}");
}

fn variants_of(source: &str) -> Vec<(i64, Option<i64>)> {
    let entries = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    entries.entries[0].definition.inputs[0]
        .variants
        .iter()
        .flatten()
        .map(|v| (v.value, v.falls_back_to))
        .collect()
}

#[test]
fn a_variant_names_the_variant_it_falls_back_to() {
    let source = "group fall \"Fall\" {\n  in quality: enum { exact, @falls_back_to(exact) auto, draft = 5 } = auto\n  out r = [1, 2, 3][quality]\n}\n";
    assert_eq!(variants_of(source), [(0, None), (1, Some(0)), (5, None)]);
}

#[test]
fn a_variant_may_fall_back_to_one_written_after_it() {
    let source = "group fall \"Fall\" {\n  in quality: enum { @falls_back_to(exact) auto, exact }\n  out r = [1, 2][quality]\n}\n";
    assert_eq!(variants_of(source), [(0, Some(1)), (1, None)]);
}

#[test]
fn a_fallback_names_a_variant_of_its_enum_other_than_its_own() {
    for (body, expected) in [
        (
            "@falls_back_to(missing) auto, exact",
            "no variant \"missing\"",
        ),
        (
            "@falls_back_to(auto) auto, exact",
            "can't fall back to itself",
        ),
        (
            "@falls_back_to auto, exact",
            "takes the name of another variant",
        ),
        (
            "@falls_back_to_all(exact) auto, exact",
            "no variant attribute @falls_back_to_all",
        ),
    ] {
        let source = format!(
            "group fall \"Fall\" {{\n  in quality: enum {{ {body} }}\n  out r = [1, 2][quality]\n}}\n"
        );
        let errors = build(&source).expect_err("is refused");
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        assert!(
            lines.iter().any(|l| l.contains(expected)),
            "{expected}: {lines:?}"
        );
    }
}

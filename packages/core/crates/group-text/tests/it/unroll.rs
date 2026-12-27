//! `@unroll repeat`: lowered to an unrolled repeat zone, printed back, and
//! refused on the zones that can't be unrolled.

use group_text::build;
use shader_graph::graph::GraphDocument;
use shader_graph::graph::group_text::GroupMeta;
use shader_graph::graph::group_text::group_as_text;
use shader_graph::zones::REPEAT_INPUT;

const TAPS: &str = "group taps \"Taps\" {
  in uv_x: f32
  @unroll repeat 4 as i {
    state sum: f32 = 0
    sum += uv_x * f32(i)
  }
  out total = sum
}
";

fn definition_of(source: &str) -> GraphDocument {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    GraphDocument::clone(&built.entries[0].definition)
}

/// Whether the zone input nodes of `definition` are unrolled, in document order.
fn unrolled_zones(definition: &GraphDocument) -> Vec<bool> {
    definition
        .nodes()
        .iter()
        .filter(|n| n.node_type == REPEAT_INPUT)
        .map(|n| n.data.unroll == Some(true))
        .collect()
}

fn errors_of(source: &str) -> Vec<String> {
    match build(source) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn unroll_lowers_to_an_unrolled_repeat_zone() {
    assert_eq!(unrolled_zones(&definition_of(TAPS)), vec![true]);
}

#[test]
fn a_repeat_zone_without_unroll_stays_a_loop() {
    let source = TAPS.replace("@unroll ", "");
    assert_eq!(unrolled_zones(&definition_of(&source)), vec![false]);
}

#[test]
fn an_unrolled_zone_prints_its_attribute_and_builds_back_the_same() {
    let definition = definition_of(TAPS);
    let meta = GroupMeta {
        id: "taps",
        label: "Taps",
        category: "",
        aliases: &[],
        section: &[],
        search_section: None,
    };
    let no_library = |_: &str| None::<&GraphDocument>;
    let text =
        group_as_text(&meta, &definition, &no_library, Default::default(), &[]).expect("prints");
    assert!(text.contains("@unroll repeat 4 as i {"), "{text}");
    let rebuilt = definition_of(&text);
    assert_eq!(unrolled_zones(&rebuilt), vec![true], "{text}");
}

#[test]
fn unroll_on_passes_is_refused_with_the_rule() {
    let source = "group pass \"Pass\" {\n  @unroll passes 4 as i {\n    state t: f32 = 0\n    t += 1\n  }\n  out total = 0\n}\n";
    let errors = errors_of(source);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("@unroll is for repeat zones")),
        "{errors:?}"
    );
}

#[test]
fn unroll_on_simulate_is_refused_with_the_rule() {
    let source = "group sim \"Sim\" {\n  in dt_in: f32\n  @unroll simulate as dt {\n    state t: f32 = 0\n    t += dt\n  }\n  out total = 0\n}\n";
    let errors = errors_of(source);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("@unroll is for repeat zones")),
        "{errors:?}"
    );
}

#[test]
fn a_switch_on_a_computed_counter_index_in_an_unrolled_zone_builds() {
    for index in [
        "i % 4",
        "i32(i % 4)",
        "(i + 1) % 4",
        "i * 1",
        "i32(i + 1) % 4",
    ] {
        let source = format!(
            "group pick \"Pick\" {{\n  in a: f32\n  in b: f32\n  in c: f32\n  in d: f32\n  @unroll repeat 8 as i {{\n    state sum: f32 = 0\n    sum += [a, b, c, d][{index}]\n  }}\n  out total = sum\n}}\n"
        );
        let errors = errors_of(&source);
        assert!(errors.is_empty(), "{index}: {errors:?}");
    }
}

#[test]
fn a_group_named_like_a_library_group_builds_its_own_unrolled_zone() {
    let source = "group std-sample-cubic \"Sample Cubic\" {\n  in texture: texture\n  in uv: vec2f\n  let size = texture_size(texture, 0).size\n  @unroll repeat 16 as tap {\n    state sum: vec4f = vec4f(0)\n    let col = tap % 4\n    let row = tap / 4\n    let tap_x = ((uv.x + (f32(col) - 1)) + 0.5) / size.x\n    let tap_y = uv.y + (f32(row) - 1) / size.y\n    let weight = [f32(1), f32(2), f32(3), f32(4)][col] * [f32(1), f32(2), f32(3), f32(4)][row]\n    sum += sample_texture(texture, vec2f(tap_x, tap_y), linear, clamp, 0).color * weight\n  }\n  out color = sum\n}\n";
    let definition = definition_of(source);
    let samples = definition
        .nodes()
        .iter()
        .filter(|n| n.node_type == "sample-texture")
        .count();
    assert_eq!(samples, 1, "one sample is made in the unrolled body");
    assert_eq!(unrolled_zones(&definition), vec![true]);
}

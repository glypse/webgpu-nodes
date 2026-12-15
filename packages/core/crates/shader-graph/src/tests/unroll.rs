//! Unrolled repeat zones: the WGSL they emit, their CPU values, and the
//! diagnostics for a flag the model can't honour.

use crate::enums::{CASES_FAMILY, case_handle};
use crate::graph::query_results::DiagnosticWire;
use crate::nodes::INDEX_SWITCH_INDEX;
use crate::testing::TestGraph;
use crate::types::WgslType;
use crate::zones::{ITERATION_HANDLE, ITERATIONS_HANDLE, MAX_UNROLL_ITERATIONS, ZoneKind};

const CASES: [f64; 4] = [1.0, 2.0, 4.0, 8.0];

/// A repeat zone whose item adds an Index Switch on its iteration to itself
/// each iteration, the switch's cases being `CASES`. With `per_pixel`, each
/// iteration also adds a value that differs per pixel, so the zone is computed
/// in the shader rather than once a frame. Returns the graph, the zone's input
/// and output node ids, and the item's id.
fn accumulator(count: f64, unroll: bool, per_pixel: bool) -> (TestGraph, String, String, String) {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let output = g.model.zone_nodes(&input).unwrap().output.id;
    g.set(&input, ITERATIONS_HANDLE, count);
    if unroll {
        g.model.set_zone_unroll(&input, true);
    }
    let switch = g.add("index-switch");
    g.model.set_index_switch_cases(&switch, CASES.len() as i64);
    g.model.update_node_data(&switch, |d| {
        d.types.insert(CASES_FAMILY.to_owned(), WgslType::F32);
    });
    for (k, v) in CASES.iter().enumerate() {
        g.set(&switch, &case_handle(k as i64), *v);
    }
    g.link((&input, ITERATION_HANDLE), (&switch, INDEX_SWITCH_INDEX));
    let add = g.add("add");
    g.link((&input, &item), (&add, "operands"));
    g.link((&switch, "result"), (&add, "operands"));
    if per_pixel {
        let pixel = g.per_pixel();
        g.link((&pixel, "value"), (&add, "operands"));
    }
    g.link((&add, "result"), (&output, &item));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&output, &item), (&declare, "x"));
    let out = g.output();
    g.link((&declare, "value"), (&out, "color"));
    (g, input, output, item)
}

fn codes(diagnostics: &[DiagnosticWire]) -> Vec<&str> {
    diagnostics.iter().map(|d| d.code.as_str()).collect()
}

/// The zone computed in the shader: its body is per pixel.
fn shader_accumulator(count: f64, unroll: bool) -> (TestGraph, String, String, String) {
    accumulator(count, unroll, true)
}

fn sum_of_cases(count: usize) -> f64 {
    CASES.iter().take(count).sum()
}

#[test]
fn unrolled_zone_emits_its_body_once_per_iteration_with_no_loop() {
    let (g, _, _, _) = shader_accumulator(4.0, true);
    let wgsl = g.wgsl();
    assert!(!wgsl.contains("for ("), "{wgsl}");
    assert!(
        !wgsl.contains("array<"),
        "the switch resolves, no table: {wgsl}"
    );
    for i in 0..4 {
        assert!(wgsl.contains(&format!("_u{i}")), "iteration {i}: {wgsl}");
    }
    assert!(!wgsl.contains("_u4"), "{wgsl}");
    assert!(
        wgsl.contains("let z_"),
        "state is carried through lets: {wgsl}"
    );
}

#[test]
fn an_unrolled_zone_of_literals_folds_each_iteration_through_its_index() {
    let (g, _, output, item) = accumulator(4.0, true, false);
    let wgsl = g.folded_wgsl();
    assert!(!wgsl.contains("_case_"), "{wgsl}");
    assert!(!wgsl.contains("runtime_uniforms.u_"), "{wgsl}");
    assert_eq!(g.eval(&output, &item), vec![sum_of_cases(4)]);
    assert!(
        wgsl.contains(&format!("vec4f(f32({:.1}), ", sum_of_cases(4))),
        "the zone's final value is a literal: {wgsl}"
    );
}

#[test]
fn each_iteration_takes_the_case_at_its_index() {
    let (g, _, _, _) = shader_accumulator(4.0, true);
    let wgsl = g.wgsl();
    for i in 0..CASES.len() {
        let line = format!("_u{i} = runtime_uniforms.");
        let case = format!("_case_{i};");
        assert!(
            wgsl.lines().any(|l| l.contains(&line) && l.contains(&case)),
            "iteration {i} takes case {i}: {wgsl}"
        );
    }
}

#[test]
fn unrolled_zones_have_the_same_values_as_loops_on_the_cpu() {
    for count in [0.0, 1.0, 4.0] {
        let (looped, _, output, item) = accumulator(count, false, false);
        let (unrolled, _, unrolled_output, unrolled_item) = accumulator(count, true, false);
        let expected = sum_of_cases(count as usize);
        assert_eq!(looped.eval(&output, &item), vec![expected], "loop, {count}");
        assert_eq!(
            unrolled.eval(&unrolled_output, &unrolled_item),
            vec![expected],
            "unrolled, {count}"
        );
    }
}

#[test]
fn unrolled_zones_of_each_count_validate_as_wgsl() {
    for count in [0.0, 1.0, 4.0] {
        let (g, _, _, _) = shader_accumulator(count, true);
        g.wgsl();
    }
}

#[test]
fn a_count_linked_from_a_value_is_a_diagnostic_and_the_zone_loops() {
    let (mut g, input, _, _) = shader_accumulator(4.0, true);
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::I32);
    g.link((&declare, "value"), (&input, ITERATIONS_HANDLE));
    let found = g.model.diagnostics(&[], None);
    assert!(
        codes(&found).contains(&"zone-unroll-count"),
        "{:?}",
        codes(&found)
    );
    assert!(g.wgsl().contains("for ("), "the zone compiles as a loop");
}

#[test]
fn a_count_over_the_cap_is_a_diagnostic_and_the_zone_loops() {
    let over = MAX_UNROLL_ITERATIONS as f64 + 1.0;
    let (g, _, _, _) = shader_accumulator(over, true);
    let found = g.model.diagnostics(&[], None);
    assert!(
        codes(&found).contains(&"zone-unroll-cap"),
        "{:?}",
        codes(&found)
    );
    assert!(g.wgsl().contains("for ("), "over the cap, a loop");

    let (at_cap, _, _, _) = shader_accumulator(MAX_UNROLL_ITERATIONS as f64, true);
    let found = at_cap.model.diagnostics(&[], None);
    assert!(
        !codes(&found).contains(&"zone-unroll-cap"),
        "{:?}",
        codes(&found)
    );
}

#[test]
fn a_passes_zone_cannot_be_unrolled() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Passes, Default::default())
        .unwrap();
    g.model.update_node_data(&input, |d| d.unroll = Some(true));
    let found = g.model.diagnostics(&[], None);
    assert!(
        codes(&found).contains(&"zone-unroll-kind"),
        "{:?}",
        codes(&found)
    );
}

#[test]
fn the_flag_is_set_by_a_command_and_undone() {
    let (mut g, input, _, _) = accumulator(2.0, false, false);
    g.model.set_zone_unroll(&input, true);
    assert_eq!(
        g.model
            .project()
            .root()
            .node(&input)
            .and_then(|n| n.data.unroll),
        Some(true)
    );
    assert!(g.model.undo());
    assert_eq!(
        g.model
            .project()
            .root()
            .node(&input)
            .and_then(|n| n.data.unroll),
        None
    );
}

/// An outer repeat zone of `outer` iterations whose item feeds an inner one
/// of `inner` iterations, which adds one to it each iteration. Both are
/// unrolled when `unroll`. Returns the graph and the outer zone's output and item.
fn nested_counter(outer: f64, inner: f64, unroll: bool) -> (TestGraph, String, String) {
    let mut g = TestGraph::new();
    let outer_input = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let outer_item = g.model.zone_items_of(&outer_input)[0].id.clone();
    let outer_output = g.model.zone_nodes(&outer_input).unwrap().output.id;
    g.set(&outer_input, ITERATIONS_HANDLE, outer);

    let inner_input = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let inner_item = g.model.zone_items_of(&inner_input)[0].id.clone();
    let inner_output = g.model.zone_nodes(&inner_input).unwrap().output.id;
    g.set(&inner_input, ITERATIONS_HANDLE, inner);
    if unroll {
        g.model.set_zone_unroll(&outer_input, true);
        g.model.set_zone_unroll(&inner_input, true);
    }

    g.link((&outer_input, &outer_item), (&inner_input, &inner_item));
    let one = g.add("declare");
    g.force_type(&one, WgslType::F32);
    g.set(&one, "x", 1.0);
    let add = g.add("add");
    g.link((&inner_input, &inner_item), (&add, "operands"));
    g.link((&one, "value"), (&add, "operands"));
    g.link((&add, "result"), (&inner_output, &inner_item));
    g.link((&inner_output, &inner_item), (&outer_output, &outer_item));
    (g, outer_output, outer_item)
}

#[test]
fn unrolled_zones_nest_with_unique_names() {
    let (g, _, _) = nested_counter(2.0, 3.0, true);
    let wgsl = g.wgsl();
    assert!(!wgsl.contains("for ("), "{wgsl}");
}

#[test]
fn nested_unrolled_zones_have_the_same_values_as_loops_on_the_cpu() {
    let (looped, output, item) = nested_counter(2.0, 3.0, false);
    let (unrolled, unrolled_output, unrolled_item) = nested_counter(2.0, 3.0, true);
    assert_eq!(looped.eval(&output, &item), vec![6.0]);
    assert_eq!(unrolled.eval(&unrolled_output, &unrolled_item), vec![6.0]);
}

/// An Index Switch whose index is a literal, computed per pixel with its case.
fn literal_index_switch() -> TestGraph {
    let mut g = TestGraph::new();
    let switch = g.add("index-switch");
    g.model.set_index_switch_cases(&switch, CASES.len() as i64);
    g.model.update_node_data(&switch, |d| {
        d.types.insert(CASES_FAMILY.to_owned(), WgslType::F32);
    });
    for (k, v) in CASES.iter().enumerate() {
        g.set(&switch, &case_handle(k as i64), *v);
    }
    g.set(&switch, INDEX_SWITCH_INDEX, 2.0);
    let pixel = g.per_pixel();
    let add = g.add("add");
    g.link((&switch, "result"), (&add, "operands"));
    g.link((&pixel, "value"), (&add, "operands"));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&add, "result"), (&declare, "x"));
    let out = g.output();
    g.link((&declare, "value"), (&out, "color"));
    g
}

#[test]
fn an_index_switch_with_a_known_index_emits_only_its_case() {
    let wgsl = literal_index_switch().wgsl();
    assert!(!wgsl.contains("array<"), "no table: {wgsl}");
    assert!(!wgsl.contains("clamp("), "no clamp: {wgsl}");
    assert!(
        wgsl.contains(&format!("{:.1}", CASES[2])),
        "the picked case is written: {wgsl}"
    );
}

/// An unrolled zone whose count is an addition of two literals: known while
/// compiling, though it isn't a group input.
fn folded_count(unroll: bool) -> (TestGraph, String, String) {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let output = g.model.zone_nodes(&input).unwrap().output.id;
    let count = g.add("add");
    for value in [1.0, 2.0] {
        let part = g.add("declare");
        g.force_type(&part, WgslType::I32);
        g.set(&part, "x", value);
        g.link((&part, "value"), (&count, "operands"));
    }
    g.link((&count, "result"), (&input, ITERATIONS_HANDLE));
    if unroll {
        g.model.set_zone_unroll(&input, true);
    }
    let one = g.add("declare");
    g.force_type(&one, WgslType::F32);
    g.set(&one, "x", 1.0);
    let add = g.add("add");
    g.link((&input, &item), (&add, "operands"));
    g.link((&one, "value"), (&add, "operands"));
    g.link((&add, "result"), (&output, &item));
    (g, output, item)
}

#[test]
fn an_unrolled_zone_whose_count_is_known_unrolls_and_has_the_loop_values() {
    let (looped, output, item) = folded_count(false);
    let (unrolled, unrolled_output, unrolled_item) = folded_count(true);
    let expected = looped.eval(&output, &item);
    assert_eq!(unrolled.eval(&unrolled_output, &unrolled_item), expected);
    let wgsl = unrolled.folded_wgsl();
    assert!(!wgsl.contains("for ("), "{wgsl}");
}

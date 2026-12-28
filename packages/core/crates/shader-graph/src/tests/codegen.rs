use std::collections::BTreeMap;
use std::rc::Rc;

use rustc_hash::FxHashSet;

use super::builders::{Link, model_for, node, with_values};
use crate::codegen::{
    ShaderOptions, UniformScalar, UniformValue, plan_key, plan_uniform_inputs,
    reachable_shader_hash, uniform_input_key,
};
use crate::graph::{Connection, GraphModel, Point, ROOT_ID};
use crate::testing::TestGraph;
use crate::types::{InputValue, WgslType};

const AT: Point = Point { x: 0.0, y: 0.0 };

#[test]
fn an_empty_graph_generates_valid_wgsl() {
    let g = TestGraph::new();
    let wgsl = g.wgsl();
    assert!(wgsl.contains("runtime_uniforms"), "{wgsl}");
}

#[test]
fn uv_into_the_output() {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let out = g.output();
    g.link((&uv, "uv"), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(wgsl.contains("vec3f(v_"), "{wgsl}");
}

#[test]
fn unlinked_values_are_uniforms_or_literals() {
    let mut g = TestGraph::new();
    let mul = g.add("mul");
    let sin = g.add("sin");
    let declare = g.add("declare");
    let out = g.output();
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&mul, "result"), (&sin, "e"));
    g.link((&sin, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    g.set(&declare, "y", 0.5);
    let uniforms = g.program();
    assert!(
        uniforms
            .plan
            .uniforms_text()
            .iter()
            .any(|(n, v)| n.ends_with("_y") && v.values == [0.5])
    );
    let literal = g.literal_program();
    assert!(literal.uniforms.is_empty());
    assert!(literal.program.code.contains("f32(0.5)"));
    crate::testing::validate_wgsl(&literal.program.code);
    crate::testing::validate_wgsl(&uniforms.program.code);
}

#[test]
fn variadic_add_joins_its_operands() {
    let mut g = TestGraph::new();
    let a = g.add("time");
    let b = g.add("delta");
    let add = g.add("add");
    let declare = g.add("declare");
    let out = g.output();
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&a, "seconds"), (&add, "operands"));
    g.link((&b, "delta"), (&add, "operands"));
    g.link((&add, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(wgsl.contains(" + "), "{wgsl}");
}

#[test]
fn integers_promote_to_floats_and_widen_the_family() {
    let mut g = TestGraph::new();
    let time = g.add("time");
    let add = g.add("add");
    let declare = g.add("declare");
    let out = g.output();
    g.force_type(&declare, WgslType::Vec4f);
    // The frame counter is a u32: the sum is a u32.
    g.link((&time, "frame"), (&add, "operands"));
    assert_eq!(g.model.resolve_node_output_type(&add), WgslType::U32);
    g.link((&time, "seconds"), (&add, "operands"));
    assert_eq!(g.model.resolve_node_output_type(&add), WgslType::F32);
    g.link((&add, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    g.wgsl();
}

#[test]
fn division_uses_a_guarded_helper() {
    let mut g = TestGraph::new();
    let div = g.add("div");
    let declare = g.add("declare");
    let out = g.output();
    g.force_type(&declare, WgslType::Vec4f);
    g.set(&div, "a", 1.0);
    g.link((&div, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    assert!(g.literal_program().program.code.contains("fn safeDivF32"));
}

#[test]
fn switch_of_a_literal_bool_is_its_chosen_case() {
    let mut g = TestGraph::new();
    let switch = g.add("switch");
    g.set(&switch, "condition", true);
    let declare = g.add("declare");
    let out = g.output();
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&switch, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    assert!(!g.literal_program().program.code.contains("select("));
    let _ = InputValue::from(true);
}

#[test]
fn custom_wgsl_declares_a_function() {
    let mut g = TestGraph::new();
    let custom = g.add("custom-wgsl");
    let out = g.output();
    let uv = g.add("uv");
    g.link(
        (&uv, "uv"),
        (&custom, &g.model.resolve_node_inputs(&custom)[0].id.clone()),
    );
    let color_out = g.model.resolve_node_outputs(&custom)[0].id.clone();
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    // vec3f into a vec4f declare isn't a component: widen through the output directly.
    g.link((&custom, &color_out), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(wgsl.contains("struct custom_"), "{wgsl}");
    assert!(
        wgsl.contains("vec4f(") && wgsl.contains(", 1.0)"),
        "vec3f output gets alpha 1: {wgsl}"
    );
}

#[test]
fn repeat_zone_generates_a_loop() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(crate::zones::ZoneKind::Repeat, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let output_id = g.model.zone_nodes(&input).unwrap().output.id;
    g.set(&input, "iterations", 4.0);
    let add = g.add("add");
    let declare = g.add("declare");
    let out = g.output();
    g.force_type(&declare, WgslType::Vec4f);
    g.set(&add, "operands", 1.0);
    g.link((&input, &item), (&add, "operands"));
    g.link((&add, "result"), (&output_id, &item));
    g.link((&output_id, &item), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let plan = g.program().plan;
    assert!(
        plan.frame
            .steps
            .iter()
            .any(|s| matches!(s.kind(), crate::frame::StepKind::Repeat(_))),
        "{:?}",
        plan.frame
    );
}

/// A simulation counting frames: its item plus one, shown as the red channel.
fn counting_simulation(g: &mut TestGraph) -> (String, String) {
    let input = g
        .model
        .create_zone(crate::zones::ZoneKind::Simulation, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let output_id = g.model.zone_nodes(&input).unwrap().output.id;
    let add = g.add("add");
    let declare = g.add("declare");
    let out = g.output();
    let one = g.add("declare");
    g.force_type(&one, WgslType::F32);
    g.set(&one, "x", 1.0);
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&input, &item), (&add, "operands"));
    g.link((&one, "value"), (&add, "operands"));
    g.link((&add, "result"), (&output_id, &item));
    g.link((&output_id, &item), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    (input, item)
}

#[test]
fn simulation_zones_are_drawn_by_start_and_step_passes() {
    use crate::codegen::{ResourceDecl, SimulationStage};
    let mut g = TestGraph::new();
    counting_simulation(&mut g);
    let program = g.program();
    let plan = &program.plan;
    let stages: Vec<_> = plan
        .flat_passes()
        .iter()
        .map(|p| p.simulation.as_ref().and_then(|s| s.stage))
        .collect();
    assert_eq!(
        stages,
        [
            Some(SimulationStage::Start),
            Some(SimulationStage::Step),
            None
        ]
    );
    for pass in plan.flat_passes() {
        crate::testing::validate_wgsl(pass.program.code());
    }
    let step = plan.flat_passes()[1]
        .program
        .render()
        .expect("a render pass");
    assert!(
        step.code.contains("simulation_delta") || step.targets.is_some(),
        "{}",
        step.code
    );
    assert_eq!(step.targets.as_deref().map(<[_]>::len), Some(1));
    assert!(plan.simulates());
    let states = plan
        .resources
        .iter()
        .filter(|r| matches!(r, ResourceDecl::State { .. }))
        .count();
    assert_eq!(states, 2, "the previous and current frame's textures");
}

#[test]
fn a_simulation_graph_reads_its_state_in_the_frame_pass() {
    let mut g = TestGraph::new();
    counting_simulation(&mut g);
    let program = g.program();
    let frame = &program.plan.flat_passes()[2].program;
    assert!(
        frame.code().contains("textureLoad(runtime_texture_0"),
        "{}",
        frame.code()
    );
    assert_eq!(frame.textures().len(), 1);
}

#[test]
fn curve_nodes_generate_valid_wgsl_for_every_float_type() {
    use crate::curve::{CurvePoint, CurvePointKind, Vec2, linear_curve};
    let mut three = linear_curve();
    three.insert(
        1,
        CurvePoint {
            x: 0.4,
            y: 0.8,
            kind: CurvePointKind::Mirrored,
            left: Vec2::new(-0.1, 0.0),
            right: Vec2::new(0.1, 0.0),
        },
    );
    let flat = vec![CurvePoint {
        x: 0.5,
        y: 0.3,
        kind: CurvePointKind::Vector,
        left: Vec2::default(),
        right: Vec2::default(),
    }];
    for points in [linear_curve(), three, flat, Vec::new()] {
        for ty in [
            WgslType::F32,
            WgslType::Vec2f,
            WgslType::Vec3f,
            WgslType::Vec4f,
        ] {
            let mut g = TestGraph::new();
            let curve = g.add("curve");
            g.force_type(&curve, ty);
            let curve_points = points.clone();
            g.model
                .update_node_data(&curve, |d| d.curve = Some(curve_points));
            let to_color = g.add("declare");
            g.force_type(&to_color, WgslType::Vec4f);
            let float = g.add("to-float");
            g.link((&curve, "result"), (&float, "e"));
            let sum = g.add("add");
            g.force_type(&sum, WgslType::Vec4f);
            g.link((&float, "result"), (&sum, "operands"));
            let out = g.output();
            g.link((&sum, "result"), (&out, "color"));
            assert_eq!(
                g.literal_program().program.code.contains("fn curveSegment"),
                points.len() >= 2
            );
            crate::testing::validate_wgsl(&g.literal_program().program.code);
        }
    }
}

#[test]
fn a_curve_round_trips_through_saved_node_data() {
    let data = crate::nodes::default_data_for_type("curve");
    let json = serde_json::to_value(&data).expect("serialises");
    assert_eq!(json["curve"][0]["kind"], "aligned");
    let loaded: crate::types::NodeData = serde_json::from_value(json).expect("loads");
    assert_eq!(loaded, data);
}

// ── Plan and shader identity ──

const WAVE_LINKS: [Link; 4] = [
    ("time", "seconds", "scaled", "operands"),
    ("k", "value", "scaled", "operands"),
    ("scaled", "result", "wave", "e"),
    ("wave", "result", "out", "color"),
];

fn wave() -> GraphModel {
    model_for(
        vec![
            node("time", "time"),
            with_values(node("k", "declare"), &[("x", 3.0.into())]),
            node("scaled", "mul"),
            node("wave", "sin"),
        ],
        &WAVE_LINKS,
    )
}

fn wave_with_uv() -> GraphModel {
    let mut nodes = vec![node("uv", "uv")];
    nodes.extend([
        node("time", "time"),
        with_values(node("k", "declare"), &[("x", 3.0.into())]),
        node("scaled", "mul"),
        node("wave", "sin"),
    ]);
    model_for(nodes, &WAVE_LINKS)
}

fn root_plan(model: &GraphModel) -> crate::codegen::RenderPlan {
    *model
        .generate_with(&ShaderOptions {
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: vec![ROOT_ID.to_owned()],
            interface_only: false,
        })
        .expect("generates")
        .plan
}

fn move_node(model: &mut GraphModel, id: &str, offset: Point) {
    model.move_nodes(&BTreeMap::from([(id.to_owned(), AT)]), offset);
}

#[test]
fn plan_key_ignores_where_nodes_are_drawn() {
    let mut model = wave();
    let before = plan_key(&root_plan(&model));
    move_node(&mut model, "wave", Point { x: 300.0, y: 100.0 });
    assert_eq!(plan_key(&root_plan(&model)), before);
}

#[test]
fn plan_key_changes_when_a_link_changes_the_shader() {
    let mut model = wave_with_uv();
    let before = plan_key(&root_plan(&model));
    assert!(model.connect(Connection::new("uv", "uv", "out", "color")));
    assert_ne!(plan_key(&root_plan(&model)), before);
}

#[test]
fn plan_key_ignores_a_link_that_only_changes_frame_values() {
    let mut model = wave();
    let before = plan_key(&root_plan(&model));
    assert!(model.connect(Connection::new("k", "value", "wave", "e")));
    assert_eq!(plan_key(&root_plan(&model)), before);
}

#[test]
fn plan_key_ignores_uniform_values() {
    let mut model = wave();
    let before = plan_key(&root_plan(&model));
    model.set_input_value("k", "x", Some(5.0.into()));
    assert_eq!(plan_key(&root_plan(&model)), before);
}

#[test]
fn a_cached_plan_is_reused_while_only_its_uniform_values_change() {
    let mut model = wave();
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: false,
    };
    let first = model.render_plan(&options).expect("plans");
    model.set_input_value("k", "x", Some(5.0.into()));
    assert!(Rc::ptr_eq(
        &first,
        &model.render_plan(&options).expect("plans")
    ));
}

#[test]
fn a_cached_plan_is_made_again_when_the_shader_changes() {
    let mut model = wave_with_uv();
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: false,
    };
    let first = model.render_plan(&options).expect("plans");
    assert!(model.connect(Connection::new("uv", "uv", "out", "color")));
    assert!(!Rc::ptr_eq(
        &first,
        &model.render_plan(&options).expect("plans")
    ));
}

#[test]
fn reachable_shader_hash_ignores_where_a_reachable_node_is_drawn() {
    let mut model = wave();
    let before = reachable_shader_hash(&model.project, &[], &FxHashSet::default());
    move_node(&mut model, "wave", Point { x: 300.0, y: 100.0 });
    assert_eq!(
        reachable_shader_hash(&model.project, &[], &FxHashSet::default()),
        before
    );
}

#[test]
fn reachable_shader_hash_changes_when_a_link_changes() {
    let mut model = wave();
    let before = reachable_shader_hash(&model.project, &[], &FxHashSet::default());
    assert!(model.connect(Connection::new("k", "value", "wave", "e")));
    assert_ne!(
        reachable_shader_hash(&model.project, &[], &FxHashSet::default()),
        before
    );
}

#[test]
fn reachable_shader_hash_ignores_only_the_uniform_values_named_ignored() {
    let mut model = wave();
    let ignored = FxHashSet::from_iter([uniform_input_key("k", "x")]);
    let before = reachable_shader_hash(&model.project, &[], &ignored);
    let unignored_before = reachable_shader_hash(&model.project, &[], &FxHashSet::default());
    model.set_input_value("k", "x", Some(5.0.into()));
    assert_eq!(reachable_shader_hash(&model.project, &[], &ignored), before);
    assert_ne!(
        reachable_shader_hash(&model.project, &[], &FxHashSet::default()),
        unignored_before
    );
}

#[test]
fn a_plans_uniforms_follow_the_project_and_its_inputs_are_named() {
    let mut model = wave();
    let plan = root_plan(&model);
    let inputs = plan_uniform_inputs(&plan);
    assert!(inputs.contains(&uniform_input_key("k", "x")), "{inputs:?}");
    model.set_input_value("k", "x", Some(5.0.into()));
    let uniform = |values: &[(String, UniformValue)]| {
        values
            .iter()
            .find(|(n, _)| n == "u_k_x")
            .map(|(_, v)| v.values.clone())
    };
    assert_eq!(uniform(&plan.uniforms_text()), Some(vec![3.0]));
    assert_eq!(
        uniform(&crate::codegen::plan_uniforms_text(&plan, &model.project)),
        Some(vec![5.0])
    );
}

#[test]
fn a_plans_uniform_changes_are_the_values_edited_since_they_were_last_given_out() {
    let mut model = wave();
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: false,
    };
    let plan = model.render_plan(&options).expect("a plan");
    assert!(plan.uniform_changes(&model.project).is_empty());
    model.set_input_value("k", "x", Some(5.0.into()));
    let plan = model.render_plan(&options).expect("the same plan");
    assert_eq!(
        plan.uniform_changes(&model.project),
        vec![(
            "u_k_x".to_owned(),
            UniformValue {
                scalar: UniformScalar::F32,
                values: vec![5.0]
            }
        )]
    );
    assert!(plan.uniform_changes(&model.project).is_empty());
    move_node(&mut model, "k", Point { x: 4.0, y: 0.0 });
    assert!(plan.uniform_changes(&model.project).is_empty());
    // The plan's JSON gives the values it was made with, so the changes start from those again.
    model.render_plan_text(&options).expect("the plan's text");
    assert_eq!(
        plan.uniform_changes(&model.project),
        vec![(
            "u_k_x".to_owned(),
            UniformValue {
                scalar: UniformScalar::F32,
                values: vec![5.0]
            }
        )]
    );
}

#[test]
fn moves_change_neither_structure_nor_content_and_values_only_content() {
    let mut model = wave();
    let (structure, content) = (
        model.project.structure_revision(),
        model.project.content_revision(),
    );
    move_node(&mut model, "k", Point { x: 4.0, y: 0.0 });
    assert_eq!(model.project.structure_revision(), structure);
    assert_eq!(model.project.content_revision(), content);
    model.set_input_value("k", "x", Some(5.0.into()));
    assert_eq!(model.project.structure_revision(), structure);
    assert!(model.project.content_revision() > content);
    let content = model.project.content_revision();
    model.update_node_data("k", |data| data.label = Some("K".to_owned()));
    assert!(model.project.structure_revision() > structure);
    assert!(model.project.content_revision() > content);
}

#[test]
fn what_only_the_editor_shows_of_a_node_leaves_the_hash_alone() {
    let mut model = wave();
    let hash =
        |model: &GraphModel| reachable_shader_hash(&model.project, &[], &FxHashSet::default());
    let before = hash(&model);
    model.update_node_data("k", |data| {
        data.label = Some("K".to_owned());
        data.hide_unlinked = Some(true);
        data.hide_links = Some(true);
    });
    assert_eq!(hash(&model), before);
    model.set_input_value("k", "x", Some(5.0.into()));
    assert_ne!(hash(&model), before);
}

/// Which groups hold a Workgroup Share outside a compute zone depends on nodes and links of the
/// root that nothing reads, and the code of a call of such a group is made for it.
#[test]
fn a_compute_zone_nothing_reads_changes_the_hash_when_it_takes_in_a_share() {
    use crate::zones::ZoneKind;
    let mut model = model_for(
        vec![
            node("time", "time"),
            node("wave", "sin"),
            node("share", "workgroup-share"),
        ],
        &[
            ("time", "seconds", "wave", "e"),
            ("wave", "result", "out", "color"),
        ],
    );
    let zone = model
        .create_zone(ZoneKind::Compute, AT)
        .expect("a zone is made");
    let items = model.zone_items_of(&zone);
    let output = crate::zones::paired_output_id(model.root().node(&zone).expect("input"))
        .expect("paired")
        .to_owned();
    let ignored = FxHashSet::default();
    let before = reachable_shader_hash(&model.project, &[], &ignored);
    let linked = model.connect(Connection::new(&zone, &items[0].id, "share", "value"))
        && model.connect(Connection::new("share", "shared", &output, &items[0].id));
    assert!(linked, "the share is put between the zone's boundaries");
    assert_ne!(reachable_shader_hash(&model.project, &[], &ignored), before);
}

/// A reached zone input is unpaired when its output, which nothing reads, is gone from the file:
/// what the zone analysis says of the reached part changes with a node nothing reads.
#[test]
fn removing_the_unread_output_of_a_reached_zone_input_changes_the_hash() {
    use crate::zones::ZoneKind;
    let mut model = model_for(
        vec![node("time", "time"), node("wave", "sin")],
        &[
            ("time", "seconds", "wave", "e"),
            ("wave", "result", "out", "color"),
        ],
    );
    let zone = model
        .create_zone(ZoneKind::Repeat, AT)
        .expect("a zone is made");
    let item = model.zone_items_of(&zone)[0].id.clone();
    let output = crate::zones::paired_output_id(model.root().node(&zone).expect("input"))
        .expect("paired")
        .to_owned();
    assert!(model.connect(Connection::new(&zone, &item, "wave", "e")));
    let ignored = FxHashSet::default();
    let before = reachable_shader_hash(&model.project, &[], &ignored);
    model.project.root_mut().remove_nodes([output.as_str()]);
    model.project.reindex();
    assert_ne!(reachable_shader_hash(&model.project, &[], &ignored), before);
}

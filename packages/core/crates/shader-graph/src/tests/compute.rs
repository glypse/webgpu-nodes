//! Compute zones: their programs, the plans and player plans they make, and what they compute on the CPU.

use std::rc::Rc;

use crate::assets::{Asset, AssetFile, AssetKind, asset_file};
use crate::codegen::{PLAN_TARGET, ShaderOptions, to_player_plan};
use crate::graph::ROOT_ID;
use crate::graph::{GraphModel, GraphProject};
use crate::testing::{TestGraph, validate_compute};
use crate::types::WgslType;

pub(super) fn photo() -> Asset {
    Asset::Image(AssetFile {
        id: "photo".into(),
        name: "Photo".into(),
        file: asset_file(AssetKind::Image, "photo", "photo.png"),
        mime: "image/png".into(),
        bytes: 3,
        hash: "c".repeat(64),
        width: 4,
        height: 4,
    })
}

#[test]
fn a_render_pass_reads_the_compute_pass_that_wrote_its_texture() {
    let (g, _) = compute_zone_copying_image();
    let plan = g.program().plan;
    let passes = plan.flat_passes();
    assert_eq!(passes.len(), 2);
    assert!(passes[0].program.compute().is_some());
    assert_eq!(passes[0].writes.len(), 1);
    assert_eq!(passes[1].writes, [PLAN_TARGET.to_owned()]);
    assert!(passes[1].program.render().is_some());
    assert_eq!(passes[1].reads, passes[0].writes);
}

#[test]
fn a_compute_pass_is_dispatched_over_its_storage_texture() {
    let (g, _) = compute_zone_copying_image();
    let (player, _) = to_player_plan(&g.program().plan).expect("the plan is readable");
    let pass = player
        .nodes
        .iter()
        .find_map(|node| match node {
            player_plan::Node::Pass(pass) if pass.dispatch.is_some() => Some(pass),
            _ => None,
        })
        .expect("a compute pass");
    let dispatch = pass.dispatch.expect("dispatched");
    assert_eq!(dispatch.over, player_plan::DispatchOver::Write(0));
    assert_eq!(dispatch.texels, [8, 8]);
    assert_eq!(pass.writes.len(), 1);
    assert!(matches!(
        player.resources[pass.writes[0] as usize],
        player_plan::Resource::Transient { .. }
    ));
}

#[test]
fn an_unchanged_compute_pass_is_reused_by_a_later_plan() {
    let (mut g, read) = compute_zone_copying_image();
    let options = ShaderOptions {
        uniform_scopes: vec![ROOT_ID.to_owned()],
        ..ShaderOptions::default()
    };
    let first = g.model.render_plan(&options).expect("plans");
    let before = first.plan.flat_passes()[0].wire.0.clone();
    // Changes the frame's pass only: the compute pass reads none of it.
    g.set(&read, "interpolation", 1.0);
    let second = g.model.render_plan(&options).expect("plans");
    assert!(!Rc::ptr_eq(&first, &second), "the plan was regenerated");
    let after = &second.plan.flat_passes()[0].wire.0;
    assert!(Rc::ptr_eq(&before, after), "the compute pass was reused");
    assert_eq!(
        first.plan.flat_passes()[0].program,
        second.plan.flat_passes()[0].program
    );
}

/// An image sampled at each invocation's UV inside a compute zone, its item
/// written at the texel, then sampled by the frame. Returns the graph and the
/// frame's sample of the item.
fn compute_zone_copying_image() -> (TestGraph, String) {
    let mut g = TestGraph::new();
    g.model.add_asset(photo());
    let image = g.add("image");
    g.model.set_node_asset(&image, Some("photo"));
    let zone = g
        .model
        .create_zone(crate::zones::ZoneKind::Compute, Default::default())
        .expect("a compute zone");
    let output = g.model.zone_nodes(&zone).expect("paired").output.id;
    let item = g.model.zone_items_of(&zone)[0].id.clone();
    let sample = g.add("sample-texture");
    g.link((&image, "texture"), (&sample, "texture"));
    g.link((&zone, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&output, &item));
    let read = g.add("sample-texture");
    let out = g.output();
    g.link((&output, &item), (&read, "texture"));
    g.link((&read, "color"), (&out, "color"));
    (g, read)
}

#[test]
fn a_compute_zone_is_a_compute_pass_naga_validates() {
    let (g, _) = compute_zone_copying_image();
    let plan = g.program().plan;
    let passes = plan.flat_passes();
    let compute: Vec<_> = passes
        .iter()
        .filter(|p| p.program.compute().is_some())
        .collect();
    assert_eq!(compute.len(), 1, "one dispatch for the zone");
    let program = compute[0].program.compute().expect("compute");
    validate_compute(&program.code, &program.entry);
    assert_eq!(program.workgroup_size, [8, 8]);
    assert_eq!(compute[0].writes.len(), 1);
}

/// Samples the zone's item in the frame, so the zone's dispatch is part of the plan.
fn read_by_frame(g: &mut TestGraph, output: &str, item: &str) {
    let read = g.add("sample-texture");
    let uv = g.add("uv");
    let out = g.output();
    g.link((output, item), (&read, "texture"));
    g.link((&uv, "uv"), (&read, "uv"));
    g.link((&read, "color"), (&out, "color"));
}

/// A compute zone's id, its output node's id and its item's id, in a graph where
/// nothing is linked yet.
fn empty_zone(g: &mut TestGraph) -> (String, String, String) {
    let zone = g
        .model
        .create_zone(crate::zones::ZoneKind::Compute, Default::default())
        .expect("a compute zone");
    let output = g.model.zone_nodes(&zone).expect("paired").output.id;
    let item = g.model.zone_items_of(&zone)[0].id.clone();
    (zone, output, item)
}

#[test]
fn a_compute_zone_holds_the_nodes_downstream_of_its_input() {
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    let inside = g.add("sample-texture");
    let outside = g.add("uv");
    g.link((&zone, "uv"), (&inside, "uv"));
    g.link((&inside, "color"), (&output, &item));
    let analysis = g.model.zone_analysis(g.model.root());
    assert_eq!(analysis.node_zone.get(&inside), Some(&Some(zone.clone())));
    assert_eq!(analysis.node_zone.get(&outside), Some(&None));
    assert_eq!(
        analysis.zone_of(&output).map(|z| z.kind),
        Some(crate::zones::ZoneKind::Compute)
    );
    assert!(analysis.invalid_edges.is_empty());
}

#[test]
fn a_pixel_value_linked_into_a_compute_zone_is_invalid() {
    use crate::codegen::CodegenGraph;
    use crate::frame::{COMPUTE_PIXEL_REASON, FrameLink, FrameValueAnalysis};
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    let uv = g.add("uv");
    let add = g.add("add");
    g.link((&zone, "uv"), (&add, "operands"));
    g.link((&uv, "uv"), (&add, "operands"));
    g.link((&add, "result"), (&output, &item));
    let edge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == uv && e.target == add)
        .expect("linked")
        .clone();
    let analysis = FrameValueAnalysis::of(CodegenGraph {
        project: g.model.project(),
        resolver: g.model.resolver(),
    });
    assert_eq!(
        analysis.link(&[], &edge),
        Some(FrameLink::Invalid {
            reason: COMPUTE_PIXEL_REASON.into()
        })
    );
}

#[test]
fn a_sample_texture_without_uv_in_a_compute_zone_is_refused() {
    use crate::codegen::CodegenError;
    let mut g = TestGraph::new();
    g.model.add_asset(photo());
    let image = g.add("image");
    g.model.set_node_asset(&image, Some("photo"));
    let (zone, output, item) = empty_zone(&mut g);
    let sample = g.add("sample-texture");
    let to_float = g.add("to-float");
    let invocation = g.add(crate::nodes::INVOCATION);
    // The invocation reaches the zone through the sample's level, which is what puts the sample in it.
    g.link((&image, "texture"), (&sample, "texture"));
    g.link((&sample, "color"), (&output, &item));
    g.link((&to_float, "result"), (&sample, "level"));
    g.link(
        (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
        (&to_float, "e"),
    );
    let _ = zone;
    read_by_frame(&mut g, &output, &item);
    match g.model.generate() {
        Err(CodegenError::Unsupported(reason)) => {
            assert!(reason.contains("needs its uv linked"), "{reason}");
        }
        other => panic!("expected the sample refused, got {other:?}"),
    }
}

#[test]
fn an_invocation_writes_each_texel_its_own_value() {
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    let invocation = g.add(crate::nodes::INVOCATION);
    let to_float = g.add("to-float");
    // Linked from the output backwards: an invocation's link is valid only once it reaches the zone.
    g.link((&to_float, "result"), (&output, &item));
    g.link(
        (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
        (&to_float, "e"),
    );
    let _ = zone;
    read_by_frame(&mut g, &output, &item);
    let plan = g.program().plan;
    let compute: Vec<_> = plan
        .flat_passes()
        .into_iter()
        .filter_map(|p| p.program.compute().map(|c| (p, c)))
        .collect();
    assert_eq!(compute.len(), 1);
    let (_, program) = compute[0];
    validate_compute(&program.code, &program.entry);
    assert!(
        program.code.contains("runtime_invocation.local_index"),
        "{}",
        program.code
    );
}

/// The colour `node` gives at `uv` of a canvas of `resolution`, on the CPU.
fn evaluate_compute(g: &TestGraph, node: &str, uv: [f64; 2], resolution: [f64; 2]) -> Vec<f64> {
    let options = crate::evaluate::EvalOptions {
        resolution,
        ..crate::evaluate::EvalOptions::default()
    };
    crate::evaluate::evaluate_with(&g.model, node, "color", &options, uv).expect("evaluates")
}

/// A 4 by 4 compute zone whose item is the local index of its invocation, sampled
/// at each texel's centre. `workgroup` and `texels` are its settings, `None` for the defaults.
fn local_index_zone(workgroup: Option<&str>, texels: Option<&str>) -> (TestGraph, String) {
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    if let Some(value) = workgroup {
        g.model
            .set_setting(&output, crate::zones::WORKGROUP_SETTING, value);
    }
    if let Some(value) = texels {
        g.model
            .set_setting(&output, crate::zones::TEXELS_SETTING, value);
    }
    let invocation = g.add(crate::nodes::INVOCATION);
    let to_float = g.add("to-float");
    g.link((&to_float, "result"), (&output, &item));
    g.link(
        (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
        (&to_float, "e"),
    );
    let _ = zone;
    let read = g.add("sample-texture");
    let uv = g.add("uv");
    let out = g.output();
    g.link((&output, &item), (&read, "texture"));
    g.link((&uv, "uv"), (&read, "uv"));
    g.link((&read, "color"), (&out, "color"));
    (g, read)
}

#[test]
fn a_compute_zone_is_evaluated_per_texel_as_its_invocation_computes_it() {
    let (g, read) = local_index_zone(None, None);
    // Default 8 by 8 workgroups cover the 4 by 4 domain in one: each texel's
    // invocation is its own position in that workgroup.
    for y in 0..4 {
        for x in 0..4 {
            let uv = [(f64::from(x) + 0.5) / 4.0, 1.0 - (f64::from(y) + 0.5) / 4.0];
            let value = evaluate_compute(&g, &read, uv, [4.0, 4.0]);
            assert!(
                (value[0] - f64::from(y * 8 + x)).abs() < 1e-6,
                "texel {x},{y}: {value:?}"
            );
        }
    }
}

#[test]
fn texels_per_workgroup_splits_the_texels_among_workgroups() {
    // 2 by 2 texels per 4 by 4 workgroup: the texel (x, y) is local (x % 2, y % 2) of workgroup (x / 2, y / 2).
    let (g, read) = local_index_zone(Some("4x4"), Some("2x2"));
    for y in 0..4u32 {
        for x in 0..4u32 {
            let uv = [(f64::from(x) + 0.5) / 4.0, 1.0 - (f64::from(y) + 0.5) / 4.0];
            let value = evaluate_compute(&g, &read, uv, [4.0, 4.0]);
            let expected = f64::from((y % 2) * 4 + x % 2);
            assert!(
                (value[0] - expected).abs() < 1e-6,
                "texel {x},{y}: {value:?}"
            );
        }
    }
}

/// A compute zone nested in a Repeat Passes zone: the loop's item, linked into
/// the zone's input and read by a sample inside, makes the zone part of the loop.
#[test]
fn a_compute_zone_is_nested_in_a_repeat_passes_zone() {
    let mut g = TestGraph::new();
    let start = g
        .model
        .create_zone(crate::zones::ZoneKind::Passes, Default::default())
        .expect("a passes zone");
    let item = g.model.zone_items_of(&start)[0].id.clone();
    let (zone, output, out_item) = empty_zone(&mut g);
    let sample = g.add("sample-texture");
    let uv = g.add("uv");
    g.link((&start, &item), (&zone, crate::zones::COMPUTE_FROM_HANDLE));
    g.link((&start, &item), (&sample, "texture"));
    g.link((&zone, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&output, &out_item));
    let _ = uv;
    let analysis = g.model.zone_analysis(g.model.root());
    assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
    let nested = analysis.zone_of(&zone).expect("the compute zone");
    assert_eq!(nested.parent.as_deref(), Some(start.as_str()));
}

/// The invocation fixture's pixels, from its expect file, evaluated on the CPU at
/// each pixel's centre: the same values the GPU fixture checks.
#[test]
fn the_cpu_agrees_with_the_invocation_gpu_fixture() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../fixtures/gpu/feature-compute-zone-invocation"
    );
    let project = std::fs::read_to_string(format!("{dir}/project.json")).expect("the project");
    let model = GraphModel::new(GraphProject::from_json(&project).expect("loads"));
    let expect: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!("{dir}/expect.json")).expect("expect"),
    )
    .expect("json");
    let (width, height) = (4.0, 4.0);
    let pixels = expect["checks"][0]["pixels"].as_array().expect("pixels");
    assert_eq!(pixels.len(), 16);
    for pixel in pixels {
        let x = pixel["x"].as_f64().expect("x");
        let y = pixel["y"].as_f64().expect("y");
        let expected: Vec<f64> = pixel["rgba"]
            .as_array()
            .expect("rgba")
            .iter()
            .map(|v| v.as_f64().expect("number"))
            .collect();
        let uv = [(x + 0.5) / width, 1.0 - (y + 0.5) / height];
        let options = crate::evaluate::EvalOptions {
            resolution: [width, height],
            ..crate::evaluate::EvalOptions::default()
        };
        let got = crate::evaluate::evaluate_with(&model, "sample", "color", &options, uv)
            .expect("evaluates");
        for (g, e) in got.iter().zip(&expected) {
            assert!(
                (g - e).abs() < 0.002,
                "pixel {x},{y}: cpu {got:?}, gpu {expected:?}"
            );
        }
    }
}

/// A compute zone whose item is each invocation's Workgroup Read of its
/// neighbour: the Share of every invocation's local index, read at `local index + 1`
/// (or at `index`, when given). Built from the zone inwards, so each link is valid when
/// it is made: the Share and Read are in the zone through the zone's texel, and the
/// invocation's links come last.
fn workgroup_zone(workgroup: &str, index: Option<f64>) -> (TestGraph, String, String) {
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    g.model
        .set_setting(&output, crate::zones::WORKGROUP_SETTING, workgroup);
    let share = g.add(crate::nodes::WORKGROUP_SHARE);
    let read = g.add(crate::nodes::WORKGROUP_READ);
    let to_float = g.add("to-float");
    g.link((&zone, "texel"), (&share, "value"));
    g.link((&share, "shared"), (&read, "shared"));
    g.link((&read, "value"), (&to_float, "e"));
    g.link((&to_float, "result"), (&output, &item));
    let index_source = match index {
        Some(value) => {
            let literal = g.add("declare");
            g.force_type(&literal, WgslType::U32)
                .set(&literal, "x", value);
            (literal, "value")
        }
        None => {
            let one = g.add("declare");
            g.force_type(&one, WgslType::U32).set(&one, "x", 1.0);
            let next = g.add("add");
            g.force_type(&next, WgslType::U32);
            g.link((&one, "value"), (&next, "operands"));
            (next, "result")
        }
    };
    g.link((&index_source.0, index_source.1), (&read, "index"));
    let invocation = g.add(crate::nodes::INVOCATION);
    if index.is_none() {
        g.link(
            (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
            (&index_source.0, "operands"),
        );
    }
    g.link(
        (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
        (&share, "value"),
    );
    let sample = g.add("sample-texture");
    let uv = g.add("uv");
    let out = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&uv, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&out, "color"));
    (g, sample, output)
}

#[test]
fn each_invocation_reads_its_neighbours_shared_value() {
    let (g, sample, _) = workgroup_zone("8x8", None);
    for y in 0..4u32 {
        for x in 0..4u32 {
            let uv = [(f64::from(x) + 0.5) / 4.0, 1.0 - (f64::from(y) + 0.5) / 4.0];
            let value = evaluate_compute(&g, &sample, uv, [4.0, 4.0]);
            // The texel's invocation is local index y * 8 + x; its neighbour's index is one more.
            let expected = f64::from(y * 8 + x + 1);
            assert!(
                (value[0] - expected).abs() < 1e-6,
                "texel {x},{y}: {value:?}"
            );
        }
    }
}

#[test]
fn a_workgroup_read_past_the_last_invocation_clamps_to_it() {
    // A 2 by 2 workgroup has indices 0 to 3: reading index 4 gives the last invocation's value.
    let (g, sample, _) = workgroup_zone("2x2", Some(4.0));
    let value = evaluate_compute(&g, &sample, [0.25, 0.75], [2.0, 2.0]);
    assert!((value[0] - 3.0).abs() < 1e-6, "{value:?}");
}

#[test]
fn the_neighbour_exchange_program_is_valid_wgsl_with_barriers_around_the_share() {
    let (g, _, _) = workgroup_zone("8x8", None);
    let plan = g.program().plan;
    let compute: Vec<_> = plan
        .flat_passes()
        .into_iter()
        .filter_map(|p| p.program.compute())
        .collect();
    assert_eq!(compute.len(), 1);
    let program = compute[0];
    validate_compute(&program.code, &program.entry);
    assert!(
        program
            .code
            .contains("var<workgroup> runtime_shared_0: array<u32, 64>;")
    );
    assert_eq!(program.workgroup_memory, 64 * 4);
    let write = program
        .code
        .find("runtime_shared_0[runtime_invocation.local_index] =")
        .expect("the share writes");
    assert!(
        program.code[..write]
            .trim_end()
            .ends_with("workgroupBarrier();"),
        "{}",
        program.code
    );
    assert!(program.code[write..].contains("workgroupBarrier();"));
    assert!(program.code.contains("runtime_shared_0[min("));
}

#[test]
fn a_workgroup_share_or_read_outside_a_compute_zone_is_invalid() {
    use crate::graph::Connection;
    let mut g = TestGraph::new();
    let value = g.add("declare");
    g.force_type(&value, WgslType::U32);
    let share = g.add(crate::nodes::WORKGROUP_SHARE);
    let read = g.add(crate::nodes::WORKGROUP_READ);
    // Outside a zone these links are refused when made, so they are made directly, and analysed as they are.
    assert!(
        g.model
            .connect(Connection::new(&value, "value", &share, "value"))
    );
    assert!(
        g.model
            .connect(Connection::new(&share, "shared", &read, "shared"))
    );
    let analysis = g.model.zone_analysis(g.model.root());
    let edge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == share && e.target == read)
        .expect("linked")
        .clone();
    assert!(analysis.invalid_edges.contains(&edge.id));
    assert!(analysis.reasons.contains_key(&edge.id));
}

/// A repeat zone inside a compute zone: its item starts at each texel, and every
/// iteration shares the item through workgroup memory and reads it back at index 0.
/// Its count is `count` when given, else the invocation's local index, linked last so
/// that the link is the one a Share makes invalid.
fn repeat_share_zone(count: Option<f64>) -> (TestGraph, String) {
    use crate::zones::{ITERATIONS_HANDLE, ZoneKind};
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    let repeat = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .expect("a repeat zone");
    let repeat_item = g.model.zone_items_of(&repeat)[0].id.clone();
    let repeat_output = g.model.zone_nodes(&repeat).expect("paired").output.id;
    let to_float = g.add("to-float");
    g.link((&zone, "texel"), (&to_float, "e"));
    g.link((&to_float, "result"), (&repeat, &repeat_item));
    let share = g.add(crate::nodes::WORKGROUP_SHARE);
    let read = g.add(crate::nodes::WORKGROUP_READ);
    let first = g.add("declare");
    g.force_type(&first, WgslType::U32).set(&first, "x", 0.0);
    g.link((&repeat, &repeat_item), (&share, "value"));
    g.link((&share, "shared"), (&read, "shared"));
    g.link((&first, "value"), (&read, "index"));
    g.link((&read, "value"), (&repeat_output, &repeat_item));
    g.link((&repeat_output, &repeat_item), (&output, &item));
    match count {
        Some(n) => {
            g.set(&repeat, ITERATIONS_HANDLE, n);
        }
        None => {
            use crate::graph::Connection;
            let invocation = g.add(crate::nodes::INVOCATION);
            assert!(g.model.connect(Connection::new(
                &invocation,
                crate::nodes::INVOCATION_LOCAL_INDEX,
                &repeat,
                ITERATIONS_HANDLE,
            )));
        }
    }
    let sample = g.add("sample-texture");
    let uv = g.add("uv");
    let out = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&uv, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&out, "color"));
    (g, repeat)
}

fn compute_code(g: &TestGraph) -> (String, String) {
    let plan = g.program().plan;
    let compute: Vec<_> = plan
        .flat_passes()
        .into_iter()
        .filter_map(|p| p.program.compute())
        .collect();
    assert_eq!(compute.len(), 1);
    (compute[0].code.clone(), compute[0].entry.clone())
}

#[test]
fn a_workgroup_share_in_a_repeat_zone_with_a_constant_count_is_valid() {
    let (g, repeat) = repeat_share_zone(Some(2.0));
    let analysis = g.model.zone_analysis(g.model.root());
    assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
    assert!(analysis.zone_of(&repeat).is_some());
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
    assert!(code.contains("workgroupBarrier();"), "{code}");
    // The loop's count is constant, and so is the read index: the read is uniform.
    assert!(
        code.contains("workgroupUniformLoad(&runtime_shared_0["),
        "{code}"
    );
}

#[test]
fn a_workgroup_share_in_a_repeat_zone_with_a_varying_count_is_invalid() {
    let (g, repeat) = repeat_share_zone(None);
    let analysis = g.model.zone_analysis(g.model.root());
    let count = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == repeat && e.target_handle == crate::zones::ITERATIONS_HANDLE)
        .expect("the count is linked")
        .clone();
    assert!(analysis.invalid_edges.contains(&count.id));
    let reason = analysis.reasons.get(&count.id).expect("with a reason");
    assert!(reason.contains("Workgroup Share"), "{reason}");
    // The invalid count is disconnected, so the program is still valid WGSL.
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
}

#[test]
fn a_count_that_varies_is_refused_once_a_share_is_in_its_zone() {
    use crate::graph::Connection;
    let (mut g, repeat) = repeat_share_zone(Some(2.0));
    let invocation = g.add(crate::nodes::INVOCATION);
    assert!(!g.model.is_valid_connection(&Connection::new(
        &invocation,
        crate::nodes::INVOCATION_LOCAL_INDEX,
        &repeat,
        crate::zones::ITERATIONS_HANDLE,
    )));
}

#[test]
fn a_workgroup_read_with_a_uniform_index_loads_uniformly() {
    let (g, _, _) = workgroup_zone("8x8", Some(2.0));
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
    assert!(
        code.contains("workgroupUniformLoad(&runtime_shared_0[min("),
        "{code}"
    );
}

#[test]
fn a_workgroup_read_with_a_varying_index_loads_plainly() {
    let (g, _, _) = workgroup_zone("8x8", None);
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
    assert!(!code.contains("workgroupUniformLoad"), "{code}");
    assert!(code.contains("runtime_shared_0[min("), "{code}");
}

/// A repeat zone whose item counts how often it ran: its input, its output and the item.
fn counting_loop(g: &mut TestGraph) -> (String, String, String) {
    let repeat = g
        .model
        .create_zone(crate::zones::ZoneKind::Repeat, Default::default())
        .expect("a repeat zone");
    let item = g.model.zone_items_of(&repeat)[0].id.clone();
    let end = g.model.zone_nodes(&repeat).expect("paired").output.id;
    let add = g.add("add");
    let one = g.add("declare");
    g.force_type(&one, WgslType::F32).set(&one, "x", 1.0);
    g.link((&repeat, &item), (&add, "operands"));
    g.link((&one, "value"), (&add, "operands"));
    g.link((&add, "result"), (&end, &item));
    (repeat, end, item)
}

#[test]
fn what_a_loop_with_a_varying_count_makes_varies() {
    use crate::zones::ITERATIONS_HANDLE;
    let (mut g, repeat) = repeat_share_zone(Some(2.0));
    let (counting, end, item) = counting_loop(&mut g);
    let invocation = g.add(crate::nodes::INVOCATION);
    let to_int = g.add("to-int");
    g.link((&end, &item), (&to_int, "e"));
    g.link((&to_int, "result"), (&repeat, ITERATIONS_HANDLE));
    assert!(g.model.connect(crate::graph::Connection::new(
        &invocation,
        crate::nodes::INVOCATION_LOCAL_INDEX,
        &counting,
        ITERATIONS_HANDLE,
    )));
    let analysis = g.model.zone_analysis(g.model.root());
    let count = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == repeat && e.target_handle == ITERATIONS_HANDLE)
        .expect("the count is linked");
    assert!(analysis.invalid_edges.contains(&count.id));
}

#[test]
fn a_read_in_a_loop_with_a_varying_count_loads_plainly() {
    use crate::zones::ITERATIONS_HANDLE;
    let mut g = TestGraph::new();
    let (zone, output, item) = empty_zone(&mut g);
    let repeat = g
        .model
        .create_zone(crate::zones::ZoneKind::Repeat, Default::default())
        .expect("a repeat zone");
    let repeat_item = g.model.zone_items_of(&repeat)[0].id.clone();
    let end = g.model.zone_nodes(&repeat).expect("paired").output.id;
    let to_float = g.add("to-float");
    g.link((&zone, "texel"), (&to_float, "e"));
    g.link((&to_float, "result"), (&repeat, &repeat_item));
    g.link((&end, &repeat_item), (&output, &item));
    let share = g.add(crate::nodes::WORKGROUP_SHARE);
    let read = g.add(crate::nodes::WORKGROUP_READ);
    let index = g.add("to-uint");
    g.link((&to_float, "result"), (&share, "value"));
    g.link((&share, "shared"), (&read, "shared"));
    g.link((&repeat, crate::zones::ITERATION_HANDLE), (&index, "e"));
    g.link((&index, "result"), (&read, "index"));
    g.link((&read, "value"), (&end, &repeat_item));
    let sample = g.add("sample-texture");
    let uv = g.add("uv");
    let out = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&uv, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&out, "color"));
    assert!(compute_code(&g).0.contains("workgroupUniformLoad"));

    let invocation = g.add(crate::nodes::INVOCATION);
    g.link(
        (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
        (&repeat, ITERATIONS_HANDLE),
    );
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
    assert!(!code.contains("workgroupUniformLoad"), "{code}");
}

#[test]
fn compute_settings_refuse_what_the_dispatch_cannot_run_and_say_why() {
    let mut g = TestGraph::new();
    let (zone, output, _) = empty_zone(&mut g);
    let refusal = g
        .model
        .set_compute_setting(&output, crate::zones::WORKGROUP_SETTING, "4x4")
        .expect_err("texels of 8 by 8 don't fit a 4 by 4 workgroup");
    assert!(refusal.contains("lower the texels first"), "{refusal}");
    g.model
        .set_compute_setting(&output, crate::zones::TEXELS_SETTING, "4x4")
        .expect("texels fit the default workgroup");
    g.model
        .set_compute_setting(&output, crate::zones::WORKGROUP_SETTING, "4x4")
        .expect("the workgroup now fits the texels");
    assert!(
        g.model
            .set_compute_setting(&output, crate::zones::TEXELS_SETTING, "16x16")
            .is_err()
    );
    assert!(
        g.model
            .set_compute_setting(&output, crate::zones::WORKGROUP_SETTING, "3x3")
            .is_err()
    );
    assert!(
        g.model
            .set_compute_setting(&output, crate::zones::DOMAIN_SETTING, "no-such-item")
            .is_err()
    );
    let item = g.model.zone_items_of(&zone)[0].id.clone();
    g.model
        .set_compute_setting(&output, crate::zones::DOMAIN_SETTING, &item)
        .expect("an item of the zone");
}

#[test]
fn the_domain_setting_picks_the_item_the_dispatch_covers() {
    let mut g = TestGraph::new();
    g.model.add_asset(photo());
    let image = g.add("image");
    g.model.set_node_asset(&image, Some("photo"));
    let (zone, output, first) = empty_zone(&mut g);
    let second = g
        .model
        .add_zone_item(&zone, crate::types::HandleType::inferred(), Some("Second"))
        .expect("an item")
        .id;
    for item in [&first, &second] {
        let sample = g.add("sample-texture");
        g.link((&image, "texture"), (&sample, "texture"));
        g.link((&zone, "uv"), (&sample, "uv"));
        g.link((&sample, "color"), (&output, item));
    }
    read_by_frame(&mut g, &output, &first);
    let domain = |g: &TestGraph| {
        g.program()
            .plan
            .flat_passes()
            .into_iter()
            .find_map(|p| match p.program.compute().map(|c| &c.domain.of) {
                Some(crate::codegen::DomainSource::Resource(id)) => Some(id.clone()),
                _ => None,
            })
            .expect("a compute pass")
    };
    let before = domain(&g);
    g.model
        .set_compute_setting(&output, crate::zones::DOMAIN_SETTING, &second)
        .expect("an item of the zone");
    assert_ne!(before, domain(&g));
}

#[test]
fn a_compute_zone_item_takes_a_format_and_a_size() {
    let mut g = TestGraph::new();
    let (zone, _, item) = empty_zone(&mut g);
    g.model.set_zone_item_format(
        &zone,
        &item,
        Some(crate::passes::TextureFormat::Rgba16Float),
    );
    g.model
        .set_zone_item_size(&zone, &item, Some(crate::passes::ItemSizeMode::Scale));
    let items = g.model.zone_items_of(&zone);
    assert_eq!(items[0].format.as_deref(), Some("rgba16float"));
    assert_eq!(items[0].size.as_deref(), Some("scale"));
}

/// Makes a group in the active document, and builds its body with `build`, which
/// gets the body's key, Group Input and Group Output node ids. Returns the group
/// node's id in the active document and its definition's key.
fn make_group(
    g: &mut TestGraph,
    build: impl FnOnce(&mut TestGraph, &str, &str, &str),
) -> (String, String) {
    let group = g
        .model
        .create_group(crate::graph::Point::default())
        .expect("a group");
    let key = g
        .model
        .root()
        .node(&group)
        .and_then(|n| n.definition_ref().map(str::to_owned))
        .expect("the group's definition");
    g.model.enter_group(&group);
    let body = g.model.active_document();
    let input = body
        .nodes()
        .iter()
        .find(|n| n.is(crate::graph::GROUP_INPUT))
        .expect("an input node")
        .id
        .clone();
    let output = body
        .nodes()
        .iter()
        .find(|n| n.is(crate::graph::GROUP_OUTPUT))
        .expect("an output node")
        .id
        .clone();
    build(g, &key, &input, &output);
    g.model.exit_group();
    (group, key)
}

/// The id of the first handle of `side` of the definition `key`.
fn handle_of(g: &TestGraph, key: &str, input: bool) -> String {
    let def = g.model.project().document(key).expect("the definition");
    let handles = if input { &def.inputs } else { &def.outputs };
    handles[0].id.clone()
}

/// Makes a group's value input and output the texel's float vector, so the value is
/// linked from the zone's texel before the group is reached by any other link.
fn set_vector_value(g: &mut TestGraph, key: &str) {
    use crate::graph::GroupSide;
    let value = handle_of(g, key, true);
    let out = handle_of(g, key, false);
    let vector = crate::types::HandleType::Fixed(WgslType::Vec2f);
    g.model
        .set_handle_type(key, GroupSide::Input, &value, vector.clone());
    g.model
        .set_handle_type(key, GroupSide::Output, &out, vector);
}

/// A group `Tile` holding a Workgroup Share of its input `value`, read back at
/// its input `index` as `out`. Returns the instance made in the root, and the key
/// and handle ids of its definition: value, index and out.
fn share_and_read_group(g: &mut TestGraph) -> (String, String, [String; 3]) {
    let (instance, key) = make_group(g, |g, key, input, output| {
        set_vector_value(g, key);
        let index = g
            .model
            .add_handle(
                key,
                crate::graph::GroupSide::Input,
                crate::types::HandleType::Fixed(WgslType::U32),
                None,
                None,
            )
            .expect("an index input")
            .id;
        let value = handle_of(g, key, true);
        let out = handle_of(g, key, false);
        let share = g.add(crate::nodes::WORKGROUP_SHARE);
        let read = g.add(crate::nodes::WORKGROUP_READ);
        g.link((input, &value), (&share, "value"));
        g.link((input, &index), (&read, "index"));
        g.link((&share, "shared"), (&read, "shared"));
        g.link((&read, "value"), (output, &out));
    });
    let def = g.model.project().document(&key).expect("the definition");
    let ids = [
        def.inputs[0].id.clone(),
        def.inputs[1].id.clone(),
        def.outputs[0].id.clone(),
    ];
    (instance, key, ids)
}

#[test]
fn a_group_holding_a_share_and_read_is_valid_on_its_own() {
    let mut g = TestGraph::new();
    let (_, key, _) = share_and_read_group(&mut g);
    let analysis = g
        .model
        .zone_analysis(g.model.project().document(&key).expect("def"));
    assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
}

#[test]
fn a_group_holding_a_share_is_refused_where_it_is_called_outside_a_compute_zone() {
    use crate::graph::Connection;
    let mut g = TestGraph::new();
    let (_, key, [value, _, _]) = share_and_read_group(&mut g);
    let lone = g
        .model
        .add_group_instance(&key, crate::graph::Point::default())
        .expect("an instance");
    let source = g.add("declare");
    g.force_type(&source, WgslType::F32);
    assert!(
        g.model
            .connect(Connection::new(&source, "value", &lone, &value))
    );
    let analysis = g.model.zone_analysis(g.model.root());
    let edge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == lone)
        .expect("linked")
        .clone();
    assert!(analysis.invalid_edges.contains(&edge.id));
    let reason = analysis.reasons.get(&edge.id).expect("with a reason");
    assert!(reason.contains("compute zone"), "{reason}");
}

#[test]
fn a_group_holding_an_invocation_is_refused_outside_a_compute_zone() {
    use crate::graph::Connection;
    let mut g = TestGraph::new();
    let (_, key) = make_group(&mut g, |g, key, _, output| {
        let out = handle_of(g, key, false);
        g.model.set_handle_type(
            key,
            crate::graph::GroupSide::Output,
            &out,
            crate::types::HandleType::Fixed(WgslType::U32),
        );
        let invocation = g.add(crate::nodes::INVOCATION);
        g.link(
            (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
            (output, &out),
        );
    });
    let lone = g
        .model
        .add_group_instance(&key, crate::graph::Point::default())
        .expect("an instance");
    let out = handle_of(&g, &key, false);
    let sink = g.add("to-float");
    assert!(g.model.connect(Connection::new(&lone, &out, &sink, "e")));
    let analysis = g.model.zone_analysis(g.model.root());
    let edge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == lone)
        .expect("linked")
        .clone();
    assert!(analysis.invalid_edges.contains(&edge.id));
    let reason = analysis.reasons.get(&edge.id).expect("with a reason");
    assert!(
        reason.contains("exist only inside a compute zone"),
        "{reason}"
    );
    let definition = g
        .model
        .zone_analysis(g.model.project().document(&key).expect("def"));
    assert!(definition.invalid_edges.is_empty(), "valid on its own");
}

/// Two calls of `Tile` in one compute zone, built from the zone inwards: the texel
/// feeds both values, the first reads its own invocation's (its index is the local
/// index, linked last), the second reads invocation 3's. The item adds their results.
fn two_calls_of_tile(g: &mut TestGraph) -> (String, String, String) {
    let (first, key, [value, index, out]) = share_and_read_group(g);
    let (zone, output, item) = empty_zone(g);
    g.model
        .set_setting(&output, crate::zones::WORKGROUP_SETTING, "2x2");
    g.model
        .set_setting(&output, crate::zones::TEXELS_SETTING, "2x2");
    let to_float = g.add("to-float");
    g.link((&zone, "texel"), (&to_float, "e"));
    g.link((&to_float, "result"), (&first, &value));
    let second = g
        .model
        .add_group_instance(&key, crate::graph::Point::default())
        .expect("a second instance");
    g.link((&to_float, "result"), (&second, &value));
    let three = g.add("declare");
    g.force_type(&three, WgslType::U32).set(&three, "x", 3.0);
    g.link((&three, "value"), (&second, &index));
    let sum = g.add("add");
    g.link((&first, &out), (&sum, "operands"));
    g.link((&second, &out), (&sum, "operands"));
    g.link((&sum, "result"), (&output, &item));
    let invocation = g.add(crate::nodes::INVOCATION);
    g.link(
        (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
        (&first, &index),
    );
    let sample = g.add("sample-texture");
    let uv = g.add("uv");
    let out_node = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&uv, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&out_node, "color"));
    (zone, output, sample)
}

#[test]
fn a_group_with_a_share_called_twice_in_one_zone_computes_each_call_on_the_cpu() {
    let mut g = TestGraph::new();
    let (_, _, sample) = two_calls_of_tile(&mut g);
    assert!(
        g.model
            .zone_analysis(g.model.root())
            .invalid_edges
            .is_empty()
    );
    let plan = g.program().plan;
    let program = plan
        .flat_passes()
        .into_iter()
        .find_map(|p| p.program.compute())
        .expect("a compute pass");
    validate_compute(&program.code, &program.entry);
    // Each call's group has its own function, and its own workgroup array.
    assert_eq!(
        program.code.matches("fn group_").count(),
        2,
        "{}",
        program.code
    );
    assert!(
        program
            .code
            .contains("var<workgroup> runtime_shared_0: array<vec2f, 4>;")
    );
    assert!(
        program
            .code
            .contains("var<workgroup> runtime_shared_1: array<vec2f, 4>;")
    );
    assert_eq!(program.workgroup_memory, 2 * 4 * 8);
    for y in 0..2u32 {
        for x in 0..2u32 {
            let uv = [(f64::from(x) + 0.5) / 2.0, 1.0 - (f64::from(y) + 0.5) / 2.0];
            let value = evaluate_compute(&g, &sample, uv, [2.0, 2.0]);
            // Each texel's float: the first call reads its own texel, the second invocation 3's, (1, 1).
            let expected = [f64::from(x) + 1.0, f64::from(y) + 1.0];
            assert!(
                (value[0] - expected[0]).abs() < 1e-6 && (value[1] - expected[1]).abs() < 1e-6,
                "texel {x},{y}: {value:?}"
            );
        }
    }
}

/// Where a group's repeat count comes from.
#[derive(Clone, Copy, PartialEq)]
enum GroupCount {
    /// A literal in the group.
    Constant,
    /// A group input the caller gives, which may vary.
    Input,
    /// A group input compiled in, so the same for every call.
    Compiled,
}

/// A group whose body is a repeat zone of `count`, holding a Workgroup Share of its
/// `value` input and a Workgroup Read of it at index 0, its item the read's value.
/// Returns the group's instance in the active document, its key, and the handle ids
/// of its value, count (when it has one) and out.
fn tile_with_repeat(g: &mut TestGraph, count: GroupCount) -> (String, String, Vec<String>) {
    use crate::zones::ITERATIONS_HANDLE;
    let (instance, key) = make_group(g, |g, key, input, output| {
        set_vector_value(g, key);
        let value = handle_of(g, key, true);
        let out = handle_of(g, key, false);
        let repeat = g
            .model
            .create_zone(crate::zones::ZoneKind::Repeat, Default::default())
            .expect("a repeat zone");
        let item = g.model.zone_items_of(&repeat)[0].id.clone();
        let end = g.model.zone_nodes(&repeat).expect("paired").output.id;
        g.link((input, &value), (&repeat, &item));
        let share = g.add(crate::nodes::WORKGROUP_SHARE);
        let read = g.add(crate::nodes::WORKGROUP_READ);
        let first = g.add("declare");
        g.force_type(&first, WgslType::U32).set(&first, "x", 0.0);
        g.link((&repeat, &item), (&share, "value"));
        g.link((&share, "shared"), (&read, "shared"));
        g.link((&first, "value"), (&read, "index"));
        g.link((&read, "value"), (&end, &item));
        g.link((&end, &item), (output, &out));
        match count {
            GroupCount::Constant => {
                g.set(&repeat, ITERATIONS_HANDLE, 2.0);
            }
            GroupCount::Input | GroupCount::Compiled => {
                let handle = g
                    .model
                    .add_handle(
                        key,
                        crate::graph::GroupSide::Input,
                        crate::types::HandleType::Fixed(WgslType::I32),
                        None,
                        None,
                    )
                    .expect("a count input")
                    .id;
                if count == GroupCount::Compiled {
                    g.model.set_handle_compiled(key, &handle, true);
                }
                // A varying count is refused when linked, so it's connected as the editor's own refusal allows.
                let link =
                    crate::graph::Connection::new(input, &handle, &repeat, ITERATIONS_HANDLE);
                if count == GroupCount::Compiled {
                    g.link((input, &handle), (&repeat, ITERATIONS_HANDLE));
                } else {
                    assert!(g.model.connect(link));
                }
            }
        }
    });
    let def = g.model.project().document(&key).expect("the definition");
    let mut handles = vec![def.inputs[0].id.clone()];
    if count != GroupCount::Constant {
        handles.push(def.inputs[1].id.clone());
    }
    handles.push(def.outputs[0].id.clone());
    (instance, key, handles)
}

/// Where a called group's count comes from: nothing, the invocation's local index
/// (which varies), or a node given as is.
enum CountFrom<'a> {
    None,
    Invocation,
    Node(&'a str, &'a str),
}

/// Calls a group instance in a compute zone, built from the zone inwards so every
/// link is valid when it's made: the instance's value is the zone's texel, which
/// puts it in the zone, then its out is the zone's item, then the count (when it
/// comes from the invocation's local index, linked last). Returns the sample of the
/// item in the frame.
fn call_tile_in_zone(
    g: &mut TestGraph,
    instance: &str,
    handles: &[String],
    count: CountFrom,
) -> String {
    use crate::graph::Connection;
    let (zone, output, item) = empty_zone(g);
    g.model
        .set_setting(&output, crate::zones::WORKGROUP_SETTING, "2x2");
    g.model
        .set_setting(&output, crate::zones::TEXELS_SETTING, "2x2");
    let to_float = g.add("to-float");
    g.link((&zone, "texel"), (&to_float, "e"));
    g.link((&to_float, "result"), (instance, &handles[0]));
    let out = handles.last().expect("an out").clone();
    g.link((instance, &out), (&output, &item));
    let invocation = g.add(crate::nodes::INVOCATION);
    let to_int = g.add("to-int");
    match count {
        CountFrom::None => {}
        CountFrom::Invocation => {
            assert!(
                g.model
                    .connect(Connection::new(&to_int, "result", instance, &handles[1],))
            );
            g.link(
                (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
                (&to_int, "e"),
            );
        }
        CountFrom::Node(node, handle) => {
            assert!(
                g.model
                    .connect(Connection::new(node, handle, instance, &handles[1],))
            );
        }
    }
    let sample = g.add("sample-texture");
    let uv = g.add("uv");
    let out_node = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&uv, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&out_node, "color"));
    sample
}

#[test]
fn a_group_with_a_share_in_a_constant_loop_is_valid_in_a_zone_and_on_its_own() {
    let mut g = TestGraph::new();
    let (instance, key, handles) = tile_with_repeat(&mut g, GroupCount::Constant);
    let definition = g
        .model
        .zone_analysis(g.model.project().document(&key).expect("def"));
    assert!(
        definition.invalid_edges.is_empty(),
        "{:?}",
        definition.reasons
    );
    let _ = call_tile_in_zone(&mut g, &instance, &handles, CountFrom::None);
    let analysis = g.model.zone_analysis(g.model.root());
    assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
    assert!(code.contains("workgroupBarrier();"), "{code}");
    // A group's reads load plainly: their control flow is the caller's, which the group doesn't know.
    assert!(!code.contains("workgroupUniformLoad"), "{code}");
}

#[test]
fn a_group_whose_loop_count_is_a_varying_input_refuses_the_count_in_its_definition() {
    use crate::zones::ITERATIONS_HANDLE;
    let mut g = TestGraph::new();
    let (_, key, _) = tile_with_repeat(&mut g, GroupCount::Input);
    let definition = g.model.project().document(&key).expect("def").clone();
    let analysis = g.model.zone_analysis(&definition);
    let count = definition
        .edges()
        .iter()
        .find(|e| e.target_handle == ITERATIONS_HANDLE)
        .expect("the count is linked");
    assert!(analysis.invalid_edges.contains(&count.id));
    let reason = analysis.reasons.get(&count.id).expect("with a reason");
    assert!(reason.contains("Workgroup Share"), "{reason}");
}

#[test]
fn a_group_with_a_share_inside_a_loop_whose_count_varies_refuses_that_count() {
    use crate::graph::Connection;
    use crate::zones::{ITERATIONS_HANDLE, ZoneKind};
    let mut g = TestGraph::new();
    let (tile, _, handles) = tile_with_repeat(&mut g, GroupCount::Constant);
    let (zone, output, item) = empty_zone(&mut g);
    g.model
        .set_setting(&output, crate::zones::WORKGROUP_SETTING, "2x2");
    g.model
        .set_setting(&output, crate::zones::TEXELS_SETTING, "2x2");
    let caller = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .expect("a repeat zone");
    let caller_item = g.model.zone_items_of(&caller)[0].id.clone();
    let caller_end = g.model.zone_nodes(&caller).expect("paired").output.id;
    let to_float = g.add("to-float");
    g.link((&zone, "texel"), (&to_float, "e"));
    g.link((&to_float, "result"), (&caller, &caller_item));
    g.link((&caller, &caller_item), (&tile, &handles[0]));
    g.link((&tile, &handles[1]), (&caller_end, &caller_item));
    g.link((&caller_end, &caller_item), (&output, &item));
    let invocation = g.add(crate::nodes::INVOCATION);
    let to_int = g.add("to-int");
    // The count is connected as the editor would have refused it: the invocation reaches
    // the zone only through the count.
    assert!(g.model.connect(Connection::new(
        &invocation,
        crate::nodes::INVOCATION_LOCAL_INDEX,
        &to_int,
        "e",
    )));
    assert!(g.model.connect(Connection::new(
        &to_int,
        "result",
        &caller,
        ITERATIONS_HANDLE,
    )));
    let analysis = g.model.zone_analysis(g.model.root());
    let count = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == caller && e.target_handle == ITERATIONS_HANDLE)
        .expect("the count is linked")
        .clone();
    assert!(analysis.invalid_edges.contains(&count.id));
    let reason = analysis.reasons.get(&count.id).expect("with a reason");
    assert!(reason.contains("Workgroup Share"), "{reason}");
    read_by_frame(&mut g, &output, &item);
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
}

#[test]
fn a_group_whose_count_input_varies_still_makes_valid_wgsl_when_called() {
    let mut g = TestGraph::new();
    let (instance, _, handles) = tile_with_repeat(&mut g, GroupCount::Input);
    let _ = call_tile_in_zone(&mut g, &instance, &handles, CountFrom::Invocation);
    // The count is refused inside the group, so the call's count link stays, unused.
    let analysis = g.model.zone_analysis(g.model.root());
    let count = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == instance && e.target_handle == handles[1])
        .expect("the count is linked")
        .clone();
    assert!(
        !analysis.invalid_edges.contains(&count.id),
        "{:?}",
        analysis.reasons
    );
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
}

#[test]
fn a_group_whose_loop_count_is_compiled_in_is_valid_in_a_zone() {
    let mut g = TestGraph::new();
    let (instance, key, handles) = tile_with_repeat(&mut g, GroupCount::Compiled);
    let definition = g
        .model
        .zone_analysis(g.model.project().document(&key).expect("def"));
    assert!(
        definition.invalid_edges.is_empty(),
        "{:?}",
        definition.reasons
    );
    let count = g.add("declare");
    g.force_type(&count, WgslType::I32).set(&count, "x", 2.0);
    let _ = call_tile_in_zone(
        &mut g,
        &instance,
        &handles,
        CountFrom::Node(&count, "value"),
    );
    let analysis = g.model.zone_analysis(g.model.root());
    assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
}

#[test]
fn a_group_cannot_pass_workgroup_memory_across_its_boundary() {
    use crate::graph::GroupSide;
    use crate::types::HandleType;
    let mut g = TestGraph::new();
    let (_, key, [value, _, _]) = share_and_read_group(&mut g);
    assert!(
        g.model
            .add_handle(
                &key,
                GroupSide::Output,
                HandleType::Fixed(WgslType::Shared),
                None,
                None,
            )
            .is_none()
    );
    g.model.set_handle_type(
        &key,
        GroupSide::Input,
        &value,
        HandleType::Fixed(WgslType::Shared),
    );
    let definition = g.model.project().document(&key).expect("def");
    let input = definition
        .inputs
        .iter()
        .find(|h| h.id == value)
        .expect("the value");
    assert_eq!(input.ty, HandleType::Fixed(WgslType::Vec2f));
    let mut shared = definition.clone();
    shared.inputs[0].ty = HandleType::Fixed(WgslType::Shared);
    let issues = crate::graph::document_issues(&key, &shared);
    assert!(
        issues
            .iter()
            .any(|issue| matches!(issue, crate::graph::GraphIssue::SharedBoundary { .. })),
        "{issues:?}"
    );
}

#[test]
fn a_group_with_a_compute_zone_of_its_own_is_called_outside_one() {
    use crate::graph::GroupSide;
    use crate::types::HandleType;
    let mut g = TestGraph::new();
    let (_, tile, [value, _, out]) = share_and_read_group(&mut g);
    let (dispatch, key) = make_group(&mut g, |g, key, _, end| {
        let image = handle_of(g, key, false);
        g.model.set_handle_type(
            key,
            GroupSide::Output,
            &image,
            HandleType::Fixed(WgslType::Texture),
        );
        let (zone, output, item) = empty_zone(g);
        let call = g
            .model
            .add_group_instance(&tile, crate::graph::Point::default())
            .expect("an instance");
        g.link((&zone, "uv"), (&call, &value));
        g.link((&call, &out), (&output, &item));
        g.link((&output, &item), (end, &image));
    });
    let image = handle_of(&g, &key, false);
    read_by_frame(&mut g, &dispatch, &image);
    for doc in [
        g.model.root(),
        g.model.project().document(&key).expect("the definition"),
    ] {
        let analysis = g.model.zone_analysis(doc);
        assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
    }
    let (code, entry) = compute_code(&g);
    validate_compute(&code, &entry);
    assert_eq!(code.matches("var<workgroup>").count(), 1, "{code}");
}

#[test]
fn a_group_reading_only_the_invocation_is_in_the_zone_it_reaches() {
    use crate::graph::GroupSide;
    use crate::types::HandleType;
    let mut g = TestGraph::new();
    let (call, key) = make_group(&mut g, |g, key, _, end| {
        let out = handle_of(g, key, false);
        g.model.set_handle_type(
            key,
            GroupSide::Output,
            &out,
            HandleType::Fixed(WgslType::U32),
        );
        let invocation = g.add(crate::nodes::INVOCATION);
        g.link(
            (&invocation, crate::nodes::INVOCATION_LOCAL_INDEX),
            (end, &out),
        );
    });
    let out = handle_of(&g, &key, false);
    let (zone, output, item) = empty_zone(&mut g);
    let to_float = g.add("to-float");
    g.link((&to_float, "result"), (&output, &item));
    g.link((&call, &out), (&to_float, "e"));
    let analysis = g.model.zone_analysis(g.model.root());
    assert!(analysis.invalid_edges.is_empty(), "{:?}", analysis.reasons);
    assert_eq!(analysis.node_zone.get(&call), Some(&Some(zone)));
}

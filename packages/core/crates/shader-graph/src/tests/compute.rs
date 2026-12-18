//! Compute zones: their programs, the plans and player plans they make, and what they compute on the CPU.

use std::rc::Rc;

use crate::assets::{Asset, AssetFile, AssetKind, asset_file};
use crate::codegen::{PLAN_TARGET, ShaderOptions, to_player_plan};
use crate::graph::ROOT_ID;
use crate::graph::{GraphModel, GraphProject};
use crate::testing::{TestGraph, validate_compute};
use crate::types::WgslType;

fn photo() -> Asset {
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
    assert_eq!(dispatch.domain, 0);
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
            .find_map(|p| p.program.compute().map(|c| c.domain.resource.clone()))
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

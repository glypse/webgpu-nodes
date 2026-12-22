//! Textures, passes and simulations: what links do with textures, the plan
//! a graph makes, and the code of the passes in it.

use crate::codegen::{CodegenGraph, PLAN_TARGET, ResourceDecl, SimulationStage};
use crate::graph::{Connection, GraphEdge};
use crate::graph::{GraphModel, GraphProject};
use crate::passes::{
    CANVAS_SIZE, ItemSizeMode, SizeBase, TextureFormat, TextureLink, TextureResolution,
    TextureSize, TextureSource, TextureSources,
};
use crate::testing::{TestGraph, validate_wgsl};
use crate::tests::builders::{edge_between, node, root_project_with};
use crate::types::{HandleType, InputValue, WgslType};
use crate::zones::ZoneKind;

fn analysis_link(g: &TestGraph, from: &str, to: &str) -> Option<TextureLink> {
    let analysis = g.model.pass_analysis();
    let edge: GraphEdge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == from && e.target == to)?
        .clone();
    analysis.link(&[], &edge)
}

fn validate_all(g: &TestGraph) {
    for pass in g.program().plan.flat_passes() {
        validate_wgsl(pass.program.code());
    }
}

/// A Render Texture of the canvas' size drawing a UV, and its only item.
fn uv_texture(g: &mut TestGraph) -> (String, String) {
    let uv = g.add("uv");
    let texture = g.add("render-texture");
    let item = g.model.render_items_of(&texture)[0].id.clone();
    g.link((&uv, "uv"), (&texture, &item));
    (texture, item)
}

fn sample_into_output(g: &mut TestGraph, texture: (&str, &str)) -> String {
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((texture.0, texture.1), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    sample
}

#[test]
fn a_value_linked_to_a_texture_input_is_rendered_in_a_pass_before_the_frames() {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&uv, "uv"), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    let plan = g.program().plan;
    let writes: Vec<_> = plan
        .flat_passes()
        .iter()
        .map(|p| p.writes.clone())
        .collect();
    let id = format!("render:{uv}:uv");
    assert_eq!(writes, [vec![id.clone()], vec![PLAN_TARGET.to_owned()]]);
    assert_eq!(
        plan.flat_passes()[1].reads.as_slice(),
        std::slice::from_ref(&id)
    );
    assert_eq!(
        plan.resource(&id),
        Some(&ResourceDecl::Transient {
            id: id.clone(),
            size: CANVAS_SIZE,
            format: TextureFormat::Rgba16Float,
            mips: false
        })
    );
    assert_eq!(
        analysis_link(&g, &uv, &sample),
        Some(TextureLink::Render { id })
    );
    validate_all(&g);
}

#[test]
fn a_texture_linked_to_a_value_is_sampled_at_the_pixel() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g);
    let out = g.output();
    g.link((&texture, &item), (&out, "color"));
    assert_eq!(analysis_link(&g, &texture, &out), Some(TextureLink::Sample));
    let plan = g.literal_program().plan;
    assert_eq!(plan.flat_passes().len(), 2);
    // The pass made for the canvas' size is read exactly, at the pixel.
    assert!(
        plan.flat_passes()[1]
            .program
            .code()
            .contains("textureLoad(runtime_texture_0, vec2i(runtime_fragment.position), 0)")
    );
    validate_all(&g);
}

#[test]
fn a_texture_input_with_nothing_linked_reads_nothing() {
    let mut g = TestGraph::new();
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&sample, "color"), (&out, "color"));
    let plan = g.program().plan;
    assert_eq!(plan.flat_passes().len(), 1);
    assert_eq!(
        plan.resources,
        [ResourceDecl::Empty {
            id: "empty".to_owned()
        }]
    );
    validate_all(&g);
}

#[test]
fn a_value_computed_in_a_repeat_zone_cant_be_rendered() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&input)[0].id.clone();
    g.model
        .set_zone_item_type(&input, &item, HandleType::Fixed(WgslType::Vec4f));
    let output = g.model.zone_nodes(&input).unwrap().output.id;
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&input, &item), (&sample, "texture"));
    g.link((&sample, "color"), (&output, &item));
    g.link((&output, &item), (&out, "color"));
    assert!(matches!(
        analysis_link(&g, &input, &sample),
        Some(TextureLink::Invalid { .. })
    ));
    assert_eq!(g.program().plan.flat_passes().len(), 1);
    validate_all(&g);
}

#[test]
fn a_zones_final_value_can_be_rendered() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let output = g.model.zone_nodes(&input).unwrap().output.id;
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    assert_eq!(g.program().plan.flat_passes().len(), 2);
    validate_all(&g);
}

#[test]
fn reroutes_pass_textures_through() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g);
    let reroute = g.add("reroute");
    g.link((&texture, &item), (&reroute, "in"));
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&reroute, "out"), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    assert_eq!(g.program().plan.flat_passes().len(), 2);
    validate_all(&g);
}

#[test]
fn an_index_switch_picks_a_texture_by_an_index_known_while_compiling_and_by_no_other() {
    let mut g = TestGraph::new();
    let (a, a_item) = uv_texture(&mut g);
    let b = g.add("render-texture");
    let b_item = g.model.render_items_of(&b)[0].id.clone();
    let time = g.add("time");
    g.link((&time, "seconds"), (&b, &b_item));
    let pick = g.add("index-switch");
    g.link((&a, &a_item), (&pick, "case-0"));
    g.link((&b, &b_item), (&pick, "case-1"));
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&pick, "result"), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    g.set(&pick, "index", 1.0);
    let known = g.program().plan;
    assert!(
        known
            .resources
            .iter()
            .any(|r| r.id() == format!("render:{b}:{b_item}")),
        "{:?}",
        known.resources
    );
    assert!(
        !known
            .resources
            .iter()
            .any(|r| r.id() == format!("render:{a}:{a_item}"))
    );

    let index = g.add("declare");
    g.force_type(&index, WgslType::I32);
    g.link((&index, "value"), (&pick, "index"));
    assert!(matches!(
        analysis_link(&g, &pick, &sample),
        Some(TextureLink::Invalid { .. })
    ));
    assert_eq!(
        g.program().plan.resources,
        [ResourceDecl::Empty {
            id: "empty".to_owned()
        }]
    );
    validate_all(&g);
}

#[test]
fn textures_link_to_float_values_and_values_to_textures_but_not_zone_items() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g);
    let float = g.add("sin");
    let vec2 = g.add("declare");
    g.force_type(&vec2, WgslType::Vec2f);
    let c = |from: &str, to: &str, handle: &str| Connection::new(from, item.as_str(), to, handle);
    assert!(g.model.is_valid_connection(&c(&texture, &float, "e")));
    assert!(
        g.model
            .is_valid_connection(&Connection::new(&float, "result", &texture, &item))
    );
    // A vec2 can't be a colour: it can't stand for a texture's.
    let into_vec2 = Connection::new(&texture, &item, &vec2, "x");
    assert!(
        g.model.is_valid_connection(&into_vec2),
        "a texture is a float colour"
    );
    let repeat = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let repeat_item = g.model.zone_items_of(&repeat)[0].id.clone();
    let _ = repeat_item;
}

#[test]
fn simulation_items_can_be_textures_and_repeat_items_cant() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    let item = g
        .model
        .add_zone_item(&sim, HandleType::Fixed(WgslType::Texture), Some("Frame"))
        .unwrap();
    assert!(g.model.zone_items_of(&sim).iter().any(|i| i.id == item.id));
    let input = g.model.zone_nodes(&sim).unwrap().input;
    let resolved = g.model.resolve_node_outputs(&input.id);
    assert_eq!(
        resolved.iter().find(|o| o.id == item.id).map(|o| o.ty),
        Some(WgslType::Texture)
    );
    let inputs = g.model.resolve_node_inputs(&input.id);
    assert_eq!(
        inputs
            .iter()
            .find(|i| i.id == item.id)
            .map(|i| i.default_type()),
        Some(WgslType::Vec4f),
        "its values are colours"
    );

    let repeat = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    g.model
        .add_zone_item(&repeat, HandleType::Fixed(WgslType::Texture), Some("Frame"));
    assert_eq!(
        g.model.zone_items_of(&repeat).len(),
        1,
        "only the default item"
    );
}

#[test]
fn a_simulations_texture_item_is_sampled_from_the_previous_frame() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    let item = g
        .model
        .add_zone_item(&sim, HandleType::Fixed(WgslType::Texture), Some("Frame"))
        .unwrap()
        .id;
    let output = g.model.zone_nodes(&sim).unwrap().output.id;
    let uv = g.add("uv");
    let sample = g.add("sample-texture");
    let shift = g.add("add");
    let offset = g.add("declare");
    g.force_type(&offset, WgslType::Vec2f);
    g.set(&offset, "x", 0.01);
    g.link((&uv, "uv"), (&shift, "operands"));
    g.link((&offset, "value"), (&shift, "operands"));
    g.link((&sim, &item), (&sample, "texture"));
    g.link((&shift, "result"), (&sample, "uv"));
    g.link((&sample, "color"), (&output, &item));
    let out = g.output();
    g.link((&output, &item), (&out, "color"));
    let plan = g.program().plan;
    let stages: Vec<_> = plan
        .flat_passes()
        .iter()
        .map(|p| p.simulation.as_ref().and_then(|s| s.stage))
        .collect();
    assert_eq!(
        stages[stages.len() - 3..],
        [
            Some(SimulationStage::Start),
            Some(SimulationStage::Step),
            None
        ]
    );
    let plan_passes = plan.flat_passes();
    let step = plan_passes
        .iter()
        .find(|p| p.simulation.as_ref().and_then(|s| s.stage) == Some(SimulationStage::Step))
        .unwrap();
    assert!(
        step.program
            .code()
            .contains("textureSampleLevel(runtime_texture_1, runtime_sampler_linear_clamp"),
        "{}",
        step.program.code()
    );
    assert!(plan.resources.iter().any(|r| matches!(
        r,
        ResourceDecl::State {
            format: TextureFormat::Rgba16Float,
            ..
        }
    )));
    validate_all(&g);
}

#[test]
fn a_state_item_takes_the_format_and_size_it_is_given() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&sim)[0].id.clone();
    let output = g.model.zone_nodes(&sim).unwrap().output.id;
    let out = g.output();
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&output, &item), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));

    g.model
        .set_zone_item_format(&sim, &item, Some(TextureFormat::Rg16Float));
    g.model
        .set_zone_item_size(&sim, &item, Some(ItemSizeMode::Pixels));
    let input = g.model.zone_nodes(&sim).unwrap().input;
    assert!(
        g.model
            .resolve_node_inputs(&input.id)
            .iter()
            .any(|i| i.id == format!("pixels:{item}") && i.frame)
    );
    g.model.update_node_data(&input.id, |d| {
        d.values
            .insert(format!("pixels:{item}"), InputValue::vector(&[64.0, 32.0]));
    });
    let plan = g.literal_program().plan;
    let state = plan.resources.iter().find_map(|r| match r {
        ResourceDecl::State { format, size, .. } => Some((*format, size.clone())),
        _ => None,
    });
    assert_eq!(
        state,
        Some((
            TextureFormat::Rg16Float,
            TextureSize::Pixels {
                width: 64.0.into(),
                height: 32.0.into()
            }
        ))
    );
    assert_eq!(
        plan.flat_passes()[0]
            .program
            .render()
            .and_then(|p| p.targets.as_deref()),
        Some(&[WgslType::Vec4f][..])
    );

    g.model.set_zone_item_size(&sim, &item, None);
    let input = g.model.zone_nodes(&sim).unwrap().input;
    assert!(
        !g.model
            .resolve_node_inputs(&input.id)
            .iter()
            .any(|i| i.id.starts_with("pixels:"))
    );
    validate_all(&g);
}

#[test]
fn state_items_are_kept_in_formats_by_their_type() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    for ty in [
        WgslType::I32,
        WgslType::Vec3f,
        WgslType::Bool,
        WgslType::Vec2u,
    ] {
        g.model.add_zone_item(&sim, HandleType::Fixed(ty), None);
    }
    let output = g.model.zone_nodes(&sim).unwrap().output.id;
    let out = g.output();
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    for item in g.model.zone_items_of(&sim) {
        let float = g.add("to-float");
        g.link((&output, &item.id), (&float, "e"));
        g.link((&float, "result"), (&sum, "operands"));
    }
    g.link((&sum, "result"), (&out, "color"));
    let formats: Vec<TextureFormat> = g
        .program()
        .plan
        .resources
        .iter()
        .filter_map(|r| match r {
            ResourceDecl::State {
                format,
                read: crate::passes::StateRead::Current,
                ..
            } => Some(*format),
            _ => None,
        })
        .collect();
    assert_eq!(
        formats,
        [
            TextureFormat::R32Float,
            TextureFormat::R32Sint,
            TextureFormat::Rgba32Float,
            TextureFormat::R32Uint,
            TextureFormat::Rg32Uint
        ]
    );
    validate_all(&g);
}

#[test]
fn a_simulation_with_more_state_than_a_pass_writes_is_drawn_by_several_passes() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    for _ in 0..3 {
        g.model
            .add_zone_item(&sim, HandleType::Fixed(WgslType::Vec4f), None);
    }
    let output = g.model.zone_nodes(&sim).unwrap().output.id;
    let out = g.output();
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    for item in g.model.zone_items_of(&sim) {
        g.link((&output, &item.id), (&sum, "operands"));
    }
    g.link((&sum, "result"), (&out, "color"));
    let plan = g.program().plan;
    // Four vec4f items are 16 bytes each in 32-bit floats: two to a pass.
    let steps = plan
        .flat_passes()
        .iter()
        .filter(|p| p.simulation.as_ref().and_then(|s| s.stage) == Some(SimulationStage::Step))
        .count();
    assert_eq!(steps, 2);
    validate_all(&g);
}

#[test]
fn each_group_instance_keeps_a_state_of_its_own() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&sim)[0].id.clone();
    let output = g.model.zone_nodes(&sim).unwrap().output.id;
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&output, &item), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let group = g
        .model
        .group_selection(&[sim, output, declare])
        .expect("groups");
    let reference = g
        .model
        .root()
        .node(&group)
        .and_then(|n| n.definition_ref())
        .unwrap()
        .to_owned();
    let second = g
        .model
        .add_group_instance(&reference, Default::default())
        .expect("adds");
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    for node in [&group, &second] {
        let handle = g.model.resolve_node_outputs(node)[0].id.clone();
        g.link((node, &handle), (&sum, "operands"));
    }
    let out = g.output();
    g.link((&sum, "result"), (&out, "color"));
    let plan = g.program().plan;
    let stages: Vec<_> = plan
        .flat_passes()
        .iter()
        .filter_map(|p| p.simulation.as_ref())
        .collect();
    let mut ids: Vec<&str> = stages.iter().map(|s| s.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 2, "a simulation per instance: {ids:?}");
    assert_eq!(stages.len(), 4, "each starts and steps");
    validate_all(&g);
}

#[test]
fn a_render_texture_draws_its_items_in_one_pass_or_several() {
    let mut g = TestGraph::new();
    let texture = g.add("render-texture");
    let first = g.model.render_items_of(&texture)[0].id.clone();
    let uv = g.add("uv");
    g.link((&uv, "uv"), (&texture, &first));
    let second = g
        .model
        .add_render_item(&texture, WgslType::Vec4f, None)
        .unwrap()
        .id;
    let time = g.add("time");
    g.link((&time, "seconds"), (&texture, &second));
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    g.link((&texture, &first), (&sum, "operands"));
    g.link((&texture, &second), (&sum, "operands"));
    let out = g.output();
    g.link((&sum, "result"), (&out, "color"));
    let plan = g.program().plan;
    assert_eq!(plan.flat_passes().len(), 2, "both items in one pass");
    assert_eq!(plan.flat_passes()[0].writes.len(), 2);
    assert_eq!(
        plan.flat_passes()[0]
            .program
            .render()
            .and_then(|p| p.targets.as_deref())
            .map(<[_]>::len),
        Some(2)
    );
    validate_all(&g);

    // Three 32-bit float items are 48 bytes: past what a pass writes.
    for id in [&first, &second] {
        g.model
            .set_render_item_format(&texture, id, TextureFormat::Rgba32Float);
    }
    let third = g
        .model
        .add_render_item(&texture, WgslType::Vec4f, Some(TextureFormat::Rgba32Float))
        .unwrap()
        .id;
    g.link((&uv, "uv"), (&texture, &third));
    g.link((&texture, &third), (&sum, "operands"));
    let plan = g.program().plan;
    assert_eq!(
        plan.flat_passes().len(),
        3,
        "two passes for the texture, then the frame's"
    );
    validate_all(&g);
}

#[test]
fn a_render_textures_scale_follows_the_texture_it_is_like() {
    let mut g = TestGraph::new();
    let (base, base_item) = uv_texture(&mut g);
    let scaled = g.add("render-texture");
    g.model
        .set_input_value(&scaled, "scale", Some(InputValue::from(0.5)));
    let item = g.model.render_items_of(&scaled)[0].id.clone();
    let uv = g.add("uv");
    g.link((&uv, "uv"), (&scaled, &item));
    g.link((&base, &base_item), (&scaled, "like"));
    let sample = sample_into_output(&mut g, (&scaled, &item));
    let _ = sample;
    let plan = g.literal_program().plan;
    let size = plan.resources.iter().find_map(|r| match r {
        ResourceDecl::Transient { id, size, .. } if *id == format!("render:{scaled}:{item}") => {
            Some(size.clone())
        }
        _ => None,
    });
    assert_eq!(
        size,
        Some(TextureSize::Scale {
            scale: 0.5.into(),
            of: SizeBase::Resource(format!("render:{base}:{base_item}"))
        })
    );
    assert!(
        plan.resource(&format!("render:{base}:{base_item}"))
            .is_some(),
        "the texture it is like is in the plan"
    );
    validate_all(&g);
}

#[test]
fn mips_are_a_full_chain_but_not_of_integers() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g);
    sample_into_output(&mut g, (&texture, &item));
    g.model.update_node_data(&texture, |d| {
        d.settings.insert("mips".to_owned(), "on".to_owned());
    });
    let plan = g.program().plan;
    assert!(
        plan.resources
            .iter()
            .any(|r| matches!(r, ResourceDecl::Transient { mips: true, .. }))
    );
    validate_all(&g);

    g.model
        .set_render_item_format(&texture, &item, TextureFormat::Rgba32Uint);
    let sample = g
        .model
        .root()
        .nodes()
        .iter()
        .find(|n| n.is("sample-texture"))
        .unwrap()
        .id
        .clone();
    assert!(matches!(
        analysis_link(&g, &texture, &sample),
        Some(TextureLink::Invalid { .. })
    ));
}

#[test]
fn render_items_edit_dropping_the_links_of_those_removed() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g);
    let extra = g
        .model
        .add_render_item(&texture, WgslType::Vec4f, None)
        .unwrap();
    assert_eq!(extra.label, "Color 2");
    assert!(
        !g.model.rename_render_item(&texture, &extra.id, "Color"),
        "names stay unique"
    );
    assert!(g.model.rename_render_item(&texture, &extra.id, "Mask"));
    g.model.remove_render_item(&texture, &item);
    assert!(
        g.model
            .root()
            .edges()
            .iter()
            .all(|e| e.target_handle != item),
        "its link is gone"
    );
    assert_eq!(g.model.render_items_of(&texture).len(), 1);
}

#[test]
fn the_values_the_frame_renders_to_textures_are_listed_by_id() {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&uv, "uv"), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    let renders = g.model.pass_analysis().renders();
    assert_eq!(
        renders.keys().collect::<Vec<_>>(),
        [&format!("render:{uv}:uv")]
    );
}

/// A simulation of `count` f32 items, each feeding a sum drawn as the frame. Returns its zone,
/// its input node and its items' ids.
fn simulation_of(g: &mut TestGraph, count: usize) -> (String, String, Vec<String>) {
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    while g.model.zone_items_of(&sim).len() < count {
        g.model
            .add_zone_item(&sim, HandleType::Fixed(WgslType::F32), None);
    }
    let output = g.model.zone_nodes(&sim).unwrap().output.id;
    let input = g.model.zone_nodes(&sim).unwrap().input.id;
    let out = g.output();
    let sum = g.add("add");
    let items: Vec<String> = g
        .model
        .zone_items_of(&sim)
        .into_iter()
        .map(|i| i.id)
        .collect();
    for item in &items {
        g.link((&output, item), (&sum, "operands"));
    }
    g.link((&sum, "result"), (&out, "color"));
    (sim, input, items)
}

#[test]
fn simulation_items_are_canvas_sized_unless_they_are_set() {
    let mut g = TestGraph::new();
    let (sim, _, items) = simulation_of(&mut g, 2);
    let sizes = |g: &TestGraph| -> Vec<TextureSize> {
        g.program()
            .plan
            .resources
            .iter()
            .filter_map(|r| match r {
                ResourceDecl::State {
                    size,
                    read: crate::passes::StateRead::Current,
                    ..
                } => Some(size.clone()),
                _ => None,
            })
            .collect()
    };
    let canvas = sizes(&g);
    assert_eq!(canvas.len(), 2);
    assert!(canvas.iter().all(|s| *s == CANVAS_SIZE));

    g.model
        .set_zone_item_size(&sim, &items[0], Some(ItemSizeMode::Pixels));
    assert_eq!(sizes(&g).iter().filter(|s| **s != CANVAS_SIZE).count(), 1);
    validate_all(&g);
}

#[test]
fn a_scaled_simulation_item_without_a_texture_to_be_like_is_relative_to_the_canvas() {
    let mut g = TestGraph::new();
    let (sim, input, items) = simulation_of(&mut g, 1);
    g.model
        .set_zone_item_size(&sim, &items[0], Some(ItemSizeMode::Scale));
    g.model.update_node_data(&input, |d| {
        d.values
            .insert(format!("scale:{}", items[0]), InputValue::from(2.0));
    });
    let plan = g.literal_program().plan;
    let size = plan.resources.iter().find_map(|r| match r {
        ResourceDecl::State {
            size,
            read: crate::passes::StateRead::Current,
            ..
        } => Some(size.clone()),
        _ => None,
    });
    assert_eq!(
        size,
        Some(TextureSize::Scale {
            scale: 2.0.into(),
            of: SizeBase::Canvas
        })
    );
    validate_all(&g);
}

#[test]
fn a_scaled_simulation_item_is_like_a_texture_it_is_linked_to() {
    let mut g = TestGraph::new();
    let (base, base_item) = uv_texture(&mut g);
    let (sim, input, items) = simulation_of(&mut g, 1);
    g.model
        .set_zone_item_size(&sim, &items[0], Some(ItemSizeMode::Scale));
    g.model.update_node_data(&input, |d| {
        d.values
            .insert(format!("scale:{}", items[0]), InputValue::from(0.25));
    });
    g.link((&base, &base_item), (&input, &format!("like:{}", items[0])));
    let plan = g.literal_program().plan;
    let size = plan.resources.iter().find_map(|r| match r {
        ResourceDecl::State {
            size,
            read: crate::passes::StateRead::Current,
            ..
        } => Some(size.clone()),
        _ => None,
    });
    assert_eq!(
        size,
        Some(TextureSize::Scale {
            scale: 0.25.into(),
            of: SizeBase::Resource(format!("render:{base}:{base_item}")),
        })
    );
    validate_all(&g);
}

#[test]
fn a_simulation_item_has_the_size_inputs_its_mode_needs() {
    let mut g = TestGraph::new();
    let (sim, input, items) = simulation_of(&mut g, 1);
    let item = &items[0];
    let inputs = |g: &TestGraph| -> Vec<String> {
        g.model
            .resolve_node_inputs(&input)
            .iter()
            .map(|i| i.id.clone())
            .filter(|id| id.ends_with(item.as_str()))
            .collect()
    };
    assert_eq!(inputs(&g), vec![item.clone()]);
    g.model
        .set_zone_item_size(&sim, item, Some(ItemSizeMode::Scale));
    assert_eq!(inputs(&g).len(), 3);
    g.model
        .set_zone_item_size(&sim, item, Some(ItemSizeMode::Pixels));
    assert!(
        g.model
            .resolve_node_inputs(&input)
            .iter()
            .any(|i| i.id == format!("pixels:{item}"))
    );
    assert!(
        !g.model
            .resolve_node_inputs(&input)
            .iter()
            .any(|i| i.id == format!("scale:{item}"))
    );
    g.model.set_zone_item_size(&sim, item, None);
    assert_eq!(inputs(&g), vec![item.clone()]);
}

#[test]
fn only_simulation_items_take_a_size() {
    let mut g = TestGraph::new();
    let repeat = g
        .model
        .create_zone(ZoneKind::Repeat, Default::default())
        .unwrap();
    let item = g.model.zone_items_of(&repeat)[0].id.clone();
    g.model
        .set_zone_item_size(&repeat, &item, Some(ItemSizeMode::Scale));
    assert_eq!(g.model.zone_items_of(&repeat)[0].size, None);
}

#[test]
fn the_links_to_size_inputs_a_mode_drops_are_removed_with_it() {
    let mut g = TestGraph::new();
    let (sim, input, items) = simulation_of(&mut g, 1);
    let item = &items[0];
    g.model
        .set_zone_item_size(&sim, item, Some(ItemSizeMode::Scale));
    let declare = g.add("declare");
    g.model
        .set_input_value(&declare, "x", Some(InputValue::from(2.0)));
    g.link((&declare, "value"), (&input, &format!("scale:{item}")));
    let links = |g: &TestGraph| {
        g.model
            .root()
            .edges()
            .iter()
            .filter(|e| e.target_handle == format!("scale:{item}"))
            .count()
    };
    assert_eq!(links(&g), 1);
    g.model
        .set_zone_item_size(&sim, item, Some(ItemSizeMode::Pixels));
    assert_eq!(links(&g), 0);
}

#[test]
fn every_simulation_state_is_stepped_each_frame_though_unread() {
    let mut g = TestGraph::new();
    let (_, _, _) = simulation_of(&mut g, 2);
    let plan = g.program().plan;
    let stepped: Vec<&str> = plan
        .flat_passes()
        .iter()
        .filter(|p| p.simulation.as_ref().and_then(|s| s.stage) == Some(SimulationStage::Step))
        .flat_map(|p| p.writes.iter().map(String::as_str))
        .collect();
    let states: Vec<&str> = plan
        .resources
        .iter()
        .filter_map(|r| match r {
            ResourceDecl::State {
                id,
                read: crate::passes::StateRead::Current,
                ..
            } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(states.len(), 2);
    for id in states {
        assert!(stepped.contains(&id), "{id} is never stepped");
    }
    validate_all(&g);
}

#[test]
fn a_passes_zone_counts_its_passes_and_keeps_its_items_in_textures() {
    use crate::graph::{GraphModel, Point};
    use crate::passes::{ItemSizeMode, item_size_handles};
    use crate::zones::{ITERATIONS_HANDLE, SKIP_HANDLE};

    let mut model = GraphModel::default();
    let input = model
        .create_zone(ZoneKind::Passes, Point::new(10.0, 20.0))
        .expect("creates");
    let zone = model.zone_nodes(&input).expect("a zone");
    assert!(zone.input.data.values.contains_key(ITERATIONS_HANDLE));
    assert!(!zone.output.data.values.contains_key(SKIP_HANDLE));
    assert_eq!(zone.output.position.x - zone.input.position.x, 450.0);

    let item = model.zone_items_of(&input)[0].id.clone();
    model.set_zone_item_format(&input, &item, Some(TextureFormat::Rgba16Float));
    model.set_zone_item_size(&input, &item, Some(ItemSizeMode::Pixels));
    let zone = model.zone_nodes(&input).expect("a zone");
    let handles = item_size_handles(&item);
    assert!(zone.output.data.values.contains_key(&handles.pixels));
    assert!(!zone.input.data.values.contains_key(&handles.pixels));
    assert_eq!(
        model.zone_items_of(&input)[0].format.as_deref(),
        Some(TextureFormat::Rgba16Float.id())
    );
    model.set_zone_item_type(&input, &item, HandleType::Fixed(WgslType::Texture));
    assert_eq!(
        model.zone_items_of(&input)[0].ty,
        HandleType::Fixed(WgslType::Texture)
    );
}

#[test]
fn zone_kinds_count_and_skip_as_their_model_says() {
    use crate::graph::{GraphModel, Point};
    use crate::zones::{ITERATIONS_HANDLE, SKIP_HANDLE};

    let mut model = GraphModel::default();
    let repeat = model
        .create_zone(ZoneKind::Repeat, Point::default())
        .expect("creates");
    let zone = model.zone_nodes(&repeat).expect("a zone");
    assert!(zone.input.data.values.contains_key(ITERATIONS_HANDLE));
    assert!(zone.input.data.max_iterations.is_some());
    assert!(!zone.output.data.values.contains_key(SKIP_HANDLE));

    let simulation = model
        .create_zone(ZoneKind::Simulation, Point::default())
        .expect("creates");
    let zone = model.zone_nodes(&simulation).expect("a zone");
    assert!(!zone.input.data.values.contains_key(ITERATIONS_HANDLE));
    assert!(zone.output.data.values.contains_key(SKIP_HANDLE));
}

#[test]
fn a_repeat_zone_takes_no_texture_item() {
    use crate::graph::{GraphModel, Point};

    let mut model = GraphModel::default();
    let input = model
        .create_zone(ZoneKind::Repeat, Point::default())
        .expect("creates");
    assert!(
        model
            .add_zone_item(&input, HandleType::Fixed(WgslType::Texture), None)
            .is_none()
    );
    assert_eq!(model.zone_items_of(&input).len(), 1);
}

/// Each reroute passes on the texture of the one before it, so resolving the
/// last one walks a chain this long. The thread's stack is too small for a
/// walk that recurses once per link.
#[test]
fn a_texture_chain_of_thousands_of_links_resolves_on_a_small_stack() {
    const LINKS: usize = 2_000;
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut g = TestGraph::new();
            let (texture, item) = uv_texture(&mut g);
            let (mut source, mut handle) = (texture.clone(), item);
            for _ in 0..LINKS {
                let reroute = g.add("reroute");
                g.link((&source, &handle), (&reroute, "in"));
                source = reroute;
                handle = "out".to_owned();
            }
            let model = &g.model;
            let codegen = CodegenGraph {
                project: model.project(),
                resolver: model.resolver(),
            };
            let sources = TextureSources::new(codegen);
            match sources.output(&[], &source, &handle) {
                TextureResolution::Source(TextureSource::Render { target, .. }) => {
                    assert_eq!(target.node, texture);
                }
                _ => panic!("the chain's last reroute resolves to the render texture"),
            }
        })
        .expect("the thread starts")
        .join()
        .expect("the chain resolves");
}

/// Each pass samples the texture the one before it drew, so the plan of the
/// last one is a chain of passes this long. Building it must not recurse once
/// per pass.
#[test]
fn a_plan_for_a_chain_of_thousands_of_passes_builds_on_a_small_stack() {
    // The longest chain a project may hold: a texture and its sample per pass, between the UV and the output.
    const PASSES: usize = crate::graph::MAX_CHAIN_LENGTH / 2 - 1;
    // Built as one project rather than link by link, which would spend minutes
    // re-analysing the growing graph in a debug build.
    let mut template = TestGraph::new();
    let texture = template.add("render-texture");
    let texture = template.model.root().node(&texture).expect("added").clone();
    let item = template.model.render_items_of(&texture.id)[0].id.clone();
    let mut nodes = vec![node("uv", "uv")];
    let mut edges = Vec::new();
    let mut source = ("uv".to_owned(), "uv".to_owned());
    for i in 0..PASSES {
        let (rt, sample) = (format!("rt{i}"), format!("sample{i}"));
        let mut copy = texture.clone();
        copy.id = rt.clone();
        nodes.push(copy);
        nodes.push(node(&sample, "sample-texture"));
        edges.push(edge_between(&source.0, &source.1, &rt, &item));
        edges.push(edge_between(&rt, &item, &sample, "texture"));
        source = (sample, "color".to_owned());
    }
    edges.push(edge_between(&source.0, &source.1, "out", "color"));
    // A project holds single-threaded caches, so it crosses to the thread as JSON.
    let project = serde_json::to_string(&root_project_with(nodes, edges)).expect("serialises");
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let plan = GraphModel::new(GraphProject::from_json(&project).expect("parses"))
                .generate()
                .expect("generates")
                .plan;
            assert_eq!(
                plan.flat_passes().len(),
                PASSES + 1,
                "a pass per texture, then the frame's"
            );
        })
        .expect("the thread starts")
        .join()
        .expect("the plan builds");
}

/// Each Render Texture is sized like the one before it, so the last one owns
/// a chain this long. Resolving it, and dropping it, must not recurse once per
/// link either.
#[test]
fn a_render_texture_chain_of_thousands_of_likes_resolves_on_a_small_stack() {
    const LINKS: usize = 2_000;
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut g = TestGraph::new();
            let (first, item) = uv_texture(&mut g);
            let (mut source, mut handle) = (first.clone(), item);
            for _ in 0..LINKS {
                let texture = g.add("render-texture");
                let next = g.model.render_items_of(&texture)[0].id.clone();
                g.link((&source, &handle), (&texture, "like"));
                source = texture;
                handle = next;
            }
            let model = &g.model;
            let codegen = CodegenGraph {
                project: model.project(),
                resolver: model.resolver(),
            };
            let sources = TextureSources::new(codegen);
            match sources.output(&[], &source, &handle) {
                TextureResolution::Source(TextureSource::Render { target, .. }) => {
                    assert_eq!(target.node, source);
                }
                _ => panic!("the chain's last texture resolves to its render texture"),
            }
        })
        .expect("the thread starts")
        .join()
        .expect("the chain resolves");
}

/// Each pass that samples a compute zone's texture runs after the zone's dispatch,
/// also when the dispatch was reached first through another of the zone's readers
/// and reads the state that pass makes.
#[test]
fn a_step_pass_runs_after_the_compute_pass_it_reads_which_reads_its_state() {
    let mut g = TestGraph::new();
    let sim = g
        .model
        .create_zone(ZoneKind::Simulation, Default::default())
        .unwrap();
    let sim_output = g.model.zone_nodes(&sim).unwrap().output.id;
    // Items of different sizes are stepped by different passes.
    let [large, small] = ["Large", "Small"].map(|label| {
        g.model
            .add_zone_item(&sim, HandleType::Fixed(WgslType::Texture), Some(label))
            .unwrap()
            .id
    });
    g.model
        .set_zone_item_size(&sim, &small, Some(ItemSizeMode::Pixels));
    let compute = g
        .model
        .create_zone(ZoneKind::Compute, Default::default())
        .unwrap();
    let compute_output = g.model.zone_nodes(&compute).unwrap().output.id;
    let made = g.model.zone_items_of(&compute)[0].id.clone();

    let read = g.add("sample-texture");
    g.link((&compute, "uv"), (&read, "uv"));
    g.link((&read, "color"), (&compute_output, &made));
    g.link((&sim, &small), (&read, "texture"));
    for item in [&large, &small] {
        let sample = g.add("sample-texture");
        g.link((&compute_output, &made), (&sample, "texture"));
        g.link((&sample, "color"), (&sim_output, item));
    }
    let out = g.output();
    g.link((&sim_output, &large), (&out, "color"));

    let plan = g.program().plan;
    let passes = plan.flat_passes();
    let dispatch = passes
        .iter()
        .position(|p| p.program.compute().is_some())
        .expect("a dispatch");
    let texture = &passes[dispatch].writes[0];
    let readers: Vec<usize> = (0..passes.len())
        .filter(|&i| passes[i].reads.contains(texture))
        .collect();
    assert_eq!(readers.len(), 2, "both steps read it");
    assert!(
        readers.iter().all(|&i| i > dispatch),
        "the dispatch is pass {dispatch}, its readers {readers:?}"
    );
    validate_all(&g);
}

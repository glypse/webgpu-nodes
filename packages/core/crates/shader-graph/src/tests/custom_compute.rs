//! Custom Compute nodes: their sockets, items and the names their kernel can use.

use super::compute::photo;
use crate::codegen::{CodegenGraph, ComputeProgram, PlanNode, plan_passes};
use crate::evaluate::evaluate;
use crate::frame::{FrameLink, FrameValueAnalysis};
use crate::graph::Point;
use crate::nodes::{CUSTOM_COMPUTE, build_custom_compute_descriptor, has_valid_compute_names};
use crate::passes::{ItemSizeMode, TextureFormat, TextureSource, TextureSources};
use crate::testing::{TestGraph, validate_compute};
use crate::types::{
    BufferElement, BufferMode, CustomSockets, HandleDef, HandleType, NodeData, WgslType, ZoneItem,
};
use crate::zones::{DOMAIN_SETTING, TEXELS_SETTING, ZoneKind};

#[test]
fn the_default_node_takes_an_image_and_gives_a_texture_output() {
    let d = build_custom_compute_descriptor(&NodeData::default());
    assert_eq!(d.type_id, CUSTOM_COMPUTE);
    let inputs: Vec<&str> = d.inputs.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(inputs, ["image", "scale:color", "like:color"]);
    assert!(!d.inputs[0].frame, "a texture isn't a frame value");
    let outputs: Vec<(&str, WgslType)> = d.outputs.iter().map(|o| (o.id.as_str(), o.ty)).collect();
    assert_eq!(outputs, [("color", WgslType::Texture)]);
    assert_eq!(d.settings.len(), 2);
    let scale = d.default_value("scale:color").map(|v| v.component(0));
    assert_eq!(scale, Some(1.0));
}

#[test]
fn a_value_input_is_a_frame_value() {
    let data = NodeData {
        sockets: Some(CustomSockets {
            inputs: vec![HandleDef::new("amount", "amount", WgslType::F32)],
            outputs: Vec::new(),
        }),
        ..NodeData::default()
    };
    let d = build_custom_compute_descriptor(&data);
    assert!(d.inputs[0].frame);
}

#[test]
fn reserved_kernel_names_are_refused_for_inputs_and_items() {
    assert!(has_valid_compute_names(&NodeData::default()));

    let data = NodeData {
        sockets: Some(CustomSockets {
            inputs: vec![HandleDef::new("texel", "texel", WgslType::F32)],
            outputs: Vec::new(),
        }),
        ..NodeData::default()
    };
    assert!(!has_valid_compute_names(&data));

    let data = NodeData {
        items: Some(vec![ZoneItem::new(
            "gid",
            "gid",
            HandleType::Fixed(WgslType::Vec4f),
        )]),
        ..NodeData::default()
    };
    assert!(!has_valid_compute_names(&data));
}

fn graph_of(g: &TestGraph) -> CodegenGraph<'_> {
    CodegenGraph {
        project: g.model.project(),
        resolver: g.model.resolver(),
    }
}

/// A frame sampling output `item` of `node`.
fn read_by_frame(g: &mut TestGraph, node: &str, item: &str) {
    let read = g.add("sample-texture");
    let out = g.output();
    g.link((node, item), (&read, "texture"));
    g.link((&read, "color"), (&out, "color"));
}

fn image(g: &mut TestGraph) -> String {
    g.model.add_asset(photo());
    let image = g.add("image");
    g.model.set_node_asset(&image, Some("photo"));
    image
}

/// The compute programs of the graph's plan, each validated by naga.
fn kernels(g: &TestGraph) -> Vec<ComputeProgram> {
    let plan = g.program().plan;
    let programs: Vec<ComputeProgram> = plan
        .flat_passes()
        .iter()
        .filter_map(|p| p.program.compute().cloned())
        .collect();
    for program in &programs {
        validate_compute(&program.code, &program.entry);
    }
    programs
}

fn item(id: &str, ty: WgslType, format: TextureFormat) -> ZoneItem {
    let mut item = ZoneItem::new(id, id, HandleType::Fixed(ty));
    item.format = Some(format.id().to_owned());
    item
}

#[test]
fn the_default_kernel_inverts_its_image_at_the_images_size() {
    let mut g = TestGraph::new();
    let image = image(&mut g);
    let kernel = g.add(CUSTOM_COMPUTE);
    g.link((&image, "texture"), (&kernel, "image"));
    read_by_frame(&mut g, &kernel, "color");
    let programs = kernels(&g);
    let [program] = programs.as_slice() else {
        panic!("one dispatch, not {}", programs.len());
    };
    assert_eq!(program.workgroup_size, [8, 8]);
    assert!(program.code.contains("textureLoad(image, texel, 0)"));
    let state = TextureSources::new(graph_of(&g)).compute_state(&[], &kernel);
    let like = state.expect("its items").items[0].like.clone();
    assert!(
        matches!(like.as_deref(), Some(TextureSource::Media { .. })),
        "{like:?}"
    );
}

#[test]
fn a_kernel_takes_values_module_code_and_several_formats() {
    let mut g = TestGraph::new();
    let image = image(&mut g);
    let time = g.add("time");
    let kernel = g.add(CUSTOM_COMPUTE);
    g.model.update_node_data(&kernel, |d| {
        d.sockets = Some(CustomSockets {
            inputs: vec![
                HandleDef::new("image", "image", WgslType::Texture),
                HandleDef::new("amount", "amount", WgslType::F32),
            ],
            outputs: Vec::new(),
        });
        d.items = Some(vec![
            item("mean", WgslType::Vec4f, TextureFormat::Rgba16Float),
            item("count", WgslType::U32, TextureFormat::R32Uint),
        ]);
        d.module = Some("var<workgroup> tile: array<vec4f, 64>;".to_owned());
        d.code = Some(
            "tile[lindex] = textureSampleLevel(image, linear_clamp, (vec2f(texel) + 0.5) / vec2f(size), 0.0);
workgroupBarrier();
var sum = vec4f(0.0);
for (var i = 0u; i < 64u; i++) { sum += tile[i]; }
mean = sum / 64.0 * amount;
count = gid.x + lid.y + wid.x;"
                .to_owned(),
        );
    });
    g.link((&image, "texture"), (&kernel, "image"));
    g.link((&time, "time"), (&kernel, "amount"));
    read_by_frame(&mut g, &kernel, "mean");
    let programs = kernels(&g);
    assert_eq!(programs.len(), 1);
    assert_eq!(programs[0].storage.len(), 2);
}

#[test]
fn a_pixel_value_linked_to_a_kernel_is_refused() {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let length = g.add("length");
    let kernel = g.add(CUSTOM_COMPUTE);
    g.model.update_node_data(&kernel, |d| {
        d.sockets = Some(CustomSockets {
            inputs: vec![HandleDef::new("amount", "amount", WgslType::F32)],
            outputs: Vec::new(),
        });
        d.code = Some("color = vec4f(amount);".to_owned());
    });
    g.link((&uv, "uv"), (&length, "e1"));
    g.link((&length, "result"), (&kernel, "amount"));
    read_by_frame(&mut g, &kernel, "color");
    let edge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == kernel)
        .cloned()
        .expect("the link is kept");
    let link = FrameValueAnalysis::of(graph_of(&g)).link(&[], &edge);
    assert!(
        matches!(&link, Some(FrameLink::Invalid { reason }) if reason.contains("frame")),
        "{link:?}"
    );
    // The input keeps its stored value, so the pass still compiles.
    assert_eq!(kernels(&g).len(), 1);
}

#[test]
fn kernels_feed_each_other_and_a_compute_zone() {
    let mut g = TestGraph::new();
    let image = image(&mut g);
    let first = g.add(CUSTOM_COMPUTE);
    let second = g.add(CUSTOM_COMPUTE);
    g.link((&image, "texture"), (&first, "image"));
    g.link((&first, "color"), (&second, "image"));

    let zone = g
        .model
        .create_zone(ZoneKind::Compute, Point::default())
        .expect("a compute zone");
    let output = g.model.zone_nodes(&zone).expect("paired").output.id;
    let written = g.model.zone_items_of(&zone)[0].id.clone();
    let load = g.add("load-texel");
    g.link((&second, "color"), (&load, "texture"));
    g.link((&zone, "texel"), (&load, "texel"));
    g.link((&load, "value"), (&output, &written));
    read_by_frame(&mut g, &output, &written);
    assert_eq!(kernels(&g).len(), 3, "two kernels and the zone");
}

#[test]
fn a_kernel_in_a_repeat_passes_zone_runs_each_iteration() {
    let mut g = TestGraph::new();
    let image = image(&mut g);
    let start = g
        .model
        .create_zone(ZoneKind::Passes, Point::default())
        .expect("a passes zone");
    let end = g.model.zone_nodes(&start).expect("paired").output.id;
    let item = g.model.zone_items_of(&start)[0].id.clone();
    let sample = g.add("sample-texture");
    g.link((&image, "texture"), (&sample, "texture"));
    g.link((&sample, "color"), (&start, &item));
    let kernel = g.add(CUSTOM_COMPUTE);
    g.link((&start, &item), (&kernel, "image"));
    g.link((&kernel, "color"), (&end, &item));
    let out = g.output();
    g.link((&end, &item), (&out, "color"));
    let zones = g.model.zone_analysis(g.model.root());
    assert!(zones.invalid_edges.is_empty(), "{:?}", zones.reasons);
    assert_eq!(kernels(&g).len(), 1);
    let plan = g.program().plan;
    let in_loop = plan.passes.iter().any(|node| match node {
        PlanNode::Loop(l) => plan_passes(&l.body)
            .iter()
            .any(|p| p.program.compute().is_some()),
        _ => false,
    });
    assert!(in_loop, "its dispatch is one of the loop's passes");
}

#[test]
fn a_kernel_whose_module_is_refused_gives_zero_and_says_why() {
    let mut g = TestGraph::new();
    let kernel = g.add(CUSTOM_COMPUTE);
    g.model.update_node_data(&kernel, |d| {
        d.module = Some("fn runtime_twice(x: f32) -> f32 { return x; }".to_owned());
    });
    read_by_frame(&mut g, &kernel, "color");
    assert_eq!(kernels(&g).len(), 1);
    let plan = g.program().plan;
    let refused: Vec<String> = plan
        .flat_passes()
        .iter()
        .flat_map(|p| p.custom_refused.iter().map(|r| r.reason.clone()))
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
}

#[test]
fn a_kernel_is_not_evaluated_on_the_cpu() {
    let mut g = TestGraph::new();
    let kernel = g.add(CUSTOM_COMPUTE);
    let read = g.add("sample-texture");
    g.link((&kernel, "color"), (&read, "texture"));
    let error = evaluate(&g.model, &read, "color").expect_err("no CPU meaning");
    assert_eq!(error.0, "can't evaluate a \"custom-compute\" node");
}

#[test]
fn items_and_sockets_are_edited_by_name_with_the_kernels_rules() {
    let mut g = TestGraph::new();
    let image = image(&mut g);
    let kernel = g.add(CUSTOM_COMPUTE);
    g.link((&image, "texture"), (&kernel, "image"));
    read_by_frame(&mut g, &kernel, "color");
    let m = &mut g.model;

    let depth = m
        .add_render_item(&kernel, WgslType::F32, None)
        .expect("an item");
    assert_eq!(depth.label, "color2");
    assert!(
        !m.rename_render_item(&kernel, &depth.id, "texel"),
        "a kernel name"
    );
    assert!(
        !m.rename_render_item(&kernel, &depth.id, "image"),
        "an input's name"
    );
    assert!(m.rename_render_item(&kernel, &depth.id, "depth"));

    let amount = m
        .add_custom_socket(&kernel, true, WgslType::F32)
        .expect("an input");
    assert!(
        !m.rename_custom_socket(&kernel, true, &amount.id, "depth"),
        "an item's name"
    );
    assert!(
        !m.rename_custom_socket(&kernel, true, &amount.id, "size"),
        "a kernel name"
    );
    assert!(m.rename_custom_socket(&kernel, true, &amount.id, "amount"));
    assert!(m.add_custom_socket(&kernel, false, WgslType::F32).is_none());

    m.set_render_item_size(&kernel, &depth.id, Some(ItemSizeMode::Pixels));
    m.set_custom_code(&kernel, "color = vec4f(amount); depth = 1.0;");
    let links = m.root().edges().len();
    assert_eq!(links, 3, "the image and the outputs keep their links");
    let programs = kernels(&g);
    assert_eq!(programs[0].storage.len(), 2);

    g.model.remove_custom_socket(&kernel, true, "image");
    assert_eq!(g.model.root().edges().len(), links - 1);
}

#[test]
fn a_setting_the_dispatch_cannot_run_is_refused() {
    let mut g = TestGraph::new();
    let kernel = g.add(CUSTOM_COMPUTE);
    let m = &mut g.model;
    m.set_compute_setting(&kernel, TEXELS_SETTING, "1x1")
        .expect("one texel per workgroup");
    let refused = m.set_compute_setting(&kernel, TEXELS_SETTING, "16x16");
    assert!(refused.is_err_and(|e| e.contains("Texels per workgroup")));
    let refused = m.set_compute_setting(&kernel, DOMAIN_SETTING, "nothing");
    assert!(refused.is_err_and(|e| e.contains("isn't an item")));
}

const COUNTS: WgslType = WgslType::Buffer(BufferElement::U32);

/// A Custom Compute node with one `u32` buffer output of `mode`, `hist`, read by the frame.
fn buffer_kernel(g: &mut TestGraph, mode: BufferMode) -> (String, String) {
    let kernel = g.add(CUSTOM_COMPUTE);
    let item = g.model.render_items_of(&kernel)[0].id.clone();
    g.model.set_render_item_type(&kernel, &item, COUNTS);
    g.model.set_render_item_mode(&kernel, &item, mode);
    assert!(g.model.rename_render_item(&kernel, &item, "hist"));
    let read = g.add("read-buffer");
    g.link((&kernel, &item), (&read, "buffer"));
    let out = g.output();
    g.link((&read, "value"), (&out, "color"));
    (kernel, item)
}

fn refusals(g: &TestGraph) -> Vec<String> {
    let plan = g.program().plan;
    plan.flat_passes()
        .iter()
        .flat_map(|p| p.custom_refused.iter().map(|r| r.reason.clone()))
        .collect()
}

#[test]
fn a_kernel_of_buffers_only_covers_a_size_and_writes_by_its_labels() {
    let mut g = TestGraph::new();
    let image = image(&mut g);
    let (kernel, item) = buffer_kernel(&mut g, BufferMode::Add);
    g.link((&image, "texture"), (&kernel, "image"));
    g.model.set_custom_code(
        &kernel,
        "if (all(texel < size)) { let slot = atomicAdd(&hist[0u], 1u); atomicMax(&hist[1u], slot + 1u); }",
    );
    let inputs: Vec<String> = g
        .model
        .resolve_node_inputs(&kernel)
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(
        inputs,
        [
            "image".to_owned(),
            "domain_size".to_owned(),
            format!("length:{item}")
        ]
    );
    let programs = kernels(&g);
    let [program] = programs.as_slice() else {
        panic!("one dispatch, not {}", programs.len());
    };
    let code = &program.code;
    assert!(
        code.contains("var<storage, read_write> hist: array<atomic<u32>>;"),
        "{code}"
    );
    assert!(program.storage.is_empty());
    assert!(!code.contains("textureStore"), "{code}");
    assert!(code.contains("vec2u(runtime_frame.resolution)"), "{code}");
    super::buffers::validated(&g.program().plan);
}

#[test]
fn a_kernel_and_its_module_code_read_a_zones_buffer_by_its_label() {
    let mut g = TestGraph::new();
    let zone = g
        .model
        .create_zone(ZoneKind::Compute, Point::default())
        .expect("a compute zone");
    let output = g.model.zone_nodes(&zone).expect("paired").output.id;
    let written = g.model.zone_items_of(&zone)[0].id.clone();
    g.model
        .set_zone_item_type(&zone, &written, HandleType::Fixed(COUNTS));
    let kernel = g.add(CUSTOM_COMPUTE);
    let socket = g
        .model
        .add_custom_socket(&kernel, true, COUNTS)
        .expect("a buffer input");
    g.model.remove_custom_socket(&kernel, true, "image");
    assert!(
        g.model
            .rename_custom_socket(&kernel, true, &socket.id, "counts")
    );
    g.link((&output, &written), (&kernel, &socket.id));
    g.model.set_custom_module(
        &kernel,
        "fn first() -> u32 { return counts[0] + arrayLength(&counts); }",
    );
    g.model
        .set_custom_code(&kernel, "color = vec4f(f32(first() + counts[1]));");
    let item = g.model.render_items_of(&kernel)[0].id.clone();
    g.model
        .set_render_item_size(&kernel, &item, Some(ItemSizeMode::Pixels));
    read_by_frame(&mut g, &kernel, &item);
    assert_eq!(refusals(&g), Vec::<String>::new());
    let programs = kernels(&g);
    assert_eq!(programs.len(), 2, "the zone, then the kernel");
    assert!(
        programs[1]
            .code
            .contains("var<storage, read> counts: array<u32>;"),
        "{}",
        programs[1].code
    );
}

#[test]
fn a_kernel_with_an_unlinked_buffer_input_gives_zero_and_says_why() {
    let mut g = TestGraph::new();
    let kernel = g.add(CUSTOM_COMPUTE);
    let socket = g
        .model
        .add_custom_socket(&kernel, true, COUNTS)
        .expect("a buffer input");
    g.model
        .set_custom_code(&kernel, "color = vec4f(f32(input[0]));");
    read_by_frame(&mut g, &kernel, "color");
    assert_eq!(
        refusals(&g),
        [format!("link a buffer to its input {}", socket.label)]
    );
    assert_eq!(kernels(&g).len(), 1);
}

#[test]
fn a_buffer_item_becomes_a_texture_again_and_keeps_to_its_modes() {
    let mut g = TestGraph::new();
    let (kernel, item) = buffer_kernel(&mut g, BufferMode::Min);
    let held = |g: &TestGraph| g.model.render_items_of(&kernel)[0].clone();
    assert_eq!(held(&g).buffer, Some(BufferMode::Min));
    assert_eq!(held(&g).format, None);
    g.model
        .set_render_item_type(&kernel, &item, WgslType::Buffer(BufferElement::F32));
    assert_eq!(held(&g).buffer, Some(BufferMode::Write), "f32 isn't atomic");
    g.model
        .set_render_item_mode(&kernel, &item, BufferMode::Add);
    assert_eq!(held(&g).buffer, Some(BufferMode::Write));
    g.model
        .set_render_item_type(&kernel, &item, WgslType::Vec4f);
    assert_eq!(held(&g).buffer, None);
    assert!(held(&g).format.is_some() && held(&g).size.is_some());
    assert!(
        g.model.root().edges_into(&kernel).next().is_none(),
        "no domain size is left linked"
    );
    assert!(g.model.add_custom_socket(&kernel, false, COUNTS).is_none());
    let custom = g.add("custom-wgsl");
    assert!(g.model.add_custom_socket(&custom, true, COUNTS).is_none());
}

#[test]
fn a_kernel_cannot_name_a_buffer_after_what_its_program_calls() {
    let mut g = TestGraph::new();
    let (kernel, item) = buffer_kernel(&mut g, BufferMode::Write);
    for name in ["frag", "min", "textureDimensions", "RuntimeFrame", "gid"] {
        assert!(!g.model.rename_render_item(&kernel, &item, name), "{name}");
    }
}

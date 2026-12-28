use crate::codegen::CodegenGraph;
use crate::frame::FrameValueAnalysis;
use crate::graph::query_results::{DiagnosticWire, Severity};
use crate::graph::{GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphModel, Point};
use crate::library;
use crate::nodes::resolve_descriptor;
use crate::testing::TestGraph;
use crate::tests::builders::{edge_between, instance, node, root_project_with, with_values};
use crate::types::{EnumVariant, GroupHandleDef, InputValue, NodeData, WgslType};

fn library_entry(id: &str) -> &'static library::LibraryEntry {
    library::entries()
        .iter()
        .find(|e| e.id == id)
        .expect("the library has the entry")
}

/// The id of the input or output of a definition with the key `key`.
fn handle_id(g: &TestGraph, reference: &str, key: &str, output: bool) -> String {
    let doc = g.model.project().document(reference).expect("a definition");
    let handles = if output { &doc.outputs } else { &doc.inputs };
    handles
        .iter()
        .find(|h| h.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"))
        .id
        .clone()
}

/// The id of the input of `node` labelled `label`.
fn input_labelled(g: &TestGraph, node: &str, label: &str) -> String {
    let graph_node = g.model.root().node(node).expect("the node");
    resolve_descriptor(graph_node, g.model.project())
        .inputs
        .iter()
        .find(|i| i.label == label)
        .unwrap_or_else(|| panic!("no input {label}"))
        .id
        .clone()
}

/// A blur with `quality` set, whose radius is linked from `source`.
fn blur_with_radius_from(g: &mut TestGraph, quality: f64, source: (&str, &str)) -> String {
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let blur = g
        .model
        .add_group_instance(&reference, Point::default())
        .expect("adds the blur");
    let quality_id = handle_id(g, &reference, "quality", false);
    let radius_id = handle_id(g, &reference, "radius", false);
    g.model
        .set_input_value(&blur, &quality_id, Some(InputValue::from(quality)));
    g.link(source, (&blur, &radius_id));
    let out = g.output();
    let texture_out = handle_id(g, &reference, "texture", true);
    g.link((&blur, &texture_out), (&out, "color"));
    blur
}

/// A blur, Auto, whose radius is the UV of each pixel.
fn blur_with_pixel_radius(g: &mut TestGraph, quality: f64) -> String {
    let uv = g.add("uv");
    blur_with_radius_from(g, quality, (&uv, "uv"))
}

/// Whether the link into the radius of the blur `node` of the root is refused.
fn radius_refused(model: &GraphModel, node: &str) -> bool {
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let radius = model
        .project()
        .document(&reference)
        .expect("the blur")
        .inputs
        .iter()
        .find(|h| h.key.as_deref() == Some("radius"))
        .expect("radius")
        .id
        .clone();
    let edge = model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == node && e.target_handle == radius)
        .expect("the radius link")
        .clone();
    let analysis = FrameValueAnalysis::of(CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    });
    analysis.is_refused(&[], &edge)
}

fn frame_errors(model: &GraphModel) -> Vec<DiagnosticWire> {
    model
        .diagnostics(&[], None)
        .into_iter()
        .filter(|d| d.code == "frame-link-invalid")
        .collect()
}

/// How many passes the program of `model` draws.
fn pass_count(model: &GraphModel) -> usize {
    let program = model
        .generate_with(&crate::codegen::ShaderOptions::default())
        .expect("generates");
    crate::codegen::plan_passes(&program.plan.passes).len()
}

const EXACT: f64 = 0.0;
const AUTO: f64 = 1.0;

fn set_quality(g: &mut TestGraph, blur: &str, quality: f64) {
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let id = handle_id(g, &reference, "quality", false);
    g.model
        .set_input_value(blur, &id, Some(InputValue::from(quality)));
}

#[test]
fn a_per_pixel_radius_into_an_auto_blur_is_no_error_and_draws_the_exact_picture() {
    let mut g = TestGraph::new();
    let blur = blur_with_pixel_radius(&mut g, AUTO);
    assert!(
        frame_errors(&g.model).is_empty(),
        "{:?}",
        frame_errors(&g.model)
    );
    assert!(!radius_refused(&g.model, &blur));
    assert!(
        g.model
            .diagnostics(&[], None)
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        g.model.diagnostics(&[], None)
    );
    let auto = shader_of(&g.model);
    set_quality(&mut g, &blur, EXACT);
    assert_eq!(shader_of(&g.model), auto, "the same shader as Exact's");
}

#[test]
fn a_per_pixel_radius_is_kept_with_exact_as_before_quality_existed() {
    // Exact's kernel reads the radius per pixel, as it did before Quality.
    const EXACT: f64 = 0.0;
    let mut g = TestGraph::new();
    let blur = blur_with_pixel_radius(&mut g, EXACT);
    assert!(frame_errors(&g.model).is_empty());
    assert!(!radius_refused(&g.model, &blur));
}

#[test]
fn a_frame_value_into_a_blur_radius_is_no_error() {
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let blur = g
        .model
        .add_group_instance(&reference, Point::default())
        .expect("adds the blur");
    let time = g.add("time");
    let radius_id = handle_id(&g, &reference, "radius", false);
    g.link((&time, "time"), (&blur, &radius_id));
    assert!(frame_errors(&g.model).is_empty());
}

/// A blur whose radius is the UV through `steps` additions, so that a group
/// can hold the blur and the additions. Returns the additions and the blur.
fn blur_fed_through_additions(g: &mut TestGraph, steps: usize) -> (Vec<String>, String) {
    let uv = g.add("uv");
    let mut source = (uv, "uv".to_owned());
    let mut additions = Vec::new();
    for _ in 0..steps {
        let add = g.add("add");
        g.link((&source.0, &source.1), (&add, "operands"));
        source = (add.clone(), "result".to_owned());
        additions.push(add);
    }
    let blur = blur_with_radius_from(g, 1.0, (&source.0, &source.1));
    (additions, blur)
}

#[test]
fn a_per_pixel_radius_into_a_group_with_an_auto_blur_is_no_error() {
    let mut g = TestGraph::new();
    let (additions, blur) = blur_fed_through_additions(&mut g, 1);
    let exact = pass_count(&{
        set_quality(&mut g, &blur, EXACT);
        g.model.clone()
    });
    set_quality(&mut g, &blur, AUTO);
    g.model
        .group_selection(&[additions[0].clone(), blur.clone()])
        .expect("groups");
    assert!(
        frame_errors(&g.model).is_empty(),
        "{:?}",
        frame_errors(&g.model)
    );
    assert_eq!(pass_count(&g.model), exact, "acts as Exact");
}

#[test]
fn a_per_pixel_radius_into_nested_groups_with_an_auto_blur_is_no_error() {
    let mut g = TestGraph::new();
    let (additions, blur) = blur_fed_through_additions(&mut g, 2);
    set_quality(&mut g, &blur, EXACT);
    let exact = pass_count(&g.model);
    set_quality(&mut g, &blur, AUTO);
    let inner = g
        .model
        .group_selection(&[additions[1].clone(), blur])
        .expect("groups");
    g.model
        .group_selection(&[additions[0].clone(), inner])
        .expect("groups again");
    assert!(
        frame_errors(&g.model).is_empty(),
        "{:?}",
        frame_errors(&g.model)
    );
    assert_eq!(pass_count(&g.model), exact, "acts as Exact");
}

#[test]
fn a_per_pixel_value_made_inside_a_group_with_an_auto_blur_is_no_error() {
    let mut g = TestGraph::new();
    let blur = blur_with_pixel_radius(&mut g, AUTO);
    let uv = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == blur)
        .map(|e| e.source.clone())
        .expect("the uv feeds the blur");
    set_quality(&mut g, &blur, EXACT);
    let exact = pass_count(&g.model);
    set_quality(&mut g, &blur, AUTO);
    g.model.group_selection(&[uv, blur]).expect("groups");
    assert!(
        frame_errors(&g.model).is_empty(),
        "{:?}",
        frame_errors(&g.model)
    );
    assert_eq!(pass_count(&g.model), exact);
}

#[test]
fn a_frame_value_through_math_into_an_auto_blur_stays_reduced() {
    let mut g = TestGraph::new();
    let time = g.add("time");
    let add = g.add("add");
    g.link((&time, "time"), (&add, "operands"));
    let blur = blur_with_radius_from(&mut g, AUTO, (&add, "result"));
    let reduced = pass_count(&g.model);
    set_quality(&mut g, &blur, EXACT);
    let exact = pass_count(&g.model);
    assert!(reduced > exact, "{reduced} passes against {exact}");
    assert!(frame_errors(&g.model).is_empty());
}

#[test]
fn swapping_the_radius_link_back_and_forth_rebuilds_the_shader_each_time() {
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let radius = handle_id(&g, &reference, "radius", false);
    let (time, uv) = (g.add("time"), g.add("uv"));
    let blur = blur_with_radius_from(&mut g, AUTO, (&time, "time"));
    let reduced = shader_of(&g.model);
    let mut exact = None;
    for round in 0..3 {
        let link = |g: &mut TestGraph, source: &str, handle: &str| {
            let edge = g
                .model
                .root()
                .edges()
                .iter()
                .find(|e| e.target == blur && e.target_handle == radius)
                .map(|e| e.id.clone());
            if let Some(edge) = edge {
                g.model.delete_nodes(&[], std::slice::from_ref(&edge));
            }
            g.link((source, handle), (&blur, &radius));
        };
        link(&mut g, &uv, "uv");
        let per_pixel = shader_of(&g.model);
        assert_ne!(per_pixel, reduced, "round {round}");
        assert_eq!(
            *exact.get_or_insert(per_pixel.clone()),
            per_pixel,
            "round {round}"
        );
        assert!(frame_errors(&g.model).is_empty());
        link(&mut g, &time, "time");
        assert_eq!(shader_of(&g.model), reduced, "round {round}");
    }
}

#[test]
fn undoing_a_link_restores_the_branch_it_changed() {
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let radius = handle_id(&g, &reference, "radius", false);
    let (time, uv) = (g.add("time"), g.add("uv"));
    let blur = blur_with_radius_from(&mut g, AUTO, (&time, "time"));
    let reduced = shader_of(&g.model);
    let edge = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == blur && e.target_handle == radius)
        .map(|e| e.id.clone())
        .expect("the link");
    g.model.delete_nodes(&[], std::slice::from_ref(&edge));
    g.link((&uv, "uv"), (&blur, &radius));
    assert_ne!(shader_of(&g.model), reduced);
    assert!(g.model.undo());
    assert!(g.model.undo());
    assert_eq!(shader_of(&g.model), reduced);
}

#[test]
fn a_per_pixel_value_into_a_render_size_is_an_error() {
    let mut g = TestGraph::new();
    let render = g.add("render-texture");
    let uv = g.add("uv");
    let length = g.add("length");
    g.link((&uv, "uv"), (&length, "e1"));
    let scale = input_labelled(&g, &render, "scale");
    g.link((&length, "result"), (&render, &scale));
    let errors = frame_errors(&g.model);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].node_id.as_deref(), Some(render.as_str()));
}

#[test]
fn two_per_pixel_inputs_give_two_errors() {
    let mut g = TestGraph::new();
    for _ in 0..2 {
        let render = g.add("render-texture");
        let uv = g.add("uv");
        let length = g.add("length");
        g.link((&uv, "uv"), (&length, "e1"));
        let scale = input_labelled(&g, &render, "scale");
        g.link((&length, "result"), (&render, &scale));
    }
    assert_eq!(frame_errors(&g.model).len(), 2);
}

#[test]
fn no_library_group_refuses_a_link_of_its_own_with_default_inputs() {
    for entry in library::entries() {
        let mut model = GraphModel::default();
        model
            .add_group_instance(&entry.reference, Point::default())
            .unwrap_or_else(|| panic!("adds {}", entry.id));
        let errors = frame_errors(&model);
        assert!(errors.is_empty(), "{}: {errors:?}", entry.id);
    }
}

/// A blur with `settings` (by input key) and its radius linked from `source`.
fn blur_with_settings(g: &mut TestGraph, settings: &[(&str, f64)], source: (&str, &str)) -> String {
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let blur = blur_with_radius_from(g, 1.0, source);
    for (key, value) in settings {
        let id = handle_id(g, &reference, key, false);
        g.model
            .set_input_value(&blur, &id, Some(InputValue::from(*value)));
    }
    blur
}

#[test]
fn no_quality_makes_the_radius_a_frame_input() {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let blur = blur_with_radius_from(&mut g, EXACT, (&uv, "uv"));
    let radius = input_labelled(&g, &blur, "Radius");
    for quality in [EXACT, AUTO, EXACT] {
        set_quality(&mut g, &blur, quality);
        let node = g.model.root().node(&blur).expect("the blur");
        let frame = resolve_descriptor(node, g.model.project())
            .inputs
            .iter()
            .find(|i| i.id == radius)
            .expect("radius")
            .frame;
        assert!(!frame, "quality {quality}");
    }
}

#[test]
fn no_blur_mode_refuses_a_per_pixel_radius() {
    let cases: [&[(&str, f64)]; 4] = [
        &[("quality", 0.0)],
        &[("quality", 1.0)],
        &[("separable", 0.0), ("quality", 1.0)],
        &[("direction", 1.0), ("quality", 1.0)],
    ];
    for settings in cases {
        let mut g = TestGraph::new();
        let uv = g.add("uv");
        let blur = blur_with_settings(&mut g, settings, (&uv, "uv"));
        assert!(!radius_refused(&g.model, &blur), "{settings:?}");
        assert!(frame_errors(&g.model).is_empty(), "{settings:?}");
    }
}

#[test]
fn the_shader_follows_the_quality_back_and_forth() {
    // Plans made earlier are reused where nothing changed: each setting still gets its own shader.
    let mut g = TestGraph::new();
    let time = g.add("time");
    let blur = blur_with_radius_from(&mut g, EXACT, (&time, "time"));
    let exact = shader_of(&g.model);
    set_quality(&mut g, &blur, AUTO);
    let auto = shader_of(&g.model);
    assert_ne!(exact, auto);
    set_quality(&mut g, &blur, EXACT);
    assert_eq!(shader_of(&g.model), exact);
    set_quality(&mut g, &blur, AUTO);
    assert_eq!(shader_of(&g.model), auto);
}

fn shader_of(model: &GraphModel) -> String {
    let program = model
        .generate_with(&crate::codegen::ShaderOptions::default())
        .expect("generates");
    crate::codegen::plan_passes(&program.plan.passes)
        .iter()
        .map(|pass| pass.program.code().to_owned())
        .collect()
}

/// A group whose blur takes its radius and quality from the group's own inputs, used
/// by the root with a per-pixel radius and `quality` set on the group instance.
fn nested_model(qualities: &[f64]) -> GraphModel {
    let blur = library_entry("std-gaussian-blur");
    let blur_input = |key: &str| {
        blur.definition()
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(key))
            .expect("input")
            .id
            .clone()
    };
    let blur_output = blur
        .definition()
        .outputs
        .iter()
        .find(|h| h.key.as_deref() == Some("texture"))
        .expect("output")
        .id
        .clone();
    let (radius_in, quality_in) = (blur_input("radius"), blur_input("quality"));
    let mut quality_input = GroupHandleDef::new("outer-quality", "Quality", WgslType::U32.into());
    quality_input.variants = Some(vec![
        EnumVariant::new(0, "Exact"),
        EnumVariant::new(1, "Auto"),
    ]);
    let mut outer = GraphDocument::from_parts(
        vec![
            node("in", GROUP_INPUT),
            node("go", GROUP_OUTPUT),
            instance("b", &blur.reference, NodeData::default()),
        ],
        vec![
            edge_between("in", "outer-radius", "b", &radius_in),
            edge_between("in", "outer-quality", "b", &quality_in),
            edge_between("b", &blur_output, "go", "outer-texture"),
        ],
    );
    outer.inputs = vec![
        GroupHandleDef::new("outer-radius", "Radius", WgslType::F32.into()),
        quality_input,
    ];
    outer.outputs = vec![GroupHandleDef::new(
        "outer-texture",
        "Texture",
        WgslType::Texture.into(),
    )];
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for (i, quality) in qualities.iter().enumerate() {
        let (u, l, o) = (format!("u{i}"), format!("l{i}"), format!("o{i}"));
        nodes.push(node(&u, "uv"));
        nodes.push(node(&l, "length"));
        nodes.push(with_values(
            instance(&o, "outer", NodeData::default()),
            &[("outer-quality", InputValue::from(*quality))],
        ));
        edges.push(edge_between(&u, "uv", &l, "e1"));
        edges.push(edge_between(&l, "result", &o, "outer-radius"));
        edges.push(edge_between(&o, "outer-texture", "out", "color"));
    }
    let mut project = root_project_with(nodes, edges);
    project.definitions.insert("outer".to_owned(), outer);
    library::register(&mut project);
    project.reindex();
    GraphModel::new(project)
}

#[test]
fn a_nested_blur_takes_the_quality_its_group_passes_on() {
    let mut model = nested_model(&[0.0]);
    let (outer, quality) = ("o0", "outer-quality");
    let exact = shader_of(&model);
    assert!(frame_errors(&model).is_empty());
    model.set_input_value(outer, quality, Some(InputValue::from(1.0)));
    // A per-pixel radius into an Auto blur acts as Exact, with no error.
    assert!(
        frame_errors(&model).is_empty(),
        "{:?}",
        frame_errors(&model)
    );
    assert_eq!(shader_of(&model), exact);
    model.set_input_value(outer, quality, Some(InputValue::from(0.0)));
    assert!(frame_errors(&model).is_empty());
}

#[test]
fn instances_with_a_per_pixel_radius_draw_alike_whatever_their_quality() {
    for qualities in [[1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
        let model = nested_model(&qualities);
        assert!(frame_errors(&model).is_empty(), "{qualities:?}");
        assert!(
            shader_of(&model).contains("clamp(i32("),
            "every instance reads the radius per pixel"
        );
        assert_eq!(pass_count(&model), pass_count(&nested_model(&[0.0, 0.0])));
    }
}

#[test]
fn no_link_into_a_group_with_an_auto_blur_is_refused() {
    let model = nested_model(&[1.0, 0.0]);
    for node in ["o0", "o1"] {
        let edge = model
            .root()
            .edges()
            .iter()
            .find(|e| e.target == node && e.target_handle == "outer-radius")
            .expect("the radius link")
            .clone();
        let analysis = FrameValueAnalysis::of(CodegenGraph {
            project: model.project(),
            resolver: model.resolver(),
        });
        assert!(!analysis.is_refused(&[], &edge), "{node}");
    }
}

/// A group whose Auto blur takes its radius and texture from the group's inputs, used once for
/// each of `per_pixel`, one after the other: its radius is a per-pixel value (`true`) or the time.
fn mixed_model(per_pixel: &[bool]) -> GraphModel {
    let blur = library_entry("std-gaussian-blur");
    let blur_input = |key: &str| {
        blur.definition()
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(key))
            .expect("input")
            .id
            .clone()
    };
    let blur_output = blur
        .definition()
        .outputs
        .iter()
        .find(|h| h.key.as_deref() == Some("texture"))
        .expect("output")
        .id
        .clone();
    let (radius_in, texture_in) = (blur_input("radius"), blur_input("texture"));
    let mut outer = GraphDocument::from_parts(
        vec![
            node("in", GROUP_INPUT),
            node("go", GROUP_OUTPUT),
            instance("b", &blur.reference, NodeData::default()),
        ],
        vec![
            edge_between("in", "outer-radius", "b", &radius_in),
            edge_between("in", "outer-source", "b", &texture_in),
            edge_between("b", &blur_output, "go", "outer-texture"),
        ],
    );
    outer.inputs = vec![
        GroupHandleDef::new("outer-radius", "Radius", WgslType::F32.into()),
        GroupHandleDef::new("outer-source", "Source", WgslType::Texture.into()),
    ];
    outer.outputs = vec![GroupHandleDef::new(
        "outer-texture",
        "Texture",
        WgslType::Texture.into(),
    )];
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for (i, per_pixel) in per_pixel.iter().enumerate() {
        let o = format!("o{i}");
        nodes.push(instance(&o, "outer", NodeData::default()));
        if *per_pixel {
            let (u, l) = (format!("u{i}"), format!("l{i}"));
            nodes.push(node(&u, "uv"));
            nodes.push(node(&l, "length"));
            edges.push(edge_between(&u, "uv", &l, "e1"));
            edges.push(edge_between(&l, "result", &o, "outer-radius"));
        } else {
            let t = format!("t{i}");
            nodes.push(node(&t, "time"));
            edges.push(edge_between(&t, "time", &o, "outer-radius"));
        }
        if i > 0 {
            edges.push(edge_between(
                &format!("o{}", i - 1),
                "outer-texture",
                &o,
                "outer-source",
            ));
        }
    }
    edges.push(edge_between(
        &format!("o{}", per_pixel.len() - 1),
        "outer-texture",
        "out",
        "color",
    ));
    let mut project = root_project_with(nodes, edges);
    project.definitions.insert("outer".to_owned(), outer);
    library::register(&mut project);
    project.reindex();
    GraphModel::new(project)
}

#[test]
fn an_instance_notes_the_inputs_that_vary_per_pixel_for_what_falls_back_in_it() {
    use crate::enums::varying_handle;
    use crate::passes::TextureSources;
    let model = mixed_model(&[true, false]);
    let sources = TextureSources::new(CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    });
    let varying = |node: &str| -> Vec<String> {
        let instance = sources.instance(&[node.to_owned()]).expect("the instance");
        instance
            .constants
            .keys()
            .filter_map(|k| varying_handle(k).map(str::to_owned))
            .collect()
    };
    assert_eq!(varying("o0"), ["outer-radius"]);
    assert!(varying("o1").is_empty());
}

#[test]
fn two_instances_of_one_group_get_the_branch_of_their_own_link() {
    let uniform_both = pass_count(&mixed_model(&[false, false]));
    let per_pixel_both = pass_count(&mixed_model(&[true, true]));
    assert!(per_pixel_both < uniform_both);
    for order in [[true, false], [false, true]] {
        let model = mixed_model(&order);
        assert!(frame_errors(&model).is_empty());
        let mixed = pass_count(&model);
        assert!(
            per_pixel_both < mixed && mixed < uniform_both,
            "{order:?}: {per_pixel_both} < {mixed} < {uniform_both}"
        );
    }
}

/// A group whose Auto blur takes its radius from a Match on the group's `mode`: a
/// per-pixel value for 0, the time for 1.
fn match_model(mode: f64) -> GraphModel {
    let blur = library_entry("std-gaussian-blur");
    let blur_input = |key: &str| {
        blur.definition()
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(key))
            .expect("input")
            .id
            .clone()
    };
    let blur_output = blur
        .definition()
        .outputs
        .iter()
        .find(|h| h.key.as_deref() == Some("texture"))
        .expect("output")
        .id
        .clone();
    let (radius_in, quality_in) = (blur_input("radius"), blur_input("quality"));
    let mut mode_input = GroupHandleDef::new("mode", "Mode", WgslType::U32.into());
    mode_input.variants = Some(vec![
        EnumVariant::new(0, "Pixel"),
        EnumVariant::new(1, "Frame"),
    ]);
    let mut pick = GraphDocument::from_parts(
        vec![
            node("in", GROUP_INPUT),
            node("go", GROUP_OUTPUT),
            node("m", "match"),
            node("p", "uv"),
            node("q", "length"),
            node("t", "time"),
            with_values(
                instance("b", &blur.reference, NodeData::default()),
                &[(quality_in.as_str(), InputValue::from(1.0))],
            ),
        ],
        vec![
            edge_between("p", "uv", "q", "e1"),
            edge_between("in", "mode", "m", "selector"),
            edge_between("q", "result", "m", "case-0"),
            edge_between("t", "time", "m", "case-1"),
            edge_between("m", "result", "b", &radius_in),
            edge_between("b", &blur_output, "go", "texture"),
        ],
    );
    pick.inputs = vec![mode_input];
    pick.outputs = vec![GroupHandleDef::new(
        "texture",
        "Texture",
        WgslType::Texture.into(),
    )];
    let nodes = vec![with_values(
        instance("g", "pick", NodeData::default()),
        &[("mode", InputValue::from(mode))],
    )];
    let edges = vec![edge_between("g", "texture", "out", "color")];
    let mut project = root_project_with(nodes, edges);
    project.definitions.insert("pick".to_owned(), pick);
    library::register(&mut project);
    project.reindex();
    GraphModel::new(project)
}

#[test]
fn a_match_picking_the_radius_decides_the_branch() {
    let (pixel, frame) = (match_model(0.0), match_model(1.0));
    assert!(frame_errors(&pixel).is_empty());
    assert!(frame_errors(&frame).is_empty());
    // The case a Match doesn't pick doesn't count: only the picked one sets the branch.
    assert!(pass_count(&pixel) < pass_count(&frame));
    let mut model = match_model(0.0);
    for mode in [1.0, 0.0, 1.0] {
        model.set_input_value("g", "mode", Some(InputValue::from(mode)));
        let expected = if mode == 0.0 { &pixel } else { &frame };
        assert_eq!(shader_of(&model), shader_of(expected), "mode {mode}");
    }
}

/// Like `nested_model`, but the group's blur takes its radius from a per-pixel
/// value made inside the group, so every instance's blur sees one.
fn inside_model(qualities: &[f64]) -> GraphModel {
    let blur = library_entry("std-gaussian-blur");
    let blur_input = |key: &str| {
        blur.definition()
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(key))
            .expect("input")
            .id
            .clone()
    };
    let blur_output = blur
        .definition()
        .outputs
        .iter()
        .find(|h| h.key.as_deref() == Some("texture"))
        .expect("output")
        .id
        .clone();
    let (radius_in, quality_in) = (blur_input("radius"), blur_input("quality"));
    let mut quality_input = GroupHandleDef::new("outer-quality", "Quality", WgslType::U32.into());
    quality_input.variants = Some(vec![
        EnumVariant::new(0, "Exact"),
        EnumVariant::new(1, "Auto"),
    ]);
    let mut outer = GraphDocument::from_parts(
        vec![
            node("in", GROUP_INPUT),
            node("go", GROUP_OUTPUT),
            node("p", "uv"),
            node("q", "length"),
            instance("b", &blur.reference, NodeData::default()),
        ],
        vec![
            edge_between("p", "uv", "q", "e1"),
            edge_between("q", "result", "b", &radius_in),
            edge_between("in", "outer-quality", "b", &quality_in),
            edge_between("b", &blur_output, "go", "outer-texture"),
        ],
    );
    outer.inputs = vec![quality_input];
    outer.outputs = vec![GroupHandleDef::new(
        "outer-texture",
        "Texture",
        WgslType::Texture.into(),
    )];
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for (i, quality) in qualities.iter().enumerate() {
        let o = format!("o{i}");
        nodes.push(with_values(
            instance(&o, "outer", NodeData::default()),
            &[("outer-quality", InputValue::from(*quality))],
        ));
        edges.push(edge_between(&o, "outer-texture", "out", "color"));
    }
    let mut project = root_project_with(nodes, edges);
    project.definitions.insert("outer".to_owned(), outer);
    library::register(&mut project);
    project.reindex();
    GraphModel::new(project)
}

#[test]
fn a_per_pixel_radius_made_inside_each_instance_is_no_error() {
    for qualities in [[1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
        let model = inside_model(&qualities);
        assert!(frame_errors(&model).is_empty(), "{qualities:?}");
        assert!(shader_of(&model).contains("clamp(i32("), "{qualities:?}");
    }
}

#[test]
fn a_compiled_number_that_picks_no_case_adds_no_group_descriptor_entries() {
    // A group whose compiled number feeds nothing that picks a case: each
    // value shares one descriptor, so the cache holds one entry.
    let mut scale = GroupHandleDef::new("scale", "Scale", WgslType::F32.into());
    scale.compiled = Some(true);
    let mut plain = GraphDocument::from_parts(
        vec![node("in", GROUP_INPUT), node("go", GROUP_OUTPUT)],
        vec![edge_between("in", "scale", "go", "result")],
    );
    plain.inputs = vec![scale];
    plain.outputs = vec![GroupHandleDef::new(
        "result",
        "Result",
        WgslType::F32.into(),
    )];
    let nodes: Vec<_> = (0..3)
        .map(|i| {
            with_values(
                instance(&format!("p{i}"), "plain", NodeData::default()),
                &[("scale", InputValue::from(f64::from(i) + 1.0))],
            )
        })
        .collect();
    let mut project = root_project_with(nodes, Vec::new());
    project.definitions.insert("plain".to_owned(), plain);
    project.reindex();
    let model = GraphModel::new(project);
    for i in 0..3 {
        let node = model
            .root()
            .node(&format!("p{i}"))
            .expect("instance")
            .clone();
        crate::nodes::resolve_descriptor(&node, model.project());
    }
    assert_eq!(model.cache_sizes().group_descriptors, 1);
}

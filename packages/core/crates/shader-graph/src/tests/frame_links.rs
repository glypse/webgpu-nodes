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

#[test]
fn a_per_pixel_radius_into_an_auto_blur_is_an_error_on_the_link() {
    const AUTO: f64 = 1.0;
    let mut g = TestGraph::new();
    let blur = blur_with_pixel_radius(&mut g, AUTO);
    let errors = frame_errors(&g.model);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.severity, Severity::Error);
    assert_eq!(error.node_id.as_deref(), Some(blur.as_str()));
    assert_eq!(
        error.socket.as_deref(),
        Some(
            handle_id(
                &g,
                &library_entry("std-gaussian-blur").reference,
                "radius",
                false
            )
            .as_str()
        )
    );
    assert!(error.edge_id.is_some());
    assert_eq!(
        error.message,
        "Radius varies per pixel, and this group needs it to be the same for the whole frame."
    );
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
fn a_per_pixel_radius_into_a_group_is_reported_on_the_instance_by_its_input() {
    let mut g = TestGraph::new();
    let (additions, blur) = blur_fed_through_additions(&mut g, 1);
    let group = g
        .model
        .group_selection(&[additions[0].clone(), blur])
        .expect("groups");
    let errors = frame_errors(&g.model);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].node_id.as_deref(), Some(group.as_str()));
    assert!(
        errors[0].message.ends_with(
            "varies per pixel, and this group needs it to be the same for the whole frame."
        ),
        "{}",
        errors[0].message
    );
}

#[test]
fn a_per_pixel_radius_into_nested_groups_is_reported_on_the_outermost_instance() {
    let mut g = TestGraph::new();
    let (additions, blur) = blur_fed_through_additions(&mut g, 2);
    let inner = g
        .model
        .group_selection(&[additions[1].clone(), blur])
        .expect("groups");
    let outer = g
        .model
        .group_selection(&[additions[0].clone(), inner])
        .expect("groups again");
    let errors = frame_errors(&g.model);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].node_id.as_deref(), Some(outer.as_str()));
    assert!(errors[0].path.is_empty(), "{:?}", errors[0].path);
}

#[test]
fn a_per_pixel_value_made_inside_a_group_is_reported_inside_it() {
    let mut g = TestGraph::new();
    let blur = blur_with_pixel_radius(&mut g, 1.0);
    let uv = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.target == blur)
        .map(|e| e.source.clone())
        .expect("the uv feeds the blur");
    let group = g.model.group_selection(&[uv, blur]).expect("groups");
    let errors = frame_errors(&g.model);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].path, vec![group]);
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
    blur_with_pixel_radius(&mut g, 1.0);
    blur_with_pixel_radius(&mut g, 1.0);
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
fn the_node_descriptor_takes_the_frame_radius_of_its_own_quality() {
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let quality = handle_id(&g, &reference, "quality", false);
    let uv = g.add("uv");
    let blur = blur_with_radius_from(&mut g, 0.0, (&uv, "uv"));
    let radius = input_labelled(&g, &blur, "Radius");
    let frame = |g: &TestGraph| {
        let node = g.model.root().node(&blur).expect("the blur");
        resolve_descriptor(node, g.model.project())
            .inputs
            .iter()
            .find(|i| i.id == radius)
            .expect("radius")
            .frame
    };
    assert!(!frame(&g));
    g.model
        .set_input_value(&blur, &quality, Some(InputValue::from(1.0)));
    assert!(frame(&g));
}

#[test]
fn the_blur_modes_refuse_a_per_pixel_radius_only_where_they_use_a_frame_radius() {
    // (settings, refused): Auto needs a frame radius. Exact, a blur that isn't
    // separable, and one along an angle read it per pixel.
    let cases: [(&[(&str, f64)], bool); 4] = [
        (&[("quality", 0.0)], false),
        (&[("quality", 1.0)], true),
        (&[("separable", 0.0), ("quality", 1.0)], false),
        (&[("direction", 1.0), ("quality", 1.0)], false),
    ];
    for (settings, refused) in cases {
        let mut g = TestGraph::new();
        let uv = g.add("uv");
        let blur = blur_with_settings(&mut g, settings, (&uv, "uv"));
        assert_eq!(radius_refused(&g.model, &blur), refused, "{settings:?}");
        assert_eq!(
            frame_errors(&g.model).len(),
            usize::from(refused),
            "{settings:?}"
        );
    }
}

#[test]
fn switching_the_quality_back_and_forth_moves_the_refusal_each_time() {
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let quality = handle_id(&g, &reference, "quality", false);
    let uv = g.add("uv");
    let blur = blur_with_radius_from(&mut g, 0.0, (&uv, "uv"));
    for (value, refused) in [(1.0, true), (0.0, false), (1.0, true), (0.0, false)] {
        g.model
            .set_input_value(&blur, &quality, Some(InputValue::from(value)));
        assert_eq!(radius_refused(&g.model, &blur), refused, "quality {value}");
        assert_eq!(
            frame_errors(&g.model).len(),
            usize::from(refused),
            "quality {value}"
        );
    }
}

#[test]
fn the_shader_follows_the_quality_back_and_forth() {
    // Plans made earlier are reused where nothing changed: each setting still gets its own shader.
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let quality = handle_id(&g, &reference, "quality", false);
    let uv = g.add("uv");
    let blur = blur_with_radius_from(&mut g, 0.0, (&uv, "uv"));
    let exact = shader_of(&g.model);
    g.model
        .set_input_value(&blur, &quality, Some(InputValue::from(1.0)));
    let auto = shader_of(&g.model);
    assert_ne!(exact, auto);
    g.model
        .set_input_value(&blur, &quality, Some(InputValue::from(0.0)));
    assert_eq!(shader_of(&g.model), exact);
    g.model
        .set_input_value(&blur, &quality, Some(InputValue::from(1.0)));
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

#[test]
fn undoing_a_quality_setting_restores_the_radius_it_refused() {
    let mut g = TestGraph::new();
    let reference = library_entry("std-gaussian-blur").reference.clone();
    let quality = handle_id(&g, &reference, "quality", false);
    let uv = g.add("uv");
    let blur = blur_with_radius_from(&mut g, 0.0, (&uv, "uv"));
    g.model
        .set_input_value(&blur, &quality, Some(InputValue::from(1.0)));
    assert!(radius_refused(&g.model, &blur));
    assert!(g.model.undo());
    assert!(!radius_refused(&g.model, &blur));
    assert!(frame_errors(&g.model).is_empty());
}

/// A group whose blur takes its radius and quality from the group's own inputs, used
/// by the root with a per-pixel radius and `quality` set on the group instance.
fn nested_model(qualities: &[f64]) -> GraphModel {
    let blur = library_entry("std-gaussian-blur");
    let blur_input = |key: &str| {
        blur.definition
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(key))
            .expect("input")
            .id
            .clone()
    };
    let blur_output = blur
        .definition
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
    assert!(
        frame_errors(&model).is_empty(),
        "{:?}",
        frame_errors(&model)
    );
    model.set_input_value(outer, quality, Some(InputValue::from(1.0)));
    let errors = frame_errors(&model);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].node_id.as_deref(), Some(outer));
    assert!(errors[0].path.is_empty(), "{:?}", errors[0].path);
    model.set_input_value(outer, quality, Some(InputValue::from(0.0)));
    assert!(frame_errors(&model).is_empty());
}

#[test]
fn two_instances_of_one_group_keep_their_own_quality_refusals() {
    // Instances of one definition share its nodes' cached data, so each
    // instance's refusal must come from its own settings, in either order.
    for qualities in [[1.0, 0.0], [0.0, 1.0]] {
        let model = nested_model(&qualities);
        let errors = frame_errors(&model);
        let refused: Vec<&str> = errors.iter().filter_map(|e| e.node_id.as_deref()).collect();
        let expected = if qualities[0] == 1.0 { "o0" } else { "o1" };
        assert_eq!(refused, [expected], "{qualities:?}: {errors:?}");
        let shader = shader_of(&model);
        assert!(
            shader.contains("clamp(i32("),
            "the Exact instance reads the radius per pixel"
        );
    }
}

#[test]
fn two_instances_of_one_group_refuse_only_the_auto_links() {
    let mut model = nested_model(&[1.0, 0.0]);
    let refused = |model: &GraphModel, node: &str| {
        let edge = model
            .root()
            .edges()
            .iter()
            .find(|e| e.target == node && e.target_handle == "outer-radius")
            .expect("the radius link")
            .clone();
        FrameValueAnalysis::of(CodegenGraph {
            project: model.project(),
            resolver: model.resolver(),
        })
        .is_refused(&[], &edge)
    };
    assert!(refused(&model, "o0"));
    assert!(!refused(&model, "o1"));
    model.set_input_value("o0", "outer-quality", Some(InputValue::from(0.0)));
    assert!(!refused(&model, "o0"));
}

/// Like `nested_model`, but the group's blur takes its radius from a per-pixel
/// value made inside the group, so every instance's blur sees one.
fn inside_model(qualities: &[f64]) -> GraphModel {
    let blur = library_entry("std-gaussian-blur");
    let blur_input = |key: &str| {
        blur.definition
            .inputs
            .iter()
            .find(|h| h.key.as_deref() == Some(key))
            .expect("input")
            .id
            .clone()
    };
    let blur_output = blur
        .definition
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
fn two_instances_with_a_per_pixel_radius_inside_each_keep_their_own_refusals() {
    for qualities in [[1.0, 0.0], [0.0, 1.0]] {
        let model = inside_model(&qualities);
        let errors = frame_errors(&model);
        let refused: Vec<&str> = errors
            .iter()
            .filter_map(|e| e.path.first().map(String::as_str))
            .collect();
        let expected = if qualities[0] == 1.0 { "o0" } else { "o1" };
        assert_eq!(refused, [expected], "{qualities:?}: {errors:?}");
        assert!(
            shader_of(&model).contains("clamp(i32("),
            "the Exact instance reads the radius per pixel"
        );
    }
}

#[test]
fn a_link_every_instance_refuses_is_reported_once() {
    let errors = frame_errors(&inside_model(&[1.0, 1.0, 1.0]));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].path, ["o0"]);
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

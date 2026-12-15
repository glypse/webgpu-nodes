use crate::codegen::CodegenError;
use crate::graph::{Connection, GraphProject};
use crate::testing::TestGraph;
use crate::types::WgslType;

fn ramp(g: &mut TestGraph, length: &str) -> String {
    let node = g.add("test-array-ramp");
    g.model.set_setting(&node, "length", length);
    node
}

fn sum(g: &mut TestGraph, length: &str) -> String {
    let node = g.add("test-array-sum");
    g.model.set_setting(&node, "length", length);
    node
}

fn link(from: &str, to: &str, handle: (&str, &str)) -> Connection {
    Connection::new(from, handle.0, to, handle.1)
}

#[test]
fn the_array_nodes_take_their_type_from_the_length_setting() {
    let mut g = TestGraph::new();
    let ramp = ramp(&mut g, "64");
    let sum = sum(&mut g, "64");
    assert_eq!(
        g.model.resolve_output_handle_type_at(&ramp, "array", &[]),
        WgslType::Array(64)
    );
    assert_eq!(
        g.model.resolve_input_type_at(&sum, "array", &[]),
        WgslType::Array(64)
    );
    assert_eq!(
        g.model.resolve_output_handle_type_at(&sum, "sum", &[]),
        WgslType::F32
    );
}

#[test]
fn an_array_links_only_to_an_array_of_its_length() {
    let mut g = TestGraph::new();
    let ramp = ramp(&mut g, "8");
    let same = sum(&mut g, "8");
    let longer = sum(&mut g, "512");
    g.link((&ramp, "array"), (&same, "array"));
    assert!(
        !g.model
            .is_valid_connection(&link(&ramp, &longer, ("array", "array")))
    );
}

#[test]
fn an_array_does_not_link_to_a_scalar_or_vector_input() {
    let mut g = TestGraph::new();
    let ramp = ramp(&mut g, "8");
    let sin = g.add("sin");
    let texture_target = g.add("declare");
    g.force_type(&texture_target, WgslType::Texture);
    for target in [&sin, &texture_target] {
        assert!(
            !g.model
                .is_valid_connection(&link(&ramp, target, ("array", "e")))
        );
    }
    assert!(
        !g.model
            .is_valid_connection(&link(&sin, &ramp, ("e", "array")))
    );
}

#[test]
fn a_link_a_scalar_input_cannot_take_is_reported_with_its_reason() {
    let mut g = TestGraph::new();
    let ramp = ramp(&mut g, "8");
    let sin = g.add("sin");
    g.model.connect(link(&ramp, &sin, ("array", "e")));
    let problems = g.model.diagnostics(&[], None);
    let mismatch = problems
        .iter()
        .find(|p| p.code == "link-type-mismatch")
        .expect("the link is reported");
    assert!(
        mismatch.message.contains("array<f32, 8>"),
        "{}",
        mismatch.message
    );
    assert!(
        mismatch.message.contains("reduce it to a value first"),
        "{}",
        mismatch.message
    );
}

#[test]
fn a_project_with_arrays_saves_and_loads_with_its_types() {
    let mut g = TestGraph::new();
    let ramp = ramp(&mut g, "512");
    let sum = sum(&mut g, "512");
    g.link((&ramp, "array"), (&sum, "array"));
    let saved = serde_json::to_string(g.model.project()).expect("the project saves");
    let loaded = GraphProject::from_json(&saved).expect("the project loads");
    assert_eq!(
        serde_json::to_string(&loaded).expect("the project saves"),
        saved
    );
    let node = loaded
        .resolve_node(&sum)
        .expect("the sum is in the project");
    let types = crate::types::TypeResolver::new().resolve(&loaded, node, &Default::default());
    assert_eq!(types.input_type("array"), Some(WgslType::Array(512)));
}

#[test]
fn a_shader_cannot_read_an_array() {
    let mut g = TestGraph::new();
    let ramp = ramp(&mut g, "8");
    let sum = sum(&mut g, "8");
    g.link((&ramp, "array"), (&sum, "array"));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    g.link((&sum, "sum"), (&declare, "x"));
    let out = g.output();
    g.link((&declare, "value"), (&out, "color"));
    match g.model.generate() {
        Err(CodegenError::Unsupported(reason)) => {
            assert!(reason.contains("array"), "{reason}");
        }
        other => panic!("expected an unsupported array, got {other:?}"),
    }
}

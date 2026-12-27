//! A value given to an input that falls back is text like any other value: written when stored
//! and nothing is linked, read back as stored, and left out where a link takes its place.

use group_text::build;
use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn definition_of(source: &str) -> Value {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    serde_json::to_value(&built.entries[0].definition).expect("a definition serialises")
}

fn text_of(definition: &Value) -> String {
    let project = json!({
        "definitions": {
            "__root__": { "nodes": [], "edges": [] },
            "g": definition
        }
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": "g" } }))
            .expect("parses");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("prints")).expect("JSON");
    answer["source"].as_str().expect("text").to_owned()
}

/// The Declare nodes of a definition: the type and the components each holds.
fn declares(definition: &Value) -> Vec<(Value, Vec<f64>)> {
    definition["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter(|n| n["type"] == "declare")
        .map(|n| {
            let width = match n["data"]["types"]["declare"].as_str() {
                Some("vec2f" | "vec2i" | "vec2u") => 2,
                Some("vec3f" | "vec3i" | "vec3u") => 3,
                Some("vec4f" | "vec4i" | "vec4u") => 4,
                _ => 1,
            };
            let components = ["x", "y", "z", "w"]
                .iter()
                .take(width)
                .filter_map(|c| n["data"]["values"][c].as_f64())
                .collect();
            (n["data"]["types"]["declare"].clone(), components)
        })
        .collect()
}

/// The values stored on the group calls of a definition, by node.
fn stored(definition: &Value) -> Vec<Value> {
    definition["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter(|n| n["type"] == "node-group")
        .map(|n| n["data"]["values"].clone())
        .collect()
}

fn nothing_stored(definition: &Value) -> bool {
    stored(definition)
        .iter()
        .all(|v| v.as_object().is_none_or(|o| o.is_empty()))
}

#[test]
fn a_constant_for_a_falling_back_input_is_a_declare_linked_to_it() {
    let definition = definition_of("group n \"N\" {\n  out x = aspect_uv(vec2f(0.25, 0.75))\n}\n");
    assert!(nothing_stored(&definition), "{definition}");
    assert_eq!(
        declares(&definition),
        [(json!("vec2f"), vec![0.25, 0.75])],
        "{definition}"
    );
}

#[test]
fn a_scalar_for_a_vector_input_fills_the_declare() {
    let definition = definition_of("group n \"N\" {\n  out x = aspect_uv(0.5)\n}\n");
    assert!(nothing_stored(&definition), "{definition}");
    assert_eq!(
        declares(&definition),
        [(json!("vec2f"), vec![0.5, 0.5])],
        "{definition}"
    );
}

#[test]
fn a_whole_number_for_a_falling_back_input_is_a_declare_too() {
    let definition = definition_of("group n \"N\" {\n  out x = aspect_uv(vec2f(1, 0))\n}\n");
    assert!(nothing_stored(&definition), "{definition}");
    assert_eq!(
        declares(&definition),
        [(json!("vec2f"), vec![1.0, 0.0])],
        "{definition}"
    );
}

#[test]
fn a_declare_on_a_falling_back_input_prints_inline_and_comes_back_the_same() {
    let definition = definition_of("group n \"N\" {\n  out x = aspect_uv(vec2f(0.5, 0.5))\n}\n");
    let text = text_of(&definition);
    assert!(text.contains("aspect_uv(vec2f(0.5, 0.5))"), "{text}");
    let again = definition_of(&text);
    assert_eq!(declares(&again), declares(&definition), "{text}");
    assert!(nothing_stored(&again), "{text}");
    assert_eq!(text_of(&again), text);
}

#[test]
fn an_input_nothing_is_given_for_makes_no_node() {
    let definition = definition_of("group n \"N\" {\n  out x = aspect_uv()\n}\n");
    assert!(declares(&definition).is_empty(), "{definition}");
    assert!(nothing_stored(&definition));
    let text = text_of(&definition);
    assert!(!text.contains("vec2f"), "{text}");
    assert!(declares(&definition_of(&text)).is_empty(), "{text}");
}

#[test]
fn a_link_into_a_falling_back_input_makes_no_declare() {
    let definition = definition_of("group n \"N\" {\n  in t: vec2f\n  out x = aspect_uv(t)\n}\n");
    assert!(declares(&definition).is_empty(), "{definition}");
    assert!(nothing_stored(&definition));
}

/// The text of the last group of `source`, printed with the others in the project, and the
/// Declare nodes it holds.
fn printed_with_others(source: &str) -> (String, Vec<(Value, Vec<f64>)>) {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    let mut definitions = serde_json::Map::new();
    definitions.insert("__root__".to_owned(), json!({ "nodes": [], "edges": [] }));
    for entry in &built.entries {
        definitions.insert(
            entry.id.clone(),
            serde_json::to_value(&entry.definition).expect("serialises"),
        );
    }
    let last = built.entries.last().expect("a group").id.clone();
    let held = declares(&definitions[&last]);
    assert!(nothing_stored(&definitions[&last]));
    let project = GraphProject::from_json(&json!({ "definitions": definitions }).to_string())
        .expect("a project");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": last } }))
            .expect("parses");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("prints")).expect("JSON");
    (answer["source"].as_str().expect("text").to_owned(), held)
}

#[test]
fn a_constant_equal_to_the_groups_default_on_a_falling_back_input_is_still_a_declare() {
    let inner = "group std-inner \"Inner\" {\n  in a: vec2f = vec2f(0.5, 0.25)\n  out y = aspect_uv(a)\n}\n";
    let outer = "\ngroup std-outer \"Outer\" {\n  let z = std_inner(vec2f(0.5, 0.25))\n}\n";
    let (text, held) = printed_with_others(&format!("{inner}{outer}"));
    assert_eq!(held, [(json!("vec2f"), vec![0.5, 0.25])]);
    assert!(text.contains("inner(vec2f(0.5, 0.25))"), "{text}");
    let (_, again) = printed_with_others(&text);
    assert_eq!(again, held, "{text}");
}

#[test]
fn a_call_that_names_nothing_for_it_reads_the_groups_default() {
    let inner = "group std-inner \"Inner\" {\n  in a: vec2f = vec2f(0.5, 0.25)\n  out y = aspect_uv(a)\n}\n";
    let outer = "\ngroup std-outer \"Outer\" {\n  let z = std_inner()\n}\n";
    let (text, held) = printed_with_others(&format!("{inner}{outer}"));
    assert!(held.is_empty());
    assert!(text.contains("inner()"), "{text}");
}

mod edits {
    use group_text::edit::apply;
    use serde_json::Value;
    use serde_json::json;
    use shader_graph::graph::group_text::node_handles;
    use shader_graph::graph::{GraphModel, Point};

    /// A model with one Sample Texture, and its text handle.
    fn model_with_sample() -> (GraphModel, String) {
        let mut model = GraphModel::default();
        let id = model
            .add_node("sample-texture", Point { x: 0.0, y: 0.0 })
            .expect("added");
        let handles = node_handles(model.project().root()).expect("handles");
        let handle = handles.get(&id).expect("a handle").clone();
        (model, handle)
    }

    /// The Declare nodes of the root, as their components, and the nodes of the root.
    fn declares(model: &GraphModel) -> (Vec<(f64, f64)>, usize) {
        let root = model.project().root();
        let declared = root
            .nodes()
            .iter()
            .filter(|n| n.node_type == "declare")
            .map(|n| {
                let part = |key: &str| {
                    n.data
                        .values
                        .get(key)
                        .and_then(|v| serde_json::to_value(v).ok())
                        .and_then(|v: Value| v.as_f64())
                        .expect("a component")
                };
                (part("x"), part("y"))
            })
            .collect();
        (declared, root.nodes().len())
    }

    #[test]
    fn name_socket_equals_a_value_links_a_declare_and_a_second_one_reuses_it() {
        let (mut model, handle) = model_with_sample();
        let before = model.project().root().nodes().len();
        apply(&format!("{handle}.uv = vec2f(0.25, 0.75)"), &mut model, &[])
            .unwrap_or_else(|e| panic!("{e:?}"));
        let (made, nodes) = declares(&model);
        assert_eq!(made, [(0.25, 0.75)]);
        assert_eq!(nodes, before + 1);
        let aspect = model
            .project()
            .root()
            .nodes()
            .iter()
            .find(|n| n.node_type == "sample-texture")
            .expect("the node")
            .clone();
        assert!(
            !aspect.data.values.contains_key("uv"),
            "{:?}",
            aspect.data.values
        );
        assert_eq!(model.project().root().edges_into(&aspect.id).count(), 1);
        assert!(
            model
                .project()
                .root()
                .edges_into(&aspect.id)
                .all(|e| e.target_handle == "uv")
        );

        apply(&format!("{handle}.uv = vec2f(0.5, 0.125)"), &mut model, &[])
            .unwrap_or_else(|e| panic!("{e:?}"));
        let (made, nodes) = declares(&model);
        assert_eq!(made, [(0.5, 0.125)], "no stray Declare");
        assert_eq!(nodes, before + 1);
    }

    #[test]
    fn name_socket_equals_another_node_takes_the_declare_it_replaced_with_it() {
        let (mut model, handle) = model_with_sample();
        apply(&format!("{handle}.uv = vec2f(0.25, 0.75)"), &mut model, &[])
            .unwrap_or_else(|e| panic!("{e:?}"));
        let uv = model
            .add_node("uv", Point { x: 0.0, y: 0.0 })
            .expect("added");
        let handles = node_handles(model.project().root()).expect("handles");
        let source = handles.get(&uv).expect("a handle").clone();
        apply(&format!("{handle}.uv = {source}"), &mut model, &[])
            .unwrap_or_else(|e| panic!("{e:?}"));
        let (made, _) = declares(&model);
        assert!(made.is_empty(), "{made:?}");
        let root = model.project().root();
        let sample = root
            .nodes()
            .iter()
            .find(|n| n.node_type == "sample-texture")
            .expect("the node");
        assert!(
            root.edges_into(&sample.id)
                .any(|e| e.target_handle == "uv" && e.source == uv)
        );
    }

    #[test]
    fn a_declare_a_person_named_stays_when_the_input_is_set_again() {
        let (mut model, handle) = model_with_sample();
        let named = model
            .add_node("declare", Point { x: 0.0, y: 0.0 })
            .expect("added");
        model.update_node_data(&named, |data| {
            data.types
                .insert("declare".to_owned(), shader_graph::types::WgslType::Vec2f);
            data.values.insert("x".to_owned(), 0.1.into());
            data.values.insert("y".to_owned(), 0.2.into());
            data.name = Some("mine".to_owned());
        });
        let sample = model
            .project()
            .root()
            .nodes()
            .iter()
            .find(|n| n.node_type == "sample-texture")
            .expect("the node")
            .id
            .clone();
        assert!(model.connect(shader_graph::graph::Connection::new(
            named.clone(),
            "value".to_owned(),
            sample.clone(),
            "uv".to_owned()
        )));
        let kept = |model: &GraphModel| {
            let root = model.project().root();
            let node = root.node(&named).expect("the named Declare stays");
            assert_eq!(node.data.name.as_deref(), Some("mine"));
            assert_eq!(declares(model).0.first(), Some(&(0.1, 0.2)), "unchanged");
            assert_eq!(root.edges_from(&named).count(), 0, "unlinked");
        };
        apply(&format!("{handle}.uv = vec2f(0.5, 0.25)"), &mut model, &[])
            .unwrap_or_else(|e| panic!("{e:?}"));
        kept(&model);
        assert!(declares(&model).0.contains(&(0.5, 0.25)));
        let uv = model
            .add_node("uv", Point { x: 0.0, y: 0.0 })
            .expect("added");
        let source = node_handles(model.project().root())
            .expect("handles")
            .get(&uv)
            .expect("a handle")
            .clone();
        apply(&format!("{handle}.uv = {source}"), &mut model, &[])
            .unwrap_or_else(|e| panic!("{e:?}"));
        kept(&model);
        assert_eq!(declares(&model).0.len(), 1, "the inline one went");
    }

    #[test]
    fn a_value_found_stored_on_a_falling_back_input_is_not_printed() {
        let (mut model, _) = model_with_sample();
        let sample = model
            .project()
            .root()
            .nodes()
            .iter()
            .find(|n| n.node_type == "sample-texture")
            .expect("the node")
            .id
            .clone();
        model.update_node_data(&sample, |data| {
            data.values.insert(
                "uv".to_owned(),
                shader_graph::types::InputValue::vector(&[0.375, 0.625]),
            );
        });
        let query: shader_graph::graph::queries::Query =
            serde_json::from_value(json!({ "kind": "documentAsText", "args": {} }))
                .expect("parses");
        let text = model.query(&query).expect("answers")["text"]
            .as_str()
            .expect("text")
            .to_owned();
        assert!(!text.contains("0.375"), "{text}");
    }
}

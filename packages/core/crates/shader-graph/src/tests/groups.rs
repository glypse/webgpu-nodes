use crate::graph::{GraphDocument, GraphModel, GraphNode, GroupRef, NODE_GROUP, Point};
use crate::library;
use crate::testing::TestGraph;

fn library_entry(id: &str) -> &'static library::LibraryEntry {
    library::entries()
        .iter()
        .find(|e| e.id == id)
        .expect("the library has the entry")
}

#[test]
fn cloning_a_locked_color_group_gives_an_editable_copy_without_its_wheel() {
    let entry = library_entry("std-color");
    let mut model = GraphModel::default();
    let node = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    let widget = |model: &GraphModel| {
        model
            .resolve_descriptor(model.node(&node).expect("node"))
            .widget
            .is_some()
    };
    assert!(widget(&model), "the library colour group draws its wheel");

    let copy = model.deep_clone_group(&node).expect("clones");
    assert!(!widget(&model), "a clone is an ordinary group");
    let definition = &model.project().definitions[&copy];
    assert!(!definition.locked);
    assert_eq!(
        definition.label.as_deref(),
        Some(format!("{} - Copy", entry.label).as_str())
    );
    assert_eq!(
        model.node(&node).and_then(|n| n.definition_ref()),
        Some(copy.as_str())
    );
    assert!(
        model
            .node(&node)
            .is_some_and(|n| n.group.as_ref().is_some_and(|g| !g.locked))
    );

    let source_ids: Vec<&str> = entry
        .definition()
        .nodes()
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert!(
        definition
            .nodes()
            .iter()
            .all(|n| !source_ids.contains(&n.id.as_str())),
        "node ids are fresh"
    );
    assert_eq!(
        model.project().definitions[&entry.reference]
            .label
            .as_deref(),
        Some(entry.label.as_str())
    );
}

#[test]
fn clones_keep_type_variables_and_number_their_copies() {
    let entry = library_entry("std-hash");
    let mut model = GraphModel::default();
    let node = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    let first = model.deep_clone_group(&node).expect("clones");
    let names = |key: &str| -> Vec<String> {
        model.project().definitions[key]
            .type_variables
            .iter()
            .map(|v| v.name.clone())
            .collect()
    };
    assert_eq!(names(&first), names(&entry.reference));
    assert!(!names(&first).is_empty(), "the hash group shares a type");

    let second_node = model
        .add_group_instance(&entry.reference, Point::new(100.0, 0.0))
        .expect("adds");
    let second = model.deep_clone_group(&second_node).expect("clones");
    let label = |key: &str| model.project().definitions[key].label.clone();
    assert_eq!(label(&first), Some(format!("{} - Copy", entry.label)));
    assert_eq!(label(&second), Some(format!("{} - Copy 2", entry.label)));
}

#[test]
fn a_group_nested_in_another_group_is_cloned_in_its_own_document() {
    let mut model = GraphModel::default();
    let outer = model.create_group(Point::default()).expect("creates");
    let outer_ref = model
        .node(&outer)
        .and_then(|n| n.definition_ref())
        .expect("a group")
        .to_owned();
    model.enter_group(&outer);
    let inner = model.create_group(Point::default()).expect("creates");
    model.exit_group();

    let copy = model
        .deep_clone_group(&inner)
        .expect("clones a group inside another group");
    let holder = &model.project().definitions[&outer_ref];
    assert_eq!(
        holder.node(&inner).and_then(|n| n.definition_ref()),
        Some(copy.as_str())
    );
}

fn definition_of(model: &GraphModel, node: &str) -> String {
    model
        .node(node)
        .and_then(|n| n.definition_ref())
        .expect("a group node")
        .to_owned()
}

#[test]
fn pruning_removes_groups_only_orphans_reach_too() {
    let mut model = GraphModel::default();
    let outer = model.create_group(Point::default()).expect("creates");
    let outer_ref = definition_of(&model, &outer);
    model.enter_group(&outer);
    let inner = model.create_group(Point::default()).expect("creates");
    let inner_ref = definition_of(&model, &inner);
    model.exit_group();
    let used = model.create_group(Point::new(400.0, 0.0)).expect("creates");
    let used_ref = definition_of(&model, &used);
    assert!(model.prunable_refs().is_empty());

    assert!(model.delete_nodes(std::slice::from_ref(&outer), &[]));
    let mut expected = vec![outer_ref.clone(), inner_ref.clone()];
    expected.sort();
    let mut listed = model.prunable_refs();
    listed.sort();
    assert_eq!(listed, expected);

    let groups = model.prunable_groups();
    let count = |reference: &str| {
        groups
            .iter()
            .find(|g| g.reference == reference)
            .map(|g| g.node_count)
    };
    assert_eq!(
        count(&outer_ref),
        Some(1),
        "the inner group node counts, the boundaries don't"
    );
    assert_eq!(count(&inner_ref), Some(0));

    let mut removed = model.prune_unused_definitions();
    removed.sort();
    assert_eq!(removed, expected);
    let kept: Vec<&String> = model.project().definitions.keys().collect();
    assert!(kept.contains(&&used_ref));
    assert!(!model.project().definitions.contains_key(&outer_ref));
    assert!(!model.project().definitions.contains_key(&inner_ref));
    assert!(model.prune_unused_definitions().is_empty());
}

#[test]
fn pruning_does_nothing_inside_a_locked_group() {
    let entry = library_entry("std-color");
    let mut model = GraphModel::default();
    let orphan = model.create_group(Point::default()).expect("creates");
    let orphan_ref = definition_of(&model, &orphan);
    model.delete_nodes(std::slice::from_ref(&orphan), &[]);

    let locked = model
        .add_group_instance(&entry.reference, Point::new(400.0, 0.0))
        .expect("adds");
    model.enter_group(&locked);
    assert!(model.is_locked());
    assert!(model.prunable_groups().is_empty());
    assert!(model.prune_unused_definitions().is_empty());
    model.exit_group();
    assert!(model.project().definitions.contains_key(&orphan_ref));
}

#[test]
fn a_node_on_a_superseded_library_version_is_outdated() {
    let entry = library_entry("std-aspect-uv");
    let (lib, old) = library::library_with_older_version(&entry.id);
    assert_eq!(
        library::newer_version_label_with(&lib, &old),
        Some(entry.label.clone())
    );
    assert_eq!(
        library::newer_version_label_with(&lib, &entry.reference),
        None
    );

    let mut model = GraphModel::default();
    let node = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    assert_eq!(model.outdated_library_label(&node), None);
    let user = model.create_group(Point::new(400.0, 0.0)).expect("creates");
    assert_eq!(model.outdated_library_label(&user), None);
}

#[test]
fn a_groups_fallback_inputs_follow_edits_to_its_definition() {
    use super::builders::{edge, instance, node, root_project};
    use crate::graph::GraphDocument;
    use crate::types::{GroupHandleDef, HandleType, NodeData, WgslType};

    let mut project = root_project(vec![instance("g", "def", NodeData::default())], &[]);
    let link = edge(("in", "a", "fallback", "value"));
    project.definitions.insert("def".to_owned(), {
        let mut document = GraphDocument::from_parts(
            vec![
                node("in", "group-input"),
                node("fallback", "fallback"),
                node("out", "group-output"),
            ],
            vec![link.clone()],
        );
        document.inputs = vec![GroupHandleDef::new(
            "a",
            "A",
            HandleType::Fixed(WgslType::F32),
        )];
        document
    });
    let mut model = GraphModel::new(project);
    let falls_back = |model: &GraphModel| {
        let group = model.node("g").expect("the group node");
        model
            .resolve_descriptor(group)
            .input("a")
            .is_some_and(|i| i.fallback)
    };
    assert!(falls_back(&model), "an input feeding a Fallback is one");

    model.edit(|p| {
        if let Some(def) = p.definitions.get_mut("def") {
            def.retain_edges(|_| false);
        }
    });
    assert!(
        !falls_back(&model),
        "the answer isn't remembered past an edit"
    );
}

#[test]
fn unsaved_changes_follow_edits_undo_and_saving() {
    let mut model = GraphModel::default();
    assert!(!model.has_unsaved_changes());
    let node = model.add_node("time", Point::default()).expect("adds");
    assert!(model.has_unsaved_changes());
    model.mark_saved();
    assert!(!model.has_unsaved_changes());
    model.delete_nodes(&[node], &[]);
    assert!(model.has_unsaved_changes());
    model.undo();
    assert!(
        !model.has_unsaved_changes(),
        "undoing back to the saved state is unsaved no more"
    );
    model.batched(|m| {
        m.add_node("time", Point::default());
        assert!(m.has_unsaved_changes(), "edits inside a batch count");
    });
}

#[test]
fn a_group_document_is_reached_through_the_group_node_leading_to_it() {
    use super::builders::{model_for, node};
    use crate::graph::ROOT_ID;

    let mut model = model_for(
        vec![node("a", "sin"), node("b", "sin")],
        &[("a", "result", "b", "e")],
    );
    model.group_selection(&["a".to_owned()]).expect("grouped");
    let group = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.is("node-group"))
        .expect("a group node");
    let (id, reference) = (
        group.id.clone(),
        group.definition_ref().expect("a definition").to_owned(),
    );

    assert_eq!(model.path_to_definition(&reference), Some(vec![id]));
    assert_eq!(model.path_to_definition(ROOT_ID), Some(Vec::new()));
    assert_eq!(model.path_to_definition("no-such-document"), None);
}

#[test]
fn a_group_label_must_be_free_of_node_types_library_entries_and_other_groups() {
    use crate::graph::GroupSide;
    let mut model = GraphModel::default();
    let first = model.create_group(Point::default()).expect("creates");
    let second = model.create_group(Point::default()).expect("creates");
    let first_ref = model
        .node(&first)
        .and_then(|n| n.definition_ref())
        .expect("ref")
        .to_owned();
    let second_ref = model
        .node(&second)
        .and_then(|n| n.definition_ref())
        .expect("ref")
        .to_owned();
    let other_label = model.project().definitions[&second_ref]
        .label
        .clone()
        .expect("labelled");
    let node_label = crate::nodes::registered("mul")
        .expect("a node")
        .label
        .clone();

    model.set_group_label(&first, &other_label);
    model.set_group_label(&first, &node_label);
    assert_ne!(
        model.project().definitions[&first_ref].label.as_deref(),
        Some(other_label.as_str())
    );
    assert_ne!(
        model.project().definitions[&first_ref].label.as_deref(),
        Some(node_label.as_str())
    );

    model.set_group_label(&first, "  Blur  ");
    assert_eq!(
        model.project().definitions[&first_ref].label.as_deref(),
        Some("Blur")
    );
    model.set_group_label(&first, "Blur");
    assert!(model.is_label_available("Blur", Some(&first_ref)));
    assert!(!model.is_label_available("Blur", Some(&second_ref)));
    let _ = GroupSide::Output;
}

#[test]
fn a_referenced_definition_is_not_deleted() {
    let mut model = GraphModel::default();
    let node = model.create_group(Point::default()).expect("creates");
    let reference = model
        .node(&node)
        .and_then(|n| n.definition_ref())
        .expect("ref")
        .to_owned();
    model.delete_definition(&reference);
    assert!(model.project().definitions.contains_key(&reference));

    model.delete_nodes(std::slice::from_ref(&node), &[]);
    model.delete_definition(&reference);
    assert!(!model.project().definitions.contains_key(&reference));
}

#[test]
fn retyping_a_group_input_drops_the_link_inside_its_definition() {
    use crate::graph::GroupSide;
    use crate::types::{HandleType, WgslType};
    let mut model = GraphModel::default();
    let node = model.create_group(Point::default()).expect("creates");
    let reference = model
        .node(&node)
        .and_then(|n| n.definition_ref())
        .expect("ref")
        .to_owned();
    let input = model.project().definitions[&reference].inputs[0].id.clone();
    assert_eq!(model.project().definitions[&reference].edges().len(), 1);
    // Fit is judged in the context the group is edited in, so enter it first.
    model.enter_group(&node);
    model.set_handle_type(
        &reference,
        GroupSide::Input,
        &input,
        HandleType::Fixed(WgslType::Vec4f),
    );
    model.exit_group();
    assert!(model.project().definitions[&reference].edges().is_empty());
}

#[test]
fn a_user_group_definition_is_replaced_in_place_and_keeps_its_instances() {
    let mut model = GraphModel::default();
    let node = model.create_group(Point::default()).expect("creates");
    let reference = model
        .node(&node)
        .and_then(|n| n.definition_ref())
        .expect("ref")
        .to_owned();
    let mut next = model.project().definitions[&reference].clone();
    next.label = Some("Replaced".to_owned());
    model.replace_definition(&reference, next);

    let doc = &model.project().definitions[&reference];
    assert_eq!(doc.label.as_deref(), Some("Replaced"));
    assert_eq!(
        model.node(&node).and_then(|n| n.definition_ref()),
        Some(reference.as_str())
    );
}

#[test]
fn a_definition_cannot_be_replaced_with_one_holding_itself() {
    let mut model = GraphModel::default();
    let node = model.create_group(Point::default()).expect("creates");
    let reference = model
        .node(&node)
        .and_then(|n| n.definition_ref())
        .expect("ref")
        .to_owned();
    let mut holder = GraphNode::new("inner", NODE_GROUP, Point::default());
    holder.group = Some(GroupRef {
        definition_ref: reference.clone(),
        locked: false,
    });
    let next = GraphDocument::from_parts(vec![holder], Vec::new());
    model.replace_definition(&reference, next);
    assert!(
        !model.project().definitions[&reference]
            .group_refs()
            .any(|r| r == reference)
    );
}

/// The pass texts of a Bokeh Blur into the output, with `input` set to `value`.
fn blur_passes(g: &mut TestGraph, blur: &str, input: &str, value: f64) -> Vec<String> {
    use crate::codegen::{ShaderOptions, plan_passes};
    use crate::types::InputValue;

    g.model
        .set_input_value(blur, input, Some(InputValue::from(value)));
    let plan = g
        .model
        .generate_with(&ShaderOptions {
            uniform_scopes: vec![library_entry("std-bokeh-blur").reference.clone()],
            ..ShaderOptions::default()
        })
        .expect("generates")
        .plan;
    plan_passes(&plan.passes)
        .iter()
        .map(|pass| pass.program.code().to_owned())
        .collect()
}

#[test]
fn a_pass_keeps_its_text_when_a_group_setting_it_does_not_read_changes() {
    use crate::graph::Connection;
    use crate::testing::TestGraph;

    let mut g = TestGraph::new();
    let blur = g
        .model
        .add_group_instance(&library_entry("std-bokeh-blur").reference, Point::default())
        .expect("adds");
    let out = g.output();
    assert!(
        g.model
            .connect(Connection::new(&blur, "color", &out, "color"))
    );

    // The depth type only matters to a depth map: a pass of a uniform blur doesn't read it.
    let before = blur_passes(&mut g, &blur, "depth_type", 0.0);
    let after = blur_passes(&mut g, &blur, "depth_type", 1.0);
    assert_eq!(before.len(), after.len());
    let same = before.iter().zip(&after).filter(|(a, b)| a == b).count();
    assert!(same > 0, "no pass is unchanged by the depth type");
    assert_eq!(
        blur_passes(&mut g, &blur, "depth_type", 0.0),
        before,
        "generating twice gives the same text"
    );
}

#[test]
fn group_functions_are_numbered_only_among_several_instances_of_one_group() {
    use crate::codegen::{GroupName, resolve_group_names};
    let name = |base: &str, family: &str| GroupName {
        base: base.to_owned(),
        family: family.to_owned(),
    };
    let names = resolve_group_names(&[
        name("group_a", "function a"),
        name("GroupOutputs_a", "struct a"),
        name("group_a", "function a"),
        name("group_b", "function b"),
    ]);
    assert_eq!(
        names,
        ["group_a_1", "GroupOutputs_a", "group_a_2", "group_b"]
    );
}

#[test]
fn group_placeholders_become_their_names() {
    use crate::codegen::{group_placeholder, replace_group_names};
    let code = format!(
        "let x = {}(1); {} y",
        group_placeholder(1),
        group_placeholder(0)
    );
    let names = ["first".to_owned(), "second".to_owned()];
    assert_eq!(
        replace_group_names(&code, &names),
        "let x = second(1); first y"
    );
}

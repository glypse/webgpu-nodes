use std::collections::BTreeMap;
use std::rc::Rc;

use super::builders::{Link, declare, edges, instance, node, root_project, valid_shader};
use crate::evaluate::evaluate;
use crate::graph::{GraphDocument, GraphModel, GraphProject, GroupSide};
use crate::types::{
    FLOAT_TYPES, GroupHandleDef, HandleType, NUMERIC_TYPES, NodeData, ResolvedNodeTypes,
    TypeVariable, WgslType, ZoneItem,
};

const GROUP: &str = "pairs";
const T: &str = "t-id";
const U: &str = "u-id";

fn variable(id: &str, name: &str, types: &[WgslType]) -> TypeVariable {
    TypeVariable {
        key: None,
        id: id.to_owned(),
        name: name.to_owned(),
        types: types.to_vec(),
    }
}

fn by(id: &str, label: &str, variable: &str) -> GroupHandleDef {
    GroupHandleDef::new(
        id,
        label,
        HandleType::Variable {
            variable: variable.to_owned(),
        },
    )
}

fn with_source(project: &mut GraphProject, id: &str, ty: WgslType, x: f64, link: Link) {
    let root = project.root_mut();
    root.add_node(declare(id, ty, &[("x", x), ("y", x + 1.0), ("z", x + 2.0)]));
    root.add_edges(edges(&[link]));
}

/// A group adding two `T`s and multiplying two `U`s: two independent pairs.
fn project(a: Option<WgslType>, c: Option<WgslType>) -> GraphProject {
    let mut project = root_project(
        vec![super::builders::instance("g", GROUP, NodeData::default())],
        &[("g", "sum", "out", "color")],
    );
    if let Some(ty) = a {
        with_source(&mut project, "sa", ty, 1.0, ("sa", "value", "g", "a"));
    }
    if let Some(ty) = c {
        with_source(&mut project, "sc", ty, 3.0, ("sc", "value", "g", "c"));
    }
    let def = {
        let mut document = GraphDocument::from_parts(
            vec![
                node("in", "group-input"),
                node("add", "add"),
                node("mul", "mul"),
                node("outs", "group-output"),
            ],
            edges(&[
                ("in", "a", "add", "operands"),
                ("in", "b", "add", "operands"),
                ("in", "c", "mul", "operands"),
                ("in", "d", "mul", "operands"),
                ("add", "result", "outs", "sum"),
                ("mul", "result", "outs", "product"),
            ]),
        );
        document.label = Some("Pairs".to_owned());
        document.type_variables = vec![
            variable(T, "T", FLOAT_TYPES),
            variable(U, "U", NUMERIC_TYPES),
        ];
        document.inputs = vec![
            by("a", "A", T),
            by("b", "B", T),
            by("c", "C", U),
            by("d", "D", U),
        ];
        document.defaults =
            BTreeMap::from([("b".to_owned(), 10.0.into()), ("d".to_owned(), 2.0.into())]);
        document.outputs = vec![by("sum", "Sum", T), by("product", "Product", U)];
        document
    };
    project.definitions.insert(GROUP.to_owned(), def);
    project.reindex();
    project
}

fn bindings_of(model: &GraphModel) -> BTreeMap<String, WgslType> {
    model
        .variable_choices("g")
        .into_iter()
        .map(|c| (c.variable.name, c.ty))
        .collect()
}

fn named(entries: &[(&str, WgslType)]) -> BTreeMap<String, WgslType> {
    entries.iter().map(|(k, t)| ((*k).to_owned(), *t)).collect()
}

#[test]
fn each_variable_is_decided_from_its_own_sockets_links() {
    let model = GraphModel::new(project(Some(WgslType::Vec3f), Some(WgslType::I32)));
    assert_eq!(
        bindings_of(&model),
        named(&[("T", WgslType::Vec3f), ("U", WgslType::I32)])
    );
    assert_eq!(model.resolve_input_type("g", "b"), WgslType::Vec3f);
    assert_eq!(model.resolve_input_type("g", "d"), WgslType::I32);
    assert_eq!(
        model.resolve_output_handle_type("g", "sum"),
        WgslType::Vec3f
    );
    assert_eq!(
        model.resolve_output_handle_type("g", "product"),
        WgslType::I32
    );
}

#[test]
fn variables_take_their_first_type_with_nothing_linked() {
    let model = GraphModel::new(project(None, None));
    assert_eq!(
        bindings_of(&model),
        named(&[("T", WgslType::F32), ("U", WgslType::F32)])
    );
    let choices = model.variable_choices("g");
    assert!(choices[0].inferable);
    assert_eq!(choices[1].forced, None);
}

#[test]
fn a_variable_can_be_forced_on_the_group_node_keeping_what_links_infer_apart() {
    let mut model = GraphModel::new(project(Some(WgslType::Vec2f), None));
    model.set_variable_type("g", U, Some(WgslType::Vec4i));
    assert_eq!(
        bindings_of(&model),
        named(&[("T", WgslType::Vec2f), ("U", WgslType::Vec4i)])
    );
    let u = model
        .variable_choices("g")
        .into_iter()
        .find(|c| c.variable.id == U)
        .expect("U");
    assert_eq!(
        (u.forced, u.inferred),
        (Some(WgslType::Vec4i), WgslType::F32)
    );
    model.set_variable_type("g", U, None);
    assert_eq!(bindings_of(&model)["U"], WgslType::F32);
}

#[test]
fn each_group_node_is_computed_with_its_own_types() {
    let model = GraphModel::new(project(Some(WgslType::Vec3f), Some(WgslType::I32)));
    assert_eq!(
        evaluate(&model, "g", "sum").expect("evaluates"),
        [11.0, 12.0, 13.0]
    );
    assert_eq!(evaluate(&model, "g", "product").expect("evaluates"), [6.0]);
    let code = valid_shader(&model);
    assert!(code.contains("fn group_h_pairs("), "{code}");
    assert!(code.contains("struct GroupOutputs_h_pairs {"), "{code}");
}

#[test]
fn one_function_is_emitted_per_combination_of_types() {
    let mut base = project(Some(WgslType::Vec3f), None);
    let mut copy = base.root().node("g").cloned().expect("group node");
    copy.id = "h".to_owned();
    base.root_mut().add_node(copy);
    base.root_mut()
        .add_edges(edges(&[("h", "sum", "out", "color")]));
    base.reindex();
    let code = valid_shader(&GraphModel::new(base));
    // The first copy's output is read nowhere, so its function is left out: the second one stays.
    assert!(code.contains("fn group_h_pairs_2("), "{code}");
    assert!(!code.contains("fn group_h_pairs_1("), "{code}");
    assert!(code.contains("struct GroupOutputs_h_pairs_2 {"), "{code}");
}

#[test]
fn a_groups_inside_shows_the_types_of_the_group_node_it_was_entered_through() {
    let mut model = GraphModel::new(project(Some(WgslType::Vec3f), None));
    assert_eq!(
        model.resolve_output_handle_type("add", "result"),
        WgslType::F32
    );
    model.enter_group("g");
    assert_eq!(
        model.resolve_output_handle_type("add", "result"),
        WgslType::Vec3f
    );
    assert_eq!(model.resolve_output_handle_type("in", "a"), WgslType::Vec3f);
    model.exit_group();
    assert_eq!(
        model.resolve_output_handle_type("add", "result"),
        WgslType::F32
    );
}

#[test]
fn removed_variables_fix_their_sockets_to_their_first_type() {
    let mut model = GraphModel::new(project(Some(WgslType::Vec3f), None));
    model.remove_type_variable(GROUP, T);
    let handle = model
        .project()
        .document(GROUP)
        .and_then(|d| d.inputs.iter().find(|h| h.id == "a").cloned());
    assert_eq!(handle.map(|h| h.ty), Some(HandleType::Fixed(WgslType::F32)));
    let names: Vec<String> = model
        .variable_choices("g")
        .into_iter()
        .map(|c| c.variable.name)
        .collect();
    assert_eq!(names, ["U"]);
}

#[test]
fn a_narrower_set_drops_forced_types_and_links_it_no_longer_allows() {
    let mut model = GraphModel::new(project(None, Some(WgslType::Vec3i)));
    model.set_variable_type("g", U, Some(WgslType::Vec3i));
    model.set_type_variable(GROUP, U, None, Some(&[WgslType::F32]));
    assert_eq!(
        model
            .root()
            .node("g")
            .and_then(|n| n.data.types.get(U).copied()),
        None
    );
    assert!(!model.root().edges().iter().any(|e| e.source == "sc"));
    assert_eq!(bindings_of(&model)["U"], WgslType::F32);
}

#[test]
fn variables_survive_saving_and_loading() {
    let model = GraphModel::new(project(Some(WgslType::Vec2f), None));
    let loaded =
        GraphModel::new(GraphProject::from_json(&model.project().to_json()).expect("loads"));
    assert_eq!(
        bindings_of(&loaded),
        named(&[("T", WgslType::Vec2f), ("U", WgslType::F32)])
    );
}

#[test]
fn new_variables_are_named_after_the_next_free_letter() {
    let mut model = GraphModel::new(project(None, None));
    assert_eq!(
        model
            .add_type_variable(GROUP, FLOAT_TYPES)
            .map(|v| v.name)
            .as_deref(),
        Some("V")
    );
}

fn infer(model: &mut GraphModel) {
    model.set_handle_type(GROUP, GroupSide::Output, "sum", HandleType::Inferred);
}

#[test]
fn inferred_outputs_carry_whatever_reaches_them_inside_per_group_node() {
    let mut model = GraphModel::new(project(Some(WgslType::Vec3f), None));
    infer(&mut model);
    assert_eq!(
        model.resolve_output_handle_type("g", "sum"),
        WgslType::Vec3f
    );
    let code = valid_shader(&model);
    assert!(code.contains("struct GroupOutputs_h_pairs {"), "{code}");
}

#[test]
fn inferred_outputs_follow_edits_inside_the_group() {
    let mut model = GraphModel::new(project(Some(WgslType::Vec2f), None));
    infer(&mut model);
    model.enter_group("g");
    model.set_node_type("add", Some(WgslType::Vec4f));
    model.exit_group();
    assert_eq!(
        model.resolve_output_handle_type("g", "sum"),
        WgslType::Vec4f
    );
}

#[test]
fn inferred_types_are_only_for_outputs() {
    let mut model = GraphModel::new(project(None, None));
    model.set_handle_type(GROUP, GroupSide::Input, "a", HandleType::Inferred);
    let handle = model
        .project()
        .document(GROUP)
        .and_then(|d| d.inputs.iter().find(|h| h.id == "a").cloned());
    assert_eq!(
        handle.map(|h| h.ty),
        Some(HandleType::Variable {
            variable: T.to_owned()
        })
    );
}

const ZONED: &str = "zoned";

/// A group whose zone adds A to an item, starting at A, twice: 3 x A, as wide as A.
fn zoned(source: WgslType) -> GraphProject {
    let mut project = root_project(
        vec![
            instance("g", ZONED, NodeData::default()),
            declare("sa", source, &[("x", 1.0), ("y", 2.0), ("z", 3.0)]),
        ],
        &[("sa", "value", "g", "a"), ("g", "sum", "out", "color")],
    );
    let mut repeat_input = node("ri", "repeat-input");
    repeat_input.data.paired_output = Some("ro".to_owned());
    repeat_input.data.values = super::builders::values(&[("iterations", 2.0)]);
    let mut repeat_output = node("ro", "repeat-output");
    repeat_output.data.items = Some(vec![ZoneItem::new(
        "acc",
        "Acc",
        HandleType::Variable {
            variable: T.to_owned(),
        },
    )]);
    let def = {
        let mut document = GraphDocument::from_parts(
            vec![
                node("in", "group-input"),
                repeat_input,
                node("add", "add"),
                repeat_output,
                node("outs", "group-output"),
            ],
            edges(&[
                ("in", "a", "ri", "acc"),
                ("ri", "acc", "add", "operands"),
                ("in", "a", "add", "operands"),
                ("add", "result", "ro", "acc"),
                ("ro", "acc", "outs", "sum"),
            ]),
        );
        document.label = Some("Zoned".to_owned());
        document.type_variables = vec![variable(T, "T", FLOAT_TYPES)];
        document.inputs = vec![by("a", "A", T)];
        document.outputs = vec![by("sum", "Sum", T)];
        document
    };
    project.definitions.insert(ZONED.to_owned(), def);
    project.reindex();
    project
}

#[test]
fn zone_items_carry_the_type_their_variable_takes_for_each_group_node() {
    let mut model = GraphModel::new(zoned(WgslType::Vec3f));
    assert_eq!(
        evaluate(&model, "g", "sum").expect("evaluates"),
        [3.0, 6.0, 9.0]
    );
    model.enter_group("g");
    assert_eq!(
        model.resolve_output_handle_type("ri", "acc"),
        WgslType::Vec3f
    );
    assert_eq!(
        model.resolve_output_handle_type("ro", "acc"),
        WgslType::Vec3f
    );
    let code = super::builders::shader(&model);
    assert!(code.contains(": vec3f = "), "{code}");
    crate::testing::validate_wgsl(&code);
}

#[test]
fn zone_items_are_fixed_to_their_variables_first_type_when_its_removed() {
    let mut model = GraphModel::new(zoned(WgslType::Vec2f));
    model.remove_type_variable(ZONED, T);
    let ty = model.project().document(ZONED).and_then(|d| {
        d.node("ro")?
            .data
            .items
            .as_ref()?
            .first()
            .map(|i| i.ty.clone())
    });
    assert_eq!(ty, Some(HandleType::Fixed(WgslType::F32)));
    let _: Vec<Link> = Vec::new();
    let _ = edges;
}

/// Every root node's types, then every node inside the group's types, as seen inside it.
fn every_node_type(model: &mut GraphModel) -> Vec<(String, Rc<ResolvedNodeTypes>)> {
    let root_ids: Vec<String> = model.root().nodes().iter().map(|n| n.id.clone()).collect();
    let mut types: Vec<(String, Rc<ResolvedNodeTypes>)> = root_ids
        .into_iter()
        .map(|id| {
            let resolved = model.types_of(&id, None).expect("a root node");
            (id, resolved)
        })
        .collect();
    model.enter_group("g");
    let inside: Vec<String> = model.project().definitions[GROUP]
        .nodes()
        .iter()
        .map(|n| n.id.clone())
        .collect();
    for id in inside {
        let resolved = model.types_of(&id, None).expect("a node inside the group");
        types.push((id, resolved));
    }
    model.exit_group();
    types
}

#[test]
fn replacing_the_root_leaves_every_node_with_the_types_of_a_fresh_model() {
    let mut model = GraphModel::new(project(Some(WgslType::Vec3f), Some(WgslType::I32)));
    every_node_type(&mut model);
    let replacement = project(Some(WgslType::I32), Some(WgslType::I32))
        .root()
        .clone();
    model.replace_root_for_types(replacement);
    let mut fresh = GraphModel::new(project(Some(WgslType::I32), Some(WgslType::I32)));
    assert_eq!(every_node_type(&mut model), every_node_type(&mut fresh));
}

#[test]
fn editing_the_root_for_types_forgets_what_a_new_link_reaches_and_no_more() {
    let nodes = || {
        vec![
            declare("a", WgslType::F32, &[("x", 1.0)]),
            declare("b", WgslType::Vec3f, &[("x", 1.0), ("y", 2.0), ("z", 3.0)]),
            node("sum", "add"),
            node("twice", "mul"),
        ]
    };
    let linked: &[Link] = &[
        ("sum", "result", "twice", "operands"),
        ("b", "value", "sum", "operands"),
    ];
    let mut model = GraphModel::new(root_project(nodes(), &linked[..1]));
    assert_eq!(
        model.resolve_output_handle_type("twice", "result"),
        WgslType::F32
    );
    let b_before = model.types_of("b", None).expect("b");
    model.edit_root_for_types(|root| {
        root.add_edges(edges(&linked[1..]));
    });
    let fresh = GraphModel::new(root_project(nodes(), linked));
    for id in ["a", "b", "sum", "twice"] {
        assert_eq!(
            model.types_of(id, None),
            fresh.types_of(id, None),
            "the types of {id}"
        );
    }
    assert_eq!(
        model.resolve_output_handle_type("twice", "result"),
        WgslType::Vec3f
    );
    // A link out of a node leaves its own types, and so its cached answer, alone.
    assert!(Rc::ptr_eq(
        &b_before,
        &model.types_of("b", None).expect("b")
    ));
}

#[test]
fn library_groups_have_the_same_types_whether_a_project_shares_their_output_types_or_works_them_out()
 {
    use crate::graph::{GraphNode, GroupRef, NODE_GROUP, Point};
    use crate::types::{TypeBindings, TypeResolver};

    let model = GraphModel::new(GraphProject::default());
    // The same definitions, as documents of the project's own: no one else holds them,
    // so nothing is kept for them between projects.
    let mut own = model.project().clone();
    let keys: Vec<String> = own.definitions.keys().cloned().collect();
    for key in keys {
        if let Some(document) = own.definitions.get(&key).cloned() {
            own.definitions.insert(key, document);
        }
    }
    own.reindex();
    let mut compared = 0;
    for entry in crate::library::entries() {
        let mut probe = GraphNode::new("probe", NODE_GROUP, Point::default());
        probe.group = Some(GroupRef {
            definition_ref: entry.reference.clone(),
            locked: true,
        });
        let types_of = |resolved: &ResolvedNodeTypes| {
            (
                resolved.input_types.clone(),
                resolved
                    .resolved_outputs
                    .iter()
                    .map(|o| (o.id.clone(), o.ty))
                    .collect::<Vec<_>>(),
            )
        };
        let worked_out = types_of(&TypeResolver::new().resolve_with(
            &own,
            &probe,
            &probe.data,
            &TypeBindings::new(),
        ));
        for _ in 0..2 {
            let shared = types_of(&model.resolver().resolve_probe(model.project(), &probe));
            assert_eq!(shared, worked_out, "the types of {}", entry.reference);
        }
        compared += 1;
    }
    assert!(compared > 100);
}

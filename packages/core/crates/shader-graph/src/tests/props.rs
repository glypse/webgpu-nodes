//! The root interface's rules and the props schema built from it.

use crate::codegen::ShaderOptions;
use crate::graph::{Connection, GROUP_INPUT, GraphModel, GroupSide, Point, ROOT_ID};
use crate::props::{Prop, PropBinding, PropType};
use crate::types::{ColorDisplay, EnumVariant, HandleType, InputValue, WgslType, toggle_variants};

fn root_options() -> ShaderOptions {
    ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: false,
    }
}

fn root_group_input(model: &GraphModel) -> String {
    let inputs: Vec<_> = model
        .root()
        .nodes()
        .iter()
        .filter(|n| n.is(GROUP_INPUT))
        .map(|n| n.id.clone())
        .collect();
    assert_eq!(inputs.len(), 1, "the root has one Group Input node");
    inputs[0].clone()
}

/// Draws `node`'s `handle` through a frag output, so the plan reads it.
fn draw(model: &mut GraphModel, node: &str, handle: &str) {
    let out = model
        .add_node("frag-output", Point::default())
        .expect("added");
    assert!(model.connect(Connection::new(node, handle, &out, "color")));
}

fn prop<'a>(props: &'a [Prop], name: &str) -> &'a Prop {
    props
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no prop {name}"))
}

/// A root with one f32 input, linked into a `sin` node's `e`.
fn linked_scalar(default: Option<f64>) -> (GraphModel, String, String) {
    let mut model = GraphModel::default();
    let handle = model
        .add_handle(ROOT_ID, GroupSide::Input, WgslType::F32.into(), None, None)
        .expect("added");
    model.set_handle_default(ROOT_ID, &handle.id, default.map(InputValue::from));
    let sin = model.add_node("sin", Point::default()).expect("added");
    let input = root_group_input(&model);
    assert!(model.connect(Connection::new(&input, &handle.id, &sin, "e")));
    draw(&mut model, &sin, "result");
    (model, handle.id, input)
}

#[test]
fn the_root_takes_fixed_inputs_and_no_outputs() {
    let mut model = GraphModel::default();
    assert!(
        model
            .add_handle(ROOT_ID, GroupSide::Output, WgslType::F32.into(), None, None)
            .is_none(),
        "the root's output node draws the frame, so it has no outputs"
    );
    assert!(
        model
            .add_handle(
                ROOT_ID,
                GroupSide::Input,
                WgslType::Texture.into(),
                None,
                None
            )
            .is_none(),
        "texture inputs need a texture source the root doesn't have"
    );
    assert!(
        model
            .add_handle(
                ROOT_ID,
                GroupSide::Input,
                HandleType::Variable {
                    variable: "T".to_owned()
                },
                None,
                None,
            )
            .is_none(),
        "the root has no instances to decide a type variable"
    );
    model
        .add_handle(ROOT_ID, GroupSide::Input, WgslType::F32.into(), None, None)
        .expect("a fixed input is added");
    model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::Vec3f.into(),
            None,
            None,
        )
        .expect("a second input is added");
    assert_eq!(
        model
            .root()
            .nodes()
            .iter()
            .filter(|n| n.is(GROUP_INPUT))
            .count(),
        1,
        "the first input creates the root's Group Input node, the second reuses it"
    );
    assert_eq!(model.root().inputs.len(), 2);
}

#[test]
fn the_root_interface_takes_a_label_range_and_default() {
    let mut model = GraphModel::default();
    let handle = model
        .add_handle(ROOT_ID, GroupSide::Input, WgslType::F32.into(), None, None)
        .expect("added");
    assert!(model.set_handle_label(ROOT_ID, GroupSide::Input, &handle.id, "Gain"));
    model.set_handle_range(ROOT_ID, &handle.id, Some(0.0), Some(4.0));
    model.set_handle_default(ROOT_ID, &handle.id, Some(InputValue::from(1.5)));
    let stored = &model.root().inputs[0];
    assert_eq!(stored.label, "Gain");
    assert_eq!((stored.min, stored.max), (Some(0.0), Some(4.0)));
    assert_eq!(
        model.root().defaults.get(&handle.id),
        Some(&InputValue::from(1.5))
    );
    assert!(model.undo(), "the interface edits are in the history");
}

#[test]
fn an_unlinked_root_input_is_a_uniform_its_default_writes() {
    let (mut model, handle, _) = linked_scalar(Some(2.0));
    let plan = model.render_plan(&root_options()).expect("plans");
    let (name, _) = plan
        .plan
        .uniform_inputs_text()
        .into_iter()
        .find(|(_, input)| *input.input == *handle)
        .expect("the input is read as a uniform");
    let uniforms = plan
        .plan
        .uniforms_text()
        .into_iter()
        .find(|(n, _)| *n == name);
    assert_eq!(uniforms.map(|(_, v)| v.values.clone()), Some(vec![2.0]));

    model.set_handle_default(ROOT_ID, &handle, Some(InputValue::from(3.0)));
    let plan = model.render_plan(&root_options()).expect("plans");
    let changes = plan.uniform_changes(model.project());
    assert_eq!(changes.len(), 1, "only the uniform changes");
    assert_eq!(changes[0].0, name);
    assert_eq!(changes[0].1.values, vec![3.0]);
}

#[test]
fn an_enum_root_input_is_compiled_in_as_its_default() {
    let mut model = GraphModel::default();
    let handle = model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::U32.into(),
            Some(vec![
                EnumVariant::new(0, "Solid"),
                EnumVariant::new(1, "Stripes"),
            ]),
            None,
        )
        .expect("added");
    model.set_handle_label(ROOT_ID, GroupSide::Input, &handle.id, "Mode");
    model.set_handle_default(ROOT_ID, &handle.id, Some(InputValue::from(1)));
    let sin = model.add_node("sin", Point::default()).expect("added");
    let input = root_group_input(&model);
    assert!(model.connect(Connection::new(&input, &handle.id, &sin, "e")));
    let plan = model.render_plan(&root_options()).expect("plans");
    assert!(
        plan.plan
            .uniform_inputs
            .iter()
            .all(|(_, input)| *input.input != *handle.id),
        "an enum is never a uniform"
    );
    let props = model.props().expect("props");
    let mode = prop(&props.props, "mode");
    assert_eq!(mode.binding, PropBinding::Compiled);
    assert_eq!(mode.default, serde_json::json!("Stripes"));
}

#[test]
fn props_name_scalars_and_vectors_with_attributes_and_ranges() {
    let mut model = GraphModel::default();
    let gain = model
        .add_handle(ROOT_ID, GroupSide::Input, WgslType::F32.into(), None, None)
        .expect("added");
    model.set_handle_label(ROOT_ID, GroupSide::Input, &gain.id, "Gain (dB)");
    model.set_handle_range(ROOT_ID, &gain.id, Some(0.0), Some(4.0));
    model.set_handle_default(ROOT_ID, &gain.id, Some(InputValue::from(1.5)));
    let tint = model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::Vec3f.into(),
            None,
            None,
        )
        .expect("added");
    model.set_handle_label(ROOT_ID, GroupSide::Input, &tint.id, "Tint");
    model.set_handle_display(ROOT_ID, &tint.id, Some(ColorDisplay::Swatch));
    model.set_handle_default(
        ROOT_ID,
        &tint.id,
        Some(InputValue::vector(&[1.0, 0.5, 0.25])),
    );
    let props = model.props().expect("props").props;
    let gain_prop = prop(&props, "gainDb");
    assert_eq!(gain_prop.label, "Gain (dB)");
    assert_eq!(gain_prop.attribute.as_deref(), Some("gain-db"));
    assert_eq!(gain_prop.min, Some(0.0));
    assert_eq!(gain_prop.max, Some(4.0));
    assert_eq!(gain_prop.default, serde_json::json!(1.5));
    let PropType::Value { ty } = &gain_prop.ty else {
        panic!("a scalar")
    };
    assert_eq!(ty, "f32");

    let tint_prop = prop(&props, "tint");
    assert_eq!(
        tint_prop.attribute, None,
        "vectors aren't reflected to attributes"
    );
    assert_eq!(tint_prop.default, serde_json::json!([1.0, 0.5, 0.25]));
    assert!(matches!(&tint_prop.ty, PropType::Colour { ty } if ty == "vec3f"));
}

#[test]
fn enum_and_checkbox_props_carry_their_variants_and_compiled_values() {
    let mut model = GraphModel::default();
    let mode = model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::U32.into(),
            Some(vec![
                EnumVariant::new(0, "Solid"),
                EnumVariant::new(3, "Stripes"),
            ]),
            None,
        )
        .expect("added");
    model.set_handle_label(ROOT_ID, GroupSide::Input, &mode.id, "Mode");
    model.set_handle_default(ROOT_ID, &mode.id, Some(InputValue::from(3)));
    let checkbox = model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::Bool.into(),
            Some(toggle_variants()),
            None,
        )
        .expect("added");
    model.set_handle_label(ROOT_ID, GroupSide::Input, &checkbox.id, "Invert");
    let props = model.props().expect("props").props;
    let mode_prop = prop(&props, "mode");
    let PropType::Enum { variants } = &mode_prop.ty else {
        panic!("an enum")
    };
    let names: Vec<(&str, i64)> = variants
        .iter()
        .map(|v| (v.name.as_str(), v.value))
        .collect();
    assert_eq!(names, [("Solid", 0), ("Stripes", 3)]);
    assert_eq!(mode_prop.default, serde_json::json!("Stripes"));
    assert_eq!(mode_prop.binding, PropBinding::Compiled);
    assert_eq!(mode_prop.attribute, None);

    let invert = prop(&props, "invert");
    assert!(matches!(&invert.ty, PropType::Value { ty } if ty == "bool"));
    assert_eq!(invert.default, serde_json::json!(false));
    assert_eq!(invert.binding, PropBinding::Compiled);
}

#[test]
fn prop_names_are_camel_case_unique_and_avoid_the_playback_members() {
    let mut model = GraphModel::default();
    let labels = [
        "Time",
        "play",
        "Speed",
        "SPEED",
        "2nd level",
        "!!!",
        "Playing now",
        "Pixel ratio",
        "Max pixels",
        "Touch",
        "Drawn with",
    ];
    for label in labels {
        let handle = model
            .add_handle(ROOT_ID, GroupSide::Input, WgslType::F32.into(), None, None)
            .expect("added");
        assert!(model.set_handle_label(ROOT_ID, GroupSide::Input, &handle.id, label));
    }
    let names: Vec<String> = model
        .props()
        .expect("props")
        .props
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(
        names,
        [
            "time2",
            "play2",
            "speed",
            "speed2",
            "input2ndLevel",
            "input",
            "playingNow",
            "pixelRatio2",
            "maxPixels2",
            "touch2",
            "drawnWith2",
        ]
    );
}

#[test]
fn an_unread_root_input_is_unused_and_a_read_one_is_a_uniform_of_its_components() {
    let mut model = GraphModel::default();
    let tint = model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::Vec3f.into(),
            None,
            None,
        )
        .expect("added");
    model.set_handle_label(ROOT_ID, GroupSide::Input, &tint.id, "Tint");
    let props = model.props().expect("props").props;
    assert_eq!(prop(&props, "tint").binding, PropBinding::Unused);

    let sin = model.add_node("sin", Point::default()).expect("added");
    let input = root_group_input(&model);
    model.connect(Connection::new(&input, &tint.id, &sin, "e"));
    draw(&mut model, &sin, "result");
    let props = model.props().expect("props").props;
    let PropBinding::Uniform { name, components } = &prop(&props, "tint").binding else {
        panic!("a uniform")
    };
    assert_eq!(*components, 3);
    let plan = model.render_plan(&root_options()).expect("plans");
    assert!(
        plan.plan
            .uniform_inputs_text()
            .iter()
            .any(|(n, _)| n == name)
    );
}

#[test]
fn the_props_follow_the_interface_as_it_is_edited() {
    let (mut model, handle, _) = linked_scalar(None);
    let before = model.props().expect("props");
    assert_eq!(before.props.len(), 1);
    model.remove_handle(ROOT_ID, GroupSide::Input, &handle);
    assert!(model.props().expect("props").props.is_empty());
}

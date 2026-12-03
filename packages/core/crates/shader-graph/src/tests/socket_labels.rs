//! The labels a node's sockets show: a group's sides and instances follow their
//! definition's interface, and a zone's items follow the zone.

use crate::graph::{GROUP_INPUT, GraphModel, GroupSide, Point};
use crate::library;
use crate::types::NodeInputDef;
use crate::zones::ZoneKind;

fn input_label(inputs: &[NodeInputDef], id: &str) -> Option<String> {
    inputs.iter().find(|i| i.id == id).map(|i| i.label.clone())
}

#[test]
fn group_sides_and_instances_show_the_renamed_interface() {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has the colour group");
    let mut model = GraphModel::default();
    let instance = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    let copy = model.deep_clone_group(&instance).expect("clones");
    let handle = model.project().document(&copy).expect("the copy").inputs[0]
        .id
        .clone();
    assert!(model.set_handle_label(&copy, GroupSide::Input, &handle, "Renamed"));

    let shown = model.resolve_node_inputs(&instance);
    assert_eq!(input_label(&shown, &handle).as_deref(), Some("Renamed"));

    let path = vec![instance.clone()];
    let group_input = model
        .project()
        .document(&copy)
        .expect("the copy")
        .nodes()
        .iter()
        .find(|n| n.node_type == GROUP_INPUT)
        .expect("the copy has a Group Input")
        .id
        .clone();
    let sides = model.resolve_node_outputs_at(&group_input, &path);
    assert_eq!(
        sides
            .iter()
            .find(|o| o.id == handle)
            .map(|o| o.label.clone())
            .as_deref(),
        Some("Renamed")
    );
}

#[test]
fn zone_items_show_the_renamed_label() {
    let mut model = GraphModel::default();
    let zone = model
        .create_zone(ZoneKind::Repeat, Point::default())
        .expect("zone created");
    let item = model.zone_items_of(&zone)[0].id.clone();
    assert!(model.rename_zone_item(&zone, &item, "Count"));

    let zone_inputs = model.resolve_node_inputs(&zone);
    assert_eq!(input_label(&zone_inputs, &item).as_deref(), Some("Count"));
    let zone_outputs = model.resolve_node_outputs(&zone);
    assert_eq!(
        zone_outputs
            .iter()
            .find(|o| o.id == item)
            .map(|o| o.label.as_str()),
        Some("Count")
    );
}

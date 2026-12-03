//! Which graph area commands act on: a scenario over two graph areas.

use serde_json::{Value, json};

use crate::graph::{GraphModel, Point};
use crate::library;

fn screen() -> Value {
    let rect = json!({ "left": 0.0, "top": 0.0, "right": 0.5, "bottom": 1.0 });
    json!({
        "areas": [
            { "id": "left", "rect": rect, "editor": { "type": "graph", "path": [] } },
            { "id": "right", "rect": rect, "editor": { "type": "graph", "path": [] } },
        ],
    })
}

fn area_path(model: &GraphModel, id: &str) -> Vec<String> {
    let areas = model
        .project()
        .layout
        .as_ref()
        .and_then(|layout| layout["areas"].as_array())
        .expect("the screen has areas");
    let area = areas
        .iter()
        .find(|a| a["id"] == id)
        .expect("the area is there");
    serde_json::from_value(area["editor"]["path"].clone()).expect("a path")
}

#[test]
fn commands_act_on_the_graph_area_made_active() {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has the colour group");
    let mut model = GraphModel::default();
    let group = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    model.set_screen(screen());
    assert_eq!(model.active_area_id(), Some("left"));

    let apply = |model: &mut GraphModel, command: Value| {
        let command: crate::graph::Command = serde_json::from_value(command).expect("a command");
        model.apply(&command).expect("applies")
    };

    let made = apply(
        &mut model,
        json!({ "kind": "setActiveArea", "args": { "id": "right" } }),
    );
    assert_eq!(made.patch.active_area, Some(Some("right".to_owned())));
    assert_eq!(made.patch.history, None, "choosing an area is no undo step");
    assert_eq!(model.active_area_id(), Some("right"));

    apply(
        &mut model,
        json!({ "kind": "jumpToPath", "args": { "path": [group] } }),
    );
    assert_eq!(model.path, vec![group.clone()]);
    assert_eq!(area_path(&model, "right"), vec![group.clone()]);
    assert_eq!(area_path(&model, "left"), Vec::<String>::new());

    let back = apply(
        &mut model,
        json!({ "kind": "setActiveArea", "args": { "id": "left" } }),
    );
    assert_eq!(back.patch.path, Some(Vec::new()));
    assert!(model.path.is_empty());

    apply(
        &mut model,
        json!({ "kind": "setActiveArea", "args": { "id": "right" } }),
    );
    assert_eq!(
        model.path,
        vec![group.clone()],
        "the navigation follows the area"
    );

    let unknown = apply(
        &mut model,
        json!({ "kind": "setActiveArea", "args": { "id": "missing" } }),
    );
    assert_eq!(unknown.patch.active_area, None);
    assert_eq!(model.active_area_id(), Some("right"));

    apply(
        &mut model,
        json!({ "kind": "setActiveArea", "args": { "id": null } }),
    );
    assert_eq!(
        model.active_area_id(),
        Some("left"),
        "without a choice, the first graph area is the one"
    );
}

#[test]
fn a_project_without_a_saved_screen_has_a_graph_area_to_enter_groups_in() {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has the colour group");
    let mut model = GraphModel::default();
    let group = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");

    model
        .apply(&crate::graph::Command::EnterGroup {
            group_node_id: group.clone(),
        })
        .expect("applies");

    assert_eq!(model.path, vec![group.clone()]);
    assert_eq!(area_path(&model, "graph"), vec![group]);
}

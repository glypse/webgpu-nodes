//! A project that reads live values, through the player: the plan lists them, and a project that
//! reads none lists none.

use std::fs;
use std::path::Path;

use player_core::player::Player;
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::{GraphModel, GraphProject};

fn player_of(fixture: &str) -> Player {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures/gpu")
        .join(fixture)
        .join("project.json");
    let json = fs::read_to_string(&path).expect("the fixture");
    let project = GraphProject::from_json(&json).expect("the project loads");
    let plan = GraphModel::new(project).generate().expect("the plan").plan;
    let (player_plan, program) = to_player_plan(&plan).expect("the player plan");
    Player::load(player_plan, program).expect("the player loads")
}

#[test]
fn a_project_lists_the_live_values_it_reads_in_the_order_it_first_reads_them() {
    let player = player_of("cursor-live");
    assert_eq!(
        player.live_names(),
        ["cursor.x", "cursor.y", "cursor.left.down"]
    );
}

#[test]
fn a_project_that_reads_none_lists_none() {
    assert!(player_of("blend-constant").live_names().is_empty());
}

/// A repeat zone of four iterations adding the Cursor's wheel (and the pixel's position, with
/// `with_pixel`) to its item, shown through a declare.
fn zone_reading(with_pixel: bool) -> GraphModel {
    use shader_graph::graph::{Connection, Point};
    use shader_graph::types::WgslType;
    use shader_graph::zones::ZoneKind;
    let mut model = GraphModel::default();
    let at = Point { x: 0.0, y: 0.0 };
    let input = model.create_zone(ZoneKind::Repeat, at).expect("a zone");
    let item = model.zone_items_of(&input)[0].id.clone();
    let output = model.zone_nodes(&input).expect("its nodes").output.id;
    model.set_input_value(&input, "iterations", Some(4.0.into()));
    let mut add_node = |kind: &str| model.add_node(kind, at).expect("adds");
    let (cursor, split, add, declare, uv) = (
        add_node("cursor"),
        add_node("separate-vector"),
        add_node("add"),
        add_node("declare"),
        add_node("uv"),
    );
    let out = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.is(shader_graph::graph::FRAG_OUTPUT))
        .map(|n| n.id.clone())
        .expect("the output");
    model.set_node_type(&declare, Some(WgslType::Vec4f));
    let mut link = |from: (&str, &str), to: (&str, &str)| {
        assert!(model.connect(Connection::new(from.0, from.1, to.0, to.1)));
    };
    link((&cursor, "wheel"), (&split, "v"));
    link((&input, &item), (&add, "operands"));
    link((&split, "x"), (&add, "operands"));
    if with_pixel {
        link((&uv, "uv"), (&add, "operands"));
    }
    link((&add, "result"), (&output, &item));
    link((&output, &item), (&declare, "x"));
    link((&declare, "value"), (&out, "color"));
    model
}

#[test]
fn a_cursor_read_by_a_loop_of_frame_values_is_computed_for_the_frame() {
    let plan = zone_reading(false).generate().expect("generates").plan;
    let code = plan.flat_passes()[0].program.code().to_owned();
    assert!(code.contains("runtime_frame_values."), "{code}");
    assert!(!code.contains("v_cursor"), "{code}");
}

#[test]
fn a_cursor_in_a_loop_that_also_reads_the_pixel_is_read_before_the_loop() {
    let plan = zone_reading(true).generate().expect("generates").plan;
    let code = plan.flat_passes()[0].program.code().to_owned();
    assert!(code.contains("for (var"), "{code}");
    assert!(code.contains("= runtime_frame_values.f_"), "{code}");
}

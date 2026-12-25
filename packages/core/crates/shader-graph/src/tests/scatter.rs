//! Texture items written at a position of their own.

use std::path::Path;

use serde_json::Value;

use super::buffers::{validated, value};
use crate::codegen::{RenderPlan, to_player_plan};
use crate::evaluate::{Clock, EvalOptions, evaluate_with};
use crate::graph::{Connection, GraphModel, GraphProject, IdSource, Point};
use crate::testing::TestGraph;
use crate::types::{BufferElement, HandleType, InputValue, WgslType};
use crate::zones::{ZoneKind, texture_position_handle};

/// The colours of a fixture's 8 by 8 frame at `time`, read at `(x, y)`, rows top down.
fn drawn(name: &str, texture: (&str, &str), time: f64) -> impl Fn(u32, u32) -> Vec<f64> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures/gpu")
        .join(name)
        .join("project.json");
    let text = std::fs::read_to_string(path).expect("the fixture's project");
    let mut project: Value = serde_json::from_str(&text).expect("JSON");
    project["settings"]["canvas"] =
        serde_json::json!({ "width": 8, "height": 8, "followPreview": false });
    let project = GraphProject::from_json(&project.to_string()).expect("loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let sample = model
        .add_node("sample-texture", Point::default())
        .expect("a node");
    assert!(model.connect(Connection::new(
        texture.0,
        texture.1,
        sample.as_str(),
        "texture"
    )));
    let options = EvalOptions {
        resolution: [8.0, 8.0],
        clock: Clock {
            time,
            ..Clock::default()
        },
        ..EvalOptions::default()
    };
    move |x, y| {
        let uv = [(f64::from(x) + 0.5) / 8.0, 1.0 - (f64::from(y) + 0.5) / 8.0];
        evaluate_with(&model, &sample, "color", &options, uv).expect("evaluates")
    }
}

const CLEAR: [f64; 4] = [0.0; 4];

#[test]
fn a_scattered_image_is_shifted_and_the_band_it_leaves_is_transparent() {
    let at = drawn("compute-scatter-shift", ("zout", "item"), 0.0);
    for y in 0..8 {
        for x in 0..8 {
            let expected = if x < 3 || y < 1 {
                CLEAR
            } else {
                [f64::from(x - 3), f64::from(y - 1), 0.0, 1.0]
            };
            assert_eq!(at(x, y), expected, "texel {x},{y}");
        }
    }
}

#[test]
fn positions_outside_are_dropped_and_the_last_invocation_wins_a_collision() {
    let at = drawn("compute-scatter-outside", ("zout", "item"), 0.0);
    for x in 0..8 {
        // Column 2c - 2 takes texel c, from the last row.
        let expected = if x % 2 == 0 {
            [f64::from(x / 2 + 1), 7.0, 0.0, 1.0]
        } else {
            CLEAR
        };
        assert_eq!(at(x, 0), expected, "column {x}");
        assert_eq!(at(x, 1), CLEAR);
    }
}

#[test]
fn a_moved_scatter_leaves_nothing_of_the_time_before() {
    let before = drawn("compute-scatter-cleared", ("zout", "item"), 0.0);
    let after = drawn("compute-scatter-cleared", ("zout", "item"), 1.0);
    assert_eq!(before(1, 2), [1.0, 2.0, 0.0, 1.0]);
    assert_eq!(after(1, 2), CLEAR);
    assert_eq!(after(7, 6), [3.0, 6.0, 0.0, 1.0]);
}

#[test]
fn a_scatter_moves_its_image_again_each_repeat_passes_iteration() {
    let at = drawn("compute-scatter-passes", ("end", "item"), 0.0);
    assert_eq!(at(2, 4), CLEAR);
    assert_eq!(at(3, 0)[0], 0.5);
    assert_eq!(at(7, 7)[0], 4.5);
}

/// A compute zone writing 1 to its texture item.
struct Zone {
    g: TestGraph,
    input: String,
    output: String,
    item: String,
}

impl Zone {
    fn new() -> Self {
        let mut g = TestGraph::new();
        let input = g
            .model
            .create_zone(ZoneKind::Compute, Point::default())
            .expect("a compute zone");
        let output = g.model.zone_nodes(&input).expect("paired").output.id;
        let item = g.model.zone_items_of(&input)[0].id.clone();
        let one = value(&mut g, WgslType::F32, 1.0);
        g.link((&one, "value"), (&output, &item));
        let load = g.add("load-texel");
        g.link((&output, &item), (&load, "texture"));
        let out = g.output();
        g.link((&load, "value"), (&out, "color"));
        Self {
            g,
            input,
            output,
            item,
        }
    }

    /// Links the position to the invocation's texel.
    fn scatter(&mut self) {
        let handle = texture_position_handle(&self.item);
        self.g.link((&self.input, "texel"), (&self.output, &handle));
    }
}

/// The compute pass's code, whether its texture is cleared, and the player's clear mask.
fn dispatch(plan: &RenderPlan) -> (String, Vec<bool>, u32) {
    validated(plan);
    let compute = plan.flat_passes()[0].program.compute().expect("compute");
    let (player, _) = to_player_plan(plan).expect("the plan is readable");
    let clear = player
        .nodes
        .iter()
        .find_map(|node| match node {
            player_plan::Node::Pass(pass) => pass.dispatch.map(|d| d.clear),
            player_plan::Node::Loop(_) | player_plan::Node::Copy(_) => None,
        })
        .expect("a dispatch");
    let scattered = compute.storage.iter().map(|s| s.scattered).collect();
    (compute.code.clone(), scattered, clear)
}

#[test]
fn only_a_linked_position_changes_the_program_and_clears_the_texture() {
    let mut zone = Zone::new();
    let (code, scattered, clear) = dispatch(&zone.g.program().plan);
    assert!(
        code.contains("textureStore(runtime_storage_0, vec2i(runtime_texel), runtime_values.t0);"),
        "{code}"
    );
    assert_eq!((scattered, clear), (vec![false], 0));

    zone.scatter();
    let (code, scattered, clear) = dispatch(&zone.g.program().plan);
    assert!(
        code.contains("textureStore(runtime_storage_0, runtime_values.t1, runtime_values.t0);"),
        "{code}"
    );
    assert!(
        code.contains(
            "all(vec2u(runtime_values.t1) < vec2u(textureDimensions(runtime_storage_0)))"
        ),
        "{code}"
    );
    assert_eq!((scattered, clear), (vec![true], 1));
}

#[test]
fn a_declared_position_scatters_too() {
    let mut zone = Zone::new();
    let handle = texture_position_handle(&zone.item);
    let position = zone.g.add("declare");
    zone.g
        .force_type(&position, WgslType::Vec2i)
        .set(&position, "x", -1.0)
        .set(&position, "y", 0.0);
    zone.g.link((&position, "value"), (&zone.output, &handle));
    let (_, scattered, _) = dispatch(&zone.g.program().plan);
    assert_eq!(scattered, [true]);
}

#[test]
fn a_position_stored_on_the_output_is_not_read() {
    let mut zone = Zone::new();
    let handle = texture_position_handle(&zone.item);
    zone.g
        .set(&zone.output, &handle, InputValue::vector(&[-1.0, 0.0]));
    let (_, scattered, _) = dispatch(&zone.g.program().plan);
    assert_eq!(scattered, [false]);
}

#[test]
fn a_position_given_to_a_group_the_zone_is_in_scatters_by_a_link() {
    given_to_a_group(false);
}

#[test]
fn a_position_given_through_a_reroute_scatters_the_same_way() {
    given_to_a_group(true);
}

fn given_to_a_group(reroute: bool) {
    let mut zone = Zone::new();
    let position = zone.g.add("declare");
    zone.g
        .force_type(&position, WgslType::Vec2i)
        .set(&position, "x", 1.0)
        .set(&position, "y", 0.0);
    zone.g.link(
        (&position, "value"),
        (&zone.output, &texture_position_handle(&zone.item)),
    );
    let inner: Vec<String> = zone
        .g
        .model
        .root()
        .nodes()
        .iter()
        .filter(|n| n.id != position && !n.is("frag-output") && !n.is("load-texel"))
        .map(|n| n.id.clone())
        .collect();
    let group = zone.g.model.group_selection(&inner).expect("grouped");
    let link = zone
        .g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == position)
        .map(|e| (e.id.clone(), e.target_handle.clone()))
        .expect("linked into the group");
    let scattered = |zone: &Zone| dispatch(&zone.g.program().plan).1;
    if reroute {
        zone.g
            .model
            .delete_nodes(&[], std::slice::from_ref(&link.0));
        let rr = zone.g.add("reroute");
        zone.g.link((&position, "value"), (&rr, "in"));
        zone.g.link((&rr, "out"), (&group, &link.1));
        assert_eq!(scattered(&zone), [true], "a link through a reroute");
        let from_position = zone
            .g
            .model
            .root()
            .edges()
            .iter()
            .find(|e| e.source == position)
            .map(|e| e.id.clone())
            .expect("the link into the reroute");
        zone.g.model.delete_nodes(&[], &[from_position]);
        assert_eq!(scattered(&zone), [false], "a reroute nothing feeds");
        let into_group = zone
            .g
            .model
            .root()
            .edges()
            .iter()
            .find(|e| e.source == rr)
            .map(|e| e.id.clone())
            .expect("the link out of the reroute");
        zone.g.model.delete_nodes(&[], &[into_group]);
    } else {
        assert_eq!(scattered(&zone), [true], "a link");
        zone.g.model.delete_nodes(&[], &[link.0]);
    }
    assert_eq!(scattered(&zone), [false], "nothing");
    zone.g.model.update_node_data(&group, |data| {
        data.values
            .insert(link.1.clone(), InputValue::vector(&[1.0, 0.0]));
    });
    assert_eq!(scattered(&zone), [false], "a stored value");
}

#[test]
fn positions_and_buffer_writes_keep_their_own_values() {
    let mut zone = Zone::new();
    let buffer = zone
        .g
        .model
        .add_zone_item(
            &zone.input,
            HandleType::Fixed(WgslType::Buffer(BufferElement::F32)),
            None,
        )
        .expect("a buffer item")
        .id;
    zone.scatter();
    let one = value(&mut zone.g, WgslType::F32, 2.0);
    zone.g.link((&one, "value"), (&zone.output, &buffer));
    let read = zone.g.add("read-buffer");
    zone.g.link((&zone.output, &buffer), (&read, "buffer"));
    let out = zone.g.output();
    zone.g.link((&read, "value"), (&out, "color"));
    validated(&zone.g.program().plan);
    assert_eq!(zone.g.eval(&read, "value")[0], 2.0);
}

#[test]
fn a_position_link_is_one_undo_step_and_goes_with_its_item_becoming_a_buffer() {
    let mut zone = Zone::new();
    let linked = |zone: &Zone| {
        let handle = texture_position_handle(&zone.item);
        zone.g
            .model
            .root()
            .edges_into(&zone.output)
            .any(|e| e.target_handle == handle)
    };
    zone.scatter();
    assert!(linked(&zone));
    assert!(zone.g.model.undo());
    assert!(!linked(&zone));
    assert!(zone.g.model.redo());
    assert!(linked(&zone));

    zone.g.model.set_zone_item_type(
        &zone.input,
        &zone.item,
        HandleType::Fixed(WgslType::Buffer(BufferElement::F32)),
    );
    assert!(!linked(&zone));
    assert!(zone.g.model.undo());
    assert!(linked(&zone));
}

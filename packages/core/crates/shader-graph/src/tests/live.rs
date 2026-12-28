//! A Cursor's outputs are frame values read from the live values the host gives.

use super::builders::{model_for, node, with_values};
use crate::codegen::CodegenGraph;
use crate::frame::{
    FrameCompiler, FrameCompilerOptions, FrameEnv, FrameSource, InputFrom, frame_dependencies,
};
use crate::graph::GraphModel;
use crate::passes::{Size, TextureSources};
use crate::testing::CompiledValues;
use std::rc::Rc;

fn compiler(model: &GraphModel) -> Rc<FrameCompiler<'_>> {
    let graph = || CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    FrameCompiler::new(
        graph(),
        TextureSources::new(graph()),
        FrameCompilerOptions::default(),
    )
}

/// The value of output `handle` of a Cursor with the live values `given`, on a 640 by 360 canvas.
fn read(handle: &str, given: &[(&str, f64)]) -> Vec<f64> {
    read_of(node("c", "cursor"), handle, given)
}

/// The same of any node `n`, which has the id `c`.
fn read_of(n: crate::graph::GraphNode, handle: &str, given: &[(&str, f64)]) -> Vec<f64> {
    let model = model_for(vec![n], &[]);
    let frame = compiler(&model);
    let value = frame.compile(&[], "c", handle).expect("compiles");
    let lookup = |name: &str| given.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
    let reference = match value.input.from {
        InputFrom::Ref { reference } => reference,
        // A value that is one live number needs no step: it is read where it is used.
        InputFrom::Source {
            source: FrameSource::Live(name),
        } => {
            return vec![lookup(&name).unwrap_or_else(|| frame_ir::live::default_of(&name))];
        }
        _ => panic!("{handle} is not a step"),
    };
    let program = frame.program();
    CompiledValues::new(
        &program,
        FrameEnv {
            canvas: Size::new(640, 360),
            live: Some(&lookup),
            ..FrameEnv::default()
        },
    )
    .value(&reference)
}

#[test]
fn a_cursor_without_a_host_rests_in_the_centre_with_everything_else_off() {
    assert_eq!(read("position", &[]), [0.5, 0.5]);
    assert_eq!(read("pixel", &[]), [320.0, 180.0]);
    assert_eq!(read("wheel", &[]), [0.0, 0.0]);
    for handle in [
        "inside",
        "left_down",
        "left_pressed",
        "middle_down",
        "middle_pressed",
        "right_down",
        "right_pressed",
    ] {
        assert_eq!(read(handle, &[]), [0.0], "{handle}");
    }
}

#[test]
fn what_the_host_gives_reaches_every_output_and_the_position_isnt_clamped() {
    let at = [("cursor.x", 0.25), ("cursor.y", 0.75)];
    assert_eq!(read("position", &at), [0.25, 0.75]);
    // Rows go down, so the top quarter is row 90.
    assert_eq!(read("pixel", &at), [160.0, 90.0]);
    let outside = [("cursor.x", -0.25), ("cursor.y", 1.25)];
    assert_eq!(read("position", &outside), [-0.25, 1.25]);
    assert_eq!(read("pixel", &outside), [-160.0, -90.0]);
    assert_eq!(read("inside", &[("cursor.inside", 1.0)]), [1.0]);
    assert_eq!(
        read("middle_pressed", &[("cursor.middle.pressed", 1.0)]),
        [1.0]
    );
    assert_eq!(
        read("middle_down", &[("cursor.middle.pressed", 1.0)]),
        [0.0]
    );
    assert_eq!(
        read(
            "wheel",
            &[("cursor.wheel.x", 3.0), ("cursor.wheel.y", -120.0)]
        ),
        [3.0, -120.0]
    );
}

#[test]
fn a_graph_lists_only_the_live_values_it_reads_and_a_graph_without_a_cursor_none() {
    let model = model_for(vec![node("c", "cursor")], &[]);
    let frame = compiler(&model);
    let right = frame.compile(&[], "c", "right_down").expect("compiles");
    let program = frame.program();
    let InputFrom::Ref { reference } = right.input.from else {
        panic!("a step");
    };
    let read_by = frame_dependencies(&program, &[reference]);
    assert_eq!(
        read_by.live.iter().map(String::as_str).collect::<Vec<_>>(),
        ["cursor.right.down"]
    );
    let none = model_for(vec![node("t", "time")], &[]);
    let frame = compiler(&none);
    let seconds = frame.compile(&[], "t", "seconds").expect("compiles");
    let program = frame.program();
    assert!(!program.inputs().any(|i| matches!(
        &i.from,
        InputFrom::Source {
            source: FrameSource::Live(_)
        }
    )));
    let _ = seconds;
}

fn touch(index: f64) -> crate::graph::GraphNode {
    with_values(node("c", "touch"), &[("index", index.into())])
}

#[test]
fn a_touch_reads_the_finger_its_index_picks_and_the_count_whichever_it_is() {
    let given = [
        ("touch.0.x", 0.25),
        ("touch.0.y", 0.75),
        ("touch.3.x", 0.5),
        ("touch.3.y", 0.1),
        ("touch.3.down", 1.0),
        ("touch.3.pressed", 1.0),
        ("touch.3.pressure", 0.4),
        ("touch.3.id", 7.0),
        ("touch.count", 2.0),
    ];
    assert_eq!(read_of(touch(0.0), "position", &given), [0.25, 0.75]);
    assert_eq!(read_of(touch(0.0), "pixel", &given), [160.0, 90.0]);
    assert_eq!(read_of(touch(0.0), "down", &given), [0.0]);
    assert_eq!(
        read_of(touch(3.0), "position", &given),
        [0.5, 0.1_f32 as f64]
    );
    assert_eq!(read_of(touch(3.0), "down", &given), [1.0]);
    assert_eq!(read_of(touch(3.0), "pressed", &given), [1.0]);
    // The frame a finger lifts: its down goes to 0 (the lift is no output of its own).
    assert_eq!(read_of(touch(3.0), "down", &[("touch.3.down", 0.0)]), [0.0]);
    assert_eq!(read_of(touch(3.0), "pressure", &given), [0.4]);
    assert_eq!(read_of(touch(3.0), "id", &given), [7.0]);
    for index in [0.0, 3.0, 9.0] {
        assert_eq!(read_of(touch(index), "count", &given), [2.0]);
    }
    // Without a host: the centre, nothing down, no finger numbered.
    assert_eq!(read_of(touch(5.0), "position", &[]), [0.5, 0.5]);
    assert_eq!(read_of(touch(5.0), "id", &[]), [0.0]);
    assert_eq!(read_of(touch(5.0), "count", &[]), [0.0]);
}

#[test]
fn a_touch_without_an_index_reads_finger_zero_and_a_wild_one_is_kept_to_the_fingers() {
    let given = [("touch.0.pressure", 0.5), ("touch.9.pressure", 0.9)];
    assert_eq!(read_of(node("c", "touch"), "pressure", &given), [0.5]);
    assert_eq!(read_of(touch(40.0), "pressure", &given), [0.9]);
    assert_eq!(read_of(touch(-2.0), "pressure", &given), [0.5]);
}

fn gamepad(index: f64, zone: Option<f64>) -> crate::graph::GraphNode {
    let mut set = vec![("index", index.into())];
    if let Some(zone) = zone {
        set.push(("dead_zone", zone.into()));
    }
    with_values(node("c", "gamepad"), &set)
}

#[test]
fn a_gamepad_reads_the_one_its_index_picks_by_position() {
    let given = [
        ("gamepad.1.connected", 1.0),
        ("gamepad.1.trigger.left", 0.25),
        ("gamepad.1.trigger.right", 1.0),
        ("gamepad.1.dpad.x", -1.0),
        ("gamepad.1.dpad.y", 1.0),
        ("gamepad.1.button.south", 1.0),
        ("gamepad.1.button.rightstick", 1.0),
        ("gamepad.0.button.east", 1.0),
    ];
    let pad = || gamepad(1.0, None);
    assert_eq!(read_of(pad(), "connected", &given), [1.0]);
    assert_eq!(read_of(gamepad(0.0, None), "connected", &given), [0.0]);
    assert_eq!(read_of(pad(), "left_trigger", &given), [0.25]);
    assert_eq!(read_of(pad(), "right_trigger", &given), [1.0]);
    assert_eq!(read_of(pad(), "dpad", &given), [-1.0, 1.0]);
    for (handle, down) in [
        ("south", 1.0),
        ("east", 0.0),
        ("west", 0.0),
        ("north", 0.0),
        ("left_bumper", 0.0),
        ("right_bumper", 0.0),
        ("select", 0.0),
        ("start", 0.0),
        ("left_stick_press", 0.0),
        ("right_stick_press", 1.0),
    ] {
        assert_eq!(read_of(pad(), handle, &given), [down], "{handle}");
    }
    assert_eq!(read_of(gamepad(0.0, None), "east", &given), [1.0]);
}

#[test]
fn a_dead_zone_zeroes_a_stick_inside_it_and_rescales_from_its_edge() {
    let stick = |x: f64, y: f64| [("gamepad.0.left.x", x), ("gamepad.0.left.y", y)];
    let near = |got: Vec<f64>, want: [f64; 2]| {
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-6),
            "{got:?} is not {want:?}"
        );
    };
    // The default is 0.1: inside it nothing, on its edge nothing, full tilt 1.
    assert_eq!(
        read_of(gamepad(0.0, None), "left_stick", &stick(0.05, 0.0)),
        [0.0, 0.0]
    );
    assert_eq!(
        read_of(gamepad(0.0, None), "left_stick", &stick(0.0, 0.1)),
        [0.0, 0.0]
    );
    near(
        read_of(gamepad(0.0, None), "left_stick", &stick(0.0, 1.0)),
        [0.0, 1.0],
    );
    near(
        read_of(gamepad(0.0, None), "left_stick", &stick(-1.0, 0.0)),
        [-1.0, 0.0],
    );
    // Halfway between the edge and the end of the throw, in any direction.
    near(
        read_of(gamepad(0.0, Some(0.2)), "left_stick", &stick(0.0, -0.6)),
        [0.0, -0.5],
    );
    near(
        read_of(gamepad(0.0, Some(0.2)), "left_stick", &stick(0.36, 0.48)),
        [0.3, 0.4],
    );
    // A corner past the unit circle is held to 1.
    near(
        read_of(gamepad(0.0, Some(0.0)), "left_stick", &stick(1.0, 1.0)),
        [
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ],
    );
    // No dead zone leaves it alone; a full one leaves nothing.
    near(
        read_of(gamepad(0.0, Some(0.0)), "left_stick", &stick(0.03, 0.04)),
        [0.03, 0.04],
    );
    assert_eq!(
        read_of(gamepad(0.0, Some(1.0)), "left_stick", &stick(1.0, 0.0)),
        [0.0, 0.0]
    );
    // The right stick is its own.
    near(
        read_of(
            gamepad(0.0, None),
            "right_stick",
            &[("gamepad.0.right.x", 1.0), ("gamepad.0.right.y", 0.0)],
        ),
        [1.0, 0.0],
    );
}

#[test]
fn a_graph_lists_only_the_fingers_and_pads_its_nodes_pick() {
    let model = model_for(
        vec![
            with_values(node("t", "touch"), &[("index", 2.0.into())]),
            with_values(node("g", "gamepad"), &[("index", 1.0.into())]),
        ],
        &[],
    );
    let frame = compiler(&model);
    let mut refs = Vec::new();
    for (id, handle) in [("t", "down"), ("g", "south")] {
        let value = frame.compile(&[], id, handle).expect("compiles");
        let InputFrom::Ref { reference } = value.input.from else {
            panic!("a step");
        };
        refs.push(reference);
    }
    let program = frame.program();
    let read_by = frame_dependencies(&program, &refs);
    assert_eq!(
        read_by.live.iter().map(String::as_str).collect::<Vec<_>>(),
        ["gamepad.1.button.south", "touch.2.down"]
    );
}

#[test]
fn a_link_into_the_index_of_a_touch_or_gamepad_is_warned_about_on_the_node() {
    let model = model_for(
        vec![
            node("n", "declare"),
            node("t", "touch"),
            node("g", "gamepad"),
        ],
        &[("n", "value", "t", "index"), ("n", "value", "g", "index")],
    );
    let found = model.diagnostics(&[], None);
    let mut warned: Vec<_> = found
        .iter()
        .filter(|d| d.code == "device-index-link")
        .map(|d| (d.node_id.as_deref().unwrap_or(""), d.socket.as_deref()))
        .collect();
    warned.sort_unstable();
    assert_eq!(warned, [("g", Some("index")), ("t", Some("index"))]);
    assert!(
        found
            .iter()
            .filter(|d| d.code == "device-index-link")
            .all(|d| d.message.contains("isn't known when compiling")
                && d.severity == crate::graph::query_results::Severity::Warning)
    );
}

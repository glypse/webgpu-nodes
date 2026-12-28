//! A Cursor's outputs are frame values read from the live values the host gives.

use super::builders::{model_for, node};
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
    let model = model_for(vec![node("c", "cursor")], &[]);
    let frame = compiler(&model);
    let value = frame.compile(&[], "c", handle).expect("compiles");
    let InputFrom::Ref { reference } = value.input.from else {
        panic!("{handle} is not a step");
    };
    let lookup = |name: &str| given.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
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
        "left_released",
        "middle_down",
        "middle_pressed",
        "middle_released",
        "right_down",
        "right_pressed",
        "right_released",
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
    let right = frame.compile(&[], "c", "right_released").expect("compiles");
    let program = frame.program();
    let InputFrom::Ref { reference } = right.input.from else {
        panic!("a step");
    };
    let read_by = frame_dependencies(&program, &[reference]);
    assert_eq!(
        read_by.live.iter().map(String::as_str).collect::<Vec<_>>(),
        ["cursor.right.released"]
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

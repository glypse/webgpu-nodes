//! The block tier: rates across links, and the lowered program's values.

use crate::frame::{BlockLink, BlockRates, Rate, lower_block_tier};
use crate::graph::{Connection, FRAG_OUTPUT, GraphEdge, GraphNode, GraphProject, Point};
use crate::nodes::block::{BLOCK_TO_FRAME, BLOCK_WAVE, LEVEL};
use frame_ir::block::BlockInput;

fn project(nodes: Vec<GraphNode>, edges: Vec<(&str, &str, &str, &str)>) -> GraphProject {
    let mut project = GraphProject::from_definitions(Default::default());
    project.root_mut().add_nodes(nodes);
    let edges: Vec<GraphEdge> = edges
        .into_iter()
        .enumerate()
        .map(|(i, (s, sh, t, th))| Connection::new(s, sh, t, th).into_edge(format!("e{i}")))
        .collect();
    project.root_mut().add_edges(edges);
    project
}

fn node(id: &str, node_type: &str) -> GraphNode {
    GraphNode::new(id, node_type, Point::default())
}

fn wave(id: &str, frequency: f64) -> GraphNode {
    let mut n = node(id, BLOCK_WAVE);
    n.data.values.insert(
        "frequency".to_owned(),
        crate::types::InputValue::from(frequency),
    );
    n
}

/// The edge `source.source_handle -> target.target_handle` of `project`.
fn link_of<'a>(
    project: &'a GraphProject,
    source: &str,
    target: &str,
    handle: &str,
) -> &'a GraphEdge {
    project
        .root()
        .edges()
        .iter()
        .find(|e| e.source == source && e.target == target && e.target_handle == handle)
        .expect("the edge exists")
}

#[test]
fn a_wave_is_block_rate_and_level_reads_it_at_block_rate() {
    let p = project(
        vec![wave("w", 375.0), node("l", LEVEL)],
        vec![("w", "samples", "l", "samples")],
    );
    let rates = BlockRates::new(&p);
    assert_eq!(rates.rate("w"), Rate::Block);
    assert_eq!(rates.rate("l"), Rate::Block);
}

#[test]
fn level_without_a_block_input_is_refused() {
    let p = project(vec![node("l", LEVEL)], vec![]);
    assert!(matches!(BlockRates::new(&p).rate("l"), Rate::Refused(_)));
}

#[test]
fn a_block_crosses_to_frame_only_through_block_to_frame() {
    let p = project(
        vec![wave("w", 375.0), node("b", BLOCK_TO_FRAME)],
        vec![("w", "samples", "b", "value")],
    );
    let rates = BlockRates::new(&p);
    assert_eq!(rates.rate("b"), Rate::Frame);
    assert_eq!(
        rates.link(link_of(&p, "w", "b", "value")),
        BlockLink::Reduced
    );
}

#[test]
fn a_frame_value_into_a_block_input_is_held() {
    let p = project(
        vec![wave("w", 375.0), node("t", "time")],
        vec![("t", "time", "w", "frequency")],
    );
    assert_eq!(
        BlockRates::new(&p).link(link_of(&p, "t", "w", "frequency")),
        BlockLink::Held
    );
}

#[test]
fn a_block_into_a_kernel_stays_at_block_rate() {
    let p = project(
        vec![wave("w", 375.0), node("t", "time"), node("s", "sub")],
        vec![("w", "samples", "s", "a"), ("t", "time", "s", "b")],
    );
    let rates = BlockRates::new(&p);
    assert_eq!(rates.rate("s"), Rate::Block);
}

#[test]
fn a_block_into_a_per_pixel_node_is_refused() {
    let p = project(
        vec![wave("w", 375.0), node("o", FRAG_OUTPUT)],
        vec![("w", "samples", "o", "color")],
    );
    let link = BlockRates::new(&p).link(link_of(&p, "w", "o", "color"));
    let BlockLink::Refused(reason) = link else {
        panic!("expected a refusal, got {link:?}");
    };
    assert!(reason.contains("per pixel"), "{reason}");
}

#[test]
fn a_block_into_a_frame_input_needs_a_reducer() {
    let p = project(
        vec![wave("w", 375.0), node("c", "curve")],
        vec![("w", "samples", "c", "value")],
    );
    let link = BlockRates::new(&p).link(link_of(&p, "w", "c", "value"));
    assert!(matches!(link, BlockLink::Refused(_)), "{link:?}");
}

#[test]
fn a_block_values_level_is_the_rms_of_a_sine_block() {
    // 375 Hz at 48 kHz is 128 samples a cycle: one cycle per block.
    let p = project(
        vec![wave("w", 375.0), node("l", LEVEL)],
        vec![("w", "samples", "l", "samples")],
    );
    let tier = lower_block_tier(&p).expect("lowers");
    let mut run = tier.program.run_state();
    tier.program.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    let Some(rms) = tier.register("l", "rms") else {
        panic!("rms register");
    };
    let Some(peak) = tier.register("l", "peak") else {
        panic!("peak register");
    };
    assert!((run.scalar(rms).v[0] - 1.0 / 2f64.sqrt()).abs() < 1e-5);
    assert!((run.scalar(peak).v[0] - 1.0).abs() < 1e-5);
}

#[test]
fn block_to_frame_reduces_the_samples_since_the_last_frame() {
    let mut reducer = node("b", BLOCK_TO_FRAME);
    reducer
        .data
        .settings
        .insert("reduce".to_owned(), "peak".to_owned());
    let p = project(
        vec![wave("w", 375.0), reducer],
        vec![("w", "samples", "b", "value")],
    );
    let tier = lower_block_tier(&p).expect("lowers");
    assert_eq!(tier.frame_outputs, vec!["b".to_owned()]);
    let mut run = tier.program.run_state();
    for _ in 0..3 {
        tier.program.run_block(
            &mut run,
            BlockInput {
                samples: &[],
                frame: &[],
            },
        );
    }
    tier.program.take_frame(&mut run);
    assert!(
        (run.frame_output(0) - 1.0).abs() < 1e-5,
        "peak of a full-scale sine"
    );
    tier.program.take_frame(&mut run);
    assert!(
        (run.frame_output(0) - 1.0).abs() < 1e-5,
        "a frame with no samples holds"
    );
}

#[test]
fn a_frame_value_drives_a_block_input_each_block() {
    let p = project(
        vec![wave("w", 1.0), node("t", "time"), node("l", LEVEL)],
        vec![
            ("t", "time", "w", "frequency"),
            ("w", "samples", "l", "samples"),
        ],
    );
    let tier = lower_block_tier(&p).expect("lowers");
    assert_eq!(tier.frame_inputs, vec![("t".to_owned(), "time".to_owned())]);
    let mut run = tier.program.run_state();
    tier.program.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[375.0],
        },
    );
    let Some(rms) = tier.register("l", "rms") else {
        panic!("rms register");
    };
    assert!((run.scalar(rms).v[0] - 1.0 / 2f64.sqrt()).abs() < 1e-5);
}

#[test]
fn an_edit_elsewhere_keeps_a_wave_running_and_an_edit_to_it_restarts_it() {
    let before = project(
        vec![wave("w", 1000.0), node("l", LEVEL)],
        vec![("w", "samples", "l", "samples")],
    );
    let tier = lower_block_tier(&before).expect("lowers");
    let mut run = tier.program.run_state();
    tier.program.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );

    let mut unrelated = before.clone();
    unrelated.root_mut().add_node(node("extra", "time"));
    let next = lower_block_tier(&unrelated).expect("lowers");
    let carried = next.program.run_state_from(&tier.program, &run);
    let mut expected = next.program.run_state();
    next.program.run_block(
        &mut expected,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    next.program.run_block(
        &mut expected,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    let mut carried = carried;
    next.program.run_block(
        &mut carried,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    let Some(col) = next.register("w", "samples") else {
        panic!("wave column");
    };
    assert_eq!(
        carried.elements(col).collect::<Vec<f64>>(),
        expected.elements(col).collect::<Vec<f64>>()
    );

    let mut edited = before.clone();
    edited.root_mut().edit_node("w", |n| {
        n.data
            .settings
            .insert("shape".to_owned(), "ramp".to_owned());
    });
    let changed = lower_block_tier(&edited).expect("lowers");
    let mut reset = changed.program.run_state_from(&tier.program, &run);
    let mut fresh = changed.program.run_state();
    changed.program.run_block(
        &mut reset,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    changed.program.run_block(
        &mut fresh,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    assert_eq!(
        reset.elements(col).collect::<Vec<f64>>(),
        fresh.elements(col).collect::<Vec<f64>>()
    );
}

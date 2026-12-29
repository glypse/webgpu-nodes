//! Live values: a plan made by hand with two passes, each reading its own live value into a field
//! of its values block.

use frame_ir::{FrameKind, In, Operand, Program, Reuse, Source, Step, Ty};
use player_core::commands::DRAW;
use player_core::player::{ColourSpace, FrameInputs, Player};
use player_plan::{
    Arg, Binding, Block, Field, Format, FrameRef, Node, Pass, Plan, Resource, Scalar, Size, TARGET,
};
use std::rc::Rc;

fn values_block(step: u32) -> Block {
    Block {
        size: 16,
        fields: vec![Field {
            name: "v".into(),
            offset: 0,
            scalar: Scalar::F32,
            components: 1,
            value: Some(FrameRef {
                step,
                reg: step,
                component: None,
            }),
        }],
    }
}

fn empty() -> Block {
    Block {
        size: 16,
        fields: Vec::new(),
    }
}

fn pass(index: u32, writes: u32, reads: &[u32], values: Block) -> Pass {
    Pass {
        id: format!("pass{index}"),
        index,
        simulation: None,
        writes: vec![writes],
        bindings: reads
            .iter()
            .map(|&resource| Binding {
                source: player_plan::Source::Resource(resource),
                levels: None,
            })
            .collect(),
        frame: empty(),
        uniforms: empty(),
        values,
        dispatch: None,
        copy: false,
    }
}

/// Pass 0 draws what live value `a` says into resource 0 and pass 1 what `b` says into resource 1;
/// pass 2 reads both into the target and reads no live value. The values' defaults are `a`'s 0.5 (a
/// cursor coordinate's) and `b`'s 0.
fn two_readers() -> Player {
    readers(["cursor.x", "cursor.inside"], Vec::new())
}

fn readers(names: [&str; 2], trackers: Vec<player_plan::Tracker>) -> Player {
    let side = |n: f64| Size::Pixels {
        width: Arg::Literal(n),
        height: Arg::Literal(n),
    };
    let resource = |id: &str| Resource::Transient {
        id: id.into(),
        size: side(8.0),
        format: Format::Rgba16Float,
        mips: false,
    };
    let plan = Plan {
        uniforms: Vec::new(),
        resources: vec![resource("a"), resource("b")],
        nodes: vec![
            Node::Pass(pass(0, 0, &[], values_block(0))),
            Node::Pass(pass(1, 1, &[], values_block(1))),
            Node::Pass(pass(2, TARGET, &[0, 1], empty())),
        ],
        passes: 3,
        loops: 0,
        loop_textures: 0,
        state_textures: 1,
        simulations: Vec::new(),
        assets: Vec::new(),
        trackers,
    };
    let read = |source: u32| {
        Step::new(
            0,
            Vec::new(),
            Reuse::Frame,
            FrameKind::Read {
                input: In {
                    from: Operand::Source(source),
                    ty: Ty::F32,
                },
                ty: None,
                out: source,
            },
        )
    };
    let program = Program {
        batch: 1,
        steps: vec![read(0), read(1)],
        outputs: vec![
            Rc::from(vec![("value".to_owned(), 0)]),
            Rc::from(vec![("value".to_owned(), 1)]),
        ],
        lens: vec![1, 1],
        sources: vec![Source::Live(names[0].into()), Source::Live(names[1].into())],
        repeats: 0,
        loops: Vec::new(),
        textures: Vec::new(),
        blocks: Vec::new(),
        live: vec![names[0].into(), names[1].into()],
        uniforms: Vec::new(),
        state_keys: Vec::new(),
        state_kinds: Vec::new(),
        frame_outputs: 0,
    };
    let mut player = Player::load(plan, program).expect("the plan loads");
    player.set_canvas(8, 8);
    player
}

/// The passes drawn by frame `frame`, by program, at the same time as every other frame.
fn drawn(player: &mut Player, frame: f64) -> Vec<u32> {
    player
        .frame(
            FrameInputs {
                time: 1.0,
                delta: 0.0,
                frame,
            },
            ColourSpace::Srgb,
            None,
            false,
        )
        .expect("the frame records");
    let words = player.commands();
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        if words[at] == DRAW {
            out.push(words[at + 2]);
        }
        at += words[at + 1] as usize;
    }
    out
}

fn data_f32(player: &Player, offset: usize) -> f32 {
    let data = player.data();
    f32::from_le_bytes(data[offset..offset + 4].try_into().expect("four bytes"))
}

#[test]
fn a_plan_lists_the_live_values_it_reads_and_starts_at_their_defaults() {
    let mut player = two_readers();
    assert_eq!(player.live_names(), ["cursor.x", "cursor.inside"]);
    let first = drawn(&mut player, 0.0);
    assert_eq!(first, [0, 1, 2]);
    // Nothing was given: a cursor's x rests in the centre, the rest at 0.
    let values: Vec<f32> = (0..player.data().len() / 4)
        .map(|i| data_f32(&player, i * 4))
        .collect();
    assert!(values.contains(&0.5), "{values:?}");
}

#[test]
fn the_live_values_a_plan_reads_are_the_ones_given_or_the_defaults() {
    let mut player = two_readers();
    drawn(&mut player, 0.0);
    assert_eq!(player.live_values(), [0.5, 0.0]);
    player.set_live(vec![0.25, f64::NAN]);
    drawn(&mut player, 1.0);
    // A value the host doesn't have reads as its default, as the frame reads it.
    assert_eq!(player.live_values(), [0.25, 0.0]);
}

#[test]
fn a_value_that_is_set_changes_only_the_passes_that_read_it() {
    let mut player = two_readers();
    drawn(&mut player, 0.0);
    assert!(drawn(&mut player, 1.0).is_empty(), "nothing changed");
    // The same values again, and NaN for what the host doesn't have, change nothing.
    player.set_live(vec![0.5, f64::NAN]);
    assert!(drawn(&mut player, 2.0).is_empty(), "the defaults again");
    player.set_live(vec![0.5, 1.0]);
    // Pass 1 reads `cursor.inside`, and the pass that combines it reads what pass 1 drew.
    assert_eq!(drawn(&mut player, 3.0), [1, 2]);
    player.set_live(vec![0.9, 1.0]);
    assert_eq!(drawn(&mut player, 4.0), [0, 2]);
    assert!(drawn(&mut player, 5.0).is_empty());
}

fn tracker() -> player_plan::Tracker {
    player_plan::Tracker {
        id: "a1b2c3d4".into(),
        source: "camera:mirror:".into(),
        kind: player_plan::TrackerSource::Camera,
        hands: false,
        body: true,
        face: false,
        sets: vec![0],
        quality: player_plan::TrackerQuality::Full,
        people: 1,
        gpu: true,
        smoothing: player_plan::Arg::Literal(0.5),
        video: None,
    }
}

#[test]
fn what_the_host_gives_a_tracked_set_reaches_the_values_the_plan_reads() {
    let mut player = readers(
        [
            "track.a1b2c3d4.0.body.leftshoulder.x",
            "track.a1b2c3d4.0.body.leftshoulder.seen",
        ],
        vec![tracker()],
    );
    assert_eq!(player.trackers().len(), 1);
    // Nothing given: a point rests in the centre, not seen.
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    let mut body = vec![0.0f32; frame_ir::tracking::Set::Body.len() * frame_ir::tracking::STRIDE];
    let shoulder = 11 * frame_ir::tracking::STRIDE;
    body[shoulder] = 0.25;
    body[shoulder + 4] = 1.0;
    assert!(player.set_tracking(0, 0, 0, &body));
    // Pass 0 reads the x and pass 1 reads `seen`, both changed, and pass 2 reads what they drew.
    assert_eq!(drawn(&mut player, 1.0), [0, 1, 2]);
    // The same set again changes nothing, and neither does a host with no value of its own.
    assert!(!player.set_tracking(0, 0, 0, &body));
    player.set_live(vec![f64::NAN, f64::NAN]);
    assert!(drawn(&mut player, 2.0).is_empty(), "the values given stay");
    // Only the one point moving changes anything, and a person or tracker that isn't there is no one.
    body[shoulder] = 0.75;
    assert!(player.set_tracking(0, 0, 0, &body));
    assert_eq!(drawn(&mut player, 3.0), [0, 2]);
    assert!(!player.set_tracking(0, 7, 0, &body));
    assert!(!player.set_tracking(3, 0, 0, &body));
    // A set the host loses reads as nothing was ever given: the rest position, not seen.
    assert!(player.set_tracking(0, 0, 0, &[]));
    assert_eq!(drawn(&mut player, 4.0), [0, 1, 2]);
}

#[test]
fn a_trackers_smoothing_is_read_each_frame_and_kept_from_0_to_1() {
    let mut steady = tracker();
    steady.smoothing = player_plan::Arg::Literal(1.7);
    let mut player = readers(
        [
            "track.a1b2c3d4.0.body.leftshoulder.x",
            "track.a1b2c3d4.0.body.leftshoulder.seen",
        ],
        vec![steady],
    );
    assert!(
        player.tracker_smoothing(0).is_nan(),
        "no frame recorded yet"
    );
    drawn(&mut player, 0.0);
    assert_eq!(player.tracker_smoothing(0), 1.0);
    assert!(player.tracker_smoothing(1).is_nan(), "no such tracker");
}

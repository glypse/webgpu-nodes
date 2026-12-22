//! Which passes a frame draws after each kind of change, on plans made by hand. That leaving
//! them out keeps the pixels is checked on the GPU, by `player-wgpu`'s fixtures.

use frame_ir::Program;
use player_core::commands::{DRAW, GENERATE_MIPS, PRESENT};
use player_core::player::{ColourSpace, FrameInputs, MediaInfo, Player, Present, PresentTo};
use player_plan::{
    Arg, Base, Binding, Block, Field, Format, Loop, LoopItem, LoopRead, Node, Pass, Plan, Playback,
    Read, Resource, Scalar, Size, Source, Stage, TARGET, VideoEnd,
};

fn size(side: u32) -> Size {
    Size::Pixels {
        width: Arg::Literal(f64::from(side)),
        height: Arg::Literal(f64::from(side)),
    }
}

fn transient(mips: bool) -> Resource {
    Resource::Transient {
        id: "t".into(),
        size: size(8),
        format: Format::Rgba16Float,
        mips,
    }
}

fn block(names: &[&str]) -> Block {
    Block {
        size: 32,
        fields: names
            .iter()
            .zip(0..)
            .map(|(name, at)| Field {
                name: (*name).into(),
                offset: at * 8,
                scalar: Scalar::F32,
                components: 1,
                value: None,
            })
            .collect(),
    }
}

/// Pass `index`, writing `writes`, reading `reads`, its frame block holding `frame`'s fields.
/// It reads the uniform `u<index>`.
fn pass(index: u32, writes: &[u32], reads: &[Source], frame: &[&str]) -> Pass {
    let uniform = format!("u{index}");
    Pass {
        id: format!("pass{index}"),
        index,
        simulation: None,
        writes: writes.to_vec(),
        bindings: reads
            .iter()
            .map(|&source| Binding {
                source,
                levels: None,
            })
            .collect(),
        frame: block(frame),
        uniforms: block(&[&uniform]),
        values: block(&[]),
        dispatch: None,
    }
}

fn read(resource: u32) -> Source {
    Source::Resource(resource)
}

fn plan(resources: Vec<Resource>, nodes: Vec<Node>) -> Plan {
    let mut passes = 0;
    let mut loops = 0;
    fn count(nodes: &[Node], passes: &mut u32, loops: &mut u32) {
        for node in nodes {
            match node {
                Node::Pass(_) => *passes += 1,
                Node::Loop(l) => {
                    *loops += 1;
                    for part in [&l.start, &l.body, &l.next] {
                        count(part, passes, loops);
                    }
                }
                Node::Copy(_) => {}
            }
        }
    }
    count(&nodes, &mut passes, &mut loops);
    Plan {
        uniforms: (0..passes).map(|i| (format!("u{i}"), vec![0.0])).collect(),
        resources,
        nodes,
        passes,
        loops,
        loop_textures: loops,
        state_textures: 1,
        simulations: vec!["sim".into()],
        assets: vec!["asset".into()],
    }
}

fn player(plan: Plan) -> Player {
    let program = Program {
        batch: 1,
        steps: Vec::new(),
        outputs: Vec::new(),
        lens: Vec::new(),
        sources: Vec::new(),
        repeats: 0,
        loops: Vec::new(),
        textures: Vec::new(),
        blocks: Vec::new(),
        uniforms: Vec::new(),
        state_keys: Vec::new(),
        state_kinds: Vec::new(),
        frame_outputs: 0,
    };
    let mut player = Player::load(plan, program).expect("the plan loads");
    player.set_canvas(8, 8);
    player
}

fn commands(player: &mut Player, frame: f64, present: Option<PresentTo>) -> Vec<(u32, u32)> {
    let inputs = FrameInputs {
        time: frame / 60.0,
        delta: 1.0 / 60.0,
        frame,
    };
    let present = present.map(|to| Present {
        to,
        colour: ColourSpace::Srgb,
        premultiply: false,
    });
    player
        .frame(inputs, ColourSpace::Srgb, present, false)
        .expect("the frame records");
    let words = player.commands();
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        out.push((words[at], words[at + 2]));
        at += words[at + 1] as usize;
    }
    out
}

/// The programs drawn at frame `frame`, in order.
fn drawn(player: &mut Player, frame: f64) -> Vec<u32> {
    commands(player, frame, None)
        .into_iter()
        .filter(|&(op, _)| op == DRAW)
        .map(|(_, program)| program)
        .collect()
}

fn set(player: &mut Player, uniform: &str, value: f64) {
    player.update_uniforms(vec![(uniform.into(), vec![value])]);
}

/// Two branches, drawn by passes 0 and 1, and pass 2 combining them into the target.
fn branches(first: &[&str]) -> Player {
    player(plan(
        vec![transient(false), transient(false)],
        vec![
            Node::Pass(pass(0, &[0], &[], first)),
            Node::Pass(pass(1, &[1], &[], &[])),
            Node::Pass(pass(2, &[TARGET], &[read(0), read(1)], &[])),
        ],
    ))
}

#[test]
fn an_unchanged_frame_draws_nothing_and_is_still_presented() {
    let mut player = branches(&[]);
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
    for to in [PresentTo::Surface(0), PresentTo::Readback] {
        let ops = commands(&mut player, 2.0, Some(to));
        assert_eq!(ops.iter().filter(|(op, _)| *op == PRESENT).count(), 1);
        assert!(ops.iter().all(|(op, _)| *op != DRAW));
    }
}

#[test]
fn a_uniform_redraws_what_reads_it() {
    let mut player = branches(&[]);
    drawn(&mut player, 0.0);
    set(&mut player, "u1", 1.0);
    assert_eq!(drawn(&mut player, 0.0), [1, 2]);
    set(&mut player, "u1", 1.0);
    assert_eq!(drawn(&mut player, 0.0), [0u32; 0]);
}

#[test]
fn time_redraws_only_the_passes_that_read_it() {
    let mut player = branches(&["time"]);
    drawn(&mut player, 0.0);
    assert_eq!(drawn(&mut player, 1.0), [0, 2]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
}

#[test]
fn the_canvas_colour_space_and_target_format_redraw_what_depends_on_them() {
    let mut player = branches(&["display_p3"]);
    drawn(&mut player, 0.0);
    player.set_canvas(4, 4);
    // The branches have sizes of their own.
    assert_eq!(drawn(&mut player, 0.0), [2]);
    let inputs = FrameInputs {
        time: 0.0,
        delta: 0.0,
        frame: 0.0,
    };
    player
        .frame(inputs, ColourSpace::DisplayP3, None, false)
        .expect("the frame records");
    let draws = player.commands().to_vec();
    assert!(!draws.is_empty(), "the pass reading the colour space runs");
    player.set_target_format(Format::Rgba32Float);
    assert!(drawn(&mut player, 0.0).contains(&2));
}

#[test]
fn everything_is_drawn_again_after_a_lost_context_or_when_asked() {
    let mut player = branches(&[]);
    drawn(&mut player, 0.0);
    player.lost();
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    player.invalidate();
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    player.set_draw_all(true);
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    player.set_draw_all(false);
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    assert_eq!(drawn(&mut player, 0.0), [0u32; 0]);
}

#[test]
fn each_player_of_a_plan_keeps_its_own_results() {
    let mut first = branches(&[]);
    drawn(&mut first, 0.0);
    let mut second = first.fork();
    second.set_canvas(8, 8);
    assert_eq!(drawn(&mut second, 0.0), [0, 1, 2]);
    assert_eq!(drawn(&mut first, 0.0), [0u32; 0]);
}

fn media(playback: Option<Playback>) -> Player {
    let mut player = player(plan(
        vec![Resource::Media {
            id: "m".into(),
            asset: 0,
            playback,
            time: None,
        }],
        vec![Node::Pass(pass(0, &[TARGET], &[read(0)], &[]))],
    ));
    player.set_media(
        0,
        MediaInfo {
            width: 8,
            height: 8,
            duration: 10.0,
        },
    );
    player
}

#[test]
fn an_image_is_drawn_again_when_it_loads_or_is_replaced() {
    let mut player = media(None);
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
    player.set_media_version(0, 1);
    assert_eq!(drawn(&mut player, 1.0), [0]);
    assert_eq!(drawn(&mut player, 2.0), [0u32; 0]);
}

#[test]
fn a_video_is_drawn_again_at_a_new_time_or_frame() {
    let mut player = media(Some(Playback {
        start: 0.0,
        speed: 1.0,
        end: VideoEnd::Hold,
    }));
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 0.0), [0u32; 0]);
    assert_eq!(drawn(&mut player, 30.0), [0]);
    player.set_media_version(0, 1);
    assert_eq!(drawn(&mut player, 30.0), [0]);
}

#[test]
fn a_block_array_is_drawn_again_when_its_values_change() {
    let mut player = player(plan(
        vec![Resource::Array {
            id: "a".into(),
            node: "n".into(),
            handle: "h".into(),
            length: 2,
        }],
        vec![Node::Pass(pass(0, &[TARGET], &[read(0)], &[]))],
    ));
    player.set_arrays(vec![vec![1.0, 2.0]]);
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
    player.set_arrays(vec![vec![1.0, 3.0]]);
    assert_eq!(drawn(&mut player, 2.0), [0]);
}

/// Pass 0 starts a state, pass 1 steps it from the previous frame's, pass 2 shows it.
fn simulation() -> Player {
    let state = |read| Resource::State {
        id: "s".into(),
        texture: 0,
        read,
        format: Format::Rgba16Float,
        size: size(8),
        simulation: 0,
    };
    let staged = |mut pass: Pass, start| {
        pass.simulation = Some(Stage {
            simulation: 0,
            start,
        });
        Node::Pass(pass)
    };
    let previous = Source::State {
        texture: 0,
        read: Read::Previous,
    };
    let current = Source::State {
        texture: 0,
        read: Read::Current,
    };
    player(plan(
        vec![state(Read::Current)],
        vec![
            staged(pass(0, &[0], &[], &[]), true),
            staged(pass(1, &[0], &[previous], &[]), false),
            Node::Pass(pass(2, &[TARGET], &[current], &[])),
        ],
    ))
}

#[test]
fn a_simulation_draws_while_it_steps_and_not_while_it_repeats_a_frame() {
    let mut player = simulation();
    // The start's result is drawn over by the step before anything reads it, but a start runs.
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    assert_eq!(drawn(&mut player, 1.0), [1, 2]);
    assert_eq!(drawn(&mut player, 2.0), [1, 2]);
    assert_eq!(drawn(&mut player, 2.0), [0u32; 0]);
    set(&mut player, "u1", 1.0);
    assert_eq!(drawn(&mut player, 2.0), [1, 2]);
    // Seeking back and resetting start it over.
    assert!(drawn(&mut player, 1.0).starts_with(&[0, 1]));
    player.reset_state();
    assert_eq!(drawn(&mut player, 2.0), [0, 1, 2]);
}

/// A loop of `iterations`: pass `first` starts its item from nothing, pass `first + 1` steps it.
/// Its resources are the item's next, current and final reads, from `at`.
fn repeat(at: u32, index: u32, first: u32, iterations: u32) -> (Vec<Resource>, Node) {
    let item = |read| Resource::Loop {
        id: "l".into(),
        texture: index,
        read,
        loop_: index,
    };
    let node = Node::Loop(Loop {
        id: format!("loop{index}"),
        index,
        iterations: Arg::Literal(f64::from(iterations)),
        max: iterations,
        items: vec![LoopItem {
            texture: index,
            format: Format::Rgba16Float,
            size: Size::Scale {
                scale: Arg::Literal(1.0),
                of: Base::Canvas,
            },
            storage: false,
        }],
        buffers: Vec::new(),
        start: vec![Node::Pass(pass(first, &[at + 1], &[], &[]))],
        body: vec![Node::Pass(pass(first + 1, &[at], &[read(at + 1)], &[]))],
        next: Vec::new(),
    });
    let resources = vec![
        item(LoopRead::Next),
        item(LoopRead::Current),
        item(LoopRead::Final),
    ];
    (resources, node)
}

#[test]
fn an_unchanged_loop_is_left_out_whole() {
    let (resources, node) = repeat(0, 0, 0, 3);
    let mut player = player(plan(
        resources,
        vec![node, Node::Pass(pass(2, &[TARGET], &[read(2)], &["time"]))],
    ));
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 1, 1, 2]);
    assert_eq!(drawn(&mut player, 1.0), [2]);
    assert_eq!(drawn(&mut player, 2.0), [2]);
    set(&mut player, "u1", 1.0);
    assert_eq!(drawn(&mut player, 2.0), [0, 1, 1, 1, 2]);
}

#[test]
fn an_unchanged_loop_gets_textures_of_its_own_from_one_that_changes() {
    let (mut resources, first) = repeat(0, 0, 0, 2);
    let (more, second) = repeat(3, 1, 2, 2);
    resources.extend(more);
    let mut player = player(plan(
        resources,
        vec![
            first,
            second,
            Node::Pass(pass(4, &[TARGET], &[read(2), read(5)], &[])),
        ],
    ));
    drawn(&mut player, 0.0);
    // The first loop changes every frame from here, the second never.
    let frames: Vec<Vec<u32>> = (1..8)
        .map(|i| {
            set(&mut player, "u0", f64::from(i));
            drawn(&mut player, 0.0)
        })
        .collect();
    assert_eq!(frames.last(), Some(&vec![0, 1, 1, 4]), "{frames:?}");
    assert_eq!(drawn(&mut player, 0.0), [0u32; 0]);
}

#[test]
fn several_targets_are_drawn_when_one_is_read_and_has_changed() {
    let mut player = player(plan(
        vec![transient(true), transient(false)],
        vec![
            Node::Pass(pass(0, &[0, 1], &[], &[])),
            Node::Pass(pass(1, &[TARGET], &[read(0)], &["time"])),
        ],
    ));
    let mips = |ops: Vec<(u32, u32)>| ops.iter().filter(|(op, _)| *op == GENERATE_MIPS).count();
    assert_eq!(mips(commands(&mut player, 0.0, None)), 1);
    // The mips are made with the draw, so left out with it.
    assert_eq!(mips(commands(&mut player, 1.0, None)), 0);
    set(&mut player, "u0", 1.0);
    assert_eq!(mips(commands(&mut player, 1.0, None)), 1);
}

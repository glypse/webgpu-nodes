//! Which passes a frame draws after each kind of change, on plans made by hand. That leaving
//! them out keeps the pixels is checked on the GPU, by `player-wgpu`'s fixtures.

use frame_ir::Program;
use player_core::commands::{
    CREATE_TEXTURE, DRAW, DRAW_SURFACE, FREE_TEXTURE, GENERATE_MIPS, PRESENT, TARGET_TEXTURE,
    WRITE_UNIFORMS,
};
use player_core::player::{
    ColourSpace, FrameInputs, MediaInfo, Player, Present, PresentTo, VideoSample,
};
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
        copy: false,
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
        trackers: Vec::new(),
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
        live: Vec::new(),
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
    presented(player, frame, present, false)
}

/// The commands of `frame`, presented to `present` when `held` is false or the surface holds the frame.
fn presented(
    player: &mut Player,
    frame: f64,
    present: Option<PresentTo>,
    held: bool,
) -> Vec<(u32, u32)> {
    let inputs = FrameInputs {
        time: frame / 60.0,
        delta: 1.0 / 60.0,
        frame,
    };
    let present = present.map(|to| Present {
        to,
        colour: ColourSpace::Srgb,
        premultiply: false,
        held,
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

/// The passes whose uniform blocks are written at frame `frame`, in order.
fn written(player: &mut Player, frame: f64) -> Vec<u32> {
    commands(player, frame, None)
        .into_iter()
        .filter(|&(op, _)| op == WRITE_UNIFORMS)
        .map(|(_, pass)| pass)
        .collect()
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
fn a_uniform_block_is_written_only_when_its_bytes_change() {
    let mut player = branches(&[]);
    assert_eq!(written(&mut player, 0.0), [0, 1, 2]);
    assert_eq!(written(&mut player, 1.0), [0u32; 0]);
    // Pass 1's block alone changes; the others keep the bytes the GPU has.
    set(&mut player, "u1", 1.0);
    assert_eq!(written(&mut player, 1.0), [1]);
    // The same value again changes no bytes, so nothing is written.
    set(&mut player, "u1", 1.0);
    assert_eq!(written(&mut player, 1.0), [0u32; 0]);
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

/// The ids of the draws a frame's commands run, from their words.
fn draws_of(words: &[u32]) -> Vec<u32> {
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

/// The draws of a frame at `time` seconds, drawn exactly (every media frame decoded first) or not.
fn drawn_at(player: &mut Player, time: f64, exact: bool) -> Vec<u32> {
    let inputs = FrameInputs {
        time,
        delta: 1.0 / 60.0,
        frame: time * 60.0,
    };
    player
        .frame(inputs, ColourSpace::Srgb, None, exact)
        .expect("the frame records");
    draws_of(player.commands())
}

/// `count` samples of a `fps` video: sample `i` covers `[i / fps, (i + 1) / fps)` and is numbered `i + 1`.
fn samples(count: u64, fps: f64) -> Vec<VideoSample> {
    (0..count)
        .map(|i| VideoSample {
            id: i + 1,
            start: i as f64 / fps,
            end: (i + 1) as f64 / fps,
        })
        .collect()
}

/// A plan with a video played at the project's time, drawn by one pass.
fn video_at_60_hz(frame: &[&str]) -> Player {
    let mut player = player(plan(
        vec![Resource::Media {
            id: "m".into(),
            asset: 0,
            playback: Some(Playback {
                start: 0.0,
                speed: 1.0,
                end: VideoEnd::Hold,
            }),
            time: None,
        }],
        vec![Node::Pass(pass(0, &[TARGET], &[read(0)], frame))],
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
fn a_30_fps_video_at_60_hz_is_drawn_again_every_other_frame() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(64, 30.0));
    assert_eq!(drawn(&mut player, 0.0), [0]);
    for frame in 1..=60 {
        let expected: &[u32] = if frame % 2 == 0 { &[0] } else { &[] };
        assert_eq!(
            drawn(&mut player, f64::from(frame)),
            expected,
            "frame {frame}"
        );
    }
}

/// Draws of the video pass over one second of frames at `rate` Hz.
fn draws_in_a_second(rate: u32) -> usize {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(64, 30.0));
    (0..rate)
        .filter(|&frame| {
            !drawn_at(&mut player, f64::from(frame) / f64::from(rate), false).is_empty()
        })
        .count()
}

#[test]
fn a_30_fps_video_is_drawn_30_times_a_second_at_60_and_120_hz() {
    assert_eq!(draws_in_a_second(60), 30);
    assert_eq!(draws_in_a_second(120), 30);
}

#[test]
fn a_pass_that_reads_time_is_drawn_every_frame() {
    let mut player = video_at_60_hz(&["time"]);
    player.set_media_samples(0, samples(64, 30.0));
    for frame in 0..4 {
        assert_eq!(drawn(&mut player, f64::from(frame)), [0], "frame {frame}");
    }
}

#[test]
fn seeking_back_draws_the_earlier_sample_again_and_a_loop_does_too() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(64, 30.0));
    assert_eq!(drawn(&mut player, 30.0), [0]);
    assert_eq!(drawn(&mut player, 31.0), [0u32; 0]);
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
}

#[test]
fn a_replaced_file_is_drawn_again_at_the_same_time() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(4, 30.0));
    assert_eq!(drawn(&mut player, 0.0), [0]);
    let replaced: Vec<VideoSample> = samples(4, 30.0)
        .into_iter()
        .map(|sample| VideoSample {
            id: sample.id + 100,
            ..sample
        })
        .collect();
    player.set_media_samples(0, replaced);
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 0.0), [0u32; 0]);
}

#[test]
fn a_time_no_sample_covers_shows_the_last_sample_before_it() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(1, 30.0));
    assert_eq!(drawn(&mut player, 30.0), [0]);
    assert_eq!(drawn(&mut player, 31.0), [0u32; 0]);
}

#[test]
fn a_time_before_every_sample_shows_the_first_one() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(
        0,
        vec![VideoSample {
            id: 7,
            start: 5.0,
            end: 5.5,
        }],
    );
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
}

#[test]
fn no_samples_shows_nothing_until_some_arrive() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, Vec::new());
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
    player.set_media_samples(0, samples(4, 30.0));
    assert_eq!(drawn(&mut player, 2.0), [0]);
}

#[test]
fn an_exact_frame_at_an_uncovered_time_is_drawn_each_time() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(1, 30.0));
    assert_eq!(drawn_at(&mut player, 0.5, true), [0]);
    assert_eq!(drawn_at(&mut player, 0.5, true), [0]);
    assert_eq!(drawn_at(&mut player, 0.5, false), [0]);
    assert_eq!(drawn_at(&mut player, 0.5, false), [0u32; 0]);
}

#[test]
fn an_exact_frame_at_a_covered_time_is_drawn_once() {
    let mut player = video_at_60_hz(&[]);
    player.set_media_samples(0, samples(64, 30.0));
    assert_eq!(drawn_at(&mut player, 0.5, true), [0]);
    assert_eq!(drawn_at(&mut player, 0.5, true), [0u32; 0]);
}

#[test]
fn two_views_of_one_video_at_different_times_each_follow_their_own_sample() {
    let view = |time: Option<Arg>| Resource::Media {
        id: "m".into(),
        asset: 0,
        playback: Some(Playback {
            start: 0.0,
            speed: 1.0,
            end: VideoEnd::Hold,
        }),
        time,
    };
    let mut player = player(plan(
        vec![
            view(None),
            view(Some(Arg::Literal(0.5))),
            transient(false),
            transient(false),
        ],
        vec![
            Node::Pass(pass(0, &[2], &[read(0)], &[])),
            Node::Pass(pass(1, &[3], &[read(1)], &[])),
            Node::Pass(pass(2, &[TARGET], &[read(2), read(3)], &[])),
        ],
    ));
    player.set_media(
        0,
        MediaInfo {
            width: 8,
            height: 8,
            duration: 10.0,
        },
    );
    player.set_media_samples(0, samples(64, 30.0));
    assert_eq!(drawn(&mut player, 0.0), [0, 1, 2]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
    assert_eq!(drawn(&mut player, 2.0), [0, 2]);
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
    player.set_arrays(&[1.0, 2.0]);
    assert_eq!(drawn(&mut player, 0.0), [0]);
    assert_eq!(drawn(&mut player, 1.0), [0u32; 0]);
    player.set_arrays(&[1.0, 3.0]);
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

/// The PRESENT commands of a frame, and whether a DRAW ran in it.
fn presents_and_draws(ops: &[(u32, u32)]) -> (usize, usize) {
    let presents = ops.iter().filter(|(op, _)| *op == PRESENT).count();
    let draws = ops.iter().filter(|(op, _)| *op == DRAW).count();
    (presents, draws)
}

#[test]
fn a_held_surface_is_not_presented_again_while_no_draw_rewrites_the_target() {
    let mut player = branches(&[]);
    presented(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let ops = presented(&mut player, 1.0, Some(PresentTo::Surface(0)), true);
    assert_eq!(presents_and_draws(&ops), (0, 0));
}

#[test]
fn a_held_surface_is_presented_when_a_draw_rewrites_the_target() {
    let mut player = branches(&[]);
    presented(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    set(&mut player, "u2", 1.0);
    let ops = presented(&mut player, 0.0, Some(PresentTo::Surface(0)), true);
    assert_eq!(presents_and_draws(&ops), (1, 1));
}

#[test]
fn a_surface_that_is_not_held_is_presented_though_nothing_draws() {
    let mut player = branches(&[]);
    presented(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let ops = presented(&mut player, 1.0, Some(PresentTo::Surface(0)), false);
    assert_eq!(presents_and_draws(&ops), (1, 0));
}

#[test]
fn a_held_readback_is_always_presented() {
    let mut player = branches(&[]);
    presented(&mut player, 0.0, Some(PresentTo::Readback), false);
    let ops = presented(&mut player, 1.0, Some(PresentTo::Readback), true);
    assert_eq!(presents_and_draws(&ops), (1, 0));
}

#[test]
fn a_held_surface_is_presented_when_every_draw_runs() {
    let mut player = branches(&[]);
    player.set_draw_all(true);
    presented(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let ops = presented(&mut player, 1.0, Some(PresentTo::Surface(0)), true);
    assert_eq!(presents_and_draws(&ops), (1, 3));
}

/// The commands of `frame` as (op, fields), presented to `present` with `held` as given.
fn trace(
    player: &mut Player,
    frame: f64,
    present: Option<PresentTo>,
    held: bool,
) -> Vec<(u32, Vec<u32>)> {
    let inputs = FrameInputs {
        time: frame / 60.0,
        delta: 1.0 / 60.0,
        frame,
    };
    let present = present.map(|to| Present {
        to,
        colour: ColourSpace::Srgb,
        premultiply: false,
        held,
    });
    player
        .frame(inputs, ColourSpace::Srgb, present, false)
        .expect("the frame records");
    let words = player.commands();
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let length = words[at + 1] as usize;
        out.push((words[at], words[at + 2..at + length].to_vec()));
        at += length;
    }
    out
}

fn count(trace: &[(u32, Vec<u32>)], op: u32) -> usize {
    trace.iter().filter(|(o, _)| *o == op).count()
}

/// `branches`, asked for direct drawing: pass 2, which draws the target, is the direct pass.
fn direct_branches() -> Player {
    let mut player = branches(&[]);
    assert!(player.set_direct(true), "the plan can draw directly");
    player
}

#[test]
fn a_direct_frame_is_one_surface_draw_and_makes_no_target() {
    let mut player = direct_branches();
    let ops = trace(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let target = player.target().expect("a target");
    assert_eq!(count(&ops, DRAW_SURFACE), 1);
    assert_eq!(count(&ops, PRESENT), 0);
    assert_eq!(count(&ops, DRAW), 2, "the two branches are drawn as before");
    assert!(
        ops.iter()
            .all(|(op, f)| !(*op == CREATE_TEXTURE && f[0] == target)),
        "the target isn't made"
    );
    let (_, fields) = ops.iter().find(|(op, _)| *op == DRAW_SURFACE).unwrap();
    // Surface 0, sRGB, not premultiplied, program 2, the canvas, then its blocks and textures.
    assert_eq!(fields[..6], [0, 0, 0, 2, 8, 8]);
    assert_eq!(fields[8..], [2, 2, 3]);
}

#[test]
fn a_held_surface_leaves_out_a_direct_frame_that_changes_nothing() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), true);
    assert!(ops.is_empty(), "{ops:?}");
}

#[test]
fn a_surface_that_is_not_held_is_drawn_again_by_a_direct_frame_that_changes_nothing() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), false);
    assert_eq!(count(&ops, DRAW_SURFACE), 1);
    assert_eq!(count(&ops, PRESENT), 0);
    assert_eq!(count(&ops, DRAW), 0);
}

#[test]
fn a_direct_frame_then_a_readback_makes_the_target_and_draws_it_before_presenting() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    let ops = trace(&mut player, 1.0, Some(PresentTo::Readback), false);
    let target = player.target().expect("a target");
    let made = ops
        .iter()
        .position(|(op, f)| *op == CREATE_TEXTURE && f[0] == target)
        .expect("the target is made");
    let drawn = ops
        .iter()
        .position(|(op, f)| *op == DRAW && f[0] == 2)
        .expect("the last pass is drawn");
    let presented = ops
        .iter()
        .position(|(op, _)| *op == PRESENT)
        .expect("the frame is presented");
    assert!(made < drawn && drawn < presented, "{ops:?}");
    assert_eq!(ops[drawn].1[7], target, "the last pass draws the target");
    assert_eq!(ops[presented].1[0], target);
    assert_eq!(ops[presented].1[2], TARGET_TEXTURE);
    assert_eq!(count(&ops, DRAW_SURFACE), 0);
}

#[test]
fn a_readback_then_a_held_surface_leaves_the_direct_frame_out() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, Some(PresentTo::Readback), false);
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), true);
    assert!(ops.is_empty(), "{ops:?}");
    let ops = trace(&mut player, 2.0, Some(PresentTo::Surface(0)), false);
    assert_eq!(count(&ops, DRAW_SURFACE), 1);
}

#[test]
fn a_direct_frame_that_resizes_draws_the_surface_at_the_new_size_and_makes_no_target() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    player.set_canvas(16, 16);
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), true);
    let target = player.target().expect("a target");
    let (_, fields) = ops
        .iter()
        .find(|(op, _)| *op == DRAW_SURFACE)
        .expect("drawn");
    assert_eq!(fields[4..6], [16, 16]);
    assert!(
        ops.iter()
            .all(|(op, f)| !(*op == CREATE_TEXTURE && f[0] == target)),
        "{ops:?}"
    );
}

#[test]
fn turning_direct_drawing_off_makes_the_target_for_the_next_frame() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, Some(PresentTo::Surface(0)), false);
    assert!(!player.set_direct(false));
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), false);
    let target = player.target().expect("a target");
    assert!(
        ops.iter()
            .any(|(op, f)| *op == CREATE_TEXTURE && f[0] == target)
    );
    assert!(ops.iter().any(|(op, f)| *op == DRAW && f[0] == 2));
    assert_eq!(count(&ops, DRAW_SURFACE), 0);
    assert_eq!(count(&ops, PRESENT), 1);
}

#[test]
fn a_direct_frame_that_presents_to_nothing_makes_and_draws_no_target() {
    let mut player = direct_branches();
    let ops = trace(&mut player, 0.0, None, false);
    let target = player.target().expect("a target");
    assert_eq!(count(&ops, DRAW_SURFACE), 0);
    assert_eq!(count(&ops, PRESENT), 0);
    assert!(
        ops.iter().all(
            |(op, f)| !(*op == CREATE_TEXTURE && f[0] == target) && !(*op == DRAW && f[0] == 2)
        ),
        "{ops:?}"
    );
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), false);
    assert_eq!(count(&ops, DRAW_SURFACE), 1);
}

#[test]
fn a_direct_simulation_that_presents_to_nothing_steps_without_drawing_the_target() {
    let mut player = simulation();
    assert!(player.set_direct(true), "the plan can draw directly");
    let ops = trace(&mut player, 0.0, None, false);
    let target = player.target().expect("a target");
    assert_eq!(count(&ops, DRAW), 2, "the start and the step run");
    assert!(
        ops.iter().all(
            |(op, f)| !(*op == CREATE_TEXTURE && f[0] == target) && !(*op == DRAW && f[0] == 2)
        ),
        "{ops:?}"
    );
    let ops = trace(&mut player, 1.0, Some(PresentTo::Surface(0)), false);
    assert_eq!(count(&ops, DRAW_SURFACE), 1, "{ops:?}");
    assert_eq!(count(&ops, FREE_TEXTURE), 0);
}

#[test]
fn a_resize_of_a_target_that_was_never_made_frees_nothing() {
    let mut player = direct_branches();
    trace(&mut player, 0.0, None, false);
    player.set_canvas(16, 16);
    let ops = trace(&mut player, 1.0, None, false);
    assert_eq!(count(&ops, FREE_TEXTURE), 0, "{ops:?}");
    let ops = trace(&mut player, 2.0, Some(PresentTo::Readback), false);
    assert_eq!(count(&ops, FREE_TEXTURE), 0, "{ops:?}");
    assert_eq!(count(&ops, PRESENT), 1);
}

#[test]
fn plans_that_cannot_draw_directly_say_so() {
    let transient_only = || vec![transient(false)];
    let two_writers = plan(
        transient_only(),
        vec![
            Node::Pass(pass(0, &[TARGET], &[], &[])),
            Node::Pass(pass(1, &[TARGET], &[], &[])),
        ],
    );
    let shared_write = plan(
        transient_only(),
        vec![
            Node::Pass(pass(0, &[0], &[], &[])),
            Node::Pass(pass(1, &[0, TARGET], &[read(0)], &[])),
        ],
    );
    let no_writer = plan(transient_only(), vec![Node::Pass(pass(0, &[0], &[], &[]))]);
    let (resources, mut in_loop) = repeat(0, 0, 0, 2);
    if let Node::Loop(l) = &mut in_loop {
        l.body.push(Node::Pass(pass(2, &[TARGET], &[], &[])));
    }
    let in_loop = plan(resources, vec![in_loop]);
    for (name, plan) in [
        ("two writers", two_writers),
        ("a shared write", shared_write),
        ("no writer", no_writer),
        ("a writer in a loop", in_loop),
    ] {
        assert!(!player(plan).set_direct(true), "{name} can't draw directly");
    }
    assert!(direct_branches().set_direct(true));
}

/// The draws of `frame` as (program, frame block offset, values block offset).
fn draws(player: &mut Player, frame: f64) -> Vec<(u32, u32, u32)> {
    let inputs = FrameInputs {
        time: frame / 60.0,
        delta: 1.0 / 60.0,
        frame,
    };
    player
        .frame(inputs, ColourSpace::Srgb, None, false)
        .expect("the frame records");
    let words = player.commands();
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        if words[at] == DRAW {
            // The fields after the op and the length: program, width, height, frame, values.
            out.push((words[at + 2], words[at + 5], words[at + 6]));
        }
        at += words[at + 1] as usize;
    }
    out
}

#[test]
fn blocks_start_on_the_device_alignment_and_the_same_passes_are_drawn_at_any_alignment() {
    let run = |alignment: u32| {
        let mut player = branches(&["time"]);
        player.set_limits(u32::MAX, alignment);
        let mut drawn_at = Vec::new();
        for frame in [0.0, 1.0, 1.0, 2.0] {
            let draws = draws(&mut player, frame);
            for &(_, frame_at, values_at) in &draws {
                assert_eq!(
                    frame_at % alignment,
                    0,
                    "a frame block starts on the alignment"
                );
                assert_eq!(
                    values_at % alignment,
                    0,
                    "a value block starts on the alignment"
                );
            }
            drawn_at.push(draws.iter().map(|d| d.0).collect::<Vec<_>>());
        }
        drawn_at
    };
    assert_eq!(run(16), run(256));
    assert_eq!(run(16), [vec![0, 1, 2], vec![0, 2], vec![], vec![0, 2]]);
}

/// Every draw of a frame as (program, targets), from its commands.
fn targets_drawn(player: &mut Player, frame: f64) -> Vec<(u32, Vec<u32>)> {
    trace(player, frame, None, false)
        .into_iter()
        .filter(|(op, _)| *op == DRAW)
        .map(|(_, fields)| {
            let count = fields[5] as usize;
            (fields[0], fields[7..7 + count].to_vec())
        })
        .collect()
}

/// Pass 0 draws a texture, pass 1 copies it into a loop's first item, pass 2 steps the item, and
/// pass 3 draws the loop's result into the target.
fn copied_into_a_loop(iterations: u32) -> Player {
    let (mut resources, mut node) = repeat(1, 0, 1, iterations);
    resources.insert(0, transient(false));
    if let Node::Loop(l) = &mut node {
        let mut copy = pass(1, &[2], &[read(0)], &[]);
        copy.copy = true;
        l.start = vec![Node::Pass(copy)];
        l.body = vec![Node::Pass(pass(2, &[1], &[read(2)], &[]))];
    }
    player(plan(
        resources,
        vec![
            Node::Pass(pass(0, &[0], &[], &[])),
            node,
            Node::Pass(pass(3, &[TARGET], &[read(3)], &[])),
        ],
    ))
}

/// A texture another pass drew, which a loop reads in place of a copy, is never drawn into by
/// the loop: the pass that drew it is left out while nothing changes, and the loop's later
/// frames would read what the steps left in it.
#[test]
fn a_texture_a_loop_reads_in_place_of_a_copy_is_never_drawn_into() {
    for alias in [true, false] {
        let mut player = copied_into_a_loop(3);
        player.set_alias(alias);
        let mut source = None;
        for frame in 0..4 {
            let draws = targets_drawn(&mut player, f64::from(frame));
            if frame == 0 {
                source = draws.iter().find(|(p, _)| *p == 0).map(|(_, t)| t[0]);
            }
            let source = source.expect("pass 0 draws the texture");
            for (program, targets) in &draws {
                assert!(
                    *program == 0 || !targets.contains(&source),
                    "alias {alias}, frame {frame}: pass {program} draws into the source: {draws:?}"
                );
            }
            // Nothing changes after the first frame, so the loop is left out whole.
            set(&mut player, "u0", f64::from(frame));
        }
    }
}

#[test]
fn a_copy_into_a_loop_is_left_out_when_it_can_be() {
    let count = |alias| {
        let mut player = copied_into_a_loop(3);
        player.set_alias(alias);
        targets_drawn(&mut player, 0.0)
            .iter()
            .filter(|(p, _)| *p == 1)
            .count()
    };
    assert_eq!((count(true), count(false)), (0, 1));
}

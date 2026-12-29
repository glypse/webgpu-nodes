//! A video tracker's seconds, on plans made by hand: `Player::tracker_seconds` gives the seconds of
//! the video each frame shows, and calling it changes no frame the player records.

use frame_ir::{FrameKind, In, Operand, Program, Reuse, Source, Step, Ty};
use player_core::player::{ColourSpace, FrameInputs, MediaInfo, Player};
use player_plan::{
    Arg, Base, Binding, Block, Format, FrameRef, Node, Pass, Plan, Playback, Read, Resource, Size,
    Source as PlanSource, Stage, TARGET, Tracker, TrackerQuality, TrackerSource, TrackerVideo,
    VideoEnd,
};
use std::rc::Rc;

const CLIP: &str = "clip";
const DURATION: f64 = 2.0;

/// The tracker of the clip, read by the plan with its video set to `video`.
fn tracker(video: Option<TrackerVideo>) -> Tracker {
    Tracker {
        id: "a1b2c3d4".into(),
        source: CLIP.into(),
        kind: if video.is_some() {
            TrackerSource::Video
        } else {
            TrackerSource::Image
        },
        hands: false,
        body: true,
        face: false,
        sets: Vec::new(),
        quality: TrackerQuality::Full,
        people: 1,
        gpu: true,
        smoothing: Arg::Literal(0.5),
        video,
    }
}

fn video(start: f64, speed: f64, end: VideoEnd, time: Option<Arg>) -> TrackerVideo {
    TrackerVideo {
        playback: Playback { start, speed, end },
        time,
    }
}

fn empty() -> Block {
    Block {
        size: 16,
        fields: Vec::new(),
    }
}

/// Pass `index`, writing `writes`, with no reads but what `bindings` names.
fn pass(index: u32, writes: Vec<u32>, bindings: Vec<PlanSource>) -> Pass {
    Pass {
        id: format!("pass{index}"),
        index,
        simulation: None,
        writes,
        bindings: bindings
            .into_iter()
            .map(|source| Binding {
                source,
                levels: None,
            })
            .collect(),
        frame: empty(),
        uniforms: empty(),
        values: empty(),
        dispatch: None,
        copy: false,
    }
}

/// A plan with one video tracker of the clip. Simulated: a state started, stepped and shown;
/// otherwise one pass drawn into the target.
fn plan(tracker: Tracker, simulated: bool) -> Plan {
    let side = Size::Pixels {
        width: Arg::Literal(8.0),
        height: Arg::Literal(8.0),
    };
    let (resources, nodes, state_textures, simulations) = if simulated {
        let staged = |mut pass: Pass, start| {
            pass.simulation = Some(Stage {
                simulation: 0,
                start,
            });
            Node::Pass(pass)
        };
        let previous = PlanSource::State {
            texture: 0,
            read: Read::Previous,
        };
        let current = PlanSource::State {
            texture: 0,
            read: Read::Current,
        };
        (
            vec![Resource::State {
                id: "s".into(),
                texture: 0,
                read: Read::Current,
                format: Format::Rgba16Float,
                size: side,
                simulation: 0,
            }],
            vec![
                staged(pass(0, vec![0], Vec::new()), true),
                staged(pass(1, vec![0], vec![previous]), false),
                Node::Pass(pass(2, vec![TARGET], vec![current])),
            ],
            1,
            vec!["sim".to_owned()],
        )
    } else {
        (
            Vec::new(),
            vec![Node::Pass(pass(0, vec![TARGET], Vec::new()))],
            0,
            Vec::new(),
        )
    };
    let passes = nodes.len() as u32;
    Plan {
        uniforms: Vec::new(),
        resources,
        nodes,
        passes,
        loops: 0,
        loop_textures: 0,
        state_textures,
        simulations,
        assets: vec![CLIP.to_owned()],
        trackers: vec![tracker],
    }
}

/// A program with one step that reads `source` as a frame value, which a linked time takes.
fn program(source: Source) -> Program {
    let read = Step::new(
        0,
        Vec::new(),
        Reuse::Frame,
        FrameKind::Read {
            input: In {
                from: Operand::Source(0),
                ty: Ty::F32,
            },
            ty: None,
            out: 0,
        },
    );
    Program {
        batch: 1,
        steps: vec![read],
        outputs: vec![Rc::from(vec![("value".to_owned(), 0)])],
        lens: vec![1],
        sources: vec![source],
        repeats: 0,
        loops: Vec::new(),
        textures: Vec::new(),
        blocks: Vec::new(),
        live: Vec::new(),
        uniforms: Vec::new(),
        state_keys: Vec::new(),
        state_kinds: Vec::new(),
        frame_outputs: 0,
    }
}

fn load(plan: Plan, source: Source) -> Player {
    let mut player = Player::load(plan, program(source)).expect("the plan loads");
    player.set_canvas(8, 8);
    player.set_media(
        0,
        MediaInfo {
            width: 8,
            height: 8,
            duration: DURATION,
        },
    );
    player
}

fn inputs(time: f64, frame: f64) -> FrameInputs {
    FrameInputs {
        time,
        delta: 1.0 / 60.0,
        frame,
    }
}

fn record(player: &mut Player, inputs: FrameInputs) -> Vec<u32> {
    player
        .frame(inputs, ColourSpace::Srgb, None, false)
        .expect("the frame records");
    player.commands().to_vec()
}

/// The seconds the tracker shows at project `time`.
fn seconds_at(video: TrackerVideo, time: f64) -> f64 {
    let mut player = load(plan(tracker(Some(video)), false), Source::Time);
    player.tracker_seconds(inputs(time, 0.0))[0].seconds
}

/// The player's tolerance: a video shows a little past its start (`video_time`).
const TOLERANCE: f64 = 0.001;

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{actual} is not {expected}"
    );
}

#[test]
fn the_seconds_follow_the_speed_and_the_start() {
    // Two video seconds per project second, starting at project second 0.5.
    let fast = video(0.5, 2.0, VideoEnd::Loop, None);
    near(seconds_at(fast, 1.0), 1.0 * 1.0 + TOLERANCE);
    near(seconds_at(fast, 1.25), 1.5 + TOLERANCE);
    // Before the start the video isn't shown: NaN.
    assert!(seconds_at(fast, 0.25).is_nan());
}

#[test]
fn each_end_mode_says_what_is_shown_past_the_end() {
    // At project second 1.5 from a start of 0.5 at speed 2, the video is 2.0 seconds in: one
    // past its end.
    let past = 1.5;
    let loops = video(0.5, 2.0, VideoEnd::Loop, None);
    near(seconds_at(loops, past), (2.0 + TOLERANCE) % DURATION);
    let hold = video(0.5, 2.0, VideoEnd::Hold, None);
    near(seconds_at(hold, past), DURATION);
    let transparent = video(0.5, 2.0, VideoEnd::Transparent, None);
    assert!(seconds_at(transparent, past).is_nan());
    // Within the video, every end mode shows the same seconds.
    for end in [VideoEnd::Loop, VideoEnd::Hold, VideoEnd::Transparent] {
        near(seconds_at(video(0.5, 2.0, end, None), 1.0), 1.0 + TOLERANCE);
    }
}

#[test]
fn a_linked_time_is_the_frame_value_the_plan_reads() {
    // The time reads the frame's number, not the project time: 0.5 is a half second of video.
    let linked = video(0.0, 1.0, VideoEnd::Hold, Some(Arg::Frame(frame_ref())));
    let mut player = load(plan(tracker(Some(linked)), false), Source::Frame);
    near(
        player.tracker_seconds(inputs(9.0, 0.5))[0].seconds,
        0.5 + TOLERANCE,
    );
    near(
        player.tracker_seconds(inputs(9.0, 1.5))[0].seconds,
        1.5 + TOLERANCE,
    );
}

fn frame_ref() -> FrameRef {
    FrameRef {
        step: 0,
        reg: 0,
        component: None,
    }
}

#[test]
fn a_plan_with_no_video_gives_nan_for_each_tracker() {
    let mut player = load(plan(tracker(None), false), Source::Time);
    let seconds = player.tracker_seconds(inputs(1.0, 0.0));
    assert_eq!(seconds.len(), 1);
    assert!(seconds[0].seconds.is_nan());
}

/// The commands of frames at these times, with `ask` called before each frame at the frame's own
/// inputs or not.
fn recorded(plan: Plan, ask: bool) -> Vec<Vec<u32>> {
    let times = [0.0, 0.25, 0.5, 0.5, 1.0, 1.5, 1.5, 2.25, 0.25];
    let mut player = load(plan, Source::Time);
    times
        .iter()
        .enumerate()
        .map(|(frame, &time)| {
            let at = inputs(time, frame as f64);
            if ask {
                player.tracker_seconds(at);
            }
            record(&mut player, at)
        })
        .collect()
}

#[test]
fn calling_it_changes_no_command_of_a_frame_or_any_later_one() {
    let linked = video(0.0, 2.0, VideoEnd::Loop, Some(Arg::Frame(frame_ref())));
    for simulated in [false, true] {
        let make = || plan(tracker(Some(linked)), simulated);
        let without = recorded(make(), false);
        let with = recorded(make(), true);
        assert_eq!(with, without, "simulated: {simulated}");
        assert!(without.iter().any(|commands| !commands.is_empty()));
    }
}

#[test]
fn an_edited_speed_is_the_seconds_of_the_edited_plan() {
    let before = seconds_at(video(0.0, 1.0, VideoEnd::Hold, None), 0.5);
    let after = seconds_at(video(0.0, 2.0, VideoEnd::Hold, None), 0.5);
    near(before, 0.5 + TOLERANCE);
    near(after, 1.0 + TOLERANCE);
}

#[test]
fn the_smoothing_comes_with_the_seconds() {
    // The tracker's smoothing is 0.5 for every frame (`tracker` above), given with the seconds.
    let linked = video(0.0, 1.0, VideoEnd::Hold, Some(Arg::Frame(frame_ref())));
    let mut player = load(plan(tracker(Some(linked)), false), Source::Frame);
    let frame = player.tracker_seconds(inputs(9.0, 0.5))[0];
    near(frame.seconds, 0.5 + TOLERANCE);
    near(frame.smoothing, 0.5);
}

#[test]
fn a_time_that_cannot_be_read_is_nan() {
    // The time reads the size of a texture that is sized by a resource with no size: it can't be
    // evaluated, so the seconds are NaN, while the smoothing is the tracker's own.
    let linked = video(0.0, 1.0, VideoEnd::Hold, Some(Arg::Frame(frame_ref())));
    let mut made = plan(tracker(Some(linked)), false);
    made.resources = vec![
        Resource::Transient {
            id: "sized".into(),
            size: Size::Scale {
                scale: Arg::Literal(1.0),
                of: Base::Resource(1),
            },
            format: Format::Rgba16Float,
            mips: false,
        },
        Resource::Empty { id: "none".into() },
    ];
    let mut player = load(made, Source::TextureSize("sized".into()));
    let frame = player.tracker_seconds(inputs(9.0, 0.5))[0];
    assert!(frame.seconds.is_nan());
    near(frame.smoothing, 0.5);
}

//! The player's state: the loaded plan, its textures, uniform blocks and frame
//! values, and what a frame is drawn from. `walk.rs` records a frame's commands.

use std::rc::Rc;

use frame_ir::{Env, Lanes, Program, Ref, Run, Schedule, Source, source_value};
use player_plan::{
    Arg, Block, DispatchOver, Field, Format, Node, Plan, Read, Resource, Scalar, Size, TARGET,
    round_up_size,
};

use crate::commands::{CREATE_BUFFER, CREATE_TEXTURE, FREE_TEXTURE};
use crate::reuse::{Reuse, mix_bytes};
use crate::walk::video_time;

pub const ERR_INVALID: u32 = 1;
pub const ERR_RECURSIVE_LOOP: u32 = 2;
pub const ERR_UNKNOWN_RESOURCE: u32 = 3;
pub const ERR_VALUE_OVERFLOW: u32 = 4;
/// A plan with compute passes, loaded by a build without the `compute` feature.
pub const ERR_COMPUTE_TIER: u32 = 5;

/// Whether this build records compute passes. Without it a plan with compute passes doesn't load.
pub const COMPUTE: bool = cfg!(feature = "compute");

/// What a failure code of `Player::frame` means, for hosts that report it.
pub fn error_text(code: u32) -> &'static str {
    match code {
        ERR_INVALID => "the plan refers to something it doesn't have",
        ERR_RECURSIVE_LOOP => "a loop refers to itself",
        ERR_UNKNOWN_RESOURCE => "a size refers to a resource that isn't made yet",
        ERR_VALUE_OVERFLOW => "a value has more components than a register holds",
        ERR_COMPUTE_TIER => "the plan has compute passes, which this player build doesn't run",
        _ => "the frame couldn't be recorded",
    }
}

/// The colour space of a colour code: 1 for Display P3, else sRGB.
pub fn colour_from_code(code: u32) -> ColourSpace {
    if code == 1 {
        ColourSpace::DisplayP3
    } else {
        ColourSpace::Srgb
    }
}

/// The present of a frame from its codes: 0 for none, 1 for the surface `target`, else the readback texture.
pub fn present_from_codes(
    kind: u32,
    target: u32,
    colour: ColourSpace,
    premultiply: bool,
    held: bool,
) -> Option<Present> {
    let to = match kind {
        0 => return None,
        1 => PresentTo::Surface(target),
        _ => PresentTo::Readback,
    };
    Some(Present {
        to,
        colour,
        premultiply,
        held,
    })
}

/// A size in texels.
pub type Dims = (u32, u32);

/// The frame inputs the frame program and the walk read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameInputs {
    pub time: f64,
    pub delta: f64,
    pub frame: f64,
}

/// What a frame needs of one tracker: the seconds of its video the frame shows, and its smoothing
/// (`Player::tracker_seconds`). Each is NaN where it isn't given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackerFrame {
    pub seconds: f64,
    pub smoothing: f64,
}

impl TrackerFrame {
    const NONE: Self = Self {
        seconds: f64::NAN,
        smoothing: f64::NAN,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColourSpace {
    Srgb,
    DisplayP3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentTo {
    /// A surface the backend holds, by index.
    Surface(u32),
    /// A texture the player makes for reading back, and resizes as the canvas does.
    Readback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Present {
    pub to: PresentTo,
    pub colour: ColourSpace,
    pub premultiply: bool,
    /// Whether the surface already shows what the frame would draw, so presenting it again
    /// is only needed when a draw of the frame changes the target. Ignored for readbacks.
    pub held: bool,
}

/// What a texture is made of, or a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub width: u32,
    pub height: u32,
    pub format: Format,
    /// 0 for a buffer, which is `width` bytes long.
    pub levels: u32,
    /// Whether a compute pass writes it, so it's made as a storage texture.
    pub storage: bool,
}

impl Spec {
    pub(crate) fn buffer(bytes: u32) -> Self {
        Spec {
            width: bytes,
            height: 1,
            format: Format::R32Uint,
            levels: 0,
            storage: false,
        }
    }

    /// Always false without compute, so that build carries no buffer commands.
    fn is_buffer(self) -> bool {
        COMPUTE && self.levels == 0
    }
}

/// A media asset's decoded size and duration, as the backend reports them until it has them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
}

/// A decoded video sample the host holds: `id` names it for as long as the host holds it, and
/// never names another, and `start` and `end` are the video seconds it covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoSample {
    pub id: u64,
    pub start: f64,
    pub end: f64,
}

/// What a pass reads from its blocks, found once at load.
#[derive(Clone, Debug)]
pub(crate) struct PassInfo {
    pub uniforms: Block,
    /// The values block's fields that hold a frame value, and their references, in the same order.
    pub value_fields: Vec<usize>,
    pub refs: Vec<Ref>,
    /// The schedule of `refs`, built once at load.
    pub schedule: Rc<Schedule>,
    pub frame: FrameSlots,
    /// Each binding's frame field holding its level count.
    pub levels: Vec<Option<usize>>,
    /// Where the uniform block lives in the data region.
    pub uniform_at: usize,
}

/// Indices of the frame block's fields the player writes, by name.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FrameSlots {
    pub time: Option<usize>,
    pub delta: Option<usize>,
    pub frame: Option<usize>,
    pub resolution: Option<usize>,
    pub display_p3: Option<usize>,
    pub simulation_delta: Option<usize>,
}

/// How a frame program source takes its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceKind {
    /// Time, delta, frame, canvas and pass size.
    Plain,
    /// A uniform, by its index in `Player::uniforms`, when the plan sets it.
    Uniform(Option<usize>),
    /// A loop's iteration, by loop index, when the plan has the loop.
    Iteration(Option<usize>),
    /// A resource's size and mip levels, by resource index, when the plan has it.
    TextureSize(Option<usize>),
    /// A buffer's length in elements, by resource index, when the plan has it.
    BufferLength(Option<usize>),
    /// A Block to Frame value, by its index in the program's blocks (`Player::set_blocks`).
    Block(Option<usize>),
    /// A live value, by its index in the program's live names (`Player::set_live`).
    Live(Option<usize>),
}

/// The plan and its frame program as loaded, with what the walk looks up.
pub(crate) struct Loaded {
    pub plan: Plan,
    /// Shared with whatever lowered it: a plan's players all run the same program.
    pub program: Rc<Program>,
    /// By pass index.
    pub passes: Vec<PassInfo>,
    /// The texture each media resource's frames are drawn into, by resource index.
    pub media_texture: Vec<u32>,
    /// By loop index: the loop's id.
    pub loop_names: Vec<String>,
    /// The resources that are block arrays, in order: `Player::set_arrays` gives their values in this order.
    pub array_resources: Vec<usize>,
    /// The length of each block array, in the order of `array_resources`.
    pub array_lengths: Vec<usize>,
    /// The Block to Frame node ids the program reads, in input order.
    pub block_ids: Vec<String>,
    /// The live value names the program reads, in input order.
    pub live_names: Vec<String>,
    /// The live values that are tracked points', by index of `live_names`: what to read from
    /// which tracker, person and set the host gives (`Player::set_tracking`).
    pub tracked_names: Vec<TrackedName>,
    /// Where the frame blocks start in the data region: after the uniform blocks.
    pub data_base: usize,
}

/// A live value that is a number of a tracked point or expression.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackedName {
    /// Its index among the live values.
    pub live: usize,
    pub tracker: usize,
    pub person: usize,
    pub set: frame_ir::tracking::Set,
    pub point: usize,
    /// The place of its number among a point's (`frame_ir::tracking::CHANNELS`).
    pub channel: usize,
}

/// The texture each media resource is drawn from. Texture 0 is the transparent texture; media
/// resources each keep an id of their own, which the backend makes when it has their frames.
fn media_texture_ids(plan: &Plan) -> Vec<u32> {
    let mut next_id = 1u32;
    plan.resources
        .iter()
        .map(|resource| match resource {
            Resource::Media { .. } | Resource::Array { .. } => {
                next_id += 1;
                next_id - 1
            }
            _ => 0,
        })
        .collect()
}

/// The inputs a frame's values were evaluated for, as far as constant values go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameKey {
    time: f64,
    delta: f64,
    frame: f64,
    canvas: Dims,
    uniforms: u32,
    blocks: u32,
    live: u32,
}

/// The most people a tracker follows, and the number of sets.
const TRACKING_PEOPLE: usize = 4;
const TRACKING_SETS: usize = 5;
/// What `Player::tracking` keeps for each tracker: a slot per person and set.
const TRACKING_SLOTS: usize = TRACKING_PEOPLE * TRACKING_SETS;

fn tracking_slot(tracker: usize, person: usize, set: usize) -> Option<usize> {
    (person < TRACKING_PEOPLE && set < TRACKING_SETS)
        .then(|| (tracker * TRACKING_PEOPLE + person) * TRACKING_SETS + set)
}

/// Empty pool lists kept by `trim_pool`: see there.
const KEPT_EMPTY_LISTS: usize = 16;

/// A loop item as it runs: its texture id, and the two textures keeping it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ItemRun {
    pub texture: u32,
    pub current: Option<u32>,
    pub next: Option<u32>,
    /// Whether `current` is another pass's texture, read by the loop in place of a copy. Never
    /// written, never given back to the pool, and not taken as `next` by the swap.
    pub current_lent: bool,
    /// The same for `next`, after a swap.
    pub next_lent: bool,
}

/// A state item's two textures or buffers, and which is this frame's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pair {
    pub simulation: u32,
    pub textures: [u32; 2],
    pub current: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StepRecord {
    pub frame: f64,
    pub time: f64,
    pub delta: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepKind {
    Start,
    Advance,
    Repeat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Step {
    pub kind: StepKind,
    pub delta: f64,
}

/// A draw recorded during the walk. Its ids are in `Player::draw_ids`: its targets,
/// its textures, the textures whose mip levels are made after it, then its buffers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DrawRec {
    pub op: u32,
    pub program: u32,
    /// The canvas size a draw covers, or the workgroups a dispatch runs.
    pub dims: Dims,
    pub frame_at: usize,
    pub values_at: usize,
    pub targets: (usize, usize),
    pub textures: (usize, usize),
    pub mips: (usize, usize),
    /// The buffers it binds, in the program's order.
    pub buffers: (usize, usize),
    /// An (id, value) pair for each buffer filled and texture cleared before it.
    pub fills: (usize, usize),
    /// The byte sizes of its frame and frame value blocks, which start at `frame_at` and
    /// `values_at`. A draw without values has none, and `values_at` is 0.
    pub frame_size: usize,
    pub values_size: usize,
    /// Runs even when nothing this frame reads it: a simulation's start.
    pub keep: bool,
    /// Draws the frame straight into the surface, as `DRAW_SURFACE`, rather than into the target.
    pub direct: bool,
}

/// The player: loads a render plan and its frame program, and writes each frame's commands.
pub struct Player {
    pub(crate) loaded: Rc<Loaded>,
    pub(crate) source_kinds: Vec<SourceKind>,
    pub(crate) run: Option<Run>,
    /// The schedules of the single references that size and time arguments read, by reference.
    pub(crate) arg_schedules: Vec<(Ref, Rc<Schedule>)>,
    /// The values of the last evaluation, one per reference.
    pub(crate) results: Vec<Lanes>,
    pub(crate) buffers: Vec<Vec<Lanes>>,
    pub(crate) uniforms: Vec<(String, Vec<f64>)>,
    pub(crate) uniform_epoch: u32,
    /// The Block to Frame values, in the order of `Loaded::block_ids`.
    pub(crate) blocks: Vec<f64>,
    /// The block arrays' values, in the order of `Loaded::array_resources`.
    pub(crate) arrays: Vec<Vec<f32>>,
    pub(crate) block_epoch: u32,
    /// The live values, in the order of `Loaded::live_names`: the defaults until a host gives some.
    pub(crate) live: Vec<f64>,
    pub(crate) live_epoch: u32,
    /// What the host gave for each tracker, person and set (`Player::set_tracking`), by
    /// `tracking_slot`: empty where it gave nothing.
    pub(crate) tracking: Vec<Vec<f32>>,
    /// Each tracker's smoothing for the last frame recorded, from 0 to 1; NaN before the first.
    pub(crate) smoothing: Vec<f64>,
    /// Each tracker's seconds of video and smoothing, as `tracker_seconds` last gave them.
    pub(crate) tracker_seconds: Vec<TrackerFrame>,
    /// Per pass: whether its uniform block's bytes differ from the ones the GPU was last
    /// given, so the next frame writes them. A block is stale until it's written.
    pub(crate) uniforms_stale: Vec<bool>,
    /// The bytes a uniform block held before a refresh, to see whether the refresh changed them.
    pub(crate) uniform_old: Vec<u8>,
    pub(crate) last_key: Option<FrameKey>,
    pub(crate) max_dimension: u32,
    /// The alignment of each frame and frame value block's start, at least 16: the device's
    /// minimum offset for a uniform block, which a draw's dynamic offsets must be a multiple of.
    pub(crate) block_alignment: usize,
    pub(crate) canvas: Dims,
    pub(crate) media: Vec<MediaInfo>,
    /// By asset index, as `set_media_version` reports them.
    pub(crate) media_versions: Vec<u32>,
    /// By asset index, the decoded samples of a video as `set_media_samples` reports them, in
    /// order. `None` where the host reports none: a video then signs its version and time.
    pub(crate) media_samples: Vec<Option<Vec<VideoSample>>>,
    pub(crate) media_stamp: Vec<u64>,
    pub(crate) frame_counter: u64,
    /// Set until the next frame recreates every texture the backend holds, as after a lost context.
    pub(crate) recreate: bool,

    /// Texture ids: what each is made of, or None when it isn't made by the player.
    pub(crate) specs: Vec<Option<Spec>>,
    pub(crate) touched: Vec<bool>,
    pub(crate) free_ids: Vec<u32>,
    pub(crate) deferred_frees: Vec<u32>,
    /// The free pooled textures, by what they're made of and which pool they're in.
    pub(crate) pool_free: Vec<((Spec, u32), Vec<u32>)>,
    /// By texture id: the pool it goes back to. 0 is shared; a loop's own is its index plus 1.
    pub(crate) pool_of: Vec<u32>,
    pub(crate) pool_touched: Vec<u32>,
    pub(crate) transients: Vec<Option<u32>>,
    pub(crate) target: Option<u32>,
    /// The format the frame is drawn into; linear, unless a host asks for more precision.
    pub(crate) target_format: Format,
    pub(crate) readback: Option<u32>,
    pub(crate) pairs: Vec<Option<Pair>>,
    pub(crate) steps: Vec<Option<StepRecord>>,
    pub(crate) steps_now: Vec<Option<Step>>,

    /// The walk of the frame being drawn.
    pub(crate) inputs: FrameInputs,
    pub(crate) colour: ColourSpace,
    pub(crate) exact_media: bool,
    pub(crate) resolving: Vec<bool>,
    pub(crate) iteration: Vec<Option<f64>>,
    pub(crate) active: Vec<Option<Vec<ItemRun>>>,
    pub(crate) finals: Vec<Option<u32>>,
    pub(crate) scopes: Vec<Vec<(u32, u32)>>,
    pub(crate) borrowed: Vec<Vec<u32>>,
    /// Vectors the frame's stacks and lists are made of, kept between frames: a vector is given back
    /// here (cleared) when its stack entry or list is done with, and taken from here when one is made.
    pub(crate) spare_ids: Vec<Vec<u32>>,
    pub(crate) spare_scopes: Vec<Vec<(u32, u32)>>,
    pub(crate) spare_items: Vec<Vec<ItemRun>>,
    /// Scratch of the walk: the buffers a draw binds, the simulations' flags and order.
    pub(crate) bind_scratch: Vec<u32>,
    pub(crate) fresh_scratch: Vec<bool>,
    pub(crate) used_sims_scratch: Vec<bool>,
    pub(crate) used_scratch: Vec<bool>,
    pub(crate) order_scratch: Vec<u32>,
    pub(crate) draws: Vec<DrawRec>,
    pub(crate) draw_ids: Vec<u32>,

    /// The data region: the uniform blocks, then each frame's blocks after them.
    pub(crate) data: Vec<u8>,
    pub(crate) data_base: usize,
    pub(crate) words: Vec<u32>,
    pub(crate) scratch: Vec<u32>,

    pub(crate) reuse: Reuse,
    /// Set to run every draw of every frame.
    pub(crate) draw_all: bool,
    /// Whether a loop's next item takes the texture of another loop's result, where the plan's
    /// pass only copies it. Off for tests, which compare a frame without handing over.
    pub(crate) alias: bool,
    /// By pass index: the signature of its uniform block.
    pub(crate) uniform_signatures: Vec<u64>,
    /// By loop texture: the signature of the loop's last result.
    pub(crate) final_signatures: Vec<u64>,
    /// By loop index: how many frames in a row an unchanged result had to be drawn again,
    /// up to `OWN_POOL`, from which the loop keeps textures of its own.
    pub(crate) loop_redraws: Vec<u8>,

    /// The index of the pass a direct frame draws, when the plan has one (see `direct_pass`).
    pub(crate) direct_pass: Option<u32>,
    /// Whether direct drawing is on: asked for, and the plan has a direct pass.
    pub(crate) direct: bool,
    /// The surface this frame draws directly into, when direct drawing is on and it presents to one.
    pub(crate) direct_to: Option<Present>,
    /// Whether the target texture is made on the backend.
    pub(crate) target_made: bool,
    /// Whether the target's content signature is what a direct draw left on the surface, which the
    /// texture doesn't hold: a frame that needs the texture draws it again.
    pub(crate) target_virtual: bool,
}

/// The index of the pass a direct frame draws, when the plan has one: the only node writing
/// `TARGET`, a top-level render pass whose only target that is, with no simulation stage, no
/// buffer bindings, and nothing reading `TARGET`.
fn direct_pass(plan: &Plan) -> Option<u32> {
    let mut writers = 0;
    let mut readers = 0;
    let _ = visit(&plan.nodes, &mut |node| {
        if let Visit::Pass(pass) = node {
            writers += pass.writes.iter().filter(|&&w| w == TARGET).count();
            readers += pass
                .bindings
                .iter()
                .filter(|b| matches!(b.source, player_plan::Source::Resource(TARGET)))
                .count();
        }
        Ok(())
    });
    if writers != 1 || readers != 0 {
        return None;
    }
    plan.nodes.iter().find_map(|node| match node {
        Node::Pass(pass)
            if pass.writes == [TARGET]
                && pass.dispatch.is_none()
                && pass.simulation.is_none()
                && !pass
                    .bindings
                    .iter()
                    .any(|b| matches!(b.source, player_plan::Source::Buffer { .. })) =>
        {
            Some(pass.index)
        }
        _ => None,
    })
}

/// The redraws after which a loop with an unchanged result gets its own pool.
pub(crate) const OWN_POOL: u8 = 2;

impl Player {
    /// Loads a plan and its frame program. Errors with `ERR_INVALID` when the
    /// plan refers to something it doesn't have.
    pub fn load(plan: Plan, program: impl Into<Rc<Program>>) -> Result<Self, u32> {
        let program: Rc<Program> = program.into();
        let mut passes: Vec<Option<PassInfo>> = vec![None; plan.passes as usize];
        let mut loop_names = vec![String::new(); plan.loops as usize];
        let mut schedules: std::collections::HashMap<Vec<Ref>, Rc<Schedule>> =
            std::collections::HashMap::new();
        visit(&plan.nodes, &mut |node| match node {
            Visit::Pass(pass) => {
                let Some(slot) = passes.get_mut(pass.index as usize) else {
                    return Err(ERR_INVALID);
                };
                if let Some(dispatch) = pass.dispatch {
                    if !COMPUTE {
                        return Err(ERR_COMPUTE_TIER);
                    }
                    // A compute pass writes storage textures: transients and loop items, the only
                    // resources made with storage usage.
                    if let DispatchOver::Write(at) = dispatch.over
                        && at as usize >= pass.writes.len()
                    {
                        return Err(ERR_INVALID);
                    }
                    for &id in &pass.writes {
                        let storable = matches!(
                            plan.resources.get(id as usize),
                            Some(Resource::Transient { .. } | Resource::Loop { .. })
                        );
                        if !storable {
                            return Err(ERR_INVALID);
                        }
                    }
                }
                let value_fields: Vec<usize> = pass
                    .values
                    .fields
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.value.is_some())
                    .map(|(i, _)| i)
                    .collect();
                let refs: Vec<Ref> = value_fields
                    .iter()
                    .filter_map(|&i| pass.values.fields[i].value)
                    .map(|r| Ref {
                        step: r.step,
                        reg: r.reg,
                        component: r.component,
                    })
                    .collect();
                // The schedule is a function of the program and the refs alone: passes reading the
                // same values share it.
                let schedule = match schedules.get(&refs) {
                    Some(known) => Rc::clone(known),
                    None => {
                        let made = Rc::new(program.schedule(&refs));
                        schedules.insert(refs.clone(), Rc::clone(&made));
                        made
                    }
                };
                let levels = pass
                    .bindings
                    .iter()
                    .map(|b| {
                        let name = b.levels.as_ref()?;
                        pass.frame.fields.iter().position(|f| &f.name == name)
                    })
                    .collect();
                *slot = Some(PassInfo {
                    uniforms: pass.uniforms.clone(),
                    value_fields,
                    refs,
                    schedule,
                    frame: frame_slots(&pass.frame),
                    levels,
                    uniform_at: 0,
                });
                Ok(())
            }
            Visit::Copy => {
                if COMPUTE {
                    Ok(())
                } else {
                    Err(ERR_COMPUTE_TIER)
                }
            }
            Visit::Loop(lp) => {
                let name = loop_names.get_mut(lp.index as usize).ok_or(ERR_INVALID)?;
                *name = lp.id.clone();
                Ok(())
            }
        })?;
        let mut passes = passes
            .into_iter()
            .collect::<Option<Vec<PassInfo>>>()
            .ok_or(ERR_INVALID)?;
        // The uniform blocks, each 16-byte aligned, come first in the data region.
        let mut data_base = 0usize;
        for info in passes.iter_mut() {
            info.uniform_at = data_base;
            data_base = align16(data_base + info.uniforms.size as usize);
        }
        let media_texture = media_texture_ids(&plan);
        let block_ids = program.blocks.clone();
        let live_names = program.live.clone();
        let tracked_names = live_names
            .iter()
            .enumerate()
            .filter_map(|(live, name)| {
                let found = frame_ir::tracking::parse(name)?;
                let tracker = plan.trackers.iter().position(|t| t.id == found.tracker)?;
                Some(TrackedName {
                    live,
                    tracker,
                    person: found.person,
                    set: found.set,
                    point: found.point,
                    channel: found.channel,
                })
            })
            .collect();
        let array_resources: Vec<usize> = plan
            .resources
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Resource::Array { .. }))
            .map(|(i, _)| i)
            .collect();
        let array_lengths = array_resources
            .iter()
            .map(|&i| match &plan.resources[i] {
                Resource::Array { length, .. } => *length as usize,
                _ => 0,
            })
            .collect();
        let loaded = Loaded {
            array_resources,
            array_lengths,
            plan,
            program,
            passes,
            media_texture,
            loop_names,
            block_ids,
            live_names,
            tracked_names,
            data_base,
        };
        Ok(Self::new(Rc::new(loaded)))
    }

    /// A player of the same plan and program, with its own textures, uniforms and simulation state.
    /// It draws into the same target format.
    pub fn fork(&self) -> Self {
        let mut forked = Self::new(self.loaded.clone());
        forked.target_format = self.target_format;
        forked.draw_all = self.draw_all;
        forked.alias = self.alias;
        forked.direct = self.direct;
        forked
    }

    /// The format the frame is drawn into.
    pub fn target_format(&self) -> Format {
        self.target_format
    }

    /// The plan's asset ids, as `Player::set_media` numbers them.
    pub fn asset_names(&self) -> &[String] {
        &self.loaded.plan.assets
    }

    /// The Block to Frame nodes the frame program reads, in the order `set_blocks` takes their values.
    pub fn block_names(&self) -> &[String] {
        &self.loaded.block_ids
    }

    /// The live values the frame program reads, by name, in the order `set_live` takes their values.
    /// None means nothing the project draws depends on the host's measurements.
    pub fn live_names(&self) -> &[String] {
        &self.loaded.live_names
    }

    /// The live values the plan reads now, in the order of `live_names`: what the host gave, the
    /// defaults where it gave none, and what a tracked point holds in place of a host's NaN.
    pub fn live_values(&self) -> &[f64] {
        &self.live
    }

    /// The texture the frame is drawn into, once a frame has been recorded: copyable for reading back.
    pub fn target(&self) -> Option<u32> {
        self.target
    }

    fn new(loaded: Rc<Loaded>) -> Self {
        let plan = &loaded.plan;
        let data_len = loaded.data_base;
        // Media and block-array textures keep the ids reserved for them, so no made texture takes one.
        let reserved = plan
            .resources
            .iter()
            .filter(|r| matches!(r, Resource::Media { .. } | Resource::Array { .. }))
            .count();
        let mut specs = vec![None; 1 + reserved];
        specs[0] = Some(Spec {
            width: 1,
            height: 1,
            format: Format::Rgba16Float,
            levels: 1,
            storage: false,
        });
        let resources = plan.resources.len();
        let loops = plan.loops as usize;
        let direct_pass = direct_pass(plan);
        let mut player = Self {
            source_kinds: loaded
                .program
                .sources
                .iter()
                .map(|source| {
                    source_kind(
                        source,
                        plan,
                        &loaded.loop_names,
                        &loaded.block_ids,
                        &loaded.live_names,
                    )
                })
                .collect(),
            run: Some(loaded.program.run_state()),
            arg_schedules: Vec::new(),
            results: Vec::new(),
            buffers: Vec::new(),
            uniforms: plan.uniforms.clone(),
            uniform_epoch: 0,
            blocks: vec![0.0; loaded.block_ids.len()],
            arrays: vec![Vec::new(); loaded.array_resources.len()],
            block_epoch: 0,
            live: loaded
                .live_names
                .iter()
                .map(|name| frame_ir::live::default_of(name))
                .collect(),
            live_epoch: 0,
            tracking: vec![Vec::new(); plan.trackers.len() * TRACKING_SLOTS],
            smoothing: vec![f64::NAN; plan.trackers.len()],
            tracker_seconds: vec![TrackerFrame::NONE; plan.trackers.len()],
            uniforms_stale: vec![true; loaded.passes.len()],
            uniform_old: Vec::new(),
            last_key: None,
            max_dimension: u32::MAX,
            block_alignment: 16,
            canvas: (1, 1),
            media: vec![
                MediaInfo {
                    width: 1,
                    height: 1,
                    duration: 0.0,
                };
                plan.assets.len()
            ],
            media_versions: vec![0; plan.assets.len()],
            media_samples: vec![None; plan.assets.len()],
            media_stamp: vec![0; resources],
            frame_counter: 0,
            recreate: true,
            touched: vec![false; specs.len()],
            pool_of: vec![0; specs.len()],
            specs,
            free_ids: Vec::new(),
            deferred_frees: Vec::new(),
            pool_free: Vec::new(),
            pool_touched: Vec::new(),
            transients: vec![None; resources],
            target: None,
            target_format: Format::Rgba16Float,
            readback: None,
            pairs: vec![None; plan.state_textures as usize],
            steps: vec![None; plan.simulations.len()],
            steps_now: vec![None; plan.simulations.len()],
            inputs: FrameInputs {
                time: 0.0,
                delta: 0.0,
                frame: 0.0,
            },
            colour: ColourSpace::Srgb,
            exact_media: false,
            resolving: vec![false; resources],
            iteration: vec![None; loops],
            active: vec![None; loops],
            finals: vec![None; plan.loop_textures as usize],
            scopes: Vec::new(),
            borrowed: Vec::new(),
            spare_ids: Vec::new(),
            spare_scopes: Vec::new(),
            spare_items: Vec::new(),
            bind_scratch: Vec::new(),
            fresh_scratch: Vec::new(),
            used_sims_scratch: Vec::new(),
            used_scratch: Vec::new(),
            order_scratch: Vec::new(),
            draws: Vec::new(),
            draw_ids: Vec::new(),
            data: vec![0; data_len],
            data_base: data_len,
            words: Vec::new(),
            scratch: Vec::new(),
            reuse: Reuse::default(),
            draw_all: false,
            alias: true,
            uniform_signatures: Vec::new(),
            final_signatures: vec![0; plan.loop_textures as usize],
            loop_redraws: vec![0; loops],
            direct_pass,
            direct: false,
            direct_to: None,
            target_made: false,
            target_virtual: false,
            loaded,
        };
        player.uniform_refresh();
        player
    }

    /// Sets the largest texture side a size may take, in texels, and the alignment the device needs
    /// for a uniform block's offset. An alignment under 16 is 16: the blocks keep that as well.
    pub fn set_limits(&mut self, max_dimension: u32, block_alignment: u32) {
        self.max_dimension = max_dimension;
        self.block_alignment = (block_alignment as usize).max(16);
    }

    /// Sets the format the frame is drawn into, from `Format::code`'s numbering through `Format::ALL`; the target is made again.
    pub fn set_target_format(&mut self, format: Format) {
        if self.target_format == format {
            return;
        }
        self.target_format = format;
        self.drop_target();
    }

    /// Gives the target up. Its texture is freed on the backend only when it was made; otherwise
    /// its id goes straight back to the pool, with no command.
    pub(crate) fn drop_target(&mut self) {
        let Some(id) = self.target.take() else { return };
        if self.target_made {
            self.free_texture(id);
        } else {
            self.specs[id as usize] = None;
            self.free_ids.push(id);
        }
        self.target_made = false;
    }

    /// Sets the canvas the frame is drawn at.
    pub fn set_canvas(&mut self, width: u32, height: u32) {
        self.canvas = (width.max(1), height.max(1));
    }

    /// Reports an asset's decoded size and duration.
    pub fn set_media(&mut self, asset: u32, info: MediaInfo) {
        if let Some(slot) = self.media.get_mut(asset as usize) {
            *slot = info;
        }
    }

    /// Reports that asset `asset` now shows other pixels than it did: `version` differs from
    /// the last one reported whenever they may have changed. Draws reading an asset run again
    /// only on a new version, or for a video at a new time.
    pub fn set_media_version(&mut self, asset: u32, version: u32) {
        if let Some(slot) = self.media_versions.get_mut(asset as usize) {
            *slot = version;
        }
    }

    /// Reports the decoded samples of asset `asset`'s video, in order. A video's draws that read
    /// it then run again only when the sample they show changes, not at every time.
    pub fn set_media_samples(&mut self, asset: u32, samples: Vec<VideoSample>) {
        if let Some(slot) = self.media_samples.get_mut(asset as usize) {
            *slot = Some(samples);
        }
    }

    /// Runs every draw of every frame, rather than only those whose results have changed and
    /// are read: for timing draws.
    pub fn set_draw_all(&mut self, draw_all: bool) {
        self.draw_all = draw_all;
    }

    /// Whether a pass that only copies one loop's result into another's next item is left out,
    /// the texture handed over instead (on by default). The pictures are the same either way.
    pub fn set_alias(&mut self, alias: bool) {
        self.alias = alias;
    }

    /// Asks for direct drawing: a frame that presents to a surface draws the plan's last pass
    /// straight into it, and the target texture is only made when a frame reads it. Returns
    /// whether direct drawing is now on, which needs a plan with a direct pass.
    pub fn set_direct(&mut self, direct: bool) -> bool {
        self.direct = direct && self.direct_pass.is_some();
        self.direct
    }

    /// Makes the next frame run every draw: for a host that didn't carry out a frame's commands.
    pub fn invalidate(&mut self) {
        self.reuse.forget();
    }

    /// The block arrays' values for the next frame: every array's values one after another, in the order of
    /// `array_sources`, each as long as the array. Values an array lacks read as 0. The arrays' storage is kept.
    pub fn set_arrays(&mut self, values: &[f32]) {
        let mut at = 0;
        for (array, &length) in self.arrays.iter_mut().zip(&self.loaded.array_lengths) {
            let end = (at + length).min(values.len());
            array.clear();
            array.extend_from_slice(values.get(at..end).unwrap_or(&[]));
            at += length;
        }
    }

    /// The node and handle, and length, of each block array the plan has, in the order `set_arrays` takes them.
    pub fn array_sources(&self) -> Vec<(String, String, u32)> {
        self.loaded
            .array_resources
            .iter()
            .filter_map(|&i| match &self.loaded.plan.resources[i] {
                Resource::Array {
                    node,
                    handle,
                    length,
                    ..
                } => Some((node.clone(), handle.clone(), *length)),
                _ => None,
            })
            .collect()
    }

    /// The Block to Frame values, in the order of `blockNames`, for the next frame.
    pub fn set_blocks(&mut self, values: Vec<f64>) {
        if self.blocks != values {
            self.blocks = values;
            self.block_epoch = self.block_epoch.wrapping_add(1);
        }
    }

    /// The live values, in the order of `live_names`, for the next frame. NaN is a value the host
    /// doesn't have, which reads as its default (`frame_ir::live::default_of`). A changed value
    /// redoes the frame values that read it, and a pass is drawn again only if its own values
    /// came out different.
    pub fn set_live(&mut self, mut values: Vec<f64>) {
        // `tracked_names` is in the order of the live values, so one walk finds each tracked one.
        let mut tracked = self.loaded.tracked_names.iter().map(|t| t.live).peekable();
        for (at, (value, name)) in values.iter_mut().zip(&self.loaded.live_names).enumerate() {
            while tracked.peek().is_some_and(|&live| live < at) {
                tracked.next();
            }
            let is_tracked = tracked.peek() == Some(&at);
            if value.is_nan() {
                // A tracked point keeps what `set_tracking` gave it.
                *value = match self.live.get(at) {
                    Some(&kept) if is_tracked => kept,
                    _ => frame_ir::live::default_of(name),
                };
            }
        }
        if self.live != values {
            self.live = values;
            self.live_epoch = self.live_epoch.wrapping_add(1);
        }
    }

    /// The trackers the plan runs, which `set_tracking` numbers.
    pub fn trackers(&self) -> &[player_plan::Tracker] {
        &self.loaded.plan.trackers
    }

    /// A tracker's smoothing for the last frame recorded, from 0 to 1: NaN before the first
    /// frame, or for a tracker the plan doesn't have.
    pub fn tracker_smoothing(&self, tracker: u32) -> f64 {
        self.smoothing
            .get(tracker as usize)
            .copied()
            .unwrap_or(f64::NAN)
    }

    /// Each tracker's video seconds and smoothing for a frame with `inputs`, in the order of
    /// `trackers`. The seconds are NaN for a tracker that isn't a video, and for a video not shown
    /// then (transparent, or before its start); the smoothing is that frame's, clamped to 0 to 1,
    /// and NaN where its value can't be read. A time linked to the tracker's own points reads the
    /// points given last (`set_tracking`). A value that fails to evaluate is NaN here, with no error
    /// given: this call doesn't report it.
    ///
    /// Records nothing: the frame of the same inputs, and every frame after, come out as they
    /// would without this call. The frame values it reads are kept for that frame, as its own
    /// evaluation would keep them.
    pub fn tracker_seconds(&mut self, inputs: FrameInputs) -> &[TrackerFrame] {
        let loaded = self.loaded.clone();
        let mut frames = std::mem::take(&mut self.tracker_seconds);
        frames.clear();
        self.inputs = inputs;
        for tracker in &loaded.plan.trackers {
            let smoothing = match self.arg_at(&loaded, self.canvas, tracker.smoothing) {
                Ok(value) => value.clamp(0.0, 1.0),
                Err(_) => f64::NAN,
            };
            let seconds = match tracker.video {
                None => f64::NAN,
                Some(video) => {
                    let time = match video.time {
                        None => Ok(inputs.time),
                        Some(arg) => self.arg_at(&loaded, self.canvas, arg),
                    };
                    match time {
                        Ok(time) => {
                            let duration = loaded
                                .plan
                                .assets
                                .iter()
                                .position(|asset| *asset == tracker.source)
                                .and_then(|asset| self.media.get(asset))
                                .map_or(0.0, |media| media.duration);
                            video_time(video.playback, time, duration).unwrap_or(f64::NAN)
                        }
                        Err(_) => f64::NAN,
                    }
                }
            };
            frames.push(TrackerFrame { seconds, smoothing });
        }
        self.tracker_seconds = frames;
        &self.tracker_seconds
    }

    /// Gives one person's one set of a tracker: `set` is `frame_ir::tracking::Set::index`, and
    /// `values` its points, `Set::stride` numbers each (`frame_ir::tracking::CHANNELS`), or for the
    /// expressions one number each; empty for a set that isn't found. The values the plan reads
    /// and the buffers of the set take them. Returns whether they differ from the last ones.
    pub fn set_tracking(&mut self, tracker: u32, person: u32, set: u32, values: &[f32]) -> bool {
        let Some(slot) = tracking_slot(tracker as usize, person as usize, set as usize) else {
            return false;
        };
        if self.tracking.get(slot).is_none_or(|kept| kept == values) {
            return false;
        }
        self.tracking[slot] = values.to_vec();
        let mut live = std::mem::take(&mut self.live);
        for tracked in &self.loaded.tracked_names {
            if tracked.tracker != tracker as usize
                || tracked.person != person as usize
                || tracked.set.index() != set as usize
            {
                continue;
            }
            let stride = tracked.set.stride();
            let value = values
                .get(tracked.point * stride + if stride == 1 { 0 } else { tracked.channel })
                .map_or_else(
                    || frame_ir::live::default_of(&self.loaded.live_names[tracked.live]),
                    |&v| f64::from(v),
                );
            live[tracked.live] = value;
        }
        if self.live != live {
            self.live_epoch = self.live_epoch.wrapping_add(1);
        }
        self.live = live;
        true
    }

    /// What the host gave for a tracker's person's set, if it gave anything.
    pub(crate) fn tracked_set(&self, tracker: u32, person: u32, set: usize) -> Option<&[f32]> {
        let slot = tracking_slot(tracker as usize, person as usize, set)?;
        self.tracking
            .get(slot)
            .filter(|v| !v.is_empty())
            .map(Vec::as_slice)
    }

    /// Replaces the uniform values; the next frame writes every program's block.
    pub fn set_uniforms(&mut self, values: Vec<(String, Vec<f64>)>) {
        self.uniforms = values;
        self.uniforms_changed();
    }

    /// Changes the uniforms `changes` names, keeping the others.
    pub fn update_uniforms(&mut self, changes: Vec<(String, Vec<f64>)>) {
        for (name, value) in changes {
            match self.uniforms.iter_mut().find(|(n, _)| *n == name) {
                Some(slot) => slot.1 = value,
                None => self.uniforms.push((name, value)),
            }
        }
        self.uniforms_changed();
    }

    fn uniforms_changed(&mut self) {
        self.uniform_epoch = self.uniform_epoch.wrapping_add(1);
        self.uniform_refresh();
    }

    /// Packs every program's uniform block from the values, and relinks the frame
    /// program's uniform sources to them. The next frame writes the blocks.
    fn uniform_refresh(&mut self) {
        let loaded = self.loaded.clone();
        // A large plan has thousands of uniforms, and as many fields and sources reading
        // them. The values are pairs so the map is of a type the player's binary already
        // has: a type of its own would add a kilobyte to it.
        let mut places = std::collections::HashMap::<
            &str,
            (usize, usize),
            std::hash::BuildHasherDefault<NameHasher>,
        >::default();
        places.reserve(self.uniforms.len());
        for (at, (name, values)) in self.uniforms.iter().enumerate() {
            places.insert(name.as_str(), (at, values.len()));
        }
        for (index, info) in loaded.passes.iter().enumerate() {
            let at = info.uniform_at;
            let size = info.uniforms.size as usize;
            self.uniform_old.clear();
            self.uniform_old
                .extend_from_slice(&self.data[at..at + size]);
            self.data[at..at + size].fill(0);
            for field in &info.uniforms.fields {
                let Some(place) = places.get(field.name.as_str()).map(|&(at, _)| at) else {
                    continue;
                };
                let values = &self.uniforms[place].1;
                store_components(&mut self.data[at..at + size], field, values);
            }
            if self.data[at..at + size] != self.uniform_old[..] {
                self.uniforms_stale[index] = true;
            }
        }
        self.uniform_signatures.clear();
        self.uniform_signatures
            .extend(loaded.passes.iter().map(|info| {
                let at = info.uniform_at;
                mix_bytes(3, &self.data[at..at + info.uniforms.size as usize])
            }));
        self.source_kinds = loaded
            .program
            .sources
            .iter()
            .zip(&self.source_kinds)
            .map(|(source, kind)| match (source, kind) {
                (Source::Uniform(name), SourceKind::Uniform(_)) => {
                    SourceKind::Uniform(places.get(name.as_str()).map(|&(at, _)| at))
                }
                _ => *kind,
            })
            .collect();
    }

    /// The data region the commands' byte offsets are into.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The commands of the last frame, as words.
    pub fn commands(&self) -> &[u32] {
        &self.words
    }

    /// Makes the next frame recreate every texture and uniform block, as after a lost context.
    /// The simulations start over, since their state is lost with the textures.
    pub fn lost(&mut self) {
        self.reset_state();
        self.recreate = true;
        self.last_key = None;
    }

    /// Makes every simulation start over on the next frame.
    pub fn reset_state(&mut self) {
        for index in 0..self.pairs.len() {
            if let Some(pair) = self.pairs[index].take() {
                self.free_texture(pair.textures[0]);
                self.free_texture(pair.textures[1]);
            }
        }
        self.steps.iter_mut().for_each(|s| *s = None);
    }

    /// The `Dims` of texture `id`, when the player made it.
    pub(crate) fn dims_of(&self, id: u32) -> Option<Dims> {
        self.specs
            .get(id as usize)
            .copied()
            .flatten()
            .map(|s| (s.width, s.height))
    }

    /// Evaluates the frame program's values for `refs` at a pass of size `pass`.
    /// The results are left in `self.results`, one per reference.
    pub(crate) fn eval_values(
        &mut self,
        loaded: &Loaded,
        pass: Dims,
        schedule: &Schedule,
    ) -> Result<(), u32> {
        let key = FrameKey {
            time: self.inputs.time,
            delta: self.inputs.delta,
            frame: self.inputs.frame,
            canvas: self.canvas,
            uniforms: self.uniform_epoch,
            blocks: self.block_epoch,
            live: self.live_epoch,
        };
        // Values that hold for a whole frame are kept only while its inputs stay the same.
        let new_frame = self.last_key != Some(key);
        self.last_key = Some(key);
        let mut sources = self.buffers.pop().unwrap_or_default();
        if sources.len() != loaded.program.sources.len() {
            sources.resize(loaded.program.sources.len(), Lanes::default());
        }
        let env = Env {
            time: self.inputs.time,
            delta: self.inputs.delta,
            frame: self.inputs.frame,
            canvas: [self.canvas.0, self.canvas.1],
            pass_size: [pass.0, pass.1],
            iteration: None,
            texture_size: None,
            blocks: None,
            live: None,
            uniforms: &[],
        };
        for &index in schedule.sources() {
            let i = index as usize;
            sources[i] = match self.source_kinds[i] {
                SourceKind::Plain => source_value(&loaded.program.sources[i], &env),
                SourceKind::Uniform(Some(k)) => {
                    let mut buf = [0f64; 16];
                    let values = &self.uniforms[k].1;
                    let n = values.len().min(buf.len());
                    buf[..n].copy_from_slice(&values[..n]);
                    Lanes::of(&buf[..n])
                }
                SourceKind::Uniform(None) | SourceKind::Iteration(None) => Lanes::scalar(0.0),
                SourceKind::Iteration(Some(loop_index)) => {
                    Lanes::scalar(self.iteration[loop_index].unwrap_or(0.0))
                }
                SourceKind::TextureSize(Some(resource)) => {
                    let (size, levels) = self.texture_size_of(loaded, resource)?;
                    Lanes::of(&[f64::from(size.0), f64::from(size.1), f64::from(levels)])
                }
                SourceKind::TextureSize(None) => Lanes::of(&[1.0, 1.0, 1.0]),
                SourceKind::BufferLength(Some(resource)) if COMPUTE => {
                    let size = self.size_of(loaded, resource)?;
                    Lanes::scalar(f64::from(size.map_or(1, |s| s.0)))
                }
                SourceKind::BufferLength(_) => Lanes::scalar(1.0),
                SourceKind::Block(Some(i)) => Lanes::scalar(self.blocks[i]),
                SourceKind::Block(None) => Lanes::scalar(0.0),
                SourceKind::Live(Some(i)) => Lanes::scalar(self.live[i]),
                SourceKind::Live(None) => Lanes::scalar(0.0),
            };
        }
        let mut run = self.run.take().ok_or(ERR_INVALID)?;
        let mut results = std::mem::take(&mut self.results);
        results.clear();
        let ok = loaded
            .program
            .run(&mut run, &sources, new_frame, schedule, |_, value| {
                results.push(Lanes::of(value));
            });
        self.run = Some(run);
        self.results = results;
        self.buffers.push(sources);
        if ok { Ok(()) } else { Err(ERR_VALUE_OVERFLOW) }
    }

    /// A size or time argument as a number, evaluated at a pass of size `pass`.
    pub(crate) fn arg_at(&mut self, loaded: &Loaded, pass: Dims, arg: Arg) -> Result<f64, u32> {
        match arg {
            Arg::Literal(v) => Ok(v),
            Arg::Frame(r) => {
                let reference = Ref {
                    step: r.step,
                    reg: r.reg,
                    component: r.component,
                };
                let schedule = match self.arg_schedules.iter().find(|(k, _)| *k == reference) {
                    Some((_, schedule)) => Rc::clone(schedule),
                    None => {
                        let schedule = Rc::new(loaded.program.schedule(&[reference]));
                        self.arg_schedules.push((reference, Rc::clone(&schedule)));
                        schedule
                    }
                };
                self.eval_values(loaded, pass, &schedule)?;
                Ok(self.results.first().map_or(0.0, |v| v.v[0]))
            }
        }
    }

    /// The size and mip levels a texture of resource `resource` reads as, for the frame program.
    fn texture_size_of(&mut self, loaded: &Loaded, resource: usize) -> Result<(Dims, u32), u32> {
        let mips = matches!(
            &loaded.plan.resources[resource],
            Resource::Transient { mips: true, .. }
        );
        Ok(match self.size_of(loaded, resource)? {
            Some(size) => (size, if mips { mip_levels(size) } else { 1 }),
            None => ((1, 1), 1),
        })
    }

    /// Creates a texture of `spec`, returning its id.
    pub(crate) fn create_texture(&mut self, spec: Spec, copy_source: bool) -> u32 {
        let id = self.take_id(spec);
        self.emit_create(id, spec, copy_source);
        id
    }

    /// An id for a texture of `spec`, reused or new, with no command making it.
    pub(crate) fn take_id(&mut self, spec: Spec) -> u32 {
        let id = match self.free_ids.pop() {
            Some(id) => id,
            None => {
                self.specs.push(None);
                self.touched.push(false);
                self.pool_of.push(0);
                (self.specs.len() - 1) as u32
            }
        };
        self.specs[id as usize] = Some(spec);
        id
    }

    /// Frees texture `id` once this frame's commands are done.
    pub(crate) fn free_texture(&mut self, id: u32) {
        if self.specs.get(id as usize).copied().flatten().is_some() {
            self.specs[id as usize] = None;
            self.deferred_frees.push(id);
        }
    }

    /// A texture of `spec` from pool `pool`: one that's free, else a new one.
    pub(crate) fn acquire(&mut self, spec: Spec, pool: u32) -> u32 {
        let free = self
            .pool_free
            .iter_mut()
            .find(|(s, _)| *s == (spec, pool))
            .and_then(|(_, ids)| ids.pop());
        let id = match free {
            Some(id) => id,
            None => self.create_texture(spec, false),
        };
        self.pool_of[id as usize] = pool;
        if !self.touched[id as usize] {
            self.touched[id as usize] = true;
            self.pool_touched.push(id);
        }
        id
    }

    /// Gives a pooled texture back, to be acquired again at once.
    pub(crate) fn release(&mut self, id: u32) {
        let Some(spec) = self.specs.get(id as usize).copied().flatten() else {
            return;
        };
        let key = (spec, self.pool_of[id as usize]);
        match self.pool_free.iter_mut().find(|(s, _)| *s == key) {
            Some((_, ids)) => ids.push(id),
            None => self.pool_free.push((key, vec![id])),
        }
    }

    /// Frees the free pooled textures that this frame didn't acquire, and clears the acquired set.
    pub(crate) fn trim_pool(&mut self) {
        let mut doomed = Vec::new();
        for (_, ids) in self.pool_free.iter_mut() {
            ids.retain(|&id| {
                let keep = self.touched[id as usize];
                if !keep {
                    doomed.push(id);
                }
                keep
            });
            // So a frame that acquires as the last one did gets the same textures. By
            // insertion: the lists are short, and nearly in order.
            for end in 1..ids.len() {
                let mut at = end;
                while at > 0 && ids[at - 1] < ids[at] {
                    ids.swap(at - 1, at);
                    at -= 1;
                }
            }
        }
        // An emptied list is kept, so a frame that releases into its spec again doesn't make a
        // list; only a few are kept, as a window's changing sizes would make a new spec each time.
        let mut kept_empty = 0;
        self.pool_free.retain(|(_, ids)| {
            if !ids.is_empty() {
                return true;
            }
            kept_empty += 1;
            kept_empty <= KEPT_EMPTY_LISTS
        });
        for id in doomed {
            self.free_texture(id);
        }
        for id in self.pool_touched.drain(..) {
            self.touched[id as usize] = false;
        }
    }

    /// Appends a `createTexture` command.
    pub(crate) fn emit_create(&mut self, id: u32, spec: Spec, copy_source: bool) {
        self.reuse.made(id, spec);
        if spec.is_buffer() {
            self.emit(CREATE_BUFFER, &[id, spec.width]);
            return;
        }
        let format = spec.format.code();
        self.emit(
            CREATE_TEXTURE,
            &[
                id,
                spec.width,
                spec.height,
                format,
                spec.levels,
                u32::from(copy_source),
                u32::from(spec.storage),
            ],
        );
    }

    /// Appends a command with `fields`.
    pub(crate) fn emit(&mut self, op: u32, fields: &[u32]) {
        self.words.push(op);
        self.words.push(2 + fields.len() as u32);
        self.words.extend_from_slice(fields);
    }

    /// Appends the frees deferred to the end of the frame.
    pub(crate) fn flush_frees(&mut self) {
        for id in std::mem::take(&mut self.deferred_frees) {
            self.emit(FREE_TEXTURE, &[id]);
            self.free_ids.push(id);
        }
    }

    /// The texture of a state item to read or draw as `read`, while the simulation keeps it.
    pub(crate) fn state_texture(&self, texture: u32, read: Read) -> Option<u32> {
        let pair = self.pairs.get(texture as usize).copied().flatten()?;
        Some(match read {
            Read::Current => pair.textures[pair.current],
            Read::Previous => pair.textures[1 - pair.current],
        })
    }

    /// The pixels a size takes, given the canvas, the resources it reads and the frame values.
    pub(crate) fn resolve_size(&mut self, loaded: &Loaded, size: &Size) -> Result<Dims, u32> {
        let max = self.max_dimension;
        self.resolve_size_within(loaded, size, (max, max))
    }

    /// As [`Self::resolve_size`], with `max` the most each side takes.
    pub(crate) fn resolve_size_within(
        &mut self,
        loaded: &Loaded,
        size: &Size,
        max: Dims,
    ) -> Result<Dims, u32> {
        let canvas = self.canvas;
        match *size {
            Size::Pixels { width, height } => {
                let w = self.arg_at(loaded, canvas, width)?;
                let h = self.arg_at(loaded, canvas, height)?;
                Ok((pixels(w, max.0), pixels(h, max.1)))
            }
            Size::Scale { scale, of } => {
                let scale = self.arg_at(loaded, canvas, scale)?;
                let base = match of {
                    player_plan::Base::Canvas => canvas,
                    player_plan::Base::Resource(index) => {
                        match self.size_of(loaded, index as usize)? {
                            Some(dims) => dims,
                            // A loop item with no size yet stands in as the canvas.
                            None if matches!(
                                loaded.plan.resources.get(index as usize),
                                Some(Resource::Loop { .. })
                            ) =>
                            {
                                canvas
                            }
                            None => return Err(ERR_UNKNOWN_RESOURCE),
                        }
                    }
                };
                Ok((
                    pixels(f64::from(base.0) * scale, max.0),
                    pixels(f64::from(base.1) * scale, max.1),
                ))
            }
        }
    }
}

/// A size rounded up, to between one texel and `max`.
pub(crate) fn pixels(value: f64, max: u32) -> u32 {
    let rounded = round_up_size(value).max(1.0);
    if rounded >= f64::from(max) {
        max
    } else {
        rounded as u32
    }
}

/// How many levels a full mip chain of a texture of this size has.
pub(crate) fn mip_levels((width, height): Dims) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

pub(crate) fn align16(value: usize) -> usize {
    align_to(value, 16)
}

/// `value` rounded up to a multiple of `alignment`.
pub(crate) fn align_to(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

fn frame_slots(block: &Block) -> FrameSlots {
    let find = |name: &str| block.fields.iter().position(|f| f.name == name);
    FrameSlots {
        time: find("time"),
        delta: find("delta"),
        frame: find("frame"),
        resolution: find("resolution"),
        display_p3: find("display_p3"),
        simulation_delta: find("simulation_delta"),
    }
}

fn source_kind(
    source: &Source,
    plan: &Plan,
    loop_names: &[String],
    blocks: &[String],
    live: &[String],
) -> SourceKind {
    match source {
        Source::Iteration(id) => SourceKind::Iteration(loop_names.iter().position(|l| l == id)),
        Source::Block(id) => SourceKind::Block(blocks.iter().position(|b| b == id)),
        Source::Live(name) => SourceKind::Live(live.iter().position(|l| l == name)),
        Source::TextureSize(id) => {
            SourceKind::TextureSize(plan.resources.iter().position(|r| r.id() == id))
        }
        Source::BufferLength(id) => {
            SourceKind::BufferLength(plan.resources.iter().position(|r| r.id() == id))
        }
        Source::Uniform(_) => SourceKind::Uniform(None),
        _ => SourceKind::Plain,
    }
}

/// Writes a field's components into `region`, as the TypeScript player's `packBlock` does:
/// a scalar sets its first component and zeroes the rest, a list sets each component it has.
pub(crate) fn store_components(region: &mut [u8], field: &Field, values: &[f64]) {
    let at = field.offset as usize;
    let n = field.components as usize;
    let scalar_value = values.len() == 1;
    for i in 0..n {
        let value = if scalar_value {
            if i == 0 { values[0] } else { 0.0 }
        } else {
            values.get(i).copied().unwrap_or(0.0)
        };
        let offset = at + 4 * i;
        let Some(slot) = region.get_mut(offset..offset + 4) else {
            return;
        };
        let bytes = match field.scalar {
            Scalar::F32 => (value as f32).to_le_bytes(),
            Scalar::U32 => (value as i64 as u32).to_le_bytes(),
            Scalar::I32 => (value as i64 as i32).to_le_bytes(),
        };
        slot.copy_from_slice(&bytes);
    }
}

pub(crate) enum Visit<'a> {
    Pass(&'a player_plan::Pass),
    Loop(&'a player_plan::Loop),
    Copy,
}

/// Visits every loop and pass of `nodes`: a loop before its own passes.
pub(crate) fn visit(
    nodes: &[Node],
    f: &mut impl FnMut(Visit<'_>) -> Result<(), u32>,
) -> Result<(), u32> {
    for node in nodes {
        match node {
            Node::Pass(p) => f(Visit::Pass(p))?,
            Node::Copy(_) => f(Visit::Copy)?,
            Node::Loop(l) => {
                f(Visit::Loop(l))?;
                visit(&l.start, f)?;
                visit(&l.body, f)?;
                visit(&l.next, f)?;
            }
        }
    }
    Ok(())
}

/// Hashes uniform names (FNV-1a): short keys, nothing adversarial, and no random state to seed.
#[derive(Default)]
struct NameHasher(u64);

impl std::hash::Hasher for NameHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut hash = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &byte in bytes {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = hash;
    }
}

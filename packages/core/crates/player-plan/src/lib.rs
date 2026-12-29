//! A render plan as the player runs it. The editor's plan converts to this
//! (shader-graph's `player_plan`), so the player never sees the editor's types.
//! Resources, simulations, state textures and assets are named by index; the
//! ids of the frame program's sources stay strings, as the program names them.

pub mod file;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// The resource a pass writes to draw the frame: the last pass's target.
pub const TARGET: u32 = u32::MAX;

/// The most bytes a buffer takes: WebGPU's smallest guaranteed storage binding.
pub const MAX_BUFFER_BYTES: u32 = 128 << 20;

/// The most workgroups a dispatch has along an axis: WebGPU's smallest guaranteed limit.
pub const MAX_WORKGROUPS: u32 = 65535;

/// The most a compute pass covers along an axis with workgroups covering `texels` texels of it.
pub fn max_domain(texels: u32) -> u32 {
    MAX_WORKGROUPS.saturating_mul(texels.max(1))
}

/// A computed size rounded up to whole texels or elements. A product like `1000 * 0.1`
/// can land just past the whole number it means, by more the larger it is when a
/// factor is an `f32`. The slack stays under one, so a whole number is never lowered.
pub fn round_up_size(value: f64) -> f64 {
    (value - 1e-6f64.max(value.abs() * 1e-6).min(0.25)).ceil()
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Rgba16Float,
    Rg16Float,
    R16Float,
    Rgba32Float,
    Rg32Float,
    R32Float,
    Rgba8Unorm,
    Rgba32Uint,
    Rg32Uint,
    R32Uint,
    Rgba32Sint,
    Rg32Sint,
    R32Sint,
}

impl Format {
    /// Every format, in the order of their codes.
    pub const ALL: [Format; 13] = [
        Format::Rgba16Float,
        Format::Rg16Float,
        Format::R16Float,
        Format::Rgba32Float,
        Format::Rg32Float,
        Format::R32Float,
        Format::Rgba8Unorm,
        Format::Rgba32Uint,
        Format::Rg32Uint,
        Format::R32Uint,
        Format::Rgba32Sint,
        Format::Rg32Sint,
        Format::R32Sint,
    ];

    /// The format's code in commands: its index in `ALL`.
    pub fn code(self) -> u32 {
        Self::ALL.iter().position(|f| *f == self).unwrap_or(0) as u32
    }
}

/// A frame value's output: the register it's in, and one component of it (or all of it).
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRef {
    pub step: u32,
    pub reg: u32,
    pub component: Option<u8>,
}

/// A frame value a size or a time takes: a literal, or a value of the frame program.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arg {
    Literal(f64),
    Frame(FrameRef),
}

/// What a size is relative to: the canvas, or a resource's size.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Canvas,
    Resource(u32),
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Scale { scale: Arg, of: Base },
    Pixels { width: Arg, height: Arg },
}

/// Which of a state texture's two frames is read.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Previous,
    Current,
}

/// Which of a loop item's two textures is read, or its final value.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopRead {
    Current,
    Next,
    Final,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoEnd {
    Loop,
    Hold,
    Transparent,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playback {
    pub start: f64,
    pub speed: f64,
    pub end: VideoEnd,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum Resource {
    /// Drawn by a pass, then read; kept while its size and format stay the same.
    Transient {
        id: String,
        size: Size,
        format: Format,
        mips: bool,
    },
    /// An asset's image, or a video's frame at the project's time (or at `time`).
    Media {
        id: String,
        asset: u32,
        playback: Option<Playback>,
        time: Option<Arg>,
    },
    /// A block-rate array as a texture `length` texels wide (one row), written from
    /// the host's array `node`'s `handle` each frame.
    Array {
        id: String,
        node: String,
        handle: String,
        length: u32,
    },
    /// A simulation's state item, of the previous frame or this one.
    State {
        id: String,
        texture: u32,
        read: Read,
        format: Format,
        size: Size,
        simulation: u32,
    },
    /// An item of a loop: one of the two textures keeping it, or its final value.
    Loop {
        id: String,
        texture: u32,
        read: LoopRead,
        loop_: u32,
    },
    /// Read where nothing is: a transparent texture.
    Empty { id: String },
    /// The points of one person's one set a tracker finds, a buffer of `length` `vec4f` (position,
    /// depth and confidence; zero where a point isn't seen) that the host writes each frame
    /// (`Plan::trackers[tracker]`; `u32::MAX` for a tracker no model of which is on, which the
    /// buffer then is zero of). `set` is `frame_ir::tracking::Set::index`.
    Tracked {
        id: String,
        tracker: u32,
        person: u32,
        set: u32,
        length: u32,
    },
    /// A storage buffer of `length` elements, `stride` bytes each.
    Buffer {
        id: String,
        stride: u32,
        length: Arg,
    },
    /// A simulation's buffer, as a state texture is its texture: one of the pair `buffer`,
    /// numbered with the state textures.
    StateBuffer {
        id: String,
        buffer: u32,
        read: Read,
        stride: u32,
        length: Arg,
        simulation: u32,
    },
    /// A loop's buffer, one of the pair `buffer`, numbered with the loop textures.
    LoopBuffer {
        id: String,
        buffer: u32,
        read: LoopRead,
        stride: u32,
        loop_: u32,
    },
}

impl Resource {
    pub fn id(&self) -> &str {
        match self {
            Self::Transient { id, .. }
            | Self::Media { id, .. }
            | Self::Array { id, .. }
            | Self::State { id, .. }
            | Self::Loop { id, .. }
            | Self::Empty { id }
            | Self::Tracked { id, .. }
            | Self::Buffer { id, .. }
            | Self::StateBuffer { id, .. }
            | Self::LoopBuffer { id, .. } => id,
        }
    }
}

/// What a program's texture binding reads.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A resource: a transient, a media, or a loop item (by index into `resources`).
    Resource(u32),
    State {
        texture: u32,
        read: Read,
    },
    Empty,
    /// A buffer, by index into `resources`.
    Buffer {
        resource: u32,
        /// Set for a buffer the dispatch writes: what every four-byte word of
        /// it holds when the dispatch starts.
        fill: Option<u32>,
    },
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub source: Source,
    /// The frame block field holding the texture's mip level count, when the program reads it.
    pub levels: Option<String>,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    F32,
    U32,
    I32,
}

/// A field of a uniform block: its name, byte offset, scalar and component count.
/// The values block's fields also name the frame value they're written from.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub offset: u32,
    pub scalar: Scalar,
    pub components: u32,
    pub value: Option<FrameRef>,
}

/// A uniform block as the program lays it out: its byte size and fields.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Block {
    pub size: u32,
    pub fields: Vec<Field>,
}

/// A pass's part of a simulation: which simulation, and whether it's the start pass.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub simulation: u32,
    pub start: bool,
}

/// What a dispatch covers.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DispatchOver {
    /// The texels of the written resource at this index into the pass's `writes`.
    Write(u32),
    /// A size of its own.
    Size(Size),
}

/// How a compute pass is dispatched: over the texels of `over`, in workgroups
/// covering `texels` texels each.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dispatch {
    pub over: DispatchOver,
    pub texels: [u32; 2],
    /// The written textures cleared to transparent black before the dispatch,
    /// a bit each by index into the pass's `writes`.
    pub clear: u32,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    pub id: String,
    /// Its position in the order the passes run; its program's number in commands.
    pub index: u32,
    pub simulation: Option<Stage>,
    /// The resources it draws into: a colour attachment each for a render pass, a
    /// storage texture each for a compute pass, in the program's order.
    pub writes: Vec<u32>,
    /// The textures the program reads, in its order, then the buffers it
    /// reads and writes, in theirs.
    pub bindings: Vec<Binding>,
    pub frame: Block,
    pub uniforms: Block,
    pub values: Block,
    /// Set for a compute pass, which is dispatched rather than drawn.
    pub dispatch: Option<Dispatch>,
    /// Whether the pass only copies its one texture, texel for texel (a read of it at the texel
    /// being drawn, returned as it is). When it writes a loop's item, the player can give the
    /// item that texture instead of drawing the copy.
    pub copy: bool,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct LoopItem {
    pub texture: u32,
    pub format: Format,
    pub size: Size,
    /// Whether a compute pass writes it, so its textures are made as storage textures.
    pub storage: bool,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub id: String,
    /// Its position among the loops, in the order they start; the number its iterations are kept by.
    pub index: u32,
    pub iterations: Arg,
    pub max: u32,
    pub items: Vec<LoopItem>,
    pub buffers: Vec<LoopBuffer>,
    pub start: Vec<Node>,
    pub body: Vec<Node>,
    pub next: Vec<Node>,
}

/// A copy between buffers, as far as both reach, the rest of the target 0.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct BufferCopy {
    /// A buffer, by index into `resources`; `None` for all 0.
    pub source: Option<u32>,
    pub target: u32,
    /// Where the value here isn't 0, this buffer is copied instead.
    pub keep: Option<(u32, Arg)>,
    pub simulation: Option<Stage>,
}

/// A loop's buffer item, kept in a pair of buffers numbered with the loop textures.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct LoopBuffer {
    pub buffer: u32,
    pub stride: u32,
    /// Its elements.
    pub length: Arg,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Pass(Pass),
    Loop(Loop),
    Copy(BufferCopy),
}

/// What a tracker reads the picture of.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerSource {
    Camera,
    Video,
    Image,
}

/// How accurate, and how costly, the body model is.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerQuality {
    Lite,
    Full,
    Heavy,
}

/// The video a tracker reads: its playback, and the project time it shows at (`time`, a frame
/// value, when linked; else the project's time).
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackerVideo {
    pub playback: Playback,
    pub time: Option<Arg>,
}

/// Something that follows hands, a body or a face in a picture, and what it has to run: the
/// host measures the points (`frame_ir::tracking`) and gives them to the player each frame. Two
/// Body Tracking nodes with the same picture and settings are one tracker, and a model nothing
/// reads isn't listed as on.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Tracker {
    /// The part of its live names (`track.<id>.<person>...`).
    pub id: String,
    /// The media name of its picture: an asset's id, or a camera's (`camera:mirror:<device>`:
    /// the host gives its points in the picture as the camera shows it, mirrored or not).
    pub source: String,
    pub kind: TrackerSource,
    /// Set for a video: the seconds of it the frame shows (`Player::tracker_seconds`).
    pub video: Option<TrackerVideo>,
    /// The models to run: on, and read by some node of the plan.
    pub hands: bool,
    pub body: bool,
    pub face: bool,
    /// The sets of points the plan reads from it, of the models that are on, as
    /// `frame_ir::tracking::Set::index`: a face's points and its expressions are told apart.
    pub sets: Vec<u32>,
    pub quality: TrackerQuality,
    /// The most people to look for, from 1 to 4.
    pub people: u32,
    /// Whether to run on the graphics card (else the processor).
    pub gpu: bool,
    /// How much to steady the points, from 0 to 1: a frame value, as a Video's time is.
    pub smoothing: Arg,
}

#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plan {
    pub resources: Vec<Resource>,
    pub nodes: Vec<Node>,
    /// Uniform values by name, as the plan holds them.
    pub uniforms: Vec<(String, Vec<f64>)>,
    /// The assets media resources name, by index.
    pub assets: Vec<String>,
    /// The simulations, by index, and how many state textures and loop textures there are.
    pub simulations: Vec<String>,
    pub state_textures: u32,
    pub loop_textures: u32,
    pub loops: u32,
    pub passes: u32,
    /// The trackers whose values the plan reads, by index.
    pub trackers: Vec<Tracker>,
}

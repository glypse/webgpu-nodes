//! The frame program's executable form. A frame program is lowered to a
//! [`Program`] of steps over registers, which [`Program::run`] evaluates for a
//! frame. The block tier's program, [`block::BlockProgram`], is the same form
//! with the block tier's kinds added, run over a block of samples by
//! [`block::Program::run_block`]. The pixel tier's, [`pixel::PixelProgram`], adds
//! its own kinds and runs over a batch of pixels. A frame program names only frame
//! kinds, so the player that runs one links neither tier.

pub mod block;
mod dsp;
mod exec;
mod fft;
mod kernel;
pub mod live;
mod ops;
pub mod pixel;
mod program;
pub mod recording;
mod schedule;
pub mod tracking;
mod value;

pub use kernel::{
    BinaryInputs, BinaryOp, BitOp, BoolOp, CompareOp, Kernel, NaryOp, RoundOp, UnaryOp, VariadicOp,
};
pub use ops::{curve_map, index_switch_case, match_case, ramp_color};
pub use program::{
    BlockFn, Curve, Env, FIXED_INPUTS, FRAME_SLOT_WIDTH, FrameKind, In, InputSlot, IterationFn,
    LiveFn, Operand, Pick, PickCase, PickMode, Ramp, RampStop, Ref, Repeat, RepeatItem, Reuse, Run,
    Source, StepKind, TextureSizeFn, source_value, write_slot,
};
pub use schedule::Schedule;

/// A frame program: its steps are frame kinds only.
pub type Program = program::Program<FrameKind>;
/// One step of a frame program.
pub type Step = program::Step<FrameKind>;
pub use value::{LANES, Lanes, Scalar, Ty, Value, coerce, convert, fit, zip, zip_lanes};

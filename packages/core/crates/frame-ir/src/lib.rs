//! The frame program's executable form. A frame program is lowered to a
//! [`Program`] of steps over registers, which [`Program::run`] evaluates for a
//! frame. The block tier's program, [`block::BlockProgram`], is the same form
//! with the block tier's kinds added, run over a block of samples by
//! [`block::Program::run_block`]. A frame program names only frame kinds, so
//! the player that runs one doesn't link the block tier.

pub mod block;
mod dsp;
mod exec;
mod fft;
mod kernel;
mod ops;
mod program;
mod schedule;
mod value;

pub use kernel::{
    BinaryInputs, BinaryOp, BitOp, BoolOp, CompareOp, Kernel, NaryOp, RoundOp, UnaryOp, VariadicOp,
};
pub use ops::{curve_map, index_switch_case, match_case, ramp_color};
pub use program::{
    BlockFn, Curve, Env, FIXED_INPUTS, FRAME_SLOT_WIDTH, FrameKind, In, InputSlot, Inputs,
    IterationFn, Operand, Pick, PickCase, PickMode, Ramp, RampStop, Ref, Repeat, RepeatItem, Run,
    Source, StepKind, TextureFn, TextureSizeFn, source_value, write_slot,
};
pub use schedule::Schedule;

/// A frame program: its steps are frame kinds only.
pub type Program = program::Program<FrameKind>;
/// One step of a frame program.
pub type Step = program::Step<FrameKind>;
pub use value::{LANES, Lanes, Scalar, Ty, Value, coerce, convert, fit, zip, zip_lanes};

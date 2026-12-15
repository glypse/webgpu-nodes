//! The frame program's executable form. A frame program is lowered to a
//! [`Program`] of steps over registers, which [`Program::run`] evaluates for a
//! frame. The block tier's program is the same form, run over a block of
//! samples by [`Program::run_block`]. The editor's compiler and the player
//! both run this code.

pub mod block;
mod dsp;
mod exec;
#[cfg(feature = "fft")]
mod fft;
mod kernel;
mod ops;
mod program;
mod value;

pub use kernel::{
    BinaryInputs, BinaryOp, BitOp, BoolOp, CompareOp, Kernel, NaryOp, RoundOp, UnaryOp, VariadicOp,
};
pub use ops::{curve_map, index_switch_case, match_case, ramp_color};
pub use program::{
    BlockFn, Curve, Env, FIXED_INPUTS, FRAME_SLOT_WIDTH, In, InputSlot, IterationFn, Kind, Operand,
    Pick, PickCase, PickMode, Program, Ramp, RampStop, Ref, Repeat, RepeatItem, Run, Source, Step,
    TextureSizeFn, Wave, source_value, write_slot,
};
pub use value::{LANES, Lanes, Scalar, Ty, Value, coerce, convert, fit, zip, zip_lanes};

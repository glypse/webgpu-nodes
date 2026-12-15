//! The frame program's executable form. A frame program is lowered to a
//! [`Program`] of operations over registers, which [`Program::run`] evaluates.
//! The editor's compiler and the player both run this code.

pub mod block;
mod exec;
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
    TextureSizeFn, source_value, write_slot,
};
pub use value::{LANES, Lanes, Scalar, Ty, Value, coerce, convert, fit, zip, zip_lanes};

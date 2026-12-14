//! Describing groups in Rust: nodes are added to a `GroupBuilder`, which
//! checks them against the node registry and produces the group's document.

pub mod describe;
mod error;
mod group;
mod ids;
mod interface;
mod operand;
mod spec;

pub use error::{BuildError, BuildErrors, ErrorKind};
pub use group::{
    CustomWgsl, Finished, Frame, GroupBuilder, Node, NodeBuilder, OpSignature, OpenZone, Raw,
    RenderItem, RenderOptions, RepeatBody, RepeatItem, Repeated, ResolvedGroup, Resolver, Size,
    Source, Switch, op_signatures,
};
pub use ids::{handle_id, stable_id};
pub use interface::{EnumRef, Input, Output, TypeVar, Variant};
pub use operand::{Operand, Operands, Ref, vector};
pub use spec::{GroupSpec, InputIds};

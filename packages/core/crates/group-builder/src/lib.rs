//! Describing groups in Rust: nodes are added to a `GroupBuilder`, which
//! checks them against the node registry and produces the group's document.

mod entry;
mod error;
mod group;
mod ids;
mod interface;
mod operand;
mod spec;

pub use entry::{Menu, check_entry, check_entry_with, entry_of, set_whole_library_checks};
pub use error::{BuildError, BuildErrors, ErrorKind};
pub use group::{
    CustomCompute, CustomWgsl, Finished, Frame, GroupBuilder, Node, NodeBuilder, OpenZone, Raw,
    RenderItem, RenderOptions, RepeatBody, RepeatItem, Repeated, ResolvedGroup, Resolver, Shown,
    Size, Source, Switch, ZoneNode, settle_shown, verify_types_from_nothing,
};
pub use ids::{handle_id, stable_id};
pub use interface::{EnumRef, Input, Output, TypeVar, Variant};
pub use operand::{Operand, Operands, Ref, vector};
pub use spec::{GroupSpec, InputIds};

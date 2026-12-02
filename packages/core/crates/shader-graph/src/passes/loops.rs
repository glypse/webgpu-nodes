//! A Repeat Passes zone's items: the texture pairs keeping them between iterations.

use serde::Serialize;

use super::simulation::{SimulationRef, SimulationState, StateItem};
use super::textures::{TextureFormat, TextureSize};

/// A Repeat Passes zone as computed at a path, by its input's id.
pub type LoopRef = SimulationRef;

/// A loop's items, as computed at its instance: the same as a simulation's.
pub type LoopState = SimulationState;

/// Which texture of an item's pair is read. During an iteration `Current`
/// holds the item's value and `Next` receives its next one; after the loop
/// `Final` is the value it ended with, the initial one when there were no
/// iterations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LoopRead {
    Current,
    Next,
    Final,
}

impl LoopRead {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Next => "next",
            Self::Final => "final",
        }
    }
}

/// What a loop's passes compute: the items' initial values, or their next ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopStage {
    Start,
    Next,
}

/// An item of a Repeat Passes zone as one of its reads: the texture pair
/// keeping it, read in `read`'s moment.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopSource {
    pub id: String,
    /// The texture pair keeping it (see `loop_texture_id`), whichever is read.
    pub texture: String,
    pub read: LoopRead,
    pub format: TextureFormat,
    pub size: TextureSize,
    pub loop_ref: LoopRef,
}

/// The read of a loop item, of its item's texture pair.
pub fn loop_source(loop_ref: &LoopRef, item: &StateItem, read: LoopRead) -> LoopSource {
    LoopSource {
        id: loop_read_id(&item.texture, read),
        texture: item.texture.clone(),
        read,
        format: item.format,
        size: item.size.clone(),
        loop_ref: loop_ref.clone(),
    }
}

/// The id of the Repeat Passes zone `zone` as computed at `path`: the path's ids then the zone's, joined with `/`.
pub fn loop_id(path: &[String], zone: &str) -> String {
    path.iter()
        .map(String::as_str)
        .chain([zone])
        .collect::<Vec<_>>()
        .join("/")
}

/// The id of the texture pair keeping an item of a loop instance.
pub fn loop_texture_id(loop_ref: &LoopRef, item: &str) -> String {
    format!("loop:{}:{item}", loop_ref.id())
}

/// The id of the resource a read of an item's texture pair is.
pub fn loop_read_id(texture: &str, read: LoopRead) -> String {
    format!("{texture}:{}", read.id())
}

/// The frame source giving the iteration a loop, named by its id, is at.
pub fn iteration_source(loop_id: &str) -> String {
    format!("iteration:{loop_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_ids_name_the_item_and_the_read() {
        let loop_ref = SimulationRef {
            path: vec!["g".into()],
            zone: "z".into(),
        };
        assert_eq!(loop_texture_id(&loop_ref, "acc"), "loop:g/z:acc");
        assert_eq!(
            loop_read_id("loop:g/z:acc", LoopRead::Final),
            "loop:g/z:acc:final"
        );
        assert_eq!(iteration_source("g/z"), "iteration:g/z");
        assert_eq!(loop_id(&["g".into()], "z"), "g/z");
        assert_eq!(loop_id(&[], "z"), "z");
    }
}

//! The player's native renderer: draws what `player-core` records, with wgpu.
//!
//! A `Renderer` owns a device and queue. `compile` turns a `PlanInput` (a loaded
//! player core, its passes' shaders and the media files) into a `CompiledPlan`,
//! and `draw` records one frame of it and carries the commands out. The frame goes
//! to a texture the player makes for reading back (`CompiledPlan::presented`, read
//! with `read_rgba8`) or to a surface texture the caller owns. No windowing here.

mod error;
mod frame;
mod media;
mod plan;
mod project;
mod renderer;
mod shader;
mod slots;
mod texture;

pub use error::Error;
pub use frame::FrameRequest;
pub use plan::{CompiledPlan, PlanInput};
pub use project::{Project, shaders_from_render};
pub use renderer::Renderer;
pub use shader::{
    Address, BlockBinding, BufferBinding, Entries, Filter, PassShader, SampleType, SamplerBinding,
    StorageBinding, TextureBinding,
};
pub use texture::Texture;

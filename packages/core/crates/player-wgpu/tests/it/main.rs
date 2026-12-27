//! The integration tests of `player-wgpu` as one program, so the core is linked once.
//! Run one module with `cargo nextest run --workspace --test it <module>::`.

mod buffers;
mod gpu_fixtures;
mod gpu_memory_native;
mod gpu_passes;
mod pass_timing;

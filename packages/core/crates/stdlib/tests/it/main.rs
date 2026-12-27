//! The integration tests of `stdlib` as one program, so the core is linked once.
//! Run one module with `cargo nextest run --workspace --test it <module>::`.

mod blend;
mod blend_wgsl;
mod block_match;
mod builder;
mod compute;
mod descriptions;
mod fixtures;
mod generated;
mod nonfinite;
mod pixel_sort;
mod refs;
mod wgsl;

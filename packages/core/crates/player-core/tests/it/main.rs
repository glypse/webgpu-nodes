//! The integration tests of `player-core` as one program, so the core is linked once.
//! Run one module with `cargo nextest run --workspace --test it <module>::`.

mod generated_reader;
mod live;
mod reuse;
mod tracking_time;

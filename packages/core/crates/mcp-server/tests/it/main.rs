//! The integration tests of `mcp-server` as one program, so the core is linked once.
//! Run one module with `cargo nextest run --workspace --test it <module>::`.

mod live;
mod stdio;

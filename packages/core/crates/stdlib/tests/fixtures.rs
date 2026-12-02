//! The agreement tables in `fixtures/nodes`, each case evaluated on the CPU.
//! The harness is shader-graph's (`tests/nodes.rs`), run here on the library
//! these groups build, so `cargo test -p stdlib` checks the groups' CPU
//! results against the same tables the other crates check.

#[path = "../../shader-graph/tests/nodes.rs"]
mod nodes;

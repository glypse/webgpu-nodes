# group-builder

Describes node groups in Rust: nodes are added to a `GroupBuilder`, which checks each against the node registry and produces the group's document with stable ids (SHA-1 of the group id and the order things are added, so building twice gives the same file).

- `src/group.rs`: `GroupBuilder`, `NodeBuilder`, `Switch`, `Frame`, zones (`start_zone` and `zone_item` for items one at a time; `open_zone`, `repeat`, `simulation`), `render_texture`, `call_resolved` (a group call with its keys known), `output_of` (an output of a socket's node). `finish` splits each fan-out at a reroute.
- `src/interface.rs`: `Input` (enums and toggles included), `Output`, `Variant`, `TypeVar`, `EnumRef`. `src/operand.rs`: `Ref` and `Operand`.
- `src/spec.rs`: `GroupSpec`, the standard library's description of a group. `src/build.rs` in `stdlib` builds these.
- `src/describe.rs`: `Describer`, the call-by-call driver the TypeScript facade uses: each method is one call of `GroupBuilderHandle` (method names and arguments as the WebAssembly binding has them), and `finish` checks the group as an import does. Both the WebAssembly class (`crates/wasm/src/groups.rs`) and the MCP server's QuickJS class wrap it.
- `src/error.rs`: every mistake the builder reports, collected and named by group.
- `tests/op_table.rs`: writes `src/generated/GroupOps.ts`, the node types `op` takes.

The same builder is driven from TypeScript through the WebAssembly bindings (`crates/wasm/src/groups.rs`, the facade in `src/groups/`) and by `run_script` in the MCP server (`crates/mcp-server/src/script/`). The reverse, a group written as TypeScript, is `shader-graph`'s `graph/group_source.rs`: it must emit calls in the order the builder makes nodes, or ids and versions change. The round trip (`src/groups/roundtrip.test.ts`) checks every standard library group.

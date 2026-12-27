# group-builder

Describes node groups in Rust: nodes are added to a `GroupBuilder`, which checks each against the node registry and produces the group's document with stable ids (SHA-1 of the group id and the order things are added, so building twice gives the same file).

- `src/group.rs`: `GroupBuilder`, `NodeBuilder`, `Switch`, `Frame`, zones (`start_zone` and `zone_item` for items one at a time; `open_zone`, `repeat`, `simulation`), `render_texture`, `call_resolved` (a group call with its keys known), `output_of` (an output of a socket's node). `type_of` asks a model whose root gains what the group has gained since the last question (`edit_root_for_types`), so only the types a new node or link can change are worked out again; `verify_types_from_nothing` makes each answer also come from a model made from nothing, for tests. `finish` splits each fan-out at a reroute.
- `src/interface.rs`: `Input` (enums and toggles included), `Output`, `Variant`, `TypeVar`, `EnumRef`. `src/operand.rs`: `Ref` and `Operand`.
- `src/spec.rs`: `GroupSpec`, the standard library's description of a group. `src/build.rs` in `stdlib` builds these.
- `src/entry.rs`: `entry_of` turns a finished group into its `GroupEntry` (the menu entry an import takes), and `check_entry` and `check_entry_with` check it as a project places it.
- `src/error.rs`: every mistake the builder reports, collected and named by group.

Group text (`crates/group-text`) lowers its groups to this builder, so the two reject the same things.

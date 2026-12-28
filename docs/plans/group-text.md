# Group text: open work

The language is specified in `docs/group-text.md`; its crate is `packages/core/crates/group-text`. What follows is not built or not settled.

## Placement attributes

Group bodies are laid out automatically. `@at(x, y)` on a binding could pin a node, and `@place(above = selection)` or `@place(right_of = name)` place one relative to something, for an agent that says where it put things. Placement would be printed only for a node that was pinned. Nothing parses these today.

## Generated sources read as generated code

A group whose numbers come from a Rust formula has its `.wgn` written by `stdlib`'s `generate.rs` from a description in `crates/stdlib/src/groups/`. The sources are valid and tested, but they read worse than the Rust they came from:

- Names come from node types (`mul_value2`, `add_value3`, `constant5`). The printer should keep the names the author gave in the description.
- Per-component arithmetic from the describer's loops, where the group text would say `rgb * alpha`.
- A repeat zone is written once per kernel with its taps looped, never `@unroll`.

Starting points: `crates/stdlib/src/generate.rs`, `crates/stdlib/src/groups/`, the printer in `crates/shader-graph/src/graph/group_text.rs`. The ids of nodes follow from the order of `let`s, so renaming alone keeps them; reordering changes node ids and so the version refs of the groups.

## A zone's state output without a type

`out color = total` with `state total: vec4f = …` may type the output as `f32`, so a caller's `.x` fails. Writing `out color: vec4f` avoids it. The rule to check: a zone output's type should come from its state item, not its first use. Not checked against the current code.

## Accepting spellings from data

The accepted spellings in `docs/group-text.md` came from asking agents of several providers to write groups from `SKILL.md` and the catalog alone. Repeating that is how further spellings get accepted: log each refused alternative with its error code and the refused text, and accept one only when it comes up across providers, maps to exactly one thing and is syntax rather than vocabulary. No log or harness for this is in the repository. Errors that tests of that kind showed to be unclear (a zone written as a value, an input's parts in the wrong order) say the fix today; what remains are the models' own habits, such as `atan(y, x)` for `atan2` and rebinding an input's name.

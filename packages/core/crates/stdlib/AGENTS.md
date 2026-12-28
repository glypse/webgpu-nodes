# stdlib agent notes

Builds the standard library's groups from their group text sources into `crates/shader-graph/src/library/*.json`. The JSON is only an output: never edit it by hand.

## Sources

- `groups/<family>/<id>.wgn`: one group per file, named by its id, in group text (`crates/group-text`; the language's spec is `docs/group-text.md`). A family is a folder.
- A group calls any library group, or one of the sources. `src/source.rs` builds the files in dependency order: a file builds once the groups it calls have.
- Generated sources: a group whose numbers come from a Rust formula or table has its source written by `src/generate.rs`, from its description in `src/groups/`. Its first line is a header saying so; edit the description, never the file.

## Modules

- `src/source.rs`: finds the sources and builds them into entries, failing with the errors of what can't build.
- `src/build.rs`: `BuiltGroup` (the bare id and the built `GroupEntry`, nodes at the origin until the layout places them), `describe` (a Rust description, calls resolved by a resolver) and `library_group` (the resolver for library groups).
- `src/generate.rs`: a description printed as its source (`text`), the source of an id (`source_path`), writing the generated sources (`write`).
- `src/groups/`: the descriptions of the generated groups; `all()` lists them. Helpers are the builders they share. Matrices come from `graph_math::color`.
- `src/json.rs`: the file's text (tabs, scalar arrays on one line, whole floats as integers) and its value; `unplaced` zeroes node positions.
- `src/files.rs`: reading and writing library files, listing a new file in `library.rs`' `IDS`, and `update_refs` (rewrites refs to rebuilt groups in files that aren't built from a source here, until none moves, and in `packages/core/src/scenes/*.json`).
- `src/validate.rs`: compiles a node of each group for every combination of enum values and type variables (every pair of them, for a group with over `MAX_COMBINATIONS`) and validates the WGSL with naga.
- `src/layout.rs`: `layout_headless`, through `GraphModel::layout_document`: the layout in `shader-graph/src/layout/`, no browser or editor.
- `src/main.rs`: the `stdlib` command.
- Tests, those whose names don't say enough: `tests/it/wgsl.rs` (each group's WGSL for each enum and type-variable case, against the hashes in `tests/wgsl/`; `UPDATE_WGSL=1` rewrites them and keeps the normalised text in the test's temporary directory for the diff); `tests/it/descriptions.rs` (library files match a build of the sources, every source is a library file, building twice is identical, every group validates as WGSL); `tests/it/compute.rs` (the compute groups evaluated on images made by throwaway groups); `tests/it/generated.rs` (each generated source is what its description prints, and each description has a source; `regenerate` is ignored and writes them); `tests/it/builder.rs` (the describing API, with throwaway groups); `tests/it/fixtures.rs` (the library's groups on the shared fixtures, through shader-graph's harness); `tests/it/blend_wgsl.rs` (a blend mode's program carries only that mode's code).

## Writing a group

Write `groups/<family>/<id>.wgn`, then `cargo run -p stdlib`: it builds the sources whose library file drifted, and rewrites refs to them. `--all` rebuilds every group, positions included; `--dry` validates and reports, writing nothing.

## Generated groups

To add one, describe it in `src/groups/` (a `GroupSpec` in `all()`), then `cargo test -p stdlib --test it -- --ignored generated::regenerate` writes its source. Run `cargo test -p stdlib` after any change: it fails when a generated source is stale.

## Library rules

- A group written in the language must never compile to slower WGSL than the same group built another way. Where the Rust builder got speed from generating nodes, the model has a feature instead (`@unroll` zones, folding in codegen), so the editor, agents and the library share it. `tests/it/wgsl.rs` records every group's WGSL: a difference has to be explained, and one that could cost time is measured against `docs/plans/perf-baselines.md`.
- A table of numbers derived by a formula (simplex orientation matrices, bicubic coefficients, a blur's reach) is computed in Rust in `f64` and written into the `.wgn` by a generated source. A number round-trips exactly: the printer writes the shortest text that parses back to the same `f64`, and codegen emits `f32(…)` of it, one rounding.
- Blend modes (`std-blend`): the W3C Compositing and Blending Level 1 spec (https://www.w3.org/TR/compositing-1/) defines Normal, Multiply, Screen, Overlay, Darken, Lighten, Color Dodge, Color Burn, Hard Light, Soft Light, Difference, Exclusion and the four non-separable modes. Linear Dodge (Add), Linear Burn, Vivid Light, Linear Light, Pin Light, Hard Mix, Subtract, Divide, Darker Color and Lighter Color are written from Photoshop's published behaviour. `tests/it/blend.rs` holds the reference formulas and does not read the group's source or WGSL.
- Pixel sort (`std-pixel-sort`): the shapes other than straight radix sort in a Repeat Passes zone. Writing the loops out was slightly faster to draw but generates over twice the passes and a half more process memory, because each loop copies its buffer at the end of an iteration; it was not done. Names that would collide between a variant and an input: `key_image` is the key texture input, `mask_out` the mask output.

## Gotchas

- A group's version is the hash of its definition without positions; positions change only when the layout runs (`--all`), so a layout change alone leaves committed files as they are until then.
- A group can only call groups that are sources or library groups; a call to itself is a cycle.
- A match needs a case for every variant of its enum unless `Switch::partial()` says otherwise (for variants the group's types rule out).

## Dependencies

- `shader-graph` (registry, document types, layout, library versions), `group-text` (building sources), `group-builder` (the describing API of generated groups), `graph-math`, `naga`, `clap`, `serde_json` (`float_roundtrip`, `preserve_order`), `anyhow`, `thiserror`, `serde`.
- Dev-dependency: `tempfile` (the bundle rewrite test).

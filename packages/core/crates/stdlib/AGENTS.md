# stdlib agent notes

Builds the standard library's groups from their group text sources into `crates/shader-graph/src/library/*.json`. The JSON is only an output: never edit it by hand.

## Sources

- `groups/<family>/<id>.wgn`: one group per file, named by its id, in group text (`crates/group-text`; the language's spec is `docs/plans/group-text.md`). A family is a folder.
- A group calls any library group, or one of the sources. `src/source.rs` builds the files in dependency order: a file builds once the groups it calls have.
- Generated sources: a group whose numbers come from a Rust formula or table has its source written by `src/generate.rs`, from its description in `src/groups/`. Its first line is a header saying so; edit the description, never the file.

## Modules

- `src/source.rs`: finds the sources and builds them into entries, failing with the errors of what can't build.
- `src/build.rs`: `BuiltGroup` (the bare id and the built `GroupEntry`, nodes at the origin until the layout places them), `describe` (a Rust description, calls resolved by a resolver) and `library_group` (the resolver for library groups).
- `src/generate.rs`: a description printed as its source (`text`), the source of an id (`source_path`), writing the generated sources (`write`).
- `src/groups/`: the descriptions of the generated groups; `all()` lists them. Helpers are the builders they share. Matrices come from `graph_math::color`.
- `src/json.rs`: the file's text (tabs, scalar arrays on one line, whole floats as integers) and its value; `unplaced` zeroes node positions.
- `src/files.rs`: reading and writing library files, listing a new file in `library.rs`' `SOURCES`, and `update_refs` (rewrites refs to rebuilt groups in files that aren't built from a source here, until none moves, and in `packages/core/src/scenes/*.json`).
- `src/validate.rs`: compiles a node of each group for every combination of enum values and type variables (every pair of them, for a group with over `MAX_COMBINATIONS`) and validates the WGSL with naga.
- `src/layout.rs`: `layout_headless`, through `GraphModel::layout_document`: the layout in `shader-graph/src/layout/`, no browser or editor.
- `src/main.rs`: the `stdlib` command.
- Tests, those whose names don't say enough: `tests/it/wgsl.rs` (each group's WGSL for each enum and type-variable case, against the hashes in `tests/wgsl/`; `UPDATE_WGSL=1` rewrites them and keeps the normalised text in the test's temporary directory for the diff); `tests/it/descriptions.rs` (library files match a build of the sources, every source is a library file, building twice is identical, every group validates as WGSL); `tests/it/compute.rs` (the compute groups evaluated on images made by throwaway groups); `tests/it/generated.rs` (each generated source is what its description prints, and each description has a source; `regenerate` is ignored and writes them); `tests/it/builder.rs` (the describing API, with throwaway groups); `tests/it/fixtures.rs` (the library's groups on the shared fixtures, through shader-graph's harness); `tests/it/blend_wgsl.rs` (a blend mode's program carries only that mode's code).

## Writing a group

Write `groups/<family>/<id>.wgn`, then `cargo run -p stdlib`: it builds the sources whose library file drifted, and rewrites refs to them. `--all` rebuilds every group, positions included; `--dry` validates and reports, writing nothing.

## Generated groups

To add one, describe it in `src/groups/` (a `GroupSpec` in `all()`), then `cargo test -p stdlib --test it -- --ignored generated::regenerate` writes its source. Run `cargo test -p stdlib` after any change: it fails when a generated source is stale.

## Gotchas

- A group's version is the hash of its definition without positions; positions change only when the layout runs (`--all`), so a layout change alone leaves committed files as they are until then.
- A group can only call groups that are sources or library groups; a call to itself is a cycle.
- A match needs a case for every variant of its enum unless `Switch::partial()` says otherwise (for variants the group's types rule out).

## Dependencies

- `shader-graph` (registry, document types, layout, library versions), `group-text` (building sources), `group-builder` (the describing API of generated groups), `graph-math`, `naga`, `clap`, `serde_json` (`float_roundtrip`, `preserve_order`), `anyhow`, `thiserror`, `serde`.
- Dev-dependency: `tempfile` (the bundle rewrite test).

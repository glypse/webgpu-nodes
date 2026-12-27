# Saved format schema

`project.schema.json` and `groups.schema.json` are the JSON Schema (draft 2020-12) of a saved project (`GraphProject`) and of an exported groups file (`GroupsFile`). They are generated from the Rust types by the serde derives, so the schema describes what the core reads and writes.

`command.schema.json` describes the `{ kind, args }` commands `GraphModel::apply` takes, `query.schema.json` the queries it answers, and `query-results.schema.json` the answer of each query kind, keyed by the kind. Unknown fields are refused. Each variant's description says what it does.

Regenerate after changing those types:

```bash
cargo test -p shader-graph --test it export_schema::
```

`schemas_are_up_to_date` fails when a checked-in schema no longer matches the types.

## Rules the JSON Schema can't express

The core checks these after parsing, in `crates/shader-graph/src/graph/validate.rs` (`schema_issues` for the first group, `project_issues` for the rest). A file that breaks one is rejected.

- Custom WGSL sockets: every input and output label is a WGSL name (not `_`, no `__` prefix, not a reserved word, not a `vecN`/`matN` type name), and the labels are unique across inputs and outputs together.
- Ramp stops: every id matches `stop-` followed by 1 to 9 digits, and no two stops of a ramp share an id.
- Assets: the mime type is `image/…`, `video/…` or `audio/…` and is not `image/svg+xml`, its kind follows the mime type, the id is alphanumeric, `_` or `-`, the hash is 64 lowercase hex digits, and the `file` is `<id><ext>` in its kind's folder under `assets/`, where `<ext>` is empty or a lowercase extension of 1 to 8 letters or digits.
- Settings: the canvas sides are 1 to 8192 and the frame rate is 1 to 240.
- Size limits (`crates/shader-graph/src/graph/limits.rs`): counts of definitions, nodes, edges, list items, assets and string lengths, the most cases and iterations, and the byte size of the file. The schema doesn't carry them.
- Node types: each must be a known node type, and each group reference must resolve to a definition. Which fields apply to a node depends on its type, and the schema doesn't tie them together.
- Groups: no cycle among definitions, nesting no deeper than the group depth limit, and no group node that instances the root.

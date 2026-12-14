# mcp-server

`webgpu-nodes-mcp`: a stdio MCP server (rmcp 3, MCP spec 2026-07-28) that opens, edits, saves and renders projects in one native process. It links `shader-graph` and `player-wgpu` directly, with no WASM or JS. Agent-facing usage is in `SKILL.md`.

## Layout

- `src/main.rs`: starts the stdio transport.
- `src/server.rs`: the tools (`#[tool_router]`), their argument types and annotations. Handlers only parse arguments and forward to the project thread.
- `src/session.rs`: `Session` (the open project and the lazily made renderer), file reading and writing (`.wgnodes` bundle or project JSON), and `Worker`, the thread that owns the session.
- `src/view.rs`: compact answers: `project_info`, the batch apply and its diff (from the patch), catalog search lines, `graph_read` (its group text from the core's `documentAsText` or `groupAsText`, or paged JSON), and `diagnostics` (the core's `diagnostics` query, with the asset files it has read).
- `src/render.rs`: one frame through the core's render plan, `player-core` and `player-wgpu`, as a PNG.
- `src/component.rs`: `export_component`. The core makes every file (`export_project`); this writes them with the assets' bytes and a `manifest.json`. Inline mode is refused: the inline player bundle is only built by the editor (`player:build-inline`), so it's not available here.
- `src/script/`: `run_script`. `mod.rs` runs a script and formats its reply; `host.rs` is the QuickJS host: the loader (only `@webgpu-nodes/groups` resolves), the sandbox limits, the native `GroupBuilderHandle` class (the WebAssembly binding's methods over `group_builder::describe::Describer`), `apply` and `console`. `strip.rs` strips types with the Oxc crates and keeps a source map for error lines. `embedded.rs` embeds `packages/core/src/groups/*.ts` with `include_str!`; its test fails if a facade file is added or left out.
- `src/groups.rs`: `groups_list`, `groups_export` and `groups_import`, over the core's `export_group`, `read_groups`, `pack_bundle` and the `importGroups` command (applied as a batch, so it's one undo step).
- `src/live.rs`: the live bridge. A WebSocket on 127.0.0.1 (`--live-port`, default 47821, 0 is off), origin allow-list (`--allow-origin`), the pairing code, the one attached page, and request/answer matching. The wire format is `LIVE.md`; `Live` is shared by the tools and the connection tasks.
- `src/live_ops.rs`: the tools' answers while a page is attached. Each asks the page for what it needs and formats it as the headless session does. Catalog, graph and info reads build a throwaway model from the page's project JSON on the project thread.
- `tests/stdio.rs`: drives the built binary over stdio with rmcp's client (live bridge off). `tests/live.rs`: the bridge over a real socket, with a mock page on its own thread running a real `GraphModel`. `tests/fixtures/solid.json`: a two-node project (a colour into the output).

## Rules

- `GraphModel` is not `Send` (it holds `Rc`s), so every model and renderer call runs on the project thread through `Worker::run`. Tool futures hold no model.
- `graph_apply` sends one `Batch` command to the core, which applies it all or nothing as one undo step, with refs resolved there (`graph/batch.rs`). `dry_run` is the batch's `dryRun`: the core restores the model, and the diff is read from the patch it returned.
- Session commands (`loadFromString`, `undo`, `redo`, gestures, `recordHistory`, `markSaved`) are refused in `graph_apply`; they have their own tools.
- Errors are tool errors (`isError`) whose text says the fix. Don't return a bare internal message.
- Read-only tools carry `read_only_hint = true`. Only `render`, `graph_read`, `catalog_search`, `project_info`, `diagnostics`, `groups_list`, `live_status` and `live_attach_wait` are read-only. `export_component`, `groups_export` and `groups_import` write files or change the project, so they aren't.
- While a page is attached, the project tools go to it (`live_ops.rs`), not the headless session. `document` reads, `render` with `document`, and the file-only tools (`project_open`, `export_component`, `groups_*`) stay headless or are refused. `Server::begin` runs first in every tool: it drops the headless project after a disconnect and attaches the notices (disconnect, changes made in the editor) to the answer.
- Changing `LIVE.md` means changing `live.rs` and the page side together. The page side lives in the editor, outside this crate.
- `run_script` batches the groups it defines (`importGroups`, one per `defineGroup`) and the commands it `apply`s, in script order, through `view::apply`, so refs work across them. Nothing is applied when the script fails. The facade's backend is set by `src/groups/index.ts` (WebAssembly) or by the host, through `src/groups/backend.ts`.
- Tool descriptions stay short; the workflow and examples belong in `SKILL.md`.
- Assets' bytes live in `Loaded::files` and are never read through the model. A JSON project reads its assets from the folder beside it; a bundle carries them.
- Rendering needs a GPU adapter. Without one, `render` fails with a message that says so and the other tools keep working.

## Tests

`cargo test -p mcp-server` builds the binary and runs `tests/stdio.rs` (`run_script_*` covers the script sandbox, errors and the batch), including the component export (its `project.bin` is loaded with `player-wgpu`) and the groups round trip export → new project → import → `catalog_search`. The render check prints SKIP and passes when wgpu finds no adapter. `tests/live.rs` covers the live bridge: a wrong code, a wrong origin, a second page, `graph_apply` going to the page, and falling back to headless on disconnect.

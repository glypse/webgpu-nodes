# Agents and the TypeScript group builder

Two linked features: an MCP server so AI agents (headless or not) can work on a user's project, and a way to define node groups in TypeScript without the Rust toolchain. Both rest on one change to the core: a stable, schema-described operation layer.

## 1. Core: one operation layer for the editor, agents and scripts

Today `GraphModel.apply` takes about 120 `Command` kinds and `read` about 60 `Query` kinds, as JSON, and ts-rs generates TS types for commands. That is almost the right surface; it lacks what an agent needs to use it safely and cheaply.

- **Schemas.** Generate JSON Schema (schemars) for `Command`, `Query` and query results, next to the existing project and groups schemas. Commands get `deny_unknown_fields`, so a misspelled field is an error, not silently ignored. Query results get generated TS types too.
- **Transactions with references.** A `Batch { ops, dryRun }` command: all-or-nothing, one undo step, and ops may name what earlier ops created (`{ "ref": "noise" }` for a node added two ops earlier). An agent can then build and wire a whole group in one call. It returns one compact diff, the new ids by ref, and diagnostics.
- **Diagnostics as a query.** WGSL/codegen errors, invalid links, compatibility per renderer, in one result an agent can read.
- **A compact text view of a graph** for agents (tokens matter): one line per node, `n3 Add<f32> a=n1.x b=0.5 → n5.color`, with group interfaces and zones. Generated in Rust, the inverse of nothing: agents write through ops, read through this.
- **Move what's still in TS into core**, per the Rust direction: pane-layout edits (split, join, dock in `screen.ts`), bundle packing (`packBundle`), and the export options a project remembers.

## 2. MCP server

### Shape

One server, `webgpu-nodes-mcp`, a stdio process (Bun, published on npm so `bunx`/`npx` runs it), with two backends behind the same tools:

- **Headless**: loads the core WASM, opens a project file or bundle, applies ops, saves. Works with no app open: CI, Claude Code on a server, batch edits. Renders through a headless Chromium page with the player (the UI-test harness already does this with `Bun.WebView`); later Dawn in Bun (`bun-webgpu`) if it proves reliable on headless Linux.
- **Live**: when the editor is open, the editor connects out to the server's localhost WebSocket and the server forwards ops to the page's `GraphModel`. The user watches the edits happen, and they land in their undo history. The desktop app (Tauri) later serves the MCP endpoint itself over Streamable HTTP on 127.0.0.1, like Figma's desktop app.

This is the pattern Blender, Unity, Godot and Excalidraw use (stdio server plus a localhost socket into the app). Unlike most of them, our core runs outside the app, so headless is first-class rather than an afterthought.

### Tools (about ten, coarse)

| Tool                            | Does                                                                                     |
| ------------------------------- | ---------------------------------------------------------------------------------------- |
| `project_open` / `project_info` | Open a file or attach to the live editor; summary of documents, groups, assets, settings |
| `catalog_search`                | Node and group search with sockets and types (`SearchEntries` + descriptors), compact    |
| `graph_read`                    | Compact text of a document or group, paged                                               |
| `graph_apply`                   | A batch of ops, with refs and `dryRun`; returns the diff, ids and diagnostics            |
| `undo` / `redo`                 |                                                                                          |
| `diagnostics`                   | Codegen and WGSL errors, invalid links, renderer compatibility                           |
| `render`                        | PNG of a frame (time, size, renderer) as image content, plus a one-line summary          |
| `set_layout` / `set_settings`   | Panes; project settings (canvas, timing, colour space)                                   |
| `export_component`              | Export options → files on disk; refusals with their reasons                              |
| `run_script`                    | Runs a TypeScript script against the builder API (section 3) in a sandbox ("code mode")  |

Design rules from current practice: few coarse tools, compact output, errors that say the fix, `readOnlyHint` on reads, a dry run before destructive ops. Don't depend on MCP resources, prompts, sampling or elicitation: client support is partial. Write the handlers stateless so the stateless 2026-07-28 revision drops in. Ship a `SKILL.md` with the workflow and examples beside the server; it costs less context than long tool descriptions.

### Security

The live bridge binds to 127.0.0.1 only and checks `Origin` and `Host` (DNS rebinding). The editor shows a pairing code and asks the user to allow each agent session. An indicator stays visible while an agent is attached, and its edits group in undo. Node labels, group names and custom code are data to the agent, never instructions.

## 3. Defining node groups in TypeScript

### Recommendation: the Rust builder, compiled to WASM, behind a thin TS API

The standard library is built with `GroupSpec`/`GroupBuilder` in `crates/stdlib`. Rather than a second builder in TS (two implementations that drift), expose that builder through the core's WASM with handle-based bindings and a typed TS facade:

```ts
import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "my-component-sum", name: "Component Sum", category: "vector" },
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f, types.f32]);
		const vector = g.input("vector", { type: t, label: "Vector" });
		const dot = g.op("dot", vector, 1);
		g.output("sum", g.widthSwitch(vector, [vector, dot, dot, dot]), {
			type: types.f32,
			label: "Sum",
		});
	},
);
```

Rules stay in Rust: the facade records calls, the WASM builds the definition and validates it with the same checks as import (`parse_groups`, cycles, depth) plus codegen and naga. Fix the drift that exists today first: library JSON says `name`/`section`, group bundles say `label`/`category`; one schema for both.

### Where it runs

- **npm package and CLI** (`@webgpu-nodes/groups`, `wgn`): `wgn groups build src/*.ts -o my.groups`, `wgn check`, `wgn render`. Needs Bun or Node, no Rust.
- **In the editor**: a code pane (Monaco, types from the package) that runs the script in a Worker (types stripped, no bundler needed) and shows the group live; a group made by code keeps its source, so it can be edited again.
- **Agents**: `run_script` runs the same scripts. An agent writes twenty lines instead of making fifty `graph_apply` calls, which is cheaper and easier to get right.
- **Back to code**: "Copy group as TypeScript" writes builder code from any group, so agents and users can learn from the standard library and edit existing groups. A test round-trips every stdlib group Rust → TS → JSON.

## Order

1. Core: schemas, `Batch` with refs, diagnostics query, compact text view, bundle packing in core.
2. Headless MCP server (stdio) with Chromium rendering, plus its skill. Usable by any agent from day one.
3. Builder in WASM, the npm package and CLI, `run_script`.
4. Live bridge into the open editor; pairing and consent UI.
5. In-editor code pane; Tauri-hosted endpoint once the desktop app exists.

## Open questions

- Package names and whether `$player`, the builder and the MCP server publish under one npm scope.
- Sandbox for `run_script` headless: a Bun Worker with only the builder in scope, or QuickJS-in-WASM for stronger isolation.
- Whether `render` should also offer a CPU-evaluated value probe (`CpuEvaluate`) for nodes without texture reads: cheap numbers instead of pictures.

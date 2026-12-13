# Agents and the TypeScript group builder

Two linked features: an MCP server so AI agents (headless or not) can work on a user's project, and a way to define node groups in TypeScript without the Rust toolchain. Both rest on one change to the core: a stable, schema-described operation layer.

## State of implementation (2026-12-13)

Branch `dev`, pushed to `origin/dev`. What exists, what's in flight, and what's next, for whoever picks this up.

### Done

- **`player-wgpu`** (`packages/core/crates/player-wgpu`, commit "Draw render plans natively with wgpu"): runs `player-core`'s command lists on wgpu 31, offscreen or on a caller's surface. `cargo test -p player-wgpu` runs every GPU fixture (100 pass, `video-frames` skipped: no native video decode) and every node table (533 cases, 423 sweeps), each both with inputs as uniforms and as literals. No naga-vs-browser difference found. `examples/render.rs` renders an export's `project.bin` to PNG. Gaps: video decoding, EXIF orientation of images.
- **Exact typed uniforms** (commit "Carry uniforms as exact typed values…"): uniform values keep their scalar type from codegen to the GPU, so integers above 2^24 aren't rounded. The browser `/gpu-tests` page and the native tests run node tables in both input modes. Remaining gap: the TypeScript CPU frame evaluator (`packages/core/src/wasm/runtime.ts`) still holds frame values in `Float32Array`, so a large integer feeding a frame-level value is rounded there.
- **Node tables in Rust** (`shader-graph/src/node_tables.rs`): the expansion of `fixtures/nodes` that `node-graphs.ts` used to do; the TS side calls it through the wasm facade.
- **Tauri spike** (`apps/desktop-spike`, see its `README.md`): a mock editor whose preview pane is drawn by `player-wgpu`, in three modes. Checked on screen on macOS in a built `.app`:
    - A, wgpu on the window under a transparent web view with a hole: works (Tauri #13415, white transparency in built apps, not reproduced), follows splitter drags with ~1 ms sync lag.
    - B, a native child view over the pane: works, follows drags with ~1.3 ms p50 lag, 0 frames behind. Doesn't depend on transparency; the likely choice on macOS.
    - C, a separate renderer window: works everywhere in code.
    - Fixed on the way: the page starts below the title bar (32 pt inset on macOS, which the native rect must add), and the surface must be a non-sRGB format because the player's present pass already encodes sRGB.
    - Not run yet: Windows (B is a `WS_CHILD` window, compile-checked only), Linux (B is an X11 child window, not compiled; Wayland has no B, it needs a `wl_subsurface`). Windows and Linux code assumes no page inset: check that first. The owner will run the README's checklist on Windows 11, GNOME Wayland, KDE Wayland and KDE X11.
- **Schemas** (section 1): `Command` and `Query` derive `JsonSchema`; `fixtures/schema/{command,query,query-results}.schema.json` are generated and kept up to date by a test; `deny_unknown_fields` on commands and queries, and `GraphModel::apply_json` names a misspelled field; every scenario command validates against the schema. About 40 query results are still built with `json!` and have hand-written schemas in `shader-graph/src/graph/query_results.rs`, some loose (`object`); converting them to typed structs is the next step, so the schemas can't drift.

- **MCP server** `packages/core/crates/mcp-server` (binary `webgpu-nodes-mcp`, `rmcp` 3.13, MCP revision 2026-07-28), with `SKILL.md` and `AGENTS.md`. Headless backend only. Tools: `project_open`/`project_save`/`project_info` (`.wgnodes` bundles and project JSON), `catalog_search`, `graph_read` (compact JSON for now, paged), `graph_apply` (commands applied to a copy first, then as one undo gesture; `dry_run`), `undo`/`redo`, `render` (PNG through `player-wgpu`), `diagnostics` (what the core already reports). `GraphModel` isn't `Send`, so one worker thread owns the session and the renderer. Groups bundles and component export aren't exposed. Stdio integration tests (`cargo test -p mcp-server`) cover tool listing and open → apply → render → save → reopen, rendering on the real GPU. The release binary is 26 MiB unstripped. Register a build with `claude mcp add webgpu-nodes -- <target>/release/webgpu-nodes-mcp`.

### Next, in order

1. Typed query results (replace `json!` and the hand-written schemas in `query_results.rs`).
2. `Batch { ops, dryRun }` with references to what earlier ops created, as one undo step; then switch the MCP server's `graph_apply` from its copy-and-gesture emulation to it.
3. A diagnostics query and the compact text view of a graph (section 1), then use them in `diagnostics` and `graph_read`.
4. MCP: `export_component`, groups bundles, `run_script` (after the builder), and the live bridge into the open editor (section 2).
5. The group builder in WASM behind a TS facade (section 3).

### Findings worth keeping

- UI tests on macOS run Chrome headless on Metal (WebGPU included) once Bun's `--disable-gpu` is dropped; the WebGL 2 mismatches seen before came from SwiftShader, not from Nvidia-tuned fixtures.
- `shader-graph`'s `long_session` timing test fails under parallel load (another agent's builds); it passes alone.
- Agents: the brief at `~/.claude/projects/-Volumes-T7WA-GitHub-webgpu-nodes/subagent-brief.md` forbids sleeping in any form (an agent spawned 36 background `sleep` timers when foreground `sleep` was blocked). Two agents compiling `shader-graph` at once push the load average past 40 and stretch builds several-fold: run at most one core-compiling agent at a time where possible.

## 1. Core: one operation layer for the editor, agents and scripts

Today `GraphModel.apply` takes about 120 `Command` kinds and `read` about 60 `Query` kinds, as JSON, and ts-rs generates TS types for commands. That is almost the right surface; it lacks what an agent needs to use it safely and cheaply.

- **Schemas.** Generate JSON Schema (schemars) for `Command`, `Query` and query results, next to the existing project and groups schemas. Commands get `deny_unknown_fields`, so a misspelled field is an error, not silently ignored. Query results get generated TS types too.
- **Transactions with references.** A `Batch { ops, dryRun }` command: all-or-nothing, one undo step, and ops may name what earlier ops created (`{ "ref": "noise" }` for a node added two ops earlier). An agent can then build and wire a whole group in one call. It returns one compact diff, the new ids by ref, and diagnostics.
- **Diagnostics as a query.** WGSL/codegen errors, invalid links, compatibility per renderer, in one result an agent can read.
- **A compact text view of a graph** for agents (tokens matter): one line per node, `n3 Add<f32> a=n1.x b=0.5 → n5.color`, with group interfaces and zones. Generated in Rust, the inverse of nothing: agents write through ops, read through this.
- **Move what's still in TS into core**, per the Rust direction: pane-layout edits (split, join, dock in `screen.ts`), bundle packing (`packBundle`), and the export options a project remembers.

### Speed across the WASM boundary

What moves to Rust must stay at worst nearly as fast as the TS it replaces. The cost is the crossing, not the Rust, so the rule is per call path, by how often it runs:

- **Discrete edits** (split, join, dock, close, an export option): a JSON command and a patch, as graph edits do today. These run once per click, and a small layout's JSON is a few hundred bytes, microseconds to parse.
- **Continuous gestures** (dragging an edge, hit-testing areas and edges under the pointer, `areaAt`, `edgeAt`, `moveEdge`): numbers in, numbers out, no JSON and no strings. Rust keeps the area rectangles in a `Float32Array` view over its memory, which the UI reads directly, as the player reads its command list. A drag sends `move_edge(edge, x)` per pointer move and reads the changed rectangles from the view.
- **Gate**: before moving a path, a benchmark in `fixtures/perf` measures it in TS and through WASM on the same layouts (one area, 30 areas). It moves only if the WASM path is within 1.2× of TS at p99, or under 20 µs per call where TS is already sub-microsecond. A path that misses the gate stays in TS until it doesn't.

## 2. MCP server

### Shape

One server, `webgpu-nodes-mcp`, a stdio process with two backends behind the same tools. It's a Rust binary: the core, `player-core` and the native player (section 4) link in natively, with no WASM or JS in between. It's published on npm with prebuilt binaries per platform, as oxlint and Biome are, so `npx` still runs it. `run_script` runs scripts in an embedded, sandboxed QuickJS (`rquickjs`), with types stripped by the Oxc crates, so the server needs no Node or Bun.

- **Headless**: loads the core WASM, opens a project file or bundle, applies ops, saves. Works with no app open: CI, Claude Code on a server, batch edits. Editing needs no renderer at all; only the `render` tool does (below).
- **Live**: when the editor is open, the editor connects out to the server's localhost WebSocket and the server forwards ops to the page's `GraphModel`. The user watches the edits happen, and they land in their undo history. A page can't listen on a port, so the page connects out; the desktop app could serve the endpoint itself later (section 4).

This is the pattern Blender, Unity, Godot and Excalidraw use (stdio server plus a localhost socket into the app). Unlike most of them, our core runs outside the app, so headless is first-class rather than an afterthought.

### Rendering without the editor

The `render` tool is the one part of the server that needs a GPU. It uses the native player (section 4): `player-core`'s command lists run on wgpu, in the server's own process, with no browser and no download beyond the server itself. Two cases go elsewhere:

- **The live bridge is attached**: the open editor renders, so the agent sees exactly what the user sees.
- **The project needs a browser**: video (no WebCodecs natively until the native player decodes video), or a render forced onto WebGL 2. These run in an installed Chrome or Edge, found on disk and run headless, reading pixels back through the player's `readPixels` (a texture-to-buffer copy, which works without the compositor that headless Chrome on Linux lacks for WebGPU canvases). Chrome for Testing is downloaded only if neither is installed, and the tool says how big it is first.

A machine with no GPU at all (most CI runners, many servers) needs a software Vulkan driver (Mesa's lavapipe) for wgpu, or the CPU evaluator for nodes it covers.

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
- **In the editor**: a code pane (below) that runs the script in a Worker and shows the group live; a group made by code keeps its source, so it can be edited again.
- **Agents**: `run_script` runs the same scripts. An agent writes twenty lines instead of making fifty `graph_apply` calls, which is cheaper and easier to get right.
- **Back to code**: "Copy group as TypeScript" writes builder code from any group, so agents and users can learn from the standard library and edit existing groups. A test round-trips every stdlib group Rust → TS → JSON.

### The code pane

It should be as good as a code editor: highlighting, completions, hover, type errors, lint and format. It's loaded only when a user opens it. Most users never do, so the editor's first load must not fetch any of it. A UI test enforces that: it opens the editor and fails if any of the pane's chunks is requested.

| Part                      | Choice                                                                                                                    | Why                                                                                                                                                                                                     |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Editor                    | CodeMirror 6, TypeScript grammar                                                                                          | Modular and small. It works on touch screens. It's themed with our tokens. Monaco is heavier, weak on mobile, and brings its own TypeScript we'd replace anyway.                                        |
| Types, completions, hover | `typescript` 6.x in a worker, over an in-memory file system, through `@valtown/codemirror-ts`                             | It's the only checker today with a language-service API in the browser. It's about 0.9 MB gzipped, plus the lib files: only the ES libs and the builder's `.d.ts`, with no DOM.                         |
| Strip types, lint, format | Our own lazily loaded WASM built from the Oxc crates (parser, transformer, linter, formatter), as the Oxc playground does | It's Rust like the core, built by the same pipeline, and it's one module. oxlint and oxfmt ship no browser build. Biome's `@biomejs/wasm-web` is the fallback if building Oxc ourselves costs too much. |
| Builder diagnostics       | The builder's own dry run (section 3), as inline errors                                                                   | These are the errors that matter most, like a wrong socket type or a cycle, and only the builder knows them.                                                                                            |

The checker is behind a worker interface (`check`, `complete`, `hover`), so its engine can change without touching the pane. Two Rust or native engines are close but not ready:

- **TypeScript 7** (typescript-go) is written in Go, not Rust. It was released in July 2026 with no stable API; one is announced for 7.1. Microsoft says it will support the browser, but no official WASM build exists yet, and community builds are about 15 MB.
- **tsrs** is a Rust port of that checker, announced in October 2026. It's experimental. Its `@tsrs/wasm` build checks code in the browser, but it has no language service there, so no completions or hover.

Swap to whichever first offers completions and hover in the browser at a smaller size than `typescript` 6. The pane's measured size in a production build is 5.29 MB gzipped: the Oxc module 4.03 MB (strip, format and lint; the linter alone is 2.67 MB), the checker worker 1.07 MB (TypeScript and its libraries), the pane's chunks 0.17 MB and the runner worker 0.01 MB. The plan's 1.5 to 2.5 MB estimate was low, mostly because of the Oxc linter. Biome's `@biomejs/wasm-web` is 18.2 MB gzipped, so it isn't the fallback.

## 4. Web first, with a native player now

The plan is to stay web-only until a needed feature can't be built on the web, and to render with wgpu natively, in the MCP server now and in a Tauri desktop app later. I agree with both, if the native work starts as a renderer library rather than as the app.

### A native player on wgpu: start it now

A crate, `player-wgpu`, that runs `player-core`'s command lists on wgpu, as the TypeScript `WebGpuBackend` runs them in a browser. The frames are already decided in Rust, so the new code is the executor and the presentation: textures, pipelines, uniform slots and mips. The plan logic isn't repeated. It pays off before any desktop app exists:

- **The MCP server renders in-process**: one Rust binary, no browser, consistent on every OS (Metal, Vulkan, DX12).
- **GPU fixtures in `cargo test`.** The fixture tables (`fixtures/gpu`, `fixtures/nodes`) run headless on wgpu, with no browser harness, on any machine with a GPU or lavapipe. The browser runs stay as the reference.
- **Offline rendering**: frames and image sequences at any size, for agents and later for video export.
- **The desktop app's renderer**, already tested when the app starts.

It's not a third renderer to keep equal by hand. The command list is the contract, and the same fixtures check every executor. Its WGSL compiler, naga, is also Firefox's, so it checks our codegen against a third browser engine where today the UI tests run only Chrome's Tint. A difference it finds is a portability bug in the codegen that some browser would hit anyway.

What it lacks at first: video, because natively there's no WebCodecs (decode later through the OS: VideoToolbox, Media Foundation, GStreamer, or ffmpeg). WebGL 2, because exports' GLSL path stays browser-only, and the core's static compatibility report covers it for agents.

### Tauri with wgpu: the risk to retire first

Tauri's UI is the system web view, so wgpu doesn't replace it. The preview and node thumbnails are drawn natively and combined with the web UI. That composition is the hard part:

- **Main preview**: wgpu draws to the window, and the web view is transparent above it, with a hole where the preview pane is. Tauri has examples of this on macOS and Windows. On Linux, WebKitGTK transparency is the open question.
- **Node thumbnails**: many small surfaces. Each one rendered natively and sent to the web view as a small image is cheap at thumbnail sizes. A full-size preview sent that way is not: 4K at 60 fps is about 2 GB/s of copies.
- **Input and resize** have to stay in step between the web layout and the native surface, without a visible lag on drag.

Before committing to Tauri, time-box a spike: a Tauri window with a SvelteKit page, a transparent hole that follows a resizable pane, and wgpu drawing a fixture under it on macOS, Windows and the Linux machine. Thumbnails go over IPC. If Linux transparency fails, the alternatives are a native child window placed under the pane's rectangle, or web-view WebGPU on macOS and Windows with wgpu only on Linux (less consistent).

This also answers the concern that WebKitGTK's WebGPU isn't dependable: with native rendering, the web view's GPU support no longer matters.

### Web first for the rest

The editor stays a web app, and exports stay web components. Neither changes. A desktop app now would add a second platform to test and ship for every change, with little to show yet. The native player is a library that both the MCP server and the future app use, so starting it isn't starting the app. To keep a late app cheap:

- **Keep the host behind an interface.** Everything that differs between web and desktop goes through one `Host` interface from the start: files, recent projects, the clipboard, the agent bridge, opening links, and the renderer of the preview pane. The web host implements it now. The desktop app is then a second implementation, not a fork of the editor.
- **Name the triggers for the app itself**, so starting it is a decision, not drift:
    - An agent endpoint with nothing to run. A page can't listen on a port, and Chrome asks the user (Local Network Access) when a hosted page connects to localhost. That's fine while agents start the server themselves.
    - Projects as folders on disk that other tools edit while the editor is open. File watching works natively, partly in Chromium, and not at all in Safari or Firefox.
    - Rendering the web can't do well: long offline renders, video export at full speed, GPU features browsers don't expose.

## Order

1. Core: schemas, `Batch` with refs, diagnostics query, compact text view, bundle packing in core.
2. Headless MCP server (stdio), plus its skill. Usable by any agent from day one; `render` goes through an installed browser until step 3.
3. `player-wgpu`: the command-list executor on wgpu, the GPU fixtures in `cargo test`, then `render` on it. In parallel, the time-boxed Tauri composition spike.
4. Builder in WASM, the npm package and CLI, `run_script`.
5. Live bridge into the open editor; pairing and consent UI.
6. In-editor code pane.

## Open questions

- Package names and whether `$player`, the builder and the MCP server publish under one npm scope.
- Whether QuickJS is fast enough for large builder scripts, or `run_script` should use a JS runtime when one is installed.
- Whether `render` should also offer a CPU-evaluated value probe (`CpuEvaluate`) for nodes without texture reads: cheap numbers instead of pictures.

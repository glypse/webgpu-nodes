# Agents: the MCP server and the native player

Two linked features: an MCP server so AI agents (headless or not) can work on a user's project, and a way to define node groups without the Rust toolchain, which is group text (`group-text.md`). Both rest on one change to the core: a stable, schema-described operation layer.

## Status (2026-12-13)

### Built

- **`player-wgpu`** (`packages/core/crates/player-wgpu`): runs `player-core`'s command lists on wgpu, offscreen or on a caller's surface. `cargo test -p player-wgpu` runs every GPU fixture (100 pass, `video-frames` skipped: no native video decode) and every node table (533 cases, 423 sweeps), each both with inputs as uniforms and as literals. No naga-vs-browser difference found. `examples/render.rs` renders an export's `project.bin` to PNG. Gaps: video decoding, EXIF orientation of images.
- **Exact typed uniforms**: uniform values keep their scalar type from codegen to the GPU, so integers above 2^24 aren't rounded. Remaining gap: `evaluateFrame` in `packages/core/src/wasm/runtime.ts` holds frame values in a `Float32Array`, so a large integer feeding a frame-level value is rounded there.
- **Core operations**: typed `Command`, `Query` and query results with JSON Schemas (`fixtures/schema`), unknown fields refused; `batch` with refs, all or nothing and one undo step; a `diagnostics` query; documents and groups as text. Links have no id, so a batch can't name them. A Declare's component sockets take scalars only, in codegen as in connect.
- **MCP server** `packages/core/crates/mcp-server` (`webgpu-nodes-mcp`): headless tools (`SKILL.md` lists them) and the live bridge (`LIVE.md`): a localhost WebSocket, paired by a 6-digit code, that routes the tools to the open editor.
- **`@webgpu-nodes/groups`** with the `wgn` command (its README), on Node 22+ and Bun.
- **Editor**: File > Connect an agent (the live bridge, behind a `Host` interface).
- **Tauri spike** (`apps/desktop-spike`, see its `README.md`): a mock editor whose preview pane is drawn by `player-wgpu`, in three modes. On macOS (built `.app`, checked on screen): A (wgpu under a transparent web view with a hole) follows drags with ~1 ms sync lag; B (a native child view over the pane) ~1.3 ms p50, 0 frames behind, the likely choice there; C (a separate renderer window) works. On Linux (GNOME Wayland, RTX 3070): every mode draws on its own `wl_subsurface`, sized with `wp_viewporter`, at a steady 60 fps. Release builds need `--features tauri/custom-protocol`. Not yet checked on screen on Linux: drag and resize sync, the measured -2 pt page inset, mode A's hole edges. Windows: compile-checked only.

### Open

- Check the Linux spike on screen and fill the README checklist; KDE and Windows runs.
- Type codegen's wire format, so `renderPlan` gets a schema.
- Bundles drop a group's colour widget and menu fields on export.
- Per-platform npm packages for the MCP binary (for `npx` and `wgn render`), and inline component export from the server.

### Findings worth keeping

- UI tests on macOS run Chrome headless on Metal (WebGPU included) once Bun's `--disable-gpu` is dropped; the WebGL 2 mismatches seen before came from SwiftShader, not from Nvidia-tuned fixtures.
- Two agents compiling `shader-graph` at once push the load average past 40 and stretch builds several-fold: run at most one core-compiling agent at a time where possible.

## 1. Core: what's left of the operation layer

**Move what's still in TS into core**, per the Rust direction: pane-layout edits (split, join, dock in `screen.ts`) and the export options a project remembers.

### Speed across the WASM boundary

What moves to Rust must stay at worst nearly as fast as the TS it replaces. The cost is the crossing, not the Rust, so the rule is per call path, by how often it runs:

- **Discrete edits** (split, join, dock, close, an export option): a JSON command and a patch, as graph edits do. These run once per click, and a small layout's JSON is a few hundred bytes, microseconds to parse.
- **Continuous gestures** (dragging an edge, hit-testing areas and edges under the pointer, `areaAt`, `edgeAt`, `moveEdge`): numbers in, numbers out, no JSON and no strings. Rust keeps the area rectangles in a `Float32Array` view over its memory, which the UI reads directly, as the player reads its command list. A drag sends `move_edge(edge, x)` per pointer move and reads the changed rectangles from the view.
- **Gate**: before moving a path, a benchmark in `fixtures/perf` measures it in TS and through WASM on the same layouts (one area, 30 areas). It moves only if the WASM path is within 1.2× of TS at p99, or under 20 µs per call where TS is already sub-microsecond. A path that misses the gate stays in TS until it doesn't.

## 2. MCP server

### Shape

One server, `webgpu-nodes-mcp`, a stdio process with two backends behind the same tools. It's a Rust binary: the core, `player-core` and the native player (section 3) link in natively, with no WASM or JS in between. It's to be published on npm with prebuilt binaries per platform, as oxlint and Biome are, so `npx` can run it.

- **Headless**: opens a project file or bundle, applies ops, saves. Works with no app open: CI, Claude Code on a server, batch edits. Editing needs no renderer at all; only the `render` tool does (below).
- **Live**: when the editor is open, the editor connects out to the server's localhost WebSocket and the server forwards ops to the page's `GraphModel`. The user watches the edits happen, and they land in their undo history. A page can't listen on a port, so the page connects out; the desktop app could serve the endpoint itself later (section 3).

This is the pattern Blender, Unity, Godot and Excalidraw use (stdio server plus a localhost socket into the app). Unlike most of them, our core runs outside the app, so headless is first-class rather than an afterthought.

### Rendering without the editor

The `render` tool is the one part of the server that needs a GPU. It uses the native player (section 3): `player-core`'s command lists run on wgpu, in the server's own process, with no browser and no download beyond the server itself. Two cases go elsewhere:

- **The live bridge is attached**: the open editor renders, so the agent sees exactly what the user sees.
- **The project needs a browser**: video (no WebCodecs natively until the native player decodes video), or a render forced onto WebGL 2. These are meant to run in an installed Chrome or Edge, found on disk and run headless, reading pixels back through the player's `readPixels` (a texture-to-buffer copy, which works without the compositor that headless Chrome on Linux lacks for WebGPU canvases), with Chrome for Testing downloaded only if neither is installed, and the tool saying how big it is first. This browser fallback isn't built.

A machine with no GPU at all (most CI runners, many servers) needs a software Vulkan driver (Mesa's lavapipe) for wgpu, or the CPU evaluator for nodes it covers.

### Why groups are text, not TypeScript

A TypeScript group builder over the Rust `GroupBuilder` was built first, and group text replaced it: running scripts took a JavaScript engine in the MCP server and a TypeScript checker and Oxc in the editor's Code pane, and the scripts cost about three times the tokens of the same groups as text (`group-text.md` §1). The pane keeps CodeMirror 6: modular, small, usable on touch screens and themed with our tokens, where Monaco is heavier and weak on mobile. It's loaded only when a user opens it, which a UI test enforces.

## 3. Web first, with a native player

The plan is to stay web-only until a needed feature can't be built on the web, and to render with wgpu natively, in the MCP server now and in a Tauri desktop app later, with the native work starting as a renderer library rather than as the app.

### A native player on wgpu

`player-wgpu` runs `player-core`'s command lists on wgpu, as the TypeScript `WebGpuBackend` runs them in a browser. The frames are decided in Rust, so it is only the executor and the presentation, and the plan logic isn't repeated. It pays off before any desktop app exists:

- **The MCP server renders in-process**: one Rust binary, no browser, consistent on every OS (Metal, Vulkan, DX12).
- **GPU fixtures in `cargo test`**, headless on wgpu, with no browser harness, on any machine with a GPU or lavapipe. The browser runs stay as the reference.
- **Offline rendering**: frames and image sequences at any size, for agents and later for video export.
- **The desktop app's renderer**, already tested when the app starts.

It's not a third renderer to keep equal by hand. The command list is the contract, and the same fixtures check every executor. Its WGSL compiler, naga, is also Firefox's, so it checks our codegen against a third browser engine where the UI tests run only Chrome's Tint. A difference it finds is a portability bug in the codegen that some browser would hit anyway.

What it lacks: video, because natively there's no WebCodecs (decode later through the OS: VideoToolbox, Media Foundation, GStreamer, or ffmpeg). WebGL 2, because exports' GLSL path stays browser-only, and the core's static compatibility report covers it for agents.

### Tauri with wgpu

Tauri's UI is the system web view, so wgpu doesn't replace it: the preview and node thumbnails are drawn natively and combined with the web UI, which is what the spike tried. Thumbnails sent to the web view as small images are cheap; a full-size preview sent that way is not (4K at 60 fps is about 2 GB/s of copies). If Linux transparency fails, the alternatives are a native child window placed under the pane's rectangle, or web-view WebGPU on macOS and Windows with wgpu only on Linux (less consistent). With native rendering, the web view's GPU support no longer matters, which answers the concern that WebKitGTK's WebGPU isn't dependable.

### Web first for the rest

The editor stays a web app, and exports stay web components. A desktop app now would add a second platform to test and ship for every change, with little to show yet. To keep a late app cheap:

- **Keep the host behind an interface.** Everything that differs between web and desktop goes through one `Host` interface: files, recent projects, the clipboard, the agent bridge, opening links, and the renderer of the preview pane. The web host implements it. The desktop app is then a second implementation, not a fork of the editor.
- **Name the triggers for the app itself**, so starting it is a decision, not drift:
    - An agent endpoint with nothing to run. A page can't listen on a port, and Chrome asks the user (Local Network Access) when a hosted page connects to localhost. That's fine while agents start the server themselves.
    - Projects as folders on disk that other tools edit while the editor is open. File watching works natively, partly in Chromium, and not at all in Safari or Firefox.
    - Rendering the web can't do well: long offline renders, video export at full speed, GPU features browsers don't expose.

## Open questions

- Package names and whether `$player`, the builder and the MCP server publish under one npm scope.
- Whether `render` should also offer a CPU-evaluated value probe (`CpuEvaluate`) for nodes without texture reads: cheap numbers instead of pictures.

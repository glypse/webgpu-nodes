# Agents and the desktop app: open work

The MCP server (`packages/core/crates/mcp-server`, its `AGENTS.md`, `SKILL.md` and `LIVE.md`), the native renderer (`packages/core/crates/player-wgpu`, its `AGENTS.md`), group text (`docs/group-text.md`) and the `wgn` command (`packages/groups`) are built. This file holds what is not.

## Core: pane layout

Pane-layout edits (split, join, close, dock, and the hit tests and edge drags in `packages/core/src/screen/screen.ts`) are TypeScript. They are to move into Rust like the graph's edits, as long as they stay about as fast. The cost is the crossing, not the Rust, so the rule is per call path:

- Discrete edits (split, join, dock, close): a JSON command and a patch, as graph edits do. They run once per click and a small layout's JSON is a few hundred bytes.
- Continuous gestures (`areaAt`, `edgeAt`, `moveEdge` while dragging): numbers in and out, no JSON and no strings. Rust keeps the area rectangles in a `Float32Array` view over its memory that the UI reads directly, as the player reads its command list. A drag sends `move_edge(edge, x)` per pointer move and reads the changed rectangles from the view.
- Gate: a path moves only if a benchmark through WASM, on the same layouts as in TS (one area, 30 areas), is within 1.2x of TS at p99, or under 20 microseconds per call where TS is already sub-microsecond. A path that misses stays in TS. The benchmark has no home yet: `fixtures/perf` holds projects only.

## Core and schema gaps

- `evaluateFrame` in `packages/core/src/wasm/runtime.ts` holds frame values in a `Float32Array`, so a large integer (above 2^24) feeding a frame-level value is rounded there, while uniforms keep their scalar type from codegen to the GPU.
- The `renderPlan` query's answer has no JSON Schema (`fixtures/schema/query-results.schema.json` allows anything): type codegen's wire format first.
- A group bundle (`.wggroups`) leaves a group's colour widget and menu fields (`aliases`, `section`, `searchSection`) empty (`GroupEntry` in `shader-graph/src/graph/import_groups.rs`), so an exported library-style group loses them.
- The desktop app's live inputs (`live-inputs.md`): the Gamepad node's values come from the `gilrs` crate there, polled once per frame while the plan reads one (`gamepad.<i>.*` by the standard mapping, y up); the app follows the cursor everywhere and has no touch of its own. `player-wgpu` takes the values from its caller until the app exists.

## MCP server and rendering

- Prebuilt binaries per platform on npm (as oxlint and Biome do), so `npx` can run the server and `wgn render` finds it without `WGN_MCP` (`packages/groups/README.md`).
- `export_component` refuses `mode: "inline"`: the inline player bundle is only built by the editor (`player:build-inline`).
- `render` runs on `player-wgpu`, which has no video decoding (no WebCodecs natively; later through the OS: VideoToolbox, Media Foundation, GStreamer, or ffmpeg), no WebGL 2 (exports' GLSL path stays browser-only; the core's compatibility report covers it for agents), and does not apply an image's EXIF orientation (`player-wgpu/src/media.rs`). A project that needs video or WebGL 2 could render in an installed Chrome or Edge found on disk and run headless, reading pixels back through the player's `readPixels` (a texture-to-buffer copy, which works without the compositor that headless Chrome on Linux lacks for WebGPU canvases), downloading Chrome for Testing only if neither is installed and saying how big it is first. Not built.
- A machine with no GPU needs a software Vulkan driver (Mesa lavapipe) for `render`; the CPU evaluator covers the nodes it supports.
- Whether `render` should also offer a CPU-evaluated value probe (the core's `CpuEvaluate` query) for nodes without texture reads: cheap numbers instead of pictures.
- Package names, and whether `$player`, the builder and the MCP server publish under one npm scope.

## Desktop app

A Tauri app is planned, not started. The editor stays a web app and exports stay web components until something needs more. Everything that differs between web and desktop already goes through the editor's `Host` interface (`packages/editor/src/lib/host/host.ts`), so the app is a second implementation. Start it when one of these holds:

- An agent endpoint with nothing to run. A page can't listen on a port, and Chrome asks the user (Local Network Access) when a hosted page connects to localhost. That is fine while agents start the server themselves.
- Projects as folders on disk that other tools edit while the editor is open. File watching works natively, partly in Chromium, and not in Safari or Firefox.
- Rendering the web can't do well: long offline renders, video export at full speed, GPU features browsers don't expose.

Tauri's UI is the system web view, so wgpu doesn't replace it: the preview and node thumbnails are drawn natively and combined with the web UI. Thumbnails sent to the web view as small images are cheap; a full-size preview sent that way is not (4K at 60 fps is about 2 GB/s of copies). With native rendering the web view's GPU support doesn't matter, which answers the concern that WebKitGTK's WebGPU isn't dependable.

`apps/desktop-spike` (throwaway; its `README.md` has the modes, results and checklist) tried three ways to share a window: A, wgpu under a transparent web view with a hole for the preview; B, a native child view over the pane; C, a separate renderer window. On macOS B follows a splitter drag with about 1 ms of lag and is the likely choice there; on Linux Wayland every mode draws on its own `wl_subsurface` at a steady 60 fps. Still open: the owner's checklist on Linux (drag and resize sync, the page inset, mode A's hole edges), KDE, and Windows, which is only compile-checked. If Linux transparency fails, the alternatives are a native child window placed under the pane's rectangle, or web-view WebGPU on macOS and Windows with wgpu only on Linux (less consistent).

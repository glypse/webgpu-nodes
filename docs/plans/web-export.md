# Web export and a WebGL2 renderer

Status: revision 2, 2026-12-11. Steps 1–12 were built as revision 1 described them. Revision 2 moves the player's logic to Rust: it keeps some of that work, reworks some and deletes some, as "Steps 1–12 under revision 2" lists. An agent picking this up reads "Revision 2", that table, then the steps from 13.

Two linked features:

1. **A WebGL2 renderer**, web only, for browsers or devices without WebGPU.
2. **Web export**: a project compiled into a component to drop into a site or app. Targets, in order: a framework-free Custom Element (TypeScript or JavaScript), a Svelte component, then React and Vue later.

Both are **best effort**. A project that uses something a target can't do says so, naming the nodes and the reason, instead of failing quietly. Features are allowed to be "WebGPU only" or "not exportable". Covering more is later work, feature by feature.

## Revision 2: the player's logic moves to Rust

Revision 1 kept the player in TypeScript and emitted frame programs as TypeScript. That leaves every piece of run-time logic written twice once the desktop app needs a Rust runtime (it draws natively with wgpu, not in the webview): plan walking, loops, slots, simulation state, the texture pool, project time, `graph-math`, and soon compute and the CPU tier. The player already copies helpers that "must match the core".

Decisions:

- **A Rust crate holds all of the player's logic** (`player-core`, below). It decides what to draw each frame and writes that as a list of commands. The core's WASM links it for the editor; a separate, small WASM build of it ships with exports; the desktop app will link it natively.
- **The GPU work stays in each platform's own API.** On the web, the TypeScript backends (`src/webgpu/`, `src/webgl2/`) carry out the command list with the browser's WebGPU or WebGL2. Browsers already give us both, so the web build never includes wgpu. The desktop app will carry out the same commands through wgpu, natively; nothing in this plan targets wgpu.
- **Exports are data**, not generated code: the plan, compiled shaders, the frame program and the props schema in one binary file, read by the player. The generated files that people read are only the typed wrappers.
- **Small and measured.** The player has a size budget, checked in CI. The web player stays light for websites: about 22 KB brotli for today's TypeScript player, mediabunny not included.
- **One player per page.** The player is a published npm package. Exports import it by default, and can inline it instead. Components on one page share a GPU device, a frame loop and, on WebGL2, a context.

What becomes obsolete, and is deleted once step 16 replaces it (no dead code kept around):

- The TypeScript frame program emitter (`frame/typescript.rs`), `EmittedFrame` and its parity tests.
- The TypeScript `graph-math` (`packages/player/src/math/`) and the copied helpers (`contract.ts`, `color.ts`, `plan-helpers.ts`) with their parity tests.
- The TypeScript plan walk, loops, slots, simulation, texture pool and clock logic, once `player-core` drives the backends.

## Where things stand (after step 12)

- **Passes are fragment shaders** over a full-screen triangle (`codegen/program.rs`). Compute, storage buffers, atomics and workgroup memory come with `motion-estimation.md` phases 9–14.
- **The CPU tier** (`cpu-tier.md`, audio analysis at a block rate) is planned. It runs on the CPU, in Rust.
- **Compatibility** is a core analysis (`GraphModel::compatibility()`): per target, the requirements a project has that the target lacks, with the nodes responsible.
- **WGSL to GLSL**: core translates each pass with naga's GLSL ES 3.00 backend on request. The frame block carries each texture's mip level count, since GLSL ES 3.00 can't query it.
- **`packages/player`** (`$player`): TypeScript. A `Backend` interface (`src/backend.ts`) with WebGPU and WebGL2 implementations; backend-free plan walking, loops, slots, texture pool, simulation and clock; `graph-math` and helpers copied from core; the Custom Element base (`src/element.ts`). It imports `$core` for types only. Each element creates its own backend today: its own adapter and device, or its own WebGL2 context.
- **`packages/runtime`** (`$runtime`): the editor's runtime, `$player` plus the core's WASM frame evaluator, and the GPU fixture harness.
- **Export** (`crates/shader-graph/src/export/`): writes `project.ts` (the plan with its frame program emitted as TypeScript, props, assets, renderers) and `element.ts` (a Custom Element subclass). `apps/web` has an export test route and a UI test reading its pixels back on both backends.
- **GPU fixtures are data** (`fixtures/gpu/`), and run on both backends.

## Design

### `player-core`

A crate in `packages/core/crates/player-core`. It depends on `graph-math` and on the plan types, and on nothing that pulls in the editor's core (ELK, the standard library, naga, regex, zip, image, serde_json). If the plan types live in `shader-graph`, move them to a small crate both depend on (`plan-types`) rather than depend on `shader-graph`.

It owns:

- loading an export's data file;
- project time (the clock: playing, seeking, fixed or real time steps);
- frame values: the compiled frame executor (`frame/compiled.rs` moves here, or into a crate both use), with `graph-math`;
- plan walking, pass loops, slots, sizes per iteration;
- resource lifetimes: which textures exist, their sizes, formats and mip counts, pooling and reuse, simulation state pairs and their swaps;
- uniform and frame block bytes, written in its own memory;
- which media frames each pass needs (a video at a time), as requests.

It doesn't own: anything touching a browser API or a GPU API, media decoding, the animation loop, the DOM.

### The command list

Each frame, `player-core` writes the commands for the frame into a buffer in its linear memory and returns its location: one call into WASM per frame, then the backend reads the buffer through a typed-array view, without copying or JSON.

Commands, roughly: create or resize texture (id, size, format, levels, usage), free texture, write uniforms (program, byte range in WASM memory), draw pass (program, targets, bound textures and samplers by id, viewport), generate mips (texture), copy (for simulation state where swapping can't), present (texture, colour space), request media frame (asset, time, into texture). Ids are small integers, so the backends keep arrays, not maps.

The format is defined once, in Rust. Its TypeScript reader is **generated** from the Rust definition (the opcodes, field offsets and sizes), and CI fails when the generated file differs from what's committed. That's the only contract between the two languages.

Media: the backend answers a request by decoding (mediabunny, WebCodecs) and uploading into the texture named. `player-core` doesn't wait: a frame not ready yet draws the last one, as today.

Shaders: compiled at export time. The export holds WGSL and, when WebGL2 is included, GLSL. At load, the player hands the backend each program's sources and binding layout once; commands refer to programs by id.

### Testing: command traces

`player-core` runs without a GPU, so its behaviour is checked as data: for every GPU fixture and both perf projects, the command list of the first few frames, in a readable text form, is recorded (`fixtures/traces/`), regenerated with an environment variable like the frame values. A change to what gets drawn shows up as a trace diff in review.

The pixel checks stay as they are (`fixtures/gpu/` on both backends), so the TypeScript backends are tested against the same expectations. The desktop's wgpu backend will be held to the same fixtures.

### The smallest binary per export

We can't compile Rust per export (no compiler in the browser), but we can shrink a prebuilt binary per export:

1. **Build for size**: `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, symbols stripped, `wasm-opt -Oz`. No `core::fmt` reaching the exports: no `format!`, no `Debug` or `Display` of errors, which are numeric codes that JS turns into text. No serde_json: export data is read with `postcard` or a hand-written reader. Raw `extern "C"` exports over shared memory, not wasm-bindgen's glue. Few generic instantiations.
2. **A few feature tiers, not one binary per feature set.** Cargo features for the parts that are large and that whole classes of projects don't use: `compute` (compute passes, buffers), `cpu` (the CPU tier's executor and its operations), later others if a measurement shows one is large. CI builds each combination (a handful of binaries), and the export picks the smallest one covering the project's requirements, which the compatibility analysis already lists.
3. **Trim the chosen binary at export time**, if step 18 shows it's worth it. The frame executor dispatches operations through a function table (`call_indirect`), each operation its own function. At export, core rewrites the binary with `walrus` (a Rust crate, so it runs inside the core's WASM): table entries of operations the project doesn't use point at one trapping stub, then unreachable functions are removed. The same applies to the CPU tier's operations. The result has only the operations the project uses, with no compiler.

Measure before step 3: if operations are a small share of the binary, the table rewrite isn't worth its complexity.

### Distribution

- **The npm package** holds the player: the JS (element base class, backends, media glue, the page host) and the `player-core` binaries. Its name is decided when it's first published (the app will be renamed). It's versioned with the export data format: a player reads any export of the same major format version, so components exported from different editor versions share one player.
- **Export modes**, an option of the export:
    - **npm** (default): the generated files import the package. A site's bundler installs it once for all its components.
    - **inline**: one self-contained ES module per component, with the player's JS and the chosen binary beside it (a `.wasm` file next to the module, or embedded as base64 when a single file is asked for). For sites without a bundler, or a CDN `<script type="module">`.
- **The page host**: one per page, made by the first component, kept on `globalThis` under a key holding the player's version, so only identical players share it. It holds one GPU device (or one WebGL2 context), one animation loop for every component, the program cache, and decoders shared by components reading the same video. Components offscreen stop drawing (an `IntersectionObserver`). On WebGL2, all components draw in the one context and each result is copied to its canvas, because browsers cap live WebGL contexts (Chrome at about 16) and lose the oldest.
- **mediabunny is loaded only for projects with video**, by a dynamic import. In npm mode it's a separate chunk; in inline mode it's left out of projects without video.

### What an export is

```
my-shader/
  project.bin         the plan, WGSL (and GLSL with WebGL2), uniform layouts, the frame program,
                      the props schema, asset paths, timing, colour space; format version first
  my-shader.ts        <my-shader>: a Custom Element subclass, typed props with JSDoc, loading project.bin
  MyShader.svelte     the Svelte wrapper, props as $props()
  assets/             images and videos the project uses
  player/             inline mode only: the player's JS and binary
```

- **Props** are the root document's exposed inputs: typed, with defaults and ranges in JSDoc. Enums become string unions. Texture inputs take a URL, an `HTMLImageElement`, `HTMLVideoElement` or `HTMLCanvasElement`. Scalar props are reflected as attributes.
- **Playback**: `playing`, `time`, `play()`, `pause()`, `seek()`, `renderer` (`"auto" | "webgpu" | "webgl2"`). Auto picks WebGPU when the project and the browser allow, else WebGL2 if the project allows, else an error event and a fallback slot.
- **TypeScript or JavaScript**: the wrappers are TypeScript with JSDoc; JavaScript output strips the types with Oxc's transformer and keeps the JSDoc.
- The emitters stay in Rust, in core, and format through Oxc's codegen. Tests type-check the wrappers with `tsc` and compile the Svelte one with the Svelte compiler.

### Compatibility, unchanged

`GraphModel::compatibility()` stays the source for what each target can run, derived from the render plan. Two additions: the requirement list also picks the binary tier (above), and `Component` loses `CpuTier` as a blocker once the CPU tier ships in the player (Later).

### One codegen, two shading languages, unchanged

Core emits WGSL only and translates it to GLSL ES 3.00 with naga. A gap naga can't cover becomes a codegen change for every backend, or an incompatibility.

## Compute on WebGL2

Best effort, after the first release. WebGL2 has no compute, storage, atomics or workgroup memory, but some of the motion plan's features map onto render passes. With `player-core`, a port is a different list of commands for the WebGL2 backend, decided in Rust from the backend's capabilities, plus shaders from codegen.

| Feature                                                      | On WebGL2                                                                                                                                                                          |
| ------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Compute zone without Workgroup Share or Read                 | A fragment pass over the domain, when `texelsPerWorkgroup` equals the workgroup size (each invocation writes its own texel). Invocation's outputs derive from the texel. **Port.** |
| Scatter (texture items with `position`)                      | A points draw, one vertex per invocation, its position from a vertex shader reading textures with `texelFetch`. Collisions are unspecified on WebGPU too. **Port.**                |
| Atomic add, min, max into buffers or textures                | Blending `FUNC_ADD`, `MIN`, `MAX` into a float target: exact for integers up to 2^24. Integer targets can't blend. **Port where values fit, else incompatible.**                   |
| Buffers read by Read Buffer                                  | A data texture, indexed by `texelFetch`. **Port.**                                                                                                                                 |
| Workgroup memory, barriers, Workgroup Reduce, Custom Compute | **Incompatible.** Reduce Texture can be rebuilt from render passes (a mip-like chain) if needed.                                                                                   |

Each "port" row is its own step when it's wanted; until then it's an incompatibility with a reason.

## Steps

Each step: one commit, check and lint as AGENTS.md says, a changeset where it's user-facing.

### Steps 1–12 under revision 2

Revision 2 doesn't keep revision 1's work as it is. Each done step is either still right whatever the player is written in (kept), right in purpose but built on the TypeScript player (reworked by the step named), or made pointless by `player-core` (deleted by the step named). Nothing marked reworked or deleted should be extended before then.

| Step                                    | Under revision 2                                                                                                                                                                                |
| --------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1. Compatibility analysis in core       | **Kept.** Also picks the binary tier (step 18).                                                                                                                                                 |
| 2. Colour targets over 4 on WebGL2      | **Kept.**                                                                                                                                                                                       |
| 3. Backend interface                    | **Reworked** (steps 14–15): the interface becomes "carry out this command list". The GPU-calling code in `src/webgpu/` and `src/webgl2/` is kept; what decides what to call moves to Rust.      |
| 4. GLSL in core, through naga           | **Kept.** Moves from on-request in the editor to export time for exports (step 16).                                                                                                             |
| 5. WebGL2 backend                       | **Kept** as GPU code, **reworked** to read commands (step 15).                                                                                                                                  |
| 6. GPU fixtures on both backends        | **Kept.** Traces are added beside them (step 14).                                                                                                                                               |
| 7. Backend choice in the app            | **Kept.**                                                                                                                                                                                       |
| 8. Measurements                         | **Kept** as the baseline step 15 must match.                                                                                                                                                    |
| 9. Frame programs emitted as TypeScript | **Deleted** (step 16), with the TypeScript `graph-math`, the copied helpers and their parity tests.                                                                                             |
| 10. `$player` split from the runtime    | **Reworked** (steps 14–15): the package stays, but its plan walk, loops, slots, texture pool, simulation and clock move to `player-core`; it keeps backends, media, element and animation loop. |
| 11. Props schema in core                | **Kept.**                                                                                                                                                                                       |
| 12. Custom Element export               | **Reworked** (step 16): `project.ts` becomes `project.bin`; the element wrapper, the emitters' structure and the UI test stay.                                                                  |

### Phase 4: `player-core`

13. **Crate and size budget.** Create `player-core` and its WASM build (`scripts/build-player-wasm.sh`, an Nx target) with the size settings of "The smallest binary per export", step 1. Move into it, or into small crates it shares with `shader-graph`: the plan types, the frame executor, `graph-math`. Export a single "load and evaluate frame values" entry to start. Add a CI check of the brotli size of the binary and of the player's JS, failing over budget. _Budget_: start from the first measurement, aiming at 50 KB brotli for the binary; record the numbers in the commit message and in `perf-baselines.md`. If the first build is far over, find what's large (`twiggy`) and fix that before going on.
14. **Clock, plan walk, loops, slots, resources.** Port the TypeScript player's backend-free logic to `player-core`, behind a Rust API that writes the command list. Define the command format in Rust and generate its TypeScript reader. Record command traces for every GPU fixture and both perf projects (`fixtures/traces/`).
15. **Backends read commands.** The TypeScript backends carry out the command list; `$player` keeps the backends, media glue, element and animation loop, and drops the logic step 14 moved. The editor's runtime uses `player-core` through the core's WASM (linked in, not a second module). _Done when_: GPU fixtures pass on both backends, the export UI test passes, and the perf projects are no slower than step 8's numbers. Update the `AGENTS.md` files of `player`, `runtime` and core for the new split.
16. **Exports as data.** `project.bin` replaces `project.ts`; the element loads it into `player-core`. Delete the TypeScript frame emitter, `EmittedFrame`, the TypeScript `graph-math`, the copied helpers and their parity tests.

### Phase 5: distribution

17. **The page host**: one device or context, one loop, shared programs and decoders, offscreen components paused, WebGL2 components drawn in one context and copied to their canvases. _Tests_: a UI test page with 20 components on WebGL2, all drawing, none losing its context.
18. **Feature tiers and trimming.** Cargo features `compute` and `cpu` (empty until those land, so the build setup exists), CI builds each combination, the export picks by requirements. Measure what share of the binary the frame operations take; do the `walrus` table rewrite only if it's large enough to matter, with a test that a trimmed binary still evaluates the project's frame values exactly.

_Done (2026-12-11)_: `compute` and `cpu` are empty features of `player-core`; the build makes four binaries (`player-core.wasm`, `-compute`, `-cpu`, `-compute-cpu`), each size-checked. The export picks the tier from the requirement kinds `compatibility` lists (`Tier::covering`), and the element names it. The frame operations are about 17% of the binary raw, inlined into the executor with no function table to rewrite, so the `walrus` rewrite is not built. Measurements and the decision are in `perf-baselines.md`.

19. **npm and inline modes.** The package's layout (JS, binaries, types), the export's mode option, mediabunny as a dynamic import only for projects with video. The format version in `project.bin`, checked by the player, with a clear error for a newer major version. _Tests_: an npm-mode and an inline-mode export of the same fixture, each loaded by a bare page in a UI test, reading back the same pixels.

_Done (2026-12-11)_: `ExportOptions.mode` is `npm` (the element imports `$player/element`; the name is one constant, `PLAYER_PACKAGE`, until the package is published) or `inline` (it imports `./player/js/element.js`, and `Export.player` names the tier's binary and whether video code is needed). The package is `dist/` (JS, and types made self-contained by copying the `$core` declarations it uses into `dist/core-types/`), `wasm/` (the four tiers), and `inline/` (`player:build-inline`: a split bundle and a `manifest.json` of the files every export needs and the video-only ones). Binaries resolve as `../wasm/<file>` from the JS folder, so one rule serves the package and the inline bundle. mediabunny is a dynamic import on the first video: the inline entry is 21.0 KB brotli, the mediabunny chunk 149 KB, each binary 58.6 KB. The format version was already checked (`player_plan::file`). `export-modes.ui.ts` draws an npm export bundled against the built package and an unbundled inline export, on both renderers, with equal pixels. The single-file variant (binary embedded as base64) is not built.

### Phase 6: wrappers and the editor

20. **Svelte export**: the wrapper over the element, compiled by the Svelte compiler in the test. _Changeset_: "Export a project as a web component, a Custom Element or a Svelte component, with its exposed inputs as properties."

_Done (2026-12-11)_: `ExportOptions.svelte` also writes `<ClassName>.svelte` (`export/svelte.rs`), beside the element, in both languages and both modes. It imports `./<tag>.js`, which Vite and TypeScript's bundler map to the `.ts` or `.js` element alike, where an extensionless import needs an extension list and fails in plain ESM. Its props are the element's uniform props, typed and documented as the element's (`ts_type` and `doc_text`, shared with `element.rs`), with `playing`, `time`, `renderer`, `onerror` and the fallback `children`. Compiled and unused props are fixed at export and read-only on the element, so they aren't the component's: passing one is a type error. `time` seeks, `play()`, `pause()` and `seek(t)` are exported over the bound element, and the `error` event is forwarded to `onerror`. A tag with a dot is refused, since Svelte reads a dot as a component member. The test compiles every fixture's component in both languages with `svelte/compiler` (`compileSvelte` in `testing/svelte.ts`) and asserts no errors and no warnings; Svelte 5 strips the TypeScript itself, so no preprocessor runs. Not built: the component is not type-checked (the test only compiles it), and the editor has no option for it yet (step 21).

21. **Export in the editor**: a dialog with the target, language, renderers to include, npm or inline, and the compatibility report; writes a zip, or a folder in the desktop app later.

_Done (2026-12-11)_: File, "Export as component…" (beside "Export video…", in the menubar and the preview's menu) opens a dialog with the tag (defaulting to `my-shader`, since projects have no name yet), the target (Custom Element or Svelte component), the language, the renderers (WebGPU, and WebGL 2 by default when the project runs on it; at least one), npm or inline with a line of help each, and the report of what the chosen renderers and the component can't run, each reason with its nodes. Export is disabled while `exportProject` refuses, showing the core's message. It downloads `<tag>.zip` with the export's files, `assets/<file>` for each asset and, for inline, `player/` from the inline bundle. Core writes the zip (`archive::pack`, a generic deflating writer with its own tests, exposed as `packZip`). The inline bundle is served from `apps/web/static/player/`, copied from `packages/player/inline` by `web:build` and `web:dev`, which depend on `player:build-inline`. `inlinePlayerFiles` (in `$player`) decides which files an inline export carries, and both the editor and `export-modes-page.ts` use it. Tests: the zip writer (Rust), `inlinePlayerFiles` (bun, video and non-video), and a UI test that exports the default scene inline as a Svelte component and reads the zip's entries. Not built: a folder in the desktop app, the single-file variant (binary embedded as base64), and a tag check in the dialog before export (the core's message shows once the tag is refused).

22. **Framework wrappers**: React, Vue, Angular, Solid and Preact beside Svelte, each a thin component over the element, emitted in Rust (`export/<framework>.rs`) and picked by `ExportOptions.framework`.

_Done (2026-12-11)_: targets are the latest stable majors on npm that day: Svelte 5, React 19, Vue 3.5 (3.6 was a release candidate), Angular 22, Solid 2, Preact 11. One table in core (`export/framework.rs`) names each target and the exact versions it's tested with; the dialog shows both, and `export-checks`' `versions.test.ts` fails when the installed versions drift from it. Each wrapper takes the uniform props as DOM properties (compiled props are fixed at export), `playing`, `time`, `renderer`, the fallback children, `play`/`pause`/`seek` the framework's way (`ref` + `useImperativeHandle`, `expose`, public methods, a `ref` callback), and the `error` event the framework's way. The checks run each framework's own compiler or checker at the pinned versions (Angular AOT with `strictTemplates`, `@solidjs/compiler` for Solid 2, TypeScript strict for the rest) and a UI test per framework mounts the wrapper with its real runtime and reads back pixels on both renderers. They live in `packages/export-checks`, with their own TypeScript (6.0.3: Angular 22's compiler needs `>=6.0 <6.1`), so the repo can move to TypeScript 7 without them. Angular is TypeScript only.

### Later

- Compute on WebGL2, row by row of the table above.
- The CPU tier in exports: its executor behind the `cpu` feature, audio input in the backend glue (an AudioWorklet).
- The desktop app's wgpu backend, carrying out the same command list natively, held to the same fixtures and traces.
- Rust toolchains for the checks (see below).

## Moving the checks to Rust toolchains

Not required. If the repo moves from `tsc` to **tsrs** (the TypeScript compiler ported to Rust, in Oxc) and from the Svelte compiler to **rsvelte** (Svelte 5's compiler ported to Rust), the export's checks follow, because they only run the generated files through whatever the repo uses:

1. Keep the checks behind two test helpers, `typecheck(files)` and `compileSvelte(file)`, so the tool is named in one place.
2. When the repo switches, change those helpers and nothing else. Run both tools side by side for a release first: same pass or fail on every fixture export.
3. Once both are crates the tests can call, the checks can move into core's Rust tests, next to the emitters, instead of a Bun test reading their output.

## Risks

- **Binary size**: the budget may not hold once compute and the CPU tier land. The tiers keep projects that don't use them from paying; the CI check shows each increase when it happens.
- **Two languages per frame**: one call into WASM per frame is cheap, but a backend that has to ask `player-core` mid-frame (a media frame not ready, a lost context) needs a defined answer in the command format, not a callback. Design those cases in step 14.
- **Generated reader drift**: the TypeScript command reader is generated and checked in CI; never edit it by hand.
- **Sharing one WebGL2 context** costs a copy per component per frame. Measure in step 17 with many components; fall back to a context per component below a small count if the copies cost more than they save.
- **`EXT_color_buffer_float` coverage on older mobile**: half-float targets are everywhere the motion plan cares about; where they aren't, the backend reports it rather than degrading.
- **Long shaders on WebGL**: context loss on a long frame. Handle `webglcontextlost` and rebuild from `player-core`'s resource list.

## References

- [Introducing tsrs](https://blog.cloudflare.com/typescript-rust-port/) (Cloudflare, 2026-10-20)
- [rsvelte](https://sveltethemes.dev/baseballyama/rsvelte) (baseballyama)
- naga's GLSL backend: the `glsl-out` feature of the `naga` crate
- [walrus](https://docs.rs/walrus), WASM transformation in Rust

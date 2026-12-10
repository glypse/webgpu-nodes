# Web export and a WebGL2 renderer

Status: draft, 2026-12-10. To start after the Rust release. Two linked features:

1. **A WebGL2 renderer**, web only, for browsers or devices without WebGPU. The desktop app will use wgpu everywhere and doesn't need it.
2. **Web export**: a project compiled into a component to drop into a site or app. Targets, in order: a framework-free Custom Element (TypeScript or JavaScript), a Svelte component, then React and Vue later.

Both are **best effort**. Many projects run under both from day one; a project that uses something a target can't do says so, naming the nodes and the reason, instead of failing quietly. Features are allowed to be "WebGPU only" or "not exportable". Covering more is later work, feature by feature.

## Where things stand

- **Passes are fragment shaders.** Every pass draws a full-screen triangle (`codegen/program.rs`). There are no compute, storage buffer, atomic or workgroup features yet. A pass can write several targets, in any format of `passes/textures.rs`, integers included. Codegen already avoids filtering 32-bit floats (`is_filterable`).
- **Compute is coming.** `motion-estimation.md` phases 9–15 add compute passes, a Compute zone with workgroup memory, Custom Compute, buffers, atomics and scatter. Those don't exist in WebGL2; see "Compute on WebGL2" below.
- **The CPU tier is coming.** `cpu-tier.md` adds audio analysis at a block rate, on the CPU. An export of a project using it needs that executor too.
- **Frame values run in Rust.** The runtime evaluates each plan's frame program through `FrameEvaluator`, which is part of the core WASM build (about 14 MB). An export can't ship that build.
- **GPU fixtures are data** (`fixtures/gpu/`): a project and what to read back. The same fixtures can run on any backend.
- **The runtime** (`packages/runtime`, about 2,800 lines in the renderer side) is TypeScript over WebGPU. Plan walking, the clock, loops, slots and the texture pool aren't tied to WebGPU.

## Decisions

### Compatibility is a core analysis

Which targets a project can run on is a rule, so it lives in core and every front end agrees on it. `GraphModel::compatibility()` gives, per target (`webgl2`, `component`), the list of reasons it can't, each with the nodes responsible:

```rust
pub struct Incompatibility {
    pub target: Target,          // WebGl2 | Component
    pub requirement: Requirement, // Compute, WorkgroupMemory, Buffers, Atomics, Scatter,
                                  // ColorTargets(n), WgslBuiltin(name), CpuTier, EditorOnly, ...
    pub nodes: Vec<NodePath>,
}
```

Derived from the **render plan and its programs**, not from walking the graph: the plan is what runs, so a node that doesn't reach the output never blocks an export. Built-ins used by Custom WGSL are found by parsing the pass's module with naga (a normal dependency then, not only a dev one; bundle size isn't a concern).

The editor shows the result where export is offered, and a backend switch shows it before switching.

### One codegen, two shading languages

Core keeps emitting WGSL only. For WebGL2, each pass's WGSL goes through naga's GLSL ES 3.00 backend (`glsl-out`), in core, on demand, cached with the plan's programs. No second emitter.

Where naga's GLSL ES output lacks something codegen uses, change codegen for every backend rather than branching per language. The known one: `textureNumLevels` (`codegen/texture_read.rs`, `nodes/texture.rs`) isn't in GLSL ES 3.00. Codegen knows every texture's level count from its size, so it can come from the frame block. Check what naga does with it before changing anything.

Uniform blocks: naga writes them as std140. For the scalars, vectors and arrays our blocks hold, WGSL's uniform layout gives the same bytes, so the runtime writes one buffer for both backends. A test compares naga's reflected GLSL offsets with `program.rs`'s layout, field by field.

### Frame programs emitted as TypeScript for exports

An export doesn't load the core. Core emits each frame program as a TypeScript function: straight-line code over the compiled steps (`frame/compiled.rs`), constants folded, with names from the nodes' labels. That way it's readable and needs no runtime.

The curve, ramp and colour maths of `graph-math` get TypeScript versions in the player (below). The steps that call them stay calls, not inlined copies.

Parity: a test runs every emitted program against the recorded digests in `tests/frame_values/`, under Bun. Exact f32 equality, as the Rust executor is held to (`Math.fround` at each step).

The editor keeps running frame programs in Rust; only exports use the emitted code.

### What an export is

```
my-shader/
  project.ts          generated: passes (WGSL, and GLSL when WebGL2 is enabled), uniform layouts,
                      the render plan, the frame program, the props schema, asset URLs
  element.ts          generated: <my-shader> Custom Element over project.ts
  MyShader.svelte     generated: wraps the element's class, props as $props()
  assets/             images and videos the project uses
```

- **Props** are the root document's exposed inputs: typed, with defaults and ranges in JSDoc. Enums become string unions. Texture inputs take a URL, an `HTMLImageElement`, `HTMLVideoElement` or `HTMLCanvasElement`. A Custom Element reflects scalar props as attributes.
- **Playback** props and methods: `playing`, `time`, `play()`, `pause()`, `seek()`, `renderer` (`"auto" | "webgpu" | "webgl2"`). Auto picks WebGPU when the project and the browser allow, else WebGL2 if the project allows, else an error event and a fallback slot.
- **The player** (`packages/player`, new): the runtime minus anything the editor alone uses (GPU timing, probes, readback), with both backends, the TypeScript `graph-math`, and the Custom Element base class. It's an npm dependency of the generated code: versioned, tree-shaken, kept out of the generated files so those stay short and readable. Pre-alpha, before it's published, the export can vendor it.
- **TypeScript or JavaScript**: generated code is TypeScript with JSDoc. JavaScript output strips the types with Oxc's transformer and keeps the JSDoc, so editors still get types.

### Generating the code

The emitters are Rust, in core, writing text from templates, as codegen writes WGSL. Formatting goes through Oxc's codegen (parse, then print), so output is stable and consistently formatted.

The tests check every generated export with the repo's own tooling: `tsc` type-checks it and the Svelte compiler compiles the wrapper. Nothing in the emitter depends on either.

## Compute on WebGL2

Best effort, after the first release of both features. WebGL2 has no compute, storage, atomics or workgroup memory, but some of the motion plan's features map onto render passes:

| Feature                                                      | On WebGL2                                                                                                                                                                          |
| ------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Compute zone without Workgroup Share or Read                 | A fragment pass over the domain, when `texelsPerWorkgroup` equals the workgroup size (each invocation writes its own texel). Invocation's outputs derive from the texel. **Port.** |
| Scatter (texture items with `position`)                      | A points draw, one vertex per invocation, its position from a vertex shader reading textures with `texelFetch`. Collisions are unspecified on WebGPU too. **Port.**                |
| Atomic add, min, max into buffers or textures                | Blending `FUNC_ADD`, `MIN`, `MAX` into a float target: exact for integers up to 2^24. Integer targets can't blend. **Port where values fit, else incompatible.**                   |
| Buffers read by Read Buffer                                  | A data texture, indexed by `texelFetch`. **Port.**                                                                                                                                 |
| Workgroup memory, barriers, Workgroup Reduce, Custom Compute | **Incompatible.** Reduce Texture can be rebuilt from render passes (a mip-like chain) if needed.                                                                                   |

Each "port" row is its own step when it's wanted; until then it's an incompatibility with a reason.

## CPU tier in exports

Once audio analysis lands, a project using it exports only when the CPU executor ships too: a small WASM crate holding that executor and only the operations the project uses, not the core. Until that exists, CPU-tier nodes are `Requirement::CpuTier`: not exportable. WebGL2 is unaffected (the CPU tier isn't a GPU feature).

## Steps

Each step: one commit, check and lint as AGENTS.md says, a changeset where it's user-facing.

### Phase 1: compatibility and a backend interface

1. **Compatibility analysis** in core, from the plan, with a test per requirement (a fixture project that hits it). Exposed through `crates/wasm` and `model.ts`. _Done when_: every fixture project reports what it needs; today's fixtures all report WebGL2-compatible, except ones over 4 colour targets or with Custom WGSL using an ES 3.1 built-in.
2. **Colour targets**: WebGL2 guarantees 4 draw buffers, WebGPU 8. Keep 8, report more than 4 as a WebGL2 incompatibility. No limit change.
3. **Backend interface** in the runtime: pull what `Renderer` and `CompiledPlan` ask of WebGPU (textures, programs, passes, uploads, readback, mips, media frames) behind an interface; WebGPU is its first implementation. No behaviour change; GPU fixtures pass unchanged.

### Phase 2: WebGL2

4. **GLSL in core**: naga `glsl-out` per pass on request, cached with the programs; uniform layout test against `program.rs`; handle `textureNumLevels`. _Done when_: every GPU fixture's passes translate, or report why not.
5. **WebGL2 backend**: framebuffers with several draw buffers, float render targets behind `EXT_color_buffer_float` (missing: an error, not a black canvas), integer textures, samplers, the box-filter mips as a pass (not `generateMipmap`, which filters differently), video frames by `texImage2D`, readback with `readPixels`, lost-context handling.
6. **Fixtures on both backends**: the GPU fixture page runs each fixture on WebGPU and WebGL2 and compares both with the expectation. Differences to look for: integer division by zero and `i32::MIN / -1` (defined in WGSL, undefined in GLSL), NaN handling, derivatives. Fix in codegen where it's ours to define (polyfilled division, as naga does for other backends).
7. **Backend choice in the app**: WebGL2 when `navigator.gpu` is missing or no adapter comes, a setting to force either, the compatibility report when the project can't run on the one chosen. _Changeset_: "Projects run on WebGL2 where WebGPU isn't available, except for features that need WebGPU, which are listed."
8. **Measure**: the demo and large perf projects (`perf-baselines.md`) on both backends; record CPU encoding and GPU time.

### Phase 3: export

9. **Frame programs to TypeScript** in core, with the parity test on `tests/frame_values/`; TypeScript `graph-math` in the player, with its own parity tests on the shared fixtures.
10. **Player package**: split from the runtime what an export needs; the runtime then depends on it, so the editor and exports draw with the same code.
11. **Props schema** in core: the root's exposed inputs as typed props, enums, ranges, texture inputs.
12. **Custom Element export**: `project.ts`, `element.ts`, assets, TypeScript and JavaScript. Generated code type-checks with `tsc` in a test per fixture project. A UI test (Bun.WebView) loads an exported fixture in a bare page and reads pixels back on both backends.
13. **Svelte export**: the wrapper, compiled by the Svelte compiler in the test. _Changeset_: "Export a project as a web component, a Custom Element or a Svelte component, with its exposed inputs as properties."
14. **Export in the editor**: a dialog with the target, language, renderers to include, and the compatibility report; writes a zip, or a folder in the desktop app later.

### Later

- React and Vue wrappers (thin, over the Custom Element class).
- Compute on WebGL2, row by row of the table above.
- CPU tier in exports (WASM executor).
- Rust toolchains for the checks (see below).
- Shader precompilation for exports: WGSL and GLSL already generated, so the player never loads naga or core.

## Moving the checks to Rust toolchains

Not required. If the repo moves from `tsc` to **tsrs** (the TypeScript compiler ported to Rust, in Oxc) and from the Svelte compiler to **rsvelte** (Svelte 5's compiler ported to Rust), the export's checks follow, because they only run the generated files through whatever the repo uses:

1. Keep the checks behind two test helpers, `typecheck(files)` and `compileSvelte(file)`, from the start, so the tool is named in one place.
2. When the repo switches, change those helpers and nothing else. Run both tools side by side for a release first: same pass or fail on every fixture export.
3. Once both are crates the tests can call, the checks can move into core's Rust tests, next to the emitters, instead of a Bun test reading their output.

## Risks

- **`EXT_color_buffer_float` coverage on older mobile**: half-float targets are everywhere the motion plan cares about; where they aren't, the backend reports it rather than degrading.
- **naga's GLSL ES backend gaps**: found in step 4, by translating every fixture. A gap naga can't cover becomes either a codegen change for all backends or an incompatibility.
- **Long shaders on WebGL**: same watchdog as WebGPU (context loss on a long frame), but WebGL can't recover a lost context as cleanly. Handle `webglcontextlost` and rebuild.
- **Two backends to keep equal**: every new runtime feature lands with its fixtures running on both, or its requirement registered as WebGPU-only in the same commit.

## References

- [Introducing tsrs](https://blog.cloudflare.com/typescript-rust-port/) (Cloudflare, 2026-10-20)
- [rsvelte](https://sveltethemes.dev/baseballyama/rsvelte) (baseballyama)
- naga's GLSL backend: the `glsl-out` feature of the `naga` crate

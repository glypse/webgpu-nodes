# Motion estimation: design and implementation plan

Status: revision 2, 2026-11-20. Written to be implemented in order, one commit per step, by an agent that hasn't seen the design discussion. Every phase is required; none is optional. Read §1–§4 before starting any step, then your step in §6 and the sections it points to.

## 1. Goal

Estimate motion vectors between frames of any texture (a video, or anything the graph renders) and give them to the graph as a **flow texture**, to show motion, warp images with it (datamosh, motion blur, stabilisation, frame interpolation) and react to it.

Two estimators ship, sharing every convention:

1. **Optical Flow** (pyramidal Lucas–Kanade): dense and sub-pixel, built from render passes, a loop of passes and mip levels.
2. **Block Motion** (hierarchical block matching): one vector per block, like a video codec's, built on a compute zone with workgroup memory.

Both are stdlib groups made of ordinary nodes, so users can open and change them. Getting there makes the program more general on the way; each capability below is useful far beyond motion.

| Capability                                                             | What it removes                                                   | Phase |
| ---------------------------------------------------------------------- | ----------------------------------------------------------------- | ----- |
| Textures of any size and format                                        | Everything rendered is canvas-sized half float                    | 1     |
| Frame values: values the same for a whole pass, computed on the CPU    | Sizes, counts and times having to be compiled in                  | 2     |
| Render Texture: sized passes, several outputs, mips, exact texel reads | No control over what a pass draws                                 | 3     |
| Simulation state of any size                                           | State only canvas-sized                                           | 4     |
| Video frames at any time                                               | Only the frame at the project's time                              | 5     |
| Repeat Passes zone: loops of passes                                    | Iterative algorithms unrolled to a cap and picked by Index Switch | 6     |
| Compute passes                                                         | Only render passes                                                | 9     |
| Compute zone, workgroup memory                                         | Cooperation between pixels, reductions                            | 10    |
| Custom WGSL with module code and textures; Custom Compute              | Escape hatches that can't reach everything                        | 11    |
| Buffers, atomics, scatter                                              | Writing only to one's own pixel                                   | 14    |

## 2. Where things stand (read before changing anything)

- **Texture sockets** (`packages/core/src/types/values.ts`, `TEXTURE`): a Texture socket isn't a WGSL value. Each resolves _while compiling_ to one image, a `TextureSource` (`packages/core/src/passes/sources.ts`): `media` (an asset's file, or a video's frame at the project's time), `render` (a value linked to a Texture input, rendered over a **canvas-sized `rgba16float`** texture in a pass of its own, `renderTextureId`), `state` (a simulation's state item, in two canvas-sized textures swapping roles between frames, `passes/simulation.ts`), `empty`.
- **`TextureSources`** resolves sockets per group instance (`instance(path)`), through reroutes, group inputs and outputs, Match and Index Switch (whose cases must be known while compiling), and reports invalid links with a reason (`TextureResolution` of kind `invalid`). `readsZoneState` makes a value computed in a repeat zone unrenderable. `PassAnalysis` (`passes/analysis.ts`) tells the editor what each link does (`sample`, `render`, `invalid`); `GradientEdge.svelte` draws it.
- **Zones** (`packages/core/src/zones/`): pairs of boundary nodes, `ZoneKind` `repeat` | `simulation`, `ZONE_BOUNDARIES` naming each kind's node types. Membership, nesting and invalid links are derived from links by `analyzeZones`, never stored. A repeat zone is a WGSL `for` loop inside one pixel's computation (`generate.ts`, around `vars.index`); repeat zones can't carry textures (tested in `zones/simulation.test.ts`).
- **Codegen** (`packages/core/src/codegen/generate.ts`): `generateShader(graph, { target, sources, uniformScopes })` emits `fn frag(uv)`. `target` is a _probe_: a socket to draw (render passes, previews) or a simulation's items. Unlinked input values in `uniformScopes` are uniforms (editing them doesn't recompile), elsewhere literals. Branching nodes (Switch, Match, Index Switch) emit `select`, so the only control flow in generated code is repeat zones' loops. `BodyEmitter.sampleAtPixel` reads a texture linked to a value: `textureLoad` at the pixel for `render`/`state` (it assumes they have the pass' size), `textureSampleLevel` for media.
- **Programs** (`codegen/program.ts`): `buildProgram` wraps a fragment into a module. Bindings in `@group(0)`: 0 the frame block (`RuntimeFrame`: time, delta, resolution, frame, display_p3, simulation_delta), 1 uniforms, then textures, then samplers. `runtime_fragment` (private) holds `uv` and `position`.
- **Plans** (`codegen/plan.ts`): `generateRenderPlan` walks from the frame's pass to the passes it reads, each once: `RenderPlan { resources, passes, uniforms }`, a flat list. `ResourceDecl` says _"Open to more kinds: buffers (compute), sizes other than the canvas'"_.
- **Runtime** (`packages/runtime/src/renderer.ts`): `Renderer.compile` makes a `CompiledProgram` per pass (render pipelines, explicit bind group layouts). `CompiledPlan.encode` allocates transients the size of the target, binds sources (`TextureOf`) and encodes passes in order. **Each `CompiledProgram.encode` writes its frame block with `queue.writeBuffer` before encoding: fine while a program runs once per command buffer, wrong as soon as one runs several times in one (all its passes would read the last write).** `SimulationState` keeps state pairs. Exports (`readPixels`, `simulate`) reuse `CompiledPlan.encode`.
- **Editor** (`packages/editor/src/lib/components/Editor.svelte`): regenerates the plan when `reachableShaderHash` changes; `Preview` (`preview.svelte.ts`) compiles it.
- **CPU evaluation** (`packages/core/src/testing/evaluate.ts`): evaluates graphs per pixel on the CPU for tests, including renders and repeat zones, by a switch over node types with tables (`UNARY`, `BINARY`, …). Not used in production; it doesn't round to f32.
- **Stdlib groups**: TypeScript in `packages/core/scripts/stdlib/groups/`, built by `builder.ts` (which has `repeat` zones and `call` for groups) into JSON with `bun run stdlib:build`. `blur/index.ts` shows the pattern this plan removes: a compiled iteration count picking among unrolled stages with `g.indexSwitch`, because passes can't loop.
- **Tests**: `bun test`; WGSL validated with naga when installed (`testing/wgsl.ts`: `validateFragment`, `validateProgram`). No GPU in tests.

## 3. Conventions (every step follows these)

- **Flow texture**: `rg` = the pixel's motion vector, `b` = a confidence or cost (documented per producer), `a` = 1.
- **Direction**: the vector `v` at a pixel `uv` of the _current_ frame is the displacement _from the previous frame to the current one_: what is at `uv` now was at `uv - v` before. The previous frame warped onto the current one is `previous(uv - v(uv))`.
- **Units**: UV units, as the UV node gives them: origin bottom-left, **y up**, x in fractions of the width, y of the height. No rescaling between pyramid levels. Lengths shown or compared are in fractions of the canvas' **height**, like blur radii: `vh = v * vec2f(resolution.x / resolution.y, 1.0)`, the same at any pass size.
- **UV space vs texel space**: fragment-style graphs sample at `uv ± texel` (`texel = 1 / resolution`, y up). Texel reads (`Load Texel`, compute) use integer coordinates, rows down. A texel offset `o = (dx, dy)` (dy down) in UV is `vec2f(o.x, -o.y) / vec2f(size)`. Never mix the two in one formula.
- **Luma**: Rec. 709 luminance of linear RGB, `dot(rgb, vec3f(0.2126, 0.7152, 0.0722))`.
- **Resolution node**: the size of the pass being drawn or dispatched (as `runtime_frame.resolution` already is). Texel maths stays right at any size.

## 4. Design

### 4.1 Three tiers of values

Every value in a graph is in one of three tiers, derived from links like zone membership:

| Tier         | Known                               | Examples                                                                                                                                                                                 | Changing it        |
| ------------ | ----------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------ |
| **compiled** | while compiling                     | enum values, compiled group inputs, node settings, formats, workgroup sizes                                                                                                              | recompiles         |
| **frame**    | on the CPU, before each pass        | unlinked input values, Time's outputs, canvas size, Resolution, Texture Size, a Repeat Passes zone's iteration, and any node with a CPU implementation whose inputs are all frame values | rewrites a uniform |
| **pixel**    | per pixel or invocation, on the GPU | UV, samples, a repeat zone's iteration, a compute zone's invocation ids                                                                                                                  | —                  |

Frame values are what makes the rest flexible: render sizes, iteration counts, video times, block sizes and buffer lengths are frame values, so they can be linked to maths (`2^-level`, `ceil(log2(size))`, Time) instead of being picked from enums or compiled in.

- **Analysis** (`packages/core/src/frame/analysis.ts`, new): per group instance, which outputs are frame values. A node output is frame-valued when its node has a CPU implementation and every input it reads is frame-valued or compiled; sources as in the table. Group instances pass the tier of their inputs through. Memoised per graph state, like `zoneAnalysis`.
- **Where a frame value is required** (a size, an iteration count, a video time, a buffer length), linking a pixel value makes the link invalid, drawn red with the reason "Needs a value that's the same for the whole frame".
- **CPU implementations live on descriptors**: `NodeDescriptor.cpu?: (ctx: CpuCtx) => Record<string, Value>` with `CpuCtx { inputs, inputTypes, outputTypes, data, constant }`. The tables in `testing/evaluate.ts` move there, and the test evaluator calls them, so production and tests share one implementation per node. f32 results are rounded with `Math.fround` and integers wrap as WGSL's (`| 0`, `>>> 0`, `Math.imul`), so CPU and GPU agree. Repeat zones whose inputs are all frame values are frame values too: the evaluator already runs loops.
- **Frame programs**: core compiles the frame values a plan needs into a `FrameProgram` (`frame/program.ts`): steps in order, each a node's type, data, resolved types and argument references (`{ step, output }`, a literal, or a source: `time`, `delta`, `frame`, `canvas`, `pass-size`, `iteration:<loop id>`, `texture-size:<resource id>`, `uniform:<name>`). `evaluateFrame(program, env)` in core interprets it with the descriptors' `cpu`. No `eval`: the Content Security Policy forbids it.
- **In shaders**: codegen _hoists_ frame values read by pixel computations into a third uniform block, `RuntimeFrameValues` at binding 2 (textures and samplers move up by one), which the runtime writes before each pass. A frame value depending only on literals isn't hoisted: it stays WGSL, which the compiler folds. The existing uniforms (binding 1) stay as they are.
- **Editor**: frame-valued links are drawn distinctly (style decided in step 2.5), so users see which values can drive sizes and counts.

### 4.2 Texture sizes, formats and reads

```ts
// packages/core/src/passes/textures.ts (new)
export const TEXTURE_FORMATS = [
	"rgba16float",
	"rg16float",
	"r16float",
	"rgba32float",
	"rg32float",
	"r32float",
	"rgba8unorm",
	"rgba32uint",
	"rg32uint",
	"r32uint",
	"rgba32sint",
	"rg32sint",
	"r32sint",
] as const;
export type TextureFormat = (typeof TEXTURE_FORMATS)[number];

/** A size: a scale of the canvas or of another resource, or pixels. Its numbers are frame values. */
export type TextureSize =
	| { kind: "scale"; scale: FrameArg; of: "canvas" | { resource: string } }
	| { kind: "pixels"; width: FrameArg; height: FrameArg };

/** A frame value as plans carry it: a literal, or a value of the plan's frame program. */
export type FrameArg = number | { frame: FrameRef };

export function resolveSize(size: TextureSize, env: SizeEnv): Size;
```

- `StateFormat` (simulations) becomes `TextureFormat`: one list, one set of queries (`isFilterable`, `sampleTypeOf`, `scalarOf`, `isRenderable`, `isStorage`, `canMip`).
- Rounding: `max(1, ceil(dimension * scale))`, clamped to `maxTextureDimension2D`. Ceiling keeps every texel covered (a 1001-pixel side has 126 blocks of 8).
- Filterable: the half floats and `rgba8unorm`. 32-bit floats aren't without the optional `float32-filterable` feature, which codegen can't count on. Integer formats are read exactly only.
- **Reading a texture linked to a value** (`sampleAtPixel`), and Sample Texture's reads:
    1. same size as the pass, proved while compiling → `textureLoad` at the pixel;
    2. else filterable → `textureSampleLevel`, linear, clamped;
    3. else 32-bit float → `texture_bilinear`, a helper doing four `textureLoad`s (extension modes applied to the coordinates first, as `texture_extend` does);
    4. else integer → nearest `textureLoad`, converted to `vec4f`.
       `sameSize` is structural and only proves equality it can see (the same `of` with a literal scale of 1, both canvas-sized at 1). Anything else is sampled: still exact at texel centres, only slower.
- **Mips**: a texture made with mips (Render Texture's option, 4.3) has `floor(log2(max(w, h))) + 1` levels, generated after the passes writing level 0 by successive 2×2 box downsamples (a runtime pipeline per format). Sample Texture gets a `level` input (f32, any tier: `textureSampleLevel` takes it per pixel; the 32-bit helper reads the level asked). Integer formats can't have mips.
- **Load Texel** node (new): `texture`, `texel` (vec2i, clamped to the level's size), `level` (i32) → `value`, the exact texel, of a type picked on the node (`vec4f` / `vec4i` / `vec4u`, converted from the texture's scalar kind). It's how compute zones and exact algorithms read textures.
- **Texture Size** gets a `level` input and a `levels` output. Its outputs are frame values.

### 4.3 Render Texture

The node that makes a pass of a chosen size and format, drawing one or several values.

- **Items**: a list, like a zone's (`data.items`), each with an input taking a value or a texture, a format, and a Texture output. All items of a node are drawn by one pass into one colour attachment each, within WebGPU's limits (8 attachments, 32 bytes per texel; `attachmentGroups` already splits simulation items by them: reuse it, splitting into several passes past the limit).
- **Size**, the same for all items:
    - `mode` (compiled enum): Scale or Pixels;
    - `scale` (f32, frame value, default 1) or `pixels` (vec2u, frame value);
    - `like` (Texture, optional): what Scale is relative to. Unlinked: the first item's texture when a texture is linked to it, else the canvas.
- **Mips** (compiled toggle).
- An item fed a _texture_ resamples it (rendered like a value would be: unlike other Texture inputs, it doesn't pass through).
- Ids: `render:<path/node>:<item>`, by node and item, not by size: sizes change at runtime without recompiling.
- Any value linked to a plain Texture input still renders at the canvas' size in half float. Groups working at other sizes pin their stages with Render Textures.

### 4.4 Simulation state of any size

Simulation items get the same size settings as Render Texture items (Scale of the canvas or of a texture, or Pixels; frame values), and every `TextureFormat` for their format. Use: particle state in a fixed 1024×1 texture, a coarse temporal guess for Optical Flow. Values read from state of another size than the pass are sampled (4.2's rules).

### 4.5 Video frames at any time

- Video assets get `frameRate` (frames per second, averaged for variable frame rates), measured at import (mediabunny's packet statistics) where `duration` is read.
- The Video node gets a `time` input (f32, frame value, seconds; unlinked: the project's time through the node's playback, as now) and a `frame interval` output (`1 / frameRate`, compiled in like `duration`). The previous frame is a second Video node at `time - frame interval`; the next, `+`.
- `TextureSource` media gets the time as a `FrameArg`; its id includes the node (two Video nodes are two textures). The runtime decodes each at its time each frame. Video streams keep a small cache of recent decoded samples per asset, so neighbouring times cost no extra decode during forward playback.

### 4.6 Repeat Passes zone

A zone kind, `passes`, with node types `pass-repeat-input` / `pass-repeat-output`, labelled "Repeat Passes". It repeats the passes in it, its items kept in textures between iterations.

- **Repeat Passes Input**: inputs `iterations` (i32, frame value; clamped to `MAX_PASS_ITERATIONS` = 4096 in `graph/limits.ts`) and the initial value of each item. Outputs: `iteration` (i32, **frame value**: the same for every pixel of an iteration) and each item's current value.
- **Repeat Passes Output**: inputs: each item's next value. Outputs: each item's final value.
- **Items**: any type, textures included. Each is kept per pixel in a texture with Render Texture's size settings (frame values, **evaluated per iteration**, so a coarse-to-fine loop can change size every iteration) and a format (default: as simulations', `stateFormat`).
- What's in the zone is derived as for other zones. The passes it repeats are those reading, directly or through other passes, an item's current value or the iteration; passes that don't are computed once, before the loop.
- **Plan**: plans become trees. `PlanNode = PassDecl | LoopDecl`, with `LoopDecl { id; kind: "loop"; iterations: FrameArg; items: LoopItem[]; start: PlanNode[]; body: PlanNode[]; next: PlanNode[] }`: `start` writes the initial values, `body` the passes of an iteration, `next` the items' next values (like a simulation's step passes, grouped by `attachmentGroups`). Loops nest.
- **Runtime**: walks the tree; for a loop, evaluates `iterations`, then each iteration evaluates its frame values (with `iteration:<loop id>` set), resolves item sizes, encodes `body` and `next`, and swaps each item's pair. Item textures come from a pool by size and format. **Because a program runs many times in one command buffer, frame blocks and frame values are written into per-encode slots of one buffer, bound with dynamic offsets** (`hasDynamicOffset`, slots aligned to `minUniformBufferOffsetAlignment`), never rewritten in place. Bind groups are cached per set of textures (items alternate between two).
- Zero iterations: the outputs are the initial values.
- Nesting rules: a Repeat Passes zone can't be inside a (per-pixel) repeat zone; a repeat zone can be inside it. It can be inside a simulation zone, but a simulation zone can't be inside it: it would step several times per frame. Both are invalid links with a reason.

### 4.7 Compute passes (internal)

```ts
export type ComputeProgram = {
	kind: "compute";
	code: string;
	entry: string;
	workgroupSize: readonly [number, number];
	frame: UniformBlock;
	uniforms: UniformBlock;
	frameValues: FrameValuesBlock;
	textures: readonly { binding: number; source: TextureSource; sampleType: TextureSampleType }[];
	samplers: readonly { binding: number; filter: SamplerFilter; address: SamplerAddress }[];
	storage: readonly { binding: number; resource: string; format: TextureFormat }[];
	/** The written resource whose size decides the dispatch, and texels per workgroup. */
	domain: { resource: string; texelsPerWorkgroup: readonly [number, number] };
};
```

- `ShaderProgram` gets `kind: "render"`; the struct and binding emission of `buildProgram` becomes a shared function. Binding order: frame 0, uniforms 1, frame values 2, textures, samplers, storage textures (then storage buffers, phase 14).
- `PassDecl` becomes a union of render and compute passes, both with `reads` and `writes`.
- Codegen targets a `ComputeTarget`: a compute zone (phase 10) or a Custom Compute node (phase 11).
- Runtime: `createComputePipelineAsync`, layouts with `COMPUTE` visibility and `storageTexture: { access: "write-only", format, viewDimension: "2d" }`, `dispatchWorkgroups(ceil(w / tx), ceil(h / ty), 1)`, timestamp writes as render passes'. Transients written by compute get `STORAGE_BINDING`. WebGPU orders passes' reads and writes itself. A pass can't sample a texture it writes: assert it in core.
- Limits checked with a `ProgramError`: invocations per workgroup (`maxComputeInvocationsPerWorkgroup`), storage textures per stage (`maxStorageTexturesPerShaderStage`, 4 by default), workgroup memory (`maxComputeWorkgroupStorageSize`). The device requests the adapter's own limits for these (`requiredLimits`), not the defaults.

### 4.8 Compute zone and workgroup memory

A zone kind, `compute`, with node types `compute-input` / `compute-output`, labelled "Compute". It's one dispatch: the nodes in it run once per invocation.

- **Compute Output**: items (`data.items`), each a value input written at the invocation's texel, with Render Texture's size settings and a format, and a Texture output. Settings (compiled): `workgroupSize` (x, y; product within the device's limit), `texelsPerWorkgroup` (default: the workgroup size), `domain` (the item whose size the dispatch covers; default the first).
- **Compute Input**: outputs `texel` (vec2u) and `uv` (vec2f, the texel's centre) of the domain texel the invocation stands for: `texel = workgroup_id * texelsPerWorkgroup + min(local_id, texelsPerWorkgroup - 1)`.
- **Invocation** node (new, anywhere in a compute zone, groups called from one included): `local` (vec2u), `workgroup` (vec2u), `local index` (u32), `workgroup size` (vec2u, compiled), `domain size` (vec2u, frame value). A node, not Compute Input outputs, so groups like Workgroup Reduce can read them.
- **Membership**: nodes downstream of Compute Input are in the zone. Links into it from outside must carry frame values, compiled values or textures. A pixel value from outside is invalid: "A compute zone has no pixel outside it: compute it inside, from the zone's texel or uv". In particular a Sample Texture in the zone must have its `uv` linked (its default, the fragment's uv, doesn't exist there).
- **Nesting**: not inside a (per-pixel) repeat zone, nor inside another compute zone. Repeat zones inside it are per-invocation loops. It can be in a Repeat Passes zone (iterative compute) and in a simulation zone (it reads the previous state like any pass).
- **Sources**: each item's output is a `TextureSource` of kind `compute`, id `compute:<path/zone>:<item>`.
- **Program**: as render programs' frag, the zone's body is emitted into the entry point:

```wgsl
@compute @workgroup_size(WX, WY, 1)
fn runtime_compute_main(@builtin(global_invocation_id) gid: vec3u, @builtin(local_invocation_id) lid: vec3u,
                        @builtin(workgroup_id) wid: vec3u, @builtin(local_invocation_index) lindex: u32) {
	let runtime_size = textureDimensions(<domain item>);
	let runtime_texel = wid.xy * runtime_texels_per_workgroup + min(lid.xy, runtime_texels_per_workgroup - 1u);
	runtime_fragment.position = vec2f(runtime_texel) + 0.5;
	runtime_fragment.uv = vec2f(runtime_fragment.position.x / f32(runtime_size.x), 1.0 - runtime_fragment.position.y / f32(runtime_size.y));
	<the zone's body>
	if (all(runtime_texel < runtime_size)) {   // every invocation reaches every barrier: no early return
		textureStore(<item>, runtime_texel, <item value as texel>);
	}
}
```

**Workgroup memory**, as dataflow:

- A new non-value socket type, `shared` ("Shared"), drawn like Texture with its own colour. Like a texture, each `shared` socket resolves while compiling to one array.
- **Workgroup Share** (`workgroup-share`): input `value` (any value type), output `shared`. Each invocation writes its value at its local index of a `var<workgroup> runtime_shared_<n>: array<T, WX * WY>`. Codegen puts `workgroupBarrier()` right before and right after each write, which makes every later read safe and every rewrite in a loop safe.
- **Workgroup Read** (`workgroup-read`): inputs `shared`, `index` (u32, clamped to the array); output `value`, of the Share's value type (inferred through the link, as a reroute's is). Where `index` is workgroup-uniform, codegen reads with `workgroupUniformLoad`, so the result is workgroup-uniform for WGSL too.
- **Workgroup-uniform values** (analysis in `zones/compute.ts`, new): frame and compiled values, Invocation's `workgroup`, `workgroup size` and `domain size`, nodes whose inputs all are, and uniform reads. A Workgroup Share must be in workgroup-uniform control flow: not inside a repeat zone whose `iterations` isn't workgroup-uniform. Otherwise the link into that `iterations` is invalid, with the reason. Branching nodes emit `select`, so repeat zones are the only control flow to check.

**Workgroup Reduce** is a stdlib group (phase 10), not a native node: a repeat zone of `ceil(log2(invocations))` iterations sharing a key and a payload, each invocation keeping its partner's when better, then a share of invocation 0's result read back by all. Operations: sum, min, max, argmin and argmax (with a payload). Non-power-of-two workgroups skip partners past the end.

### 4.9 Custom code

Two node types, sharing their editors (`CodeWidget`, `SocketsEditor`) and model code (`model-custom.ts`), not merged: Custom WGSL is a function inlined in the pass that calls it, giving values; Custom Compute is a pass of its own, giving textures. Every layer (sources, codegen, types) treats them differently, so one type with a mode would be two nodes behind a check everywhere, and switching modes would change every socket's meaning.

- **Custom WGSL** gets `data.module` (module-scope code: constants, helpers; `var<workgroup>` allowed only in compute zones, since the module is shared by the pass) and Texture inputs, read in code by label (`texture_2d<f32>`, with samplers `linear_clamp` / `nearest_clamp` declared when the code uses them). Inside a compute zone it's how users write per-invocation code.
- **Custom Compute**: a whole kernel. Inputs: frame values and textures only (it has no pixel). Outputs: textures (sizes and formats as Render Texture items; later buffers). `data.code` (the entry's body), `data.module`, `workgroupSize`, `texelsPerWorkgroup`, `domain`. Code sees inputs and outputs by label, the builtins `gid`, `lid`, `wid`, `lindex`, `texel`, `size`. For patterns the zone can't express, e.g. arrays of several values per invocation.
- Socket labels can't start with generated prefixes (`runtime_`, `v_`, `h_`, `u_`, `custom_`): extend `isSocketName`.

### 4.10 Buffers, atomics, scatter

- A non-value socket type, `buffer`: a run of elements of one value type, with a length (frame value).
- **Produced by** Compute Output buffer items: element type, length, an `index` input (where the invocation writes) and a `mode` (compiled): write, or for `i32`/`u32` elements atomic add, min, max (WebGPU has no float atomics: use fixed point). Buffers are cleared to zero before the dispatch writing them.
- **Read Buffer** node: `buffer`, `index` → the element (type inferred through the link), in render passes (`var<storage, read>`) and compute zones. **Buffer Length**: a frame value.
- **Scatter**: Compute Output texture items get a `position` input (vec2i, default the texel): written there. Collisions keep one of the values, unspecified which. Items written by scatter are cleared to transparent black first.
- Simulation and Repeat Passes items can be buffers (state kept as two buffers), for particles and accumulation.

### 4.11 The estimators

**Optical Flow** (pyramidal Lucas–Kanade):

1. Luma of both frames, each into a Render Texture of format `r16float` with mips: level `L` of the mip chain is pyramid level `L`.
2. An outer Repeat Passes zone over levels, coarse to fine. `level = levels - 1 - iteration` (frame values). Item `flow` (`rg32float`), size Scale `2^-level` of the current frame's texture, initially the guess (zero, or a texture). Reading the previous iteration's flow at `uv` upsamples it (sampled, since the size differs); UV units need no rescaling.
3. Inside, a Repeat Passes zone over iterations, item `flow` at the same size. Per iteration, with `v` the flow so far, `t = 1 / resolution`, and `I0`, `I1` the two pyramids sampled at mip `level`:
    - `w = I0(uv - v)`; `Ix = (w(uv + (t.x, 0)) - w(uv - (t.x, 0))) / 2`, `Iy` likewise along `(0, t.y)`, averaged with `I1`'s gradients; `It = I1(uv) - w`.
    - One Render Texture like `flow`, two items in `rgba32float`: A = `(Ix², Ix·Iy, Iy², 0)`, B = `(Ix·It, Iy·It, 0, 0)`.
    - Window means: box filter of radius `window` **pixels at the level**, horizontally then vertically: two Render Textures with both items each, the `boxBlur1d` kernel with `direction` one texel and `radius` = `window`.
    - Solve: `det = Sxx·Syy - Sxy²`; where `det > ε`, `d = -[[Syy, -Sxy], [-Sxy, Sxx]] · (Sxt, Syt) / det` (pixels at the level, y up); next flow `v + d * t`. Confidence: the smaller eigenvalue, `(tr - sqrt(tr² - 4·det)) / 2`, `tr = Sxx + Syy`. Output `(v, confidence, 1)`.
    - Signs, derived: `I1(x) ≈ I0(x - v - d) ≈ w(x) - ∇w·d`, so minimise `Σ(It + ∇·d)²`: `(Σ∇∇ᵀ) d = -Σ∇·It`. Content moving right one pixel: `It ≈ -I0'`, `d = +1`. ✓
4. `levels` (clamped to the mips there are), `iterations` and `window` are frame values: no recompiling, no caps but the limits.

4 passes per level and iteration: 4 levels × 2 iterations ≈ 32 passes, most at small sizes.

**Block Motion** (block matching), a compute zone over the block grid, one workgroup per block:

- Domain item `vectors` (`rgba32float`), size Scale `1 / block` of `current` (frame values); `texelsPerWorkgroup` (1, 1); workgroup 8×8 (compiled; each invocation covers a share of the work, so blocks of any size work).
- Inputs (frame values): `block` (i32 ≥ 2), `radius` (i32), `penalty` (f32); `guess` (a texture: the predictor, sampled at the block's centre from Compute Input's `uv`).
- Per invocation: a repeat zone over its candidates (`c = local index; c < (2r+1)²; c += invocations`), each a SAD over the block (a nested repeat zone of `block²` Load Texels of both frames' luma), plus `penalty · |offset|` (so flat areas keep zero motion), keeping the cheapest.
- Workgroup Reduce (argmin, payload the offset) gives the block's best; the zone writes it: `rg` = motion in UV units (`v = -o` in texels; `vec2f(-o.x, o.y) / size`), `b` = SAD per pixel, `a` = 1.
- Hierarchical: first at ¼ size with the full radius, then at full size with that as `guess` and radius 2.
- Reads come from the texture cache; nothing is staged in workgroup memory but the reduction. Measure in 12.3 before staging tiles (Custom Compute can if needed).

### 4.12 Decided against

- **A JavaScript node.** On the CPU it can't take part in per-pixel work. Generating code while compiling is what TypeScript descriptors do, and shipping untyped JavaScript in the stdlib breaks the project's TypeScript-only rule. Per-frame logic is frame values (4.1). User scripting, if ever, would run sandboxed (QuickJS in WebAssembly, in a worker), never through `eval`, which the Content Security Policy forbids.
- **Merging Custom Compute into Custom WGSL** (4.9).
- **Subgroup operations**: not available in every browser the project targets; reductions use workgroup memory.

## 5. Working agreement

### 5.1 Per step

- Steps in order. A step is done when its _Done when_ holds; then commit it with GitButler (`but`), never push.
- Before committing: `bun run format && bun nx run-many --projects=core,runtime,editor,web --targets=check,lint,test`.
- User-facing steps add a changeset (`.changeset/<name>.md`, packages bumped `minor`, one paragraph on what users can do). Internal steps don't.
- No migration code: change schemas freely; saved projects are recreated.
- Comments say why, constraints and invariants, never what the code says. Keep the codebase's voice: short plain sentences.

### 5.2 Code rules

- Graph rules belong in core; the editor calls model methods.
- No `any`. New node types in `nodes/registry.ts` with aliases (what Blender, TouchDesigner, Nuke, After Effects call them). New zone kinds in `zones/descriptors.ts` (`ZONE_BOUNDARIES`, `zoneKindOf`), and everywhere a `switch` over `ZoneKind` fails to compile.
- New `NodeData` fields get a valibot schema in `graph/schema.ts` with limits from `graph/limits.ts`.
- Generated WGSL identifiers start with `runtime_` or an existing prefix.
- New non-value socket types (`shared`, `buffer`) follow `texture`'s pattern: `SOCKET_TYPES`, `isTexture`-like predicates, `valueType`, the resolver, link validity, socket colours in the theme.

### 5.3 Testing

- **Core**: plan shape tests (`passes/passes.test.ts`, `passes/textures.test.ts` style). Every new kind of generated program is validated with naga (`validateProgram`); install it (`cargo install naga-cli`) so these don't skip.
- **Algorithms**: the CPU evaluator on small synthetic image assets: a smooth pattern and the same shifted by a known sub-pixel amount. Phase 3 extends it to sized renders, mips and Load Texel; phase 6 to pass loops; phase 10 to compute zones (it runs every invocation of a workgroup in lockstep between barriers: sequentially, phase by phase, since barriers split the body into phases).
- **GPU**: in the browser pane (`preview_start` on the web app's dev server; see the "Measuring preview performance" memory for timings), with a procedural pattern moving at a known velocity (noise at `uv - velocity * time`): the true motion per frame is `velocity * delta`. Read frames back with the preview's `readFrame`, or show the Flow Error group.

## 6. Steps

---

### Phase 1: sizes and formats

#### 1.1 Format and size types (internal)

- **Files**: new `packages/core/src/passes/textures.ts`, `passes/index.ts`, `passes/simulation.ts` (`StateFormat` → `TextureFormat`), tests.
- **Do**: §4.2's types and queries; `FrameArg` as a literal-only placeholder (`number`) until phase 2 widens it; `resolveSize`, `sameSize`.
- **Tests**: rounding (1001 × ⅛ = 126; never 0; clamped), `of: resource` lookups, `sameSize` cases, each format's queries.
- **Done when**: tests pass; behaviour unchanged.

#### 1.2 Sized resources and reads (internal)

- **Files**: `passes/sources.ts` (render sources get `size` and `format`, canvas and `rgba16float` for implicit renders), `codegen/plan.ts` (`ResourceDecl` transients with `size: TextureSize; format: TextureFormat`), `codegen/program.ts` (`textureSampleType` from the format), `codegen/generate.ts` (`ShaderOptions.targetSize`, §4.2's four read rules), `nodes/texture.ts` (Sample Texture on unfilterable and integer textures: no sampler; `texture_bilinear`; nearest), tests.
- **Tests**: shaders reading (a) a canvas render in a canvas pass (`textureLoad`), (b) another size (sampled), (c) `rgba32float` by Sample Texture (no sampler, helper present, `unfilterable-float` binding), (d) integer state in a non-canvas pass (nearest). Naga-validate each. Generated code for existing graphs unchanged (compare a few `generateShader` outputs).
- **Done when**: tests pass.

#### 1.3 Runtime: sized transients (internal)

- **Files**: `packages/runtime/src/renderer.ts`.
- **Do**: compile with each transient's format; allocate transients by resolved size and format (recreated when either changes), resolving sizes once per `encode` in pass order (canvas = target; `of: resource` = that texture's current size); `resolution` in each frame block is the pass target's size (check). Request the adapter's limits for texture size, storage textures, workgroup sizes and storage (§4.7).
- **Done when**: check/lint pass; the default scene renders as before in the browser pane.

---

### Phase 2: frame values

#### 2.1 CPU implementations on descriptors (internal)

- **Files**: `types/descriptors.ts` (`cpu`, `CpuCtx`, `Value`), every `nodes/*.ts` the test evaluator handles, `testing/evaluate.ts` (calls `descriptor.cpu`; keeps textures, UV, zones, groups), tests.
- **Do**: move the tables and node cases of `evaluate.ts` onto the descriptors. Add `Math.fround` to f32 results. Nodes with no meaning on the CPU (UV, Sample Texture, Custom WGSL) have no `cpu`.
- **Tests**: every existing evaluator test passes; `groups.test.ts` passes; a test that f32 maths rounds (`0.1 + 0.2` gives the f32 sum).
- **Done when**: tests pass; `evaluate.ts` has no per-node arithmetic left.

#### 2.2 Frame value analysis (internal)

- **Files**: new `packages/core/src/frame/analysis.ts`, `frame/index.ts`, `graph/model.ts` (`frameAnalysis()`, memoised like `passAnalysis`), tests.
- **Do**: §4.1's analysis per group instance. Sources: unlinked inputs, Time outputs, Resolution, Texture Size outputs, group inputs fed by frame values, repeat zones whose inputs all are. Expose `isFrameValue(path, node, handle)` and the reason a value isn't (for red links).
- **Tests**: `time * 2` is a frame value; `uv.x` isn't; a group passing a frame value through gives one; a repeat zone over frame values is one; Sample Texture isn't.
- **Done when**: tests pass.

#### 2.3 Frame programs (internal)

- **Files**: new `frame/program.ts` (`FrameProgram`, `FrameRef`, compile from the analysis, `evaluateFrame(program, env)`), `passes/textures.ts` (`FrameArg` widened to `number | { frame: FrameRef }`), tests.
- **Do**: compile the frame values a set of sockets needs into steps in order; literal-only subgraphs fold to literals at compile time (call `evaluateFrame` on them). The env gives `time`, `delta`, `frame`, `canvas`, `pass-size`, iterations by loop id, texture sizes by resource id, uniform values by name.
- **Tests**: evaluate `ceil(log2(texture size x))` for a 1001-wide texture; `time * 2` at time 3; a group instance's frame value with its own types.
- **Done when**: tests pass.

#### 2.4 Hoisting frame values into shaders

- **Files**: `codegen/generate.ts`, `codegen/program.ts` (`RuntimeFrameValues` at binding 2; textures and samplers move up), `codegen/plan.ts` (`RenderPlan.frame: FrameProgram`; each program lists the frame refs its fields read), `packages/runtime/src/renderer.ts` (evaluate the frame program per frame and pass, write each program's block), tests.
- **Do**: a frame-valued node read by a pixel computation, and depending on a runtime source, is emitted as `runtime_frame_values.<field>` instead of its WGSL. Others unchanged.
- **Tests**: a graph using `sin(time * 3)` as a colour: the program reads a frame value field and no longer computes `sin` per pixel; naga-valid; the CPU result matches the GPU formula for a few times (by evaluating the frame program).
- **Changeset**: "Values the same for the whole frame, like ones computed from Time, are computed once per frame instead of for every pixel."
- **Done when**: tests pass; in the browser pane an animated scene runs as before.

#### 2.5 Showing frame values in the editor

- **Files**: `GradientEdge.svelte` and its helpers, theme tokens.
- **Do**: frame-valued links get a distinct stroke (decide with the existing link styles: texture links are thicker; pick something legible next to both), and the link tooltip says "The same for the whole frame". Links needing a frame value and given a pixel value are red with §4.1's reason (used from phase 3 on).
- **Changeset**: "Links carrying values that are the same for the whole frame are drawn apart, so you can tell which can set sizes and counts."
- **Done when**: verified in the browser pane with a screenshot.

---

### Phase 3: Render Texture, mips, exact reads

#### 3.1 Render Texture node

- **Files**: new `nodes/render-texture.ts`, `nodes/registry.ts`, `types/node-data.ts` + `graph/schema.ts` (items with format; size settings), `graph/model-custom.ts` or a new `model-render.ts` (add, remove, reorder items, set formats: as zone items are edited in `model-zones.ts`), `passes/sources.ts`, `passes/analysis.ts`, `codegen/plan.ts` (one pass per `attachmentGroups` run of items), `testing/evaluate.ts`, tests.
- **Do**: §4.3. The node emits no WGSL; its outputs resolve to `render` sources keyed by node and item, with the node's size (Scale/Pixels as `FrameArg`s; `like`'s or the first item's texture's resource id for `of`). An item reading a repeat zone's state is invalid (existing reason); a pixel value on `scale`/`pixels` is invalid (frame value reason). The evaluator renders at the resolved size.
- **Tests**: plan shapes for Scale ½ of the canvas, Scale of a media image (its `of`), Pixels from frame values; two items → one pass with two targets; ten `rgba32float` items → several passes; a pixel value on `scale` → invalid; evaluator: a 4×2 image at ½ gives 2×1 means. Naga each.
- **Changeset**: "Add a Render Texture node, drawing values or textures into textures of a chosen size (a scale of the canvas or of another texture, or pixels) and format, several at once."
- **Done when**: tests pass; in the browser pane a video at Scale 1⁄16 shows pixelated, and changing the scale doesn't recompile (no compile in the console log with dev tools on).

#### 3.2 Every format

- **Do**: Render Texture items, simulation items and (later) compute items offer every `TextureFormat`. Values written into integer or normalized formats are converted as `packState` does; reads follow §4.2.
- **Tests**: naga-valid programs writing each format; an `r32uint` item read by Load Texel as `vec4u` (after 3.4) keeps large integers exactly.
- **Changeset**: folded into 3.1's if they land together, else "Render textures and simulation items can be kept in any of WebGPU's formats: 8-bit, half and full float, signed and unsigned integers."

#### 3.3 Mips

- **Files**: `nodes/render-texture.ts` (toggle), `passes/sources.ts`/`plan.ts` (a resource's `mips`), `packages/runtime/src/mips.ts` (new: a downsample pipeline per format, run after the passes writing a texture with mips), `nodes/texture.ts` (Sample Texture `level`; Texture Size `level` input and `levels` output), `testing/evaluate.ts`, tests.
- **Do**: §4.2's mips. Integer formats with mips are invalid (reason on the node).
- **Tests**: evaluator: level 1 of a 4×4 texture is 2×2 means; Texture Size `levels` of 1001×500 is 10; naga.
- **Changeset**: "Render Textures can have mip levels, which Sample Texture reads at any level and Texture Size counts."
- **Done when**: tests pass; in the browser pane, Sample Texture at `level` linked to Time blurs a video progressively.

#### 3.4 Load Texel

- **Files**: `nodes/texture.ts` (new node), `testing/evaluate.ts`, tests.
- **Do**: §4.2's Load Texel. Its type picker follows `typeFamily`'s pattern.
- **Tests**: exact reads; clamping; level; naga.
- **Changeset**: "Add a Load Texel node reading a texture's exact texel at integer coordinates and a mip level."

---

### Phase 4: simulation state of any size

#### 4.1 Sized simulation items

- **Files**: `zones/descriptors.ts` / zone item schema (size settings), `passes/sources.ts` (`simulation` state sizes), `codegen/plan.ts`, `packages/runtime/src/simulation.ts` (pairs by resolved size, recreated when it changes: the simulation starts over), `ZoneSettings.svelte` (item size settings), tests.
- **Tests**: a 1024×1 item's resource; a canvas pass reading it samples; resizing it restarts the simulation (runtime unit test of `SimulationState` with fake textures, as `simulation.test.ts` does).
- **Changeset**: "Simulation items can be kept at any size: a scale of the canvas or of a texture, or pixels."
- **Done when**: tests pass; verified in the browser pane.

---

### Phase 5: video at any time

#### 5.1 Frame rate metadata

- **Files**: `assets/assets.ts` (`frameRate`), `packages/editor/src/lib/assets.ts` (measure at import, where `duration` is), `nodes/texture.ts` (Video `frame interval` output), tests.
- **Done when**: tests pass; an imported video's asset has its frame rate.

#### 5.2 Video time input

- **Files**: `nodes/texture.ts` (`time` input, frame value), `passes/sources.ts` (media time as `FrameArg`, ids by node), `packages/runtime/src/media.ts` (decode each source at its evaluated time; per-asset cache of recent samples; exports' `prepare` too), tests.
- **Tests**: two Video nodes on one asset at different times are two sources; a pixel value on `time` is invalid.
- **Changeset**: "Video nodes take a time, so a graph can show several frames of one video at once, such as the previous and next ones."
- **Done when**: in the browser pane, `abs(video(t) - video(t - frame interval))` shows moving edges, and playing forward decodes about one frame per video frame (count decodes with a temporary log, removed before committing).

---

### Phase 6: Repeat Passes zone

#### 6.1 Zone kind and model

- **Files**: `zones/descriptors.ts` (kind `passes`, node types, handles `iterations`, `iteration`), `zones/analysis.ts` (nesting rules of §4.6), `graph/model-zones.ts` (creating the pair, items with size and format), `catalog/add-menu.ts`, tests (`zones/zones.test.ts` style).
- **Done when**: zone tests pass: pairing, membership, nesting errors, texture items allowed.

#### 6.2 Plan trees and codegen

- **Files**: `codegen/plan.ts` (`PlanNode`, `LoopDecl`; which passes belong to a loop's body, §4.6), `passes/sources.ts` (loop items as sources: current and final, like simulation state's previous and current), `codegen/generate.ts` (the `next` passes as a probe, like a simulation step's), `frame/` (`iteration:<loop>` frame source), tests.
- **Tests**: a loop blurring a texture N times: plan tree with start, body, next; a pass not reading the loop hoisted before it; nested loops; a loop's final value read by the frame pass; naga each program.
- **Done when**: tests pass.

#### 6.3 Runtime loops

- **Files**: `packages/runtime/src/renderer.ts` (tree walk; texture pool; uniform slots with dynamic offsets for frame blocks and frame values, §4.6; bind group cache per texture set), tests where pure.
- **Done when**: in the browser pane a Repeat Passes blur of 50 iterations on a video runs, and changing the count doesn't recompile; GPU time grows with the count.

#### 6.4 Sizes per iteration

- **Do**: item sizes evaluated each iteration; reading the previous iteration's item at another size samples it.
- **Test**: a loop halving an item each iteration ends at the expected size (plan + evaluator).
- **Done when**: in the browser pane, a loop of `log2(width)` halvings ends at 1×1.

#### 6.5 Editor

- **Files**: `ZoneBubbles.svelte`, `ZoneSettings.svelte`, node rendering for the new zone.
- **Changeset**: "Add a Repeat Passes zone, repeating the passes inside it as many times as a value says, its items kept in textures between iterations, whose size can change every iteration."
- **Done when**: verified in the browser pane.

#### 6.6 Stdlib without unrolling

- **Files**: `scripts/stdlib/groups/blur/index.ts` (Box Blur iterations through Repeat Passes; `iterations` no longer compiled, no maximum), any other group unrolling passes (search for `indexSwitch` over textures), rebuilt JSON.
- **Changeset**: "Box Blur's iterations are no longer limited to 8, and changing them doesn't recompile the shader."
- **Done when**: `groups.test.ts` passes; Box Blur at 20 iterations works in the browser pane.

---

### Phase 7: motion building blocks

Each: a description in `scripts/stdlib/groups/motion/` (new, exported from `groups/index.ts`), `bun run stdlib:build <ids>`, an evaluator test. Section `["Motion"]`; helpers via `helpers("Motion")`. One changeset for the phase: "Add motion helpers: Luma, Previous Frame, Image Gradient, Warp, Flow to Color, Motion Arrows and Flow Error."

#### 7.1 Luma (`std-luma`)

Linear RGB → f32 with §3's weights; reuse a colour group if one gives it.

#### 7.2 Previous Frame (`std-previous-frame`)

Texture → `previous`, `current`: a simulation zone with one texture item (initial and this frame's value = the input). For any texture; videos use 5.2 instead. Item size: like the input (4.1).

#### 7.3 Image Gradient (`std-image-gradient`)

Texture (and `level`) → vec2f gradient of luma, central differences in UV space, with a Scharr option. Test: constant on a linear ramp.

#### 7.4 Warp (`std-warp`)

Texture, flow texture, amount → the texture at `uv - flow(uv) * amount`, with Sample Texture's edges. Test: a constant flow shifts the image.

#### 7.5 Flow to Color (`std-flow-to-color`) and Flow Legend

Flow, `max` (fraction of height) → hue from direction, saturation from `|vh| / max`, through the colour groups. Legend: the wheel at the UV.

#### 7.6 Motion Arrows (`std-motion-arrows`)

Colour, flow, cell size (fraction of height), scale, thickness, arrow colour: per pixel, its cell's centre, the flow there, a segment along `vh * scale` with a head, antialiased by distance in pixels (from `resolution`).

#### 7.7 Flow Error (`std-flow-error`)

`|luma(current) - luma(warp(previous, flow))|`.

---

### Phase 8: Optical Flow

#### 8.1 Optical Flow (`std-optical-flow`)

- Inputs: `current`, `previous` (textures), `guess` (texture; zero without), `levels` (i32, default 4), `iterations` (i32, default 2), `window` (f32, pixels, default 2), all frame values. Outputs: `flow` (texture), `confidence` (f32 at the pixel).
- Build §4.11's Optical Flow. Split the iteration body into a helper group (`std-lucas-kanade-step`) so it can be tested alone.
- **Tests** (evaluator, 64×64 sum-of-sines pattern): a (0.6, -0.3) px shift found to 0.05 px with 1 level, 3 iterations; a 5 px shift fails with 1 level and is found to 0.1 px with 4; zero shift gives zero flow.
- **Changeset**: "Add an Optical Flow group estimating each pixel's motion between two frames, with as many pyramid levels and iterations as asked."

#### 8.2 GPU verification

- Browser pane (§5.3): moving pattern at a known velocity, measured within 10 %; a real video through Flow to Color and Flow Error; GPU time at 1080p, 4 levels, 2 iterations, recorded in the commit message. Fix what's off: y sign (§3), a stage not pinned to its level's size (renders at the canvas'), half precision where 32-bit is needed.

---

### Phase 9: compute passes (internal)

#### 9.1 Compute programs and plans

- **Files**: `codegen/program.ts` (`ComputeProgram`, shared header), `codegen/plan.ts` (pass union), `Editor.svelte`'s shader log, tests.
- **Do**: §4.7's core part. Test with a minimal hand-written `ComputeTarget` in tests only (a fixed body inverting a texture), since zones come in phase 10.
- **Tests**: naga validates it; plan order with a render pass reading its output.

#### 9.2 Runtime compute

- **Files**: `packages/runtime/src/renderer.ts` (or new `compute.ts`).
- **Do**: §4.7's runtime part, in loops too (slots of 6.3).
- **Done when**: the test target, exposed temporarily behind dev tools, inverts an image in the browser pane; removed or kept as a dev node (`dev: true`) before committing.

---

### Phase 10: compute zone

#### 10.1 Zone kind, Invocation node, codegen

- **Files**: `zones/descriptors.ts` (kind `compute`, node types), `zones/analysis.ts` (membership and nesting, §4.8), `nodes/invocation.ts` (new), `passes/sources.ts` (`compute` sources), `codegen/generate.ts` (compute target emitting the zone's body), `graph/model-zones.ts`, `catalog/add-menu.ts`, tests.
- **Tests**: membership; a pixel value from outside invalid; Sample Texture without `uv` linked invalid; plan with a compute pass; naga each; evaluator runs a compute zone (§5.3).

#### 10.2 Shared sockets: Workgroup Share and Read

- **Files**: `types/values.ts` (`shared`), resolver (Read's type through the link), `nodes/workgroup.ts` (new), `codegen/generate.ts` (arrays, barriers, `workgroupUniformLoad`), evaluator (phases between barriers), theme socket colour, tests.
- **Tests**: a neighbour exchange (each invocation reads `local index + 1`) gives the expected values in the evaluator; naga.

#### 10.3 Workgroup-uniform analysis

- **Files**: new `zones/compute.ts`, `PassAnalysis` / invalid links, tests.
- **Tests**: a Share inside a repeat zone with a constant count is valid, with a count from `local index` invalid (with reason); naga accepts every valid case (WGSL's own uniformity analysis is the referee).

#### 10.4 Runtime and editor

- **Do**: the runtime from phase 9 should need nothing; the editor needs the zone's bubble, its settings (workgroup size, texels per workgroup, domain, items' sizes and formats), the Invocation node and the `shared` socket.
- **Changeset**: "Add a Compute zone running the nodes in it once per invocation of a compute dispatch, with Workgroup Share and Read nodes for invocations to exchange values through workgroup memory."
- **Done when**: in the browser pane, a compute zone inverting a video works, and one averaging each 8×8 block (Share + a loop of Reads) shows blocks.

#### 10.5 Workgroup Reduce (`std-workgroup-reduce`) and Reduce Texture (`std-reduce-texture`)

- **Files**: `scripts/stdlib/builder.ts` (compute zones, Invocation, Share/Read, Repeat Passes: extend as `repeat` is), `groups/compute/` (new).
- Workgroup Reduce: §4.8. Reduce Texture: texture, operation, block size (frame value) → texture of the block grid (sum, mean, min, max); Texture Statistics: the same down to 1×1 with a Repeat Passes loop of `ceil(log_block(max side))` iterations.
- **Tests**: evaluator on a 16×16 ramp: sums, minima, argmin's payload.
- **Changeset**: "Add Workgroup Reduce, Reduce Texture and Texture Statistics groups."

---

### Phase 11: custom code

#### 11.1 Custom WGSL: module code and textures

- **Files**: `nodes/custom.ts`, `graph/model-custom.ts`, `graph/schema.ts`, `CodeWidget.svelte` (a Module tab), `SocketsEditor.svelte` (Texture inputs), tests.
- **Changeset**: "Custom WGSL nodes can declare module-level code and read textures."

#### 11.2 Custom Compute

- **Files**: new `nodes/custom-compute.ts`, `graph/model-custom.ts`, `graph/schema.ts`, `codegen` (`ComputeTarget` node kind), editor widgets (shared with 11.1), tests.
- **Do**: §4.9. Default code: invert its texture input into its output.
- **Changeset**: "Add a Custom Compute node: a WGSL compute kernel of your own, reading textures and values the same for the whole frame, writing textures of any size and format."

#### 11.3 Builder support

- `g.customWgsl(...)` and `g.customCompute(...)` in `builder.ts`, each with a tiny unshipped test group in `groups.test.ts`.

---

### Phase 12: Block Motion

#### 12.1 Block Match (`std-block-match`)

- §4.11's Block Motion core: one level, inputs `current`, `previous`, `guess`, `block`, `radius`, `penalty` (frame values but the textures), output `vectors`. Built from a compute zone, repeat zones, Load Texel, Luma and Workgroup Reduce.
- **Tests**: evaluator on 32×32 images shifted by (3, -2) px: every block finds it; naga.

#### 12.2 Block Motion (`std-block-motion`)

- Hierarchical (§4.11); inputs as 12.1 plus `smooth` (toggle: median of 3×3 blocks, a render pass on the block grid); outputs `vectors` and `flow` (vectors at each pixel, Closest).
- **Changeset**: "Add a Block Motion group finding each block's motion with a compute zone, like a video encoder's motion vectors."

#### 12.3 GPU verification

- As 8.2. Record GPU time at 1080p, blocks of 8 and 16, radius 16. If over 4 ms, stage the previous frame's tile in workgroup memory (a Custom Compute or a Share of several values per invocation, whichever the measurements favour) and measure again.

---

### Phase 13: Optical Flow in compute

#### 13.1 Lucas–Kanade step as a compute zone

- Reimplement `std-lucas-kanade-step` as one compute zone per iteration: products and window sums in workgroup memory with a halo of `window` texels, then the solve, replacing 4 passes by 1. A tile with its halo holds more texels than there are invocations: each invocation loads several, through one Workgroup Share per slot (`slot k` = texel `local index + k * invocations` of the tile), the slot count compiled from the largest `window` supported.
- Compare GPU times with 8.2's at the same settings; keep the faster implementation in `std-optical-flow` and delete the other (no dead groups). Record both times in the commit message.

---

### Phase 14: buffers, atomics, scatter

#### 14.1 Buffer sockets and resources

- **Files**: `types/values.ts` (`buffer`), `passes/` (buffer sources and resources, lengths as `FrameArg`), `codegen/program.ts` (`var<storage>` bindings), runtime (buffers, `clearBuffer`), tests.

#### 14.2 Buffer items, Read Buffer, Buffer Length

- Compute Output buffer items with `index` and `mode` (write; atomic add, min, max for integer elements); Read Buffer and Buffer Length nodes; evaluator support (atomics are sequential there).
- **Changeset**: "Compute zones can write buffers, with atomic add, min and max, which Read Buffer reads anywhere."

#### 14.3 Scatter

- Compute Output texture items' `position` input; cleared targets (§4.10).
- **Changeset**: "Compute zones can write their textures at any position."

#### 14.4 Buffer state

- Simulation and Repeat Passes items of buffer type, kept as pairs.
- **Changeset**: "Simulation and Repeat Passes zones can keep buffers between frames and iterations."

---

### Phase 15: applications

#### 15.1 Global Motion and Stabilize (`std-global-motion`, `std-stabilize`)

- Block Motion's vectors voted into a buffer histogram with atomic add (quantised offsets), the most voted bin found with Reduce → a 1×1 texture of the camera's motion. Stabilize: a simulation zone accumulating it, the image warped by its opposite.

#### 15.2 Frame Interpolation (`std-interpolate-frames`)

- Previous and next video frames (5.2), flow both ways, forward splat at a fraction `t` into a buffer with atomic min on keys packing cost and pixel index, then a pass filling holes from the backward warp.

#### 15.3 Motion Blur (`std-motion-blur`)

- Samples along `-flow` (a repeat zone of N taps), N and the shutter as frame values.

#### 15.4 Datamosh example

- A project: a video, Block Motion, a simulation keeping an image warped each frame by the vectors, reset by a toggle. Ship it where scenes are offered (`packages/core/src/scenes/`), with a changeset.

Each application: evaluator tests where it's deterministic, browser verification, a changeset.

## 7. Risks

- **Pass counts and encoding cost**: loops make thousands of passes easy. `MAX_PASS_ITERATIONS` bounds a loop. Measure CPU encoding time per frame in 6.3; if it's a noticeable share of the frame, cut per-pass work first (bind groups and frame value evaluation are the likely costs).
- **CPU/GPU disagreement** in frame values: `Math.fround` and integer wrapping are required in every `cpu`; transcendental functions can still differ in the last bits. Nothing may depend on exact equality of a frame value with a GPU-computed one.
- **Uniformity errors**: core's analysis (10.3) must be at least as strict as WGSL's, or naga/the browser will reject programs core thought valid. Tests compare with naga.
- **Device limits**: storage textures per stage (4 by default) bound Compute Output's items; adapters often allow more, requested in 1.3.
- **float32-filterable**: where every target browser has it, 32-bit floats could use hardware filtering instead of `texture_bilinear`.
- **No migrations**: projects saved before `frameRate` or the new schemas won't load; recreate them.

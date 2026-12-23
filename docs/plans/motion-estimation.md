# Motion estimation: design and implementation plan

Status: phases 1 to 15 are built, except the Datamosh example scene (15.4). Phase 15 as built is in §7.

## 1. Goal

Estimate motion vectors between frames of any texture (a video, or anything the graph renders) and give them to the graph as a **flow texture**, to show motion, warp images with it (datamosh, motion blur, stabilisation, frame interpolation) and react to it.

Two estimators ship, sharing every convention:

1. **Optical Flow** (pyramidal Lucas–Kanade): dense and sub-pixel, built from render passes, loops of passes and mip levels. **Built.**
2. **Block Motion** (hierarchical block matching): one vector per block, like a video codec's, built on a compute zone with workgroup memory. **Built.**

Both are stdlib groups made of ordinary nodes, so users can open and change them. Getting there makes the program more general on the way:

| Capability                                                             | What it removes                                                   | Phase     |
| ---------------------------------------------------------------------- | ----------------------------------------------------------------- | --------- |
| Textures of any size and format                                        | Everything rendered is canvas-sized half float                    | 1 (done)  |
| Frame values: values the same for a whole pass, computed on the CPU    | Sizes, counts and times having to be compiled in                  | 2 (done)  |
| Render Texture: sized passes, several outputs, mips, exact texel reads | No control over what a pass draws                                 | 3 (done)  |
| Simulation state of any size                                           | State only canvas-sized                                           | 4 (done)  |
| Video frames at any time                                               | Only the frame at the project's time                              | 5 (done)  |
| Repeat Passes zone: loops of passes                                    | Iterative algorithms unrolled to a cap and picked by Index Switch | 6 (done)  |
| Compute passes                                                         | Only render passes                                                | 9 (done)  |
| Compute zone, workgroup memory                                         | Cooperation between pixels, reductions                            | 10 (done) |
| Custom WGSL with module code and textures; Custom Compute              | Escape hatches that can't reach everything                        | 11 (done) |
| Buffers, atomics, scatter                                              | Writing only to one's own pixel                                   | 14 (done) |

## 3. Conventions (every step follows these)

- **Flow texture**: `rg` = the pixel's motion vector, `b` = a confidence or cost (documented per producer), `a` = 1.
- **Direction**: the vector `v` at a pixel `uv` of the _current_ frame is the displacement _from the previous frame to the current one_: what is at `uv` now was at `uv - v` before. The previous frame warped onto the current one is `previous(uv - v(uv))`.
- **Units**: UV units, as the UV node gives them: origin bottom-left, **y up**, x in fractions of the width, y of the height. Lengths shown or compared are in fractions of the canvas' **height**: `vh = v * vec2f(resolution.x / resolution.y, 1.0)`.
- **UV space vs texel space**: fragment-style graphs sample at `uv ± texel` (y up). Texel reads (Load Texel, compute) use integer coordinates, rows down. A texel offset `o = (dx, dy)` (dy down) in UV is `vec2f(o.x, -o.y) / vec2f(size)`. Never mix the two in one formula.
- **Luma**: Rec. 709 luminance of linear RGB, as `std-luma`.
- **Resolution node**: the size of the pass being drawn or dispatched.

## 4. Design

For §4.1–4.6 (frame values, sizes and formats, Render Texture, sized simulation state, video at any time, Repeat Passes) the code is the reference. One rule from them matters for everything below:

- **Three tiers**: compiled (known while compiling: settings, formats, workgroup sizes), frame (on the CPU before each pass: sizes, counts, times, a Repeat Passes iteration), pixel (per pixel or invocation on the GPU). Where a frame value is required, linking a pixel value is an invalid link with the reason "Needs a value that's the same for the whole frame".

### 4.7 Compute passes (internal)

```rust
// codegen/program.rs
pub enum PassProgram {
    Render(ShaderProgram),
    Compute(ComputeProgram),
}

pub struct ComputeProgram {
    pub code: String,
    pub entry: String,
    pub workgroup_size: [u32; 2],
    pub frame: UniformBlock,
    pub uniforms: UniformBlock,
    pub frame_values: UniformBlock,
    pub frame_value_refs: BTreeMap<String, FrameRef>,
    pub textures: Vec<ProgramTexture>,
    pub samplers: Vec<ProgramSampler>,
    /// Storage textures it writes, by binding.
    pub storage: Vec<ProgramStorage>,
    pub workgroup_memory: u32,
    pub domain: ComputeDomain,
}

/// The written resource whose size decides the dispatch, and texels per workgroup.
pub struct ComputeDomain {
    pub resource: String,
    pub texels_per_workgroup: [u32; 2],
}
```

- `ShaderProgram` keeps its name and stays the render program; the struct, binding and block emission of `build_program` is shared by both kinds. Binding order: frame 0, uniforms 1, frame values 2, textures, samplers, storage textures, then storage buffers.
- `PassDecl.program` becomes a `PassProgram`. `plan_passes`, plan reuse (`PlanReuse`, `PassReads`) and the line map work for both kinds.
- `codegen/wire.rs` writes a pass' `kind` (`"render"` / `"compute"`) and the compute fields; the generated TypeScript types (`ts-rs`, `tests/export_bindings.rs`) follow; `src/wasm/plan.ts` and `runtime.ts` expose them.
- Codegen targets a `ComputeTarget` in `codegen/target.rs`, next to the render targets: a compute zone or a Custom Compute node.
- Player (`packages/player`): `createComputePipelineAsync`, layouts with `COMPUTE` visibility and `storageTexture: { access: "write-only", format, viewDimension: "2d" }`, `dispatchWorkgroups(ceil(w / tx), ceil(h / ty), 1)`, timestamp writes as render passes'. Transients written by compute get `STORAGE_BINDING`. Frame blocks and frame values go through the same slots as render passes, so compute works inside Repeat Passes from the start. WebGPU orders passes' reads and writes itself.
- A pass can't sample a texture it writes: an assertion in `codegen/plan.rs`.
- Limits, checked in core with a program error naming the node: invocations per workgroup, storage textures per stage (4 by default), workgroup memory. Core checks against WebGPU's **default** limits unless the front end passes the device's (a `ShaderOptions` field filled from `GPUDevice.limits`), so a project that compiles on one machine says why it doesn't on another.
- **Compatibility**: a compute pass records whether it uses workgroup memory and whether each invocation writes only its own texel (`texels_per_workgroup == workgroup_size`, no scatter). The compatibility analysis (`compatibility.rs`) reads both off the plan: the second kind can become a WebGL2 fragment pass, the first can't.

### 4.8 Compute zone and workgroup memory

A zone kind, `ZoneKind::Compute`, with node types `compute-input` / `compute-output`, labelled "Compute". It's one dispatch: the nodes in it run once per invocation.

- **Compute Output**: items (`data.items`, as other zones'), each a value input written at the invocation's texel, with Render Texture's size settings and a format, and a Texture output. Settings (compiled): `workgroupSize` (x, y; product within the limit), `texelsPerWorkgroup` (default: the workgroup size), `domain` (the item whose size the dispatch covers; default the first).
- **Compute Input**: outputs `texel` (vec2u) and `uv` (vec2f, the texel's centre) of the domain texel the invocation stands for: `texel = workgroup_id * texelsPerWorkgroup + min(local_id, texelsPerWorkgroup - 1)`.
- **Invocation** node (anywhere in a compute zone, groups called from one included): `local` (vec2u), `workgroup` (vec2u), `local index` (u32), `workgroup size` (vec2u, compiled), `domain size` (vec2u, frame value: a new frame source, the size of a resource). A node, not Compute Input outputs, so groups like Workgroup Reduce can read them.
- **Membership**: nodes downstream of Compute Input are in the zone (`zones.rs`, derived like other zones). Links into it from outside must carry frame values, compiled values or textures. A pixel value from outside is invalid: "A compute zone has no pixel outside it: compute it inside, from the zone's texel or uv". A Sample Texture in the zone needs its `uv` linked.
- **Nesting**: not inside a repeat zone or another compute zone. Repeat zones inside it are per-invocation loops. It can be in a Repeat Passes zone and in a simulation zone.
- **Sources**: each item's output is a `TextureSource::Compute`, id `compute:<path/zone>:<item>`; its resource a `ResourceDecl::Transient` with storage use.
- **Program**: the zone's body is emitted into the entry point:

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

- A new non-value socket type, `WgslType::Shared` (`"shared"`), following `Texture`'s pattern (`SOCKET_TYPES`, an `is_shared` predicate, the resolver, connection rules, a socket colour in the theme). Each `shared` socket resolves while compiling to one array.
- **Workgroup Share** (`workgroup-share`): input `value` (any value type), output `shared`. Each invocation writes its value at its local index of a `var<workgroup> runtime_shared_<n>: array<T, WX * WY>`. Codegen puts `workgroupBarrier()` right before and right after each write, which makes every later read safe and every rewrite in a loop safe.
- **Workgroup Read** (`workgroup-read`): inputs `shared`, `index` (u32, clamped to the array); output `value`, of the Share's value type, inferred through the link by `TypeResolver`. Where `index` is workgroup-uniform, codegen reads with `workgroupUniformLoad`.
- **Workgroup-uniform values** (`src/compute.rs`, new, memoised like the zone analysis): frame and compiled values, Invocation's `workgroup size` and `domain size`, nodes whose inputs all are, and uniform reads. Invocation's `workgroup` varies as WGSL sees it, since it's read from a private variable, and so does what a repeat zone with a varying count gives. A Workgroup Share must be in workgroup-uniform control flow: not inside a repeat zone whose `iterations` isn't workgroup-uniform; otherwise that link is invalid, with the reason. Branching nodes emit `select`; repeat zones and Match or Index Switch cases emitted as blocks are the control flow to check.

**Workgroup Reduce** is a stdlib group, not a native node: a repeat zone of `ceil(log2(invocations))` iterations sharing a key and a payload, each invocation keeping its partner's when better, then a share of invocation 0's result read back by all. Operations: sum, min, max, argmin and argmax (with a payload). Non-power-of-two workgroups skip partners past the end.

**CPU evaluation of a compute zone**: a workgroup is a batch of invocations run in lockstep, a barrier ending a phase. That is the batch executor of `cpu-tier.md` (columns over a batch, masks for divergent loops): run over a workgroup's invocations column by column, every barrier is met without extra work.

### 4.9 Custom code

Two node types, sharing their editors (`CodeWidget`, `SocketsEditor`) and model code (`graph/model_custom.rs`), not merged: Custom WGSL is a function inlined in the pass that calls it, giving values; Custom Compute is a pass of its own, giving textures. Every layer treats them differently, so one type with a mode would be two nodes behind a check everywhere.

- **Custom WGSL** gets `data.module` (module-scope code: constants, helpers; `var<workgroup>` allowed only in compute zones) and Texture inputs, read in code by label (`texture_2d<f32>`, with samplers `linear_clamp` / `nearest_clamp` declared when the code uses them).
- **Custom Compute**: a whole kernel. Inputs: frame values, textures and buffers. Outputs: textures (sizes and formats as Render Texture items) and buffers (items as a compute zone's, without its `value` and `index` inputs: the code writes them itself). `data.code` (the entry's body), `data.module`, `workgroupSize`, `texelsPerWorkgroup`, `domain`. Code sees inputs and outputs by label, and the builtins `gid`, `lid`, `wid`, `lindex`, `texel`, `size`.
- Socket labels can't start with generated prefixes (`runtime_`, `v_`, `h_`, `u_`, `custom_`): extend `is_socket_name`.
- User code is parsed with naga in core to report errors against the node, and to find what it uses: workgroup memory, built-ins WebGL2 lacks.

### 4.10 Buffers, atomics, scatter

Settled 2026-12-22, before building phase 14.

- **Type**: a non-value socket type, `WgslType::Buffer(element)`, spelled `buffer<u32>`: a run of elements with a length known per frame. The element is part of the type, as an array's length is, so group interfaces and zone items can declare it. Elements are `f32`, `i32`, `u32` and their vectors; not `bool`, which WGSL can't share with the host. A `vec3` element takes 16 bytes. A buffer links only to an input of the same buffer type. It crosses group boundaries (a `shared` value can't), and the root has no buffer inputs.
- **Produced by** Compute Output buffer items. The item's type is the element; the item is marked as a buffer, with a `mode` (compiled): write, or for `i32` and `u32` elements atomic add, min or max (WebGPU has no float atomics: use fixed point). Its inputs are the value, `index` (u32: where the invocation writes) and `length` (a frame value, at least 1, capped in `limits.rs` so the buffer fits the default `maxStorageBufferBindingSize` of 128 MiB).
- **Before each dispatch** a buffer is filled with its mode's identity, so an element nothing wrote reads as one: 0 for write and add, the type's largest value for min, its smallest for max. Zero fills are `clearBuffer`; the others need a fill of the backend's own. To accumulate over frames, keep the buffer in a Simulation zone and add the last one's elements.
- **What an invocation writes**: nothing when its texel is outside the domain, or `index` is outside the buffer. Two plain writes to one element keep one of them, unspecified which; the CPU evaluator keeps the last in invocation order.
- **Domain**: a zone whose domain is a texture item is dispatched over it. A zone may instead have a `domain size` input (vec2i, a frame value), and must when it has only buffer items: a histogram covers its image's size. `texel`, `uv` and Invocation's `domain size` are of whichever it is.
- **Read Buffer** node: `buffer`, `index` → the element, in render passes and compute zones. `index` is clamped to the last element, as Workgroup Read's is. A pass that reads a buffer it writes is refused, as for textures. **Buffer Length**: a frame value, from a frame source `buffer-length:<resource>`, modelled on Texture Size's `FrameSource::TextureSize`.
- **Scatter**: Compute Output texture items get a `position` input (vec2i, rows down). Unlinked, the item is written at the invocation's texel, as before. Linked, it is written there, or nowhere when outside the texture; the texture is cleared to transparent black first, and collisions keep one of the values, unspecified which.
- **State**: Simulation and Repeat Passes items can be buffers, with a `length` input as texture items have a size. Two buffers per item; the linked next buffer is copied into the item's next one (`copyBufferToBuffer`), as far as both reach, the rest 0. Unlinked initial values are 0, and a changed length starts the state again.
- **Compatibility**: a buffer is always written by a compute pass, so `Requirement::Compute` already covers it. The plan still records whether each invocation writes only its own texel, which scatter ends (4.7).
- **CPU evaluation**: a texture-only zone is evaluated a workgroup at a time, when read. One with a buffer or scattered item runs its whole dispatch at the first read, workgroup by workgroup, atomics in invocation order.
- **Arrays** (`cpu-tier.md`) keep reaching shaders as 1D textures. `ResourceDecl::Buffer` assumes nothing about who writes it, so an upload can join later; it isn't built before something needs it.

### 4.11 The estimators

**Optical Flow**: built (`groups/motion/std-optical-flow.wgn`), on render passes: 3 passes per level and iteration (products, horizontal window sum, vertical window sum with the solve). Its times are under phase 15; velocities up to about 16 px a frame are measured within 2 %. It was also measured with compute (below).

**Block Motion** (block matching, built), a compute zone over the block grid, one workgroup per block:

- Domain item `vectors` (`rgba32float`), `ceil(size / block)` of `current` (frame values), the blocks dividing the image evenly; `texelsPerWorkgroup` (1, 1); workgroup 4×4 (compiled; each invocation covers a share of the work, so blocks of any size work).
- Inputs (frame values): `block` (i32 ≥ 2), `radius` (i32), `penalty` (f32); `guess` (a texture: the predictor, sampled at the block's centre from Compute Input's `uv`).
- Per invocation: a repeat zone over its candidates (`c = local index; c < (2r+1)²; c += invocations`), each a SAD over the block (nested repeat zones of its rows and columns, loading both frames' luma, rendered once into `r16float`), plus `penalty · |offset|` (so flat areas keep zero motion), keeping the cheapest.
- Each invocation shares its best, and reads the others' in one loop, to find the block's best; the zone writes it: `rg` = motion in UV units (`v = -o` in texels; `vec2f(-o.x, o.y) / size`), `b` = SAD per pixel, `a` = 1.
- Hierarchical: first at ¼ size with the full radius, then at full size with that as `guess` and radius 2; with Search set to fast, at half size with radius 1 in between, and radius 1 at full size.
- Reads come from the texture cache; nothing is staged in workgroup memory but the shared results. Staging tiles measured no faster (below).

**Block Motion as built (2026-12-22)**:

- `std-block-match`, `std-block-motion` and the helper `std-median-of-nine`, in group text (`crates/stdlib/groups/motion/*.wgn`). Tests: `stdlib/tests/block_match.rs` (CPU evaluator, with WGSL checked by naga). GPU fixtures `block-2-1-px`, `block-9-px`, `block-32-px`, `block-noise`, `block-flat-areas` (flow check, thresholds about twice what was measured) and the timed `block-time-1080p-8` and `-16`.
- Decisions: the coarse level searches at a quarter of the size with `ceil(radius / 4)`, so `radius` is in full-size pixels, then full size refines by 2. The guess is sampled Closest (a blend of two blocks' motions is neither's). Default penalty 0.0001: at 0.0005 low-contrast blocks under 1% noise kept zero motion (13.9% of pixels off); flat areas then wander more (mean error 1.6 px over the flat scene), which raising the penalty trades back.
- Time at 1080p, net of an empty frame: about 8 ms (blocks of 8) and 7 ms (blocks of 16), over the 4 ms goal. Staging the block and its search region in workgroup memory (one Share per 64 values) measured no faster, so it isn't kept. Next idea if needed: split each candidate's SAD across invocations (25 candidates leave 39 of 64 invocations idle at full size), or a Custom Compute kernel, which the CPU evaluator can't run.
- Found on the way and fixed (`shader-graph/src/evaluate/compile.rs`, `fn share`): a Workgroup Share first needed inside an Index Switch case was compiled into that case, so only the invocations picking it shared. Test: `stdlib/tests/compute.rs`, `a_workgroup_read_in_a_case_reads_what_every_invocation_shared`.

**Optical Flow in compute, rejected (2026-12-22)**: measured, and compute isn't used. Optical Flow stays on render passes, on WebGPU and WebGL2 alike.

- Net times at 1080p (`flow-time-1080p`: 6 levels, 1 iteration, a window of 5), medians of 6 rounds: 10.6 ms on render passes as they were, 9.8 ms with one products texture (below), 10.3 ms with the window sums and solve in a compute kernel of 16×16 with its tile in workgroup memory. A kernel of 8×8 took twice the time. The clock drifts between rounds, so compare within a round: one products texture is 0 to 0.9 ms faster, about 1 to 3 ms at 4 iterations.
- Kept: the products pass writes the gradients and the difference (gx, gy, dt) to one texture, and the horizontal pass forms their products. Mean errors are the same to 2 or 3 digits on every `flow-*` fixture.
- Why compute can't win much: the products pass is about 4.5 ms of the time and the pyramids about 2, which leaves 2.5 to 3 ms for the part a kernel replaces. The whole step in one zone was not built: tiles overlap by the window, so it would compute the products about 4 times per texel. The kernel was Custom Compute, not zone nodes, which would only add to it.
- A window over 8 doesn't fit the default 16 KB of workgroup memory; the render passes have no such cap.

### 4.12 Decided against

- **A JavaScript node.** Per-frame logic is frame values; the CPU tier (`cpu-tier.md`) is where CPU work grows, as Rust kernels over plain-data programs, not user scripts.
- **Merging Custom Compute into Custom WGSL** (4.9).
- **Subgroup operations**: not in every browser the project targets; reductions use workgroup memory.
- **GPU results as frame values** (a readback of a 1×1 texture feeding a uniform): a frame or more of latency, and a stall if waited on. Global Motion and Stabilize stay on the GPU (15.1).

## 5. Working agreement

### 5.1 Code rules

- Graph rules belong in `shader-graph`; the editor reaches them through a command or query in `crates/wasm` and `model.ts`. No second copy in TypeScript.
- New node types in `nodes/` and `REGISTRY` (`nodes/mod.rs`), with aliases (Blender, TouchDesigner, Nuke, After Effects names); dynamic ones in `DYNAMIC_NODE_TYPES` and `resolve_descriptor`. New zone kinds in `ZoneKind` and wherever a `match` over it stops compiling.
- New `NodeData` fields: serde in `types/node_data.rs`, checks in `graph/validate.rs`, caps in `graph/limits.rs`, defaults in `graph/hydrate.rs`.
- New non-value socket types (`Shared`, `Buffer`) follow `Texture`'s pattern.
- No recursion along chains of links (worklists), no `unwrap` on data from files or commands, insertion order (`IndexMap`, `Vec`) for anything that reaches output.
- Generated WGSL identifiers start with `runtime_` or an existing prefix.
- **Every feature that the WebGL2 renderer or a web export can't run registers its `Requirement`** in the compatibility analysis (`compatibility.rs`) in the same commit.

### 5.2 Testing

- **Core**: plan shape tests (`src/tests/passes.rs`, `tests/plans.rs` style) and naga validation of every new kind of program (`testing::validate_wgsl`, extended to compute entry points).
- **Algorithms**: the CPU evaluator on small synthetic images, as Optical Flow's tests do. It runs compute zones too (4.8).
- **Node tables**: new nodes with a CPU meaning get cases in `fixtures/nodes`, so Rust and the GPU agree.
- **GPU**: every user-facing step adds GPU fixtures (`fixtures/gpu/<name>/`): a project and an analytic check (a known motion, a known sum), plus a timed fixture where the step records a time. They're data so that the `/gpu-tests` page (WebGPU and WebGL2) and the native wgpu runner both run them. Use the browser pane for what fixtures can't show (the editor's look); for timings, see "Performance" in `CONTRIBUTING.md`.

## 6. Other plans

- **WebGL2** (the analysis is `compatibility.rs`): compute is WebGPU only. Compute zones whose invocations write only their own texel, scatter, atomic add/min/max within 2^24 and buffers read by Read Buffer have possible WebGL2 ports; workgroup memory, Workgroup Reduce and Custom Compute don't. Keep that distinction visible in plans (4.7) so the analysis reads it rather than guessing.
- **`cpu-tier.md`**: its batch executor is the CPU evaluator for compute zones (4.8). Its arrays reach shaders as textures, and could share this plan's buffer resources (4.10).

## 7. Steps

Phases 1 to 15 are built. Each step below: one commit.

---

### Phase 15: applications

Each: evaluator tests where deterministic, GPU fixtures, a changeset.

#### 15.1 Global Motion and Stabilize (`std-global-motion`, `std-stabilize`), built

- Block Motion's vectors voted into a buffer histogram with atomic add (quantised offsets), the most voted bin found with Reduce → a 1×1 texture of the camera's motion. Stabilize: a simulation zone accumulating it, the image warped by its opposite. All on the GPU (§4.12).

#### 15.2 Frame Interpolation (`std-interpolate-frames`), built

- Previous and next video frames, flow both ways, forward splat at a fraction `t` into a buffer with atomic min on keys packing cost and pixel index, then a pass filling holes from the backward warp.

#### 15.3 Motion Blur (`std-motion-blur`), built

- Samples along `-flow` (a repeat zone of N taps), N and the shutter as frame values. Needs nothing from phases 9–14: can ship any time.

#### 15.4 Datamosh example: `std-datamosh` built, the scene not

- A project: a video, Block Motion, a simulation keeping an image warped each frame by the vectors, reset by a toggle. Shipped with the scenes (`packages/core/src/scenes/`).

**As built.** Differences from the steps above, limits and times. GPU fixtures: `motion-blur-*`, `global-motion-*`, `stabilize-*`, `interpolate-*`, `datamosh-*`, `block-*`. Times are of the GPU at 1920×1080, net of an empty frame, from timed fixtures.

- **Block Match** fits each match to under a pixel (two equal slopes through the differences either side of it). A whole shift reads 0.02 to 0.04 px off, static noisy footage wanders about 0.1 px, and a poor match can be half a pixel off. Block Motion's coarser levels leave the fit out ("Under a Pixel"), so that the next level's reach always holds the truth.
- **Block Motion**: 6.3 ms with blocks of 8 and 5.7 with 16. A coarse block at the frame's edge holding content that entered can still be wrong.
- **Global Motion**: Lucas-Kanade per block, a buffer histogram, then least squares in compute zones of one texel, from the most voted motion and from a fit to everything. About 5.5 ms over its Block Motion, 4.3 of them the Lucas-Kanade. A shift, turn and zoom only.
- **Stabilize** (Block Motion, blocks of 16 and radius 32, and Global Motion): 13 ms, 3.4 with the motion estimated at half resolution. Locked, small errors add up, and what left the picture stays gone. A simulation's first step has no time passed.
- **Interpolate Frames** warps both ways and checks the flows against each other; the forward splat was dropped. 5.8 ms with given flows, 21 ms with Block Motion, 8.5 at half resolution. On estimated flow it tears in blocks at the edges of fast objects.
- **Optical Flow** (`flow-time-1080p`): 6.1 ms.
- **Motion Blur**: 4.5 ms with 16 samples. One dominant motion per neighbourhood, no depth, at most Max Blur.
- **Datamosh** works per rendered frame. 8.7 ms with its own vectors, measured before Block Motion got faster.

**Right at every size (2026-12-23).** Two causes of wrong vectors, neither visible at sizes that divide evenly. The block grid `ceil(size / block)` overhung the image while every reader maps it onto the whole image by UV, so the refinement read its guess from the wrong blocks, down to a 1 px sliver row: the blocks now divide the image evenly (192×132, blocks of 16: mean error 2.05 → 0.012 px). And the quarter image took one linear sample for 4×4 pixels, seeing the middle four, so shifts of half a quarter's pixel matched wrongly: it now takes the mean of all sixteen. Fixtures: `block-size-*`.

**Speed (2026-12-23).** 1080p, medians of alternating rounds, gross (an empty frame is 0.2 ms), from the state with the two fixes above:

|                            | Before | After  |
| -------------------------- | ------ | ------ |
| Block Motion, blocks of 8  | 9.3 ms | 6.5 ms |
| Block Motion, blocks of 16 | 8.1 ms | 5.9 ms |
| Optical Flow               | 9.4 ms | 6.3 ms |
| Stabilize                  | 15 ms  | 13 ms  |
| Interpolate Frames         | 25 ms  | 21 ms  |

The goals (4, 8 and 12 ms for Block Motion, Stabilize and Interpolate Frames) are met only at half resolution.

- Kept in Block Match, errors unchanged: luma rendered once into `r16float` (9.3 → 8.7 ms, blocks of 8); two nested loops over each block (7.5 → 7.2, blocks of 16); and, in place of merging the fit's reduction into the first, both reductions as one shared value and a read loop, with a 4×4 workgroup (8.7 → 6.5). Either of those two alone did little or cost time. Without the fit at all the time would be 6.0.
- Search, fast: ±1 at full size takes 5.6 and 4.6 ms (blocks of 8 and 16) as measured before Optical Flow's changes, but 6.2% of pixels are off at motion edges with blocks of 16 against thorough's 4.9%, so thorough is the default. ±2 at full size was no better (6.5%).
- Global Motion's two fits in place of nine dispatches: 13.0 ms either way. Dropped.
- Motion Resolution, half: full stays the default. On `interpolate-blocks` the mean error goes from 0.0052 to 0.013, `stabilize-locked`'s correction misses its tolerance, and smoothed corrections are 3 to 10 times further off.
- `rgba32float` against `rgba16float` for Block Motion's vectors: no difference in time, so 32-bit stays.
- Optical Flow, each measured alone: Catmull-Rom in 9 bilinear taps (9.4 → 8.8), flow in `rgba16float` (→ 7.5), the flow's 3×3 tent in 4 samples (→ 7.0), two rows of the window per sample (→ 8.4). Errors within 4%.

## 8. Risks

- **Uniformity errors**: core's analysis (4.8) must be at least as strict as WGSL's, or the browser rejects programs core thought valid. naga doesn't check uniformity, so a new case is checked in Chrome (`getCompilationInfo`).
- **Device limits**: storage textures per stage (4 by default) bound Compute Output's items; workgroup memory bounds Share counts. Core checks the device's limits when given them, the defaults otherwise.
- **Timeouts**: a compute zone with a large radius or loop count can exceed the GPU watchdog; `limits.rs` caps what a file asks for, and Block Motion's defaults stay well under (the `block-time-*` fixtures).
- **CPU/GPU disagreement**: transcendental functions can differ in the last bits; atomics' order differs (sums of integers don't). Nothing may depend on exact equality of a CPU result with a GPU one beyond what the node tables allow.
- **Two backends**: everything here is WebGPU only until a WebGL2 port is wanted; every step registers its requirement (§5.1), so exports say why rather than failing.
- **float32-filterable**: where every target browser has it, 32-bit floats could use hardware filtering instead of the bilinear helper.

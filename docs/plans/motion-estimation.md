# Motion estimation: design and implementation plan

Status: revision 4, 2026-12-15. Order of work: group text (`group-text.md`) first, then `cpu-tier.md`, then this plan from phase 9; new standard library groups are written in group text. Revision 3, 2026-12-10: Phases 1–8 are built (in TypeScript first, then ported to Rust). This revision rewrites phases 9–15 for the Rust core and ties them to `web-export.md` and `cpu-tier.md`. Written to be implemented in order, one commit per step, by an agent that hasn't seen the design discussion. Read §1–§5 before starting any step, then your step in §7 and the sections it points to.

## 1. Goal

Estimate motion vectors between frames of any texture (a video, or anything the graph renders) and give them to the graph as a **flow texture**, to show motion, warp images with it (datamosh, motion blur, stabilisation, frame interpolation) and react to it.

Two estimators ship, sharing every convention:

1. **Optical Flow** (pyramidal Lucas–Kanade): dense and sub-pixel, built from render passes, loops of passes and mip levels. **Built.**
2. **Block Motion** (hierarchical block matching): one vector per block, like a video codec's, built on a compute zone with workgroup memory. **To do.**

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
| Buffers, atomics, scatter                                              | Writing only to one's own pixel                                   | 14        |

## 2. Where things stand

Rules live in Rust (`packages/core/crates/shader-graph`, mapped in its `AGENTS.md`); the browser loads them through `crates/wasm` and the `$core` facade (`packages/core/src/wasm/`). The runtime (`packages/runtime`) is TypeScript over WebGPU and reads plans as JSON.

- **Textures** (`passes/textures.rs`): `TextureFormat` (13 formats, integers included), `TextureSize` (Scale of the canvas or of a resource, or Pixels; numbers are `FrameArg`s), `is_filterable` and the other queries. `passes/sources.rs` resolves every Texture socket while compiling to a `TextureSource`: `Media` (with an optional frame-valued `time`), `Render` (with size, format, mips, and a Render Texture item's draw), `State`, `Loop`, `Empty`. Reads follow `codegen/texture_read.rs`: `textureLoad` when the size is proved equal, filtered sampling when filterable, a four-load bilinear helper for 32-bit floats, nearest loads for integers. Load Texel and Texture Size (`levels`) exist.
- **Frame values** (`frame/`): `analysis.rs` decides which outputs are frame values, `program.rs` builds a plan's `FrameProgram`, `compiled.rs` runs it (registers of up to four lanes, no allocation per run). The runtime calls it through one `FrameEvaluator` per program, from and into typed arrays. Node CPU behaviour is a `Kernel` or a `CpuFn` (`nodes/cpu.rs`); results follow WGSL (f32 rounding, wrapping integers). Codegen hoists frame values into `RuntimeFrameValues` at binding 2.
- **Programs** (`codegen/program.rs`): `ShaderProgram` is a render program only (`vertex_entry`, `fragment_entry`, `targets`). Bindings in `@group(0)`: 0 frame block, 1 uniforms, 2 frame values, then textures, then samplers.
- **Plans** (`codegen/plan.rs`): `RenderPlan { resources, passes: Vec<PlanNode>, uniforms, uniform_inputs, frame }`; `PlanNode = Pass(PassDecl) | Loop(LoopDecl)`; `ResourceDecl` = `Transient | Media | State | Loop | Empty`. `PassDecl { program: ShaderProgram, reads, writes, simulation, .. }`. `codegen/wire.rs` writes the JSON the runtime reads; `generate_render_plan_reusing` reuses unchanged passes between edits.
- **Zones** (`zones.rs`): `ZoneKind = Repeat | Simulation | Passes`. A repeat zone is a WGSL loop in one pixel's computation; Repeat Passes repeats passes, its items in texture pairs, sizes evaluated per iteration.
- **Runtime** (`packages/runtime/src`): `plan-walk.ts` walks the plan tree, `loops.ts` runs Repeat Passes, `slots.ts` writes per-encode uniform slots bound with dynamic offsets, `texture-pool.ts`, `mips.ts`, `media.ts` (videos at any time). The device already requests the adapter's compute limits (`REQUESTED_LIMITS` in `renderer.ts`).
- **CPU evaluation** (`evaluate.rs`, `evaluate/compile.rs`, `evaluate/program.rs`, `evaluate/texture.rs`): compiles what an output reads into typed steps over registers, groups inlined, repeat zones as loops, renders and Repeat Passes evaluated through `TexelCache`s. Test-only today; the CPU reference for GPU fixtures.
- **Stdlib** (`crates/stdlib`): groups described in Rust; `builder/group.rs` has `repeat`, `repeat_passes`, `simulation`, `render_texture`, `custom_wgsl`, `call`. `cargo run -p stdlib` validates with naga and writes `shader-graph/src/library/*.json`. The motion family is in `groups/motion/`: Luma, Previous Frame, Image Gradient, Warp, Flow to Color, Flow Legend, Motion Arrows, Flow Error, Sample Cubic, Lucas–Kanade Step, Optical Flow.
- **Custom WGSL** (`nodes/custom.rs`, `graph/model_custom.rs`): a function of value sockets; no module code, no textures. `is_socket_name` guards labels.
- **Tests**: `cargo test -p shader-graph`, `cargo test -p stdlib`; WGSL validated with naga (`testing::validate_wgsl`). Shared fixtures in `/fixtures`: node tables (`fixtures/nodes`), scenarios, and **GPU fixtures as data** (`fixtures/gpu/<name>/project.json` + `expect.json`), run by the browser page at `/gpu-tests`. Optical Flow has its fixtures (`flow-*`, `flow-time-1080p`).

**Optical Flow today**: 3 passes per level and iteration (products, horizontal window sum, vertical window sum with the solve). About 10 ms of GPU time at 1920×1080, 4 levels, 2 iterations. Velocities up to about 16 px a frame are measured within 2 %.

## 3. Conventions (every step follows these)

- **Flow texture**: `rg` = the pixel's motion vector, `b` = a confidence or cost (documented per producer), `a` = 1.
- **Direction**: the vector `v` at a pixel `uv` of the _current_ frame is the displacement _from the previous frame to the current one_: what is at `uv` now was at `uv - v` before. The previous frame warped onto the current one is `previous(uv - v(uv))`.
- **Units**: UV units, as the UV node gives them: origin bottom-left, **y up**, x in fractions of the width, y of the height. Lengths shown or compared are in fractions of the canvas' **height**: `vh = v * vec2f(resolution.x / resolution.y, 1.0)`.
- **UV space vs texel space**: fragment-style graphs sample at `uv ± texel` (y up). Texel reads (Load Texel, compute) use integer coordinates, rows down. A texel offset `o = (dx, dy)` (dy down) in UV is `vec2f(o.x, -o.y) / vec2f(size)`. Never mix the two in one formula.
- **Luma**: Rec. 709 luminance of linear RGB, as `std-luma`.
- **Resolution node**: the size of the pass being drawn or dispatched.

## 4. Design

§4.1–4.6 (frame values, sizes and formats, Render Texture, sized simulation state, video at any time, Repeat Passes) are built; the code is the reference. One rule from them matters for everything below:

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
    /// Storage textures it writes, by binding; `buffers` joins them in phase 14.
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

- `ShaderProgram` keeps its name and stays the render program; the struct, binding and block emission of `build_program` is shared by both kinds. Binding order: frame 0, uniforms 1, frame values 2, textures, samplers, storage textures, then storage buffers (phase 14).
- `PassDecl.program` becomes a `PassProgram`. `plan_passes`, plan reuse (`PlanReuse`, `PassReads`) and the line map work for both kinds.
- `codegen/wire.rs` writes a pass' `kind` (`"render"` / `"compute"`) and the compute fields; the generated TypeScript types (`ts-rs`, `tests/export_bindings.rs`) follow; `src/wasm/plan.ts` and `runtime.ts` expose them.
- Codegen targets a `ComputeTarget` in `codegen/target.rs`, next to the render targets: a compute zone (phase 10) or a Custom Compute node (phase 11).
- Runtime (`program.ts`, `plan-walk.ts`, `loops.ts`): `createComputePipelineAsync`, layouts with `COMPUTE` visibility and `storageTexture: { access: "write-only", format, viewDimension: "2d" }`, `dispatchWorkgroups(ceil(w / tx), ceil(h / ty), 1)`, timestamp writes as render passes'. Transients written by compute get `STORAGE_BINDING`. Frame blocks and frame values go through the same slots as render passes, so compute works inside Repeat Passes from the start. WebGPU orders passes' reads and writes itself.
- A pass can't sample a texture it writes: an assertion in `codegen/plan.rs`.
- Limits, checked in core with a program error naming the node: invocations per workgroup, storage textures per stage (4 by default), workgroup memory. Core checks against WebGPU's **default** limits unless the front end passes the device's (a `ShaderOptions` field filled from `GPUDevice.limits`), so a project that compiles on one machine says why it doesn't on another.
- **Compatibility**: a compute pass records whether it uses workgroup memory and whether each invocation writes only its own texel (`texels_per_workgroup == workgroup_size`, no scatter). `web-export.md`'s compatibility analysis reads both off the plan: the second kind can become a WebGL2 fragment pass, the first can't.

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

**CPU evaluation of a compute zone**: a workgroup is a batch of invocations run in lockstep, a barrier ending a phase. That is the batch executor `cpu-tier.md` plans (columns over a batch, masks for divergent loops): run over a workgroup's invocations column by column, every barrier is met without extra work. The CPU tier comes before this phase, so evaluate compute zones on that executor. If not, extend `evaluate/program.rs` to run each invocation up to the next barrier, then the next invocation, phase by phase; the batch executor replaces it at `cpu-tier.md`'s "Converge" step.

### 4.9 Custom code

Two node types, sharing their editors (`CodeWidget`, `SocketsEditor`) and model code (`graph/model_custom.rs`), not merged: Custom WGSL is a function inlined in the pass that calls it, giving values; Custom Compute is a pass of its own, giving textures. Every layer treats them differently, so one type with a mode would be two nodes behind a check everywhere.

- **Custom WGSL** gets `data.module` (module-scope code: constants, helpers; `var<workgroup>` allowed only in compute zones) and Texture inputs, read in code by label (`texture_2d<f32>`, with samplers `linear_clamp` / `nearest_clamp` declared when the code uses them).
- **Custom Compute**: a whole kernel. Inputs: frame values, textures and buffers. Outputs: textures (sizes and formats as Render Texture items) and buffers (items as a compute zone's, without its `value` and `index` inputs: the code writes them itself). `data.code` (the entry's body), `data.module`, `workgroupSize`, `texelsPerWorkgroup`, `domain`. Code sees inputs and outputs by label, and the builtins `gid`, `lid`, `wid`, `lindex`, `texel`, `size`.
- Socket labels can't start with generated prefixes (`runtime_`, `v_`, `h_`, `u_`, `custom_`): extend `is_socket_name`.
- User code is parsed with naga in core (already a dependency of the WASM build once `web-export.md` step 1 lands; add it as a normal dependency here if not) to report errors against the node, and to find what it uses: workgroup memory, built-ins WebGL2 lacks.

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

**Optical Flow**: built (`groups/motion/optical_flow.rs`). Phase 13 tries it as one compute zone per iteration.

**Block Motion** (block matching), a compute zone over the block grid, one workgroup per block:

- Domain item `vectors` (`rgba32float`), size Scale `1 / block` of `current` (frame values); `texelsPerWorkgroup` (1, 1); workgroup 8×8 (compiled; each invocation covers a share of the work, so blocks of any size work).
- Inputs (frame values): `block` (i32 ≥ 2), `radius` (i32), `penalty` (f32); `guess` (a texture: the predictor, sampled at the block's centre from Compute Input's `uv`).
- Per invocation: a repeat zone over its candidates (`c = local index; c < (2r+1)²; c += invocations`), each a SAD over the block (a nested repeat zone of `block²` Load Texels of both frames' luma), plus `penalty · |offset|` (so flat areas keep zero motion), keeping the cheapest.
- Workgroup Reduce (argmin, payload the offset) gives the block's best; the zone writes it: `rg` = motion in UV units (`v = -o` in texels; `vec2f(-o.x, o.y) / size`), `b` = SAD per pixel, `a` = 1.
- Hierarchical: first at ¼ size with the full radius, then at full size with that as `guess` and radius 2.
- Reads come from the texture cache; nothing is staged in workgroup memory but the reduction. Measure in 12.3 before staging tiles.

### 4.12 Decided against

- **A JavaScript node.** Per-frame logic is frame values; the CPU tier (`cpu-tier.md`) is where CPU work grows, as Rust kernels over plain-data programs, not user scripts.
- **Merging Custom Compute into Custom WGSL** (4.9).
- **Subgroup operations**: not in every browser the project targets; reductions use workgroup memory.
- **GPU results as frame values** (a readback of a 1×1 texture feeding a uniform): a frame or more of latency, and a stall if waited on. Global Motion and Stabilize stay on the GPU (15.1).

## 5. Working agreement

### 5.1 Per step

- Steps in order. A step is done when its _Done when_ holds; then commit it with GitButler (`but`), never push.
- Before committing: `cargo test -p shader-graph -p stdlib` (in `packages/core/crates`), `bash packages/core/scripts/build-wasm.sh` after any Rust change, then `bun run format && bun nx run-many --projects=core,runtime,editor,web --targets=check,lint,test`.
- Changesets as `AGENTS.md` says: user-facing steps add one, or edit the unreleased one they extend.
- No migration code: change the serde schema freely (and regenerate the JSON Schema and TypeScript bindings their tests write); saved projects are recreated.
- Comments say why, constraints and invariants, never what the code says.

### 5.2 Code rules

- Graph rules belong in `shader-graph`; the editor reaches them through a command or query in `crates/wasm` and `model.ts`. No second copy in TypeScript.
- New node types in `nodes/` and `REGISTRY` (`nodes/mod.rs`), with aliases (Blender, TouchDesigner, Nuke, After Effects names); dynamic ones in `DYNAMIC_NODE_TYPES` and `resolve_descriptor`. New zone kinds in `ZoneKind` and wherever a `match` over it stops compiling.
- New `NodeData` fields: serde in `types/node_data.rs`, checks in `graph/validate.rs`, caps in `graph/limits.rs`, defaults in `graph/hydrate.rs`.
- New non-value socket types (`Shared`, `Buffer`) follow `Texture`'s pattern.
- No recursion along chains of links (worklists), no `unwrap` on data from files or commands, insertion order (`IndexMap`, `Vec`) for anything that reaches output.
- Generated WGSL identifiers start with `runtime_` or an existing prefix.
- **Every feature that the WebGL2 renderer or a web export can't run registers its `Requirement`** in the compatibility analysis (`compatibility.rs`) in the same commit.

### 5.3 Testing

- **Core**: plan shape tests (`src/tests/passes.rs`, `tests/plans.rs` style) and naga validation of every new kind of program (`testing::validate_wgsl`, extended to compute entry points).
- **Algorithms**: the CPU evaluator on small synthetic images, as Optical Flow's tests do. Phase 10 adds compute zones to it (4.8).
- **Node tables**: new nodes with a CPU meaning get cases in `fixtures/nodes`, so Rust and the GPU agree.
- **GPU**: every user-facing step adds GPU fixtures (`fixtures/gpu/<name>/`): a project and an analytic check (a known motion, a known sum), plus a timed fixture where the step records a time. They run on the `/gpu-tests` page now and, later, on the headless wgpu runner and the WebGL2 backend, which is why they're data. Use the browser pane for what fixtures can't show (the editor's look); see the "Measuring preview performance" memory for timings.

## 6. Other plans

- **WebGL2** (the removed `web-export.md`; the analysis is `compatibility.rs`): every feature here is WebGPU only at first. Compute zones whose invocations write only their own texel, scatter, atomic add/min/max within 2^24 and buffers read by Read Buffer have WebGL2 ports listed there; workgroup memory, Workgroup Reduce and Custom Compute don't. Keep that distinction visible in plans (4.7) so the analysis reads it rather than guessing. New frame sources (`domain size`, `buffer length`) must be emittable as TypeScript by its frame-program emitter.
- **`cpu-tier.md`**: its batch executor is the natural CPU evaluator for compute zones (4.8), and its channels and this plan's buffers should share a GPU resource kind (4.10). Neither plan blocks the other; whichever reaches the shared piece first designs it with the other in view.

## 7. Steps

Phases 1–8 are built; see git history. Each step below: one commit, §5.1's checks.

---

### Phase 9: compute passes (internal)

#### 9.1 Compute programs and plans

- **Files**: `codegen/program.rs` (`PassProgram`, `ComputeProgram`, the shared header), `codegen/plan.rs` (`PassDecl.program`, the write-and-sample assertion, reuse), `codegen/target.rs` (`ComputeTarget`), `codegen/wire.rs`, the TypeScript bindings, `testing.rs` (naga for compute entries), tests.
- **Do**: §4.7's core part. Test with a minimal `ComputeTarget` in tests only (a fixed body inverting a texture), since zones come in phase 10.
- **Tests**: naga validates it; plan order with a render pass reading its output; a pass both writing and sampling a texture is refused; plan reuse keeps an unchanged compute pass.
- **Done when**: tests pass; render plans' wire JSON unchanged apart from the `kind` field.

#### 9.2 Runtime compute

- **Files**: `packages/runtime/src/program.ts`, `plan-walk.ts`, `loops.ts`, `texture-pool.ts` (storage usage), `src/wasm/plan.ts`.
- **Do**: §4.7's runtime part, in loops too.
- **Done when**: a dev-only node (`dev: true`, hidden unless developer tools are on) giving the test target inverts an image in a GPU fixture, inside and outside a Repeat Passes zone.

---

### Phase 10: compute zone

#### 10.1 Zone kind, Invocation node, codegen

- **Files**: `zones.rs` (`ZoneKind::Compute`, boundaries, membership and nesting of §4.8), `nodes/` (Compute Input, Compute Output, Invocation), `passes/sources.rs` (`TextureSource::Compute`), `passes/analysis.rs` (invalid links and reasons), `frame/program.rs` (the `domain size` source), `codegen/generate.rs` (compute target emitting the zone's body), `graph/model_zones.rs` (creating the pair, items), `catalog.rs`, the CPU evaluator (4.8), tests.
- **Tests**: membership; a pixel value from outside invalid; Sample Texture without `uv` linked invalid; plan with a compute pass; naga each; the evaluator runs a compute zone and agrees with a GPU fixture.
- **Done when**: tests pass; the dev node from 9.2 is deleted.

#### 10.2 Shared sockets: Workgroup Share and Read

- **Files**: `types/values.rs` (`Shared`), `types/resolver.rs` (Read's type through the link), connection rules, `nodes/` (Workgroup Share, Workgroup Read), `codegen/generate.rs` (arrays, barriers, `workgroupUniformLoad`), the evaluator (phases between barriers), the theme's socket colour, tests.
- **Tests**: a neighbour exchange (each invocation reads `local index + 1`) gives the expected values in the evaluator and in a GPU fixture; naga.

#### 10.3 Workgroup-uniform analysis

- **Files**: `src/compute.rs` (new), `passes/analysis.rs`, tests.
- **Tests**: a Share inside a repeat zone with a constant count is valid, with a count from `local index` invalid (with reason); Chrome accepts every valid case and rejects the invalid ones (WGSL's uniformity analysis is the referee; naga doesn't run it).

#### 10.4 Editor

- **Do**: the zone's bubble, its settings (workgroup size, texels per workgroup, domain, items' sizes and formats), the Invocation node, the `shared` socket. Settings go through model commands.
- **Changeset**: "Add a Compute zone running the nodes in it once per invocation of a compute dispatch, with Workgroup Share and Read nodes for invocations to exchange values through workgroup memory."
- **Done when**: verified in the browser pane: a compute zone inverting a video, and one averaging each 8×8 block (Share + a loop of Reads), both also as GPU fixtures.

#### 10.5 Workgroup Reduce, Reduce Texture, Texture Statistics

- **Files**: group text and its builder (`crates/group-text`, `crates/group-builder`: `compute` zones), `crates/stdlib/groups/compute/` (new), `cargo run -p stdlib`.
- Workgroup Reduce (`std-workgroup-reduce`): §4.8. Reduce Texture (`std-reduce-texture`): texture, operation, block size (frame value) → texture of the block grid (sum, mean, min, max). Texture Statistics (`std-texture-statistics`): the mean, minimum and maximum of a whole texture, by two reductions with blocks of `ceil(sqrt(max side))`, which always leave one texel. Not a Repeat Passes loop: such a zone draws an item's starting texture at the item's first size, so a texture that shrinks from the first pass on loses its detail before it's read.
- **Tests**: evaluator on a 16×16 ramp: sums, minima, argmin's payload; `stdlib` validation; a GPU fixture per group.
- **Changeset**: "Add Workgroup Reduce, Reduce Texture and Texture Statistics groups."

---

### Phase 11: custom code

#### 11.1 Custom WGSL: module code and textures

- **Files**: `nodes/custom.rs`, `graph/model_custom.rs`, `types/node_data.rs`, `graph/validate.rs`, `codegen/generate.rs` (module code once per program, texture bindings), `CodeWidget.svelte` (a Module tab), `SocketsEditor.svelte` (Texture inputs), tests.
- **Tests**: module code emitted once when the node is used twice; a texture input bound and read; `var<workgroup>` in the module refused outside a compute zone; naga.
- **Changeset**: "Custom WGSL nodes can declare module-level code and read textures."

#### 11.2 Custom Compute

- **Files**: `nodes/custom_compute.rs` (new), `graph/model_custom.rs`, `codegen/target.rs` (the node as a `ComputeTarget`), `passes/sources.rs`, editor widgets shared with 11.1, tests.
- **Do**: §4.9. Default code: invert its texture input into its output. Errors from naga shown on the node, with lines mapped to the user's code.
- **Changeset**: "Add a Custom Compute node: a WGSL compute kernel of your own, reading textures and values the same for the whole frame, writing textures of any size and format."

#### 11.3 Builder support

- `custom_wgsl` gains module code and textures; `custom_compute` added, in `crates/stdlib/src/builder/group.rs`, each with a throwaway group in `tests/builder.rs`.

---

### Phase 12: Block Motion

#### 12.1 Block Match (`std-block-match`)

- §4.11's Block Motion core: one level, inputs `current`, `previous`, `guess`, `block`, `radius`, `penalty`, output `vectors`. Built from a compute zone, repeat zones, Load Texel, Luma and Workgroup Reduce, in `groups/motion/block_motion.rs`.
- **Tests**: evaluator on 32×32 images shifted by (3, -2) px: every block finds it; naga.

#### 12.2 Block Motion (`std-block-motion`)

- Hierarchical (§4.11); inputs as 12.1 plus `smooth` (toggle: median of 3×3 blocks, a render pass on the block grid); outputs `vectors` and `flow` (vectors at each pixel, Closest).
- **Changeset**: "Add a Block Motion group finding each block's motion with a compute zone, like a video encoder's motion vectors."

#### 12.3 GPU verification

- GPU fixtures as Optical Flow's (`flow-*`): known shifts, noise, flat areas, and a timed one at 1080p with blocks of 8 and 16, radius 16. If over 4 ms, stage the previous frame's tile in workgroup memory (Custom Compute, or a Share of several values per invocation, whichever measures better) and measure again. Record times in the commit message.

**Status (2026-12-22)**: 12.1 to 12.3 are built.

- `std-block-match`, `std-block-motion` and the helper `std-median-of-nine`, in group text (`crates/stdlib/groups/motion/*.wgn`), not Rust descriptions. Tests: `stdlib/tests/block_match.rs` (CPU evaluator, with WGSL checked by naga). GPU fixtures `block-2-1-px`, `block-9-px`, `block-32-px`, `block-noise`, `block-flat-areas` (flow check, thresholds about twice what was measured) and the timed `block-time-1080p-8` and `-16`.
- Decisions: the coarse level searches at a quarter of the size with `ceil(radius / 4)`, so `radius` is in full-size pixels, then full size refines by 2. The guess is sampled Closest (a blend of two blocks' motions is neither's). Default penalty 0.0001: at 0.0005 low-contrast blocks under 1% noise kept zero motion (13.9% of pixels off); flat areas then wander more (mean error 1.6 px over the flat scene), which raising the penalty trades back.
- Time at 1080p, net of an empty frame: about 8 ms (blocks of 8) and 7 ms (blocks of 16), over the 4 ms goal. Staging the block and its search region in workgroup memory (one Share per 64 values) measured no faster, so it isn't kept. Next idea if needed: split each candidate's SAD across invocations (25 candidates leave 39 of 64 invocations idle at full size), or a Custom Compute kernel, which the CPU evaluator can't run.
- Found on the way and fixed (`shader-graph/src/evaluate/compile.rs`, `fn share`): a Workgroup Share first needed inside an Index Switch case was compiled into that case, so only the invocations picking it shared. Test: `stdlib/tests/compute.rs`, `a_workgroup_read_in_a_case_reads_what_every_invocation_shared`.

---

### Phase 13: Optical Flow in compute

#### 13.1 Lucas–Kanade step as a compute zone

- Reimplement `std-lucas-kanade-step` as one compute zone per iteration: products and window sums in workgroup memory with a halo of `window` texels, then the solve, replacing today's 3 passes by 1. A tile with its halo holds more texels than there are invocations: each invocation loads several, through one Workgroup Share per slot (`slot k` = texel `local index + k * invocations` of the tile), the slot count compiled from the largest `window` supported.
- Compare with `flow-time-1080p` (about 10 ms at 4 levels, 2 iterations) and the accuracy fixtures; keep the faster implementation in `std-optical-flow` if it passes them, and delete the other (no dead groups). Record both times in the commit message.
- WebGL2: the render-pass version runs there, the compute one doesn't. Keep the render-pass step whatever the measurements say; if compute wins on WebGPU, Optical Flow picks it on WebGPU and the render-pass step on WebGL2.

**Status (2026-12-22)**: measured, and compute isn't used. Optical Flow stays on render passes, on WebGPU and WebGL2 alike.

- Net times at 1080p (`flow-time-1080p`: 6 levels, 1 iteration, a window of 5), medians of 6 rounds: 10.6 ms before, 9.8 ms with one products texture (below), 10.3 ms with the window sums and solve in a compute kernel of 16×16 with its tile in workgroup memory. A kernel of 8×8 took twice the time. The clock drifts between rounds, so compare within a round: one products texture is 0 to 0.9 ms faster, about 1 to 3 ms at 4 iterations.
- Kept: the products pass writes the gradients and the difference (gx, gy, dt) to one texture, and the horizontal pass forms their products. Mean errors are the same to 2 or 3 digits on every `flow-*` fixture.
- Why compute can't win much: the products pass is about 4.5 ms of the time and the pyramids about 2, which leaves 2.5 to 3 ms for the part a kernel replaces. The whole step in one zone was not built: tiles overlap by the window, so it would compute the products about 4 times per texel. The kernel was Custom Compute, not zone nodes, which would only add to it.
- A window over 8 doesn't fit the default 16 KB of workgroup memory; the render passes have no such cap.

---

### Phase 14: buffers, atomics, scatter

#### 14.1 Buffer sockets and resources

- **Files**: `types/values.rs` (`Buffer`), `passes/` (buffer sources, `ResourceDecl::Buffer`, lengths as `FrameArg`), `codegen/program.rs` (`var<storage>` bindings), `frame/program.rs` (`buffer length` source), `codegen/wire.rs`, runtime (buffers in the pool, `clearBuffer`), tests.

#### 14.2 Buffer items, Read Buffer, Buffer Length

- Compute Output buffer items with `index`, `length` and `mode`, the `domain size` input, the fill before a dispatch; Read Buffer and Buffer Length nodes; the evaluator's whole-dispatch run.
- **Tests**: a histogram by atomic add, a min and a max whose untouched elements read as the identity, an index past the end, a zone of buffer items only: in the evaluator and as GPU fixtures.
- **Changeset**: "Compute zones can write buffers, with atomic add, min and max, which Read Buffer reads anywhere."

#### 14.3 Scatter

- Compute Output texture items' `position` input; cleared targets (§4.10).
- **Changeset**: "Compute zones can write their textures at any position."

#### 14.4 Buffer state

- Simulation and Repeat Passes items of buffer type, kept as pairs.
- **Changeset**: "Simulation and Repeat Passes zones can keep buffers between frames and iterations."

#### 14.5 Custom Compute buffers

- Buffer inputs and outputs for Custom Compute (§4.9), by label, over the resources of 14.1 and 14.2.
- **Changeset**: edit 14.2's if unreleased.

---

### Phase 15: applications

Each: evaluator tests where deterministic, GPU fixtures, a changeset.

#### 15.1 Global Motion and Stabilize (`std-global-motion`, `std-stabilize`)

- Block Motion's vectors voted into a buffer histogram with atomic add (quantised offsets), the most voted bin found with Reduce → a 1×1 texture of the camera's motion. Stabilize: a simulation zone accumulating it, the image warped by its opposite. All on the GPU (§4.12).

#### 15.2 Frame Interpolation (`std-interpolate-frames`)

- Previous and next video frames, flow both ways, forward splat at a fraction `t` into a buffer with atomic min on keys packing cost and pixel index, then a pass filling holes from the backward warp.

#### 15.3 Motion Blur (`std-motion-blur`)

- Samples along `-flow` (a repeat zone of N taps), N and the shutter as frame values. Needs nothing from phases 9–14: can ship any time.

#### 15.4 Datamosh example

- A project: a video, Block Motion, a simulation keeping an image warped each frame by the vectors, reset by a toggle. Shipped with the scenes (`packages/core/src/scenes/`).

## 8. Risks

- **Uniformity errors**: core's analysis (10.3) must be at least as strict as WGSL's, or the browser rejects programs core thought valid. naga doesn't check uniformity, so a new case is checked in Chrome (`getCompilationInfo`).
- **Device limits**: storage textures per stage (4 by default) bound Compute Output's items; workgroup memory bounds Share counts. Core checks the device's limits when given them, the defaults otherwise.
- **Timeouts**: a compute zone with a large radius or loop count can exceed the GPU watchdog; `limits.rs` caps what a file asks for, and Block Motion's defaults stay well under (12.3's timed fixture).
- **CPU/GPU disagreement**: transcendental functions can differ in the last bits; atomics' order differs (sums of integers don't). Nothing may depend on exact equality of a CPU result with a GPU one beyond what the node tables allow.
- **Two backends**: everything here is WebGPU only until a WebGL2 port is wanted; every step registers its requirement (§5.2), so exports say why rather than failing.
- **float32-filterable**: where every target browser has it, 32-bit floats could use hardware filtering instead of the bilinear helper.

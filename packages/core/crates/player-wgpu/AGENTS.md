# player-wgpu

The native renderer: draws what `player-core` records, with wgpu. It carries out each command of a frame's command list (see `player-core/src/commands.rs`); frames are decided in `player-core`, never here. No windowing: a caller owns the device's surfaces.

## Layout

- `src/renderer.rs`: `Renderer`, the device and queue, the pipeline caches and the presentation and mip shaders, reading pixels back.
- `src/plan.rs`: `PlanInput` and `CompiledPlan`; compiling decodes the images and reports their sizes to the player.
- `src/frame.rs`: `Renderer::draw`, which writes the frame's data once into the plan's block buffer, then walks the command list encoding it; `DISPATCH` runs a compute pass, its storage textures bound as write-only; storage buffers are read-write in the pass writing them, else read-only.
- `src/shader.rs`: `PassShader`, a pass's WGSL and bindings (`Entries`: a render pass's stages or a compute pass's entry and storage), parsed from the render plan's wire JSON.
- `src/project.rs`: reads `project.bin` (WGNZ deflate, `player-plan`'s `file` sections).
- `src/texture.rs`, `src/media.rs`: textures and half floats, image decoding. The blocks are in `src/plan.rs` (`Blocks`).
- `tests/it/buffers.rs`: buffer commands and a buffer written and read, on a plan made by hand.
- `tests/it/gpu_fixtures.rs`: `fixtures/gpu` through the native renderer, with the browser page's checks.
- What a plan's textures and buffers take, without a GPU: `shader-graph/tests/it/gpu_memory.rs` (ignored tool, `MEMORY_PROJECTS="path@WxH"`).
- `tests/it/gpu_memory_native.rs` (ignored tool): the process's GPU memory per stage of a plan's life (`nvidia-smi` for its pid, wgpu's allocator, the peak between stages), with `MEMORY_PROJECTS`, `MEMORY_HINTS`, `MEMORY_AS=fixture`, `MEMORY_PACED`. A frame's resources all live until its submission retires, so peaks show only in the sampled column.
- `tests/it/pass_timing.rs` (ignored tool, `TIMING=<fixture,...|file.json>`, `TIMING_RUNS`, `TIMING_PATCH=<json list of find/replace applied to every pass's WGSL>`): a frame drawn whole, timed from the draw to the queue's completion. To see what a change to the WGSL is worth before making it in the generator. Noise between runs is about 10%: alternate the variants and compare minimums over several runs.
- `examples/render.rs`: one frame of a `project.bin` to a PNG.

## Rules

- Mirror the TypeScript backend (`packages/player/src/webgpu`, `executor.ts`) so the same command list gives the same pixels. A difference from the browser is recorded in the test, not loosened.
- Each frame's data is written once, whole, before its encoder is made: every draw binds it at the offsets the core gave. Don't write a block mid-frame.
- Tests skip with a printed reason when there is no adapter; they never fail for lack of one.
- Videos are not decoded yet: a plan that draws one fails with `Error::VideoUnsupported`.

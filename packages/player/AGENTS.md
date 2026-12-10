# player

Draws the `ShaderProgram`s that core generates, and keeps project time (`Clock`, `Player`). It's what an exported component runs, so it never loads the core's WASM: `$core` is imported for types only (`import type`, enforced by `core-imports.test.ts` and lint). Anything the core computes at run time comes in through an interface: `FrameValuesSource` (`src/frame-values.ts`) evaluates a plan's frame program. The editor's `$runtime` supplies the WASM one; an export supplies the emitted TypeScript.

Plan walking, loops, slots, the texture pool and simulation state are backend-free.

The drawing goes through `Backend` (`src/backend.ts`): textures, compiled shaders, encoders, surfaces, readback and media uploads. Shared code only sees those interfaces and their types, with no WebGPU types. `src/webgpu/` is the WebGPU implementation and `src/webgl2/` the WebGL2 one. Editor-only features such as GPU timing live behind the same interfaces (`FrameTimer`).

Pure helpers the core also has (plan passes, mip weights, size resolution, video time, the Display P3 matrix, field names) are copied here so the player needs no WASM. `contract.ts` and `color.ts` must match the core; `$runtime`'s tests compare them.

No Svelte.

Core owns the program's WGSL and its uniform layout (`crates/shader-graph/src/codegen/program.rs`). This package only follows that layout, so don't duplicate its definitions here. The frame block also carries each read texture's mip level count (`ProgramTexture.levels`), written from the bound texture's `mipLevelCount` on every draw, since GLSL ES 3.00 can't query it.

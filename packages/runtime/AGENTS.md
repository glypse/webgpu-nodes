# runtime

Draws the `ShaderProgram`s that core generates, and keeps project time (`Clock`, `Player`). Plan walking, loops, slots, the texture pool and simulation state are backend-free.

The drawing goes through `Backend` (`src/backend.ts`): textures, compiled shaders, encoders, surfaces, readback and media uploads. Shared code only sees those interfaces and their types, with no WebGPU types. `src/webgpu/` is the WebGPU implementation; a WebGL2 one would sit beside it. Editor-only features such as GPU timing live behind the same interfaces (`FrameTimer`).

No Svelte.

Core owns the program's WGSL and its uniform layout (`crates/shader-graph/src/codegen/program.rs`). This package only follows that layout, so don't duplicate its definitions here. The frame block also carries each read texture's mip level count (`ProgramTexture.levels`), written from the bound texture's `mipLevelCount` on every draw, since GLSL ES 3.00 can't query it.

# runtime

Draws the `ShaderProgram`s that core generates, using WebGPU: `Renderer`, `CanvasTarget`, and pixel readback for exports. Also keeps project time (`Clock`, `Player`).

No Svelte.

Core owns the program's WGSL and its uniform layout (`crates/shader-graph/src/codegen/program.rs`). This package only follows that layout, so don't duplicate its definitions here.

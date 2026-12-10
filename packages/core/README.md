# $core

The headless half of webgpu-nodes: the graph model (documents, groups, repeat zones, type inference, undo history), the node library and the WGSL code generator. The rules live in the Rust crates under `crates/`, built to WebAssembly; this package is a thin TypeScript facade over that build, so it depends on no UI framework and any front end, or none, can drive it:

```ts
import { GraphModel } from "$core";

const graph = new GraphModel();
const loaded = graph.replaceProject(projectJson); // validates, like opening a saved project
if (!loaded.ok) console.error(loaded.error);

const plan = graph.renderPlan(); // the passes, shaders and uniforms that $runtime draws
```

Edits are commands sent through `GraphModel.apply`; each returns a patch that the model's mirror of the project applies. `undo` and `redo` walk the history.

[$editor](../editor/) is the Svelte front end built on it, and [$runtime](../runtime/) draws the render plan.

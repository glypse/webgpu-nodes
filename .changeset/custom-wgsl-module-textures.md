---
"$core": minor
"$editor": minor
---

Custom WGSL nodes can declare module-level code and read textures. A Module tab beside the body holds constants and helper functions. Each distinct module is emitted once per shader, however many nodes use it, and a module that declares workgroup memory is refused outside a compute zone, with the reason on the node. Two modules that declare the same name are refused on the later node rather than shadowing each other. A Texture input is read by its label as a `texture_2d<f32>`, sampled with `linear_clamp` or `nearest_clamp`, and an unlinked texture input still compiles. Group text takes the module before the body: `wgsl(tex = image) -> (color: vec4f) module """…""" """…"""`.

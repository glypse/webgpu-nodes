---
"$core": minor
"$editor": minor
---

Add a Custom Compute node: a WGSL compute kernel of your own. It reads textures and values that are the same for the whole frame, and writes textures of any size and format, one texel per invocation, with the workgroup, texels and domain settings of a compute zone. Its body is given `gid`, `lid`, `wid`, `lindex`, `texel` and `size`, and its Module tab can declare workgroup memory. Group text writes it as `compute @texels(1, 1) wgsl(tex = image) -> (@format(rgba32float) @size(scale(0.125, like = image)) mean: vec4f) """…"""`.

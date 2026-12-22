---
"$core": minor
"$editor": minor
---

Add a Custom Compute node: a WGSL compute kernel of your own. It reads textures, buffers and values that are the same for the whole frame, and writes textures of any size and format, one texel per invocation, and buffers of any length, with the workgroup, texels and domain settings of a compute zone. Its code reads and writes a buffer by its name, however WGSL allows: any element any number of times, with atomics and the values they return. Its body is given `gid`, `lid`, `wid`, `lindex`, `texel` and `size`, and its Module tab can declare workgroup memory. Group text writes it as `compute @texels(1, 1) wgsl(tex = image) -> (@format(rgba32float) @size(scale(0.125, like = image)) mean: vec4f) """…"""`, with buffer outputs as `@length(256) @mode(add) counts: buffer<u32>` and `@domain(px(w, h))` for a kernel of buffers only.

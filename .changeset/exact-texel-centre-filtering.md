---
"$core": patch
---

Linear sampling of 32-bit float textures is exact at a texel's centre. A weight within a 256th of a texel's edge snaps to that texel, as filtering hardware's fixed-point weights do, so a read at the same size as its texture no longer picks up a trace of the neighbouring texel. Visible with values in the hundreds of thousands, such as a Repeat Passes item's starting texture.

---
"$core": patch
---

Fractal Noise and Fractal Voronoi treat a negative Roughness or Lacunarity linked in as 0, their minimum, the same on the GPU and in previews, instead of drawing NaN.

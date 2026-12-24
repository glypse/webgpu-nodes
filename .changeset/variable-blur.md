---
"$core": minor
---

Variable Blur, a standard library group that blurs each pixel by the radius its own Radius value gives: a tilt shift, a blur map or a lens's depth, in one group. Radius is a fraction of the canvas' height, as in Gaussian Blur, and radii up to 1,024 pixels count; a larger one is clamped to that. For one small radius everywhere, Gaussian Blur is faster.

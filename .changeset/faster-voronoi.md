---
"$core": minor
---

Voronoi Texture and Fractal Voronoi draw faster, with the same picture to within a float's last digit: the loops over the neighbouring cells, and the Manhattan and Chebyshev bisector loops, are unrolled. At 1080p in 2D, a Voronoi Texture reading its distance, smooth distance and edge takes about a quarter of the time (1.1 ms to 0.26 ms), and in 3D its nearest distance about a sixth of it. The shader is larger, so its first compile takes up to about 90 ms longer. The 125-cell neighbourhoods of 3D Smooth F1 and Distance to Edge, and the 4D ones, stay loops, since an unrolled zone runs at most 64 iterations.

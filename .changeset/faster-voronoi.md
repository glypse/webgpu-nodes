---
"$core": minor
---

Voronoi Texture and Fractal Voronoi draw faster, with the same picture to within a float's last digit: the loops over the neighbouring cells, and the Manhattan and Chebyshev bisector loops, are unrolled. At 1080p in 2D, a Voronoi Texture reading its distance, smooth distance and edge takes about a quarter of the time (1.1 ms to 0.26 ms), and in 3D its nearest distance about a sixth of it. The 3D and 4D neighbourhoods of Smooth F1 and Distance to Edge, and the 4D ones of the nearest points, run as a loop over planes of 25 (or nine) unrolled cells, each plane moved by the new Plane Offset of Lattice Neighbor instead of dividing the cell's index: in 3D Smooth F1 takes a third of the time and Distance to Edge less than half, in 4D about a third. Distance to Edge draws both its rings with the new Voronoi Edge Ring helper. The shader is larger, so its first compile takes up to about 140 ms longer.

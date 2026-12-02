---
"$core": minor
"$editor": minor
---

Add a Fractal Voronoi texture under Texture, and Voronoi Texture, its single octave, under Texture › Helpers › Voronoi. They work in 1D to 4D, taken from what's linked to Vector (an f32 makes them 1D, a vec2f 2D, a vec3f 3D, a vec4f 4D; unlinked, Vector is the UV in 2D, and its type can be picked on the node), with Euclidean, Manhattan, Chebyshev or Minkowski distances, and give every feature at once: the closest point's distance, color, position and cell (with as many components as Vector), the second closest point's, smooth F1, the distance to the closest and second closest cells' edges, and the cell's n-sphere radius. Edges and radius are measured in the chosen metric: exactly for Euclidean, Manhattan and Chebyshev, and for Minkowski exactly on the edges but approximately away from them. Fractal Voronoi sums octaves (Detail, Roughness, Lacunarity, Normalize), stopping once the weight of all those left falls under 1/4096, so a low Roughness with a high Detail doesn't compute octaves that can't be seen; the count follows Roughness with no recompile.

Both are organised for reading and editing: their nodes sit in labelled frames with notes, values used far from where they're computed travel through named reroutes, and each frame has Group Input and Output nodes of its own. The groups they're built from are under Texture › Helpers, taking their dimensions from their vectors' type: Hash (PCG4D, on an integer of any width), Lattice Neighbor, Fractal Octave and Noise Coordinates, and, under Voronoi, Voronoi Point, Distance, Nearest Points, Bisector Distance (the distance to the edge between two points in any metric), Edges, Radius and Smooth F1.

New nodes for vectors of any width: Component Count gives how many components its input's type has, known while compiling, and the helpers Pad to vec4f, Component Sum and Max Component. Length and Distance also take scalars.

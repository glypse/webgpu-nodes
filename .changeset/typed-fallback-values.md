---
"$core": patch
---

An input that falls back (Aspect UV and Fit UV's coordinates, Noise Coordinates' vector, Sample Texture's uv, a Compute Output's position) is given a value by a link only, and a constant written for one in group text, imports, `graph_edit` or `wgn` (`aspect_uv(vec2f(0.5, 0.5))`, `name.uv = vec2f(0.5, 0.5)`) now becomes a Declare linked to it, where before it was stored and ignored. Writing the same socket again updates or replaces that Declare. The `setInputValue` and `updateNodeData` commands refuse a value for such an input and say to link a node such as a Declare. The CPU evaluator and the frame values read the same rule as the shader, so an unlinked fallback input in a group no longer reads a zero there.

---
"$core": minor
"$editor": minor
---

Add a Block Motion group finding each block's motion with a compute zone, like a video encoder's motion vectors: a search at a quarter of the size, refined at full size, and an optional median of neighbouring blocks. Motion is found to under a pixel. Its Block Match group is one level of that search, where the fit under a pixel can be turned off.

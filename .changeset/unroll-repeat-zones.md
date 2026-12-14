---
"$core": minor
"$editor": minor
---

A repeat zone can be unrolled with its Unroll setting: its body is emitted once per iteration, in order, with the iteration as a constant, so an Index Switch on the iteration picks its case and no loop runs. It needs a count fixed when compiling, an unlinked count or one from a compiled group input, and runs at most 64 iterations; otherwise the zone stays a loop and the editor warns.

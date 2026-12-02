---
"$runtime": patch
"$editor": patch
---

The node graph stays smooth while the preview plays, however heavy the graph is: the preview draws no faster than the GPU finishes its frames, rather than queueing work the whole window then waits behind, so a heavy preview only lowers its own frame rate.

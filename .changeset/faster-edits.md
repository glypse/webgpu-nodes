---
"$core": patch
"$editor": patch
---

Editing values no longer regenerates the shader, and other edits regenerate it several times faster. Moving, resizing and selecting nodes and links, scrubbing values, and putting nodes in or out of frames no longer recompute the graph's analyses, so the editor stays smooth in large graphs.

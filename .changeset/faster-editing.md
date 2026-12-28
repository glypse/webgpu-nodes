---
"$editor": patch
"$core": patch
---

Editing large graphs is much quicker, and so is opening them.

- Every edit costs what it changes rather than the size of the project: adding, removing and linking nodes, scrubbing values, dragging many nodes, panning and zooming, and undo.
- An edit that changes the shader makes again only the passes it reaches, inside groups too, and an edit that changes nothing in the shader no longer makes it again.
- The editor starts sooner. The first download is about 30% smaller, and the automatic layout and the printer of exported components load when they are first needed.
- Projects open faster, and hold only the standard library groups they use.
- Arranging a large graph and checking text in the Code pane are faster.

A group's input default and a type variable's types also take effect in the preview at once, where the earlier shader could stay drawn, and the code of a shader no longer depends on the order its links were made in.

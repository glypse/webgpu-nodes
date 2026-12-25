---
"$editor": patch
"$core": patch
---

Editing large graphs is quicker: dragging many nodes, scrubbing values and ending a pan or zoom do less work, and a change that rebuilds the shader is drawn in the graph before the shader is built. Projects open faster, and the editor starts sooner: the core's WebAssembly is requested as the page arrives, the standard library reaches the page once rather than twice, and a project file is read once rather than three times. A standard library group is read when it is first opened or used, not all at once when a project loads. A loading shell covers the page until the editor is up, in the editor's colours. The Code pane checks a text faster, as it doesn't copy or check the standard library again. The first download is about 30% smaller (brotli): the automatic layout and the printer of exported components load in modules of their own, fetched when the browser is idle or when first used. Scrubbing a value no longer reruns the link and pass analyses (a tick on a 3,500-node project went from 9.1 to 1.2 ms), every edit skips looking for library groups unless it could add one, and the automatic layout builds its graph about a third faster.

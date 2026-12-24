---
"$core": minor
"$editor": minor
---

Export a project as a web component, from a dialog: a Custom Element, or a component for Svelte 5, React 19, Vue 3.5, Angular 22, Solid 2 or Preact 11, in TypeScript or JavaScript (Angular: TypeScript), with its exposed inputs as properties. The dialog names the framework version each component targets and the versions it's tested with, and reports what the chosen renderers can't run and video files whose container the player can't read (it reads MP4, QuickTime, WebM and Matroska).

A component imports the player's npm package or carries the player with it, as one self-contained file that linters and type checkers skip, with its own type declarations. Either way it brings only the chosen renderers, video decoding only when the project plays a video, and the one player binary the project needs, and works in a Vite site's dev server and build with no configuration. The project file holds only the shader code the chosen renderers run, with short names, and is compressed. Its only uniforms are the project's inputs, the props an element writes; every other value is compiled into the shaders, so a project with many values exports much smaller and loads faster. An element's `renderer` can be changed while it draws. Each asset of the project is named by its own module URL in the element, so a bundler sees the file and emits it or inlines it, and a file a bundler inlines as a `data:` URL loads under a strict Content Security Policy. A page's CSP must allow `'wasm-unsafe-eval'` in `script-src`, as the player compiles WebAssembly.

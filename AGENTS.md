# webgpu-nodes

A web-based node editor for WGSL fragment shaders. The project is pre-alpha: breaking changes are fine, and backwards compatibility is not a goal.

## Stack

- Bun: package manager, runtime, formatter
- Rust for the core (`packages/core/crates`), compiled to WebAssembly.
- TypeScript everywhere else, strict typing. No `any`, no raw JavaScript.
- Nx: monorepo orchestration
- Svelte with SvelteKit
- Tauri: planned desktop app, not yet implemented
- Our own WebGPU runtime

## Packages

Each package has its own `/AGENTS.md`, refer to it.

- `packages/core` (`$core`): headless graph model, node library, standard library, WGSL codegen.
- `packages/player` (`$player`): WebGPU and WebGL2 rendering and project time, without the core's WASM, so exported components can use it.
- `packages/runtime` (`$runtime`): the editor's runtime: `$player` with the core's WASM frame evaluator, and the GPU fixture harness.
- `packages/editor` (`$editor`): Svelte / SvelteFlow front end.
- `packages/theme` (`$theme`): shared UI components and tokens.
- `packages/zed`: a Zed extension for group text (its README has the install steps). It isn't a workspace package.

## Working here

- Graph edits and rules belong in `core`, so every front end and the tests behave the same.
- Changesets (`.changeset/*.md`) cover every user-facing change: features, behaviour, UI. Skip internal-only changes such as refactors, internal APIs, tests and tooling.
- A changeset describes its change as the release will ship it, one entry per change. When work extends, fixes or reworks something whose changeset is still in `.changeset/` (not yet released), edit that changeset instead of adding one, and describe the result, not the step ("now", "no longer", "fixed"). Add a new changeset only for a change to something already released.
- No migration code for old saved projects or JSON. Change the schema; saved files are recreated.
- Before finishing a feature, run check and lint on the packages you changed, through Nx:

    ```bash
    bun run format && bun nx run-many --projects=editor,web --targets=check,lint,test
    ```

    Prefer `nx run-many` over per-package commands; it runs in parallel and uses the cache. Don't skip the cache.

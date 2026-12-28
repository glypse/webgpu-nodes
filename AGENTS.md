# webgpu-nodes

A web-based node editor for WGSL fragment shaders. The project is pre-alpha: breaking changes are fine, and backwards compatibility is not a goal.

## Stack

- Bun: package manager, runtime, formatter
- Rust for the core (`packages/core/crates`), compiled to WebAssembly.
- TypeScript everywhere else, strict typing. No `any`, no raw JavaScript.
- Nx: monorepo orchestration
- Svelte with SvelteKit
- Tauri: planned desktop app. A throwaway spike exists (`apps/desktop-spike`), the app doesn't.
- Our own WebGPU runtime

## Packages

A package with an `AGENTS.md` has notes of its own: refer to it.

- `packages/core` (`$core`): headless graph model, node library, standard library, WGSL codegen.
- `packages/player` (`$player`): WebGPU and WebGL2 rendering and project time, without the core's WASM, so exported components can use it.
- `packages/runtime` (`$runtime`): the editor's runtime: `$player` with the core's WASM frame evaluator, and the GPU fixture harness.
- `packages/editor` (`$editor`): Svelte / SvelteFlow front end.
- `packages/theme` (`$theme`): shared UI components and tokens.
- `packages/groups` (`@webgpu-nodes/groups`): group text from the command line (`wgn`) and as a library (its README).
- `packages/export-checks` (`$export-checks`): checks the component exports with each framework's own compiler.
- `packages/zed` (`$zed`): a Zed extension for group text (its README has the install steps).

## Working here

- Graph edits and rules belong in `core`, so every front end and the tests behave the same.
- Changesets (`.changeset/*.md`) cover every user-facing change: features, behaviour, UI. Skip internal-only changes such as refactors, internal APIs, tests and tooling.
- A changeset describes its change as the release will ship it, one entry per change. When work extends, fixes or reworks something whose changeset is still in `.changeset/` (not yet released), edit that changeset instead of adding one, and describe the result, not the step ("now", "no longer", "fixed"). Add a new changeset only for a change to something already released.
- No migration code for old saved projects or JSON. Change the schema; saved files are recreated.
- Before finishing a feature, run every gate once, through Nx:

    ```bash
    bun run format && bun nx run-many --targets=check,lint,test
    ```

    See "Building and testing" for what to run while you work.

- Every `.ts` file is type checked and linted: a new one belongs to a `tsconfig.json` and an ESLint run that a project's `check` and `lint` cover. Files at the root and in `tools/` belong to the `workspace` project.

## Building and testing

Nx caches every check, lint, build and test, and shares the results between everyone working in this checkout. A result is reused until something it depends on changes, so running all the gates costs only what changed.

- **While editing**, run only what covers the edit, directly:
    - Rust unit tests: `cargo nextest run -p <crate> --lib <filter>`.
    - Rust integration tests: `cargo nextest run --workspace --test it <file>::<test>`: a crate's integration tests are one program, `tests/it/main.rs`, with a module for each file (`frame_allocations` and `block_alloc` keep programs of their own, for their allocators: `--test frame_allocations`). Not `-p` here: it picks other features for shared dependencies and compiles them again.
    - A TypeScript test: `bun test --conditions=webgpu-nodes-source <file>` in its package.
    - One UI test file: `bun nx run web:ui-test-<file>`.
- **To finish**, run the gates through Nx once. Don't run a whole suite with `cargo` or `bun` first: Nx can't reuse that run and repeats it.
- When a gate fails, fix it and run the same Nx command again. What passed is read from the cache.
- Don't pass `--skip-nx-cache` or reset Nx. If a cached result looks wrong, an input is missing: add it.
- Build the app with `bun nx run web:build`, not `vite build`: a production build reads the other packages' `dist`, which Nx rebuilds when their sources changed.
- Use the default target folders. A `CARGO_TARGET_DIR` of your own compiles everything from nothing.
- `WARNING: test times: ...` at the end of a run means a test holds up everyone's runs, CI's too: a long one that doesn't start first, or one too long to share out. Fix it in the change that caused it, as the warning says: add the test to the `priority = 100` list in `packages/core/.config/nextest.toml`, or split it.
- When a change is meant to alter recorded results (WGSL goldens, plans, traces, frame values, query answers, printed text), `bun nx run core:update-recordings` records them all again and writes only the files that differ. Read the diff: each change in it needs a reason.
- `bun nx run web:ui-test` runs every UI test file, each cached. Run it when the editor, the runtime or an export changed.
- The GPU fixtures (`/gpu-tests` in the browser, `gpu_fixtures` natively) print "reused" for a fixture whose pass an earlier run stored under the same key: nothing it depends on has changed, so it isn't drawn again. `GPU_TESTS_ALL=1` draws every fixture; the passes are still stored. While working on one, `GPU_TESTS_ONLY=<parts of names, comma separated>` draws only those, natively and in the browser: seconds, where the whole native suite takes minutes.

A crate's `test-rust` target comes from its `Cargo.toml` (`tools/nx-plugin.ts`). Nx knows the crate's files and the crates it depends on. A test that reads any other file needs that file under `[package.metadata.nx] inputs`, or a change to it won't rerun the test. The same goes for a TypeScript test and the `inputs` of its target.

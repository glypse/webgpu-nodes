# Thank you for being interested in contributing to webgpu-nodes!

## Workflow

We follow the standard fork-based workflow:

1. **Fork** this repository to your GitHub account.
2. **Clone** your fork locally.
3. **Create a new branch** for your change:
   `git checkout -b your-feature-name`
4. **Commit and push** your changes to your branch.
5. **Open a pull request** from your branch to the `main` branch of this repository.

### Stacked PRs

If you want to submit stacked PRs, we recommend [GitButler](https://gitbutler.com/).

In this case, make sure you have both `origin` and `upstream` remotes set up; this is easiest done by cloning the repo through GitButler from the very start. If you already have features on your fork of the repo that you want to push upstream, add upstream as a remote.

When setting up your project in GitButler, set your target branch to `upstream/main` and the remote to create branches to to `origin`.

### PRs guidance

Please keep your pull requests focused to feature or issue. Focused smaller changes are easier to review and faster to merge.

## Preparing

This is a monorepo, meaning the repo holds multiple packages. It requires the use of [Bun](https://bun.com/). You can [install Bun natively](https://bun.com/docs/installation), but we recommand installing it with a package manager.

The core is Rust compiled to WebAssembly, so building it also needs:

- [Rust](https://rustup.rs/) with the WebAssembly target: `rustup target add wasm32-unknown-unknown`.
- The `wasm-bindgen` CLI at the version `packages/core/crates/wasm/Cargo.toml` pins: `cargo install wasm-bindgen-cli --version <that version>`.
- `wasm-opt` from [Binaryen](https://github.com/WebAssembly/binaryen) (`brew install binaryen`, `dnf install binaryen`): the player's build needs it, and it makes the core's `.wasm` smaller.
- [cargo-nextest](https://nexte.st/), which `core:test` runs the Rust tests with: `cargo install --locked cargo-nextest`.
- To regenerate the video GPU fixture (`packages/runtime/scripts/gpu-fixtures.ts`), ffmpeg with libvpx: Homebrew's `ffmpeg-full` on macOS, otherwise the `ffmpeg` on the `PATH`.

macOS (Apple silicon) and Linux (x86-64) are supported. On Linux the UI tests also need Xvfb and a Vulkan driver, see [UI tests on Linux](#ui-tests-on-linux).

`bun` commands run in the project's root directory will run on all sub-projects. You can checkout the code and install the dependencies with:

```sh
git clone https://github.com/glypse/webgpu-nodes.git
cd cli
bun i
```

## Testing

`bun nx run-many --targets=check,lint,test` runs the TypeScript and Rust checks: `core:test` also runs `cargo test --workspace`, and `core:lint` also runs `cargo fmt --check` and clippy. The core's WebAssembly is built first. The Rust tests validate generated shaders with [naga](https://github.com/gfx-rs/wgpu/tree/trunk/naga).

### Bugs

Write the failing test first (a UI, Rust or facade test), confirm it fails for the reported reason, then fix the bug.

### UI tests

`bun nx run web:ui-test` runs `apps/web/ui-tests` on `Bun.WebView` (Chrome backend) against `vite preview`, using the pinned Chrome for Testing that `apps/web/ui-tests/chromium.ts` downloads into `~/.cache/webgpu-nodes/chromium/`. Scratch scripts get the browser from `ensureChromiumLauncher()`, which adds the platform's flags; don't point `BUN_CHROME_PATH` at your own browser. WebKit can't run the editor (`device-pixel-content-box`).

`gpu-fixtures.ui.ts` runs the `/gpu-tests` page (every GPU fixture and node table, on WebGPU and WebGL 2) and reports each row as a test. `GPU_TESTS_ONLY=<part of a name>` narrows it, like the page's `?only=`.

What the browser draws with depends on the platform:

- **macOS**: headless, on the GPU through Metal, for both WebGL 2 and WebGPU. The launcher drops the `--disable-gpu` that Bun passes and adds `--use-angle=metal --enable-unsafe-webgpu`.
- **Linux**: the GPU, through Vulkan, for both WebGL 2 and WebGPU. See below.

Browser quirks that look like flaky tests:

- A fresh browser reloads the first http page it loads, about 1.5 s in. The harness takes that reload on a throwaway page first.
- CDP key events don't run editing commands, so Cmd+A doesn't select text. Call `.select()` instead.
- The default scene already has Sin nodes, so count relative to before, and find a new node by its id.

When a test fails, reproduce the flow in a real browser first to tell app bugs from headless quirks.

#### UI tests on Linux

Chrome runs headed, on an Xvfb display the launcher starts for it and that ends with it, so no window shows. Headless Chrome on Linux has a WebGPU adapter, but it never composites a WebGPU canvas, so a copy of one (`drawImage`, `toDataURL`) reads back blank. The launcher drops the `--headless` and `--disable-gpu` that Bun passes and adds `--ozone-platform=x11 --enable-features=Vulkan --use-angle=vulkan --disable-vulkan-surface`; without the last flag, WebGPU gets no adapter.

This needs:

- Xvfb: `dnf install xorg-x11-server-Xvfb`, or `apt install xvfb`.
- A Vulkan driver for the GPU: `vulkaninfo --summary` (from `vulkan-tools`) should list it. In a container (distrobox, toolbox), the GPU's devices (`/dev/dri`, and `/dev/nvidia*` for NVIDIA) and the host's driver libraries have to be shared with it. distrobox shares `/dev` by default, and `--nvidia` adds the NVIDIA libraries.

A headed browser differs from a headless one, and the harness evens it out (`absorbFirstReload` in `harness.ts`): it grows the window by its toolbar, so the page gets the size the view asked for, and makes every page act focused. Animations run in real time, so wait for a closing menu to be gone before clicking what it covered. Even headed, Chrome on Linux copies a WebGPU canvas blank once its frame has been presented, so read a WebGPU canvas in an animation frame, right after the draw (see `CENTRE` in `element.ui.ts`).

### Layout builds

`stdlib:build` and `scene:build` wait for the editor page at `?stdlib-layout=` to POST a result. The page must be in a visible browser tab: a background tab stalls `requestAnimationFrame` and the layout never finishes. A normal run takes about 10 minutes; if nothing arrives by then, look for the `/result` POST in the network log instead of waiting longer.

## Performance

This is a web app, not a website: runtime speed matters far more than bundle or WASM size. Don't trade speed for size (no `opt-level` `z`/`s`, no compressed embeds that cost parse time), and add a dependency whenever it is useful or reduces the code we own.

Measure before fixing, and compare before/after numbers from the real page, timed from the action's own keypress. Numbers from a browser are misleading unless:

- The tab is visible. A hidden tab drops `requestAnimationFrame` to about 1 Hz when nothing changes, which looks like an app stall.
- The window is a real size (for example 1920x1200). A small canvas hides a project that saturates the GPU at full size.
- GPU queue latency is measured, not just main-thread time: use `queue.onSubmittedWorkDone()` and `PerformanceObserver({type: 'event'})` input-to-paint durations from real input.

## Releases

Before a release run every gate across all projects (`bun nx run-many --all`, including build, plus `cargo test` and clippy) and note what is unverified.

## Generating changelogs

Here is the command to generate a change set:

```sh
# from root of project
bun changeset

# select package
# choose the level of change (patch, minor, major)
# write a summary like:
#   feat(mdsvex): enable .svx .md extensions by default
#   fix(vitest): add browser testing to vitest config
#   chore(cli): update addons dependencies
```

- Do not edit `**/*/CHANGELOG.md` manually.

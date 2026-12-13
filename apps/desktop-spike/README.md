# desktop-spike

A throwaway Tauri v2 spike: the web UI and a wgpu preview of an export's `project.bin`
(drawn by `packages/core/crates/player-wgpu`) in one window, in three composition modes.
It answers how the two should share a window. It is not part of the editor, and Nx and the
root `bun run dev` / `bun run build` skip it (the root workspace excludes `apps/desktop-spike`).

The spike depends on `packages/core/crates/player-wgpu`, `player-core`, `player-plan`,
`frame-ir` and `graph-math` by path. Those crates are on the `dev` branch; build from a tree
that has them.

## Modes

Pick one with the toolbar buttons (the app restarts in that mode) or `--mode a|b|c`.

- **A, one surface.** The main window's content view is the wgpu surface. The web view is
  transparent (`transparent: true`, `macOSPrivateApi`), and the page paints everything except
  the pane, which is a transparent hole. The frame is drawn at pane size, then blitted into the
  pane's viewport. Pointer events in the hole go to the page, which forwards them to Rust.
- **B, child view.** macOS only. A child `NSView` (`PaneView`, a subclass that forwards mouse
  events) is added above the web view, with its own `CAMetalLayer` from wgpu, and framed to the
  pane from the DOM rectangle. The web view stays opaque. Input in the pane goes to the child
  view, which forwards it. Windows (child HWND) and Linux (subsurface or GTK overlay) return an
  error from `native.rs` instead of drawing.
- **C, two windows.** The web window and a separate `renderer` window with no web view. The
  pane is a placeholder. No pointer forwarding.

The overlay (sidebar) shows the native frame interval p50 and p95, the sync lag between the DOM
pane rectangle and the rectangle the native side drew with (time, and frames behind), the pixel
error between them over the last 15 s, the device pixel ratio, the surface format and the colour
space of the Metal layer.

Sync numbers are measured on this machine's clock at the page and the native side. They do not
include the compositor's own latency between the web view and the native layer. Judge that by
eye, with the checklist below.

## Run it

Common: install Rust (stable, `rustup`), then in this directory:

    bun install
    bun run dev        # tauri dev
    bun run build      # tauri build: .app and .dmg on macOS

Build output lands in `src-tauri`'s target directory; the spike's Cargo workspace is its own
(`src-tauri/Cargo.toml` has `[workspace]`), so `packages/core`'s workspace is untouched.

### macOS (Apple Silicon or Intel)

- Xcode Command Line Tools (`xcode-select --install`), Rust, Bun.
- `tauri.conf.json` sets `macOSPrivateApi`, which mode A needs for a transparent window. Issue
  tauri-apps/tauri#13415 reports transparency going white in a `tauri build` DMG while
  `tauri dev` is fine. Check that in the built app.

### Windows 11

- Visual Studio Build Tools with the "Desktop development with C++" workload, Rust with the MSVC
  toolchain, Bun. WebView2 is in Windows 11.
- Mode B is not implemented: it needs a child HWND over the pane.

### Linux (GNOME and KDE, Wayland and X11)

- Tauri v2 prerequisites for your distro (WebKitGTK 4.1 and GTK 3 development packages). On
  Debian or Ubuntu: `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev
build-essential libssl-dev patchelf`. Check the current list at v2.tauri.app.
- Mode B is not implemented on Linux. The web view's own subsurface and `build_as_child` (X11
  only in wry) rule out the simple route; a GTK overlay or subsurface is still to do.
- If the window is blank or flickers on NVIDIA, try:

      WEBKIT_DISABLE_DMABUF_RENDERER=1 bun run dev
      WEBKIT_DISABLE_COMPOSITING_MODE=1 bun run dev     # if still blank
      __NV_DISABLE_EXPLICIT_SYNC=1 bun run dev          # NVIDIA on Wayland

    These come from Tauri's Linux graphics notes (v2.tauri.app/develop/debug/linux-graphics).

## Checklist for the owner

Fill in for each platform and mode. Run the app, then drag the splitter and resize the window.
Note "lag" for any visible gap or trailing, and the overlay numbers when you have them.

| Platform            | Mode | Shows | Transparency right | Splitter drag sync | Window resize sync | Input in pane | HiDPI 100/150/200% | Frame pacing (p50/p95) | Colour (sRGB / P3) | Broken |
| ------------------- | ---- | ----- | ------------------ | ------------------ | ------------------ | ------------- | ------------------ | ---------------------- | ------------------ | ------ |
| macOS dev           | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS dev           | B    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS dev           | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS .app/.dmg     | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS .app/.dmg     | B    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS .app/.dmg     | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Windows 11          | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Windows 11          | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux GNOME Wayland | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux GNOME Wayland | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE Wayland   | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE Wayland   | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE X11       | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE X11       | C    |       |                    |                    |                    |               |                    |                        |                    |        |

Also record: GPU and driver, the overlay's surface format and layer colour space, and any env
vars you needed.

## Diagnostics (env vars)

- `SPIKE_LOG=1`: prints a line to stderr every 2 s with native frame p50/p95, the surface format,
  alpha mode and the layer's colour space. Renderer errors always print.
- `SPIKE_SNAPSHOT_DIR=<dir>`: every 4 s writes the frame the surface is about to present to
  `<dir>/mode-<a|b|c>.png` (read back from the GPU). This checks what the preview draws without
  screen capture.

## Mac results (Apple Silicon, this machine)

Measured with `tauri dev` and the debug binary run directly (`--mode a|b|c`), `SPIKE_LOG=1`.

- All three modes start, with no renderer errors. Frame interval p50 is 16.6 to 16.7 ms and p95
  16.9 to 21 ms, which is 60 Hz with occasional long frames while other work ran.
- Surface format `Bgra8UnormSrgb` in all modes. Mode A uses `PostMultiplied` alpha; B and C use
  `Opaque`. The Metal layer's colour space is `kCGColorSpaceSRGB` (the CAMetalLayer default; the
  spike doesn't set P3).
- wgpu 28 attaches its `CAMetalLayer` as a sublayer of the content view's layer
  (`NSViewBackingLayer`), not as the view's own layer. Reading the colour space therefore has to
  search sublayers. Calling `colorspace` on the backing layer raises an Objective-C exception,
  which aborts the process (Rust cannot catch foreign exceptions).
- Mode A snapshot (`SPIKE_SNAPSHOT_DIR`): the pane area holds the project's colour and the rest
  of the surface is alpha 0, as intended.
- Not verified on this Mac: the window's visible result (transparency through the web view, sync
  during splitter drag, HiDPI, the `.dmg`). Screen capture (`screencapture`) failed with "could not
  create image from display", so this session has no Screen Recording permission. Look at the
  windows yourself and fill in the checklist.
- `tauri build` (`.app` and `.dmg`): see the report for the result of the run.

## Known gaps

- Mode B input: pointer events from the child view are counted (`pointer events` in the overlay),
  but the page doesn't receive them.
- Mode C has no pointer forwarding; the renderer window is a plain Tauri window.
- Lag numbers are measured in the page and the native side. They don't include the compositor.
- `tauri-winres` needs `llvm-rc` to cross-check the Windows target from macOS, so the Windows
  build is unchecked here.

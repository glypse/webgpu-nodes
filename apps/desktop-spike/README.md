# desktop-spike

A throwaway Tauri v2 spike: the web UI and a wgpu preview of an export's `project.bin`
(drawn by `packages/core/crates/player-wgpu`) in one window, in three composition modes.
It answers how the two should share a window. It is not part of the editor, and Nx and the
root `bun run dev` / `bun run build` skip it (the root workspace excludes `apps/desktop-spike`).

The spike depends on `packages/core/crates/player-wgpu`, `player-core`, `player-plan`,
`frame-ir` and `graph-math` by path, and on wgpu 31 to match them.

## Modes

Pick one with the toolbar buttons (the app restarts in that mode) or `--mode a|b|c`.

- **A, one surface.** The main window's content view is the wgpu surface, sized to the content
  view. The web view is transparent (`transparent: true`, `macOSPrivateApi`), and the page paints
  everything except the pane, which is a transparent hole (the page's own background is cleared
  in this mode). The frame is drawn at pane size, then blitted into the pane's viewport. Pointer
  events in the hole go to the page, which forwards them to Rust.
- **B, child view.** A child placed over the pane draws the preview with its own surface. The web
  view stays opaque. Per platform:
    - macOS: a child `NSView` (`PaneView`, forwards mouse events) added above the web view, framed
      to the pane through the web view's own frame.
    - Windows: a `WS_CHILD` window of the main window, positioned in device pixels above the
      WebView2 child.
    - Linux X11: an X11 child window of the main window's X window, mapped above WebKitGTK.
    - Linux Wayland: a `wl_subsurface` of the toplevel surface, placed above the web view.
- **C, two windows.** The web window and a separate `renderer` window with no web view. The
  pane is a placeholder. No pointer forwarding.

The overlay (sidebar) shows the native frame interval p50 and p95, the sync lag between the DOM
pane rectangle and the rectangle the native side drew with (time, and frames behind), the pixel
error between them over the last 15 s, the surface size in pixels, the device pixel ratio, the
surface format and the colour space of the Metal layer.

Sync numbers are measured on this machine's clock at the page and the native side. They do not
include the compositor's own latency between the web view and the native layer. Judge that by
eye, with the checklist below.

## Animated asset

`assets/project.bin` is a 60 fps animated project (a moving disc, rings and stripes driven by the
`time` node, no assets). It was exported from `GraphModel.exportProject` in `packages/core` with
a small graph: a `custom-wgsl` node fed by `uv` and `time`, into `frag-output`. The graph source
is not kept in the repo; re-export it from any project with a `time` node to replace it.

## Build and run

Common: install Rust (stable, `rustup`) and Bun, then in this directory:

    bun install
    bun run dev                                  # tauri dev (frontend on localhost:1420)
    bun run tauri build --bundles app            # release .app (no DMG; see below)

Build output lands in `CARGO_TARGET_DIR` if set, else `src-tauri/target`. The spike's Cargo
workspace is its own (`src-tauri/Cargo.toml` has `[workspace]`).

Run a built app with its mode: `open -n <path>.app --args --mode a` (or `b`, `c`). On Windows
and Linux run the executable with `--mode a|b|c`.

### macOS (Apple Silicon or Intel)

- Xcode Command Line Tools (`xcode-select --install`), Rust, Bun.
- `macOSPrivateApi` is set for mode A's transparent window. tauri-apps/tauri#13415 reports
  transparency going white in a `tauri build` DMG while `tauri dev` is fine.
- The DMG step runs a Finder AppleScript, which times out in some environments. `--bundles app`
  builds the `.app` only.

### Windows 11

- Visual Studio Build Tools with the "Desktop development with C++" workload, Rust with the MSVC
  toolchain, Bun. WebView2 is in Windows 11.
- Mode B uses `windows-sys` for the child window. Mode A is not supported on Windows: the
  WebView2 child covers the main window, so the surface under it is hidden.
- Compile check from macOS: `cargo check --target x86_64-pc-windows-msvc` needs `llvm-rc` on
  `PATH` (tauri-winres calls it). Homebrew's `llvm` provides it.

### Linux (GNOME and KDE, Wayland and X11)

- Tauri v2 prerequisites for your distro (WebKitGTK 4.1 and GTK 3 development packages). On
  Debian or Ubuntu: `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev
build-essential libssl-dev patchelf`. Check the current list at v2.tauri.app.
- Mode B works on X11 and on Wayland. Under Wayland it needs no `GDK_BACKEND`; the preview is a
  `wl_subsurface` of the window's toplevel surface, with wgpu's swapchain on that subsurface and
  not on the toplevel. Mode A and C use subsurfaces too on Wayland.
- X11 resizing: a child (modes B, and C's renderer) is two X windows, a clip sized to the drawn
  size and a surface window inside it sized to a 256 px bucket, like Wayland's crop. Only bucket
  changes reconfigure the swapchain (XFCE window sweep: 45 configures/s before, 3 in total after;
  no configure over 16 ms). Mode A on X11 can't work: it would draw on the main X window, the one
  WebKitGTK paints the page into, and WebKitGTK draws into that window itself, not into a child, so
  a child window can't sit under the page. The spike refuses it: the overlay's error row says
  "mode A isn't supported on X11" and nothing is rendered. Before that, the surface was sized from
  the page's viewport, which trailed the window by 2-4 px while the window was swept, and each
  Suboptimal frame reconfigured the swapchain (about 45 configures/s in a 100 s GNOME Xwayland
  sweep, with 103 configures over 16 ms). Mode A on Wayland is unchanged.
- Measured on headless desktops: XFCE (X11) and GNOME 51 at scale 1 and 2 (`SPIKE_SWEEP=pane`),
  KDE Xwayland (`GDK_BACKEND=x11`, paced at 16.7 ms p50). Mode C on GNOME at scale 2 leaves the
  renderer window behind the main window, so the preview is not visible there.
- HiDPI on Linux: WebKitGTK and winit report an integer scale, so the page's `devicePixelRatio`
  reads 2 at any fractional scale. On Wayland the swapchain now uses the compositor's preferred
  fractional scale (`wp_fractional_scale_v1`, 120ths, bound from the staging protocols and sent to
  the render thread per subsurface), so surface px = points x scale. The page DPR is the fallback
  until the event arrives, and without the protocol. The overlay's "surface scale" row and the
  sweep line show the scale in use. Measured headless (surface px, before = points x 2):
  GNOME 1.25 (Mutter rejects 1.5 and 1.6667 at 2560x1600): A 1600x1025 (viewport 1280x820),
  C 1200x750 (renderer content 960x600), B 394-820 x 954 (pane 763 pt tall). KDE 1.5: A 1920x1230
  (was 2560x1640), B 581x1145 for a 390x763 pt pane, C 1440x900 (was 1920x1200). Scale 1 and 2
  were not re-run after this change (unverified).
  Mode B at GNOME 1.25 (pane sweep) shows frame p95 about 33 ms against 17 ms for A and C; not
  investigated, and whether scale 1 shows it too is unverified.
- Setting a headless scale: GNOME: `gnome/set-scale.sh SCALE` (run through `env.sh`; Mutter
  DisplayConfig ApplyMonitorsConfig, method 1, serial re-read). KDE: `kscreen-doctor
output.1.scale.1.5` through `kde/env.sh`; `SCALE=1.5 kde/start.sh` only sets KWin's `--scale`,
  which the clients don't see. Revert with scale 1.
- GNOME at 1.6667, mode B, pane sweep: px error max 217 (p95 8) in one run, during a sweep frame
  with a 33 ms configure. Not conclusive; no snap-to-points change was made.

### Results (headless; "checked" = a screenshot or overlay run this session, "earlier" = a

previous session, numbers not repeated)

| Desktop                    | A                             | B                               | C                                             | Decorations    | Sweep p95 (ms)                               |
| -------------------------- | ----------------------------- | ------------------------------- | --------------------------------------------- | -------------- | -------------------------------------------- |
| GNOME 51 Wayland (scale 1) | works, checked (screenshot)   | earlier                         | earlier                                       | GTK header bar | A pane 17.0 (checked)                        |
| GNOME 51 Xwayland          | refused, checked (error row)  | earlier                         | earlier                                       | GTK header bar | A window sweep p95 8.7-13.1 (before refusal) |
| KDE 6.8 Wayland (scale 1)  | earlier                       | earlier                         | earlier                                       | Breeze         | not re-measured                              |
| KDE 6.8 Xwayland           | earlier                       | earlier                         | earlier                                       | Breeze         | not re-measured                              |
| XFCE 4.20 X11              | refused, checked (error row)  | earlier, 3 configures           | earlier                                       | xfwm4          | B/C window sweep, earlier                    |
| KDE 6.8 Wayland, scale 1.5 | works (swapchain 2x), checked | aligned, checked (px err max 4) | checked (renderer 960x600, surface 1920x1200) | Breeze         | A pane 17.0, checked                         |
| GNOME 51 Wayland, 1.6667   | works, checked                | px error max 217 in one run     | not checked                                   | GTK header bar | A pane 16.9, checked                         |

None of this was on real hardware. Only Wayland mode A at scale 1 was compared visually against the
expected output; the other rows are overlay numbers or the earlier session's notes.

- If the window is blank or flickers on NVIDIA, try:

      WEBKIT_DISABLE_DMABUF_RENDERER=1 bun run dev
      WEBKIT_DISABLE_COMPOSITING_MODE=1 bun run dev     # if still blank
      __NV_DISABLE_EXPLICIT_SYNC=1 bun run dev          # NVIDIA on Wayland

    These come from Tauri's Linux graphics notes (v2.tauri.app/develop/debug/linux-graphics).

- Wayland connection: GDK's own `wl_display` is wrapped with `wayland-backend`'s
  `Backend::from_foreign_display` (no second connection). The registry and the spike's objects
  use their own event queue, so GDK's events still go to GDK. `wp_viewporter` maps the
  swapchain's device pixels to the subsurface's size in points.
- Wayland page inset: the web view's origin is measured in the toplevel surface (its translation
  inside the GTK window, plus half the difference between the GDK surface and the content
  allocation, which is the client-side-decoration shadow). It is reported in the page-inset row.
  Sign and size have only been read from the overlay, not checked on screen.
- Mode C on Wayland: the renderer's subsurface covers its content area only (below the header
  bar, inside the shadow). GTK's layout is measured on each size allocation and the subsurface is
  re-placed, and the swapchain is sized to it, so the title bar and its controls stay usable.
  Checked on a headless GNOME 51 desktop (rest and corner-drag resize), not on the user's display.
- `WEBKIT_DISABLE_DMABUF_RENDERER=1` is set in `main()` only for X11 runs (`GDK_BACKEND` starts with
  `x11`, or `WAYLAND_DISPLAY` is unset or empty), and only when the variable is not already set. WebKitGTK's
  DMA-BUF renderer fails on NVIDIA X11 ("Failed to create GBM buffer"), which left the windows blank or grey.
  Set unconditionally it hid mode A's page on Wayland (the desktop showed through), so Wayland runs leave it
  alone. Mode A on GNOME Wayland renders with the variable unset (checked).
- A `DISPLAY` that names a dead X server makes NVIDIA's Vulkan instance creation hang in wgpu, so
  the preview thread never starts. Unset it (or point it at a live server) when testing Wayland.

## Checklist for the owner

Fill in for each platform and mode. Run the app, then drag the splitter and resize the window.
Note "lag" for any visible gap or trailing, and the overlay numbers when you have them.

| Platform            | Mode | Shows | Transparency right | Splitter drag sync | Window resize sync | Input in pane | HiDPI 100/150/200% | Frame pacing (p50/p95) | Colour (sRGB / P3) | Broken |
| ------------------- | ---- | ----- | ------------------ | ------------------ | ------------------ | ------------- | ------------------ | ---------------------- | ------------------ | ------ |
| macOS dev           | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS dev           | B    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS dev           | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS .app          | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS .app          | B    |       |                    |                    |                    |               |                    |                        |                    |        |
| macOS .app          | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Windows 11          | B    |       |                    |                    |                    |               |                    |                        |                    |        |
| Windows 11          | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux GNOME Wayland | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux GNOME Wayland | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE Wayland   | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE Wayland   | C    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE X11       | A    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE X11       | B    |       |                    |                    |                    |               |                    |                        |                    |        |
| Linux KDE X11       | C    |       |                    |                    |                    |               |                    |                        |                    |        |

Expected: GNOME and KDE Wayland mode B shows the error in the overlay (no Wayland child). Mode A on
Windows and Linux is not expected to work. Also record: GPU and driver, the overlay's surface
format and layer colour space, and any env vars you needed.

## Diagnostics (env vars)

- `SPIKE_SWEEP=pane|window`: a scripted resize test that needs no input. `pane` moves the splitter
  from the page, through the same width code as a drag, between about 25% and 70% of the window.
  `window` resizes the main window from Rust (the renderer window in mode C), between 1000x700 and
  1500x1000 logical. Both use a 6 s cycle. Every second a `[sweep]` line goes to stderr: native frame
  p50/p95/max over the last second, frames in it, slow configures (a configure of 16 ms or more, since
  the last line and in total), the surface and pane sizes, and the window sizes.

- `SPIKE_LOG=1`: prints a line to stderr every 2 s with native frame p50/p95, the surface format,
  alpha mode and the layer's colour space, and at start the macOS content and web view geometry.
  Renderer errors print once per change.
- `SPIKE_SNAPSHOT_DIR=<dir>`: every 4 s writes the frame the surface is about to present to
  `<dir>/mode-<a|b|c>.png` (read back from the GPU). This checks what the preview draws without
  screen capture. With `open`, pass it as `open -n --env SPIKE_SNAPSHOT_DIR=<dir> <app> --args --mode a`.

## Mac results (Apple Silicon, this machine)

Owner's checks on the built `.app` and this machine's runs are listed separately.

- Owner, built `.app`: mode A shows no white window (tauri#13415 not reproduced).
- Owner, mode B: follows splitter drags with p50 sync lag 1.3 ms and 0 frames behind.
- Owner, offset (A and B): the native drawing sat 32 pt too high, the height of the title bar. The
  window has a full-size content view, so the web view's frame starts under the title bar, but
  the page's layout viewport starts 32 pt below that. The DOM-to-native mapping assumed the page
  started at the web view's top. Fixed on macOS: the page's top inset is the web view's height
  minus `window.innerHeight` (the page is the web view's height less the title bar), and the pane
  is placed from there. The overlay and `SPIKE_LOG` show it as "page top inset" (32 pt here).
  Pending an on-screen check of B.
- Owner, mode A: the preview disappeared after a splitter drag. Cause: the page's own background
  (`html, body` and `#pane-host`) was painted over the hole. The hole is now transparent in mode
  A. Owner confirmed on screen that A survives drags and animates.
- Colours in A and C looked washed out. Cause: the surface was `Bgra8UnormSrgb`, which encodes on
  write, while the player's present pass already applies the sRGB encode. Encoding twice lightens
  the image. The spike now picks a non-sRGB surface format (`Bgra8Unorm`), so the encode happens
  once. Mode A and C snapshots now show the source's darker colours.
- Overlay "surface (px) 0 x 0": fixed; the surface size is reported from the configure.
- The overlay's px error compares rectangles in page coordinates, so it cannot see a fault like
  the title-bar offset. The page-inset row is the check for that class of error. A true on-screen
  check needs screen capture, which this session lacks.
- Mode C works.
- Surface format `Bgra8Unorm` (see the colour note above). Mode A's alpha mode is `PreMultiplied`:
  this Metal surface offered no `PostMultiplied`. The Metal layer's colour space is `kCGColorSpaceSRGB`. wgpu attaches its `CAMetalLayer` as a sublayer of the content
  view's layer, so the colour-space probe searches sublayers. Calling `colorspace` on the backing
  layer raises an Objective-C exception, which aborts the process.
- Snapshot of mode A with the animated project: the pane shows the moving disc and rings, with
  the source's colours (see the colour note above).
- wgpu 31 API changes are applied: `CurrentSurfaceTexture`, `queue.present`,
  `SurfaceConfiguration::color_space`, `default_queue`, and `get_mapped_range` returning `Result`.
- `tauri build` `.app`: built and launched with `--mode a`, `--mode b` and `--mode c`, each
  rendering snapshots. The DMG step is not run (Finder AppleScript).

## Verified and compile-checked

- macOS: `cargo check`, `cargo clippy --all-targets` (no warnings), the release `.app` run in all
  three modes with snapshots.
- Windows: `cargo check --target x86_64-pc-windows-msvc` passes (with `llvm-rc` on `PATH`). Not run.
  Like Linux, Windows assumes the page starts at the parent's origin (`page_inset` returns 0); not checked on hardware.
- Linux: not compiled (the GTK pkg-config libraries are needed for the Linux target). Not run.

## Known gaps

- Mode B input: pointer events from the mac child view are counted (`pointer events` in the
  overlay), but the page doesn't receive them. Windows and Linux children don't forward input.
- Mode C has no pointer forwarding; the renderer window is a plain Tauri window.
- Lag numbers are measured in the page and the native side. They don't include the compositor.
- Wayland: the subsurface follows the pane through the toplevel's commit, which the spike makes
  after each placement, so a drag can lag the web view by a frame. Only a screen check can judge
  that.
- Windows and Linux mode B assume no page inset; check the overlay's page inset row on each.

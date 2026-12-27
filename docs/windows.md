# First run on Windows

The project has never run on Windows. This is the order to try things in, about 25 minutes of your time plus compiling (the first Rust build takes longer than the rest together: start it and read ahead). Stop at the first step that fails and send back what step 8 lists. Every step says what it should print.

Use PowerShell, in a short path (`C:\src\wgn`): Windows stops at 260 characters in a path, and cargo's build folders are deep.

## 1. Install

- Git for Windows. Then `git config --global core.longpaths true`. The repository's `.gitattributes` makes every text file LF, so leave `core.autocrlf` as it is.
- Bun 1.5.0 or newer (`winget install Oven-sh.Bun`). `bun --version` prints the version.
- Visual Studio Build Tools with the "Desktop development with C++" workload. Some dependencies (`aws-lc-sys`, `stacker`, `psm`) compile C: without it the Rust build stops with `link.exe` or `cl.exe` not found. If a build error names NASM or CMake, install that one too (`winget install NASM.NASM`).
- Rust through rustup (`winget install Rustlang.Rustup`, the MSVC toolchain). The repository pins the version in `packages/core/rust-toolchain.toml` and rustup installs it on first use, with the WebAssembly target.
- Chrome needs no install: the UI tests download their own pinned Chrome for Testing into `%USERPROFILE%\.cache\webgpu-nodes\chromium`.
- Optional, for the group text grammar tests in `packages/zed`: a C compiler is already there from the Build Tools.
- Optional, for one GPU fixture that encodes a video: `ffmpeg` with libvpx on the `PATH`.

Open a new PowerShell after installing, so the `PATH` is current.

## 2. Get the code

```powershell
git clone <the repository> C:\src\wgn
cd C:\src\wgn
bun install
```

It should end with a count of installed packages and no error. `bun install` also runs `husky`, which sets the git hooks.

## 3. The two Rust tools the build needs

```powershell
cd packages\core
rustc -V
cargo install wasm-bindgen-cli --version 0.2.130 --locked
cargo install cargo-nextest --locked
```

`rustc -V` prints `rustc 1.100.1`. The wasm-bindgen CLI must match the crate in `packages/core/Cargo.lock` exactly (if the install or the build says it doesn't match: `Select-String -Path Cargo.lock -Pattern '^name = "wasm-bindgen"$' -Context 0,1` prints the version it needs). Each install takes a few minutes.

Then `wasm-opt` from Binaryen, the same release as CI (`version_134.a`): download `binaryen-version_134.a-x86_64-windows.tar.gz` from <https://github.com/WebAssembly/binaryen/releases/tag/version_134.a>, unpack it (`tar -xzf` works in PowerShell) and put its `bin` folder on the `PATH`. `wasm-opt --version` prints `wasm-opt version 134`. A different version builds, but the player's size budget may then fail.

## 4. Scripts that need no compiler

From the repository root:

```powershell
bun tools/os-version.ts
bun nx run workspace:check
```

The first prints one line starting `Microsoft Windows [Version`. The second ends with `Successfully ran target check`.

## 5. The WebAssembly builds

```powershell
bun nx run core:build-wasm
bun nx run core:build-player-wasm
```

Each ends with a list of `.wasm` files and sizes, and a `Successfully ran target` line. This is the first thing that compiles C: if it fails on `cl.exe`, `link.exe` or NASM, step 1 is incomplete.

## 6. The tests

In this order, each cheaper than the next:

```powershell
cd packages\core
cargo nextest run -p group-text-lsp --lib
cargo nextest run -p group-text --test it workspace::
cd ..\..
bun nx run player:test
bun nx run export-checks:test
bun nx run core:test
```

Each prints a count of tests passed and none failed. `core:test` runs every Rust test and takes the longest. Where a test fails, the file name and the first lines of the failure are what to send.

## 7. The editor and the browser tests

```powershell
bun nx run web:build
bun nx run web:ui-test-startup
$env:GPU_TESTS_ONLY = "blend-constant"
bun nx run web:ui-test-gpu-fixtures-webgpu
bun nx run web:ui-test-gpu-fixtures-webgl2
Remove-Item Env:GPU_TESTS_ONLY
```

The first Chrome run downloads about 150 MB. `ui-test-startup` should pass, which shows the preview server and Chrome both start. The two GPU fixture runs should pass for `blend-constant`: if WebGPU or WebGL 2 reports no adapter, the Chrome flags for Windows (`apps/web/ui-tests/chromium.ts`, the `win32-x64` entry) are the likely cause, and the browser's own `chrome://gpu` page (open the Chrome from the folder above) shows what it found.

The native GPU fixtures (wgpu on your RTX 3070, through Vulkan or Direct3D 12):

```powershell
cd packages\core
cargo nextest run --workspace --test it gpu_fixtures::
```

If everything above passes, run the whole round once, in a log:

```powershell
cd C:\src\wgn
bun run format
bun nx run-many --targets=check,lint,test --output-style=static *> windows-gates.log
bun nx run web:ui-test
```

## 8. What to send back if a step fails

- The step number and the command.
- The last 40 lines of its output, or the log file.
- `bun --version`, `rustc -V`, `cargo -V`, `cmd /c ver`, and the GPU and driver version (Task Manager, Performance, GPU).
- For a browser step: whether `%USERPROFILE%\.cache\webgpu-nodes\chromium` holds a `chrome` folder, and what `chrome://gpu` says for "WebGPU" and "WebGL2".
- Anything left running afterwards: a `chrome.exe` or `bun.exe` you didn't start.

## What is a guess

Not run on Windows, so each can fail without anything else being wrong:

- The Chrome launcher: a batch file (`launch-chrome.cmd`) passes the flags on but keeps the `--disable-gpu` Bun adds, which on Linux has to be dropped for WebGPU to work. If the GPU fixtures find no adapter, that is the first suspect.
- `startPreview` ends the preview server's whole tree with `taskkill`. If a `bun.exe` or `node.exe` stays behind after a UI test, send that back.
- `vite` and Svelte on Bun are not known to differ here, but nothing has run them on Windows.
- The Rust code compiles for `x86_64-pc-windows-gnu` (checked from Linux, with the C compiler stubbed). It was not linked or run.
- `cargo nextest` and the Nx `test-rust` targets quote their arguments for `cmd`; the `runtime` inputs call `rustc`, `wasm-opt` and `wasm-bindgen`, which must be on the `PATH` of the shell Nx starts.

## Optional: the desktop spike

Last, and only if you have time. The spike (`apps/desktop-spike`) is a Tauri window with a native wgpu preview; `apps/desktop-spike/README.md` has the full notes. On Windows 11:

```powershell
cd apps\desktop-spike
bun install
bun run dev
```

WebView2 is already in Windows 11. The first build compiles Tauri and wgpu and takes several minutes. Run the window in mode B and mode C (`--mode b`, `--mode c`; the toolbar buttons restart it in that mode). Mode A is not expected to work on Windows.

For each of B and C, fill in the "Windows 11" row of the checklist table in the README's "Checklist for the owner": does it show, splitter drag and window resize sync, input in the pane, 100, 150 and 200% scaling, the frame pacing numbers in the overlay, and anything broken. Also write down the GPU and driver, the overlay's surface format, and any environment variable you needed. Send back the filled-in rows.

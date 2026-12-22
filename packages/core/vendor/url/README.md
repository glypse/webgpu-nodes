# url (vendored, patched)

This is `url` 2.5.9 with one change, in `src/lib.rs`: a `from_file_path` for `wasm32` that always returns `Err(())`.

Why: `oxc_linter` calls `Url::from_file_path` in its config builder, and the `url` crate only provides that function for OS targets. Without the change the linter does not build for `wasm32-unknown-unknown` (the code tools' WebAssembly). The only call is the linter's JavaScript plugin loader, which the browser never runs. No crate in the workspace depends on `oxc_linter`, so the patch can be dropped.

Patched in `packages/core/Cargo.toml` under `[patch.crates-io]`. Drop this directory and the patch once upstream `url` or `oxc_linter` builds for wasm32 without it.

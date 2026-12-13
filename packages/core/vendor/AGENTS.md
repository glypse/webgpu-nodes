# Vendored crates

- `url`: url 2.5.9 with one wasm32 change in `src/lib.rs` (`from_file_path` returns `Err` there). The Oxc linter calls it in its JavaScript plugin loader, which the browser never runs, and the crate does not build for wasm32 otherwise. Patched in `packages/core/Cargo.toml`.

# Group text for Zed

A Zed extension for group text (`.wgn`). It starts `wgn-lsp`, the language server in
`packages/core/crates/group-text-lsp`, which gives diagnostics, hover, go to definition,
references, rename, completion, the outline and semantic tokens.

## Parts

- `src/lib.rs`, `Cargo.toml`: the Rust extension. It starts `wgn-lsp` from the PATH and builds for `wasm32-wasip2`.
- `extension.toml`, `languages/group-text/`: the manifest, language config and queries Zed reads (data formats, not code).
- `grammar/grammar.ts`: the tree-sitter grammar, typed TypeScript. `scripts/build-grammar.ts` compiles it to `grammar/grammar.js` (ignored by git) and runs `tree-sitter generate` into `grammar/src/`.
- `grammar/src/` is generated: the parser (`parser.c`), its headers and the JSON metadata. It's committed and marked generated in `.gitattributes`, and `bun nx run zed:check` fails when it is out of date with `grammar.ts`.
- `test/corpus.test.ts`: every standard library group and group-text fixture parses with no ERROR or MISSING node.

Commands, from the repository root:

```sh
bun nx run zed:build   # compile grammar.ts and regenerate grammar/src
bun nx run zed:check   # fail if grammar/src is stale; typecheck
bun nx run zed:test    # the corpus parses
```

## Installing

Zed requires a tree-sitter grammar for every language, even when the language server's semantic tokens do the highlighting, and builds it from the generated `grammar/src/parser.c`. `extension.toml` points at this repository's `packages/zed/grammar`; its `rev` must be a commit that holds the current grammar.

1. Build the language server and put it on the PATH: `cargo build --release -p group-text-lsp` in `packages/core`, then link `target/release/wgn-lsp` into a folder on the PATH.
2. In `extension.toml`, set `rev` to a commit with the current grammar. For a local install, also set `repository` to `file://` followed by this checkout's absolute path.
3. In Zed, run "zed: install dev extension" and pick `packages/zed`. Zed needs the wasi-sdk to build the grammar and downloads it on its own.
4. Optional: `"languages": { "Group Text": { "semantic_tokens": "full" } }` in Zed's settings colours names as the editor's Code pane does, from the language server.

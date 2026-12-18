# Group text for Zed

A Zed extension for group text (`.wgn`). It starts `wgn-lsp`, the language server in
`packages/core/crates/group-text-lsp`, which gives diagnostics, hover, go to definition,
references, rename, completion, the outline and semantic tokens.

## Parts

- `src/lib.rs`, `Cargo.toml`: the Rust extension, which finds and starts `wgn-lsp`. Zed builds it for `wasm32-wasip2`.
- `scripts/dev-grammar.ts`: gives a dev install the working tree's grammar.
- `extension.toml`, `languages/group-text/`: the manifest, language config and queries Zed reads (data formats, not code).
- `grammar/grammar.ts`: the tree-sitter grammar, typed TypeScript. `scripts/build-grammar.ts` compiles it to `grammar/grammar.js` (ignored by git) and runs `tree-sitter generate` into `grammar/src/`.
- `grammar/src/` is generated: the parser (`parser.c`), its headers and the JSON metadata. It's committed and marked generated in `.gitattributes`, and `bun nx run zed:check` fails when it is out of date with `grammar.ts`.
- `test/corpus.test.ts`: every standard library group and group-text fixture parses with no ERROR or MISSING node.

Commands, from the repository root:

```sh
bun nx run zed:build   # compile grammar.ts and regenerate grammar/src
bun nx run zed:check   # fail if grammar/src is stale; typecheck
bun nx run zed:test    # the corpus parses
bun nx run zed:dev     # regenerate the grammar and hand it to a dev install
```

## Installing

1. Run `bun nx run zed:dev`.
2. In Zed, run "zed: install dev extension" and pick `packages/zed`. Zed builds the extension and the grammar, and downloads the wasi-sdk it needs for the grammar.

With this repository open, the extension builds `wgn-lsp` from source with `cargo` whenever Zed starts it; the first build takes a few minutes. In other projects it runs the `wgn-lsp` on the PATH, which `cargo install --path crates/group-text-lsp` in `packages/core` installs.

To pick up changes, click "Rebuild" on the extension in Zed's extensions page (after `zed:dev` if the grammar changed). For a change to the server alone, restart the language server.

Optional, in Zed's settings: `"languages": { "Group Text": { "semantic_tokens": "full" } }` colours names as the editor's Code pane does, from the language server.

### Why the grammar needs a step

Zed requires a tree-sitter grammar for every language, even when semantic tokens do the highlighting, and only builds one from a git commit: `extension.toml` names this repository's `main`. `zed:dev` puts a small git repository holding the working tree's grammar where Zed would clone that one, so an install works with unpushed changes.

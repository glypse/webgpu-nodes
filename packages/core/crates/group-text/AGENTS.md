# group-text

The group text language: lexer, hand-written recursive-descent parser (for error messages we control), lowering to `GroupBuilder`, edits and the analysis the editor and the language server read. The language is specified in `docs/group-text.md`; agents read its short form, `mcp-server/SKILL.md`. It runs natively in the MCP server and in the core's WASM.

## Layout

- `src/lexer.rs`, `src/parser/`: tokens and the AST (`ast.rs`). `parse_recovering` keeps going after a statement's error, so every error is reported at once.
- `src/lower/`: resolves the AST against the node registry and lowers it to `GroupBuilder` calls, so the language and the builder reject the same things. Node ids follow the order expressions are evaluated.
- `src/edit/`: `graph_edit` statements applied to a document or group as one batch.
- `src/analysis/`: diagnostics (accepted spellings are notes with a quick fix), semantic tokens, hover, definition, references, rename and outline for one text. `Analysis::analyze` checks a group file, `analyze_in_project` a document or group block against a model.
- `src/workspace.rs`: a project's files analysed together; a group defined in one is called, hovered, renamed and found from the others.
- `src/complete.rs`: completions.
- The printer is in `shader-graph` (`graph/group_text.rs`). The language server, `wgn-lsp`, is `../group-text-lsp`; the WASM calls of the Code pane are `../wasm/src/group_text_analysis.rs`.

## Rules

- Positions are scalar-value columns in the core and UTF-16 at the transports (`analysis/position.rs`).
- A spelling is accepted only as a note naming the canonical one; the printer writes the canonical spelling only. Add one to `tests/it/accepted_spellings.rs`.

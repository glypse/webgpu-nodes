# @webgpu-nodes/groups

Write node groups for [webgpu-nodes](https://github.com/glypse/webgpu-nodes) in group text, build them into `.wggroups` bundles that the editor imports, print groups back as group text, and check or render projects from the command line with `wgn`. It runs on Node 22 or later, and on Bun, with no Rust toolchain.

## Install

```bash
npm install @webgpu-nodes/groups
# or
bun add @webgpu-nodes/groups
```

## Commands

```bash
wgn groups build <files.wgn…> -o <out.wggroups>   # build the groups the files define
wgn groups print <ref> [-p <project>]             # print a group as group text
wgn check <files.wgn…|project|.wgnodes|.wggroups> [--json]
wgn render <project> -o <out.png> [--size WxH] [--time seconds]
```

- `groups build` builds each file in command order. A group may call a standard library group, a group of the same file before it, or a group of a file before it on the command line, so list a file after the files it calls. Every error in every file is printed as `file:line:column code: message; fix`, and the command exits 1 without writing anything. A spelling the language accepts with a note prints as a `warning`, and the build still succeeds.
- `check` prints each problem the core finds, one per line, or as a JSON list with `--json`. Group text files are built first (in the same order rules as `groups build`), and a `.wggroups` bundle or a project is opened as the editor opens it. It exits 1 when there is an error; warnings don't fail it.
- `groups print` prints a group as group text. A standard library group needs no project (its ref is in the library listing); a group of a project needs `-p`.
- `render` draws one frame through `webgpu-nodes-mcp`, the native renderer. It finds the binary through `WGN_MCP`, then `PATH`. Without one it prints how to build it and exits 2. Prebuilt binaries aren't packaged yet, so build it from a checkout of the repository for now: `cargo build --release -p mcp-server` in `packages/core`, then set `WGN_MCP=<checkout>/packages/core/target/release/webgpu-nodes-mcp`.

Exit codes: 0 ok, 1 errors found, 2 bad usage or a missing renderer.

## Example

`my-component-sum.wgn`:

```
@category(vector)
group my-component-sum "Component Sum" {
  type T = vec3f | f32
  in vector: T "Vector"
  out sum: f32 "Sum" = match width(vector) { 1 => vector, 2 | 3 | 4 => dot(vector, 1) }
}
```

```bash
wgn groups build my-component-sum.wgn -o my.wggroups
wgn check my.wggroups
```

Import `my.wggroups` in the editor, or into a project with the `groups_import` tool of the MCP server.

## Library

The package root exports:

- `buildGroups(text, earlier?)`: builds a group text file into `{ ok: true, entries, notes }` or `{ ok: false, errors, notes }`. `earlier` are the entries of the files built before it, which the text may call. Nothing is built when there is an error.
- `printGroup(ref, groups?)`: a group as group text. `groups` are the entries the group may depend on.
- `groupsBundle(entries)`: the bytes of a `.wggroups` file. `groupsFile(entries)` is its JSON shape.
- The types `GroupEntry`, `GroupsFile`, `GroupTextBuild` and `GroupTextDiagnostic`.

The core's WebAssembly binary ships in `wasm/`, beside `dist/`, and loads from there.

## Notes

- The package is pre-alpha like the rest of the project, and its API can change.

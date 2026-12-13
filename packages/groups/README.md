# @webgpu-nodes/groups

Define node groups for [webgpu-nodes](https://github.com/glypse/webgpu-nodes) in TypeScript, build them into `.groups` bundles that the editor imports, and check or render projects from the command line with `wgn`. It runs on Node 22 or later, and on Bun, with no Rust toolchain.

## Install

```bash
npm install @webgpu-nodes/groups
# or
bun add @webgpu-nodes/groups
```

## Commands

```bash
wgn groups build <files…> -o <out.groups>   # build the groups the files export
wgn groups ts <ref> [-p <project>]          # print a group as TypeScript
wgn check <files…|project|.wgnodes|.groups> [--json]
wgn render <project> -o <out.png> [--size WxH] [--time seconds]
```

- `groups build` imports each file (TypeScript is stripped on the way in) and collects every `defineGroup` result it exports, as its default export or as a named export. A file that fails prints `file:line:` and the builder call that failed, and the command exits 1 without writing anything.
- `check` prints each problem the core finds, one per line, or as a JSON list with `--json`. Source files are built into groups first, and a `.groups` bundle or a project is opened as the editor opens it. It exits 1 when there is an error; warnings don't fail it.
- `groups ts` prints the builder code for a group. A standard library group needs no project (its ref is in the library listing); a group of a project needs `-p`.
- `render` draws one frame through `webgpu-nodes-mcp`, the native renderer. It finds the binary through `WGN_MCP`, then `PATH`. Without one it prints how to build it and exits 2. Prebuilt binaries aren't packaged yet, so build it from a checkout of the repository for now: `CARGO_TARGET_DIR=<dir> cargo build --release -p mcp-server` in `packages/core`, then set `WGN_MCP=<dir>/release/webgpu-nodes-mcp`.

Exit codes: 0 ok, 1 errors found, 2 bad usage or a missing renderer.

## Example

`my-component-sum.ts`:

```ts
import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "my-component-sum", label: "Component Sum", category: "vector" },
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f, types.f32]);
		const vector = g.input("vector", { type: t, label: "Vector" });
		const dot = g.op("dot", vector, 1);
		g.output("sum", g.widthSwitch(vector, [vector, dot, dot, dot]), {
			type: types.f32,
			label: "Sum",
		});
	},
);
```

```bash
wgn groups build my-component-sum.ts -o my.groups
wgn check my.groups
```

Import `my.groups` in the editor, or into a project with the `groups_import` tool of the MCP server.

## Library

The package root exports the group builder: `defineGroup`, `types`, `libraryGroup` (a standard library group to call), `groupsFile` (the bundle's JSON shape), `GroupBuilder`, `GroupDefinitionError`, and their types. `groupsBundle(groups)` returns the bytes of a `.groups` file. The core's WebAssembly binary ships in `wasm/`, beside `dist/`, and loads from there.

## Notes

- The file that a group's builder error names is the file where `defineGroup` is called; the line is that call's line. The builder records a failing call and reports it when the group is finished, so the call's own line isn't in the stack.
- The package is pre-alpha like the rest of the project, and its API can change.

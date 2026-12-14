---
name: webgpu-nodes
description: Open, search, edit, render and save webgpu-nodes projects (.wgnodes bundles or project JSON) through the webgpu-nodes-mcp server.
---

# Working on a webgpu-nodes project

The server holds one open project. Tools:

| Tool                                                                           | Use                                                                                                                                  |
| ------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `project_open` `{path}`                                                        | Open a `.wgnodes` bundle or project JSON.                                                                                            |
| `project_info`                                                                 | File, settings, documents, groups, assets, history.                                                                                  |
| `catalog_search` `{query, limit?}`                                             | Find nodes and groups; each line gives key, type and sockets.                                                                        |
| `graph_read` `{document?, group?, format?, offset?, limit?}`                   | A document as group text (default). `format: "json"` gives nodes and links, paged.                                                   |
| `graph_apply` `{commands, dry_run?}`                                           | Edit commands, in order, one undo step, all or nothing; returns the refs it made.                                                    |
| `graph_edit` `{text, group?, dry_run?}`                                        | Edit statements written as group text, applied to the document (or to the group at `group`) as one batch. See "Editing with text".   |
| `undo` / `redo`                                                                | Step the edit history.                                                                                                               |
| `render` `{time, width, height, document?}`                                    | One frame as a PNG (needs a GPU adapter).                                                                                            |
| `diagnostics` `{document?}`                                                    | A JSON list of every problem: `severity`, `code`, `message`, `path`, and the `nodeId`, `edgeId`, `socket` or `renderer` it is about. |
| `run_script` `{source, dry_run?}`                                              | Run a TypeScript script that defines groups and applies commands, as one undo step (see Scripting).                                  |
| `project_save` `{path?}`                                                       | Save over the file, or to `path`. `.wgnodes` saves a bundle; other paths save JSON.                                                  |
| `export_component` `{out_dir, name, framework?, mode?, renderers?, language?}` | Write the project as a custom element into a folder: `project.bin`, the element, a framework wrapper, assets, `manifest.json`.       |
| `groups_list` `{path?}`                                                        | The open project's groups (ids, labels, node counts, nested groups), or a `.groups` file's when `path` is given.                     |
| `groups_export` `{groups, path}`                                               | Write the named groups, with the groups they nest and their assets, to a `.groups` bundle.                                           |
| `groups_import` `{path}`                                                       | Import a `.groups` bundle's groups into the open project, as one undo step.                                                          |
| `live_status`                                                                  | The editor bridge: port, the pairing code to give the user, and whether an editor is attached.                                       |
| `live_attach_wait` `{timeout_s?}`                                              | Wait (up to 60 s by default, 300 at most) for the editor to connect with the pairing code.                                           |
| `live_detach`                                                                  | Disconnect the editor; the server goes back to headless with no project open.                                                        |

`document` on `graph_read`, `render` and `diagnostics` names another project file to read for that call only; nothing is saved.

## Live editing

When the user has the editor open, it can connect to this server. Then the project tools work on the editor's project instead of a file: each edit appears in the editor and lands in its undo history, so the user can undo it.

1. Call `live_status`. It shows the pairing code.
2. Ask the user to open the editor and enter that code when it asks for the pairing code.
3. Call `live_attach_wait`, then carry on. Use `project_info` or `graph_read` first: the project may have changed since you last read it, and the editor says so in the next result.

While attached, `project_open`, `export_component`, `groups_export`, `groups_import` and `groups_list` without `path` are refused: call `live_detach` first. `document` reads and `render` with `document` still read files on disk. If the editor disconnects, the server is headless again with no project open; the next result says so, and `project_open` opens a file.

## Workflow

1. `project_open`, then `project_info` to see the documents and assets.
2. `catalog_search` for the node you need; keep its `type` and socket ids.
3. `graph_read` to find node ids and the links already there.
4. `graph_apply` with `dry_run: true` for a new batch, then again without it.
5. `render` to look at the result, then `diagnostics` if it is wrong. Each diagnostic's `code` is stable, and `error`s break the project while `warning`s limit it.
6. `project_save` when the user wants it kept.

## Reading a graph

`graph_read` answers in group text by default, the notation groups are written in. Each node is a `let` named by its `name` or, when it has none, by a handle: `_` and two or three letters. A node read by one other node is written inline in its reader's expression, up to three levels deep. Sinks such as `frag_output(...)` are calls. Defaults are left out; links and changed values are written:

```
frag_output(time().seconds + f32(0))
```

A group's own text is written before the document, as its definition. Pass `group` as a group's node id to read that group's text (`groupAsText`). A group output with no value is written `out x: T` and is unlinked; giving it a value (`out x: T = …`) links it.

Use `format: "json"` when you need exact sockets and ids, with paging.

## Editing with text

`graph_edit` takes statements in the same language, and compiles them against the document as it is now. Read first, then edit by handle: the handles `graph_read` shows (`_qr`) name existing nodes, and a node's `name` works too.

- `let name = expr` adds a node, or replaces the node `name` names. A name that isn't a handle names the new node. A replacement of the same type keeps the node's id and its inputs' links; of another type it takes over the outgoing links its sockets still have, and reports the ones it can't keep as dropped.
- Inline sub-expressions match existing nodes by type, settings and links, so the parts you don't change keep their ids and values. A changed literal updates its node in place.
- `delete name`, `rename name to new`, and `name.socket = expr` (a link, or a literal that replaces the links into it).
- A sink call, such as `frag_output(color = x)`, sets the document's existing sink of that type, or adds one.
- `group id { … }` replaces a user group's definition. Instances keep the links whose sockets still exist, and the answer lists the ones dropped.
- Not yet in edits: frames, zones (repeat, passes, simulate, compute), and interface changes outside a `group` block.

The answer lists what was added, changed, removed and dropped, by name or handle, and any notes on accepted spellings. An error is one line per problem, `line:col code: what; fix`, and nothing is applied. `dry_run: true` reports the change without keeping it.

Example. `graph_read` shows the document as

```
frag_output(vec4f(0.2, 0.4, 0.6, 1))
```

where `_qr` is the Declare that builds the colour (a handle from the read). Set its green channel by handle:

```
graph_edit {"text": "_qr.y = 0.5"}
```

answers `changed: _qr`, and the next `graph_read` shows `frag_output(vec4f(0.2, 0.5, 0.6, 1))`.

## Scripting

`run_script` runs TypeScript in a sandbox (QuickJS, types stripped on the way in). Its only import is the group facade, `@webgpu-nodes/groups`, the same API as the `@webgpu-nodes/groups` package, so a script also runs in Bun. Every `defineGroup` result is imported into the open project, and `apply(commands)` (a global, server only) queues Command JSON after them. The groups and the commands form one batch: one undo step, all or nothing. `dry_run` runs and checks the script and changes nothing.

Limits: no files, no network, no other imports, 5 seconds, 64 MiB. `console.log` output comes back in the reply.

```ts
import { defineGroup, types } from "@webgpu-nodes/groups";

const pass = defineGroup({ id: "my-pass", label: "My Pass", category: "color" }, (g) => {
	const color = g.input("color", { type: types.vec4f, label: "Color" });
	g.output("color", color, { type: types.vec4f, label: "Color" });
});

// A group's id in the project is `pass.entry.id` ("my-pass@<hash>"); instances use its menu key.
apply([
	{
		ref: "pass",
		kind: "addMenuEntry",
		args: { entry: { key: `group:${pass.entry.id}` }, position: { x: 150, y: 0 } },
	},
	{
		kind: "connect",
		args: {
			connection: {
				source: "c",
				sourceHandle: "value",
				target: { ref: "pass" },
				targetHandle: "color",
			},
		},
	},
	{
		kind: "connect",
		args: {
			connection: {
				source: { ref: "pass" },
				sourceHandle: "color",
				target: "out",
				targetHandle: "color",
			},
		},
	},
]);
```

A builder mistake (a wrong socket type, an unknown op) fails the script and names the call and its line. Commands inside `apply` use the same shapes and refs as `graph_apply`.

## Components and groups

`export_component` writes what the editor's export writes, for `npm` mode (the element imports the player from its package). `name` is the tag, such as `my-shader`: the element is `my-shader.ts`, its class `MyShader`. `framework` adds a wrapper (`svelte`, `react`, `vue`, `angular`, `solid`, `preact`). `mode: "inline"` is refused: it needs the player bundle the editor builds. The folder gets `project.bin`, the element and wrapper, `assets/<file>` for each image, and `manifest.json` listing the files and assets. The result lists each file written.

Groups travel as `.groups` bundles. `groups_list` shows the ids to use. `groups_export` writes the named groups plus the groups they nest, with the images they read. `groups_import` brings a bundle's groups in as one undo step; it reports missing dependencies, and leaves out any asset whose file doesn't match its hash. A group whose id is already taken with different contents comes in as a copy. Standard library groups are never exported; they're already in `catalog_search`.

## Commands

Each command is `{"kind": "<camelCase name>", "args": {...}}`, with the fields of the editor's command. Node ids for new nodes are returned in `results`.

Add a node, then link it to the output (examples; ids come from `graph_read` and the `results` of earlier calls):

```json
{
	"commands": [
		{ "kind": "addNode", "args": { "nodeType": "declare", "position": { "x": 0, "y": 200 } } },
		{
			"kind": "connect",
			"args": {
				"connection": {
					"source": "c",
					"sourceHandle": "value",
					"target": "out",
					"targetHandle": "color"
				}
			}
		}
	]
}
```

Read a node's inputs first; `catalog_search` lists each socket's id and type, so a connection's handles are the socket ids it prints.

## Refs

A command that creates something can name it with `"ref"`, and any later command in the same `graph_apply` can refer to it as `{"ref": "<name>"}` wherever it takes an id, including a connection's `source` and `target`. The names are returned in `refs`, so this builds and wires a group in one call and one undo step:

```json
{
	"commands": [
		{
			"ref": "noise",
			"kind": "addNode",
			"args": { "nodeType": "noise", "position": { "x": 0, "y": 0 } }
		},
		{
			"ref": "tint",
			"kind": "addNode",
			"args": { "nodeType": "multiply", "position": { "x": 200, "y": 0 } }
		},
		{
			"kind": "connect",
			"args": {
				"connection": {
					"source": { "ref": "noise" },
					"sourceHandle": "value",
					"target": { "ref": "tint" },
					"targetHandle": "a"
				}
			}
		},
		{
			"kind": "connect",
			"args": {
				"connection": {
					"source": { "ref": "tint" },
					"sourceHandle": "result",
					"target": "out",
					"targetHandle": "color"
				}
			}
		}
	]
}
```

Only commands that return one id can be named: nodes, groups, zones, zone and render items, handles, type variables and custom sockets. A link has no id to name, so `connect` can't take a `ref`. A ref lives only in its own call; a later call sees the ids, not the names.

## Examples

Open and inspect:

- `project_open {"path": "/work/tint.wgnodes"}`, then `project_info`.

Search:

- `catalog_search {"query": "blur", "limit": 5}`.

Render and save:

- `render {"time": 0, "width": 640, "height": 360}`, then `project_save {}`.

## Rules

- Apply in one batch the edits that belong together: each `graph_apply` is one undo step.
- A failed batch changes nothing. The error names the failing command by its index; fix that command and send the batch again.
- Don't guess socket ids; read them from `catalog_search` or `graph_read`.
- Assets: images need their files in the bundle or beside the JSON. `diagnostics` lists the ones missing.
- Videos don't render natively yet.

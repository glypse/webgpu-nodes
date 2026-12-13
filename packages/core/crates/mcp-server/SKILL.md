---
name: webgpu-nodes
description: Open, search, edit, render and save webgpu-nodes projects (.wgnodes bundles or project JSON) through the webgpu-nodes-mcp server.
---

# Working on a webgpu-nodes project

The server holds one open project. Tools:

| Tool                                                | Use                                                                                  |
| --------------------------------------------------- | ------------------------------------------------------------------------------------ |
| `project_open` `{path}`                             | Open a `.wgnodes` bundle or project JSON.                                            |
| `project_info`                                      | File, settings, documents, groups, assets, history.                                  |
| `catalog_search` `{query, limit?}`                  | Find nodes and groups; each line gives key, type and sockets.                        |
| `graph_read` `{document?, group?, offset?, limit?}` | Nodes and links as JSON, paged; `next` gives the next offset.                        |
| `graph_apply` `{commands, dry_run?}`                | Edit commands, in order, one undo step, all or nothing; returns the refs it made.    |
| `undo` / `redo`                                     | Step the edit history.                                                               |
| `render` `{time, width, height, document?}`         | One frame as a PNG (needs a GPU adapter).                                            |
| `diagnostics` `{document?}`                         | Invalid links, codegen errors, per-renderer incompatibilities, assets without files. |
| `project_save` `{path?}`                            | Save over the file, or to `path`. `.wgnodes` saves a bundle; other paths save JSON.  |

`document` on `graph_read`, `render` and `diagnostics` names another project file to read for that call only; nothing is saved.

## Workflow

1. `project_open`, then `project_info` to see the documents and assets.
2. `catalog_search` for the node you need; keep its `type` and socket ids.
3. `graph_read` to find node ids and the links already there.
4. `graph_apply` with `dry_run: true` for a new batch, then again without it.
5. `render` to look at the result, then `diagnostics` if it is wrong.
6. `project_save` when the user wants it kept.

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

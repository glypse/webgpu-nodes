# Live bridge protocol

The open editor connects out to `webgpu-nodes-mcp`, so the agent's edits land in the editor's model and its undo history. One WebSocket, JSON text frames, protocol 1.

## Connecting

- URL: `ws://127.0.0.1:<port>`. The default port is 47821 (`--live-port`; 0 turns the bridge off).
- The server listens only once a tool that shows the bridge runs (`live_status` or `live_attach_wait`), so a server that is never asked holds no port. A port another server holds is tried again at the next such call.
- The handshake's `Origin` must be allowed. Defaults: `https://glypse.github.io` (the deployed editor), `http://localhost:5173`, `http://127.0.0.1:5173`, `http://localhost:4173`, `http://127.0.0.1:4173`. `--allow-origin <origin>` adds more (repeatable). Any other origin gets HTTP 403.
- The server accepts one page at a time.
- The pairing code is shown by `live_status` (and printed to stderr when the server starts listening). The user types it into the editor.
- Five wrong codes in a row replace the code; the new one is shown by `live_status`.

## Pairing

The page's first message, within 10 s:

```json
{ "event": "hello", "protocol": 1, "app": "editor", "projectName": "My shader", "code": "K7QM2XP4" }
```

The server answers with one of:

- `{ "event": "attached", "protocol": 1 }`: the page is attached; requests may follow.
- `{ "event": "refused", "reason": "..." }`, then a close frame (code 1008). Reasons: the protocol differs, the code is wrong, another page is attached.

The code is compared in constant time. The server never echoes it back.

## Messages

All messages are JSON text frames.

Server → page, a request:

```json
{ "id": 7, "method": "apply", "params": { ... } }
```

Page → server, the answer to a request (`result` or `error`, not both; `error` is a string the agent reads):

```json
{ "id": 7, "result": { ... } }
{ "id": 7, "error": "The batch failed: ..." }
```

Page → server, events:

- `{ "event": "changed" }`: the user edited the project. The server tells the agent on its next call. Send it only for user edits; the server ignores it while a request is pending.
- `{ "event": "closing" }`: the page is leaving. The server detaches it.

The server allows 60 s per request. Closing the socket detaches the page too.

## Methods

Commands and queries are the core's own JSON (`Command` and `Query` in `shader-graph`, camelCase, as in the editor).

### `apply`

`params: { "command": <Command> }`.

- A batch: `{ "kind": "batch", "args": { "ops": [ ...commands ], "dryRun": false } }`. Apply it as one undo step, all or nothing, as `GraphModel::apply` does. Result:
    ```json
    { "applied": <Applied wire JSON: { "result": {...}, "patch": {...} }>, "before": <project object, as it was before the batch> }
    ```
    `applied` is `Applied::to_json()`. `before` is the project's JSON object (`project_json_text`, parsed), taken before the batch runs. The server needs it to count added and removed nodes.
- Undo and redo: `{ "kind": "undo" }` or `{ "kind": "redo" }`. Result: `{ "moved": true, "history": { "undo": 3, "redo": 0 } }`.

A batch with `dryRun: true` changes nothing; the server uses it for `dry_run`.

### `read`

`params: { "query": <Query> }`. Result: the query's answer as JSON (the value `query` answers with, parsed).

- `{ "kind": "getProjectJson" }`: the answer is the project's JSON text, as a JSON string. The server builds a copy of the project from it for catalog search, graph reads, graph edit dry runs and info.
- `{ "kind": "diagnostics", "args": {} }`: the page fills in `args.withFile` with the ids of the assets whose files it has. Without it, every missing file is reported.

### `info`

`params: {}`. Result:

```json
{
	"projectJson": "<project JSON text>",
	"place": "My shader.wgnodes (Bundle)",
	"history": { "undo": 2, "redo": 0 },
	"unsavedChanges": true,
	"filesLoaded": ["photo.png"]
}
```

`place` names the project's file, or `"unsaved"`. `filesLoaded` lists the asset files (their `file` paths) the page has.

### `save`

`params: {}`. Save the project where the editor saves it. Result: `{ "location": "My shader.wgnodes" }`. If the editor has no file yet, return an `error` that says so; the agent then asks the user to save it in the editor.

### `render`

`params: { "time": 0.5, "width": 640, "height": 360 }`. Draw one frame through the page's player, read it back, and return `{ "png": "<base64 PNG>" }`.

## Behaviour while attached

- Edits, reads, `catalog_search`, `project_info`, `diagnostics`, `undo`, `redo`, `render`, `project_save` (without `path`) and `graph_edit` go to the page.
- `graph_edit` compiles its text against a copy of the page's project and sends the batch as one `apply`. A `dry_run` changes nothing on the page.
- `graph_read`, `diagnostics` and `render` with `document` read a file on disk, so they stay on the server.
- `project_open`, `export_component`, `groups_export`, `groups_import`, and `groups_list` without `path` are refused until the editor detaches (`live_detach`).
- When the page leaves, the server returns to headless with no project open. The next tool result says so.

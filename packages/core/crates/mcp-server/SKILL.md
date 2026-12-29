---
name: webgpu-nodes
description: Open, search, edit, render and save webgpu-nodes projects (.wgnodes bundles or project JSON) through the webgpu-nodes-mcp server.
---

# Working on a webgpu-nodes project

The server holds one open project. Read and edit it as group text (below).

| Tool                                                                         | Use                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| ---------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `project_open {path}`                                                        | Open a `.wgnodes` bundle or project JSON.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `project_info`                                                               | File, settings, documents, groups, assets, history.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `catalog_search {query, limit?}`                                             | Nodes and library groups as signatures, with their description where they have one.                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `graph_read {document?, group?, format?, offset?, limit?}`                   | A document as group text. `group` (node ids from the root) reads one group. `format: "json"` gives nodes and links, paged.                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `graph_edit {text, group?, dry_run?}`                                        | Edit statements, applied as one batch.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `graph_apply {commands, dry_run?}`                                           | Command JSON, one batch, for what the text doesn't cover (such as a document's interface).                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `undo` / `redo`                                                              | Step the edit history.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `diagnostics {document?}`                                                    | Every problem as JSON: `severity`, `code`, `message`, `path`, and what it is about.                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `render {time, width, height, document?, live?}`                             | One frame as a PNG (needs a GPU adapter). `live` gives the host's measurements by name (`cursor.x`, `cursor.left.down`, `touch.0.x`, `gamepad.0.left.x`…) to the Cursor, Touch and Gamepad nodes; the rest are defaults. A Webcam reads as transparent: there is no camera here. The tracking nodes (Body Point, Face Expression) read their values by the names `track.<tracker>.<person>.<set>.<point>.<channel>` (`live` can give them; the rest rest in the centre, unseen), and a Body Points buffer is all zeros: there is no tracking here. |
| `project_save {path?}`                                                       | Save over the file, or to `path` (`.wgnodes` a bundle, other paths JSON).                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `export_component {out_dir, name, framework?, mode?, renderers?, language?}` | Write the project as a custom element folder with `manifest.json`. `mode: "inline"` is refused.                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `groups_list`, `groups_export {groups, path}`, `groups_import {path}`        | `.wggroups` bundles of groups.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `live_status`, `live_attach_wait`, `live_detach`                             | The editor bridge (see Live editing).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |

`document` on `graph_read`, `render` and `diagnostics` reads another file for that call only.

## Workflow

1. `project_open`, then `project_info`.
2. `catalog_search` for each node or group you need. Its signature gives the name, the arguments and their types.
3. `graph_read` for the document: the names and handles of the nodes, and what is linked.
4. `graph_edit` with `dry_run: true`, then again without it. Each call is one undo step, all or nothing.
5. `render` to look; `diagnostics` if it is wrong. An `error` breaks the project, a `warning` limits it.
6. `project_save` when the user wants it kept.

## Reading a graph

`graph_read` prints each node as a `let` named by its name or, without one, by a handle: `_` and two or three letters. A node read by one other node is written inline in its reader. Sinks are calls. Defaults are left out; links and changed values are written:

```
frag_output(vec4f(0.2, 0.4, 0.6, 1))
```

A group's own text comes before the document. A group output with no value is `out x: T` and unlinked.

## The language

The full specification, with the reasons behind it, is `docs/group-text.md` in the repository.

A file holds groups. A group is called by its id in snake case, and a library group without its `std-` prefix.

```
@category(color) @aliases("Luminance")
group my-luma "Luma" {
  in rgb: vec3f "Linear RGB"
  out luma = dot(rgb, vec3f(0.2126, 0.7152, 0.0722))
}
```

- Interface: `in name: type "label" = default` and `out name[: type] = expression`. Types are WGSL's (`f32`, `i32`, `u32`, `bool`, `vec2f`, `vec3<f32>`, `texture`). Attributes come before the line: `@min(0) in radius: f32 = 0`. Others: `@max`, `@compiled`, `@display(wheel)`, `@show_if(mode == linear)`, `@show_if(mode: linear | squared)` for several variants.
- Enums: `in edges: enum { clamp, repeat, mirror } = clamp`. In expressions a variant is its name: `mode == linear`, and callers write the same name, whatever label follows it (`srgb "sRGB"`).
- Type variables: `type T = f32 | vec2f | vec3f | vec4f`, then `in vector: T`.
- Group attributes: `@category`, `@aliases("…")`, `@section("A/B")`, `@search("A")`, `@helper("A/B")`.
- Calls take positional arguments in the order of the signature, or named by socket: `sample_texture(tex, uv(), extension = mirror)`. Settings are named too: `mod(a, b, mode = floored)`. Type arguments when they can't be inferred: `declare<vec3f>(x, y, z)`. Nodes without inputs are still calls: `uv()`, `time()`.
- A node with one output is that value. A node with several is read by socket: `s.gradient`. Swizzles: `v.x`, `v.xy`, `v.zyx`.
- Operators are nodes: `+ - * / %`, `== != < <= > >=`, `&& || !`, `& | ^ ~ << >>`, with WGSL's precedence. Literals: `0.5`, `2u`, `-1i`, `true`.
- Constructors follow WGSL: `vec4f(v.xyz, 1)`.
- `let name = expr` binds a value; a name is unique in its scope. `@label("Seed") let s = …` labels a node. `@wireless` makes a wireless binding, and `@hide_links(false)` keeps its links drawn. `@hide_unlinked_sockets` before a `let`, a sink, a `render`, a frame or a zone shows only the node's linked sockets; a text that leaves it out keeps what the node has, and `@hide_unlinked_sockets(false)` shows every socket.
- Nodes that hold data are written in their call. `curve(value = x, points = [point(0, 0), point(0.5, 0.8, aligned, left = vec2f(-0.2, 0), right = vec2f(0.2, 0)), point(1, 1)])`: a point is `x, y`, then its kind (`vector`, `free`, `aligned`, `mirrored`; `aligned` by default), then `left` and `right` handles when they aren't the ones a new point gets; points are sorted by x as the editor does, at least two, within 0 to 1. Without `points` the node has the default curve. `color_ramp(factor, stops = [stop(0, vec4f(0, 0, 0, 1)), stop(0.4, tint), stop(1, vec4f(1))])` lists position then colour, a socket, so a stop may be linked; the ramp's settings stay arguments. `image("photo")` and `video("clip", start = 2, speed = 0.5, end = hold)` name the asset by its name (the file name without its extension); with two of one name, or a name that is gone, `image(asset = "<id>")`; no asset is `image()`. `[…]` without an index, `point` and `stop` are valid only in `points` and `stops`. An edit keeps the ids of the stops that stay.
- `[a, b, c][i]` is an index switch. `select(f, t, cond)` is a switch. `match mode { linear => x, _ => 0 }` picks by an enum, and `match width(v) { 1 => v, 2 | 3 | 4 => dot(v, 1) }` by a width. `match … as T { … }` converts the cases.
- `let lit = wgsl(n = normal, l = light) -> (shade: f32) """` … `"""` is a custom WGSL node, its body the WGSL. `module """…"""` before the body holds its module-scope constants and helper functions. A texture input is read in the body by its name as a `texture_2d<f32>`, sampled with `linear_clamp` or `nearest_clamp`.
- `let t = compute @workgroup(8, 8) @texels(1, 1) @domain(mean) wgsl(tex = image) -> (@format(rgba32float) @size(scale(0.125, like = image)) mean: vec4f) """` … `"""` is a Custom Compute node, a kernel of your own. Inputs are textures, buffers and values that are the same for the whole frame. An output is a texture (`t.mean`), its type one texel's value, or a `buffer<T>` with `@length(n)` and `@mode` as a zone's buffer item. The body reads `gid`, `lid`, `wid`, `lindex`, `texel` and `size`; workgroup variables go in `module """…"""`. It reads a buffer input by its name as a read-only storage array (`counts[i]`, `arrayLength(&counts)`) and names a buffer output the same way, an `array<T>`, or an `array<atomic<T>>` with `@mode(add|min|max)`, already filled with the mode's identity. Unlike a zone, the body may do anything WGSL allows with it: write any element any number of times, read it back, and use what an atomic returns. `@domain(px(w, h))` sizes a kernel of buffers only; guard with `if (all(texel < size))`, since invocations past the domain run too. Packing, which only a kernel can do:

    ```
    let packed = compute @domain(px(64, 1)) wgsl(values = made) -> (@length(64) kept: buffer<u32>, @length(1) @mode(add) count: buffer<u32>) """
      if (all(texel < size) && values[texel.x] % 3u == 0u) {
        let slot = atomicAdd(&count[0], 1u);
        kept[slot] = values[texel.x];
      }
    """
    ```

- Frames: `frame "Title" "note" { let k = … }`. Frames don't scope names. `@tint(blue)` colours it, and a frame with a note and no title writes `@note("…") frame { … }`.
- Zones: `repeat count as i { state sum: vec4f = vec4f(0)  sum += … }`. Inside, a `state` item starts at its initial value and each assignment (`=`, `+=`) rebinds it; after the block its name is the zone's result. `@unroll repeat 4 as i { … }` emits the body once per iteration, for small fixed counts. A repeat zone runs at most 1024 times unless `@max_iterations(n)` before it says otherwise; write it for a literal count over 1024. `passes count as i` renders one pass per iteration. `simulate as dt { … }` keeps state between frames; scale changes by `dt`. A zone is an input node and an output node: `@label(input = "Start", output = "End")` labels them, and `@hide_unlinked_sockets(input)` hides the unlinked sockets of one (`@hide_unlinked_sockets` of both). `render @size(px(w, h)) { out color = … }` draws into a texture. `compute @workgroup(x, y) @texels(x, y) @domain(item) as cell { state a: vec4f  a = … }` runs once per invocation, a workgroup of them covering `@texels` of the domain item: each `state` is a texture item assigned in the block with no initial value, and `cell.texel` and `cell.uv` are its clock. Inside it, `invocation()`, `workgroup_share` and `workgroup_read` give workgroup memory.
- Buffers: in a compute zone, a `state` of type `buffer<T>` (`T` is `f32`, `i32`, `u32` or a vector of them, not `bool`) is a buffer item, a storage buffer rather than a texture. The block writes it by element, once per invocation, as `name[index] = value`, and can't read it. `@length(n)` is its element count (256 by default). `@mode` says how writes to one element combine: `write` (the default), or `add`, `min`, `max`, which are atomic and take `i32` or `u32` elements only. Before each dispatch the buffer is filled with the mode's identity, so an element nothing wrote reads as 0 for `write` and `add`, as the type's largest value for `min`, and its smallest for `max`. A zone whose items are all buffers has no texture to size it, so it needs `@domain(px(w, h))` (or `px(v)`), 256 by 256 by default; a texel outside the domain writes nothing. Anywhere a pass can read, `read_buffer(name, i)` gives one element (the index clamped to the last) and `buffer_length(name)` the element count. A pass can't read a buffer it writes. A texture item can be written by position too: `image[position] = value`, a vec2i with rows down, clears the texture to transparent black, then writes each value there, or nowhere when outside it. `passes` and `simulate` keep buffers too: `@length(n) state counts: buffer<u32> = made` (the initial buffer is optional, and all 0 without one), read with `read_buffer(counts, i)`, and assigned a whole buffer, `counts = next`, typically one a compute zone inside the block wrote. The copy goes as far as both reach, the rest is 0, and a changed length starts the state again. They take no `@mode`; `repeat` carries no buffer.

    ```
    group luma-histogram "Luma Histogram" {
      in source: texture
      compute @domain(px(512, 512)) as cell {
        @length(256) @mode(add) state histogram: buffer<u32>
        let luma = dot(sample_texture(source, cell.uv).color.xyz, vec3f(0.2126, 0.7152, 0.0722))
        histogram[u32(clamp(luma, 0.0, 1.0) * 255.0)] = 1u
      }
      out bin = vec4f(f32(read_buffer(histogram, 128u)))
    }
    ```

- Strings take `\\ \" \n \t \r \0` and `\u{301}`, a character by its hexadecimal code. `@label("…")` also goes before a `render`.
- Comments are `//`. Nodes are placed automatically.

Write the editor's names: a vector's components are `x y z w`, and node types and sockets are the snake case ids the catalog shows. Accepted with a note on each use: `.rgb` and `.rgba` (for `.xyz` and `.w`), `.a`, an attribute after an input, a label after its default, and an `out` assigned after it is declared (write it on the declaring line).

## Editing

`graph_edit` takes statements, compiled against the document as it is now. Read first, then edit by handle or name:

- `let name = expr` adds a node, or replaces the node `name` names. A replacement of the same type keeps the node's id and the links into it. Unchanged inline parts keep their ids and values.
- `delete name`, `rename name to new`, and `name.socket = expr` (a link, or a literal that replaces the links into it).
- A sink call such as `frag_output(color = x)` sets the document's sink of that type, or adds one.
- `group id { … }` replaces a group's definition, or creates a project group when the project has none by that name (it then appears in the add menu and can be called by later blocks and statements of the same text). Instances keep the links whose sockets still exist; the answer lists the dropped ones and the groups created.
- `frame` blocks and zones are written as in a group. One that matches what the document has (a frame by its label, a zone by its items) updates it rather than adding another.
- `in`, `out` and `type` are refused outside a `group` block: write the group's whole block, or use `graph_apply`.

Example. With `frag_output(vec4f(0.2, 0.4, 0.6, 1))` in the document, `_qr` being the node that builds the colour:

```
graph_edit {"text": "_qr.y = 0.5"}
```

answers `changed: _qr`, and the next `graph_read` shows `frag_output(vec4f(0.2, 0.5, 0.6, 1))`.

The answer lists what was added, changed, removed and dropped, by name or handle, and any notes.

## Errors and notes

An error is one line per problem, `line:col code: what; fix`. All errors in the text are reported at once, and nothing is applied. Codes: `syntax`, `unsupported`, `reserved-name`, `operator-mix`, `unknown-node`, `unknown-socket`, `unknown-setting`, `unknown-option`, `unknown-name`, `reassign`, `type`. A note (`line:col note: …`) comes back with a successful answer: the text was accepted and the note gives the editor's word.

## Signatures

`catalog_search` writes each entry as a call: `name<T: f32 | vec2f>(socket: type = default, mode: a | b = a) -> type`. `T` is a type variable and its union is in the header. Several outputs are `-> (name: type, …)`. Enum inputs list their variants. A project group or zone has no signature: its line gives its key, label and sockets (`in [id:type …] out [id:type …]`), or its description. Read a project group's text with `graph_read` and `group`.

## Commands

`graph_apply` takes `{"kind": "camelCaseName", "args": {...}}` commands, applied in order as one undo step. A command that creates something may name it with `"ref"`, and a later command in the batch refers to it as `{"ref": "name"}`. A ref lives only in its call. Read socket ids from `catalog_search` or from `graph_read` with `format: "json"`; don't guess them.

## Live editing

When the user has the editor open, it can connect to this server, and the project tools then work on the editor's project. Each edit appears in the editor's undo history.

1. `live_status` gives the pairing code. Ask the user to enter it in the editor.
2. `live_attach_wait`, then carry on: the project may have changed, and the next result says so.

While attached, `project_open`, `export_component`, `groups_export`, `groups_import` and `groups_list` without `path` are refused until `live_detach`. If the editor leaves, the server is headless with no project open.

## Rules

- Put edits that belong together in one call: each call is one undo step.
- A failed call changes nothing. Fix the reported line and send it again.
- Assets need their files beside the JSON or inside the bundle; `diagnostics` lists the missing ones.
- Videos don't render natively yet.

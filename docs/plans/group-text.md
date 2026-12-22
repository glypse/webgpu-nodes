# Group text: a language for writing and editing node graphs

A small text language for node groups and documents, read and written by agents (through the MCP server), by people (in the editor's Code pane) and by tools (`wgn`). It replaces the TypeScript group builder as the way to describe groups outside the standard library. It's checked against the node registry, it can be printed back from any graph, and it costs about a third of the tokens of the TypeScript builder.

Status: proposal. Supersedes section 3 of `agents-and-builder.md` for everything but the standard library, which keeps the Rust `GroupBuilder`.

## 1. Why a language of our own

- **Tokens.** On three standard library groups, measured with a BPE-like count (not Claude's tokenizer): Luma ~157 → ~52, OKLab to OKLch ~388 → ~159, Gaussian Blur 1D ~1283 → ~423, against tidy TypeScript builder code. Infix operators and frames that don't scope their bindings give most of the difference.
- **Nothing runs.** A text is parsed and lowered to builder calls. No sandbox, no time or memory limit, no JS engine in the MCP server (QuickJS and the Oxc type stripper go: about 5 MB of its binary), none in the Code pane (the TypeScript worker and the Oxc module go: about 5 MB gzipped of its 5.29 MB).
- **Round trip.** Any graph prints as text and parses back to the same graph. `graph_read` answers in this language, so an agent reads and writes one notation, and a group's source is derived from the graph: it can't go stale after an edit in the node editor.
- **No build-time loops or functions, on purpose.** Repetition is a repeat zone, a Repeat Passes zone or a compute zone; reuse is a group. A group that needs generated nodes points at something the node model lacks, and editor users lack it too: it's fixed in the model, not in the language. Anyone who still wants to generate text can do it from outside, in any language: the text is the interface.

## 2. Familiarity

Agents write what they've seen most. The language borrows each part from where they've seen it, so a guess is usually right, and a wrong guess from a familiar language gets an error that names the fix.

- **Expressions are WGSL.** Most node types already are WGSL built-ins (`abs`, `atan2`, `ceil`, `clamp`, `cross`, `distance`, `dot`, `exp`, `floor`, `fract`, `length`, `max`, `min`, `mix`, `normalize`, `pow`, `reflect`, `round`, `sign`, `sin`, `smoothstep`, `sqrt`, `step`, …). WGSL operators, constructors (`vec3f(…)`, `vec4f(v.xyz, 1)`), conversions (`f32(i)`), swizzles (`v.xz`), literal suffixes (`2u`, `1i`) and `select(f, t, cond)` all work.
- **Bindings, attributes and comments are WGSL too:** `let`, `@attribute(…)`, `//`.
- **`match` is Rust's**, **union types are TypeScript's** (`vec3f | f32`), **named arguments are Python's** (`extension = mirror`).
- **The editor's vocabulary, word for word.** Node types, sockets, settings, types and swizzle components are named as the editor names them, so what an agent writes is what it tells its user to look for: a `y` socket, never "the green channel". The editor uses the programming world's settled abstractions (`f32`, `vec3f`, `x y z w`) instead of inventing its own, and the language doesn't add a second layer of names on top. Every piece of syntax that isn't a node in the editor lowers to named nodes (an operator to one node, a swizzle to Separate Vector and Declare), and `SKILL.md` says which.
- **One canonical spelling, a few accepted with a note.** The printer only ever writes the canonical spelling. A spelling that came up across providers in the tests and maps to exactly one thing is accepted, and the result carries a note naming the canonical form (`4:27 note: .rgb is .xyz; the editor names a vector's components x, y, z and w`), so the agent learns the editor's words without a failed call. Accepted so far: `.rgba`-style swizzles, attributes after an `in`, the label after the default, and an `out` declared with its type and given its value later in the group. Everything else is refused with the canonical spelling in the error. Further spellings are accepted only from the tests' data (section 9).
- **Refused with the replacement:**
    - other spellings of what exists: names in another case (`sampleTexture`: use `sample_texture`), `const` (use `let`), `vec3(…)` (use `vec3f(…)`), GLSL's `float(x)` / `int(x)` / `uint(x)` (use `f32(x)` …), `for i in 0..n` (use `repeat n as i`), a trailing `;` (remove it), `**` (use `pow`), `and` / `or` / `not` (use `&&`, `||`, `!`), `cond ? a : b` (use `select(b, a, cond)`), `textureSample` and GLSL's `texture()` (use `sample_texture(tex, uv)`: samplers are settings);
    - what the language doesn't have: `if` (use `select` or `match`), `while` / `loop` / `for` (use `repeat`), `fn` (define a group), `var`, `let mut` and reassignment outside zones, `struct` (use several outputs), `array<…>` declarations.

## 3. The language

### Files and groups

A file holds one or more groups, each a block. Attributes before `group` carry the menu metadata; the string after the id is the label (default: the id in title case, without a `std-` prefix).

```
@category(color) @aliases("Luminance", "Greyscale", "Grayscale", "Brightness")
group std-luma "Luma" {
  in rgb: vec3f "Linear RGB"
  out luma = dot(rgb, vec3f(0.2126, 0.7152, 0.0722))
}
```

Group attributes: `@category(name)`, `@aliases("…", …)`, `@section("A/B")`, `@search("A")`, `@helper("A/B")`, and `@widget(mode, rgb(red, green, blue), hsv(hue, saturation, value), oklch(lightness, chroma, oklch_hue))` for a group's colour widget: the enum input that picks the colour mode, then one entry per mode. An entry is named by the mode's variant, which is also its colour space (`rgb`, `hsv` or `oklch`), and takes the mode's three component inputs in order. A group's id is kebab case; it's called by its id in snake case, standard library groups without their `std-` prefix (`pad_vector(v)` calls `std-pad-vector`). A group id that would shadow a node type or a library group is refused.

### Lexical rules

- A newline ends a statement, except inside brackets or after a binary operator or a comma. Trailing commas are allowed in every list.
- Attributes come before what they apply to, on the same line or the lines above: `@min(0) in radius: f32 = 0`.
- Keywords (`group`, `in`, `out`, `let`, `state`, `frame`, `repeat`, `passes`, `simulate`, `render`, `match`, `type`, `delete`, `rename`) are reserved only where a statement or expression can start with them, so an enum variant can be called `repeat`.
- Names starting with `_` are reserved for the printer's handles (section 4).
- Every name matches exactly. A near miss gets a "did you mean" (by edit distance, ignoring case and underscores).

### Interface

```
in <name>: <type> ["label"] [= default]
out <name>[: <type>] ["label"] = <expression>
```

- Types are WGSL's (`f32`, `i32`, `u32`, `bool`, `vec2f`…`vec4f`, `vec2i`…, `vec2u`…), `vec3<f32>` included, and `texture`. An output's type is inferred when left out.
- `bool` inputs are toggles. Enum inputs list their variants in snake case, valued from 0 unless given, labelled in title case unless a label follows: `in edges: enum { clamp, repeat, mirror, transparent } = clamp`, `enum { low = 1, high = 4, y_up "Y Up" }`. In expressions an enum input is its `u32` value, and its variants are names: `mode == linear`.
- Input attributes: `@min(x)`, `@max(x)`, `@compiled` (an integer compiled in, not a uniform), `@display(wheel)` (a colour's widget: `swatch` or `wheel`), `@show_if(mode == linear)` (shown for an enum variant, or `@show_if(mode: linear | squared)` for several; for a `bool` input, `@show_if(direction)` or `@show_if(!direction)`), `@show_if(T: vec3f | vec4f)` (shown for types of a type variable).
- Type variables: `type T = vec3f | vec2f | vec4f | f32`, then `in vector: T`. An enum whose variants depend on one: `in mode: enum(T) { fast(vec3f | vec4f), exact }`.
- An `out` can appear at the top of the body or in a frame, not in a zone: a zone's values leave it through its state (or a render's outputs).

### Expressions and nodes

- `let name = expression` binds a value. A name is unique in its scope (the group, or a zone's block), and visible from its definition on. Frames don't scope names; zones do, so sibling zones can reuse one.
- A call is a node: `mix(a, b, 0.5)`. Arguments are positional in the node's socket order, or named by socket id (`sample_texture(tex, uv, extension = mirror)`); unnamed sockets take the defaults `catalog_search` shows. Settings are named too, their value one of the setting's options (`mod(a, b, mode = floored)`). A node type with a type family takes it in angle brackets when it can't be inferred: `declare<vec3f>(x, y, z)`. As in WGSL, `<` straight after a callee and followed by a type is a type argument, not a comparison.
- Node types are the registry's keys in snake case (`sample_texture`, `texture_size`, `to_float`), and so are socket ids. Group input and output keys are snake case themselves (`from_min`), so a text name is the key; the library's hyphenated keys are renamed as their groups come into group text. An `in` or `out` without a label is labelled with its key, as the builder does. Nodes with no inputs are still calls: `uv()`, `time()`.
- A node with one output is that value, and naming its output reads the same value (`resolution()` or `resolution().resolution`). A node with several is read by socket: `s.gradient`. `.x`, `.xy`, `.zyx` on a vector are swizzles (a Separate Vector, and a Declare for several components). A name that is both is the socket.
- Operators lower to nodes: `+ - * / %` (Add, Sub, Mul, Div, Mod), unary `-` (Negate), `== != < <= > >=` (Compare), `&& || !` (Boolean Math, Not), `& | ^ ~ << >>` (Bitwise, Bit Shift). Precedence and associativity are WGSL's, including its rule that bitwise operators don't mix with other binary operators without parentheses. Chains of one operator become one node where it's variadic: `a + b + c` is one Add.
- Literals: numbers (`0.5`, `2u`, `-1i`), `true` / `false`. As in WGSL, an unsuffixed literal takes the type the socket needs (`1 - x` with an `f32` `x` is fine; `0.5` where an `i32` is needed is an error). Arithmetic on literals alone is folded when parsed (`1 / (2 * 3.14159265)` becomes a number), as are WGSL built-ins on literals, with WGSL's abstract numerics: unsuffixed literals fold in f64 or i64 and are rounded once, when they meet a socket's type; a result that doesn't fit that type is an error on its line. Nothing else runs at parse time.
- Constructors follow WGSL: `vec4f(v.xyz, 1)` lowers to a Separate Vector and a Declare, since a Declare's sockets take scalars. A constructor of literals passed to a socket is that socket's value, not a node. Bound with `let`, it's a Constant node: `let zero = vec4f(0)` (a literal you name is a node you can find).
- Node attributes on a `let`: `@label("Seed")` labels its node, and `@wireless` makes the binding a wireless reroute, labelled with the name in title case or `@wireless("Cell")`.
- Nodes are made in the order their expressions are evaluated: statements top to bottom, arguments left to right, each operand before the node that reads it. A value's first swizzle makes its Separate Vector; later swizzles of the same value reuse it. Node ids follow from that order, so the same text always builds the same ids.
- `[a, b, c][i]` is an Index Switch (cases of one type). An index left unlinked is written as its default, `[a, b][0]`. `match` picks by an enum input or by a value's width:

    ```
    let gain = match mode { linear => x, squared => x * x, _ => 0 }
    let sum = match width(vector) { 1 => vector, 2 | 3 | 4 => dot(vector, 1) }
    ```

    An arm may name several patterns with `|`, and `_` gives every variant (or width) that no arm names. Without `_`, an enum's missing variants are left unlinked (the match is partial), while a width match needs all four widths. `match … as T { … }` converts every case to `T`, as a width switch that converts its cases needs (`match width(vector) as vec4f { … }`); the cases must otherwise share one type.

- `select(f, t, cond)` is a Switch. `cond ? t : f` is refused with that rewrite.
- `wgsl(…)` is a Custom WGSL node, whose inputs it doesn't name when they're unlinked:

    ```
    let lit = wgsl(n = normal, l = light) -> (shade: f32) """
      shade = max(dot(n, l), 0.0);
    """
    ```

    An optional `module """…"""` before the code holds the node's module-scope code, its constants and helper functions. A texture input is named like any input, and its code reads it by that name as a `texture_2d<f32>`, with `linear_clamp` and `nearest_clamp` naming the samplers:

    ```
    let lit = wgsl(tex = image) -> (color: vec4f) module """
      fn half(x: f32) -> f32 { return 0.5 * x; }
    """ """
      color = textureSampleLevel(tex, linear_clamp, vec2f(0.5), 0.0) * half(1.0);
    """
    ```

- `compute wgsl(…)` is a Custom Compute node, a kernel whose outputs are textures and buffers. Its attributes are a compute zone's (`@domain` names a texture output, or gives a size, `px(w, h)`), and each output takes the attributes of a compute zone's item: `@format` and `@size` for a texture, whose type is one texel's, `@length` and `@mode` for a `buffer<T>`. A buffer is read and written in the body by its name, and takes whatever WGSL allows:

    ```
    let tiles = compute @texels(1, 1) wgsl(tex = image) -> (@format(rgba32float) @size(scale(0.125, like = image)) mean: vec4f) module """
      var<workgroup> tile: array<vec4f, 64>;
    """ """
      tile[lindex] = textureLoad(tex, texel * 8u + lid.xy, 0);
      workgroupBarrier();
      if (lindex == 0u) {
        for (var i = 0u; i < 64u; i++) { mean += tile[i] / 64.0; }
      }
    """
    let packed = compute @domain(px(64, 1)) wgsl(values = made) -> (@length(64) kept: buffer<u32>, @length(1) @mode(add) count: buffer<u32>) """
      if (all(texel < size) && values[texel.x] % 3u == 0u) {
        let slot = atomicAdd(&count[0], 1u);
        kept[slot] = values[texel.x];
      }
    """
    ```

### Frames

```
frame "Spread" "σ = radius / 3, as 2σ²." {
  let sigma = max(reach / 3, 0.0001)
}
let k = sigma * sigma   // visible here
```

`frame { … }` has no label; `frame "" { … }` has the empty label. `@tint(blue)` before `frame` colours it. Frames nest.

### Zones

Every zone has one shape: a kind, its arguments, an optional `as <clock>` naming the clock, a block. Inside, `state` declares an item with its initial value, any expression from outside the zone. Left out, the initial value is unlinked and reads as the type's default (`state x: f32`). An item no assignment gives a new value starts each iteration as it was, so it has no next value and its line is left out. Within the block an item's name reads like a variable in a loop body: it starts as the value from the previous iteration (or the initial value), and each assignment (`x = …`, `x += …`, several allowed) gives it a new value from that line on. The last value is the next iteration's. After the block, each item's name is bound to the zone's result, replacing a binding of that name outside the zone (so `state texture: texture = texture` carries a texture input through passes). Other bindings made inside stay inside. An item is labelled with its name, or `@label("…")` before `state`.

```
repeat taps * 2 + 1 as i {
  state sum: vec4f = vec4f(0)
  state total: f32 = 0
  let w = exp(-f32(i * i) / 8)
  sum += sample_texture(tex, uv()).color * w
  total += w
}
let average = sum / total
```

- `repeat <count> as <i>`: a loop in one shader. `<count>` and the iteration `<i>` are `i32`. `@unroll repeat 4 as i { … }` emits the body once per iteration with `i` a literal, and resolves each Index Switch on `i` to its case: for small fixed counts with per-iteration constants (taps, neighbours, corners), where a runtime loop would branch or index a table every iteration. It needs a count known when compiling (a literal, a `@compiled` input or an enum); a runtime count is an error that says so. It's a setting of the zone in the model, shown in the editor too.
- `passes <count> as <i>`: Repeat Passes, one render pass per iteration. Its texture items take `@format(rgba16float)` and `@size(…)` before `state`. A size is `px(w, h)`, `scale(s)` or `scale(s, like = tex)`, and may read the clock: `@size(scale(pow(0.5, f32(i))))`. A texture item's initial value is a texture, or left out to start transparent black.
- `simulate as <dt>`: a simulation zone, its state kept between frames, `<dt>` the seconds since the last step. Items take `@format` and `@size` too. Something that changes over time should scale by `dt`, or it runs faster at a higher frame rate:

    ```
    simulate as dt {
      @format(rgba16float) state trail: texture
      trail = sample_texture(trail, uv()).color * pow(0.05, dt) + sample_texture(source, uv()).color
    }
    out result = trail
    ```

- `render @size(…) [@mips] { out color = …; @format(r32float) out depth: f32 = … }`: a Render Texture, its `out`s drawn into textures. `let rt = render …` binds it; `rt.color` is a texture. An output may name its type (`out depth: f32`) and its format (`@format(r32float) out depth`, rgba16float by default), and `@size` takes the zone item forms, `px(w, h)`, `scale(s)`, `scale(s, like = tex)` or `scale(like = tex)`, the last leaving the scale at 1.
- `compute @workgroup(x, y) @texels(x, y) @domain(item) as cell { … }`: a compute zone, run once per invocation: workgroups cover the domain, each a block of its texels. Every attribute is optional. `@workgroup` is the workgroup size (8x8 by default, or 4x4 and 16x16), `@texels` the texels one workgroup covers (the workgroup by default), and `@domain` names the texture item whose texture sets the zone's size (the first one by default). `as cell` binds `cell.texel` (the texel the invocation stands for, a vec2u) and `cell.uv`. Each `state` is an item, a texture made from the value the block gives it: the block writes each one as `name = …`, and no initial value is allowed. `name[position] = value` writes it at a position instead, a `vec2i` with rows down: nowhere when outside the texture, which is cleared to transparent black before each dispatch, and writes to one texel keep one of them, unspecified which. It's then the item's only assignment. Inside a compute zone, `invocation()`, `workgroup_share` and `workgroup_read` work as they do in any group, and a group that uses them can be called from one.

    ```
    compute @workgroup(16, 16) @texels(4, 4) @domain(second) as cell {
      state first: vec4f
      state second: vec4f
      first = vec4f(f32(cell.texel.x))
      second = first * 0.5
    }
    ```

    A `state` of a `buffer<T>` type is a buffer item, a storage buffer of `T` rather than a texture. The block writes it by element, once, as `name[index] = value`, and can't read it: after the block, `read_buffer(name, i)` gives an element, the index clamped to the last, and `buffer_length(name)` how many it has. `@length(n)` is that count (256 by default, a number that may read the clock), and `@mode` how writes to one element combine: `write` (the default), or `add`, `min` or `max`, which are atomic and take `i32` or `u32` only. The buffer is filled with the mode's identity before each dispatch. `@domain` also takes a size, `px(w, h)` or `px(v)`, the texels the dispatch covers when not those of an item: a zone with buffer items only is sized by it (256 by 256 by default). A texel outside the domain writes nothing. In `passes` and `simulate` a buffer state is kept between iterations or frames, not written by element: it takes `@length`, no `@mode`, an optional initial buffer, and is assigned a whole buffer, `counts = next`, copied as far as both reach with the rest 0. A simulation starts it again when its length changes.

    ```
    compute @domain(px(512, 512)) as cell {
      @length(64) @mode(add) state histogram: buffer<u32>
      histogram[u32(sample_texture(source, cell.uv).color.x * 63.0)] = 1u
    }
    ```

Nesting follows the model's rules; the error names the rule.

### Placement

Group bodies are laid out automatically. `@at(x, y)` on a binding pins a node; `@place(above = selection)`, `@place(right_of = name)` place one relative to something, for when the agent says where it put things. Placement is printed only when it was pinned.

### Comments

`//` to the end of the line. A comment on its own line just before a binding or frame becomes that node's or frame's note; other comments are dropped (the text is derived from the graph, so only what the graph keeps survives a round trip).

## 4. Documents and editing

A project's documents print in the same language, without `in` / `out`: each sink node (an output, a render target) is a call statement, `frag_output(color = tinted)`.

### Printing (`graph_read`)

- Each node is a `let` with the node's name, or a short handle where it has none: `_` and two or three letters, stable for the session, as GitButler's commit ids are (`let _qa = …`). The `_` keeps handles apart from the names agents pick (`uv`, `px`, `w`). Names an agent or user gives are kept in the node's data and printed back.
- A node read by one other node only is printed inline in that node's expression, so a chain of maths reads as one line. A depth limit keeps lines short.
- Defaults aren't printed; links and changed values are.

### Edits (`graph_edit`)

A text of statements applied to a document or group as one batch, all or nothing, one undo step:

- `let name = expr` adds nodes, or replaces the node `name` already names. A replaced binding keeps the links leaving it where the sockets still exist. Inline sub-expressions are matched to the nodes already there by structure, so unchanged parts keep their ids, values and positions.
- `delete name` removes a node (and its links).
- `name.socket = expr` sets one input, linked or literal.
- `rename name to new` names a node.
- A whole `group … { }` block replaces the group's definition; instances keep the links whose sockets still exist, and the result lists the ones dropped. A block naming no project group creates one, keyed by its name, and the result lists it as created.

`dry_run` reports the diff without applying it.

## 5. Errors

Notes have the same form with `note` for the code, and come back with a successful result: the text was accepted, and the note says what the editor calls it.

Every error is one line: `<line>:<col> <code>: <what>; <fix>`, listing the valid choices when there are eight or fewer and the closest ones otherwise. Every error in the text is reported at once: the whole text is checked before anything is built.

```
4:13 unknown-node: no node "gausian_blur"; did you mean gaussian_blur? (or box_blur)
7:22 unknown-socket: sample_texture has no input "address"; inputs: texture, uv, level, edges, filter
9:5 unsupported: "while" loops aren't supported; use `repeat <count> as i { … }`
11:18 type: dot(vec3f, vec2f): both arguments must have one type; swizzle one (`v.xy`) or widen it (`vec3f(v, 0)`)
12:3 reassign: "w" is already bound on line 10; only zone state can be reassigned
```

Codes are stable and listed in `SKILL.md`. Checks come from the registry and the builder (`Describer`), so this language and the builder reject the same things.

## 6. What the agent is told

- `catalog_search` prints each node and group as a signature in the language: `mix(a: T, b: T, t: T | f32 = 0.5) -> T`; a group with several outputs lists them: `-> (value: f32, gradient: vec3f)`. Positional order is the order shown.
- `SKILL.md` carries a one-page cheat sheet (sections 2 and 3 condensed) and, to measure, the signature of every node type (about 60 lines).
- The measure that decides between the full list in `SKILL.md` and lookups only: across a set of agent tasks, tokens spent in total (reading included) and failed calls per task.

## 7. Implementation

- A crate `group-text` in `packages/core/crates`: lexer, parser (hand-written recursive descent, for error messages we control), resolution against the registry, and lowering to `group_builder::describe::Describer` calls. It runs natively in the MCP server and in the core's WASM.
- The printer in `shader-graph`, replacing `graph/group_source.rs` (the TypeScript writer) and `model_text_view.rs`.
- Tests: every standard library group prints and parses back to the identical definition (as `roundtrip.test.ts` does for TypeScript today); every error code has a fixture; a token count of the standard library in this language against the TypeScript builder, kept as a number to watch.
- The MCP server: `run_script` becomes `graph_edit` (and group definitions through it); `script/` (QuickJS host, embedded facade) and the `rquickjs` and `code-tools` dependencies go.
- The Code pane: a CodeMirror language for highlighting; diagnostics and completions from the core's WASM (the registry knows every node, socket and setting). The TypeScript worker and the Oxc module go.
- `@webgpu-nodes/groups` and `wgn`: `wgn groups build` takes `.wgn` files; `wgn groups ts` becomes `wgn groups print`. The TypeScript facade (`src/groups/`) and its WASM bindings go.

### Analysis, language server and the Code pane (as built)

- `group-text::analysis` answers an editor's questions about one text: diagnostics (every error at once, with statement recovery; accepted spellings as notes, each with a quick fix that rewrites the spelling), semantic tokens, hover, definition, references, rename, outline. `Analysis::analyze` checks a group file; `Analysis::analyze_in_project` checks a document or group block against a model, as Apply does. `workspace::Workspace` joins a project's files: a group defined in one file is called, hovered, renamed and found from the others, and renaming a group rewrites its definition and its calls. Positions are scalar-value columns in the core and UTF-16 at the transports.
- `wgn-lsp` (crate `group-text-lsp`) serves the workspace over stdio. `tests/stdio.rs` drives the binary through initialize, didOpen, diagnostics, hover, definition and shutdown.
- The core's WASM exposes the pane's calls: `groupTextHighlights`, `groupTextDiagnostics`, `groupTextHover`, `groupTextDefinition`. The Code pane highlights from the semantic tokens, and its lint, hover, quick fixes and go-to-definition come from the same analysis.
- Zed: `packages/zed` holds a Rust extension that starts `wgn-lsp`. Zed requires a tree-sitter grammar for every language an extension defines, so the grammar is written in TypeScript (`grammar/grammar.ts`) and its C parser is generated from it, committed, and checked to be current. Its README has the install steps.
- Cost (release build, measured): highlighting is about 1 ms on the largest library group (`std-lucas-kanade-step`, 13 KB); a full analysis is about 420 ms on that group and about 6 ms on a small one. Almost all of it is `GroupBuilder::type_of`, which builds a whole model for each type query during lowering. Restricting that model to the socket's upstream nodes was tried and reverted: it changed the types of `std-opensimplex-4d`. The pane runs the full analysis debounced, so the stall comes after a pause, not on each keystroke.

### Efficiency parity

Group text reaches every feature of the node model, and a group written in it must never compile to slower WGSL than the same group built another way. Where the Rust builder gets its speed from generating nodes, the model gets a feature instead, so the editor, agents and the library all have it:

- **Unrolled repeat zones** (section 3, Zones). Today a repeat zone is always `for (…; i < clamp(count, 0, max); …)`, and its count is often a uniform, so no compiler can unroll it; even with a literal count, unrolling is a driver heuristic WGSL can't request.
- **Constant folding in our codegen.** A node whose inputs are all known when compiling is evaluated by codegen and emitted as a literal. It's evaluated with the node's CPU implementation, the one the frame evaluator and node tables already use (rounding `f32` and wrapping integers as WGSL does), so a folded value and the CPU's agree by construction. Not through WGSL `const` declarations: the shader compiler would then evaluate built-ins with its own formulas (the `mix` that overflowed to Infinity on one driver is a built-in our node no longer uses), and a const expression that overflows or gives NaN is a shader-creation error, where the same node at runtime gives Infinity or NaN (as Fractal Noise did with a negative Roughness). A fold whose result isn't finite isn't folded. Integer folds keep their type and are emitted with `i32(…)` / `u32(…)`, so nothing above 2^24 goes through `f32` again.
- **A parity gate.** For every library group, the WGSL of its group text build is compared with the Rust builder's; a difference must be explained, and any that could cost time is measured against `perf-baselines.md`. The node tables gain a folded mode beside their uniform and literal modes: every case evaluated by codegen's fold and on the GPU, within each table's existing tolerance.

### Numbers computed by a formula

A table of numbers derived by a formula (the simplex orientation matrices, the bicubic coefficients) stays computed in Rust, in `f64`, and Rust writes it into the group's `.wgn` source. The generated file is checked in, and a test regenerates it and fails on any difference. A number round-trips exactly: the printer writes the shortest text that parses back to the same `f64`, the parser reads it back exactly, and codegen emits it as today (`f32(…)` of that text, one rounding). So a generated group builds the identical library JSON, and the round trip test proves it.

### Steps

1. Lexer, parser and AST with positions; error format; fixtures for every construct and every refused WGSL form.
2. Lowering to the builder for groups: interface, expressions, operators, swizzles, frames. Round trip of the standard library groups without zones.
3. Zones, render textures, Custom WGSL, match and index switches; the rest of the library round-trips. In the model and codegen: unrolled repeat zones and constant folding, with the folded node tables mode.
4. Printer for documents, short handles, `graph_edit` with structural matching.
5. MCP: replace `run_script` with `graph_edit`; `catalog_search` signatures; `SKILL.md`. Remove the MCP's script host, `rquickjs` and its `code-tools` dependency in the same step: agents have no other use for them.
6. Code pane and `wgn` on group text; then remove the TypeScript builder: the facade (`src/groups/`), its WASM bindings (`crates/wasm/src/groups.rs`), `group-builder`'s `describe.rs` call-by-call driver if group text lowers without it, `shader-graph`'s `graph/group_source.rs`, the generated `GroupOps.ts`, the Code pane's TypeScript worker and the Oxc module. Step 2 onwards keeps the TypeScript round trip test passing until this step, so the two paths can be compared on every library group.
7. The standard library in group text. Print every library group as its first `.wgn` source (`crates/stdlib/groups/…`), proved by the round trip. Rewrite the groups the Rust builder generated (unrolled taps, neighbours and corners, width-generic helpers) with `@unroll` repeat zones and sub-groups, and move formula-derived tables to Rust generators writing `.wgn` (above). Each rewrite passes the parity gate. Then `crates/stdlib` keeps only the generators and the build that reads the `.wgn` sources and writes the library JSON; the Rust group definitions go. Every place a rewrite reads worse than the Rust did is a finding for the language or the model, recorded here.

**Findings (step 7, first part).** The sources are the printer's output of the library's entries, one file per group under `crates/stdlib/groups/<family>/`, and `stdlib` builds them in dependency order (`src/source.rs`). Twenty-seven groups are generated: the colour conversions (the `graph_math::color` matrices, and the π-derived constants of the polar ones), the box and Gaussian blurs (the reach of 511 taps), motion arrows, flow wheel and Lucas-Kanade step (π and the reach), hash, fractal octave, lattice gradient, the OpenSimplex family and its orientation, and the simplex kernel. Each generated source has a header line and a test that fails when it differs from its description. Readability, for step 7's second part:

- Names come from node types: `mul_value2`, `add_value3`, `constant5`. A source reads as generated code. The printer should keep names the author gave, and the describer's names are the author's only where the source gave them.
- Per-component arithmetic from the describer's loops: the box blur's premultiply is four `.x * .w`-style lines, then `vec4f(…)` rebuilt from scalars. `rgb * alpha` would say it.
- Repeat zones are written with one `state` pair and one body per kernel: the taps are not unrolled, which step 7's second part rewrites with `@unroll`.
- Constants print in full precision (`1.366025403784439`). That's what generation is for: the formula is in Rust, the source holds the number.
- Seven committed library files had stale node positions (`std-color`, `std-flow-wheel`, `std-fractal-voronoi`, and the voronoi edges, nearest, radius and texture groups): the layout engine places them differently today, and the committed files were not regenerated. Twelve files have multi-line `dependencies` arrays the writer prints on one line. `stdlib --all` rewrites both; it is left for a separate commit.

**Findings (step 7, second part).** The parity gate is `crates/stdlib/tests/wgsl.rs`: every library group's WGSL for each enum and type-variable combination, as normalised hashes per pass (`tests/wgsl/*.golden`, 64 files). Normalising renames node-id identifiers by first appearance and drops the `build_` prefix and version hash from group function names, since those follow the reference, not what the group computes. Rewrites so far: `std-image-gradient` reads each neighbour once (8 samples where the Rust copied four axis taps into both kernels, 16 calls) and drops multiplies by 0, 1 and −1; its WGSL goes from 14.6 KB to 12.4 KB over all cases, and every frame value is bit-identical. `std-optical-flow` computes its pyramid scale once (two identical `pow`s); its WGSL goes from 69.2 KB to 67.1 KB, and the values match. `std-flow-to-color` loses an unused `1 / resolution.y`. Every other rewritten source reproduces its WGSL exactly (names only), except `std-lucas-kanade-step`, which inlines `std-sample-cubic` and lists the same literals in the new order. Across the frame-value projects, every value is bit-identical to the previous library's, except 1200 single-value constants (mostly `0`) that the rewrites no longer hoist; the demo's optical-flow reference is repointed to the new version. Not measured with the perf harness: the rewrites remove texture fetches and multiplies, but no frame time was taken.

The unrolled rewrite of `std-sample-cubic` (sixteen taps) is landed as one `@unroll repeat 16` zone over the taps. What the language or the model got in the way of, and where each stands:

- **Fixed.** An index switch on a computed index inside an unrolled zone was typed f32. Its cause was a literal fed to a variadic input (`+`, `*`, `max`): the builder stored it as an f32 Declare constant, so `i + 1` joined an i32 with an f32. A literal now takes the scalar type of its node's other linked operands, and its constant is made before the node that reads it (group-builder `literals_as_constants`). `[a, b, c, d][i % 4]` already built; the failing forms were `(i + 1) % 4` and `i * 1`. Test: `unroll.rs`.
- **Fixed.** The list type error named the first typed case as the reference, so an odd first case was reported at its neighbour. The reference is now the most common case type, and the error names the odd case: `case 1 is i32, and the other cases are f32`. Test: `lowering.rs`.
- **Fixed.** A swizzle asks the core for its operand's type (`type_of`). A scalar has no components, and a component past the operand's width is refused: `(a * 2.0).x` and `(vec2f(a, b) - 0.5).z` were accepted, the first with a Separate Vector the core typed as vec2f. `(vec3f(a, b, 1) - 0.5).y` separates at its own width. Tests: `lowering.rs`.
- **Fixed, with a different cause.** I could not reproduce "This link is invalid: it breaks a zone's rules" on nested unrolled zones: every nested form I built passes the zone diagnostics. What broke the nested sample-cubic was a name collision. A group's node ids come from its id and index, so a rebuilt `std-sample-cubic` shares node ids with its library version, and the model's lookup by node id picked the library's copy. The builder then typed the counter's `div` as f32 and codegen compiled the taps out (the output became `0`). Fixed in shader-graph: `library::register_replacing` and `GraphModel::with_ids_replacing` leave out the library versions of the groups being built and the library entries that call them. The builder's type queries, the entry check and stdlib validation pass the groups they replace. Test: `unroll.rs`.
- **Fixed (new).** A call to a `std-` group earlier in the same file resolved to the library's version, because the lookup compared the name without its prefix. Test: `lowering.rs`. The stdlib's source build also made a file wait for a group it calls only after that group is built, so the caller no longer silently takes the library's older copy.
- **Fixed.** An `@unroll` count from a type variable (`lattice_neighbor(…).count`, 1 to 4 by dimension) compiled as a loop, because codegen read the count only from compiled group inputs. Codegen now evaluates the count while compiling, per type case: a linked count is known when its source is folded, a literal, an unrolled iteration or a compiled input, and a group's output is known through a dry run of the group's nodes (`group_output_known`, which folds the group's body with the call's literal inputs, emitting nothing). `lattice_neighbor(cell, 2).count` is 25, 5, 125 and 625 by width, so the group's `repeat neighborhood.count` unrolls for vec2f and f32 and stays a loop past the cap of 64. The `zone-unroll-count` diagnostic is now codegen's: a zone asked to unroll that compiles as a loop because its count isn't known is reported from the generated plan, not from the model. Tests: `unroll.rs` (a folded count; a known index switch emits no table).
- **Fixed.** An index switch, a match, and a width switch whose selector is known while compiling emit only the picked case, with no array and no clamp. A switch whose selector and picked case are known folds to a literal. Index `tap % 4` and `tap / 4` of an unrolled iteration are known, so the weights of an unrolled sample pick their case. Tests: `unroll.rs`, `enums.rs` (`a_width_switch_computes_only_the_picked_case`).
- **Not met.** `std-sample-cubic` with `@unroll repeat 16 as tap` (weights by `tap % 4` and `tap / 4`) is 19,190 bytes normalised, against 8,605 for the sixteen-tap source it would replace. Each copy is about 27 lets: the tap-derived integers and float constants (folded, but still emitted as lets), an alias let for each picked weight, the sample's unused `.a` output, and one let per arithmetic node of the coordinates. Codegen emits no dead lets and inlines no single-use values, so the copies don't shrink to the old form. The source stays sixteen taps. Next: drop folded lets nothing reads, and write each picked weight into its use.
- **Not measured.** Voronoi's neighbour zones (`std-voronoi-edges`, `-nearest`, `-radius`, `-smooth`, `-bisector`) have counts known for vec2f and f32 (25 and 5), so `@unroll` is now valid on them; an unrolled trial's WGSL isn't compared because `std-voronoi-edges`' output is hoisted to a frame value, so the parity gate compiles no zone of it. The gate would only see them through `std-voronoi-texture`, which is 346 KB over its cases. Left as sources (`repeat`), not rewritten. The simplex and OpenSimplex corners were not rewritten either.
- **Measured, folded counts.** Width-dependent counts that were copies of a literal are now literals: `std-voronoi-texture` 346,474 → 346,399 bytes and `std-fractal-voronoi` 987,948 → 987,798 over all cases, from `let v = v_x.h_21` to `let v = i32(25)` and the like. Reviewed: only those lines changed; goldens updated.
- **Language finding.** A zone's state output without a type came out as f32 (`out color = total`, `state total: vec4f = …`) and the caller's `.x` then failed (`a f32 has none`). Writing `out color: vec4f` fixes it, so the type of a zone's output is taken from its first use, not its state. Worth a check of the language's rule for state items.

Size of the sample-cubic rewrite, normalised WGSL: 8,605 bytes before, 22,234 bytes after. The taps aren't constant-folded yet, so each tap keeps its counter as an `i32` constant and each index switch becomes an array with a clamp; folding (step 3) is what makes the unrolled form smaller. Lucas-Kanade and optical flow inline sample-cubic, so their WGSL changes with it. Node ids moved in about sixty library files, because a literal's constant now precedes its node, as the spec says an operand does.

Readability: the plain sources' machine names are renamed (`*_value`, `constant*`, `mul_value*`), and where a rename changes a label it's given explicitly. Names don't reach the built JSON, but a `let` that makes a node fixes that node's place in the graph: reordering lines changes node ids and so the version refs, and the layout moves. Dropping a `let` is therefore limited to unused ones (flow-to-color's `div_value`); swizzle lets stay, because inlining them changes the order of the nodes. Sample-cubic's per-axis weights stay as scalar lets, and its sixteen tap lines are one unrolled zone now (above).

## 8. Decisions

From a cold review (an agent given only this spec, asked to write three groups and mark its guesses):

- One canonical spelling to start with; `for i in 0..n` is refused with the `repeat` form, like every other alternative (section 9 decides what gets accepted later).
- Named arguments use `=`: `:` already means a type (`in x: T`).
- No literal tuples: vectors are written with constructors, and `graph_read` prints them so.
- Handles start with `_`, which agent names can't.
- Calls use the id in snake case, without `std-` for the library.
- A texture item with no initial value starts transparent black: the zone's start pass reads its unlinked initial socket, and an unlinked texture input reads the core's `empty` texture (`passes/sources.rs`, `EMPTY_TEXTURE`), whatever the zone kind.

## 9. Accepting other spellings from data

Once steps 1 to 5 work, agents from several providers write a set of groups against `SKILL.md` alone. Every refused alternative spelling is logged with its error code (`unsupported`, `unknown-node` and so on) and the text it refused. A spelling becomes accepted when it comes up across providers, maps to exactly one thing, and is syntax rather than vocabulary (a trailing `;`, `const`, `for i in 0..n`); it's then printed back in the canonical form. A different name for something the editor names is accepted only with a note on every use (`.rgba`, after the tests showed every provider reaching for it), so agents keep hearing the editor's word; one that adds nothing over the canonical form (`sampleTexture`, `float`) stays refused. The task set and the counts are kept with the tests, so the decision can be rerun after the language changes.

### First run (2026-12-14)

Six cheap models (DeepSeek V4.1 Flash, Gemini 3.5 Flash, GPT-5.4 mini, Qwen3 Coder Next, GLM 4.6, MiniMax M2.7) wrote four groups each from a one-page sheet and the node catalog, about 3.5k tokens, with one retry given the checker's errors. 7 of 24 built at the first try, most failures being ours: `vec4f(v.xyz * k, v.w)` not lowered yet (every model), naming a single output (`resolution().resolution`), zones not lowered yet. Without those, about 13 of 24. Their own mistakes, nearly all fixed at the retry: `.rgb` swizzles (3 models), an attribute after `in` (3), `out` declared and assigned later (2), the label after the default (1, not fixed: the error didn't say the order), a trailing `;` (1). Candidates for acceptance as syntax: attributes after the input, label and default in either order, `out` declared then assigned. Errors to sharpen: the order of an input's parts, and attribute placement. Found along the way: a type error naming a socket by its internal id, enum values by name in calls (`extension = mirror`) not lowered, and library groups listed without their sockets' types, which let a model pass a resolution to an enum input.

### Second run (2026-12-14)

The same tasks and models after the fixes, with the catalog from the `signatures` query (18 KB of prompt). The three tasks without zones: 14 of 18 built after the retry (11 of 18 in the first run); the box blur parsed for 4 of 6 (zones aren't lowered yet). One gap left on our side: a constructor taking a vector expression that isn't a swizzle or an input (`vec4f(color.xyz * k, color.w)`) is read as a scalar, because the lowering guesses widths instead of asking the core's type inference; without it, about 16 of 18. The sharper errors worked: every model that hit the label order, an attribute after `in`, or an `out` without a value fixed it at the retry. Still the models' own: `.rgb` (5 of 6 models at least once, always fixed at the retry), `atan(y, x)` for `atan2`, rebinding an input's name, and a zone written as an expression (`out color = repeat … { … }`, `out color = { … }`: 2 models, not fixed at the retry, since the error doesn't say a zone is a statement). First tries vary too much between runs to compare (7 of 24, then 4 of 24, mostly `.rgb`).

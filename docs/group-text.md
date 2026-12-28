# Group text

The reference for group text: a small language for node groups and documents, read and written by agents (through the MCP server), by people (in the editor's Code pane) and by tools (`wgn`). The standard library is written in it too. It is checked against the node registry, and any graph prints back as text. `packages/core/crates/mcp-server/SKILL.md` is the short form agents read; this file is the specification, with the reasons. Open work is in `plans/group-text.md`.

## 1. Why a language of our own

- **Tokens.** A group costs about a third of the tokens of the same group as TypeScript builder calls (measured on standard library groups). Infix operators and frames that don't scope their bindings give most of the difference. Groups are not written as scripts for this reason and the next.
- **Nothing runs.** A text is parsed and lowered to builder calls. No sandbox, no time or memory limit, no JS engine in the MCP server, and no TypeScript checker or Oxc in the Code pane, which keeps CodeMirror 6 (modular, small, usable on touch screens and themed with our tokens) and loads only when a user opens it.
- **Round trip.** Any graph prints as text and parses back to the same graph. `graph_read` answers in this language, so an agent reads and writes one notation, and a group's source is derived from the graph: it can't go stale after an edit in the node editor.
- **No build-time loops or functions, on purpose.** Repetition is a repeat zone, a Repeat Passes zone or a compute zone; reuse is a group. A group that needs generated nodes points at something the node model lacks, and editor users lack it too: it's fixed in the model, not in the language. Anyone who still wants to generate text can do it from outside, in any language: the text is the interface.

## 2. Familiarity

Agents write what they've seen most. The language borrows each part from where they've seen it, so a guess is usually right, and a wrong guess from a familiar language gets an error that names the fix.

- **Expressions are WGSL.** Most node types already are WGSL built-ins (`abs`, `atan2`, `ceil`, `clamp`, `cross`, `distance`, `dot`, `exp`, `floor`, `fract`, `length`, `max`, `min`, `mix`, `normalize`, `pow`, `reflect`, `round`, `sign`, `sin`, `smoothstep`, `sqrt`, `step`, …). WGSL operators, constructors (`vec3f(…)`, `vec4f(v.xyz, 1)`), conversions (`f32(i)`), swizzles (`v.xz`), literal suffixes (`2u`, `1i`) and `select(f, t, cond)` all work.
- **Bindings, attributes and comments are WGSL too:** `let`, `@attribute(…)`, `//`.
- **`match` is Rust's**, **union types are TypeScript's** (`vec3f | f32`), **named arguments are Python's** (`extension = mirror`).
- **The editor's vocabulary, word for word.** Node types, sockets, settings, types and swizzle components are named as the editor names them, so what an agent writes is what it tells its user to look for: a `y` socket, never "the green channel". The editor uses the programming world's settled abstractions (`f32`, `vec3f`, `x y z w`) instead of inventing its own, and the language doesn't add a second layer of names on top. Every piece of syntax that isn't a node in the editor lowers to named nodes (an operator to one node, a swizzle to Separate Vector and Declare), and `SKILL.md` says which.
- **One canonical spelling, a few accepted with a note.** The printer only ever writes the canonical spelling. A spelling that came up across providers in the tests and maps to exactly one thing is accepted, and the result carries a note naming the canonical form (`4:27 note: .rgb is .xyz; the editor names a vector's components x, y, z and w`), so the agent learns the editor's words without a failed call. Accepted: `.rgba`-style swizzles, attributes after an `in`, the label after the default, and an `out` declared with its type and given its value later in the group. Everything else is refused with the canonical spelling in the error. A spelling is added only when agents from several providers reach for it, it maps to exactly one thing, and it is syntax rather than vocabulary; a different name for something the editor names is accepted only with a note on every use, and one that adds nothing over the canonical form (`sampleTexture`, `float`) stays refused.
- **Refused**, with the replacement or the closest names in the error:
    - other spellings of what exists: names in another case (`sampleTexture`: use `sample_texture`), `const` (use `let`), `vec3(…)` (use `vec3f(…)`), GLSL's `float(x)` / `int(x)` / `uint(x)` (use `f32(x)` …), `for i in 0..n` (use `repeat n as i`), a trailing `;` (remove it), `**` (use `pow`), `and` / `or` / `not` (use `&&`, `||`, `!`), `cond ? a : b` (use `select(b, a, cond)`), `textureSample` and GLSL's `texture()` (use `sample_texture(tex, uv)`: samplers are settings);
    - what the language doesn't have: `if` (use `select` or `match`), `while` / `loop` / `for` (use `repeat`), `fn` (define a group), `var`, `let mut` and reassignment outside zones, `struct` (use several outputs), arrays written out as values (`array<f32, N>` is a type, for an interface).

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
- Names starting with `_` are reserved for the printer's handles (see Printing).
- Every name matches exactly. A near miss gets a "did you mean" (by edit distance, ignoring case and underscores).

### Interface

```
in <name>: <type> ["label"] [= default]
out <name>[: <type>] ["label"] = <expression>
```

- Types are WGSL's (`f32`, `i32`, `u32`, `bool`, `vec2f`…`vec4f`, `vec2i`…, `vec2u`…), `vec3<f32>` included, and `texture`. An output's type is inferred when left out.
- `bool` inputs are toggles. Enum inputs list their variants in snake case, valued from 0 unless given, labelled in title case unless a label follows: `in edges: enum { clamp, repeat, mirror, transparent } = clamp`, `enum { low = 1, high = 4, y_up "Y Up" }`. In expressions an enum input is its `u32` value, and its variants are names: `mode == linear`. The declared name is the one callers write too, whatever the label. A bare variant name means the variant even where a binding has that name, unless the binding is a single number the enum can be linked to; comparing an enum with anything but a number is an error.
- Input attributes: `@min(x)`, `@max(x)`, `@compiled` (an integer compiled in, not a uniform), `@display(wheel)` (a colour's widget: `swatch` or `wheel`), `@show_if(mode == linear)` (shown for an enum variant, or `@show_if(mode: linear | squared)` for several; for a `bool` input, `@show_if(direction)` or `@show_if(!direction)`), `@show_if(T: vec3f | vec4f)` (shown for types of a type variable).
- A variant attribute, `@falls_back_to(exact)`, before the variant: `in quality: enum { exact, @falls_back_to(exact) auto } = auto`. What only that variant needs for the whole frame (a value computed on the CPU, say) is preferred, not required: where the instance is given a value that varies per pixel for it, the instance acts as the variant it names, with no error, and the stored value stays the variant's own. The name is another variant of the same enum.
- Type variables: `type T = vec3f | vec2f | vec4f | f32`, then `in vector: T`. An enum whose variants depend on one: `in mode: enum(T) { fast(vec3f | vec4f), exact }`.
- An `out` can appear at the top of the body or in a frame, not in a zone: a zone's values leave it through its state (or a render's outputs).

### Expressions and nodes

- `let name = expression` binds a value. A name is unique in its scope (the group, or a zone's block), and visible from its definition on. Frames don't scope names; zones do, so sibling zones can reuse one.
- A call is a node: `mix(a, b, 0.5)`. Arguments are positional in the node's socket order, or named by socket id (`sample_texture(tex, uv, extension = mirror)`); unnamed sockets take the defaults `catalog_search` shows. Settings are named too, their value one of the setting's options (`mod(a, b, mode = floored)`). A node type with a type family takes it in angle brackets when it can't be inferred: `declare<vec3f>(x, y, z)`. As in WGSL, `<` straight after a callee and followed by a type is a type argument, not a comparison.
- Node types are the registry's keys in snake case (`sample_texture`, `texture_size`, `to_float`), and so are socket ids. Group input and output keys are snake case themselves (`from_min`), so a text name is the key; the library's hyphenated keys are renamed as their groups come into group text. An `in` or `out` without a label is labelled with its key, as the builder does. Nodes with no inputs are still calls: `uv()`, `time()`.
- A node with one output is that value, and naming its output reads the same value (`resolution()` or `resolution().resolution`). A node with several is read by socket: `s.gradient`. `.x`, `.xy`, `.zyx` on a vector are swizzles (a Separate Vector, and a Declare for several components). A name that is both is the socket.
- Operators lower to nodes: `+ - * / %` (Add, Sub, Mul, Div, Mod), unary `-` (Negate), `== != < <= > >=` (Compare), `&& || !` (Boolean Math, Not), `& | ^ ~ << >>` (Bitwise, Bit Shift). Precedence and associativity are WGSL's, including its rule that bitwise operators don't mix with other binary operators without parentheses. Chains of one operator become one node where it's variadic: `a + b + c` is one Add.
- Literals: numbers (`0.5`, `2u`, `-1i`), `true` / `false`. As in WGSL, an unsuffixed literal takes the type the socket needs (`1 - x` with an `f32` `x` is fine; `0.5` where an `i32` is needed is an error). Arithmetic on literals alone is folded when parsed (`1 / (2 * 3.14159265)` becomes a number), as are WGSL built-ins on literals, with WGSL's abstract numerics: unsuffixed literals fold in f64 or i64 and are rounded once, when they meet a socket's type; a result that doesn't fit that type is an error on its line. A suffix (`5u`, `5i`) or a constructor's type decides where nothing linked does, and a Constant node carries it in the graph. Nothing else runs at parse time.
- Constructors follow WGSL: `vec4f(v.xyz, 1)` lowers to a Separate Vector and a Declare, since a Declare's sockets take scalars. A constructor of literals passed to a socket is that socket's value, not a node. Bound with `let`, it's a Constant node: `let zero = vec4f(0)` (a literal you name is a node you can find).
- Node attributes on a `let`: `@label("Seed")` labels its node, and `@wireless` makes the binding a wireless reroute, labelled with the name in title case or `@wireless("Cell")`. How the editor draws a node is stated by attributes too, written only when set: `@hide_unlinked_sockets` (the editor's "Hide unlinked sockets") shows only the node's linked sockets, and `@hide_links(false)` on a wireless reroute keeps its links drawn (the editor's "Hide links" is on by default for one). They go on a `let`, a sink such as `frag_output(…)`, a `render`, a frame and a zone, and a node they name has to be made by that statement, not be a name. A text that leaves one out keeps what its node has; `@hide_unlinked_sockets(false)` shows every socket again.
- Nodes are made in the order their expressions are evaluated: statements top to bottom, arguments left to right, each operand before the node that reads it. A value's first swizzle makes its Separate Vector; later swizzles of the same value reuse it. Node ids follow from that order, so the same text always builds the same ids.
- Nodes that hold data are written in their call. `curve(value = x, points = [point(0, 0), point(0.5, 0.8, aligned, left = vec2f(-0.2, 0), right = vec2f(0.2, 0)), point(1, 1)])`: a point is `x, y`, then its kind (`vector`, `free`, `aligned`, `mirrored`; `aligned` by default), then `left` and `right` handles when they aren't the ones a new point gets; points are sorted by x as the editor does, at least two, within 0 to 1. Without `points` the node has the default curve. `color_ramp(factor, stops = [stop(0, vec4f(0, 0, 0, 1)), stop(0.4, tint), stop(1, vec4f(1))])` lists position then colour, a socket, so a stop may be linked; the ramp's settings stay arguments. `image("photo")` and `video("clip", start = 2, speed = 0.5, end = hold)` name the asset by its name (the file name without its extension); with two of one name, or a name that is gone, `image(asset = "<id>")`; no asset is `image()`. `[…]` without an index, `point` and `stop` are valid only in `points` and `stops`. An edit keeps the ids of the stops that stay.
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

`frame { … }` has no label; `frame "" { … }` has the empty label. `@tint(blue)` before `frame` colours it, `@hide_unlinked_sockets` shows only the linked sockets as a node's, and a frame with a note and no title writes the note before it: `@note("Text") frame { … }`. Frames nest.

### Zones

Every zone has one shape: a kind, its arguments, an optional `as <clock>` naming the clock, a block. Inside, `state` declares an item with its initial value, any expression from outside the zone. Left out, the initial value is unlinked and reads as the type's default (`state x: f32`). An item no assignment gives a new value starts each iteration as it was, so it has no next value and its line is left out. Within the block an item's name reads like a variable in a loop body: it starts as the value from the previous iteration (or the initial value), and each assignment (`x = …`, `x += …`, several allowed) gives it a new value from that line on. The last value is the next iteration's. After the block, each item's name is bound to the zone's result, replacing a binding of that name outside the zone (so `state texture: texture = texture` carries a texture input through passes). Other bindings made inside stay inside. An item is labelled with its name, or `@label("…")` before `state`. A zone is two nodes, an input and an output: `@label(input = "Start", output = "End")` labels them and `@hide_unlinked_sockets`, which names `input` or `output` or neither (both), shows only their linked sockets; written only for what is set.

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

- `repeat <count> as <i>`: a loop in one shader. `<count>` and the iteration `<i>` are `i32`. `@unroll repeat 4 as i { … }` emits the body once per iteration with `i` a literal, and resolves each Index Switch on `i` to its case: for small fixed counts with per-iteration constants (taps, neighbours, corners), where a runtime loop would branch or index a table every iteration. It needs a count known when compiling (a literal, a `@compiled` input or an enum); a runtime count is an error that says so. It's a setting of the zone in the model, shown in the editor too. A repeat zone runs at most its maximum number of iterations, 1024 unless `@max_iterations(n)` says otherwise (the editor's "Maximum iterations"): a count known only at run time is capped there, and a literal count over 1024 without the attribute is an error that says to write it. A `passes` zone has no such setting and runs at most 4096 times.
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

Group bodies are laid out automatically.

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

Codes are stable and listed in `SKILL.md`. Checks come from the registry and the builder (`GroupBuilder`), so this language and the builder reject the same things.

## 6. What the agent is told

- `catalog_search` prints each node and group as a signature in the language: `mix(a: T, b: T, t: T | f32 = 0.5) -> T`; a group with several outputs lists them: `-> (value: f32, gradient: vec3f)`. Positional order is the order shown.
- `SKILL.md` carries a one-page cheat sheet (sections 2 and 3 condensed). Signatures come from lookups; listing them in `SKILL.md` instead would have to win, across a set of agent tasks, on tokens spent in total (reading included) and failed calls per task.

## 7. Decisions

- One canonical spelling; `for i in 0..n` is refused with the `repeat` form, like every other alternative (section 2 says what gets accepted).
- Named arguments use `=`: `:` already means a type (`in x: T`).
- No literal tuples: vectors are written with constructors, and `graph_read` prints them so.
- Handles start with `_`, which agent names can't.
- Calls use the id in snake case, without `std-` for the library.
- A texture item with no initial value starts transparent black: the zone's start pass reads its unlinked initial socket, and an unlinked texture input reads the core's `empty` texture (`passes/sources.rs`, `EMPTY_TEXTURE`), whatever the zone kind.

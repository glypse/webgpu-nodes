> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 09 Standard library: TypeScript (packages/core) vs Rust (webgpu-nodes-gpui/crates/stdlib)

Read-only comparison. Node counts come from the generated JSON on each side:
TS `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/library/*.json`, Rust `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/library/*.json` (the Rust crate embeds its copy; I did not rebuild Rust, so the Rust JSON is taken as the output of the Rust source as it stands).

Paths: TS = `packages/core/scripts/stdlib/...` (abbreviated `TS:`), Rust = `crates/stdlib/src/...` (abbreviated `RS:`).

Headline counts: TS describes 64 groups, Rust 52. The 12 missing in Rust are all the motion groups added since the port. No Rust-only groups.

---

## 1. Group table

Nodes are TS/RS node counts in the library JSON. "same" means node count, node types and the input/output/default signature (labels, types, ranges, enum variants, defaults) match after ignoring generated ids.

| Group id                    | TS (file:line)                             | Rust (file:line)                          | Nodes TS/RS           | Status                               |
| --------------------------- | ------------------------------------------ | ----------------------------------------- | --------------------- | ------------------------------------ |
| std-aspect-uv               | TS:coordinates.ts:11                       | RS:groups/coordinates.rs:8                | 26/26                 | same                                 |
| std-remap                   | TS:coordinates.ts:51                       | RS:groups/math.rs:7                       | 10/10                 | same                                 |
| std-fit-uv                  | TS:groups/texture/fit-uv.ts:11             | RS:groups/texture.rs:9                    | 37/37                 | same                                 |
| std-linear-rgb-to-xyz       | TS:color.ts:63                             | RS:groups/color/spaces.rs:12              | 7/7                   | same                                 |
| std-xyz-to-linear-rgb       | TS:color.ts:76                             | RS:groups/color/spaces.rs:13              | 7/7                   | same                                 |
| std-xyz-to-oklab            | TS:color.ts:121                            | RS:groups/color/spaces.rs:14              | 20/20                 | same                                 |
| std-oklab-to-xyz            | TS:color.ts:134                            | RS:groups/color/spaces.rs:15              | 20/20                 | same                                 |
| std-linear-rgb-to-oklab     | TS:color.ts:147                            | RS:groups/color/spaces.rs:16              | 20/20                 | same                                 |
| std-oklab-to-linear-rgb     | TS:color.ts:160                            | RS:groups/color/spaces.rs:17              | 20/20                 | same                                 |
| std-oklab-to-oklch          | TS:color.ts:175                            | RS:groups/color/spaces.rs:18              | 16/16                 | same                                 |
| std-oklch-to-oklab          | TS:color.ts:195                            | RS:groups/color/spaces.rs:19              | 13/13                 | same                                 |
| std-linear-rgb-to-oklch     | TS:color.ts:217                            | RS:groups/color/spaces.rs:20              | 4/4                   | same                                 |
| std-oklch-to-linear-rgb     | TS:color.ts:231                            | RS:groups/color/spaces.rs:21              | 4/4                   | same                                 |
| std-in-display-gamut        | TS:color.ts:245                            | RS:groups/color/gamut.rs:11               | 6/6                   | same                                 |
| std-oklch-gamut-map         | TS:color.ts:262                            | RS:groups/color/gamut.rs:12               | 58/60                 | algorithm differs (section 3)        |
| std-color                   | TS:color.ts:365                            | RS:groups/color/mod.rs:15                 | 43/41                 | algorithm differs (section 3)        |
| std-gaussian-blur-1d        | TS:groups/blur/kernel.ts:223               | RS:groups/blur/kernel.rs:14               | 72/71                 | Rust fewer nodes (section 4)         |
| std-box-blur-1d             | TS:groups/blur/kernel.ts:232               | RS:groups/blur/kernel.rs:15               | 54/54                 | same                                 |
| std-gaussian-blur-2d        | TS:groups/blur/kernel.ts:241               | RS:groups/blur/kernel.rs:16               | 120/118               | Rust fewer nodes (section 4)         |
| std-box-blur-2d             | TS:groups/blur/kernel.ts:250               | RS:groups/blur/kernel.rs:17               | 84/84                 | same                                 |
| std-gaussian-blur           | TS:groups/blur/index.ts:100                | RS:groups/blur/mod.rs:16                  | 37/37                 | same                                 |
| std-box-blur-once           | TS:groups/blur/index.ts:108                | RS:groups/blur/mod.rs:17                  | 37/37                 | same                                 |
| std-box-blur                | TS:groups/blur/index.ts:113                | RS:groups/blur/mod.rs:18                  | 5/24                  | structure differs (section 3)        |
| std-noise-coordinates       | TS:groups/noise/coordinates.ts:28          | RS:groups/noise/coordinates.rs:9          | 4/4                   | same                                 |
| std-hash                    | TS:groups/noise/lattice.ts:10              | RS:groups/noise/lattice.rs:9              | 53/53                 | same                                 |
| std-lattice-neighbor        | TS:groups/noise/lattice.ts:70              | RS:groups/noise/lattice.rs:10             | 23/23                 | same                                 |
| std-fractal-octave          | TS:groups/noise/fractal.ts:31              | RS:groups/noise/fractal.rs:10             | 41/41                 | same                                 |
| std-pad-vector              | TS:groups/vector.ts:14                     | RS:groups/vector.rs:16                    | 6/6                   | same                                 |
| std-component-sum           | TS:groups/vector.ts:41                     | RS:groups/vector.rs:17                    | 6/6                   | same                                 |
| std-max-component           | TS:groups/vector.ts:58                     | RS:groups/vector.rs:18                    | 12/12                 | same                                 |
| std-voronoi-point           | TS:groups/noise/voronoi/cells.ts:17        | RS:groups/noise/voronoi/cells.rs:12       | 9/9                   | same                                 |
| std-voronoi-nearest         | TS:groups/noise/voronoi/cells.ts:75        | RS:groups/noise/voronoi/cells.rs:13       | 30/30                 | same                                 |
| std-voronoi-edges           | TS:groups/noise/voronoi/cells.ts:146       | RS:groups/noise/voronoi/cells.rs:14       | 44/45                 | Rust fewer lattice calls (section 4) |
| std-voronoi-radius          | TS:groups/noise/voronoi/cells.ts:220       | RS:groups/noise/voronoi/cells.rs:15       | 20/20                 | same                                 |
| std-voronoi-smooth          | TS:groups/noise/voronoi/cells.ts:265       | RS:groups/noise/voronoi/cells.rs:16       | 46/46                 | same                                 |
| std-voronoi-distance        | TS:groups/noise/voronoi/metric.ts:47       | RS:groups/noise/voronoi/metric.rs:11      | 14/14                 | same                                 |
| std-voronoi-bisector        | TS:groups/noise/voronoi/metric.ts:71       | RS:groups/noise/voronoi/metric.rs:12      | 119/119               | same                                 |
| std-voronoi-texture         | TS:groups/noise/voronoi/texture.ts:40      | RS:groups/noise/voronoi/texture.rs:16     | 60/60                 | same                                 |
| std-fractal-voronoi         | TS:groups/noise/voronoi/texture.ts:173     | RS:groups/noise/voronoi/texture.rs:17     | 110/110               | same                                 |
| std-gradient-noise-1d       | TS:groups/noise/simplex/lattices.ts:37     | RS:groups/noise/simplex/lattices.rs:13    | 17/17                 | same                                 |
| std-opensimplex-2d          | TS:groups/noise/simplex/lattices.ts:66     | RS:groups/noise/simplex/lattices.rs:14    | 125/125               | same                                 |
| std-opensimplex-3d-half     | TS:groups/noise/simplex/lattices.ts:141    | RS:groups/noise/simplex/lattices.rs:15    | 87/87                 | same                                 |
| std-opensimplex-3d          | TS:groups/noise/simplex/lattices.ts:206    | RS:groups/noise/simplex/lattices.rs:16    | 17/15                 | Rust fewer nodes (section 4)         |
| std-opensimplex-4d          | TS:groups/noise/simplex/lattices.ts:274    | RS:groups/noise/simplex/lattices.rs:17    | 187/187               | same                                 |
| std-lattice-gradient        | TS:groups/noise/simplex/kernel.ts:17       | RS:groups/noise/simplex/kernel.rs:14      | 82/77                 | Rust fewer nodes (section 4)         |
| std-simplex-kernel          | TS:groups/noise/simplex/kernel.ts:90       | RS:groups/noise/simplex/kernel.rs:15      | 17/17                 | same                                 |
| std-opensimplex-orientation | TS:groups/noise/simplex/orientation.ts:163 | RS:groups/noise/simplex/orientation.rs:11 | 143/143               | same                                 |
| std-opensimplex-noise       | TS:groups/noise/simplex/texture.ts:38      | RS:groups/noise/simplex/texture.rs:18     | 15/15                 | same                                 |
| std-noise-distortion        | TS:groups/noise/simplex/texture.ts:76      | RS:groups/noise/simplex/texture.rs:19     | 38/38                 | same                                 |
| std-octave-shift            | TS:groups/noise/simplex/texture.ts:128     | RS:groups/noise/simplex/texture.rs:20     | 7/7                   | same                                 |
| std-fractal-noise-octaves   | TS:groups/noise/simplex/texture.ts:198     | RS:groups/noise/simplex/texture.rs:21     | 79/79 (edges 134/133) | minor, not traced (section 3)        |
| std-fractal-noise           | TS:groups/noise/simplex/texture.ts:378     | RS:groups/noise/simplex/texture.rs:22     | 34/34                 | same                                 |
| std-luma                    | TS:groups/motion/luma.ts:6                 | none                                      | 3                     | TS only                              |
| std-previous-frame          | TS:groups/motion/index.ts:11               | none                                      | 5                     | TS only                              |
| std-image-gradient          | TS:groups/motion/index.ts:35               | none                                      | 172                   | TS only                              |
| std-warp                    | TS:groups/motion/index.ts:91               | none                                      | 12                    | TS only                              |
| std-flow-error              | TS:groups/motion/index.ts:119              | none                                      | 13                    | TS only                              |
| std-flow-wheel              | TS:groups/motion/flow.ts:20                | none                                      | 18                    | TS only                              |
| std-flow-to-color           | TS:groups/motion/flow.ts:53                | none                                      | 15                    | TS only                              |
| std-flow-legend             | TS:groups/motion/flow.ts:77                | none                                      | 22                    | TS only                              |
| std-motion-arrows           | TS:groups/motion/flow.ts:101               | none                                      | 143                   | TS only                              |
| std-sample-cubic            | TS:groups/motion/optical-flow.ts:35        | none                                      | 305                   | TS only                              |
| std-lucas-kanade-step       | TS:groups/motion/optical-flow.ts:86        | none                                      | 467                   | TS only                              |
| std-optical-flow            | TS:groups/motion/optical-flow.ts:295       | none                                      | 56                    | TS only                              |

Totals: 52 shared, 12 TS only, 0 Rust only.

---

## 2. Missing in Rust

All 12 are absent from `RS:crates/stdlib/src/groups/` (`groups/mod.rs:15` `all()` has no motion module) and from the Rust library JSON. Each is a complete group in TS:

1. `std-luma`: `TS:packages/core/scripts/stdlib/groups/motion/luma.ts:6`. Also exports `CLAMP` (luma.ts:4), used by the others.
2. `std-previous-frame`: `TS:.../groups/motion/index.ts:11`. Needs a simulation zone (`g.simulation`, `TS:.../builder.ts:763-775`).
3. `std-image-gradient`: `TS:.../motion/index.ts:35`. Needs `textureSize`, `sampleTexture` with a level input, and `luma` (calls `std-luma`).
4. `std-warp`: `TS:.../motion/index.ts:91`.
5. `std-flow-error`: `TS:.../motion/index.ts:119`. Calls `std-luma` and `std-warp`.
6. `std-flow-wheel`: `TS:.../motion/flow.ts:20`. Calls `std-color` (hsv mode).
7. `std-flow-to-color`: `TS:.../motion/flow.ts:53`. Calls `std-flow-wheel`.
8. `std-flow-legend`: `TS:.../motion/flow.ts:77`. Calls `std-flow-wheel`.
9. `std-motion-arrows`: `TS:.../motion/flow.ts:101`. Uses `g.repeat(9, ...)` over `std-lattice-neighbor` (flow.ts:134-135) and a 9-iteration sampling loop.
10. `std-sample-cubic`: `TS:.../motion/optical-flow.ts:35`. Helper, `helpers("Motion")`.
11. `std-lucas-kanade-step`: `TS:.../motion/optical-flow.ts:86`. Needs `renderTexture` with `rgba16float`/`rgba32float` formats (optical-flow.ts:180-192, 232-238, 280-288) and `load-texel` (optical-flow.ts:117-118), plus nested repeats.
12. `std-optical-flow`: `TS:.../motion/optical-flow.ts:295`. Needs `repeatPasses` with a sized, frame-valued item (optical-flow.ts:350-385) and `renderTexture` with `mips: true` (optical-flow.ts:330-339).

Builder primitives missing in Rust that block 1-12 (`TS:packages/core/scripts/stdlib/builder.ts`):

- `repeatPasses` (`:710-723`), Rust has only `repeat` (`RS:crates/stdlib/src/builder/group.rs:1034`).
- `simulation` (`:763-775`). No Rust method.
- `renderTexture` with `format`, `mips`, `scale`/`pixels`/`like` (`:730-755`). No Rust method. Rust `group.rs` has no `render` or `pass` symbol at all (grep).
- Zone item `size` (`PassItem`, `:84-90`, applied at `:803-812`) and item `format` (`:793`). Not in Rust's `RepeatItem` (`group.rs:607-627`).
- The shader-graph side does support these (`shader-graph/src/zones.rs`, `shader-graph/src/nodes/render_texture.rs`), so the gap is the Rust builder only.

Also missing in Rust, not tied to motion: nothing else. Every shared group above has its inputs, outputs and defaults present in Rust.

Test-side gap: the TS motion tests `TS:packages/core/src/library/motion.test.ts` (853 lines: Luma :140, Image Gradient :174, Warp :210, Previous Frame :279, Flow to Color :348, Flow Legend :401, and more) have no Rust equivalent. The Rust `tests/cpu.rs` evaluates CPU-capable groups only and has 40 golden files (`RS:crates/stdlib/tests/golden/`), none for motion.

---

## 3. Different behaviour / algorithm

Each item: which side is better and why. "Nodes" are JSON node counts.

### 3a. std-box-blur: different structure. TS is better.

- TS: `TS:groups/blur/index.ts:112-137`. One `repeatPasses` zone runs `iterations` times over `box-blur-once` (`:128-134`). JSON 5 nodes (1 call, 1 zone pair, output). Iteration count is a runtime frame value; only the iterations asked for are rendered.
- Rust: `RS:groups/blur/mod.rs:154-191`. Unrolls `MAX_ITERATIONS = 8` (`:31`, `:168-181`) into 8 `box-blur-once` calls and an `index_switch` (`:182-185`). JSON 24 nodes, 8 group-call nodes. All eight stages are reachable through the switch, so the plan has them regardless of the count; I did not confirm whether codegen prunes unselected cases.
- Consequence: Rust caps iterations at 8 (`mod.rs:163`, `.max(8)`). TS sets no max on the pass input (`index.ts:122-125`); `model-zones.ts:107` gives `maxIterations` only to `repeat` zones, not pass zones.
- Rust's `.compiled()` on Iterations (`mod.rs:164`) is needed only because of the switch; TS doesn't need it.

### 3b. std-color (Color group): Rust better on nodes, same output

- Rust HSV path has no pack/unpack: `RS:groups/color/mod.rs:120-149` takes `hue`, `saturation`, `value` directly. TS builds `g.vec("vec3f", hue, sat, value)` and splits it again (`TS:color.ts:406-428`). Histogram: TS declare 8 / separate-vector 2; Rust declare 7 / separate-vector 1. Rust saves one declare and one split.
- The rest (RGB, OKLch via `std-oklch-gamut-map`, mode match, alpha) is the same structure.

### 3c. std-oklch-gamut-map: Rust better, one display-gamut clip fewer per search step

- TS, in each of the 16 chroma-search steps: `in-display-gamut` is a group call (`TS:color.ts:317`), which clips (`display-gamut-clip`, see `:245-256`). Then `clipsUnnoticed` clips again (`TS:color.ts:284`). So 2 clips per step.
- Rust: one `clip` per step (`RS:groups/color/gamut.rs:117`), used for both the in-gamut check (`:118-119`) and the close check (`:120`). The comment at `gamut.rs:115-116` states the sharing.
- Effect: 16 fewer `display-gamut-clip` nodes-worth of work per instance. JSON: TS 58 nodes, 9 node-group calls (including the in-display-gamut call); Rust 60 nodes, 8 group calls, 1 extra distance and 1 extra compare inlined. Node count rises in Rust but the expensive op count falls. Node count is therefore not a cost measure here.

### 3d. std-gaussian-blur-1d / -2d: Rust better, one `negate` per tap removed

- TS: the per-tap weight is `exp(negate(div(mul(k,k), twoVariance)))` (`TS:groups/blur/kernel.ts:83`), a negate inside the tap body, plus a second negate in the floor (`:80`). JSON: 2 negates (1d), 4 (2d).
- Rust precomputes `negative_two_variance` once (`RS:groups/blur/kernel.rs:68-69`, comment at `:66-68` on why this is bit-exact), then per tap `div(squared, negative_two_variance)` (`:96`). JSON: 1 negate (1d), 2 (2d). Per-tap ALU saving of one op in each kernel tap, for every blur tap in the shader.
- Output identical (IEEE negation is exact, per the Rust comment).

### 3e. std-lattice-gradient: Rust better, shared `turn` results

- TS `turn` is a closure creating a new `mul` each call (`TS:groups/noise/simplex/kernel.ts:30`). It's called twice per use (cos and sin in `plane`, `:33`; `hyper`, `:77-80`), so `turn(x)`, `turn(y)`, `turn(z)` are each multiplied twice. Histogram: mul TS 17 / Rust 14; declare 16 / 13.
- Rust computes `angle` once (`RS:groups/noise/simplex/kernel.rs:40`), and `phi`, `psi` once (`:94-95`).
- TS also builds more constant `declare` nodes; I did not trace all 3 extra declares back to source lines. The mul sharing alone is 3 nodes.
- Reroutes: TS 10, Rust 11 (one more fan-out reroute on the Rust side). Net: Rust 77 nodes, TS 82.

### 3f. std-opensimplex-3d: Rust better, no seed-salt add for copy 0

- TS `copySeed(g, seed, 0)` still builds `add(seed, constant(i32, 0))` (`TS:groups/noise/simplex/kernel.ts:132-139`; the number branch at `:134-136` doesn't skip 0). Used at `TS:groups/noise/simplex/lattices.ts:213-216` for copy 0.
- Rust returns the seed unchanged for index 0 (`RS:groups/noise/simplex/kernel.rs:173-174`). Histogram: declare TS 3 / Rust 2; add TS 4 / Rust 3. 17 vs 15 nodes. Output identical (adding 0).

### 3g. std-voronoi-edges: Rust better, one fewer lattice-neighbour call

- TS: `closestBisector` calls `neighbors(2)` (a `latticeNeighbor` count call) for each of F1 and F2, because the count lives inside the helper (`TS:groups/noise/voronoi/cells.ts:161`, helper defined `:118-120`). Result: 4 `lattice-neighbor` group calls (JSON), 8 node-group calls total.
- Rust computes `bisector_count` once outside the closure (`RS:groups/noise/voronoi/cells.rs:226-228`, closure at `:229`), so F1 and F2 share it. JSON: 3 `lattice-neighbor` calls, 7 node-group calls. Rust has one extra `group-input` boundary node (3 vs TS 2) and one extra reroute (11 vs 10): net 45 vs 44 nodes. Fewer group calls is the cost-relevant change.

### 3h. std-fractal-noise-octaves: small difference, not traced

- Same node counts for calls (`std-fractal-octave` 2, `std-octave-shift` 1, `std-opensimplex-noise` 1). Histogram: TS mul 13 / Rust mul 12; reroute 19 / 20; edges 134 / 133. I did not find the source of the one-mul difference. Treat as unresolved.

### 3i. Other differences (no efficiency change)

- Edge modes and enum variants are identical everywhere I checked (`fixtures` and the signature compare).
- The rest of the 52 shared groups have identical node types and counts. Only ids, handle ids, explicit `type` on outputs (Rust writes `"type"` on every output, TS omits it when inferred), and type-variable ids differ.

---

## 4. Rust better

1. Gaussian blur 1D and 2D: negation hoisted out of the per-tap work (`RS:groups/blur/kernel.rs:66-72`, `:96`). One fewer `negate` per tap (section 3d).
2. Color's HSV path avoids the vec3 pack/unpack (`RS:groups/color/mod.rs:120-149`) (section 3b).
3. OKLch gamut map shares the clip between the in-gamut check and the close check (`RS:groups/color/gamut.rs:115-120`). Saves one `display-gamut-clip` per chroma-search step, times 16 (section 3c).
4. Lattice gradient computes each `turn(...)` once (`RS:groups/noise/simplex/kernel.rs:40`, `:94-95`) (section 3e).
5. OpenSimplex 3D skips the zero seed salt for copy 0 (`RS:groups/noise/simplex/kernel.rs:173-174`) (section 3f).
6. Voronoi edges shares the neighbour count between F1 and F2 (`RS:groups/noise/voronoi/cells.rs:226-228`) (section 3g).
7. Build correctness: Rust always validates WGSL with naga, a linked dependency (`RS:crates/stdlib/src/validate.rs:34-37`). TS validates only if a `naga` binary is found, and otherwise prints a warning and skips (`TS:packages/core/scripts/stdlib/build.ts:158-159`, `:228`).
8. Ref rewriting: Rust `update_refs` rewrites refs to rebuilt groups in undescribed library files and in `crates/app/scenes/*.json` (`RS:crates/stdlib/src/files.rs:172`, AGENTS.md "Running"). TS only prints `stale: ...` warnings (`TS:build.ts:382-395`, `:455`) and leaves refs dangling.
9. Ref tests: Rust `tests/refs.rs` checks that refs inside a scene bundle follow the latest version. TS has no equivalent test.

Rust is not better on box blur (3a), on motion (no port at all), or on id stability (section 6).

---

## 5. Rust-only / obsolete

Rust-only (not in TS):

- `RS:crates/stdlib/src/layout.rs:140-173` `layout_measured`, which runs the editor's `--layout-project` binary. TS has the equivalent in-browser flow (`TS:build.ts:271-306`), but Rust does it without a browser or a dev server. See section 6.
- `RS:crates/stdlib/src/files.rs:172` `update_refs` and `:293` `rename_in_bundle` (scene bundles).
- `RS:crates/stdlib/tests/cpu.rs` golden files (40 `.txt` files in `RS:crates/stdlib/tests/golden/`). TS has no CPU golden test.
- `RS:crates/stdlib/tests/refs.rs`.
- `RS:crates/stdlib/src/builder/ids.rs` (SHA-256 based ids) and `shader-graph/src/library.rs:440-461` (`version_of`, sorted-key SHA-256) which replace TS `stableId` and `cyrb53`.

Obsolete on the TS side:

- `TS:packages/core/scripts/archive-stdlib.ts` (called from `build.ts:454`) and `TS:packages/core/src/library/versions/` (64 directories/copies of the current JSON, indexed by `versions/index.ts`). `TS:packages/core/src/library/index.ts:80` sets `ARCHIVED_VERSIONS_ENABLED = false`, so the archive keeps only the current version of each file: it holds nothing older. Dead weight; not needed for a Rust rebuild.
- `TS:packages/core/src/fixtures/nodes.test.ts` and `fixtures/nodes/*.json` (64 `std-*.json` tables): consumed only by TS tests. Once the builder moves to Rust, these become the cross-check data, not a runtime input. See section 7.
- TS `groups.test.ts` (`TS:packages/core/scripts/stdlib/groups.test.ts`) is the drift test; it is replaced by Rust `tests/descriptions.rs`.
- TS `build.ts` `register()` (`:362-380`) and `layoutInBrowser` (`:271-306`) are not needed once Rust owns the build.

---

## 6. Builder and CLI differences

### 6a. Builder API

| Topic             | TS (`packages/core/scripts/stdlib/builder.ts`)                                                     | Rust (`crates/stdlib/src/builder/`)                                                                                                   |
| ----------------- | -------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| Declare a group   | `group({id,name,aliases,category,section,searchSection,inputs,outputs,build,widget})` (`:125-129`) | `GroupSpec::new(id,name,category,&inputs,&outputs,build)` then `.aliases()`, `.section()`, `.helper()`, `.widget()` (`spec.rs:47-89`) |
| Helper placement  | `helpers(...path)` spreads `section` and `searchSection` (`:135-137`)                              | `.helper(path)` (`spec.rs:81`)                                                                                                        |
| Input/output keys | Const-generic `I`/`O` kept in types; `call()` requires the target's type (`:663-680`)              | `&str` keys; checked at build time (`build.rs`, `build.ts:52-78` is the TS equivalent)                                                |
| Node operators    | Generated per node type from the registry, typed (`:271-273`, `:829-843`)                          | String-named: `g.op("mul", (a, b))` (`group.rs:824`), with `g.node(type)` builder (`:819`). Checked at add time (AGENTS.md)           |
| Calls             | `g.call(spec, {key: operand})` returns `{outKey: Ref}` (`:663-680`)                                | `g.call("std-id").input(k, v).add().out(k)` (`group.rs:829`)                                                                          |
| Repeat zone       | `repeat` (`:687-703`)                                                                              | `repeat` (`group.rs:1034`)                                                                                                            |
| Pass repeat       | `repeatPasses` with sized, formatted items (`:710-723`)                                            | none                                                                                                                                  |
| Simulation        | `simulation` (`:763-775`)                                                                          | none                                                                                                                                  |
| Render texture    | `renderTexture` with formats, `mips`, `scale/pixels/like` (`:730-755`)                             | none                                                                                                                                  |
| Sized zone items  | `PassItem.size` (`:84-90`, `:800-812`)                                                             | none                                                                                                                                  |
| Enums             | `enum(key, variants, initial, options)` with `variantsBy`/`typeOwner` (`:509-530`)                 | `enum_input(key, Input::enumeration(...))` plus `variants_by`/`type_owner` (`interface.rs:116-185`)                                   |
| Ids               | `stableId` = SHA-1 of `"<group>/node/<n>"`, node count order (`:177-186`, `:335`)                  | SHA-256 of `group/side/key` (`ids.rs`); node/link ids also salted by a fingerprint of the content (`build.rs:74-86`, builds twice)    |
| Versions          | `libraryVersion` = cyrb53, 14 hex digits (`TS:packages/core/src/library/version.ts:1-49`)          | `version_of` = SHA-256 truncated to 8 bytes, 16 hex (`shader-graph/src/library.rs:213`, `:440-461`)                                   |

Consequences:

- Ids: TS ids are stable as long as the node creation order is. Rust renews every node and link id of a group whenever its content changes (AGENTS.md "Describing a group"). Both are defensible; Rust's makes multi-version projects safer but churns diffs.
- Typing: TS catches wrong keys and operator arguments at compile time. Rust catches them at build time (collected errors, `builder/error.rs`). Rust's builder cannot be typed the same way without generated bindings.

### 6b. CLI

| Topic            | TS (`bun run stdlib:build`, `build.ts:5`)                                                                                                                                                                                              | Rust (`cargo run -p stdlib`, `main.rs`)                                                                                                                              |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Ids / rebuild    | positional ids; `--all`; only groups whose file drifted (`build.ts:417-419`)                                                                                                                                                           | same (`main.rs:58-67`)                                                                                                                                               |
| `--dry`          | validates, prints the list, no writes; skips browser layout (`build.ts:437`)                                                                                                                                                           | validates and reports; no writes; but `--measured` still runs the editor (the measured layout runs before the write check in `main.rs`)                              |
| Layout           | estimated headless (`layoutHeadless`, `build.ts:242`) then browser layout always unless `--dry` (`:436-441`), which needs the dev server at `http://localhost:5173/editor` (`:264`) and a human to open the printed URL or `--browser` | estimated by default (`layout.rs:90`), measured only with `--measured` via the built editor (`--app`) or `cargo run -p webgpu-nodes --release` (`layout.rs:111-155`) |
| Format           | `bun fmt` on outputs (`build.ts:450-453`)                                                                                                                                                                                              | JSON writer in `json.rs` (tabs, scalar arrays on one line, whole floats as ints)                                                                                     |
| New file         | `register()` edits `library/index.ts` (`build.ts:362-380`)                                                                                                                                                                             | manual: add the file to `SOURCES` in `shader-graph/src/library.rs:13` (AGENTS.md "Modules")                                                                          |
| Archive          | `archive-stdlib.ts` (`build.ts:454`)                                                                                                                                                                                                   | none; `OLDER_SOURCES` empty (`library.rs:208`)                                                                                                                       |
| Validation       | naga binary, optional (`build.ts:158-159`)                                                                                                                                                                                             | naga crate, always (`validate.rs:34-37`)                                                                                                                             |
| Drift test       | `groups.test.ts`, one `it` per group (bun test)                                                                                                                                                                                        | `tests/descriptions.rs`, one test for all groups                                                                                                                     |
| Unknown ids      | error + usage (`build.ts:412-416`)                                                                                                                                                                                                     | `bail!` (`main.rs:37-45`)                                                                                                                                            |
| Stale dependents | warn only (`build.ts:382-395`)                                                                                                                                                                                                         | rewrite refs (`files.rs:172`)                                                                                                                                        |

### 6c. Library JSON versions and hashes

- No hash matches across the two sides, because ids differ (section 6a). Example: `std-box-blur-once` TS `@0b8c499ff148ae`, Rust `@5e339a7ba0134ddd` (`TS:.../library/index.ts` vs the Rust JSON). `std-color`'s dependency on `std-oklch-gamut-map` is `@0e6af553bf5b51` (TS) and `@fffd28697c9c66a8` (Rust). These differences follow from the algorithm differences (3c) and from the id scheme.
- Hash length differs: TS 14 hex, Rust 16 hex.

### 6d. Agreement tables

- `fixtures/nodes/std-*.json` has 64 files, one per TS group (`fixtures/nodes/`). Structure: `cases` (exact values) and `sweeps` (UV sweeps with tolerances), read by `TS:packages/core/src/fixtures/nodes.test.ts:21`. Several groups have none (e.g. std-box-blur, std-gaussian-blur, std-optical-flow, std-motion-arrows, std-image-gradient).
- Rust reads none of them. `RS:crates/stdlib/tests/cpu.rs` uses its own golden text files (40 files) for the CPU-capable groups. Two verification systems now cover the same groups differently.

---

## 7. Porting notes

1. Decide the id and version scheme before rebuilding in Rust. The current Rust scheme (content-fingerprint-salted SHA-256 ids) differs from TS (node-order SHA-1 ids, cyrb53 versions). Either choice is fine (pre-alpha, no compatibility), but the rebuilt JSON will not match the current TS files byte-for-byte whichever is chosen.
2. Port the motion groups to Rust. Needs first: `repeat_passes`, `simulation`, `render_texture` (formats, mips, scale/pixels/like), sized items in `RepeatItem`, and `texture_size`/`load_texel` via generic `op` (already possible). The shader-graph side already supports all of it (`shader-graph/src/zones.rs`, `shader-graph/src/nodes/render_texture.rs`).
3. Replace the Rust `box_blur` 8-stage unroll with a pass-repeat zone (3a). Keep the Rust blur kernels (3d) and drop the iteration max. Confirm the editor's pass zones accept an uncapped iteration count, or set one deliberately.
4. Carry the Rust efficiency changes back into TS if TS is still used for anything in the meantime: 3c (clip sharing), 3d (negation hoisting), 3e (shared turns), 3f (copy-0 salt), 3g (shared neighbour count). TS only needs this if the TS builder stays alive; the plan says it moves to Rust.
5. Port the TS motion tests (`motion.test.ts`, 853 lines) into Rust, or into the fixture tables consumed by a Rust reader. Right now nothing in Rust checks motion.
6. Decide what consumes `fixtures/nodes/*.json` after the move. Either Rust reads them (a new test in `crates/stdlib/tests/`) or they're retired in favour of goldens. Leaving both is duplicate work.
7. Remove `packages/core/src/library/versions/`, `archive-stdlib.ts` and `ARCHIVED_VERSIONS_ENABLED` (obsolete in TS, section 5), together with the TS builder, once Rust covers the 12 motion groups.
8. Automate new-file registration in Rust (`SOURCES` in `shader-graph/src/library.rs:13`), which TS does via `register()` (`build.ts:362-380`).
9. Layout: keep the Rust default (estimated) and make `--dry` skip measured layout too, so a dry run never starts the editor.
10. Gaussian blur 2D (118 nodes) runs a nested repeat of up to 129 x 129 taps per axis at the 64-tap cap (`RS:groups/blur/kernel.rs:25`, `:200-288`). Worth checking against GPU time in the preview before the motion port reuses the pattern.
11. Ids, input/output keys, labels, types, ranges and defaults match between TS and Rust for all 52 shared groups (signature compare). Aliases, sections and categories were not compared exhaustively. Any Rust port of the motion groups should carry the TS aliases, e.g. `std-optical-flow` "Motion Estimation", "Lucas Kanade" (`TS:.../optical-flow.ts:298-304`).

Scratch files in `/private/tmp/claude-501/-Volumes-T7WA-GitHub-webgpu-nodes/e1b1be7d-ee2e-4922-9b66-643d126d2286/scratchpad/diff/` (`cmp.py`, `hist.py`, `od.py`, `iface.py`, `iface2.py`) produced the counts above. They read the two library directories and write nothing else.

> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 07: Native node library, TS core vs Rust port

Scope: TS `packages/core/src/nodes/*`, `color/*`, `curve/*`, `ramp/*` against Rust `webgpu-nodes-gpui/crates/shader-graph/src/nodes/*` and `crates/graph-math/src/{color,curve,ramp}*`. Read-only. Nothing was compiled or run; statements are from reading the source. Stdlib groups are out of scope.

Path prefixes used below:

- TS = `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/`
- RS = `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/`

---

## 1. Node table

Status: `match` = same id, sockets, options, defaults, labels, categories and WGSL shape as read. Other entries name the difference (details in sections 2 and 3).

| TS id                                   | Rust id                                 | Status                                                           |
| --------------------------------------- | --------------------------------------- | ---------------------------------------------------------------- |
| declare                                 | declare                                 | match                                                            |
| uv                                      | uv                                      | match                                                            |
| time                                    | time                                    | match                                                            |
| delta                                   | delta                                   | match                                                            |
| resolution                              | resolution                              | match                                                            |
| add                                     | add                                     | match (CPU integer path, §3 D1 note)                             |
| sub                                     | sub                                     | match                                                            |
| mul                                     | mul                                     | match                                                            |
| div                                     | div                                     | match                                                            |
| mod                                     | mod                                     | match                                                            |
| negate                                  | negate                                  | match                                                            |
| mix                                     | mix                                     | match                                                            |
| smoothstep                              | smoothstep                              | match                                                            |
| abs                                     | abs                                     | match                                                            |
| min                                     | min                                     | match (NaN handling differs, §3 D3)                              |
| max                                     | max                                     | match (NaN handling differs, §3 D3)                              |
| step                                    | step                                    | match                                                            |
| clamp                                   | clamp                                   | match                                                            |
| pow                                     | pow                                     | match                                                            |
| curve                                   | curve                                   | CPU solver differs from shader parity, §3 D4                     |
| sin, cos, tan, atan, atan2              | sin, cos, tan, atan, atan2              | match                                                            |
| floor, ceil, fract, round               | floor, ceil, fract, round               | match                                                            |
| sign                                    | sign                                    | CPU differs on zero sign, §3 D2                                  |
| log, exp, sqrt                          | log, exp, sqrt                          | match                                                            |
| dot, distance, length, normalize, cross | dot, distance, length, normalize, cross | match                                                            |
| reflect                                 | reflect                                 | WGSL match; **no CPU in Rust**, §2 M1                            |
| separate-vector                         | separate-vector                         | match                                                            |
| component-count                         | component-count                         | match                                                            |
| compare                                 | compare                                 | match                                                            |
| switch                                  | switch                                  | match                                                            |
| boolean-math                            | boolean-math                            | match                                                            |
| not                                     | not                                     | match                                                            |
| reduce-boolean                          | reduce-boolean                          | match                                                            |
| fallback                                | fallback                                | match                                                            |
| match                                   | match                                   | match                                                            |
| index-switch                            | index-switch                            | match                                                            |
| width-switch                            | width-switch                            | match                                                            |
| bitwise, bitwise-not, bit-shift         | bitwise, bitwise-not, bit-shift         | match                                                            |
| to-float                                | to-float                                | match                                                            |
| to-int                                  | to-int                                  | CPU wrong for integer sources, §3 D1                             |
| to-uint                                 | to-uint                                 | CPU wrong for integer sources, §3 D1                             |
| to-bool                                 | to-bool                                 | match                                                            |
| color-ramp                              | color-ramp                              | match (see §3 D7 for single-stop path, §6 for number formatting) |
| display-gamut-clip                      | display-gamut-clip                      | match                                                            |
| image                                   | image                                   | match                                                            |
| video                                   | video                                   | match                                                            |
| sample-texture                          | sample-texture                          | match (alpha line always emitted, harmless)                      |
| texture-size                            | texture-size                            | match                                                            |
| load-texel                              | load-texel                              | match                                                            |
| render-texture                          | render-texture                          | match (Rust validates item format, §4 R4)                        |
| reroute                                 | reroute                                 | match                                                            |
| custom-wgsl                             | custom-wgsl                             | match (Rust adds duplicate-socket check, §4 R3)                  |
| layout-frame                            | layout-frame                            | match                                                            |
| frag-output                             | frag-output                             | match                                                            |
| node-group                              | node-group                              | match except missing-group label and frame flags, §2 M2, M3      |
| test-invalid-wgsl                       | test-invalid-wgsl                       | match                                                            |
| test-runtime-error                      | test-runtime-error                      | match                                                            |
| group-input                             | group-input                             | match (frame flag gap, §2 M2)                                    |
| group-output                            | group-output                            | match                                                            |
| repeat-input, repeat-output             | repeat-input, repeat-output             | zone ids equal (zones.rs:30-31), not reviewed here               |
| simulation-input, simulation-output     | simulation-input, simulation-output     | zone ids equal (zones.rs:32-33), not reviewed here               |
| pass-repeat-input, pass-repeat-output   | pass-repeat-input, pass-repeat-output   | zone ids equal (zones.rs:34-35), not reviewed here               |

Ids present only in Rust: none. Registry order matches (TS `registry.ts:26-124`, Rust `nodes/mod.rs:57-107`). Labels, aliases, categories, option labels and enum variant labels were compared one by one and match, apart from the missing-group label (§2 M3). Socket ids, labels and order match for every node. Defaults match, including `curve` (`factor` 1, `value` 0, linear curve), `color-ramp` (factor 0.5, stops black to white), `index-switch` (2 cases), `render-texture` (scale 1, 256 px), `custom-wgsl` (`uv`→`color`, default code).

---

## 2. Missing in Rust

- **M1. `reflect` has no CPU implementation.** TS `vector.ts:90-110` has a `cpu`. Rust declares the descriptor at `nodes/standard.rs:424-430` but `nodes/cpu.rs:183-352` (`standard_cpu`) has no `"reflect"` arm, so the node is CPU-less. Frame values or any CPU path that reads it will not match TS. Check how a missing CPU is handled before relying on it.
- **M2. Group inputs get no `frame` flag.** TS `nodes/groups.ts:111-115` takes a `frames` set, and `groups.ts:152-156` sets `frame: true` on group node inputs that need a frame value, computed by `graph/frame-handles.ts:35-…` (`frameHandleIds`: reroutes, CPU nodes, repeat zones, nested groups, texture handles). Rust `nodes/dynamic.rs:393-446` (`build_group_descriptor`) sets no frame flags and takes no such set. A search of `shader-graph/src` for `frame_handle`, `frameHandle` and `reaching` found no equivalent. If the analysis lives elsewhere, it is not in the node descriptor path and should be confirmed.
- **M3. Missing-group descriptor differs.** TS `groups.ts:120-133` labels it `"⚠ Missing group"` and calls `console.warn` with the node id and definition ref. Rust `nodes/dynamic.rs:395-400` labels it `"Missing group"` with no warning.
- **M4. Conversion CPU lacks the source type.** TS `nodes/builders.ts:228-235` calls `convert(value, ctx.inputTypes.e, ctx.outputType)`, which is the WGSL conversion rule for the input's own type. Rust `nodes/builders.rs:245-251` calls `coerce(&rounded, ctx.output_type)`, which has no source type. This is a behaviour gap as well as a missing input; see §3 D1.
- **M5. `hidesLinks` is not in the core.** TS `nodes/misc.ts:11-13` defines the predicate. Rust has it only in the app, `RS/app/src/editor.rs:2299-2301` (`hides_links_reroute`). AGENTS.md says graph rules belong in core, so the rule is outside the core in Rust.

Nothing else was missing from the node descriptors: socket sets, enum variants, setting options, data fields (`cases`, `items`, `sockets`, `ramp`, `curve`, `code`, `settings`, `values`) and widgets all have Rust counterparts. The graph-math colour, ramp and curve operations (edit, evaluate, flip, distribute, insert, presets, hex, OKLch, gamut) all have counterparts.

---

## 3. Different behaviour

For each item, "more correct" means the side that matches WGSL semantics or the stated intent in the source.

- **D1. Integer and float conversions on the CPU (to-int, to-uint, and any coerce to an integer kind).**
    - TS `nodes/builders.ts:228-236` converts using the input's type. `nodes/cpu.ts:66-70` (`convert`) implements WGSL: f32 to integer saturates (`cpu.ts:40-44`), integer to integer wraps (`cpu.ts:53-57`, `n | 0` and `n >>> 0`).
    - TS `cpu.ts:27-38` (`asKind`, used by `coerce` with no source type) wraps integers as WGSL does, but for f32 values it wraps instead of saturating. This path is reached only when `coerce` is called without a source type on an f32 value, which the node set mostly avoids.
    - Rust `nodes/builders.rs:245-251` calls `coerce` with no source. `nodes/cpu.rs:52-59` (`as_kind`) saturates integers (`n as i32`, `n as u32`) and its doc says so. For integer sources this is wrong: a u32 value of 3e9 converted to i32 gives 2147483647 in Rust but -1294967296 in WGSL and TS. An i32 of -1 converted to u32 gives 0 in Rust but 4294967295 in WGSL and TS.
    - **TS is more correct** for these cases. Rust saturating is right only for f32 sources, and the CPU path does not know the source type.
- **D2. `sign` of zero.** TS `nodes/math.ts:56-61` maps zero (including -0) to +0, with a comment that WGSL `sign` does not keep the sign of zero. Rust `nodes/cpu.rs:83-90` returns `n` for zero, so -0.0 stays -0.0. **TS is more correct.**
- **D3. `min` and `max` with NaN.** TS `nodes/math.ts:80-89` uses `Math.min` and `Math.max`, which propagate NaN. Rust `nodes/cpu.rs:201-202` uses `f64::min` and `f64::max`, which ignore a NaN operand. WGSL leaves NaN behaviour to the implementation. Neither is clearly more correct; pick one deliberately.
- **D4. Curve parameter solve (CPU and shader).**
    - TS `curve.ts:30-34` says `CURVE_SOLVE_STEPS` is "shared with the shader, so both agree". `curve.ts:90-104` (`segmentParameter`) runs 16 Newton steps inside a bisection bracket. The same algorithm is in the WGSL `SEGMENT_SOURCE` at `nodes/curve.ts:11-31`. CPU and GPU match by construction.
    - Rust `RS/crates/graph-math/src/curve.rs:126-163` (`segment_parameter`) solves the cubic in closed form with kurbo's `solve_cubic`/`solve_quadratic` and keeps the root nearest a linear guess. Rust `shader-graph/src/nodes/curve.rs:10-12` and `curve.rs:26` still emit the 16-step Newton solver into WGSL, so the CPU is now exact while the GPU is approximate. The mismatch is small (the Newton tolerance is 1e-7 on the error), but it breaks the parity contract the TS code is built around.
    - **Rust CPU is more accurate; TS keeps CPU and GPU identical.** For this project's stated rule that the CPU must mirror the shader (see `ramp.ts:14-15` and `ramp.rs:12-13`), TS is the correct design. Either keep the Newton solve on the CPU, or move the shader to the closed form too.
- **D5. Ramp stop id length.** TS `ramp/ramp.ts:72-74` accepts `stop-` followed by 1 to 9 digits, with no comment giving a reason. Rust `RS/crates/graph-math/src/ramp.rs:74-77` accepts any number of digits, and its test `ramp.rs:818-824` asserts that `stop-1234567890` is valid. The two disagree on ids of 10 or more digits. Neither has a documented reason for its choice.
- **D6. Reroute loops when resolving the fallback handles.**
    - TS `nodes/logic.ts:282-290` recurses through reroutes without a cycle guard. A loop of reroutes would recurse without bound.
    - Rust `nodes/dynamic.rs:333-343` stops at depth 64.
    - **Rust is more correct**, provided graphs with reroute loops are reachable; the validation code was not checked for this.
- **D7. Single-stop ramp evaluation.**
    - TS `ramp/ramp.ts:357` returns the stop's colour unchanged.
    - Rust `ramp.rs:527` does the same in `evaluate_ramp`, but `ramp.rs:539-541` in `evaluate_converted` returns `ramp_from_space(only.color, …)`, a round trip through the space. The two Rust entry points disagree for one stop. Only `evaluate_converted` is affected, and the Rust color-ramp node calls `evaluate_ramp`, so the effect is limited.
    - **TS is consistent**; Rust should match `evaluate_ramp` in both places.
- **D8. Missing-group label and warning.** TS `groups.ts:120-133` shows a warning sign in the label and logs to the console. Rust `dynamic.rs:395-400` is silent. **TS is more informative.** (Also §2 M3.)
- **D9. Colour conversion parity.**
    - TS `color/convert.ts:75-96` hand-codes the OKLab matrices and cube root, using the same constants `nodes/color-ramp.ts:108-118` writes into WGSL. CPU and GPU match exactly.
    - Rust `RS/crates/graph-math/src/color/convert.rs:155-182` uses the `palette` crate for OKLab, OKLch and HSV, and `convert.rs:559-581` checks agreement with the emitted constants only to 7 digits. Rust's codegen constants (`convert.rs:134-153`) are the same published values as TS.
    - **TS is more exact for CPU/GPU parity.** Rust has the stronger test suite: reference values (`convert.rs:373-388`) and gamut mapping checks (`convert.rs:475-487`), which TS covers in `color/convert.test.ts` and `gamut.test.ts` (not read in full).
- **D10. HSV, hex and gamut maths.** Hand-checked against each other; equivalent in value. Greys and black keep their hue in both (`convert.ts:204-214` and `convert.rs:284-297`). Hex parsing and printing (`convert.ts:174-202`, `convert.rs:239-273`) agree, including 3, 4, 6 and 8 digit forms and rounding. No difference found.
- **D11. Match cpu default.** TS `match.ts:34-41` and Rust `dynamic.rs:57-62` both fall back to the first case, through `enum_value` in Rust (`types/node_data.rs:453-460`). Equivalent. No difference.
- **D12. Alpha output of Sample Texture.** TS `texture.ts:214` emits the `alpha` line only when the output is used; Rust `texture.rs:180-181` always emits it. Harmless: an unused `let` is legal WGSL.

---

## 4. Rust better

- **R1. Integer arithmetic is exact before wrapping.** Rust `nodes/cpu.rs:44-47, 137-139, 199-200, 203` computes add, sub, mul and negate as `i64`, then wraps to 32 bits (`wrap_int`). TS relies on double precision for add and sub and on `Math.imul` for mul. The results agree within the 32-bit range, but Rust's path does not depend on the double's precision.
- **R2. Reroute fallback recursion is bounded.** See D6, `dynamic.rs:333`.
- **R3. Duplicate custom socket names are rejected.** `RS/crates/shader-graph/src/nodes/custom.rs:87-96` (`has_valid_socket_names`) checks that every label is a valid WGSL name and that labels are unique. TS `custom.ts:54-62` checks names one at a time, so a duplicate label gives a struct with two fields of the same name. Check that Rust calls this on load and on edit.
- **R4. Render Texture format is validated.** `RS/crates/shader-graph/src/nodes/render_texture.rs:54-59` maps an unknown format id to the default with `from_id`. TS `render-texture.ts:57-59` returns the stored value unchecked. Rust is safer if stored data is not validated.
- **R5. Curve add-point input is clamped without NaN leaking.** `RS/crates/graph-math/src/curve.rs:321-322` uses `clamp01`, which maps NaN to 0. TS `curve.ts:184-185` uses `clamp`, which lets NaN through.
- **R6. Curve parameter is exact on the CPU.** See D4. The Rust CPU solve is more accurate, but it is only better if CPU/GPU agreement is not required.
- **R7. Colour tests are stronger.** `RS/crates/graph-math/src/color/convert.rs:313-594` and `ramp.rs:587-825` check reference values, round trips, gamut bounds, hue handling and the hue-of-grey rule. This is extra coverage, not different behaviour.

---

## 5. Rust-only or obsolete

- `RS/crates/graph-math/src/color/convert.rs:111-127` declares `LINEAR_RGB_TO_XYZ`, `XYZ_TO_LINEAR_RGB`, `XYZ_TO_LMS` and `LMS_TO_XYZ`. The node code uses only the OKLab and linear RGB constants. These four are referenced only by the tests (`convert.rs:509-556`). TS has none of them.
- `RS/crates/graph-math/src/color/mod.rs:14-25` (`ColorSpace::ALL`) and `RS/crates/graph-math/src/color/modes.rs:20-36` (`ColorMode::parse` and `name`) are Rust-only helpers, presumably for serialisation or the UI. TS has `COLOR_MODES` (`color/modes.ts`) without parse or name.
- `RS/crates/graph-math/src/curve.rs:116-124` (`cubic`) and the kurbo dependency are Rust-only, used by the analytic parameter solve (see D4).
- `RS/crates/shader-graph/src/nodes/curve.rs:10-12` describes `CURVE_SOLVE_STEPS` as the shader's accuracy knob. Its CPU role is gone, so its comment is now only about the shader. Adjust the comment if D4 is resolved one way or the other.
- `RS/crates/shader-graph/src/nodes/standard.rs:684-699` redefines `SRGB_TO_DISPLAY_P3`, `DISPLAY_P3_TO_SRGB` and `wgsl_mat3`, which already exist in `RS/crates/graph-math/src/color/display.rs:9-27`. TS has a single copy (`color/display.ts:13-28`). This is duplication to remove.
- `RS/crates/shader-graph/src/nodes/color_ramp.rs:566-620` puts the ramp editing entry points (`apply_color_ramp`, `set_color_ramp`, `set_color_ramp_gesture`) in the node module. TS keeps the stop edits as pure functions in `ramp/ramp.ts:110-156` and leaves the editing to the caller.
- `RS/crates/shader-graph/src/nodes/dynamic.rs:351, 380-391` caches fallback handles in the project (`cached_fallbacks`, `remember_fallbacks`). TS uses a `WeakMap` with an explicit validity check (`nodes/logic.ts:233-269`). Both are caches; the Rust one is project state.
- `RS/crates/shader-graph/src/nodes/media.rs:31-36` (`media_node_of`) is a Rust helper. Its content is equivalent to TS `MEDIA_NODE_TYPES`.
- `RS/app/src/editor.rs:2299-2301` (`hides_links_reroute`) duplicates the predicate in TS `misc.ts:11-13` in the wrong crate (§2 M5).

---

## 6. Porting notes

- **Keep the CPU/GPU parity contract explicit.** The TS modules state it (`curve.ts:30-34`, `ramp/ramp.ts:14-15`, `color/convert.ts:4-9`). Decide D4 (curve solve) before porting more of the curve maths, and keep the solver step count (16) identical on both sides.
- **Number formatting in WGSL.** TS `color-ramp.ts:159` formats integral constants with a trailing `.0` (`f()`). Rust `RS/crates/shader-graph/src/codegen/literals.rs:16-22` (`number`) prints `1` for 1.0. The cardinal coefficients in `color-ramp.ts:168-177` and `color_ramp.rs:183-202` are never integral, so no output changes today, but an integral constant emitted as `1` would be an abstract integer in WGSL.
- **Constants with the same value on both sides.** `TAU` is `toFixed(9)` in TS (`color-ramp.ts:65`) and `{TAU:.9}` in Rust (`color_ramp.rs:120, 130`). The matrix text in `wgslMat3` (`display.ts:25-28`) and Rust `wgsl_mat3` (`display.rs:21-27`) match. `hexByte` rounding (TS `Math.round` on a clamped non-negative value, Rust `f64::round`) gives the same result on [0, 255].
- **Rounding and remainder.** TS `roundHalfEven` (`cpu.ts:82-85`) and Rust `round_ties_even` (`cpu.rs:79-81`) agree. JS `%` and Rust `%` on f64 are both truncating. `Math.imul` and `wrapping_mul` agree.
- **Float32 rounding.** TS `Math.fround` (in `length`, `distance`, `frame interval`) and Rust `as f32 as f64` agree. Frame interval: TS `assets/assets.ts:121-123`, Rust `assets/asset.rs:248-253`.
- **Default DEFAULT_SIZE_PIXELS.** Rust imports it from `passes` (`render_texture.rs:4`). TS sets 256 (`passes/item-size.ts:13`). The Rust value was not checked.
- **Stop and curve serialisation.** Rust serde names match the TS strings (`CurvePointKind` lowercase, `RampStop { id, position }`). No migration is needed per AGENTS.md.
- **Sorting.** Both sort stably by position.
- **Zone ids and the group frame analysis** (§2 M2) depend on the zone and frame modules, which were outside this review.
- **Not verified:** test suites were not run, and the TS colour and gamut tests and the TS ramp tests were not read in full.

> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 06. Frame values and the CPU evaluator: TS core vs Rust port

Scope: frame values and the CPU evaluator, TS (`packages/core`) against the older Rust port (`webgpu-nodes-gpui/crates/shader-graph`, plus `graph-math` where it holds the curve and ramp maths).
Read-only. All line numbers were read from the files as they stand.

## Verdict on the premise

The Rust CPU evaluator is not more accurate than the TS one on f32 rounding or integer wrapping. Both use the same policy: one rounding to f32 per node (variadic ops per fold step), and integers wrap through 32-bit arithmetic. Where the two differ on numerics, TS is the one that matches WGSL/GPU behaviour:

- Rust drops the source type of every link and conversion, so `to-uint(-1)` gives 0 instead of 4294967295 and `to-int(4294967295)` gives 2147483647 instead of -1. TS follows WGSL here.
- Rust saturates `i32::MIN / -1` to 2147483647; WGSL and TS wrap it to `i32::MIN`.
- Rust returns -0 for `sign(-0)`; TS returns +0, as its own test asserts.
- Rust has no `reflect` CPU implementation at all.
- Rust's frame Match gives the wrong value (see 2.21 and 3.t).

Where Rust is genuinely more accurate is the curve solver, which is exact against the mathematical curve but is not the GPU's solver (see 3.n). Rust is also plausibly closer to typical hardware for min/max/clamp with NaN, which is unverified here (see 3.j).

---

## 1. Mapping

| TS (`packages/core/src/...`)                                                                                               | Rust (`webgpu-nodes-gpui/crates/shader-graph/src/...`)                                                                 | Notes                                                |
| -------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| `frame/program.ts` (906 lines): `FrameCompiler`, `FrameValues`, `evaluateFrame`, step types                                | `frame/program.rs` (937 lines): `FrameCompiler`, `Runner`, `evaluate_frame`, step types                                | Rust evaluates eagerly; TS lazily with memo          |
| `frame/analysis.ts` (314): `FrameValueAnalysis`                                                                            | `frame/analysis.rs` (368): `FrameValueAnalysis`                                                                        | Rust has no warm-up pass, no `isPresent`, no refusal |
| `frame/index.ts`                                                                                                           | `frame/mod.rs`                                                                                                         |                                                      |
| `testing/evaluate.ts` (857): the whole CPU evaluator, textures, mips, Repeat Passes, clock                                 | `evaluate.rs` (366): scalar CPU evaluator, zones, groups only                                                          | Rust has no texture, clock, or Repeat Passes support |
| `testing/graph.ts` (`managerFor`, `libraryEntry`, `libraryHandle`, `libraryVar`)                                           | `testing.rs` (`TestGraph`, `validate_wgsl`)                                                                            | Rust has no library-lookup helpers                   |
| `testing/wgsl.ts` (naga via spawned process)                                                                               | `testing.rs:79-88` (naga in-process)                                                                                   | Not a numerics question                              |
| `testing/hash.ts`, `testing/css-color.ts`, `testing/expect.ts`                                                             | none                                                                                                                   | Test helpers; no Rust counterpart found              |
| `nodes/cpu.ts` (129): `coerce`, `convert`, `asKind`, `saturate`, `unaryCpu`, `variadicCpu`, `binaryCpu`, `naryCpu`         | `nodes/cpu.rs` (357): `coerce`, `as_kind`, `unary_cpu`, `variadic_cpu`, `binary_cpu`, `nary_cpu`, `standard_cpu` table | Rust has no `convert` with a source type             |
| `nodes/math.ts` CPU                                                                                                        | `nodes/standard.rs` + `cpu.rs:183-352`                                                                                 |                                                      |
| `nodes/integer.ts` CPU (`bitwise`, `bitwise-not`, `bit-shift`)                                                             | `cpu.rs:313-338`                                                                                                       |                                                      |
| `nodes/logic.ts` CPU (`compare`, `switch`, `boolean-math`, `not`, `reduce-boolean`, `fallback`)                            | `cpu.rs:257-312`                                                                                                       |                                                      |
| `nodes/vector.ts` CPU (`dot`, `distance`, `length`, `normalize`, `cross`, `reflect`, `component-count`, `separate-vector`) | `cpu.rs:220-253`; `reflect` absent                                                                                     |                                                      |
| `nodes/builders.ts:220-236` (`convertNode`: `to-float`, `to-int`, `to-uint`, `to-bool`)                                    | `nodes/builders.rs:218-251` (`convert_node`)                                                                           |                                                      |
| `nodes/match.ts:34-41`                                                                                                     | `nodes/dynamic.rs:57-62`                                                                                               |                                                      |
| `nodes/width-switch.ts:26-29`                                                                                              | `nodes/dynamic.rs:125-128`                                                                                             |                                                      |
| `nodes/index-switch.ts:45-48`                                                                                              | `nodes/dynamic.rs:162-170`                                                                                             |                                                      |
| `nodes/input.ts:34` (`declare`)                                                                                            | `cpu.rs:339-347` (`declare` arm of the standard table)                                                                 |                                                      |
| `nodes/misc.ts:27` (`reroute`)                                                                                             | `cpu.rs:348`                                                                                                           |                                                      |
| `nodes/curve.ts:77-89`                                                                                                     | `nodes/curve.rs:86-95`; solver in `graph-math/src/curve.rs`                                                            |                                                      |
| `nodes/color-ramp.ts:383-396`                                                                                              | `nodes/color_ramp.rs:435-461`; maths in `graph-math/src/ramp.rs`                                                       |                                                      |
| `curve/curve.ts`: `evaluateCurve`, `segmentParameter` (16-step solve, shared with the shader)                              | `crates/graph-math/src/curve.rs:131-184` (closed-form cubic roots)                                                     | Different solvers                                    |
| `ramp/ramp.ts:354` `evaluateRamp`                                                                                          | `crates/graph-math/src/ramp.rs:524-...` `evaluate_ramp` / `evaluate_converted`                                         | Same structure                                       |
| `types/descriptors.ts:499` `cpu?` in `NodeDescriptor`                                                                      | `types/descriptors.rs:497` `cpu`, `:568` `.cpu()`                                                                      |                                                      |
| `codegen/helpers.ts:17-21` (`safeDiv`, `safeMod`, `safePow`, GPU side)                                                     | no equivalent read here                                                                                                | Used by the GPU side only                            |

---

## 2. Missing in Rust

### A. CPU evaluator (`evaluate.rs`)

2.1. **No WGSL conversion of links by their source type.** `evaluate.rs:172` (`input`) and `:193` (`operands`) call `coerce(output, ty)`, with no source type. TS converts with the source's type: `evaluate.ts:660-666` (`coerce(output(...), type, outputType(...))`) and `:677-687` (`operands`). The conversion itself is missing from Rust: `cpu.rs` has no `convert`, and `coerce` (`cpu.rs:70-76`) saturates through `as` casts only. TS's `convert` is `cpu.ts:46-70`, which reinterprets integer to integer (`n | 0`, `n >>> 0`) and saturates f32 to integer.

2.2. **`reflect` has no CPU implementation.** `nodes/standard.rs:424-428` registers `reflect`, but `standard_cpu` (`cpu.rs:183-352`) has no `"reflect"` arm, so `can't evaluate` is returned. TS: `nodes/vector.ts:90-110`, which rounds intermediate products to f32 (`vector.ts:99-101`).

2.3. **No clock inputs.** `EvalOptions` (`evaluate.rs:21-30`) has `uv`, `color_space`, `resolution` only. `compute` (`evaluate.rs:211-297`) has no `"time"`, `"delta"` arms. TS: `evaluate.ts:86-98` (`ClockInputs`, `EvaluateOptions.frame`), `:749-752`.

2.4. **No textures on the CPU.** Missing: `sample-texture` (TS `evaluate.ts:753-764`, `sampleTexture` `:551-566`, `sampleLevel` `:568-597`), `load-texel` (`:765-776`), `texture-size` (`:777-789`), mip chains (`mipLevel` `:507-541`, `mipWeights`), media images (`textureOf` `:287-295`), render textures (`:297-357`), the shared `EvaluationContext` that caches renders across pixels (`evaluationContext` `:66-84`). `nodes/texture.rs` and `nodes/render_texture.rs` carry no CPU closure.

2.5. **No Repeat Passes loops.** TS: `runLoop` `evaluate.ts:406-466`, `loopValue` `:821-834`, `loopTexture` `:360-379`. Rust `evaluate.rs:230-245` handles only `REPEAT_INPUT`/`REPEAT_OUTPUT`, so `PASS_REPEAT_*` nodes fail with `can't evaluate`.

2.6. **No per-pixel texture evaluation context (`env`)**, so two evaluations of the same canvas cannot share draws (see 2.4).

### B. Frame program (`frame/program.rs`)

2.7. **`FrameInput` has no type.** `program.rs:49-55` (`Literal`, `Ref`, `Source`, `Loop`). TS `program.ts:79-83` gives every input a `type`, and `readAs`/`cast` convert with it (`program.ts:317-319`, `:555-565`). Rust's `StepInputs::input` (`program.rs:236-246`) and `operands` (`:250-263`) coerce to the consumer's type only, so the source type is lost.

2.8. **No `read` step with a type, and no `cast`.** TS `program.ts:118` (`kind: "read"` with `type?`), `:505-513` (`read(input, type)`), `:560-565` (`cast`). `compile_output` returns group-input, node-group and reroute outputs without conversion (`program.rs:670-673`, `:674-679`, `:680`). TS converts them to the consumer's type (`program.ts:668-670`, `:683`, `:686-687`).

2.9. **Read steps don't carry their loop.** `as_arg` (`program.rs:545-559`, pushes `StepKind::Read` with `loop_id: None` at `:551`) and `hoist` (`:509-518`, `:516`) wrap any `FrameInput`, including `FrameInput::Loop`, in a step outside the loop. `read` in Rust `:273-290` then returns the loop's state only when the step runs inside its body, and at top level it gets 0. TS `readLoop` (`program.ts:406-411`) and `read` (`:505-512`) assign the loop.

2.10. **Lazy evaluation is missing.** Rust `Runner::run` (`program.rs:304-368`) and `evaluate_frame` (`:378-397`) evaluate every step eagerly on every call. TS `FrameValues` (`program.ts:268-384`) computes a value when asked, memoises it, and forgets body steps each iteration (`stepOutputs` `:282-294`, `forget` `:321-323`). TS's test "computes only what a value needs" (`program.test.ts:427`) has no Rust counterpart. TS's comment at `program.ts:264-267` already names the intended Rust design: "evaluate on demand with a dense Vec of steps and a generation counter".

2.11. **Loops don't climb to enclosing groups or parent zones.** Rust `loop_of` (`program.rs:607-612`) reads only the node's own zone and only when it is a Repeat zone. TS `enclosingLoop` (`program.ts:604-618`) climbs to the group node that the document is an instance of (`:613-617`) and skips non-repeat zones to their parents (`:609-610`). Nodes inside a group instance that sits in a repeat zone therefore run once at top level in Rust. TS tests: `program.test.ts:274` (run a group's nodes in the loop), `:287` (two deep), `:314` (zone in a group in the loop), `:353`, `:404`.

2.12. **No `iteration(loop)` for shaders, and no Repeat Passes iteration.** TS `program.ts:584-598`, consumed at `codegen/generate.ts:1524`. TS `compileOutput` `program.ts:689-693` gives the Repeat Passes input's iteration as a frame value. Rust `FrameSource::Iteration` (`program.rs:33`, read at `:197`) exists but nothing produces it. `analysis.rs:260-262` excludes Passes outright.

2.13. **Non-recursive compilation is missing.** TS `compileSources` (`program.ts:474-493`) compiles upstream values in order, so a long chain of links isn't recursed. Rust `compile` (`program.rs:493-505`) recurses through `compile_output`, `input` and `compile_node` (`:614-846`). The same holds for analysis (see 2.25).

2.14. **No refused-link check when compiling inputs.** TS `input` (`program.ts:701-715`) falls back to the stored value when `analysis.isRefused` (`program.ts:711`, defined `analysis.ts:170-172`). Rust `input` (`program.rs:690-700`) compiles any edge.

2.15. **Uniform input metadata is missing.** TS keeps `uniformInputs` (`program.ts:420-422`, filled at `:741-746`: node, input, type, fallback). Rust keeps only name-to-value pairs (`program.rs:435`, `:733-736`), and `uniforms()` returns just those (`:475-477`).

2.16. **`frameDependencies` is missing.** TS `program.ts:169-192` walks a program's steps for the loops and textures a set of refs read, and `codegen/dependencies.ts:29` calls it. Rust has no counterpart; `grep` finds none.

2.17. **`FrameValues.arg` is absent from the non-test API.** TS `program.ts:302-305` is always available; Rust's `FrameCompiler::arg` is `#[cfg(test)]` (`program.rs:520-531`). `FrameValues::arg` (`:165-171`) exists. The gap is small.

2.18. **Literal folding is present** (Rust `program.rs:813-843`; TS `program.ts:820-827`). No gap.

2.19. **Texel size step.** Present in both (`program.rs:630-653`; TS `program.ts:645-659`). No gap.

2.20. **Video duration and interval as frame values.** Present in both (`program.rs:654-669`; TS `program.ts:660-665`). No gap.

### C. Frame analysis (`frame/analysis.rs`)

2.21. **Match doesn't list its selector as read.** `inputs_read` for `MATCH` (`analysis.rs:146-150`) returns only the picked case, `vec![p]`. TS `analysis.ts:112-116` returns `[MATCH_SELECTOR, picked]`, with the comment: "The node's CPU code picks its case by the selector, so it's read too." The Rust Match CPU closure reads the selector (`dynamic.rs:58`). Because the selector is never compiled into the step, `StepInputs::input` returns `vec![0.0]` for it (`program.rs:246`). See 3.t.

2.22. **Fallback doesn't follow group inputs or reroutes.** Rust `inputs_read` for `FALLBACK` (`analysis.rs:159-171`) checks only direct edges into `value`. TS `isPresent` (`analysis.ts:134-145`) passes through reroutes (`:137-139`) and checks an unlinked group input on the instance (`:142-144`). TS `analysis.ts:123-124` uses it. TS test: `analysis.test.ts:43`, "follow a Fallback to its default when its value is an input left unlinked". No Rust counterpart.

2.23. **Repeat Passes iteration is excluded.** `analysis.rs:260-262` (`ZoneKind::Passes` returns `no`). TS `analysis.ts:247` treats `PASS_REPEAT_INPUT`'s iteration as a frame value. TS test: `analysis.test.ts:71`.

2.24. **Frame-required inputs given a per-pixel link.** TS `input` (`analysis.ts:147-158`) returns `YES` for a refused link into an input that needs a frame value (`needsFrameValue`, `:160-164`), so the stored value is used. Rust `input` (`analysis.rs:176-190`) returns the per-pixel result, so the node is per pixel. No Rust `needs_frame_value` exists.

2.25. **No warm-up of upstream outputs.** TS `warmSources` (`analysis.ts:189-207`) analyses linked outputs in dependency order so no deep recursion happens. Rust `output` (`analysis.rs:192-209`) recurses directly.

2.26. **`inputReason` is absent.** TS `analysis.ts:93-97`. Rust has `is_frame_input` only under `#[cfg(test)]` (`analysis.rs:122-125`). Minor.

### D. Tests with no Rust counterpart

- `analysis.test.ts`: `:43` (Fallback default), `:71` (Repeat Passes iteration), `:240` (zone values asked in either order), `:264` (non-frame nested zone whatever is asked first), `:330` (memoised until the graph changes).
- `program.test.ts`: `:174` (run a repeat zone; Rust has an equivalent in `tests/frame_values.rs:401`), `:274`-`:404` (group and zone inside a loop), `:427` (computes only what's needed), `:461` (self-read gives 0), `:472` (float read as integer saturates), `:490` (unlinked integer clamped).
- `testing/evaluate.test.ts:7` and `:18` (f32 saturation into an i32 input and to-int). Rust covers only the to-int case (`tests/cpu.rs:96-102`), and not the link case.
- `nodes/cpu.test.ts:67` (reflect), `:90` (sign of -0 is +0), `:101` (CPU-or-not set). Rust's `tests/cpu.rs:33-55` checks the set for a handful of types but not reflect or the -0 case.
- Rust `tests/cpu.rs` has nothing for `to-uint` of a negative integer, `to-int` of a u32, `div` of i32 MIN by -1, or i32 conversions in general.

---

## 3. Different behaviour and numerics

Each entry says which side matches WGSL/GPU better, with evidence. "Equal" means the two implement the same policy.

**a. f32 rounding policy: Equal.** TS rounds each node's output with `Math.fround` via `coerce` (`cpu.ts:77-80`, `asKind` `:27-38`). Rust rounds each node's output with `as f32` in `as_kind` (`cpu.rs:51-59`). Variadic ops round after each fold step in both (TS `cpu.ts:95-109`, `:105`; Rust `cpu.rs:130-148`, `:143-145`). Frame programs use the same node rounding in both (TS `program.ts:350-368` via node `cpu`; Rust `program.rs:292-302`). Neither round-trips intermediate products, which the GPU does, so neither matches per-operation f32 bit for bit. Fixture `add.json` pins `0.1 + 0.2 = 0.30000001192092896`, and the TS test `cpu.test.ts:8-23` asserts it.

**b. Dot, cross, distance, length, normalize: Equal in practice.**

- `dot`: TS `vector.ts:27-32` multiplies in f64 and sums in f64 (no per-product rounding). Rust `cpu.rs:220-223` does the same.
- `cross`: TS `vector.ts:82-86` in f64; Rust `cpu.rs:237-245` in f64. Equal.
- `distance`: TS `vector.ts:42-46` uses `Math.hypot`; Rust `cpu.rs:224-227` uses sqrt of the sum of squares. For f32-range inputs the f64 sum of squares cannot overflow, so the results agree. TS is more robust in principle.
- `normalize`: TS `vector.ts:64-73` uses `Math.hypot`; Rust `cpu.rs:231-236` uses a naive length. Same caveat.
- `reflect`: TS rounds the dot product's products to f32 (`vector.ts:97-108`, `Math.fround` at `:99-101`). Rust has no implementation (2.2). TS is closer to the GPU here.

**c. Integer wrapping for add, sub, mul, negate, abs, bitwise, shifts: Equal, both correct.**

- TS: `asKind` for i32 is `Math.trunc(n) | 0` and for u32 `>>> 0` (`cpu.ts:27-38`); `mul` uses `Math.imul` (`math.ts:77`). Fixture `add.json` pins the i32 and u32 wraps.
- Rust: `wrap_int` (`cpu.rs:44-49`) on i64 results, with `wrapping_add`/`wrapping_mul`/`wrapping_neg` (`cpu.rs:196-203`, `:325-338`). Rust's own test `tests/cpu.rs:126-147` checks both directions.

**d. Integer division of i32 MIN by -1: TS matches WGSL; Rust does not.** TS `div` gives `a / b` then `|0`, so `2^31` becomes `-2^31` (`math.ts:103`, `cpu.ts:30`). Rust `div` is `binary_cpu(..., None)` (`cpu.rs:204`), so the f64 quotient 2147483648 hits `as i32` and saturates to 2147483647 (`cpu.rs:54`). Fixture `div.json`: "wraps i32 MIN divided by -1 to MIN", expecting -2147483648. Rust fails this case.

**e. Integer conversions: TS matches WGSL; Rust does not.**

- Fixture `to-uint.json`: "reinterprets -1 as the top u32" expects 4294967295. Rust `to-uint` gives `as u32` of -1.0, which saturates to 0 (`cpu.rs:56-57`, applied in `builders.rs:251`). Fails.
- Fixture `to-uint.json`: "reinterprets the i32 MIN as 2^31" expects 2147483648. Rust gives 0. Fails.
- Fixture `to-int.json`: "reinterprets the top u32 as -1" expects -1. Rust `as i32` saturates to 2147483647 (`cpu.rs:54`). Fails.
- Fixture `to-int.json`: "reinterprets 2^31 as the i32 MIN" expects -2147483648. Rust saturates to 2147483647. Fails.
- Fixture `to-uint.json`: "reinterprets vec3i components" expects `[4294967295, 0, 7]`. Rust gives `[0, 0, 7]`. Fails.
- TS implements the conversion in `convert` (`cpu.ts:47-70`): f32 sources saturate (`saturate`, `:41-44`), integer and bool sources reinterpret (`n | 0`, `n >>> 0`, `:55-57`). Links carry their source type (`evaluate.ts:660-666`), and `convertNode` passes `ctx.inputTypes.e` (`builders.ts:220-236`).
- Only f32 sources happen to agree in Rust, because `as` casts saturate the same way.

**f. f32 to integer saturation and NaN: Equal.** TS `saturate` returns `+0` for -0 and 0 for NaN (`cpu.ts:41-44`). Rust `as` casts give 0 for NaN and +0 for -0. Fixture `to-int.json`: "truncates (-1, 0) to 0, not -0" passes in both.

**g. `sign(-0)`: TS matches its test; Rust returns -0.** TS `math.ts:58-59` returns `0` when `n === 0`, and its comment says WGSL's sign doesn't keep the sign of zero. TS test `cpu.test.ts:90-99` asserts `Object.is(..., 0)`. Rust `sign` (`cpu.rs:83-90`) returns `n` itself for zeros, so -0 comes back as -0.

**h. Rounding to nearest even: Equal.** TS `roundHalfEven` (`cpu.ts:83-85`) and Rust `round_half_even` = `round_ties_even` (`cpu.rs:79-81`). Both exact.

**i. fract, floor, ceil, sqrt, log, exp, sin, cos, tan, atan: Equal.** `fract` is `n - floor(n)` in both (`math.ts:26`; `standard.rs` table `cpu.rs:191`). Transcendentals are f64 in both, rounded once to f32.

**j. min, max, clamp with NaN: Rust likely closer to hardware, unverified.** TS `Math.min`/`Math.max` propagate NaN (`math.ts:82`, `:87`, `:157`). Rust `f64::min`/`f64::max` ignore a NaN operand (`cpu.rs:201-202`, `:214`). WGSL leaves NaN behaviour implementation-defined; typical GPU `min`/`max` ignore NaN. Not checked against a GPU here.

**k. pow: differs at edge cases only.** TS `b === 0 ? 1 : a ** b` (`math.ts:122`); Rust `if b == 0 {1} else {a.powf(b)}` (`cpu.rs:206-211`). They differ at `pow(-1, ±Infinity)`: JS gives NaN, C and Rust give 1. WGSL leaves it undefined. Negative base with non-integer exponent gives NaN in both. TS's `safePow` (`codegen/helpers.ts:20-21`) shows the GPU side returns 1 for `b == 0` only.

**l. div and mod by zero: Equal.** Both return 0 (TS `math.ts:103`, `:112`; Rust `cpu.rs:204-205`). Fixture `div.json` pins it. Both return 1 for `pow(x, 0)` (`math.ts:122`; `cpu.rs:206-211`).

**m. smoothstep, mix, clamp, step, atan2, compare, switch, boolean ops: Equal.** Same formulas (`math.ts:131`, `:140`, `:157`, `:172`, `:187-190`; `cpu.rs:212-219`, `:257-312`). NaN as a condition: TS `c ? t : f` (`logic.ts:81`) and Rust `n[0] != 0.0` (`cpu.rs:277`) both see the condition after `coerce` to bool, which maps NaN to 1 in both (`cpu.ts:33-34`, `cpu.rs:56`).

**n. Curves: Rust is more exact, TS matches the GPU.** TS `segmentParameter` runs a 16-step bisected Newton solve, shared with the shader (`curve/curve.ts:34`, `:90`), and `evaluateCurve` (`:115-124`) uses it. Rust's `segment_parameter` (`graph-math/src/curve.rs:131-161`) solves the cubic in closed form and picks the root nearest a guess. A closed-form root is closer to the true curve, but the GPU stops at |error| < 1e-7 after 16 steps (`curve.ts` segment source). The agreement table `curve.json` (23 cases, 3 sweeps) pins the GPU-side result. For GPU agreement the TS solver is right; for mathematical accuracy the Rust one is better. The `graph-math` solver is shared with editor widgets (`curve.rs:1-3`), so changing it moves both.

**o. Colour ramp: Equal.** TS `evaluateRamp` (`ramp/ramp.ts:354-373`) and Rust `evaluate_converted` (`graph-math/src/ramp.rs:534-...`) pick the same segment (last stop at or before `x`, `ramp.ts:358-361`, Rust `:542-549`), clamp the neighbours (`ramp.ts:362`, Rust `:550-555`), and do the same first and last handling. TS converts stops on each call; Rust converts once (`evaluate_ramp` `:524-528`). Rust is faster, not more accurate.

**p. Repeat counts: Equal for ordinary values.** TS `count = min(max(0, trunc(iterations)), max)` (`evaluate.ts:846`; `program.ts:371` with `readAs(..., "i32")`). Rust `wanted.max(0).min(max)` after `trunc` (`evaluate.rs:318-321`; `program.rs:334-340`). For NaN both give 0; for huge values both clamp to `max`.

**q. Texel size: Equal.** `floor(base / 2^level)` clamped to 1 (TS `program.ts:337-338`; Rust `program.rs:319-320`), and `1/width` rounded to f32 (TS `program.ts:341`; Rust `:326-327`).

**r. Video duration: Equal.** `Math.fround(duration)` (TS `program.ts:664`) and `duration as f32` (Rust `program.rs:668`).

**s. Fallback in frame analysis: Rust gives a different answer through group inputs.** Covered by 2.22. TS picks the default when the value socket is unlinked on the instance; Rust picks the value, which is then read as the group node's stored value.

**t. Match in frame programs: Rust gives a wrong value.** Rust `inputs_read` for Match returns only the picked case (`analysis.rs:146-150`), and the selector is never compiled into the step (`program.rs:765-781`). When the Match CPU closure then reads its selector, `StepInputs::input` returns `vec![0.0]` (`program.rs:246`). The closure maps 0 through `enum_value` (`types/node_data.rs:453-460`) to the variant with value 0, or to the first variant, and reads that case. If that is not the picked case, the picked case is absent from `step.inputs` and returns 0. So any frame-tier Match whose selected variant is neither the first nor the one with value 0 evaluates to 0 in Rust. This also happens for literal-only Matches, which are folded at compile time (`program.rs:813-843`). TS avoids it by listing the selector (`analysis.ts:112-116`). Rust has no test for this (`tests/frame_values.rs` has no Match case).

**u. Stored (unlinked) values: Equal.** Rust `stored_value` (`cpu.rs:62-67`) and TS `input` (`evaluate.ts:668-675`) both keep NaN and infinities from `InputValue` and coerce to the input type.

**v. Display-gamut clip: not compared.** TS `clipToGamut` (`evaluate.ts:790-794`) and Rust `graph_math::color::clip_to_gamut` (`evaluate.rs:248-260`). These are presumably the same maths in two languages; no numeric check was made.

---

## 4. Rust better

1. **Curve solver: exact rather than iterative.** `graph-math/src/curve.rs:131-161` solves the cubic in closed form, so the result is the true curve point, not the shader's 16-step approximation (see 3.n). Better as a reference; worse for matching the GPU.
2. **min, max, clamp ignore NaN operands** (`cpu.rs:201-202`, `:214`), which is plausibly closer to hardware. Unverified (see 3.j).
3. **A ramp can be evaluated with its stops converted once.** `graph-math/src/ramp.rs:534` (`evaluate_converted`) takes pre-converted stops for repeated samples. The node's CPU closure calls `evaluate_ramp` (`color_ramp.rs:456`), which converts on every call, so the node path has no advantage over TS. Performance only.
4. **Naga validation runs in-process** (`testing.rs:79-88`), where TS spawns a process (`testing/wgsl.ts`). Not a numerics point.
5. **Eager frame evaluation is simpler to reason about.** This is a design choice rather than a correctness gain, and it contradicts TS's "what isn't asked for isn't computed" rule (see 2.10), which is needed so a size the runtime doesn't yet know is never read.

---

## 5. Rust-only and obsolete

Rust-only (no TS counterpart):

- `frame/program.rs` `Runner` with `RefCell` outputs and a `HashMap` of loop bodies (`:221-228`, `:378-397`). TS uses a `WeakMap` cache of bodies (`program.ts:223-251`).
- `CpuHandle` with pointer equality (`program.rs:58-71`). TS compares nothing; the step holds the descriptor's CPU function.
- `FrameValues::arg` (`program.rs:165-171`) and `FrameCompiler::arg` as test-only (`:520-531`).
- `frame/analysis.rs` `TEXTURE_REASON` is test-only (`:41-42`), and `FrameResult` is an enum, which replaces TS's string-matched reason (`analysis.ts:30`, `:76`). The enum is the better design.
- `nodes/cpu.rs` `zip` takes at most four operands (`:14-31`, `MAX_ARGS`).
- `types/node_data.rs:462-470` (`scalar_number_of`) maps non-finite stored values to 0 for literal emission. It is not on the CPU path (the CPU path keeps them, see 3.u), but it means a NaN or infinite stored value comes out differently in generated WGSL than on the CPU. Not checked against TS literal emission.
- The `graph-math` crate holds curve and ramp maths shared with editor widgets (`shader-graph/src/curve.rs:1-3`, `ramp.rs:1-3`). TS keeps `curve/` and `ramp/` in `packages/core`, which also feeds the shader and the editor. Different layering, not obsolete.

TS-only, or obsolete on the Rust side once it is ported:

- TS porting comments that describe the Rust plan: `program.ts:221-222` ("Rust: a dense Vec of step ranges per loop...") and `:264-267` ("Rust: evaluate on demand..."). Remove them when the port lands, since they become stale.
- `testing/hash.ts` (`std-hash` helper for tests) and `testing/css-color.ts` have no Rust counterpart; check whether any Rust test needs them before porting.
- `testing/expect.ts` is a bun test typing helper, not needed in Rust.

---

## 6. Agreement table readiness

The tables: `fixtures/nodes/*.json`, 136 files. TS consumes them with `fixtures/nodes.test.ts`, which builds a project per case (`node-graphs.ts`), evaluates with `evaluate(model, "subject", output, colorSpace)` (`nodes.test.ts:117-118`), and compares with the tolerance rule `|a-b| <= abs || |a-b| <= rel * |b|` (`nodes.test.ts:24-31`).

Counts: 32 tables are skipped in TS (`skip` set, mostly reads a texture, needs the frame clock, canvas or an asset, or is a developer aid). 104 are live, with 529 cases and 423 sweeps. 47 of the live tables are standard-library groups (`std-*`).

Rust has no reference to `fixtures/` anywhere in `crates/shader-graph` or `crates/graph-math`. To run the live tables on the CPU, Rust needs:

1. **A table loader.** A serde type for `NodeTable`, `NodeCase` and `NodeSweep` matching `fixtures/format.ts` (`NodeTableSchema` and the case/sweep schemas, `format.ts:132-200`). Fields: `node`, `skip`, `note`, `cases` (`inputs`, `output`, `expect`, `tolerance`, `types`, `values`, `settings`, `data`, `colorSpace`), `sweeps` (`inputs` as `constant` or `uv` feeds, `output`, `tolerance`, `maxOff`, `stride`).
2. **An exact-number codec** for `"NaN"`, `"Infinity"`, `"-Infinity"` and `"-0"` (`format.ts:13-29`), so `-0` and NaN expectations survive loading. Several live cases pin -0 (`to-int.json` "not -0", `div.json` "keeps the sign of a zero quotient" expects `"-0"`).
3. **The tolerance rule** (`nodes.test.ts:24-31`): an `abs` and `rel` pair, where a value is off only when it is past both bounds.
4. **A project builder from a table case.** TS builds the subject node with its `types`, `values`, `settings` and `data` (`NodeSetupSchema`, `format.ts:146-159`). Rust's `NodeData` already has `types`, `values`, `settings`, `curve`, `ramp` and `cases` (`types/node_data.rs:355-395`), so the mapping is direct. The `data` field is merged as-is and checked against the graph schema (`format.ts:157`), which Rust would need to mirror.
5. **Feeds.** `constant` inputs (a Declare node per value) and `uv` sweeps over the canvas, with components from `from + (to - from) * t`, where t is UV's x, y, 1-x or 1-y (`format.ts:132-139`). Integer and bool inputs take the sweep through To Int, To Uint or To Bool. TS builds these in `node-graphs.ts` (not read here in detail). Rust `EvalOptions` already takes `uv`, `resolution` and `color_space` (`evaluate.rs:21-30`).
6. **Library lookup for `std-*` tables.** TS uses `libraryEntry`, `libraryHandle` and `libraryVar` (`testing/graph.ts:59-83`) to name group handles by label. Rust has `library.rs` and `tests/library.rs`, but no label-to-handle helper in `testing.rs`.
7. **CPU capabilities the live tables need** (these tables would fail today):
    - `reflect.json`: 3 cases and 2 sweeps, no Rust CPU (2.2).
    - `to-int.json` (15 cases, 7 sweeps), `to-uint.json` (6 cases, 5 sweeps): source-type conversion (2.1, 3.e).
    - `to-float.json` and `to-bool.json`: the cases read by the Rust code as they stand (`to-float` of i32 -7, u32 4294967295 to 4294967296, bool 0 and 1) give the expected values, because no reinterpretation is needed for an f32 result. Not run; confirm once 2.1 is in.
    - `div.json`: the i32 MIN / -1 case (3.d).
    - `cpu.test.ts`-style `sign(-0)` (3.g), not in fixtures but pinned by TS tests.
    - Standard-library groups with live sweeps (for example `std-hash.json`, `std-opensimplex-*`, `std-fractal-voronoi.json` with 26 sweeps, `std-voronoi-*`) depend on integer wrapping, bit-shifts and conversions. They would inherit 2.1 and 3.e.
    - Group evaluation: Rust `evaluate.rs:221-229` handles node groups and group inputs/outputs, so those are covered in principle.
8. **Frame-tier fixtures.** Nothing in `fixtures/nodes` pins frame programs directly, but any table whose subject is a frame value depends on 2.21 (Match) and 2.22 (Fallback).

Not needed for the live tables: texture CPU evaluation (2.4), clock inputs (2.3) and Repeat Passes (2.5). The 32 skipped TS tables are skipped for those reasons in TS too, and the texture-reading std groups are covered by `fixtures/gpu` rather than the CPU.

---

## 7. Porting notes

Order that unblocks the agreement tables first:

1. **Add `convert(value, from, to)`** to `nodes/cpu.rs`, mirroring `cpu.ts:46-70` (f32 saturates to integer, integer-to-integer reinterprets, bool is `!= 0`). Use it at `evaluate.rs:172` and `:193` with the source type from `outputType` (TS `evaluate.ts:677-687` shows the shape), in `builders.rs` `convert_node` (`:233-251`, using `ctx.input_types["e"]`), and in the frame program.
2. **Add the source type to frame inputs.** Give `FrameInput` a `ty` field (TS `program.ts:79-83`) and add `read`-with-type and `cast` steps (`program.ts:505-513`, `:560-565`). Apply `cast` at group-input, node-group and reroute outputs (`program.ts:668-687`).
3. **Fix Match in frame analysis.** Make `inputs_read` return `[MATCH_SELECTOR, picked]` (`analysis.rs:146-150`), as TS does (`analysis.ts:112-116`). Add a frame test with a non-first, non-zero variant.
4. **Add `reflect`'s CPU closure**, mirroring `vector.ts:97-108` with f32 rounding of the products and the dot product.
5. **Fix `sign`** to return +0 for zeros (TS `math.ts:58-59`; `cpu.rs:83-90`).
6. **Fix integer division overflow.** Give `div` an integer operation that wraps: `if b == 0 {0} else {a.wrapping_div(b)}` on i64, through `wrap_int` (`cpu.rs:204`). Check the zero case first, as TS does.
7. **Add a `frame` clock and time and delta** to `EvalOptions` and to `compute` (TS `evaluate.ts:86-98`, `:749-752`), so `time.json` and `delta.json` can run if the harness ever sets a clock.
8. **Port the loop and frame-program structure**:
    - Lazy `FrameValues` with a memo and per-iteration forgetting (`program.ts:268-384`), as the TS comment at `:264-267` suggests.
    - `enclosingLoop` (`program.ts:604-618`) for `loop_of` (`program.rs:607-612`).
    - `readLoop` for Read steps (`program.ts:406-411`), so `as_arg` and `hoist` (`program.rs:509-518`, `:545-559`) assign the loop.
    - `iteration(loop)` and the Repeat Passes source (`program.ts:584-598`, `:689-693`), once Passes are on the Rust side.
9. **Port the analysis details**: `warmSources` (`analysis.ts:189-207`) and `compileSources` (`program.ts:474-493`) for non-recursive resolution; `isPresent` through reroutes and group inputs (`analysis.ts:134-145`) for Fallback; `needsFrameValue` and `isRefused` (`analysis.ts:147-172`; `program.ts:711`).
10. **Port uniform metadata** (`program.ts:420-422`, `:741-746`) and **`frameDependencies`** (`program.ts:169-192`, used by `codegen/dependencies.ts:29`).
11. **Curve solver for the CPU path.** Keep the shader's 16-step solve for CPU evaluation so it agrees with the GPU (`curve/curve.ts:34`, `:90`). Leave the closed-form `graph-math` solver for editor widgets if wanted, but don't let the CPU path use it, or the `curve.json` tables will drift.
12. **Port the TS tests that have no Rust counterpart** (section 2.D). The priority list: `nodes/cpu.test.ts` (all five), `testing/evaluate.test.ts` (both), `frame/program.test.ts:427` and `:274-404`, `frame/analysis.test.ts:43`, `:71`.
13. **Build the table runner** (section 6, items 1 to 7), then run the 104 live tables. Expect the to-int, to-uint, reflect, div and std-hash groups to fail until items 1 to 6 above are in.
14. **Remove TS's porting comments** at `program.ts:221-222` and `:264-267` once the Rust side matches the design they describe.

Files cited (absolute paths):

- TS: `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/frame/program.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/frame/analysis.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/testing/evaluate.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/testing/graph.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/nodes/cpu.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/nodes/cpu.test.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/testing/evaluate.test.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/curve/curve.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/ramp/ramp.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/fixtures/format.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/fixtures/nodes.test.ts`, `/Volumes/T7WA/GitHub/webgpu-nodes/fixtures/nodes/` (tables)
- Rust: `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/evaluate.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/frame/program.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/frame/analysis.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/nodes/cpu.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/nodes/dynamic.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/nodes/builders.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/testing.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/tests/cpu.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/graph-math/src/curve.rs`, `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/graph-math/src/ramp.rs`

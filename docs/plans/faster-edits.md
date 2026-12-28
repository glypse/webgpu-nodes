# Faster edits: what is left

An edit is a click or a key that changes the graph: a node added, a link made, a value typed. This file holds every idea for making one cheaper that is still open, what was measured, and what was tried and left out. The core has been made incremental over many rounds, so the easy parts are gone. Read "Tried and left out" before starting anything.

Every figure is from the large project (`fixtures/perf/large.json`, 3,463 nodes) or the demo (`fixtures/perf/demo.json`, 376 nodes), in WebAssembly through `bun run perf`, unless it says native. They were taken on a Linux desktop (Intel i5-13600KF) at different commits, so compare shares, not milliseconds, across sections. The table "Where the time goes" is the one place that holds the current state.

## How an edit runs

Each step has a file, and what it keeps from the edit before.

1. **Apply.** `GraphModel::apply` (`packages/core/crates/shader-graph/src/graph/commands.rs`) changes the model. The undo snapshot shares every unchanged node with the one before it (`graph/model.rs`). `graph/revisions.rs` logs which nodes and links each revision wrote, and `graph/patch.rs` builds the patch from that log. The front end applies it to its copy (`applyPatch` in `packages/core/src/wasm/model.ts`).
2. **The graph area's questions.** `linkAnalysis` (`graph/link_analysis.rs`) answers what changed since the version the front end holds, and only for what the edit reaches. `unavailableLinks` and `hiddenInputs` (`graph/kept_answers.rs`) and the root's zone analysis (`zones.rs`) are kept while an edit touches only nodes with no links.
3. **The shader hash.** `reachableShaderHash` (`codegen/hash.rs`) carries the last reach over when an edit changed only unlinked nodes nothing reads. If the hash is the one shown, nothing else runs. Otherwise `planShaderHash` tells a new plan from a change of uniform values, which `planUniformChanges` answers (`packages/editor/src/lib/components/Editor.svelte`).
4. **The plan.** `PlanCache` (`graph/queries.rs`) keeps four plans and finds one whose hash is the project's now (undo and redo). Otherwise `generate_render_plan_reusing` (`codegen/plan.rs`) starts from the latest plan. A pass is kept when everything asked while it was made has the same answer (`codegen/reads.rs`). A pass whose only change is renumbered size steps is patched, not remade (`codegen/renumber.rs`). Compiled frame steps of nodes no edit reached are kept (`frame/reuse.rs`).
5. **Lowering.** `CachedPlan::lowered_frame` lowers the frame program once per plan, and `lower_frame_after` (`frame/lower.rs`) keeps the lowering of the steps the plan shares with the one it came from.
6. **Crossing.** `codegen/wire.rs` streams each pass straight into the plan text, without building a tree. `renderPlanOf` (`model.ts`) parses it, then asks for the frame program and the player: `to_player_plan_lowered` (`codegen/player.rs`) and `Player::load` (`packages/core/crates/player-core/src/player.rs`), through `packages/core/crates/wasm/src/lib.rs`.
7. **Afterwards.** The plan let go of is freed when the editor is idle (`release_retired_plan`), not in the edit. Then the preview compiles the changed pipelines and draws.

How each step is kept correct, and the checks that fail when a record is missing: the notes of `packages/core/crates/shader-graph/AGENTS.md`.

## How to measure

- **The whole edit in WebAssembly:** `bun nx run core:build` and then `bun run perf` in `packages/core` (about 40 s, on a quiet machine: parallel builds double every figure). It prints medians and quartiles for load, a value edit, a link made and undone, a new link, moving 10 nodes, a session of 200 links, and a sequence of 30 new links, 30 new nodes, each linked in and out. Each edit has its steps by name (`apply`, `passLinks`, `reachableShaderHash`, `renderPlan` and so on), as the editor runs them after an edit (`Editor` in `packages/core/scripts/perf.ts`). Bun runs JavaScriptCore and the editor V8: compare a change within one runtime.
- **The new link step is not a cold plan.** It follows a value edit that renumbers about 30 frame steps, and it plans from the latest plan. Work done once per fresh plan (hoisting decisions, the first compile) hardly shows in it. Count that natively.
- **Natively:** the ignored timing tests of `packages/core/crates/shader-graph/tests/it/perf.rs`, run in release with `cargo test --release -p shader-graph --test it perf:: -- --ignored --nocapture` from `packages/core/crates`. `edit_step_timings` splits a value edit, a new link and a layout into the editor's steps. `editor_steps_after_an_edit`, `unlinked_node_edit_timings`, `codegen_after_an_edit_timings`, `codegen_cold_timings` and `lowering_after_a_link_timings` take them one at a time. The `profile_*` tests loop one operation for a profiler.
- **Counts rather than time.** Machines in use make wall time noisy. Instructions are not: `taskset -c 2 perf stat -e instructions:u` around a native test program, and a counting allocator for allocations. A cold plan, native, after the allocation cuts: demo 346,000 allocations, large 459,000.
- **Profiles.** `perf record -e cycles:u` on a release build of a `profile_*` test gives a flat profile on Linux with no setting changed. Call stacks need frame pointers (`RUSTFLAGS="-C force-frame-pointers=yes"`, with a target folder of its own) and `perf record -e cycles:u --user-callchains --call-graph fp`. A timer around one phase (`Instant::now()`, removed after) gives each phase's share of a plan.
- **Correctness of anything kept.** `PLAN_REUSE_SWEEP=<fixture>:<first seed>:<count>:<edits>:<groups|all>` runs random edit sessions of `tests/it/plan_reuse.rs` and compares each plan with a fresh one; `PLAN_REUSE_OFF=<Check,...>` switches a check off, to see whether a session needs it. Debug builds compare every kept answer with a fresh one. Each kept thing needs an edit that must change it, and a comparison with a fresh model after it.
- **Shares move.** Profile again before a brief: a stale share has sent work after the wrong thing before.

## Where the time goes

Whole edits in WebAssembly, medians in ms, `bun run perf`, 2026-12-28 (`addNode` and `connectNew` of its output). The steps are the rows of the output.

| Step                         | Demo: node added | Demo: new link | Large: node added | Large: new link |
| ---------------------------- | ---------------: | -------------: | ----------------: | --------------: |
| `apply`                      |             0.08 |           0.14 |              0.26 |            0.50 |
| `passLinks` (`linkAnalysis`) |             0.15 |           1.52 |              1.09 |            2.46 |
| `hiddenInputs`               |             0.02 |           0.04 |              0.21 |            0.33 |
| `zoneAnalysis`               |             0.01 |           0.02 |              0.05 |            0.06 |
| `unavailableLinks`           |                0 |           0.07 |                 0 |            0.52 |
| `reachableShaderHash`        |             0.02 |           0.12 |              0.03 |            0.78 |
| `planShaderHash`             |                - |           0.05 |                 - |            0.45 |
| `renderPlan`                 |                - |           15.8 |                 - |            13.6 |
| Total                        |             0.41 |           18.6 |              1.75 |            20.4 |

`renderPlan` holds most of the time of a link. What it is made of: idea 1.

## Open ideas

By share of an edit, biggest first. The shares are of a new link, at the commit before the last round of `apply` work, in WebAssembly: large 22.5 ms, demo 19.2 ms. A node added with no links is 3.2 ms on large and 0.7 on demo there, and `apply` has been cut since.

### 1. The plan itself: 65% of a new link on large, 84% on demo

`renderPlan` is 14.5 ms on large and 16.1 on demo. Natively the plan after a link, by call stacks before the last rounds of cuts (large / demo): allocating and freeing over 20% of large; the hoisting walk 19%; `scope_needs` 15% / 7%; reads of the root nodes (`RootRead::holds`) 14% / 18%; reads of frame values (`FrameRead::holds`) 22% / 29%, in the demo through `FrameValueAnalysis::output_at` 23%, `is_refused_at` 15% and `group_output` 14%. Cuts since took the sum of the plan's timed phases, natively, from 17.0 to about 14.4 ms on large and from 23.6 to about 23.5 on demo. Most of what is left is work done once per plan, not once per pass.

- **First answers per plan.** The first `TextureSources::shape` of an instance (type resolution and `unavailable_edges` for each changed document, about 6.5% self), the first compile in `hoist_in` (about 2 ms on large), and the first `output_at` of a frame value analysis. Keeping a shape across plans by revision needs a revision for each definition that counts the definitions nested in it, which does not exist. Not measured as an upper bound. Risk: a stale shape remakes nothing and shows as a wrong picture, so each needs sweep sessions.
- **Allocation.** About 25% of every flat profile is `malloc` and `free`, and 8 to 11% is `memcmp` of strings. Cuts of 18% and 27% of the allocations of a cold plan saved 8% and 11% of its instructions, about 1 ms in WebAssembly. The key `live_inputs` builds by cloning for every group call, and the notes of `hoists_in_decided` (`Vec<String>`), are what is left on the demo. Next gain by this route: perhaps 0.5 to 1 ms. Low risk. The allocator of idea 8 (pages with free lists) cut the cost of allocating and freeing; `live_inputs` and `hoists_in_decided` now clone less (the key is built once, the varying inputs are borrowed).
- **`live_names`.** 2.2 ms natively on large, for 5,300 live uniforms, bound by hashing each reference's name. Since then names are stored once and tables go by uniform number, and a step lists what it reads; what the walk costs now was not measured.
- **Finer group stamps.** A call's record digests the whole definition's nodes that reach the outputs it reads. A record per instance, of what was read inside the body, would keep calls that now count as changed. Never measured. A seed search for sessions showing the group-zone, nested and interface checks needed found none, so the three checks are shown only by aimed tests.
- **Loop, compute and zone passes are never patched for renumbered steps** (`codegen/renumber.rs`), because a loop item's reading depends on whether its size is the same each iteration, which a step number does not say. How many remakes of that kind there are is not known.
- **`RootRead::of` stamps.** Recording what each pass read of the root is the main cost over the older design (about 40 million instructions on the demo). Stamps made lazily need document snapshots that say what changed per node, which the revisions log now gives. Not tried.

### 2. The graph area's links: 12% of a new link on large, 8% on demo, 44% of a node added on large

`passLinks` is 2.75 ms on large and 1.57 on demo after a link, and 1.41 ms of 3.19 for a node added with no links on large. The core answers only for what the edit reaches, but a new link reaches most of the graph. What a node with no links still costs is not understood: `perf.ts` calls `passes.link` for each of 1,863 edges of the root after every change, in TypeScript, so the 1.4 ms may be that loop and not the core. Split it first (a timer around the query and one around the loop). Then:

- Read only the links the answer says changed. The editor draws all of them from Svelte state; a real edit might touch far fewer than the benchmark's loop.
- The floor in the core is building `TextureSources`, the instance shape and the frame walk, which now runs on every non-trivial edit (native, node added: demo 1.03 to 0.29 ms, large 2.52 to 1.46; new link: 1.11 to 1.07, 2.50 to 1.85).
- The wire text of the answers and its parse were not measured apart.

### 3. After the plan: about 3 ms of a link on large (13%)

In WebAssembly, large: `frame()` (lowering) 0.8, `player()` 1.05 (`to_player_plan` 0.4 and `Player::load` about 1.5 natively), the JSON parse 0.7 (230 KB on large, 412 KB on demo, for every link), the wire text 0.5.

- **Done: a plan delta on the wire.** The core writes a pass the front end holds as `{"kept":serial}` (`codegen/wire.rs`, `render_plan_wire_text_shared`), and `renderPlanOf` (`model.ts`) puts back the object it holds. If either side fails in between, both forget. Measured on a quiet machine, three alternating runs, `renderPlan` of a new link: demo 13.56 to 13.40 ms, large 10.5 both. Parsing was a smaller part than the 0.7 ms above suggested.
- **Reuse the player's plan nodes a link leaves alone** (`to_player_plan_lowered`, `Player::load`). Needs a plan node the loader can share. About 1 ms on large.
- **A generated decoder** for the player's plan format instead of serde, and its schedule step. Mostly a size and start-up gain; for edits, part of `Player::load`.
- **`frame_reuse`** inside lowering is about 1 ms on large. It read 0.71 before the last change and 1.0 after, and the cause was not found.

### 4. The shader hash: 3.7% of a link on large, 2.2% more for `planShaderHash`

`reachableShaderHash` is 0.83 ms on a new link on large and 0.5 to 0.9 after a node is deleted. In a root with zones a removal recomputes the whole reach. A per-node hash kept by the node's stamp and combined in order would give the same guarantees; the hash's value may change (it is never stored) but what changes it may not. `planShaderHash`, asked before the plan on large, is 0.5 to 0.6 ms and was never looked at: find what it hashes again that `reachableShaderHash` already had.

### 5. `unavailableLinks` and `hiddenInputs`: 4% of a link on large

0.58 and 0.37 ms. They are kept only across edits of unlinked nodes. After a link, `unavailableLinks` answers the whole document again; only links whose ends' types an edit reached can change. `hiddenInputs` after a link depends on the node's data, its links and the types upstream: the node and what is downstream. Same method as `linkAnalysis`: by the log of what the edit touched.

### 6. `apply`: 5% of a link on large before the last cut, about 2% after

`apply` on large went from 0.93 to 0.40 ms for a link and 0.84 to 0.15 for a node. What is left natively: `sync_documents` loops over all 22 documents, the oldest undo snapshot is dropped pointer by pointer, and `patch_base` clones the documents' keys.

### 7. Not measured at all

- **Everything in the browser after `renderPlan`:** the changed pipelines' compilation, the first frame of a new plan, the graph area's own redraw, SvelteFlow. `bun run perf` stops at the plan. Time it from the action's own keypress in a UI test, with Chrome headed.
- **Large-graph sessions of real size:** no project of more than 3,500 nodes is measured.

### 8. Build flags and allocator of the core WebAssembly

`wasm-opt -O3` made load and a new link 2 to 3% faster (at most 1.2 ms) and SIMD at most 1%, measured on Linux with Bun and Chrome, 30 samples interleaved. `-O3` adds 278 KB (brotli) to the editor's first download and 51 s to every build. It could run for a release build alone, once the core is split and its first part is smaller. The core WASM's allocator is `crates/size-class-alloc`, on by default: small blocks (up to 1 KB, alignment up to 16) in pages of 64 KB aligned to 64 KB, each of one class with a header (free list, blocks in use, bump end); a freed block goes onto its own page's list, a page emptied goes to a pool any class takes, the next page of a class is an emptied one, else the one with most free blocks (4 bins), else new. Measured 2026-12-28 (Bun, 3 alternating runs of `bun run perf`, medians; Chrome once agrees): demo a new link 18.9 to 16.0 ms (-15%), load 5.5 to 4.8, the 200th link of a session 9.9 to 8.2; large a new link 20.6 to 15.4 (-25%), load 23.3 to 19.0, the 200th link 19.4 to 13.9 (-29%). The WASM +40 KB, memory after the session +8 MB on demo (37 to 45) and +14 MB on large (128 to 142). Page 16, 32 and 64 KB, and a largest small block of 512 B, are all within noise of each other (large: new link 15.4 to 16.1), so 64 KB and 1 KB stay. The first try, one LIFO list per class, was slower on large because the list ran through the heap in the order of the frees: natively (a large link loop, pinned to one core) it had 173M cache misses and 275M L1 load misses to the pages' 134M and 209M, and 10.9G cycles to 8.2G (dlmalloc: 190M, 286M, 13.6G).

### Left for later by decision

- **Auto layout.** Arranging the large graph is 135 ms (ELK is 86% of it). The engine is to be rethought when nodes can change width, so its speed waits for that.

## Tried and left out

- **Link answers kept inside the plan for what an edit did not reach.** Telling what is unchanged cost more than the links: demo plan +5 ms, large +1.5.
- **Calls kept by which input an edit reached.** Right (114 sessions, none failed) and slower: the demo keeps 217 calls, but 80% of their nodes are downstream over all links, and frame reads went from 6.9 to 7.4 ms.
- **One question's answer shared between passes.** Of 11,763 questions in a plan, 8,509 are distinct. Also, content-deduplicating the questions saves 28% of asks at most, because reads are not shared across passes.
- **Sharing document infos and shapes across the `TextureSources` of one project state.** 0.25 ms natively, nothing in WebAssembly.
- **Replaying shared hoisting decisions when instances are made.** Faster natively, no change in WebAssembly, removed.
- **talc as the core's allocator.** The player uses it, but it slows down with every edit in the core's large heap (the assertion in `packages/core/crates/wasm/src/lib.rs`).
- **`wasm-opt -O3`, SIMD or opt-level 3 for the core:** see idea 8, kept as an idea for releases only. For the player none of them is faster beyond the spread.

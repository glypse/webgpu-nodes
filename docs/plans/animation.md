# Keyframes, a timeline and clips

Status: designed 2026-12-22, not started. Don't build it before it's asked for. The decisions below were settled with the project's owner unless marked **proposed**.

## Goal

Any unlinked input can change over time through keyframes, edited on a timeline and in a curve editor. A project's animations are named clips, which an exported component's page can play, blend, scrub and override.

Not goals: Blender's slots, layers, strips and drivers, its modifier stack, state machines (a page can drive the calls itself).

## What the code has

- An unlinked input whose control allows it compiles to a **uniform** named by its node and input (`input_expr` and `root_input_expr` in `codegen/generate.rs`, `RenderPlan::uniform_inputs`). Editing it doesn't recompile, and frame values read it as `FrameSource::Uniform`.
- An **enum** input is compiled in, never a uniform: Match picks its case while compiling (`enums.rs`). So are the inputs whose control isn't a uniform.
- A uniform belongs to a node, not to an instance of its group: a value inside a group is the same in every use of it, and an input of a group node is that node's own.
- `player-core/src/clock.rs` has the project's time: real time or fixed rate, seek and step, no end.
- `curve.rs` solves cubic Bézier segments for the Curve node.
- The editor's Timeline area only has transport controls.
- An exported element has `playing`, `time`, `play()`, `pause()`, `seek()` and a property per project input.

## Decisions

### Time

- `TimingSettings` gets a mode beside `realtime`: **continuous** (as today, no end) or **timeline**. All four combinations exist.
- In timeline mode the project plays from 0 to the clip's duration. At the end it **loops** by default; the user can choose to **pause** on the last frame instead.
- Times are stored in seconds. The editor snaps them to frames of the project's rate.
- When a timeline loops, **simulations restart**, so every loop and every export is the same. A setting lets them keep going. The delta of the first frame of a loop is that of a first frame, never negative.
- Scrubbing keeps the simulations' current state: replaying thousands of frames could hang or crash. Later, try caching frames in memory (browser and native) and on disk (native only).

### Clips, tracks and keys

```
Clip  { id, name, duration, tracks, markers }
Track { node, input, component: all | index, before, after, color_space?, keys }
Key   { time, value, to_next: hold | linear | preset | curve }
Side  { hold | repeat | ping_pong | offset, count }      // before, after; count 0: for ever
```

- Clips are stored in the project. A project starts with one, so having several later changes no saved data.
- A track names the input by node and input, as its uniform does. So keys **inside a group are project-wide**, and keys on a **group node's inputs are that instance's**. The project's own inputs can have tracks too.
- What can be keyed: numbers, vectors, colours, booleans and enums. Integers are rounded after interpolating. Booleans and enums only hold.
- A **vector** has one track by default. The user can split it into one per component, which copies its keys, and join it again.
- A **colour** track blends in **OKLab** by default; the user can choose any other space (linear RGB, sRGB, OKLCh, HSV). Hues take the shortest way round.
- Deleting a node deletes its tracks in the same undo step; copying one copies them. Linking a keyed input keeps its track, unused, as its stored value is kept.

### Between keys

- Presets: hold, linear, then ease in, out and in-out in the usual families, back, bounce and elastic.
- A **curve** has handles on the values. The user edits them as relative or absolute, and the segment stores which:
    - **relative**: handles are fractions of the segment's time and of its change in value. The curve scales when a key moves, and one curve drives every component.
    - **absolute**: handles are offsets in seconds and in the value's unit, one pair per component.
- Two keys of equal value have no change to take a fraction of, so a relative curve is flat there: the editor offers absolute handles.
- **Auto smooth** computes absolute handles that pass through the keys without overshooting (a monotone cubic), and again when a key moves.
- A handle's time stays inside its segment, so a curve gives one value at each time.

### Outside the keys

- A track **holds** its first and last value. When looping is turned on for a side, **repeat** is the first choice; ping-pong and offset are the others.
- **Offset** starts each repeat from where the last one ended (Blender's "Repeat with Offset"). It works on numbers, vectors and colours, a colour being a vector: it adds up in the track's blending space, and values that leave the usual range aren't clamped.
- After a finite count, the track holds the value the last repeat ended on. (Blender returns to the plain extrapolation, which jumps.)

### What wins

The page, then the clips, then the stored value. A property the page sets stays the page's **until it releases it**.

Blending clips, per input: the weighted mean of the clips that have a track for it, and below a total weight of 1, the stored value makes up the rest. Colours blend in the space of the heaviest clip's track; booleans and enums take the heaviest clip's value.

### Evaluation

- Tracks are evaluated in Rust, once per frame, in one place shared by the editor and exports, and **written into the uniforms** before the frame program runs. The plan doesn't change, so adding the first key to an input, editing keys and removing them never recompile.
- `uniform_epoch` changes with every uniform written, and with it everything computed once per epoch. Only bump it when a value really changed, and measure a large project with one animated input: if the constants are computed again each frame, let an animated uniform count as a per-frame source.
- An input that's compiled in but isn't an enum can't be keyed. The menu says so.
- **Enums** (and booleans that are compiled in) need a plan per combination of values. The combinations a clip shows are known from its keys, so the editor and an export compile those **ahead**, and a switch only changes which plan runs. Combinations that only come from blending or from the page compile when first needed. Warn that keying an enum makes loading slower, and that a combination not compiled ahead can stutter. Simulation state must survive a switch where both plans have the same item: check how it does between edits today, and reuse that.
- An exported project carries the plans its clips need. Show the size this adds in the export dialog.

### Editor

- **Right-click an unlinked input**, with Blender's words: Insert Keyframes, Insert Single Keyframe, Replace, Delete, Clear Keyframes, Clear Single Keyframes, Show in Curve Editor. "Single" is one component; scalars only get the plain forms. `I` inserts on the hovered input, `Alt I` deletes.
- **Field colours**: animated, on a key, changed but not keyed. A change that isn't keyed is lost at the next frame change: its look must say so. Auto keying is a toggle, off by default.
- **Timeline**: the transport it has, a ruler with the playhead, and a row per track, grouped by node, with its keys. Select, drag, box select, copy, paste, delete, and scale a selection.
- **Curve editor** (required in the first release): pan, zoom and fit; keys and handles to drag, with snapping and axis lock; numeric time and value; the relative and absolute switch; presets with a preview; saved curves; showing and hiding tracks.
- Rows and curves are drawn from the core's evaluation, not from a second implementation in TypeScript.

### Exported components

```
play()  pause()  seek(time)  time  progress  rate  loop
playClip(name, { fade })     setClipWeight(name, weight)
release(name)                // a property is set as today, and given back with this
events: ended, loop, marker
```

Scroll-driven animation is the page setting `progress`. Clip names, durations and markers go into the export's generated types.

## Steps

One commit each, with its tests. Each leaves the project working.

1. **Tracks in the core.** The types, their evaluation, validation, undo, and what copying and deleting nodes does. _Done when_ tables of recorded values cover every interpolation, both handle modes, each side's loops with counts, colour spaces, integers and one-key tracks.
2. **The player plays them.** Tracks in the plan file, written to uniforms; the timeline mode, its end and the simulation restart. _Done when_ a GPU fixture matches at several times and across a loop, a project without tracks costs nothing measurable per frame, and the size growth is reported.
3. **Setting keys.** The menu, the shortcuts, the field colours, auto keying, and rows in the Timeline.
4. **The curve editor.** Handles, both modes, auto smooth, presets, saved curves.
5. **Enums and compiled booleans.** Plans ahead of time, the switch, the warning. _Done when_ switching between two compiled variants shows no late frame on the demo project.
6. **Clips and the page.** Several clips, blending, the component's API and its types, events. _Done when_ a test page plays, fades, scrubs, overrides and releases.
7. **Video export** of a timeline or a range of it, by its duration.
8. **Agents.** Tools to read and edit tracks through the MCP server, and the guide.

## To check before or while building

- Editing a group as text rebuilds its nodes. Tracks need their node ids to survive it; find when they don't, and carry tracks over by name and structure where possible.
- Group text and group bundles leave tracks out at first, with a notice. They may carry them one day, so don't design against it: a track must make sense apart from its project, naming its node and input within its group, and nothing should assume that a group never brings tracks.
- Whether several clips can be edited at once in the Timeline, or one at a time (proposed: one).
- Blender 5.3's source was the reference for its behaviour; its manual couldn't be read. Check the menus in the app.

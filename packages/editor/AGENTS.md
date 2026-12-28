# editor

The Svelte / SvelteFlow front end.

`GraphManager` extends `GraphModel`, making its state reactive and adding UI-only state (sheets) and browser file I/O. Components call model methods (`graph.updateNodeData`, `graph.setNodeType`) rather than editing node data themselves.

## Reactivity

`GraphModel` keeps its state behind overridable factories (`createState`, `createDocument`, `createHistoryCounts`). `GraphManager` returns Svelte state from them.

Documents are `ReactiveGraphDocument`s whose node and edge arrays use `$state.raw`, not `$state`, because SvelteFlow iterates them thousands of times per frame. So mutating a node property in place (`node.data.foo = bar`) is not reactive. The model only replaces nodes and reassigns arrays (as `updateNodeData` does), and new model code must do the same. If something that should update doesn't, check whether it is mutating through a `$state.raw` container. See `reactive-document.svelte.ts` and the comments there.

## Audio

`src/lib/audio/`: the analysis worker (`analysis.worker.ts`, the core analysis of the project's audio files), `analysis.ts` (its main-thread holder, which the preview's plans read as a `BlockSource`) and `playback.ts` (the files played through an `AudioContext`, started and stopped with the transport).

## Live values

The preview starts the devices its plan's `liveNames` call for (`syncInputs` in `preview.svelte.ts`, over `$player`'s `startLiveInputs`), measured on the active preview area's canvas, and advances them once per `Player` frame, so a plan drawn for anything else (thumbnails, an export's fork) reads the same snapshot or, for a fork, the defaults: `forkProgram` clears the source, and `renderFrame` takes the values an agent's `render` gives. The preview asks for gamepads to be watched while paused (`pollPaused`) and shows what a device says is missing (`inputNotice`, beside the microphone's `liveNotice` in `Preview.svelte`). The preview's area is `touch-none` (it pans and zooms by pointer), so a finger on it feeds Touch and pans the view, and never scrolls the page. The component export dialog offers "Touch" only while `readsPointer()`. A Webcam's camera is leased for the plan shown (`syncCameras`, over `CompiledPlan.useCameras`), so it opens when a plan reads it and stops when none does or the preview is destroyed; its refusal is `cameraNotice` (`data-notice="camera"`). `readsCamera()` adds the camera note to the export dialogs, and a video export `holdCameras()`: every frame shows the picture the camera had at its start.
Recording (`preview.svelte.ts`): `startRecording()` starts the project again from 0 and plays, `stopRecording(save)` ends it and gives the bytes to `save` (the app's `graph.addRecording`), `cancelRecording()`, `playRecording(id | undefined)` replaces the devices (no listener, no gamepad read, no camera opened) with the recording's values and, while in memory, its webcam pictures, and throws a damaged recording's message; `recording`, `recordingSeconds`, `recordingNotice` and `replaying` (`pictures`: whether they are still in memory) are for the controls. Webcam pictures never reach the project or a file: `recorded-pictures.ts` compresses them as they come into a WebM (mediabunny; the first of vp9, vp8 and av1 the browser can encode) kept in `preview.pictures` (`PICTURE_MEMORY_LIMIT` 1 GB over all recordings: at the limit pictures stop and values go on, with a `recordingNotice`; with no encoder, values only), and a reload drops them. `VideoExport.recording` and `renderFrame` read the playing recording's values and pictures by time (`recordingNotes(preview, id).picturesGone` for the dialog's option). `?test-handles` on `/editor` sets `window.wgn = { graph, preview, encodeVideo, recordingNotes, renderFrame }` for UI tests (`recording.ui.ts`).

## Views

Code that draws a document reads it through its area's view (`GraphView`, the `DocumentView` context: `path` and `document`) and passes that `path` to type queries. It must not assume the active area.

## Undo

One user action (a pointer press and whatever it drags, a stretch of typing, a grab) is one undo step: `UndoGestures` (`src/lib/undo-gestures.ts`) wraps the edits made during it in the model's gesture, so a control only has to send its commands. An action that isn't a press or typing takes a `hold`; an edit that isn't the user's goes through `separately`.

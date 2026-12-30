# Live inputs: cursor, touch, gamepad, webcam and body tracking

Status: designed 2026-12-22, being built since 2026-12-28: steps 1 to 7 are done; step 8 waits for `animation.md`. The decisions below were settled with the project's owner unless marked **proposed**. The library facts come from web research on that date: check them again before starting step 5.

## Goal

Values from the real world drive a graph: where the cursor is, what a finger or a gamepad does, where a hand, a face or a body is in a webcam, a video or an image. They can be recorded and played back, so a video export has them too.

## What the code has

- **The microphone** (`cpu-tier.md`, "Live input") sets the pattern: a source node, permission asked the first time a project needs it, a notice on the preview when it's refused or unavailable.
- Values computed outside the plan already reach frame values: `PlayerCore.setBlocks` gives numbers by index before each frame, for `FrameSource::Block`.
- Buffers can hold a list of points (`motion-estimation.md` §4.10), but only compute passes write them today.
- The deployed site's policy (`apps/web/kit.config.ts`) allows WASM, blob workers and connections to its own origin only.
- Positions follow the UV node: origin at the bottom left, y up. Texel coordinates have rows going down.

## Decisions

### One way in

- A new frame source, `FrameSource::Live`, by name, and a list in the plan of the ones it reads. The host fills them before each frame, as it does blocks. A graph that reads none costs nothing.
- A **provider** per device lives in the host (TypeScript in the browser, Rust on native) and starts only when the plan names one of its values. Exports carry only the providers they use.
- **Events aren't lost between frames**: a press and release within one frame still shows as pressed for one frame.
- Without the device, permission or support, values keep their defaults and the preview says why.

### Cursor and touch

- **Cursor** node: `position` (UV, f32), `pixel` (i32), `inside` (bool), `down` and `pressed` for each button, wheel movement.
- The position isn't limited to the canvas: outside it, UV leaves 0 to 1 and pixels go negative or past the size. The provider says how far it can see. In a browser that's the window, plus drags that leave it, and the last position is kept beyond. The native app should follow the cursor everywhere.
- **Touch** node: a finger by index, with its position, `down`, pressure and an id kept while it touches. Also the number of fingers.
- `touch-action` stays `auto` unless the project reads touch, so a component doesn't stop its page from scrolling. When it does, the export offers the choice between scrolling and drawing.
- **Gamepad** node: which gamepad, sticks, triggers and buttons by the standard mapping, connected or not. Browsers hide a gamepad until a button is pressed: the notice says to press one. Native: the `gilrs` crate.
- Later and cheap by the same way: keyboard, scroll position, MIDI, device orientation.

### Webcam

- A texture source like Image and Video, with its device and mirroring as settings. Exports can use it, with the page's permission.

### Body tracking

- **MediaPipe Tasks, its latest version**, WASM and models served from our own origin, in a worker, loaded only when a project uses it. Its calls block, hence the worker.
- The user picks the models. The choice shows what each downloads (the runtime, 14 MB, once for all, and with it: 18 MB for the face, 22 for hands, 20 for the body, 24 at full quality and 45 at heavy, 31 for all three; the server may compress the runtime to a fifth):

    | Model | Gives                                                  |
    | ----- | ------------------------------------------------------ |
    | Hands | 21 points a hand, every finger joint, left or right    |
    | Body  | 33 points, in the image and in metres, with visibility |
    | Face  | 478 points, and 52 expression values (blink, smile…)   |

- **Its input** is the webcam, a video or an image. A **video** is analysed ahead, frame by frame in order, as audio files are, and read back by time, so scrubbing and exports are exact. An **image** is analysed once.
- **Two nodes read it**: **Body Point**, where a menu picks the point, giving its position, depth, confidence and whether it's seen; and **Body Points**, all of them in a buffer, to draw skeletons or loop over.
- **Several people**: each keeps an **id while in view**, so person 1 doesn't turn into person 2. MediaPipe gives no such id, so we match people from frame to frame by position. Someone who leaves and comes back may get a new one. The largest number of people is a setting, 1 by default.
- A point that isn't seen keeps its last position and says so.
- **Smoothing** by a One Euro filter, with its amount as a setting, reset when a point is lost.

### Usage data and privacy

- **MediaPipe sends usage metrics to Google** (`odml.pa.googleapis.com`, since 1.0), with no way to turn it off. Its documentation says images stay on the device, and that users' consent must be asked for the metrics.
- Our site's policy blocks the request. Keep `connect-src` as it is, and test that tracking still works while blocked. The native app needs the same rule in its own policy.
- An exported component runs under its page's policy, and its worker blocks the metrics itself: `tracking/worker.js` refuses every request for an address but its own files, so nothing reaches Google from a visitor's page (decided 2026-12-29: blocked in the component, not a notice; evidence in `research/live-tracking-facts.md`). The export dialog says what the tracking adds and what the page must allow whenever the project uses a camera's tracking, and the export's `tracking/README.md` says the same.
- Camera images never leave the device and are never saved in a project.

### Recording

- A recording stores **values** in the project: every live value the graph reads, with its time, as an asset. **Webcam images stay in memory only, until the page reloads**, compressed, with a limit and a notice when it's reached.
- Playing it back replaces the devices, so a **video export** takes a recording and has its cursor, body points and, before a reload, its webcam images. After a reload the values still work, and the export says the images are gone.
- Built (step 4; the controls are in the Timeline, the Assets panel and the video export dialog): `frame-ir/src/recording.rs` (format: header, names, f64 times, f32 columns for each name, a CRC-32 trailer; and `Playback`), the `recording` asset kind, `Preview.startRecording`/`stopRecording`/`playRecording`, and `VideoExport.recording`. Tracks (tracked points, step 6): `LiveRecorder.track` gets each person's set as the plan is given it (`Tracking`'s `listen`, and `resend` when a recording starts), `RecordedInputs.readTracks` and `giveTracks` give them back in the playback and the video export. The webcam pictures are a WebM kept in memory (1 GB over all recordings; past it, or with no encoder, values only with a notice).
- A recording stays raw. A command turns chosen values into **keyframes** (`animation.md`), dropping the keys a chosen tolerance makes needless.

## Steps

One commit each, with its tests.

1. **Live values and the Cursor.** The frame source, the plan's list, providers, defaults. _Done when_ a UI test moves a synthetic pointer inside, outside and across the canvas' edge and reads the values back, and quick clicks are never missed.
2. **Touch and Gamepad.** _Done when_ tests with synthetic events cover several fingers and a mapped gamepad, and a component doesn't stop its page scrolling by default.
3. **Webcam** as a texture, in the editor and in exports. _Done when_ it's tested with the browser's fake camera.
4. **Recording and playback**, and video export from a recording. _Done when_ playing one back gives the same frames as when it was recorded.
5. **Tracking, live.** One model first (hands), through the worker, the nodes, ids and smoothing; then body and face. _Done when_ a recorded clip gives known points within a tolerance, the network log shows nothing sent from our site, and the preview keeps its frame rate while tracking runs.
6. **Tracking videos and images**, ahead of time. Built: `live/tracking/analysis.ts` analyses each file once per models (a worker of its own, every decoded frame in order), keeps the points by time, and `Tracking.beforeFrame` reads them at the seconds `CompiledPlan.trackerSeconds` gives, with that frame's smoothing. A file is one analysis per Blob (a replaced file is analysed again, by the next frame), and each plan keeps what it was given per file and set. The preview shows the progress by the asset's name and the video export waits (`Preview.filesReady`).
7. **Tracking in exports**, with MediaPipe's usage reports blocked in the component. _Done when_ a component works on a page from another origin, and fails clearly under a policy that forbids WASM, workers or the camera.
   Built: the export writes a video's or an image's points as `points/<n>.points` (the editor's analysis, `PointTracks.encode`), and a camera's files under `tracking/` (the worker, MediaPipe's runtime and the models the project uses, licences, README), each checked against its size and SHA-256. The element reads them by address (`trackingUrls`, `pointUrls`) and says a failure in `trackingerror` and `trackingProblem`. The dialog shows what it adds. Proven by `apps/web/ui-tests/tracking-export*.ui.ts`: the page and the component on two origins, nothing asked for but the component's files, and each refusal's event.
8. **Recordings to keyframes**, once the tracks of `animation.md` exist.

## To check before building

- The package's current version, sizes, licences and the models' terms; whether it works with its metrics blocked; whether it needs `eval` (our policy forbids it).
- Speed with one, two and three models beside a heavy graph, since they share the GPU.
- How a list of points gets into a storage buffer: a buffer resource the host writes each frame, as `writeArray` does for textures. WebGL 2 has no buffers, so Body Points needs a texture form there, or to be refused by the compatibility check.
- Matching people when they cross, with a real clip.
- Results aren't promised to be the same between runs or devices. Tests need tolerances.

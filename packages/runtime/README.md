# $runtime

Draws the render plan [$core](../core/) generates with WebGPU: on a canvas, or read back as pixels for exports. A plan draws a linear colour into a float texture, then a presentation pass encodes it in the colour space asked for (sRGB or Display P3). `Player` keeps project time, at a fixed frame rate or in real time.

```ts
import { GraphModel } from "$core";
import { CanvasTarget, Player, Renderer, SimulationState } from "$runtime";

const graph = new GraphModel();
const renderer = await Renderer.create();
const compiled = await renderer.compile(graph.renderPlan());

const target = new CanvasTarget(renderer, canvas);
target.configure({ width: 1920, height: 1080 }, "display-p3");

const state = new SimulationState(renderer.device);
const player = new Player({ fps: 60, realtime: false }, (frame) => {
	target.render(compiled, frame, state);
});
player.play();
```

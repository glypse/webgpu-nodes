/** The package root's players and backends: the same classes, with a frame meter and frame timers. */
import type { FrameInputs, PlayerClock, Timing } from "./core";
import type { FrameLoop } from "./frame-loop";
import { FrameMeter } from "./frame-meter";
import { Player as BasePlayer } from "./player";
import { WebGl2Backend as BaseWebGl2Backend } from "./webgl2/backend";
import { glFrameTimer } from "./webgl2/timer";
import { WebGpuBackend as BaseWebGpuBackend } from "./webgpu/backend";
import { gpuFrameTimer } from "./webgpu/gpu-timer";

export class Player extends BasePlayer {
	declare readonly meter: FrameMeter;

	constructor(
		clock: PlayerClock,
		timing: Timing,
		onFrame: (frame: FrameInputs) => Promise<unknown> | undefined,
		frames?: FrameLoop,
	) {
		super(clock, timing, onFrame, frames, new FrameMeter());
	}
}

export class WebGpuBackend extends BaseWebGpuBackend {
	static override create(): Promise<BaseWebGpuBackend> {
		return BaseWebGpuBackend.create(gpuFrameTimer);
	}
}

export class WebGl2Backend extends BaseWebGl2Backend {
	static override create(): BaseWebGl2Backend {
		return BaseWebGl2Backend.create(glFrameTimer);
	}
}

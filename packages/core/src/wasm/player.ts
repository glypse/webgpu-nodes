import type { PlayerClock as PlayerClockHandle } from "../../wasm/core_wasm.js";
import { core } from "./init";

export type { PlayerClockHandle };

/** The project clock of the WASM core: a player's time, which outlives its plan. */
export function createPlayerClock(fps: number, realtime: boolean): PlayerClockHandle {
	return new (core().PlayerClock)(fps, realtime);
}

/**
 * A One Euro filter (Casiez, Roussel and Vogel, CHI 2012) over `count` independent numbers. Each
 * number has its own state, and a number whose point is lost is `reset`: its next sample is
 * taken as it is, with no glide from the old place.
 *
 * A sample's cutoff is `minCutoff(smoothing) + BETA * |speed|`, the speed being the filtered
 * slope of the number, in units a second (a unit is a picture's width). The minimum cutoff sets
 * the steadiness: `CUTOFF_AT_HALF * 2 ** (4 * (0.5 - smoothing))` Hz, so each 0.25 of smoothing
 * halves it. The beta opens the filter for a fast move. The constants were chosen by simulation
 * at 30 a second: at smoothing 0.5 a still point with 1 to 3 px of jitter at 640 wide comes out
 * under 0.5 px, and a move of one picture width a second lags by 1.3 frames. Smoothing 0 passes
 * the value through, untouched.
 */

/** The minimum cutoff at smoothing 0.5, in Hz. */
const CUTOFF_AT_HALF = 0.05;
/** Hz added for each unit of speed. */
export const BETA = 1.5;
/** The cutoff of the slope itself, in Hz. */
const SLOPE_CUTOFF = 1;

/** The minimum cutoff for `smoothing` (0 to 1), in Hz. */
export function minCutoff(smoothing: number): number {
	return CUTOFF_AT_HALF * 2 ** (4 * (0.5 - smoothing));
}

/** The smoothing factor of a cutoff over a time step: 1 passes the input, 0 holds. */
function alpha(seconds: number, cutoff: number): number {
	const tau = 1 / (2 * Math.PI * cutoff);
	return seconds / (seconds + tau);
}

/** The shortest time step taken, in seconds: a repeated time doesn't divide by zero. */
const MIN_STEP = 1e-3;

import { at } from "./points";

export class OneEuro {
	readonly #value: Float64Array;
	readonly #slope: Float64Array;
	readonly #time: Float64Array;
	readonly #started: Uint8Array;

	constructor(count: number) {
		this.#value = new Float64Array(count);
		this.#slope = new Float64Array(count);
		this.#time = new Float64Array(count);
		this.#started = new Uint8Array(count);
	}

	/** Forgets number `index`: its next sample starts over. */
	reset(index: number): void {
		this.#started[index] = 0;
	}

	/**
	 * The filtered value of number `index` at `time` (seconds), for the raw `value`. `smoothing`
	 * is 0 to 1; 0 returns `value` and forgets the number.
	 */
	filter(index: number, time: number, value: number, smoothing: number): number {
		if (!(smoothing > 0)) {
			this.#started[index] = 0;
			return value;
		}
		if (at(this.#started, index) === 0) {
			this.#started[index] = 1;
			this.#value[index] = value;
			this.#slope[index] = 0;
			this.#time[index] = time;
			return value;
		}
		const seconds = Math.max(time - at(this.#time, index), MIN_STEP);
		this.#time[index] = time;
		const raw = (value - at(this.#value, index)) / seconds;
		const slopeAlpha = alpha(seconds, SLOPE_CUTOFF);
		const slope = slopeAlpha * raw + (1 - slopeAlpha) * at(this.#slope, index);
		this.#slope[index] = slope;
		const cutoff = minCutoff(smoothing) + BETA * Math.abs(slope);
		const a = alpha(seconds, cutoff);
		const filtered = a * value + (1 - a) * at(this.#value, index);
		this.#value[index] = filtered;
		return filtered;
	}
}

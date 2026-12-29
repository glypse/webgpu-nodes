/**
 * A worker's result as the points of a picture (`People` takes these). Shared by the live
 * trackers and the analysis of files, so neither needs the other.
 */
import type { TrackingResult } from "./messages";
import { at, type Body, type Face, type Hand, type Landmark, type Picture } from "./points";

/** `count` points from `start` in `flat`, each `stride` numbers: x, y, z and visibility when `stride` is 4. */
function pointsOf(flat: Float32Array, start: number, count: number, stride: 3 | 4): Landmark[] {
	return Array.from({ length: count }, (_, i) => {
		const o = start + i * stride;
		const point: Landmark = { x: at(flat, o), y: at(flat, o + 1), z: at(flat, o + 2) };
		return stride === 4 ? { ...point, visibility: at(flat, o + 3) } : point;
	});
}

/** A worker's result, as the points of the picture `People` takes. */
export function pictureOf(result: TrackingResult): Picture {
	const hands: Hand[] = [];
	if (result.hands) {
		const { count, landmarks, world, handedness } = result.hands;
		for (let i = 0; i < count; i++) {
			hands.push({
				handedness: at(handedness, i * 2) === 1 ? "Right" : "Left",
				score: at(handedness, i * 2 + 1),
				landmarks: pointsOf(landmarks, i * 21 * 3, 21, 3),
				worldLandmarks: pointsOf(world, i * 21 * 3, 21, 3),
			});
		}
	}
	const bodies: Body[] = [];
	if (result.body) {
		const { count, landmarks, world } = result.body;
		for (let i = 0; i < count; i++) {
			bodies.push({
				landmarks: pointsOf(landmarks, i * 33 * 4, 33, 4),
				worldLandmarks: pointsOf(world, i * 33 * 3, 33, 3),
			});
		}
	}
	const faces: Face[] = [];
	if (result.face) {
		const { count, landmarks, expressions } = result.face;
		for (let i = 0; i < count; i++) {
			faces.push({
				landmarks: pointsOf(landmarks, i * 478 * 3, 478, 3),
				blendshapes: Array.from({ length: 52 }, (_, k) => at(expressions, i * 52 + k)),
			});
		}
	}
	return { hands, bodies, faces };
}

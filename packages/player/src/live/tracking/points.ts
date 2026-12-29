/**
 * MediaPipe's results for one picture, turned into the numbers the player takes: per point
 * `TRACKING_STRIDE` (8) numbers, in `frame-ir`'s `CHANNELS` order (`tracking.rs`): x, y, depth,
 * confidence, seen, then metres x, y, z. The expressions are one number each.
 *
 * Positions come out with y up, as the player's UV space has it. A mirrored picture (`mirror`)
 * flips x of the positions and of the metres. The library's left and right are the person's own,
 * whatever the mirror, so the pictures it is given are never mirrored and its labels are used
 * as they come: "Left and Right handedness correspond to the subject's hands, not the viewer.
 * Passing a horizontally mirrored image will invert these outputs." (`@mediapipe/tasks-vision`
 * 1.5.0, `vision.d.ts`, the `handedness` notes at lines 1189 and 1196.)
 */

/** One point of a picture. `x` and `y` run from 0 to 1 with y down; `z` is smaller nearer, on the scale of x. */
export type Landmark = {
	readonly x: number;
	readonly y: number;
	readonly z: number;
	/** A body point's visibility; a missing one is taken as fully visible. */
	readonly visibility?: number;
};

/** A hand: its 21 points, their 21 metres, and the score of its label. */
export type Hand = {
	readonly handedness: "Left" | "Right";
	readonly score: number;
	readonly landmarks: readonly Landmark[];
	readonly worldLandmarks: readonly Landmark[];
};

/** A body: 33 points and their 33 metres. */
export type Body = {
	readonly landmarks: readonly Landmark[];
	readonly worldLandmarks: readonly Landmark[];
};

/** A face: 478 points, and 52 blendshape scores in the model's order. */
export type Face = {
	readonly landmarks: readonly Landmark[];
	readonly blendshapes: readonly number[];
};

/** Everything a tracker found in one picture. A list is empty when nothing of its kind was found. */
export type Picture = {
	readonly hands: readonly Hand[];
	readonly bodies: readonly Body[];
	readonly faces: readonly Face[];
};

/**
 * An element of an array the code indexes by construction (a set, a point, a slot): the
 * `noUncheckedIndexedAccess` type says it may be missing, and throws if it is.
 */
export function at<T>(values: ArrayLike<T>, index: number): T {
	const value = values[index];
	if (value === undefined)
		throw new RangeError(`no element ${String(index)} of ${String(values.length)}`);
	return value;
}

/** Points of a set, as the model gives them. */
export const HAND_POINTS = 21;
export const BODY_POINTS = 33;
export const FACE_POINTS = 478;
export const EXPRESSIONS = 52;

/** The numbers a point takes: `TRACKING_STRIDE` in `core.ts`. */
const STRIDE = 8;

/**
 * Writes one point at `at`. The metres are zero when the set has none (the face).
 * Metres: y is negated, as the world points are y down. A world z is smaller the closer the point
 * is to the camera (`vision.d.ts`, the `Landmark` note at line 2177), so it is negated to be
 * towards the viewer positive, like the depth.
 */
function writePoint(
	point: Landmark,
	world: Landmark | undefined,
	confidence: number,
	mirror: boolean,
	out: Float32Array,
	index: number,
): void {
	out[index] = mirror ? 1 - point.x : point.x;
	out[index + 1] = 1 - point.y;
	out[index + 2] = -point.z;
	out[index + 3] = confidence;
	out[index + 4] = 1;
	if (world) {
		out[index + 5] = mirror ? -world.x : world.x;
		out[index + 6] = -world.y;
		out[index + 7] = -world.z;
	} else {
		out[index + 5] = 0;
		out[index + 6] = 0;
		out[index + 7] = 0;
	}
}

/** Writes a hand's 21 points into `out` (`HAND_POINTS * 8` numbers); confidence is its score. */
export function writeHand(hand: Hand, mirror: boolean, out: Float32Array): void {
	for (let p = 0; p < HAND_POINTS; p++) {
		const point = hand.landmarks[p];
		if (point === undefined)
			throw new RangeError(`a hand has ${String(hand.landmarks.length)} points`);
		writePoint(point, hand.worldLandmarks[p], hand.score, mirror, out, p * STRIDE);
	}
}

/** Writes a body's 33 points into `out`; confidence is each point's visibility. */
export function writeBody(body: Body, mirror: boolean, out: Float32Array): void {
	for (let p = 0; p < BODY_POINTS; p++) {
		const point = body.landmarks[p];
		if (point === undefined)
			throw new RangeError(`a body has ${String(body.landmarks.length)} points`);
		writePoint(point, body.worldLandmarks[p], point.visibility ?? 1, mirror, out, p * STRIDE);
	}
}

/** Writes a face's 478 points into `out`: confidence 1, no metres. */
export function writeFace(face: Face, mirror: boolean, out: Float32Array): void {
	for (let p = 0; p < FACE_POINTS; p++) {
		const point = face.landmarks[p];
		if (point === undefined)
			throw new RangeError(`a face has ${String(face.landmarks.length)} points`);
		writePoint(point, undefined, 1, mirror, out, p * STRIDE);
	}
}

/** Writes a face's expressions into `out` (`EXPRESSIONS` numbers, one each). */
export function writeExpressions(face: Face, out: Float32Array): void {
	for (let e = 0; e < EXPRESSIONS; e++) {
		const score = face.blendshapes[e];
		if (score === undefined)
			throw new RangeError(`a face has ${String(face.blendshapes.length)} expressions`);
		out[e] = score;
	}
}

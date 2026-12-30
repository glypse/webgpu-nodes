/**
 * Gives each person a slot that keeps its id while in view. MediaPipe lists the people of a
 * picture in an order that may change, so each found body, face or hand is matched to the slot
 * whose last position of that kind is nearest. A slot not seen for `FREE_AFTER` seconds is free.
 *
 * Per frame, in this order:
 * - a body goes to the slot whose last body is nearest, the closest pairs first, when within
 *   `MATCH_LIMIT` body widths; a body matching none takes the lowest free slot;
 * - a face does the same with the slot's last face;
 * - a hand goes to the slot whose body's wrist is nearest when bodies are found, within
 *   `MATCH_LIMIT` hand lengths; a hand matching none, and a face matching none, joins the slot
 *   that lacks that set and is nearest (no limit), so that with one person everything is person 0;
 *   with no such slot it takes the lowest free one.
 * A slot holds one body, one face and at most one left and one right hand. A set not found in a
 * frame keeps its last positions, with `seen` and `confidence` 0, and its points start over when
 * found again.
 */

import { OneEuro } from "./filter";
import {
	at,
	type Body,
	BODY_POINTS,
	EXPRESSIONS,
	type Face,
	FACE_POINTS,
	type Hand,
	HAND_POINTS,
	type Landmark,
	type Picture,
	writeBody,
	writeExpressions,
	writeFace,
	writeHand,
} from "./points";

/** The sets of a person, in the order of the core's `trackingSets` indices. */
export const TRACKING_SETS = ["body", "leftHand", "rightHand", "face", "expression"] as const;
export type TrackingSet = (typeof TRACKING_SETS)[number];

/** Whether `name` is a set's name, as `TRACKING_SETS` has it. */
export function isTrackingSet(name: string): name is TrackingSet {
	return (TRACKING_SETS as readonly string[]).includes(name);
}

/** The most people a tracker follows. */
export const MAX_PEOPLE = 4;

const BODY = 0;
const LEFT_HAND = 1;
const RIGHT_HAND = 2;
const FACE = 3;
const EXPRESSION = 4;
const SETS = TRACKING_SETS.length;
/** Numbers per point, and points, by set: expressions one number each. */
const STRIDE = [8, 8, 8, 8, 1];
const POINTS = [BODY_POINTS, HAND_POINTS, HAND_POINTS, FACE_POINTS, EXPRESSIONS];
const VALUES = POINTS.map((points, set) => points * at(STRIDE, set));
/** The channels a point's position is filtered on: x, y, depth and the metres. */
const FILTERED = [0, 1, 2, 5, 6, 7];

/** Seconds a slot may go unseen before it is free. */
const FREE_AFTER = 1;
/** How far a match may be, in the item's own size (a body's shoulders, a hand's length, a face's eyes). */
const MATCH_LIMIT = 2;

type Anchor = { readonly x: number; readonly y: number; readonly size: number };
type Candidate = { readonly item: number; readonly key: number; readonly distance: number };

type Slot = {
	inUse: boolean;
	lastSeen: number;
	/** The last position of any set, for the nearest-slot rule. */
	readonly centre: Float64Array;
	/** The last anchor of each set (x, y pairs by set); `anchored` says which are known. */
	readonly anchor: Float64Array;
	readonly anchored: Uint8Array;
	/** The body's last wrists (left, right): x and y pairs. */
	readonly wrists: Float64Array;
	/** Which sets were found in the current frame. */
	readonly seen: Uint8Array;
	/** Each set's numbers as the player takes them. */
	readonly values: Float32Array[];
	readonly filters: OneEuro[];
};

function newSlot(): Slot {
	return {
		inUse: false,
		lastSeen: -Infinity,
		centre: new Float64Array(2),
		anchor: new Float64Array(SETS * 2),
		anchored: new Uint8Array(SETS),
		wrists: new Float64Array(4),
		seen: new Uint8Array(SETS),
		values: VALUES.map((count) => new Float32Array(count)),
		filters: VALUES.map((count) => new OneEuro(count)),
	};
}

function distance(
	a: { readonly x: number; readonly y: number },
	b: { readonly x: number; readonly y: number },
): number {
	return Math.hypot(a.x - b.x, a.y - b.y);
}

/** The mean of some of a picture's points. */
function meanOf(points: readonly Landmark[], indices: readonly number[]): { x: number; y: number } {
	let x = 0;
	let y = 0;
	for (const index of indices) {
		const point = points[index];
		if (point === undefined)
			throw new RangeError(`no point ${String(index)} of ${String(points.length)}`);
		x += point.x;
		y += point.y;
	}
	return { x: x / indices.length, y: y / indices.length };
}

/** A body's anchor: the middle of its shoulders and hips; its size, the shoulders' width. */
function bodyAnchor(body: Body): Anchor {
	const centre = meanOf(body.landmarks, [11, 12, 23, 24]);
	const shoulders = distance(at(body.landmarks, 11), at(body.landmarks, 12));
	return { ...centre, size: shoulders };
}

/** A face's anchor: the middle of its points; its size, the distance between the outer eye corners. */
function faceAnchor(face: Face): Anchor {
	let x = 0;
	let y = 0;
	for (const point of face.landmarks) {
		x += point.x;
		y += point.y;
	}
	const count = face.landmarks.length;
	return {
		x: x / count,
		y: y / count,
		size: distance(at(face.landmarks, 33), at(face.landmarks, 263)),
	};
}

/** A hand's anchor: its wrist; its size, the wrist to the middle knuckle. */
function handAnchor(hand: Hand): Anchor {
	const wrist = at(hand.landmarks, 0);
	return { x: wrist.x, y: wrist.y, size: distance(wrist, at(hand.landmarks, 9)) };
}

/**
 * The greedy match of items to keys: the closest pairs first, each item and each key once.
 * Returns the key of each item, or -1.
 */
function closestPairs(candidates: Candidate[], items: number, keys: number): Int32Array {
	candidates.sort((a, b) => a.distance - b.distance);
	const keyOf = new Int32Array(items).fill(-1);
	const taken = new Uint8Array(keys);
	for (const candidate of candidates) {
		if (at(keyOf, candidate.item) >= 0 || taken[candidate.key]) continue;
		keyOf[candidate.item] = candidate.key;
		taken[candidate.key] = 1;
	}
	return keyOf;
}

/** The numbers of a point channel that are not filtered, for each point: seen and confidence. */
function copyUnfiltered(raw: Float32Array, out: Float32Array, points: number): void {
	for (let p = 0; p < points; p++) {
		out[p * 8 + 3] = at(raw, p * 8 + 3);
		out[p * 8 + 4] = at(raw, p * 8 + 4);
	}
}

export class People {
	readonly #slots: Slot[];
	/** The raw conversion of the item being placed, one per set. */
	readonly #raw: Float32Array[] = VALUES.map((count) => new Float32Array(count));

	/** Follows `count` people, from 1 to `MAX_PEOPLE`. */
	constructor(count: number) {
		if (!Number.isInteger(count) || count < 1 || count > MAX_PEOPLE) {
			throw new RangeError(`people must be 1 to ${String(MAX_PEOPLE)}, not ${String(count)}`);
		}
		this.#slots = Array.from({ length: count }, newSlot);
	}

	/** The numbers of person `person` for `set`: a copy-free view, zeros when the slot is free. */
	points(person: number, set: TrackingSet): Float32Array {
		const slot = this.#slots[person];
		if (slot === undefined) throw new RangeError(`no person ${String(person)}`);
		return at(slot.values, TRACKING_SETS.indexOf(set));
	}

	/**
	 * Takes one picture at `time` seconds. `smoothing` is 0 to 1 (0 passes values through); `mirror`
	 * flips the picture's x.
	 */
	update(
		picture: Picture,
		time: number,
		options: { readonly mirror: boolean; readonly smoothing: number },
	): void {
		const { mirror } = options;
		const smoothing = options.smoothing > 0 ? Math.min(options.smoothing, 1) : 0;
		for (const slot of this.#slots) {
			if (slot.inUse && time - slot.lastSeen >= FREE_AFTER) this.#free(slot);
			slot.seen.fill(0);
		}

		// Bodies: matched by anchor, else the lowest free slot.
		const bodyAnchors = picture.bodies.map(bodyAnchor);
		const bodyKeys = this.#match(bodyAnchors, BODY);
		picture.bodies.forEach((body, item) => {
			const key = at(bodyKeys, item);
			if (key < 0) return;
			this.#placeBody(key, body, at(bodyAnchors, item), time, mirror, smoothing);
		});
		picture.bodies.forEach((body, item) => {
			if (at(bodyKeys, item) >= 0) return;
			const slot = this.#lowestFree();
			if (slot >= 0)
				this.#placeBody(
					slot * SETS + BODY,
					body,
					at(bodyAnchors, item),
					time,
					mirror,
					smoothing,
				);
		});

		// Faces: matched by anchor, else the nearest slot lacking a face, else the lowest free slot.
		const faceAnchors = picture.faces.map(faceAnchor);
		const faceKeys = this.#match(faceAnchors, FACE);
		picture.faces.forEach((face, item) => {
			const key = at(faceKeys, item);
			if (key < 0) return;
			this.#placeFace(key, face, at(faceAnchors, item), time, mirror, smoothing);
		});
		picture.faces.forEach((face, item) => {
			if (at(faceKeys, item) >= 0) return;
			const anchor = at(faceAnchors, item);
			const key = this.#fallback(anchor, FACE);
			if (key >= 0) this.#placeFace(key, face, anchor, time, mirror, smoothing);
		});

		// Hands: by the body's wrists when bodies are found, else as faces are.
		this.#placeHands(picture.hands, time, mirror, smoothing, picture.bodies.length > 0);

		for (const slot of this.#slots) {
			if (!slot.inUse) continue;
			for (let set = 0; set < SETS; set++) {
				if (slot.seen[set] === 0) this.#markUnseen(slot, set);
			}
		}
	}

	#free(slot: Slot): void {
		slot.inUse = false;
		slot.lastSeen = -Infinity;
		slot.anchored.fill(0);
		slot.centre.fill(0);
		for (let set = 0; set < SETS; set++) {
			at(slot.values, set).fill(0);
			this.#resetAll(slot, set);
		}
	}

	#resetAll(slot: Slot, set: number): void {
		const filter = at(slot.filters, set);
		for (let i = 0; i < at(VALUES, set); i++) filter.reset(i);
	}

	#lowestFree(): number {
		return this.#slots.findIndex((slot) => !slot.inUse);
	}

	/** The nearest slot in use that lacks `set` this frame, or the lowest free one. Returns a key. */
	#fallback(anchor: Anchor, set: number): number {
		let best = -1;
		let bestDistance = Infinity;
		this.#slots.forEach((slot, index) => {
			if (!slot.inUse || slot.seen[set] !== 0) return;
			const d = distance(anchor, { x: at(slot.centre, 0), y: at(slot.centre, 1) });
			if (d < bestDistance) {
				bestDistance = d;
				best = index;
			}
		});
		if (best >= 0) return best * SETS + set;
		const free = this.#lowestFree();
		return free >= 0 ? free * SETS + set : -1;
	}

	/** Matches the items' anchors to slots' last anchors of `set`, within the limit: the keys, or -1. */
	#match(anchors: readonly Anchor[], set: number): Int32Array {
		const candidates: Candidate[] = [];
		anchors.forEach((anchor, item) => {
			this.#slots.forEach((slot, index) => {
				if (!slot.inUse || slot.anchored[set] === 0 || slot.seen[set] !== 0) return;
				const d = distance(anchor, {
					x: at(slot.anchor, set * 2),
					y: at(slot.anchor, set * 2 + 1),
				});
				if (d <= MATCH_LIMIT * anchor.size)
					candidates.push({ item, key: index * SETS + set, distance: d });
			});
		});
		return closestPairs(candidates, anchors.length, this.#slots.length * SETS);
	}

	#placeBody(
		key: number,
		body: Body,
		anchor: Anchor,
		time: number,
		mirror: boolean,
		smoothing: number,
	): void {
		const slot = at(this.#slots, Math.floor(key / SETS));
		writeBody(body, mirror, at(this.#raw, BODY));
		this.#commit(slot, BODY, anchor, time, smoothing);
		slot.wrists[0] = at(body.landmarks, 15).x;
		slot.wrists[1] = at(body.landmarks, 15).y;
		slot.wrists[2] = at(body.landmarks, 16).x;
		slot.wrists[3] = at(body.landmarks, 16).y;
	}

	#placeFace(
		key: number,
		face: Face,
		anchor: Anchor,
		time: number,
		mirror: boolean,
		smoothing: number,
	): void {
		const slot = at(this.#slots, Math.floor(key / SETS));
		writeFace(face, mirror, at(this.#raw, FACE));
		this.#commit(slot, FACE, anchor, time, smoothing);
		writeExpressions(face, at(this.#raw, EXPRESSION));
		this.#commit(slot, EXPRESSION, anchor, time, smoothing);
	}

	#placeHands(
		hands: readonly Hand[],
		time: number,
		mirror: boolean,
		smoothing: number,
		bodiesFound: boolean,
	): void {
		const anchors = hands.map(handAnchor);
		const sets = hands.map((hand) => (hand.handedness === "Left" ? LEFT_HAND : RIGHT_HAND));
		const keys = new Int32Array(hands.length).fill(-1);
		if (bodiesFound) {
			const candidates: Candidate[] = [];
			hands.forEach((_, item) => {
				const set = at(sets, item);
				const anchor = at(anchors, item);
				this.#slots.forEach((slot, index) => {
					if (!slot.inUse || slot.anchored[BODY] === 0 || slot.seen[set] !== 0) return;
					const near = Math.min(
						distance(anchor, { x: at(slot.wrists, 0), y: at(slot.wrists, 1) }),
						distance(anchor, { x: at(slot.wrists, 2), y: at(slot.wrists, 3) }),
					);
					if (near <= MATCH_LIMIT * anchor.size)
						candidates.push({ item, key: index * SETS + set, distance: near });
				});
			});
			const matched = closestPairs(candidates, hands.length, this.#slots.length * SETS);
			for (let item = 0; item < hands.length; item++) keys[item] = at(matched, item);
		}
		hands.forEach((hand, item) => {
			const key = at(keys, item);
			if (key < 0) return;
			this.#placeHand(
				Math.floor(key / SETS),
				hand,
				at(anchors, item),
				at(sets, item),
				time,
				mirror,
				smoothing,
			);
		});
		hands.forEach((hand, item) => {
			if (at(keys, item) >= 0) return;
			const key = this.#fallback(at(anchors, item), at(sets, item));
			if (key >= 0)
				this.#placeHand(
					Math.floor(key / SETS),
					hand,
					at(anchors, item),
					at(sets, item),
					time,
					mirror,
					smoothing,
				);
		});
	}

	#placeHand(
		index: number,
		hand: Hand,
		anchor: Anchor,
		set: number,
		time: number,
		mirror: boolean,
		smoothing: number,
	): void {
		writeHand(hand, mirror, at(this.#raw, set));
		this.#commit(at(this.#slots, index), set, anchor, time, smoothing);
	}

	/** Puts the raw numbers of `set` into the slot's values, filtered; the slot's anchors and time follow. */
	#commit(slot: Slot, set: number, anchor: Anchor, time: number, smoothing: number): void {
		slot.inUse = true;
		slot.lastSeen = time;
		slot.seen[set] = 1;
		slot.centre[0] = anchor.x;
		slot.centre[1] = anchor.y;
		slot.anchor[set * 2] = anchor.x;
		slot.anchor[set * 2 + 1] = anchor.y;
		slot.anchored[set] = 1;
		const raw = at(this.#raw, set);
		const out = at(slot.values, set);
		const filter = at(slot.filters, set);
		if (set === EXPRESSION) {
			for (let i = 0; i < out.length; i++)
				out[i] = filter.filter(i, time, at(raw, i), smoothing);
			return;
		}
		for (let p = 0; p < at(POINTS, set); p++) {
			for (const channel of FILTERED) {
				const index = p * 8 + channel;
				out[index] = filter.filter(index, time, at(raw, index), smoothing);
			}
		}
		copyUnfiltered(raw, out, at(POINTS, set));
	}

	/** A set not found this frame: its last positions stay, with `seen` and confidence 0, and start over. */
	#markUnseen(slot: Slot, set: number): void {
		this.#resetAll(slot, set);
		if (set === EXPRESSION) return;
		const out = at(slot.values, set);
		for (let p = 0; p < at(POINTS, set); p++) {
			out[p * 8 + 3] = 0;
			out[p * 8 + 4] = 0;
		}
	}
}

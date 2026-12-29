import { describe, expect, test } from "bun:test";

import { People, type TrackingSet } from "./people";
import { at, type Body, type Face, type Hand, type Landmark, type Picture } from "./points";

const point = (x: number, y: number): Landmark => ({ x, y, z: 0 });

/** A body centred on (cx, cy): its shoulders are `width` apart, its wrists at the sides. */
function body(cx: number, cy: number, width = 0.2): Body {
	const landmarks = Array.from({ length: 33 }, () => point(cx, cy));
	landmarks[11] = point(cx - width / 2, cy - 0.1);
	landmarks[12] = point(cx + width / 2, cy - 0.1);
	landmarks[23] = point(cx - 0.05, cy + 0.1);
	landmarks[24] = point(cx + 0.05, cy + 0.1);
	landmarks[15] = point(cx - 0.15, cy + 0.05);
	landmarks[16] = point(cx + 0.15, cy + 0.05);
	return { landmarks, worldLandmarks: landmarks };
}

/** A hand whose wrist is at (x, y), its middle knuckle `length` above. */
function hand(handedness: "Left" | "Right", x: number, y: number, length = 0.05): Hand {
	const landmarks = Array.from({ length: 21 }, () => point(x, y));
	landmarks[9] = point(x, y - length);
	return { handedness, score: 0.9, landmarks, worldLandmarks: landmarks };
}

function face(cx: number, cy: number, width = 0.1): Face {
	const landmarks = Array.from({ length: 478 }, () => point(cx, cy));
	landmarks[33] = point(cx - width / 2, cy);
	landmarks[263] = point(cx + width / 2, cy);
	return { landmarks, blendshapes: Array.from({ length: 52 }, () => 0) };
}

const NONE: Picture = { hands: [], bodies: [], faces: [] };
const OPTIONS = { mirror: false, smoothing: 0 };

/** The x of a set's first point, and whether it's seen, for a person. */
function nose(
	people: People,
	person: number,
	set: TrackingSet = "body",
): { x: number; y: number; seen: number; confidence: number } {
	const values = people.points(person, set);
	return { x: at(values, 0), y: at(values, 1), seen: at(values, 4), confidence: at(values, 3) };
}

describe("People", () => {
	test("a body keeps its id as two bodies cross and the library swaps their order", () => {
		const people = new People(2);
		let time = 0;
		for (let k = 0; k <= 20; k++) {
			const a = 0.3 + 0.02 * k;
			const b = 0.7 - 0.02 * k;
			const pair = [body(a, 0.45), body(b, 0.55)];
			const bodies = k < 10 ? pair : [at(pair, 1), at(pair, 0)];
			people.update({ ...NONE, bodies }, time, OPTIONS);
			time += 1 / 30;
			expect(nose(people, 0).x).toBeCloseTo(a, 5);
			expect(nose(people, 1).x).toBeCloseTo(b, 5);
		}
	});

	test("a person out of view within a second keeps the id, and a free one takes the next slot", () => {
		const people = new People(3);
		people.update({ ...NONE, bodies: [body(0.2, 0.5), body(0.8, 0.5)] }, 0, OPTIONS);
		people.update({ ...NONE, bodies: [body(0.2, 0.5)] }, 0.5, OPTIONS);
		people.update({ ...NONE, bodies: [body(0.2, 0.5), body(0.8, 0.5)] }, 0.9, OPTIONS);
		expect(nose(people, 1).x).toBeCloseTo(0.8, 5);
		people.update(
			{ ...NONE, bodies: [body(0.2, 0.5), body(0.8, 0.5), body(0.5, 0.2)] },
			1.0,
			OPTIONS,
		);
		expect(nose(people, 2).x).toBeCloseTo(0.5, 5);
	});

	test("a person out of view for more than a second frees its slot", () => {
		const people = new People(2);
		people.update({ ...NONE, bodies: [body(0.2, 0.5), body(0.8, 0.5)] }, 0, OPTIONS);
		people.update({ ...NONE, bodies: [body(0.2, 0.5)] }, 0.9, OPTIONS);
		people.update({ ...NONE, bodies: [body(0.2, 0.5), body(0.5, 0.2)] }, 2, OPTIONS);
		expect(nose(people, 1).x).toBeCloseTo(0.5, 5);
		expect(nose(people, 1).y).toBeCloseTo(0.8, 5);
		people.update(
			{ ...NONE, bodies: [body(0.2, 0.5), body(0.5, 0.2), body(0.9, 0.9)] },
			2.1,
			OPTIONS,
		);
		expect(nose(people, 1).x).toBeCloseTo(0.5, 5);
	});

	test("hands go to the bodies whose wrist is nearest", () => {
		const people = new People(2);
		const a = body(0.25, 0.5);
		const b = body(0.75, 0.5);
		people.update({ ...NONE, bodies: [a, b] }, 0, OPTIONS);
		const leftOfB = hand("Left", 0.75 - 0.15 + 0.01, 0.55);
		const rightOfA = hand("Right", 0.25 + 0.15 - 0.01, 0.55);
		people.update({ ...NONE, bodies: [b, a], hands: [leftOfB, rightOfA] }, 1 / 30, OPTIONS);
		expect(nose(people, 1, "leftHand").seen).toBe(1);
		expect(nose(people, 1, "leftHand").x).toBeCloseTo(0.61, 5);
		expect(nose(people, 0, "rightHand").seen).toBe(1);
		expect(nose(people, 0, "rightHand").x).toBeCloseTo(0.39, 5);
		expect(nose(people, 0, "leftHand").seen).toBe(0);
	});

	test("one person's two hands are person 0 when only hands are found, whichever appears first", () => {
		const people = new People(2);
		people.update({ ...NONE, hands: [hand("Right", 0.8, 0.5)] }, 0, OPTIONS);
		expect(nose(people, 0, "rightHand").seen).toBe(1);
		people.update({ ...NONE, hands: [hand("Left", 0.2, 0.5)] }, 1 / 30, OPTIONS);
		expect(nose(people, 0, "leftHand").seen).toBe(1);
		expect(nose(people, 0, "rightHand").seen).toBe(0);
		expect(nose(people, 0, "rightHand").x).toBeCloseTo(0.8, 5);
		expect(nose(people, 1, "leftHand").seen).toBe(0);
		expect(nose(people, 1, "rightHand").seen).toBe(0);
	});

	test("hands alone with one person and both appearing together are person 0", () => {
		const people = new People(2);
		people.update(
			{ ...NONE, hands: [hand("Left", 0.2, 0.5), hand("Right", 0.8, 0.5)] },
			0,
			OPTIONS,
		);
		expect(nose(people, 0, "leftHand").seen).toBe(1);
		expect(nose(people, 0, "rightHand").seen).toBe(1);
		expect(nose(people, 1, "leftHand").seen).toBe(0);
		expect(nose(people, 1, "rightHand").seen).toBe(0);
	});

	test("a third person is not followed when people is 2", () => {
		const people = new People(2);
		people.update(
			{ ...NONE, bodies: [body(0.2, 0.5), body(0.5, 0.5), body(0.8, 0.5)] },
			0,
			OPTIONS,
		);
		expect(nose(people, 0).x).toBeCloseTo(0.2, 5);
		expect(nose(people, 1).x).toBeCloseTo(0.5, 5);
	});

	test("a third face is dropped when people is 2, and the first two keep their slots", () => {
		const people = new People(2);
		people.update(
			{ ...NONE, faces: [face(0.2, 0.5), face(0.5, 0.5), face(0.8, 0.5)] },
			0,
			OPTIONS,
		);
		expect(nose(people, 0, "face").x).toBeCloseTo(0.2, 5);
		expect(nose(people, 1, "face").x).toBeCloseTo(0.5, 5);
	});

	test("a set not seen keeps its last positions with seen and confidence 0", () => {
		const people = new People(1);
		people.update({ ...NONE, faces: [face(0.4, 0.4)] }, 0, OPTIONS);
		const before = nose(people, 0, "face");
		people.update(NONE, 0.1, OPTIONS);
		const after = nose(people, 0, "face");
		expect(after.x).toBeCloseTo(before.x, 6);
		expect(after.seen).toBe(0);
		expect(after.confidence).toBe(0);
		expect(people.points(0, "expression").length).toBe(52);
	});

	test("a person's face is matched by its last position", () => {
		const people = new People(2);
		people.update({ ...NONE, faces: [face(0.2, 0.5), face(0.8, 0.5)] }, 0, OPTIONS);
		people.update({ ...NONE, faces: [face(0.81, 0.5), face(0.21, 0.5)] }, 0.1, OPTIONS);
		expect(nose(people, 0, "face").x).toBeCloseTo(0.21, 5);
		expect(nose(people, 1, "face").x).toBeCloseTo(0.81, 5);
	});

	test("the mirror flips positions, and smoothing 0 is the raw value", () => {
		const people = new People(1);
		people.update({ ...NONE, bodies: [body(0.3, 0.5)] }, 0, { mirror: true, smoothing: 0 });
		expect(nose(people, 0).x).toBeCloseTo(0.7, 5);
		expect(nose(people, 0).y).toBeCloseTo(0.5, 5);
		people.update({ ...NONE, bodies: [body(0.3, 0.4)] }, 1 / 30, {
			mirror: false,
			smoothing: 0,
		});
		expect(nose(people, 0).y).toBeCloseTo(0.6, 5);
	});

	test("smoothing is filtered, and a lost point starts over when found", () => {
		const people = new People(1);
		people.update({ ...NONE, bodies: [body(0.3, 0.5)] }, 0, { mirror: false, smoothing: 0.5 });
		people.update({ ...NONE, bodies: [body(0.3, 0.5)] }, 1 / 30, {
			mirror: false,
			smoothing: 0.5,
		});
		people.update(NONE, 0.5, { mirror: false, smoothing: 0.5 });
		people.update({ ...NONE, bodies: [body(0.45, 0.5)] }, 0.6, {
			mirror: false,
			smoothing: 0.5,
		});
		expect(nose(people, 0).x).toBeCloseTo(0.45, 5);
	});

	test("a people count outside 1 to 4 is refused", () => {
		expect(() => new People(0)).toThrow(RangeError);
		expect(() => new People(5)).toThrow(RangeError);
	});
});

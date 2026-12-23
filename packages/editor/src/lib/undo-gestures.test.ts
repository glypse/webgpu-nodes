import { describe, expect, test } from "bun:test";

import { UndoGestures } from "./undo-gestures";

function recording() {
	const sent: string[] = [];
	const gestures = new UndoGestures((kind) => sent.push(kind));
	const apply = (kind: Parameters<UndoGestures["before"]>[0]) => {
		gestures.before(kind);
		sent.push(kind);
	};
	return { sent, gestures, apply };
}

describe("undo gestures", () => {
	test("a held action is one gesture, begun by its first edit", async () => {
		const { sent, gestures, apply } = recording();
		const release = gestures.hold();
		apply("selectNodes");
		apply("moveNodes");
		apply("moveNodes");
		release();
		release();
		apply("moveNodes");
		await Promise.resolve();
		expect(sent).toEqual([
			"selectNodes",
			"beginGesture",
			"moveNodes",
			"moveNodes",
			"endGesture",
			"moveNodes",
		]);
	});

	test("an edit made separately splits the gesture around it", async () => {
		const { sent, gestures, apply } = recording();
		const release = gestures.hold();
		apply("moveNodes");
		gestures.separately(() => {
			apply("batch");
		});
		apply("moveNodes");
		release();
		await Promise.resolve();
		expect(sent).toEqual([
			"beginGesture",
			"moveNodes",
			"endGesture",
			"batch",
			"beginGesture",
			"moveNodes",
			"endGesture",
		]);
	});

	test("undo leaves no gesture to end, and the rest of the action gets a new one", async () => {
		const { sent, gestures, apply } = recording();
		const release = gestures.hold();
		apply("moveNodes");
		apply("undo");
		apply("moveNodes");
		release();
		await Promise.resolve();
		expect(sent).toEqual([
			"beginGesture",
			"moveNodes",
			"undo",
			"beginGesture",
			"moveNodes",
			"endGesture",
		]);
	});
});

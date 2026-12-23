import { describe, expect, jest, test } from "bun:test";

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

	test("typing is one gesture until it pauses for a second", async () => {
		const { sent, gestures, apply } = recording();
		class TextArea extends EventTarget {}
		const before = globalThis.HTMLTextAreaElement;
		globalThis.HTMLTextAreaElement = TextArea as unknown as typeof HTMLTextAreaElement;
		jest.useFakeTimers();
		try {
			const listeners = new Map<string, (event: { target: unknown }) => void>();
			const stop = gestures.listen({
				addEventListener: (
					type: string,
					listener: (event: { target: unknown }) => void,
				) => {
					listeners.set(type, listener);
				},
			} as unknown as Window);
			const field = new TextArea();
			const type = () => {
				listeners.get("input")?.({ target: field });
				apply("setInputValue");
			};
			type();
			jest.advanceTimersByTime(999);
			type();
			jest.advanceTimersByTime(999);
			type();
			jest.advanceTimersByTime(1000);
			await Promise.resolve();
			type();
			stop();
			await Promise.resolve();
		} finally {
			jest.useRealTimers();
			globalThis.HTMLTextAreaElement = before;
		}
		expect(sent).toEqual([
			"beginGesture",
			"setInputValue",
			"setInputValue",
			"setInputValue",
			"endGesture",
			"beginGesture",
			"setInputValue",
			"endGesture",
		]);
	});
});

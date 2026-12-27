import { expect, test } from "bun:test";

import { initCore } from "./init";
import { GraphModel } from "./model";
import { defaultScene } from "./static";

await initCore();

type IdleCallback = (deadline: { timeRemaining(): number }) => void;

test("the library's types are worked out one group to an idle slice, once", () => {
	const host = globalThis as { requestIdleCallback?: (callback: IdleCallback) => number };
	const before = host.requestIdleCallback;
	const scheduled: IdleCallback[] = [];
	host.requestIdleCallback = (callback) => scheduled.push(callback);
	try {
		const model = new GraphModel(structuredClone(defaultScene));
		model.warmLibraryTypes();
		model.warmLibraryTypes();
		expect(scheduled.length).toBe(1);
		let slices = 0;
		for (let next = scheduled.shift(); next && slices < 2000; next = scheduled.shift()) {
			slices += 1;
			next({ timeRemaining: () => 0 });
		}
		expect(slices).toBeGreaterThan(100);
		expect(slices).toBeLessThan(2000);
		expect(scheduled.length).toBe(0);
	} finally {
		host.requestIdleCallback = before;
	}
});

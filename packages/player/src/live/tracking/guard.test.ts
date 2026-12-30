import { describe, expect, test } from "bun:test";

import { type GuardScope, guardScope } from "./guard";

const BASE = "https://site.test/tracking/worker.js";
const MODEL = "https://site.test/tracking/models/hand_landmarker.task";

type Call = (...args: unknown[]) => unknown;
type Fetch = (input: unknown) => Promise<unknown>;
type Xhr = { open(method: string, url: string): void; send(): void };

/** The name of the error `action` throws, or "none" when it throws nothing. */
function errorNameOf(action: () => unknown): string {
	try {
		action();
	} catch (error) {
		return error instanceof DOMException ? error.name : "other";
	}
	return "none";
}

/** A scope with each network call, which record what they were given and answer `real`. */
function fakeScope(): { scope: GuardScope; calls: string[] } {
	const calls: string[] = [];
	const answer =
		(name: string): Call =>
		(...args: unknown[]) => {
			calls.push(`${name}:${args.map(String).join(",")}`);
			return "real";
		};
	class Socket {
		readonly url: string;
		constructor(url: string) {
			this.url = url;
			calls.push(`WebSocket:${url}`);
		}
	}
	class Stream {
		readonly url: string;
		constructor(url: string) {
			this.url = url;
			calls.push(`EventSource:${url}`);
		}
	}
	class Request {
		open(method: string, url: string) {
			calls.push(`open:${method} ${url}`);
		}
		send() {
			calls.push("send");
		}
	}
	const scope: GuardScope = {
		location: { href: BASE },
		fetch: answer("fetch"),
		XMLHttpRequest: Request,
		WebSocket: Socket,
		EventSource: Stream,
		navigator: { sendBeacon: answer("sendBeacon") },
		importScripts: answer("importScripts"),
	};
	return { scope, calls };
}

describe("the guard before anything is allowed", () => {
	test("fetch refuses the tracking's own files, as a network failure, and lets blob and data through", async () => {
		const { scope, calls } = fakeScope();
		guardScope(scope);
		const fetch = scope.fetch as Fetch;
		await expect(fetch(MODEL)).rejects.toBeInstanceOf(TypeError);
		expect(await fetch("blob:https://site.test/uuid")).toBe("real");
		expect(await fetch("data:text/plain,hi")).toBe("real");
		expect(calls).toEqual(["fetch:blob:https://site.test/uuid", "fetch:data:text/plain,hi"]);
	});

	test("a Request is judged by its url, and a relative address by the worker's location", async () => {
		const { scope, calls } = fakeScope();
		guardScope(scope);
		const fetch = scope.fetch as Fetch;
		await expect(fetch({ url: MODEL })).rejects.toBeInstanceOf(TypeError);
		await expect(fetch("models/hand_landmarker.task")).rejects.toBeInstanceOf(TypeError);
		expect(calls).toEqual([]);
	});

	test("sendBeacon returns false, importScripts throws, and a socket's constructor throws a SecurityError", () => {
		const { scope, calls } = fakeScope();
		guardScope(scope);
		const navigator = scope.navigator as { sendBeacon(url: string): unknown };
		expect(navigator.sendBeacon(MODEL)).toBe(false);
		const importScripts = scope.importScripts as (...urls: string[]) => unknown;
		expect(errorNameOf(() => importScripts(MODEL))).toBe("NetworkError");
		const Socket = scope.WebSocket as new (url: string) => unknown;
		expect(errorNameOf(() => new Socket("wss://site.test/socket"))).toBe("SecurityError");
		expect(calls).toEqual([]);
	});

	test("an XMLHttpRequest to a refused address throws NetworkError on send, and nothing is sent", () => {
		const { scope, calls } = fakeScope();
		guardScope(scope);
		const Request = scope.XMLHttpRequest as new () => Xhr;
		const request = new Request();
		request.open("GET", MODEL);
		expect(
			errorNameOf(() => {
				request.send();
			}),
		).toBe("NetworkError");
		expect(calls).toEqual([`open:GET ${MODEL}`]);
	});

	test("the wrapped properties can't be written or configured, so the originals can't come back", () => {
		const { scope } = fakeScope();
		guardScope(scope);
		const descriptor = Object.getOwnPropertyDescriptor(scope, "fetch");
		expect(descriptor?.writable).toBe(false);
		expect(descriptor?.configurable).toBe(false);
		expect(() => {
			(scope as Record<string, unknown>).fetch = () => "original";
		}).toThrow(TypeError);
	});

	test("a scope without one of the calls is left as it is", () => {
		const scope: GuardScope = { location: { href: BASE } };
		expect(() => guardScope(scope)).not.toThrow();
		expect(scope.fetch).toBeUndefined();
	});
});

describe("the guard after allow", () => {
	test("the allowed addresses go through, without their hash, and nothing else does", async () => {
		const { scope, calls } = fakeScope();
		const guard = guardScope(scope);
		guard.allow([MODEL, "/tracking/wasm/vision_wasm_internal.js"]);
		const fetch = scope.fetch as Fetch;
		expect(await fetch(MODEL)).toBe("real");
		expect(await fetch(`${MODEL}#fragment`)).toBe("real");
		expect(await fetch("/tracking/wasm/vision_wasm_internal.js")).toBe("real");
		expect(calls).toEqual([
			`fetch:${MODEL}`,
			`fetch:${MODEL}#fragment`,
			"fetch:/tracking/wasm/vision_wasm_internal.js",
		]);
	});

	test("look-alikes are refused: another port, a query, a longer path, another host, another scheme", async () => {
		const { scope, calls } = fakeScope();
		guardScope(scope).allow([MODEL]);
		const fetch = scope.fetch as Fetch;
		const refused = [
			"https://site.test:444/tracking/models/hand_landmarker.task",
			`${MODEL}?x=1`,
			`${MODEL}.evil.com`,
			"https://site.test.evil.com/tracking/models/hand_landmarker.task",
			"http://site.test/tracking/models/hand_landmarker.task",
		];
		for (const address of refused) {
			await expect(fetch(address)).rejects.toBeInstanceOf(TypeError);
		}
		expect(calls).toEqual([]);
	});

	test("a URL object is judged by its href, and an allowed socket goes through", async () => {
		const { scope, calls } = fakeScope();
		guardScope(scope).allow([MODEL, "wss://site.test/socket"]);
		const fetch = scope.fetch as Fetch;
		expect(await fetch(new URL(MODEL))).toBe("real");
		const Socket = scope.WebSocket as new (url: string) => unknown;
		new Socket("wss://site.test/socket");
		expect(calls).toEqual([`fetch:${MODEL}`, "WebSocket:wss://site.test/socket"]);
	});

	test("an allowed XMLHttpRequest is sent, and importScripts runs the allowed scripts", () => {
		const { scope, calls } = fakeScope();
		guardScope(scope).allow([MODEL]);
		const Request = scope.XMLHttpRequest as new () => Xhr;
		const request = new Request();
		request.open("GET", MODEL);
		request.send();
		const importScripts = scope.importScripts as (...urls: string[]) => unknown;
		expect(importScripts(MODEL)).toBe("real");
		expect(calls).toEqual([`open:GET ${MODEL}`, "send", `importScripts:${MODEL}`]);
	});

	test("an allowed beacon is sent, and importScripts with one refused script throws", () => {
		const { scope, calls } = fakeScope();
		guardScope(scope).allow([MODEL]);
		const navigator = scope.navigator as { sendBeacon(url: string): unknown };
		expect(navigator.sendBeacon(MODEL)).toBe("real");
		const importScripts = scope.importScripts as (...urls: string[]) => unknown;
		expect(errorNameOf(() => importScripts(MODEL, "https://evil.test/x.js"))).toBe(
			"NetworkError",
		);
		expect(calls).toEqual([`sendBeacon:${MODEL}`]);
	});
});

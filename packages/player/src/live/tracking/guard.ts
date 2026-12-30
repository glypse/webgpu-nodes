/**
 * The worker's guard: the network calls a worker can make are refused unless they ask for one of
 * the tracking's own files (or a `blob:` or `data:` address). Ours, not MediaPipe's: its files stay
 * byte for byte, and this is added around them. It is the worker's first import, so it wraps the
 * scope before the vision bundle runs; in any other scope, nothing is wrapped.
 *
 * A refusal looks like a network failure, as a page's policy's does, and says nothing on the
 * console: `fetch` rejects a `TypeError`, `sendBeacon` returns false, `open` lets `send` throw a
 * `NetworkError`, and the constructors and `importScripts` throw. The wrapped properties can't be
 * written or configured, so later code can't put the originals back.
 */

export type Guard = {
	/** Lets these addresses through, as the browser resolves them. Nothing is allowed before this. */
	allow(addresses: readonly string[]): void;
};

/** The parts of a worker's scope the guard reads and wraps. A scope without one of them is left as it is. */
export type GuardScope = {
	location: { href: string };
	navigator?: object;
	[name: string]: unknown;
};

type Callable = (this: unknown, ...args: unknown[]) => unknown;

/** A property's value, read without checking it: the caller checks what it expects. */
const read = (owner: object, name: string): unknown => Reflect.get(owner, name);

/** Resolves an address against the scope's location, or undefined when it isn't one. */
function resolve(address: string, base: string): URL | undefined {
	try {
		return new URL(address, base);
	} catch {
		return undefined;
	}
}

/** What a fetch, a socket or a script is asked for: a string, a `Request` (its `url`) or a `URL` (its `href`). */
function addressOf(input: unknown): string {
	if (typeof input === "string") return input;
	if (typeof input === "object" && input !== null) {
		if ("url" in input && typeof input.url === "string") return input.url;
		if ("href" in input && typeof input.href === "string") return input.href;
	}
	return String(input);
}

/** Whether the address may be asked for: `blob:` and `data:` always, the allowed addresses by exact match without the hash. */
export function permitted(address: string, base: string, allowed: ReadonlySet<string>): boolean {
	const url = resolve(address, base);
	if (url === undefined) return false;
	if (url.protocol === "blob:" || url.protocol === "data:") return true;
	url.hash = "";
	return allowed.has(url.href);
}

/** The key an allowed address is kept under: the browser's resolution, without the hash. */
function keyOf(address: string, base: string): string | undefined {
	const url = resolve(address, base);
	if (url === undefined) return undefined;
	url.hash = "";
	return url.href;
}

/** Wraps a scope's network calls. `scope` is the worker's global scope, or a fake of it in a test. */
export function guardScope(scope: GuardScope): Guard {
	const base = scope.location.href;
	const allowed = new Set<string>();
	const refused = (address: string) => !permitted(address, base, allowed);
	/** The `XMLHttpRequest`s whose `open` asked for a refused address: their `send` throws. */
	const refusedRequests = new WeakSet<object>();

	/** Replaces a property with the wrapped function, read-only and fixed. A property that isn't a function is left alone. */
	const wrap = (owner: object, name: string, handler: ProxyHandler<Callable>) => {
		const original = read(owner, name);
		if (typeof original !== "function") return;
		Object.defineProperty(owner, name, {
			value: new Proxy(original as Callable, handler),
			writable: false,
			configurable: false,
		});
	};

	/** A constructor whose refused addresses throw `kind`, and the allowed ones are made as before. */
	const constructorOf = (kind: "SecurityError"): ProxyHandler<Callable> => ({
		construct(target, args: unknown[], newTarget) {
			if (refused(addressOf(args[0]))) {
				throw new DOMException("The worker's guard refused the address.", kind);
			}
			return Reflect.construct(target, args, newTarget) as object;
		},
	});

	wrap(scope, "fetch", {
		apply(target, self: unknown, args: unknown[]): unknown {
			if (refused(addressOf(args[0]))) {
				return Promise.reject(new TypeError("Failed to fetch"));
			}
			return Reflect.apply(target, self, args);
		},
	});

	const xhr = read(scope, "XMLHttpRequest");
	const prototype = typeof xhr === "function" ? read(xhr, "prototype") : undefined;
	if (typeof prototype === "object" && prototype !== null) {
		wrap(prototype, "open", {
			apply(target, self: unknown, args: unknown[]): unknown {
				if (typeof self === "object" && self !== null) {
					if (refused(addressOf(args[1]))) refusedRequests.add(self);
					else refusedRequests.delete(self);
				}
				return Reflect.apply(target, self, args);
			},
		});
		wrap(prototype, "send", {
			apply(target, self: unknown, args: unknown[]): unknown {
				if (typeof self === "object" && self !== null && refusedRequests.has(self)) {
					throw new DOMException("Network request failed", "NetworkError");
				}
				return Reflect.apply(target, self, args);
			},
		});
	}

	for (const name of ["WebSocket", "EventSource", "WebTransport", "Worker", "SharedWorker"]) {
		wrap(scope, name, constructorOf("SecurityError"));
	}

	const navigator = scope.navigator;
	if (navigator !== undefined) {
		wrap(navigator, "sendBeacon", {
			apply(target, self: unknown, args: unknown[]): unknown {
				if (refused(addressOf(args[0]))) return false;
				return Reflect.apply(target, self, args);
			},
		});
	}

	wrap(scope, "importScripts", {
		apply(target, self: unknown, args: unknown[]): unknown {
			if (args.some((address) => refused(addressOf(address)))) {
				throw new DOMException("The worker's guard refused a script.", "NetworkError");
			}
			return Reflect.apply(target, self, args);
		},
	});

	return {
		allow(addresses) {
			for (const address of addresses) {
				const key = keyOf(address, base);
				if (key !== undefined) allowed.add(key);
			}
		},
	};
}

/** Installed in a worker's scope, and nowhere else: a page or a test that imports this module wraps nothing. */
const installed = "importScripts" in globalThis ? guardScope(globalThis) : undefined;

/** Lets the worker's own files through, once the worker has been given them. */
export function allowWorkerFiles(addresses: readonly string[]): void {
	installed?.allow(addresses);
}

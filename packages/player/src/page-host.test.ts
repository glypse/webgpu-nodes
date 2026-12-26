import { describe, expect, test } from "bun:test";

import type { Backend } from "./backend";
import type { RendererKind } from "./exported";
import { joinPageHost, PageHost, type PageMember, RETRY_AFTER_LOSS_MS } from "./page-host";
import type { Renderer } from "./renderer";

const member = (): PageMember => ({
	rendererLost: () => undefined,
	rendererError: () => undefined,
});

const makers = { webgpu: () => Promise.reject(new Error("no device in tests")) };

/** The keys the page host is kept under on `globalThis`. */
function hostKeys(): string[] {
	return Object.keys(globalThis).filter((key) => key.startsWith("__webgpuNodesPageHost"));
}

test("the host is freed when its last member leaves, and only then", () => {
	let freed = 0;
	const host = new PageHost(makers, () => {
		freed += 1;
	});
	const a = member();
	const b = member();
	host.join(a);
	host.join(b);
	host.leave(a);
	expect(freed).toBe(0);
	host.leave(b);
	expect(freed).toBe(1);
	host.leave(b);
	expect(freed).toBe(1);
});

test("members of one page share one host, kept until the last leaves", () => {
	const a = member();
	const b = member();
	const first = joinPageHost(a, makers);
	expect(joinPageHost(b, makers)).toBe(first);
	expect(hostKeys()).toHaveLength(1);
	first.leave(a);
	expect(hostKeys()).toHaveLength(1);
	first.leave(b);
	expect(hostKeys()).toHaveLength(0);
	const c = member();
	const next = joinPageHost(c, makers);
	expect(next).not.toBe(first);
	next.leave(c);
	expect(hostKeys()).toHaveLength(0);
});

test("a choice no export offers throws instead of making a renderer", async () => {
	const host = new PageHost(makers);
	const failure = await host.rendererFor("auto", []).then(
		() => undefined,
		(error: unknown) => error,
	);
	expect(failure).toBeInstanceOf(Error);
	expect(failure instanceof Error ? failure.message : "").toContain("exported for");
});

/** A backend whose loss the test triggers; just enough for a `Renderer`. */
function losableBackend() {
	let lose: () => void = () => undefined;
	const lost = new Promise((resolve) => {
		lose = () => {
			resolve({ message: "lost", reason: "unknown" });
		};
	});
	const backend = {
		onError: () => undefined,
		maxTextureDimension: 8192,
		blockAlignment: 256,
		createBlocks: () => ({
			reserve: () => ({ size: 0, release: () => undefined }),
			destroy: () => undefined,
		}),
		emptyTexture: { width: 1, height: 1, destroy: () => undefined },
		lost,
		timer: undefined,
		done: () => Promise.resolve(),
		destroy: () => undefined,
	};
	return { backend: backend as unknown as Backend, lose };
}

/** Runs `body` with `Date.now` under the test's control. */
async function withClock(body: (advance: (ms: number) => void) => Promise<void>) {
	const realNow = Date.now;
	let now = realNow();
	Date.now = () => now;
	try {
		await body((ms) => {
			now += ms;
		});
	} finally {
		Date.now = realNow;
	}
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/** A host that makes a losable renderer of each kind, and the loss of each one made, in order. */
function losableHost() {
	const losses: { kind: RendererKind; lose: () => void }[] = [];
	const lostMembers: Renderer[] = [];
	const maker = (kind: RendererKind) => () => {
		const { backend, lose } = losableBackend();
		losses.push({ kind, lose });
		return Promise.resolve(backend);
	};
	const host = new PageHost({ webgpu: maker("webgpu"), webgl2: maker("webgl2") });
	host.join({
		rendererLost: (renderer) => lostMembers.push(renderer),
		rendererError: () => undefined,
	});
	return { host, losses, lostMembers };
}

async function failureOf(host: PageHost, choice: "auto" | "webgpu" | "webgl2" = "auto") {
	const failure = await host.rendererFor(choice, ["webgpu", "webgl2"]).then(
		() => undefined,
		(error: unknown) => error,
	);
	return failure instanceof Error ? failure.message : "";
}

describe("losing the GPU", () => {
	test("a lost renderer is made again once; a second loss within 5 minutes is not", async () => {
		await withClock(async (advance) => {
			const { host, losses, lostMembers } = losableHost();
			const first = (await host.rendererFor("webgpu", ["webgpu"])).renderer;
			losses[0]?.lose();
			await flush();
			expect(lostMembers).toHaveLength(1);
			advance(10_000);
			const second = (await host.rendererFor("webgpu", ["webgpu"])).renderer;
			expect(second).not.toBe(first);
			losses[1]?.lose();
			await flush();
			expect(lostMembers).toHaveLength(2);
			expect(await failureOf(host, "webgpu")).toContain("lost again");
			expect(losses).toHaveLength(2);
		});
	});

	test("the limit is the host's: a WebGL 2 renderer after two WebGPU losses is refused too", async () => {
		await withClock(async (advance) => {
			const { host, losses } = losableHost();
			await host.rendererFor("auto", ["webgpu", "webgl2"]);
			losses[0]?.lose();
			await flush();
			advance(10_000);
			await host.rendererFor("auto", ["webgpu", "webgl2"]);
			losses[1]?.lose();
			await flush();
			expect(await failureOf(host, "auto")).toContain("lost again");
			expect(await failureOf(host, "webgl2")).toContain("lost again");
			expect(losses.map(({ kind }) => kind)).toEqual(["webgpu", "webgpu"]);
		});
	});

	test("losses less than 2 s apart are one: a crash loses the device and the context together", async () => {
		await withClock(async (advance) => {
			const { host, losses } = losableHost();
			await host.rendererFor("webgpu", ["webgpu", "webgl2"]);
			await host.rendererFor("webgl2", ["webgpu", "webgl2"]);
			losses[0]?.lose();
			advance(300);
			losses[1]?.lose();
			await flush();
			// Both are made again, and neither loss used up the retry.
			advance(1000);
			await host.rendererFor("webgpu", ["webgpu", "webgl2"]);
			await host.rendererFor("webgl2", ["webgpu", "webgl2"]);
			expect(losses).toHaveLength(4);
			// A loss of the new ones, later, is the second event, and is not retried.
			advance(10_000);
			losses[2]?.lose();
			await flush();
			expect(await failureOf(host, "webgpu")).toContain("lost again");
		});
	});

	test("after 5 minutes without a loss, a renderer is made again", async () => {
		await withClock(async (advance) => {
			const { host, losses } = losableHost();
			await host.rendererFor("webgpu", ["webgpu"]);
			losses[0]?.lose();
			await flush();
			advance(10_000);
			await host.rendererFor("webgpu", ["webgpu"]);
			advance(RETRY_AFTER_LOSS_MS + 1);
			losses[1]?.lose();
			await flush();
			await host.rendererFor("webgpu", ["webgpu"]);
			expect(losses).toHaveLength(3);
		});
	});
});

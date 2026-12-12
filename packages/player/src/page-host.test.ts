import { expect, test } from "bun:test";

import { joinPageHost, PageHost, type PageMember } from "./page-host";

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

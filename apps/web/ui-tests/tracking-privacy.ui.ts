/**
 * Body tracking's worker keeps the page's policy, and its guard refuses what the policy wouldn't
 * catch. The site is served without headers, so its policy is the page's `<meta>` tag; a worker
 * from its own http address takes none, so MediaPipe's usage metrics (to `odml.pa.googleapis.com`)
 * would reach Google. Four runs prove it:
 *
 * - `blob`, guarded: the worker from a blob made of the script, under the page's policy. The guard
 *   refuses the metrics before the policy sees them; nothing leaves, and tracking finds the hand.
 * - `blob`, unguarded: the same with the guard taken out. The policy alone refuses the metrics: its
 *   violation is reported, and nothing leaves.
 * - `direct`, guarded: the worker from its http address, which takes no policy. The guard refuses
 *   the metrics: only the tracking's own files are asked for.
 * - `direct`, unguarded: the same without the guard. The metrics reach the listener.
 *
 * "Unguarded" is the test's own build of the worker, with the guard module stubbed out. A proxy of
 * this test's own serves the site unchanged, and both workers for the http address with `PREFIX` in
 * front. Chrome resolves the metrics host to a listener of this test, which counts every
 * connection. `setInterval` is capped at 500 ms, so the library's 60 s timer fires inside the run.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { ensureChromiumLauncher } from "./chromium";
import { absorbFirstReload, type Preview, startPreview } from "./harness";

setDefaultTimeout(240_000);

const ROOT = join(import.meta.dir, "../../..");
const IMAGES = join(ROOT, "fixtures/assets/images");
const WORKER = join(ROOT, "packages/player/src/live/tracking/worker.ts");
const ODML = "odml.pa.googleapis.com";
/** The worker built without its guard is served under this address, by the proxy alone. */
const UNGUARDED = "/tracking/worker.js?unguarded";
/** The site's own worker, with `PREFIX` in front, for a worker made from an http address. */
const GUARDED = "/tracking/worker.js?guarded";

/**
 * Runs first in every worker, before its guard: caps its timers at 500 ms, and reports its policy
 * violations and what is asked of the browser's `fetch` (as `asked`), which the guard comes before.
 */
const PREFIX = `
self.addEventListener("securitypolicyviolation", (event) => {
	new BroadcastChannel("tracking-privacy").postMessage({ directive: event.violatedDirective, blocked: event.blockedURI });
});
const realSetInterval = self.setInterval;
self.setInterval = (handler, ms, ...rest) => realSetInterval(handler, Math.min(ms ?? 0, 500), ...rest);
const realFetch = self.fetch;
self.fetch = (input, init) => {
	new BroadcastChannel("tracking-privacy").postMessage({ directive: "asked", blocked: String(input?.url ?? input) });
	return realFetch(input, init);
};
`;

type Report = {
	states: { state: string; message?: string; gpu?: boolean }[];
	handsSeen: number;
	changes: number;
	violations: { directive: string; blocked: string }[];
};

type Job = {
	picture: string | undefined;
	mode: "blob" | "direct";
	prefix: string;
	/** The address a `direct` worker is made from, when it isn't the site's script. */
	script?: string;
	ms: number;
};

let preview: Preview | undefined;
let proxy: ReturnType<typeof Bun.serve> | undefined;
let view: Bun.WebView | undefined;
let wrapperDir: string | undefined;
let chrome: string | undefined;
/** Connections that reached the host Chrome resolves to this test's listener. */
let connections = 0;
const listener = Bun.listen({
	hostname: "127.0.0.1",
	port: 0,
	socket: {
		open(socket) {
			connections++;
			socket.end();
		},
		data: () => undefined,
		error: () => undefined,
	},
});

/**
 * The worker built without its guard: the test's own build, with the guard module replaced by one
 * that allows everything, so nothing else in the worker changes.
 */
async function unguardedWorker(dir: string): Promise<string> {
	const stub = join(dir, "guard-off.ts");
	writeFileSync(
		stub,
		"export function allowWorkerFiles(_addresses: readonly string[]): void {}\n",
	);
	const built = await Bun.build({
		entrypoints: [WORKER],
		format: "iife",
		target: "browser",
		minify: true,
		plugins: [
			{
				name: "guard-off",
				setup(build) {
					build.onResolve({ filter: /^\.\/guard$/ }, () => ({ path: stub }));
				},
			},
		],
	});
	const [output] = built.outputs;
	if (!built.success || !output) throw new Error("the unguarded worker didn't build");
	return output.text();
}

/** Serves the preview unchanged, and the two workers with `PREFIX`. No policy is added. */
function serveSite(upstream: string, unguarded: string) {
	return Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		async fetch(request) {
			const url = new URL(request.url);
			const asked = url.pathname + url.search;
			if (asked === UNGUARDED || asked === GUARDED) {
				const script =
					asked === UNGUARDED
						? unguarded
						: await (await fetch(new URL(url.pathname, upstream))).text();
				return new Response(PREFIX + script, {
					headers: {
						"content-type": "text/javascript",
						// The page is isolated: without this header it can't start the worker.
						"cross-origin-embedder-policy": "require-corp",
					},
				});
			}
			const answer = await fetch(new URL(url.pathname + url.search, upstream), {
				method: request.method,
				redirect: "manual",
			});
			return new Response(answer.body, { status: answer.status, headers: answer.headers });
		},
	});
}

beforeAll(async () => {
	// Chrome is the pinned build, started through a wrapper that maps the metrics host to the listener.
	const launcher = await ensureChromiumLauncher();
	if (!launcher) throw new Error("this test needs the pinned Chrome launcher");
	wrapperDir = mkdtempSync(join(tmpdir(), "tracking-privacy-"));
	const wrapper = join(wrapperDir, "chrome");
	writeFileSync(
		wrapper,
		`#!/bin/sh\nexec '${launcher}' '--host-resolver-rules=MAP ${ODML} 127.0.0.1:${String(listener.port)}' "$@"\n`,
	);
	chmodSync(wrapper, 0o755);
	chrome = wrapper;

	preview = await startPreview();
	proxy = serveSite(preview.origin, await unguardedWorker(wrapperDir));
	const origin = proxy.url.origin;
	view = new Bun.WebView({
		width: 1200,
		height: 800,
		backend: { type: "chrome", path: chrome },
	});
	await absorbFirstReload(view, origin);
	await view.navigate(`${origin}/tracking-tests/`);
	// The page's script is loaded after the navigation returns.
	for (let tries = 0; tries < 200; tries++) {
		if ((await view.evaluate("typeof window.trackingRun")) === "function") break;
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
});

afterAll(async () => {
	view?.close();
	await proxy?.stop(true);
	await preview?.stop();
	listener.stop(true);
	if (wrapperDir) rmSync(wrapperDir, { recursive: true, force: true });
});

async function run(job: Job): Promise<Report> {
	if (!view) throw new Error("no page");
	connections = 0;
	const text: unknown = await view.evaluate(
		`window.trackingRun(${JSON.stringify(job)}).then((report) => JSON.stringify(report))`,
	);
	if (typeof text !== "string") throw new Error(`the page answered ${String(text)}`);
	return JSON.parse(text) as Report;
}

/** What the worker asked the browser for: a path on the site, or a whole address elsewhere. */
function askedOf(report: Report): string[] {
	const origin = proxy?.url.origin ?? "";
	return report.violations
		.filter((entry) => entry.directive === "asked")
		.map((entry) => entry.blocked.replace(origin, ""));
}

async function picture(): Promise<string> {
	const bytes = await Bun.file(join(IMAGES, "mediapipe-pointing-up.jpg")).arrayBuffer();
	return Buffer.from(bytes).toString("base64");
}

describe("the tracking worker's guard, under the page's policy", () => {
	test(`a blob worker tracks, and nothing reaches ${ODML}`, async () => {
		const report = await run({
			picture: await picture(),
			mode: "blob",
			prefix: PREFIX,
			ms: 3000,
		});
		expect(connections).toBe(0);
		expect(report.states.at(-1)?.state).toBe("running");
		expect(report.handsSeen).toBeGreaterThan(0);
	});

	test(`without the guard, the policy alone refuses ${ODML}`, async () => {
		const report = await run({
			picture: await picture(),
			mode: "blob",
			prefix: "",
			script: UNGUARDED,
			ms: 3000,
		});
		expect(connections).toBe(0);
		const blocked = report.violations.filter(
			(violation) =>
				violation.directive.includes("connect-src") && violation.blocked.includes(ODML),
		);
		expect(blocked.length).toBeGreaterThan(0);
	});
});

describe("the tracking worker's guard, with no policy to rely on", () => {
	test(`a worker from its own address sends nothing to ${ODML}`, async () => {
		const report = await run({
			picture: await picture(),
			mode: "direct",
			prefix: "",
			script: GUARDED,
			ms: 3000,
		});
		expect(connections).toBe(0);
		expect(report.states.at(-1)?.state).toBe("running");
		expect(report.handsSeen).toBeGreaterThan(0);
		expect(askedOf(report).sort()).toEqual([
			"/tracking/models/hand_landmarker.task",
			"/tracking/wasm/vision_wasm_internal.wasm",
		]);
		// Past the close: the worker is gone, and nothing is sent after it either.
		await Bun.sleep(1000);
		expect(connections).toBe(0);
	});

	test(`without the guard, the same worker reaches ${ODML}`, async () => {
		const report = await run({
			picture: await picture(),
			mode: "direct",
			prefix: "",
			script: UNGUARDED,
			ms: 3000,
		});
		// First, that it ran: a worker that never started sends nothing either.
		expect(report.states.at(-1)?.state).toBe("running");
		expect(askedOf(report)).toContain(`https://${ODML}/v1/log`);
		expect(connections).toBeGreaterThan(0);
		expect(report.handsSeen).toBeGreaterThan(0);
	});
});

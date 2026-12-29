/**
 * Body tracking's worker keeps the page's policy, on the built site. The site is served without
 * headers, so its policy is the page's `<meta>` tag; a worker from its own http address takes none,
 * so MediaPipe's usage metrics (to `odml.pa.googleapis.com`) would reach Google. The tracker runs
 * the worker from a blob made of the script, which takes the page's policy: the attempt is refused,
 * and nothing leaves.
 *
 * Chrome resolves that host to a listener of this test, which counts every connection, so a
 * connection that gets through is seen. The worker's `setInterval` is capped at 500 ms, so the
 * metrics' timer fires inside the run, and the worker's policy violations go to a channel the page
 * reads. Set `TRACKING_PRIVACY_MODE=direct` to run the worker from its http address instead: the
 * test then fails, which shows the listener is reached.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { ensureChromiumLauncher } from "./chromium";
import { absorbFirstReload, type Preview, startPreview } from "./harness";

setDefaultTimeout(180_000);

const IMAGES = join(import.meta.dir, "../../../fixtures/assets/images");
const ODML = "odml.pa.googleapis.com";
const MODE = process.env.TRACKING_PRIVACY_MODE === "direct" ? "direct" : "blob";
/**
 * The library sends its metrics once a minute (`setInterval` at 60 s), which the prefix brings
 * forward; a worker without the prefix runs past one minute before it sends.
 */
const MILLISECONDS = MODE === "direct" ? 65_000 : 3000;

/** Runs first in the worker: caps its timers at 500 ms and reports its policy violations. */
const PREFIX = `
self.addEventListener("securitypolicyviolation", (event) => {
	new BroadcastChannel("tracking-privacy").postMessage({ directive: event.violatedDirective, blocked: event.blockedURI });
});
const realSetInterval = self.setInterval;
self.setInterval = (handler, ms, ...rest) => realSetInterval(handler, Math.min(ms ?? 0, 500), ...rest);
`;

type Violation = { directive: string; blocked: string };

type Report = {
	states: { state: string; message?: string; gpu?: boolean }[];
	handsSeen: number;
	changes: number;
	violations: Violation[];
};

let preview: Preview | undefined;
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
	view = new Bun.WebView({
		width: 1200,
		height: 800,
		backend: { type: "chrome", path: chrome },
	});
	await absorbFirstReload(view, preview.origin);
	await view.navigate(`${preview.origin}/tracking-tests/`);
	// The page's script is loaded after the navigation returns.
	for (let tries = 0; tries < 200; tries++) {
		if ((await view.evaluate("typeof window.trackingRun")) === "function") break;
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
});

afterAll(async () => {
	view?.close();
	await preview?.stop();
	listener.stop(true);
	if (wrapperDir) rmSync(wrapperDir, { recursive: true, force: true });
});

async function run(picture: string | undefined, mode: string, ms: number): Promise<Report> {
	if (!view) throw new Error("no page");
	const job = { picture, mode, prefix: mode === "blob" ? PREFIX : "", ms };
	const text: unknown = await view.evaluate(
		`window.trackingRun(${JSON.stringify(job)}).then((report) => JSON.stringify(report))`,
	);
	if (typeof text !== "string") throw new Error(`the page answered ${String(text)}`);
	return JSON.parse(text) as Report;
}

describe("the tracking worker keeps the page's policy", () => {
	test(`a ${MODE} worker tracks, and nothing reaches ${ODML}`, async () => {
		const bytes = await Bun.file(join(IMAGES, "mediapipe-pointing-up.jpg")).arrayBuffer();
		const picture = Buffer.from(bytes).toString("base64");
		connections = 0;
		const report = await run(picture, MODE, MILLISECONDS);
		// Nothing may reach the metrics host: the listener counts what got through.
		expect(connections).toBe(0);
		expect(report.states.at(-1)?.state).toBe("running");
		expect(report.handsSeen).toBeGreaterThan(0);
		const blocked = report.violations.filter(
			(violation) =>
				violation.directive.includes("connect-src") && violation.blocked.includes(ODML),
		);
		expect(blocked.length).toBeGreaterThan(0);
	});
});

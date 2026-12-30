/**
 * The tracking worker in Chrome, under the site's own policy (the page is the app's, with its
 * meta-tag CSP). The page makes the worker and sends it pictures; no camera is opened. The
 * pictures are MediaPipe's own test pictures, Apache-2.0, from its test data
 * (`https://storage.googleapis.com/mediapipe-assets/`, the files `pointing_up.jpg` and `pose.jpg`),
 * kept as `fixtures/assets/images/mediapipe-pointing-up.jpg` and `mediapipe-pose.jpg`. Each is drawn
 * fitted to the middle of a 640 by 480 picture, so its points are in pixels of that picture.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { join } from "node:path";

import { trackingUrls } from "$player/tracking/files";

import { absorbFirstReload, chromeBackend, type Preview, startPreview } from "./harness";

setDefaultTimeout(180_000);

const IMAGES = join(import.meta.dir, "../../../fixtures/assets/images");

/** A page's report of one run: what the worker answered, and what the page itself saw. */
type Report = {
	ready: { op: string; gpu?: boolean; model?: string; message?: string } | undefined;
	result: Record<string, unknown> | undefined;
	closed: boolean;
	afterClose: string[];
	violations: string[];
	origins: string[];
};

type Job = {
	/** The picture as base64 JPEG, or undefined for an empty picture. */
	picture: string | undefined;
	init: Record<string, unknown>;
	/** Sends the frame after the init, then closes the worker and sends one more frame to it. */
	closeAfter: boolean;
};

/**
 * Runs in the page: no names from this file, since it is sent as text. It makes a worker, sends
 * the init and one frame, and reads what comes back.
 */
async function pageRun(job: Job, origin: string): Promise<string> {
	const bytesOf = (base64: string) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
	const violations: string[] = [];
	document.addEventListener("securitypolicyviolation", (event) => {
		violations.push(`${event.violatedDirective} ${event.blockedURI}`);
	});

	const canvas = new OffscreenCanvas(640, 480);
	const ctx = canvas.getContext("2d");
	if (!ctx) throw new Error("no 2d context");
	ctx.fillStyle = "#000";
	ctx.fillRect(0, 0, 640, 480);
	if (job.picture) {
		const bitmap = await createImageBitmap(
			new Blob([bytesOf(job.picture)], { type: "image/jpeg" }),
		);
		const scale = Math.min(640 / bitmap.width, 480 / bitmap.height);
		const w = bitmap.width * scale;
		const h = bitmap.height * scale;
		ctx.drawImage(bitmap, (640 - w) / 2, (480 - h) / 2, w, h);
		bitmap.close();
	}
	const frameOf = () => new VideoFrame(canvas, { timestamp: 0 });

	const worker = new Worker("/tracking/worker.js");
	const inbox: { op: string; [key: string]: unknown }[] = [];
	let wake: (() => void) | undefined;
	worker.addEventListener(
		"message",
		(event: MessageEvent<{ op: string; [key: string]: unknown }>) => {
			inbox.push(event.data);
			wake?.();
			wake = undefined;
		},
	);
	/** The next message with one of `ops`, or undefined after `ms`. */
	const take = async (ops: string[], ms: number) => {
		const deadline = Date.now() + ms;
		for (;;) {
			const at = inbox.findIndex((m) => ops.includes(m.op));
			if (at >= 0) return inbox.splice(at, 1)[0];
			const left = deadline - Date.now();
			if (left <= 0) return undefined;
			await new Promise<void>((resolve) => {
				wake = resolve;
				setTimeout(resolve, left);
			});
		}
	};

	worker.postMessage({ op: "init", ...job.init });
	const ready = await take(["ready", "failed"], 150_000);
	const frame = frameOf();
	let result: Record<string, unknown> | undefined;
	if (ready?.op === "ready") {
		worker.postMessage({ op: "frame", id: 1, picture: frame, time: 0 }, [frame]);
		const answer = await take(["result", "dropped"], 60_000);
		// Typed arrays would go as objects of numbers: plain arrays are what the test reads.
		if (answer?.op === "result") {
			result = JSON.parse(
				JSON.stringify(answer, (_key, value: unknown) =>
					ArrayBuffer.isView(value)
						? Array.from(value as unknown as ArrayLike<number>)
						: value,
				),
			) as Record<string, unknown>;
		}
	} else {
		frame.close();
	}

	let closed = false;
	const afterClose: string[] = [];
	if (job.closeAfter) {
		worker.postMessage({ op: "close" });
		closed = (await take(["closed"], 10_000)) !== undefined;
		const late = frameOf();
		worker.postMessage({ op: "frame", id: 2, picture: late, time: 33 }, [late]);
		const extra = await take(["result", "dropped", "ready", "failed"], 1500);
		if (extra) afterClose.push(extra.op);
	}
	worker.terminate();

	const origins = performance
		.getEntriesByType("resource")
		.map((entry) => entry.name)
		.filter((name) => !name.startsWith(origin));
	const report: Report = {
		ready,
		result,
		closed,
		afterClose,
		violations,
		origins,
	};
	return JSON.stringify(report);
}

let preview: Preview | undefined;
let view: Bun.WebView | undefined;

beforeAll(async () => {
	preview = await startPreview();
	view = new Bun.WebView({ width: 1200, height: 800, backend: await chromeBackend() });
	await absorbFirstReload(view, preview.origin);
	await view.navigate(`${preview.origin}/`);
});

afterAll(async () => {
	view?.close();
	await preview?.stop();
});

async function run(job: Job): Promise<Report> {
	if (!view || !preview) throw new Error("no page");
	const call = `(${pageRun.toString()})(${JSON.stringify(job)}, ${JSON.stringify(preview.origin)})`;
	const text: unknown = await view.evaluate(call);
	if (typeof text !== "string") throw new Error(`the page answered ${String(text)}`);
	return JSON.parse(text) as Report;
}

async function picture(name: string): Promise<string> {
	return Buffer.from(await Bun.file(join(IMAGES, name)).arrayBuffer()).toString("base64");
}

/** Points in pixels of the 640 by 480 picture: the hand's index tip, and the body's nose. */
const INDEX_TIP = { x: 308.8, y: 96.8 };
const NOSE = { x: 295.7, y: 204.3 };

describe("the tracking worker, in Chrome under the site's policy", () => {
	test("a hand gives its 21 points, the index tip where it is, and a blank picture gives none", async () => {
		const hand = await picture("mediapipe-pointing-up.jpg");
		const report = await run({
			picture: hand,
			init: {
				urls: trackingUrls("/tracking"),
				hands: true,
				body: false,
				face: false,
				quality: "lite",
				people: 1,
				gpu: true,
			},
			closeAfter: false,
		});
		expect(report.ready?.op).toBe("ready");
		const hands = report.result?.hands as { count: number; landmarks: number[] } | undefined;
		expect(hands?.count).toBe(1);
		expect(hands?.landmarks.length).toBe(63);
		const tip = {
			x: (hands?.landmarks[8 * 3] ?? NaN) * 640,
			y: (hands?.landmarks[8 * 3 + 1] ?? NaN) * 480,
		};
		expect(Math.hypot(tip.x - INDEX_TIP.x, tip.y - INDEX_TIP.y)).toBeLessThanOrEqual(12);

		const blank = await run({
			picture: undefined,
			init: {
				urls: trackingUrls("/tracking"),
				hands: true,
				body: false,
				face: false,
				quality: "lite",
				people: 1,
				gpu: true,
			},
			closeAfter: false,
		});
		expect((blank.result?.hands as { count: number } | undefined)?.count).toBe(0);
	});

	test("a body gives its 33 points, and the nose where it is", async () => {
		const body = await picture("mediapipe-pose.jpg");
		const report = await run({
			picture: body,
			init: {
				urls: trackingUrls("/tracking"),
				hands: false,
				body: true,
				face: false,
				quality: "lite",
				people: 1,
				gpu: true,
			},
			closeAfter: false,
		});
		expect(report.ready?.op).toBe("ready");
		const people = report.result?.body as { count: number; landmarks: number[] } | undefined;
		expect(people?.count).toBe(1);
		expect(people?.landmarks.length).toBe(33 * 4);
		const nose = {
			x: (people?.landmarks[0] ?? NaN) * 640,
			y: (people?.landmarks[1] ?? NaN) * 480,
		};
		expect(Math.hypot(nose.x - NOSE.x, nose.y - NOSE.y)).toBeLessThanOrEqual(12);
	});

	test("closing ends the worker, and the page asked nothing outside its origin", async () => {
		const hand = await picture("mediapipe-pointing-up.jpg");
		const report = await run({
			picture: hand,
			init: {
				urls: trackingUrls("/tracking"),
				hands: true,
				body: false,
				face: false,
				quality: "lite",
				people: 1,
				gpu: true,
			},
			closeAfter: true,
		});
		expect(report.closed).toBe(true);
		expect(report.afterClose).toEqual([]);
		expect(report.violations).toEqual([]);
		expect(report.origins).toEqual([]);
	});
});

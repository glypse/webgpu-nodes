<script lang="ts">
	/**
	 * The tracking test page: runs a plan's tracking (`$player/tracking`, the manager a host uses)
	 * on a picture for the UI tests, which call `window.trackingRun`. No camera is opened: the
	 * pictures are a canvas the test draws. Nothing is shown; the tests read what it returns.
	 */
	import { Tracking, type TrackingPlan } from "$player/tracking";
	import { trackingUrls } from "$player/tracking/files";

	/** One report of the page's `securitypolicyviolation` events, sent by a worker's prefix. */
	type Violation = { directive: string; blocked: string };

	type Job = {
		/** The picture as base64 JPEG, drawn fitted to the middle of a 640 by 480 frame. */
		picture: string | undefined;
		/** `blob`: the worker the manager makes. `direct`: a worker made from the script's address. */
		mode: "blob" | "direct";
		/** The address a `direct` worker is made from, when not the site's script. */
		script?: string;
		/** Code run first in the worker, when the script is fetched by the page. */
		prefix: string;
		/** How long pictures are offered, in milliseconds. */
		ms: number;
	};

	type Report = {
		states: unknown[];
		/** Hand points the worker found: a set's first point seen, for the left and right hands. */
		handsSeen: number;
		changes: number;
		violations: Violation[];
	};

	const SCRIPT = "/tracking/worker.js";
	const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

	async function drawn(base64: string | undefined): Promise<OffscreenCanvas> {
		const canvas = new OffscreenCanvas(640, 480);
		const ctx = canvas.getContext("2d");
		if (!ctx) throw new Error("no 2d context");
		ctx.fillStyle = "#000";
		ctx.fillRect(0, 0, 640, 480);
		if (base64 !== undefined) {
			const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
			const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/jpeg" }));
			const scale = Math.min(640 / bitmap.width, 480 / bitmap.height);
			const w = bitmap.width * scale;
			const h = bitmap.height * scale;
			ctx.drawImage(bitmap, (640 - w) / 2, (480 - h) / 2, w, h);
			bitmap.close();
		}
		return canvas;
	}

	/** Runs the tracking for `job.ms`, a picture every 100 ms, and reports what it did. */
	async function run(job: Job): Promise<Report> {
		const violations: Violation[] = [];
		const channel = new BroadcastChannel("tracking-privacy");
		channel.onmessage = (event: MessageEvent<Violation>) => {
			violations.push(event.data);
		};

		const canvas = await drawn(job.picture);
		let version = 0;
		let handsSeen = 0;
		let changes = 0;
		const plan: TrackingPlan = {
			trackers: [
				{
					id: "hand",
					source: "camera:plain:",
					kind: "camera",
					hands: true,
					body: false,
					face: false,
					sets: [1, 2],
					quality: "lite",
					people: 1,
					gpu: true,
				},
			],
			setTracking: (_tracker, _person, set, values) => {
				// The first point of a hand's set: its seen channel is 1 when the hand is there.
				if ((set === 1 || set === 2) && values[4] === 1) handsSeen++;
			},
			trackerSmoothing: () => Number.NaN,
			trackerSeconds: () => [],
		};
		const tracking = new Tracking({
			media: {
				cameras: {
					picture: () => ({ version, width: 640, height: 480, source: canvas }),
				},
				useCameras: () => () => undefined,
				frames: async function* () {
					await Promise.resolve();
					yield* [];
				},
				info: () => undefined,
				file: () => undefined,
				report: () => undefined,
			},
			urls: trackingUrls("/tracking"),
			changed: () => {
				changes++;
			},
			// This page's plan has a camera only: no file is ever analysed here.
			points: () => {
				throw new Error("This page tracks cameras, not files.");
			},
			// The script comes with the prefix in front of it, which the test puts there.
			loadScript: async (url) => {
				const response = await fetch(job.script ?? url);
				return job.prefix + (await response.text());
			},
			...(job.mode === "direct"
				? { createWorker: () => new Worker(job.script ?? SCRIPT) }
				: {}),
		});
		try {
			tracking.sync(plan);
			for (let time = 0; time < job.ms; time += 100) {
				version++;
				tracking.advance();
				await sleep(100);
			}
			await sleep(300);
			return {
				states: tracking.states.map((status) => status.state),
				handsSeen,
				changes,
				violations,
			};
		} finally {
			tracking.stop();
			channel.close();
		}
	}

	Object.assign(window, { trackingRun: run });
</script>

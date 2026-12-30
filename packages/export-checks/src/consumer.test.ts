import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { GraphProject } from "$core";
import { People } from "$player/tracking/people";
import { PointTracks } from "$player/tracking/point-tracks";

import {
	buildSite,
	createSite,
	devErrors,
	FIXTURES,
	INLINE_LIMIT,
	LANGUAGES,
	lintErrors,
	MODES,
	packPlayer,
	type SiteFixture,
	typecheckSite,
} from "./consumer-site";

setDefaultTimeout(600_000);

/**
 * Each case is a site that imports the exports the way an app does: installed or inline, in
 * TypeScript or JavaScript, built and served by Vite, and type-checked and linted as the app is.
 */

let work = "";
let tarball = "";

beforeAll(async () => {
	work = await mkdtemp(join(tmpdir(), "export-consumer-"));
	tarball = await packPlayer(work);
});

afterAll(async () => {
	await rm(work, { recursive: true, force: true });
});

/** Runs `compute` the first time it is called, and returns that result to every later call. */
function once<T>(compute: () => Promise<T>): () => Promise<T> {
	let value: Promise<T> | undefined;
	return () => (value ??= compute());
}

const PROJECT_FILE = /(^|\/)project(-[\w-]+)?\.bin$/;

/** The image of the flow-zoom fixture: its path in the export, and the file Vite emits it as. */
const IMAGE = { path: "assets/current.png", emitted: /^assets\/current-\w+\.png$/ };

describe("a site consumes the exports", () => {
	for (const mode of MODES) {
		for (const language of LANGUAGES) {
			const label = `${mode} ${language}`;
			describe(label, () => {
				const site = once(() =>
					createSite(join(work, `${mode}-${language}`), mode, language, tarball),
				);
				const build = once(async () => buildSite(await site()));

				test(`${label}: vite build has no warnings or errors`, async () => {
					const report = await build();
					expect(report.errors).toEqual([]);
					expect(report.warnings).toEqual([]);
				});

				test(`${label}: the build emits or inlines each project, and one player wasm`, async () => {
					const { outputs, inlinedAssets } = await build();
					const emitted = outputs.filter((file) => PROJECT_FILE.test(file)).length;
					expect(emitted + inlinedAssets).toBe(FIXTURES.length);
					// A camera's tracking runtime is a stand-in binary of its own, beside the player.
					expect(
						outputs.filter(
							(file) =>
								file.endsWith(".wasm") && !file.includes("vision_wasm_internal"),
						),
					).toHaveLength(1);
				});

				test(`${label}: the build emits the image, and the element maps its path to that file`, async () => {
					const { root } = await site();
					const { outputs } = await build();
					const emitted = outputs.find((file) => IMAGE.emitted.test(file));
					expect(emitted).toBeDefined();
					const bundle = await Promise.all(
						outputs
							.filter((file) => file.endsWith(".js"))
							.map((file) => readFile(join(root, "dist", file), "utf8")),
					);
					const code = bundle.join("\n");
					expect(code).toContain(IMAGE.path);
					expect(code).toContain(emitted ?? "");
				});

				test(`${label}: vite dev resolves every module the elements import`, async () => {
					expect(await devErrors(await site())).toEqual([]);
				});

				test(`${label}: the site type-checks under strict SvelteKit options`, async () => {
					expect(await typecheckSite(await site())).toEqual([]);
				});

				test(`${label}: oxlint reports no errors over src`, async () => {
					expect(await lintErrors(await site())).toEqual([]);
				});
			});
		}
	}
});

/** The bytes of one body's points file of `frames` pictures, as the editor's analysis writes it. */
async function bodyPointsFile(frames: number): Promise<Uint8Array> {
	const points = new PointTracks(1, { hands: false, body: true, face: false, quality: "lite" });
	points.setMedia({ width: 640, height: 480, duration: frames / 30 });
	const people = new People(1);
	for (let frame = 0; frame < frames; frame++) {
		const time = frame / 30;
		const landmarks = Array.from({ length: 33 }, (_, p) => ({
			x: 0.5 + 0.2 * Math.sin(frame * 0.3 + p),
			y: 0.5 + 0.2 * Math.cos(frame * 0.2 + p * 0.5),
			z: 0.05 * Math.sin(p + frame),
			visibility: 0.9,
		}));
		const worldLandmarks = Array.from({ length: 33 }, (_, p) => ({
			x: 0.1 * Math.cos(p + frame),
			y: 0.1 * Math.sin(p),
			z: 0.1 * Math.sin(frame),
		}));
		people.update({ bodies: [{ landmarks, worldLandmarks }], hands: [], faces: [] }, time, {
			mirror: false,
			smoothing: 0,
		});
		points.record(time, people);
		points.cover(time + 1 / 30);
	}
	points.finish();
	return points.encode(["body"]);
}

/** A project of a video, tracked by a Body Tracking and read by a Body Point, as an element. */
function trackedVideo(points: Uint8Array): SiteFixture {
	const project: GraphProject = {
		settings: {
			canvas: { width: 64, height: 64, followPreview: false },
			timing: { fps: 30, realtime: true },
			colorSpace: "srgb",
		},
		assets: [
			{
				kind: "video",
				id: "greys",
				name: "greys",
				file: "assets/videos/greys.webm",
				mime: "video/webm",
				bytes: 1972,
				hash: "b4e69f82d462b898514a88bcc031d96eaef352e55a35fe95880742720b27b63d",
				width: 64,
				height: 64,
				duration: 0.8,
				frameRate: 30,
			},
		],
		definitions: {
			__root__: {
				nodes: [
					{
						id: "video",
						type: "video",
						data: {
							asset: "greys",
							playback: { start: 0, speed: 1, end: "hold" },
						},
						position: { x: 0, y: 0 },
					},
					{
						id: "bt",
						type: "body_tracking",
						data: { settings: { body: "on", quality: "lite" } },
						position: { x: 0, y: 0 },
					},
					{
						id: "out",
						type: "frag-output",
						data: {},
						position: { x: 0, y: 0 },
					},
					{
						id: "pt",
						type: "body_point",
						data: { settings: { point: "body_leftshoulder" } },
						position: { x: 0, y: 0 },
					},
					{
						id: "split",
						type: "separate-vector",
						data: {},
						position: { x: 0, y: 0 },
					},
					{
						id: "col",
						type: "declare",
						data: {
							values: { x: 0, y: 0, z: 0, w: 1 },
							types: { declare: "vec4f" },
						},
						position: { x: 0, y: 0 },
					},
				],
				edges: [
					{
						id: "0",
						source: "video",
						sourceHandle: "texture",
						target: "bt",
						targetHandle: "texture",
					},
					{
						id: "1",
						source: "bt",
						sourceHandle: "tracking",
						target: "pt",
						targetHandle: "tracking",
					},
					{
						id: "2",
						source: "pt",
						sourceHandle: "position",
						target: "split",
						targetHandle: "v",
					},
					{
						id: "3",
						source: "split",
						sourceHandle: "x",
						target: "col",
						targetHandle: "x",
					},
					{
						id: "4",
						source: "split",
						sourceHandle: "y",
						target: "col",
						targetHandle: "y",
					},
					{
						id: "5",
						source: "pt",
						sourceHandle: "depth",
						target: "col",
						targetHandle: "z",
					},
					{
						id: "6",
						source: "pt",
						sourceHandle: "confidence",
						target: "col",
						targetHandle: "w",
					},
					{
						id: "7",
						source: "col",
						sourceHandle: "value",
						target: "out",
						targetHandle: "color",
					},
				],
				locked: false,
			},
		},
	};
	return {
		tag: "gpu-tracked-video",
		project,
		assets: join(import.meta.dir, "../../../fixtures/gpu/video-frames"),
		points: () => points,
	};
}

/** Each size is a points file under Vite's inline limit, and one over it. */
const POINTS_SIZES = { under: 1, over: 10 } as const;

describe("a site consumes a tracked video's points file", () => {
	const points = {
		under: once(() => bodyPointsFile(POINTS_SIZES.under)),
		over: once(() => bodyPointsFile(POINTS_SIZES.over)),
	};

	for (const mode of MODES) {
		for (const size of Object.keys(POINTS_SIZES) as (keyof typeof POINTS_SIZES)[]) {
			const label = `${mode} ${size}`;
			describe(label, () => {
				const site = once(async () => {
					const bytes = await points[size]();
					return createSite(
						join(work, `video-${mode}-${size}`),
						mode,
						"typescript",
						tarball,
						[trackedVideo(bytes)],
					);
				});
				const build = once(async () => buildSite(await site()));

				test(`${label}: the points file is ${size === "under" ? "under" : "over"} the inline limit`, async () => {
					const bytes = await points[size]();
					expect(bytes.length < INLINE_LIMIT).toBe(size === "under");
				});

				test(`${label}: vite build has no warnings or errors`, async () => {
					const report = await build();
					expect(report.errors).toEqual([]);
					expect(report.warnings).toEqual([]);
				});

				test(`${label}: the points file is inlined as a data: address, or emitted as a file`, async () => {
					const bytes = await points[size]();
					const { root } = await site();
					const { outputs } = await build();
					const emitted = outputs.filter((file) => file.endsWith(".points"));
					const code = (
						await Promise.all(
							outputs
								.filter((file) => file.endsWith(".js"))
								.map((file) => readFile(join(root, "dist", file), "utf8")),
						)
					).join("\n");
					if (size === "under") {
						expect(emitted).toEqual([]);
						expect(code).toContain(
							`data:application/octet-stream;base64,${Buffer.from(bytes).toString("base64")}`,
						);
					} else {
						expect(emitted).toHaveLength(1);
						const file = emitted[0] ?? "";
						expect(
							Buffer.from(await readFile(join(root, "dist", file))).equals(
								Buffer.from(bytes),
							),
						).toBe(true);
					}
				});

				test(`${label}: vite dev resolves every module the elements import`, async () => {
					expect(await devErrors(await site())).toEqual([]);
				});

				test(`${label}: the site type-checks under strict SvelteKit options`, async () => {
					expect(await typecheckSite(await site())).toEqual([]);
				});

				test(`${label}: oxlint reports no errors over src`, async () => {
					expect(await lintErrors(await site())).toEqual([]);
				});
			});
		}
	}
});

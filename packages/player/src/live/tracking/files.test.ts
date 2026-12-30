import { describe, expect, test } from "bun:test";

import {
	isTrackingModel,
	modelAddress,
	TRACKING_MODEL_FILES,
	TRACKING_RUNTIME_FILES,
	trackingBytes,
	type TrackingFile,
	trackingFiles,
	type TrackingModel,
	trackingModels,
	trackingReadme,
	trackingUrls,
	verifyTrackingFile,
} from "./files";

const MODELS = Object.keys(TRACKING_MODEL_FILES) as TrackingModel[];

describe("the tracking files table", () => {
	test("every file has a size, a SHA-256 and a distinct path", () => {
		const files = trackingFiles(MODELS);
		for (const file of files) {
			expect(file.bytes).toBeGreaterThan(0);
			expect(file.sha256).toMatch(/^[0-9a-f]{64}$/);
		}
		expect(new Set(files.map((file) => file.path)).size).toBe(files.length);
	});

	test("every model's address is pinned to a commit, not a branch", () => {
		for (const model of MODELS) {
			const file = TRACKING_MODEL_FILES[model];
			if (!("url" in file.from)) throw new Error(`${file.path} has no address`);
			expect(file.from.url).toMatch(/\/resolve\/[0-9a-f]{40}\/[a-z_]+\.task$/);
		}
	});

	test("the models' sizes are the ones their files were downloaded at", () => {
		expect(TRACKING_MODEL_FILES.hands.bytes).toBe(7819105);
		expect(TRACKING_MODEL_FILES["body-lite"].bytes).toBe(5777746);
		expect(TRACKING_MODEL_FILES["body-full"].bytes).toBe(9398198);
		expect(TRACKING_MODEL_FILES["body-heavy"].bytes).toBe(30664242);
		expect(TRACKING_MODEL_FILES.face.bytes).toBe(3758596);
	});

	test("the bytes of a choice are its models and the runtime", () => {
		const runtime = TRACKING_RUNTIME_FILES.reduce((sum, file) => sum + file.bytes, 0);
		expect(trackingBytes(["hands"])).toBe(runtime + 7819105);
		expect(trackingBytes(["hands", "body-full", "face"])).toBe(
			runtime + 7819105 + 9398198 + 3758596,
		);
		expect(trackingBytes([])).toBe(runtime);
	});
});

describe("verifyTrackingFile", () => {
	const file: TrackingFile = {
		path: "models/face_landmarker.task",
		bytes: 3,
		sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
		from: { url: "https://example.invalid/face_landmarker.task" },
	};

	test("passes a file of the table's size and digest", () => {
		expect(() => {
			verifyTrackingFile(file, { bytes: 3, sha256: file.sha256 });
		}).not.toThrow();
	});

	test("names the file when its size is wrong", () => {
		expect(() => {
			verifyTrackingFile(file, { bytes: 2, sha256: file.sha256 });
		}).toThrow("models/face_landmarker.task is 2 bytes, expected 3");
	});

	test("names the file when its digest is wrong", () => {
		const other = "0".repeat(64);
		expect(() => {
			verifyTrackingFile(file, { bytes: 3, sha256: other });
		}).toThrow(`models/face_landmarker.task has SHA-256 ${other}`);
	});
});

describe("the models a tracker's choice uses", () => {
	test("each model that is on, the body one at the chosen quality", () => {
		expect(trackingModels({ hands: true, body: true, face: false, quality: "heavy" })).toEqual([
			"hands",
			"body-heavy",
		]);
		expect(trackingModels({ hands: false, body: false, face: true, quality: "lite" })).toEqual([
			"face",
		]);
		expect(trackingModels({ hands: false, body: false, face: false, quality: "full" })).toEqual(
			[],
		);
	});
});

describe("the tracking addresses", () => {
	test("a folder gives each file its own address, the runtime's first", () => {
		const urls = trackingUrls("/tracking/");
		expect(urls.worker).toBe("/tracking/worker.js");
		expect(urls.loader).toBe(`/tracking/${TRACKING_RUNTIME_FILES[0]?.path ?? ""}`);
		expect(urls.binary).toBe(`/tracking/${TRACKING_RUNTIME_FILES[1]?.path ?? ""}`);
		expect(urls.hands).toBe(`/tracking/${TRACKING_MODEL_FILES.hands.path}`);
		expect(urls.body?.heavy).toBe(`/tracking/${TRACKING_MODEL_FILES["body-heavy"].path}`);
		expect(urls.face).toBe(`/tracking/${TRACKING_MODEL_FILES.face.path}`);
	});

	test("a model's address is the one of its kind and quality, or none when it has none", () => {
		const urls = { ...trackingUrls("/t"), body: { lite: "/a.task" } };
		expect(modelAddress(urls, "hands")).toBe(urls.hands);
		expect(modelAddress(urls, "body-lite")).toBe("/a.task");
		expect(modelAddress(urls, "body-full")).toBeUndefined();
		expect(modelAddress({ ...urls, face: undefined }, "face")).toBeUndefined();
	});
});

describe("the export's tracking README", () => {
	test("names the models the export uses, and their addresses, and nothing else", () => {
		const text = trackingReadme(["hands", "body-lite"]);
		for (const model of ["hands", "body-lite"] as const) {
			const { from } = TRACKING_MODEL_FILES[model];
			if (!("url" in from)) throw new Error(`${model} has no address`);
			expect(text).toContain(from.url);
		}
		expect(text).not.toContain("face_landmarker");
		expect(text.split("\n").length).toBeLessThan(50);
	});

	test("says what the worker blocks and what the page must allow", () => {
		const text = trackingReadme(["face"]);
		expect(text).toContain("refuses every network request");
		expect(text).toContain("'wasm-unsafe-eval'");
		expect(text).toContain("Access-Control-Allow-Origin");
	});

	test("a model's name is recognised, and nothing else's", () => {
		expect(isTrackingModel("body-heavy")).toBe(true);
		expect(isTrackingModel("body")).toBe(false);
		expect(isTrackingModel("toString")).toBe(false);
	});
});

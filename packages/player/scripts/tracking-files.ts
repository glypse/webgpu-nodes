/**
 * Puts body tracking's files in `apps/web/static/tracking/`, in two parts that the site's Nx
 * targets build separately: `models` (MediaPipe's runtime from its package, the models from their
 * addresses, the licences) and `worker` (the tracking worker with the vision bundle inside). Every
 * file is checked against the size and SHA-256 in `packages/player/src/live/tracking/files.ts`,
 * and a file that is there and right isn't written again. Downloads go to a cache outside the
 * repository: `WEBGPU_NODES_TRACKING_CACHE`, or `~/.cache/webgpu-nodes/tracking`.
 *
 * Usage: `bun tracking-files.ts models|worker`.
 */
import { createHash } from "node:crypto";
import { mkdir, rename } from "node:fs/promises";
import { createRequire } from "node:module";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

import {
	TRACKING_MODEL_FILES,
	TRACKING_RUNTIME_PACKAGE,
	type TrackingFile,
	trackingFiles,
	type TrackingModel,
	verifyTrackingFile,
} from "../src/live/tracking/files";

/** Run by the site's `web:tracking-files` target, which is where the files go. */
const PLAYER = join(import.meta.dir, "..");
const OUT = join(PLAYER, "../../apps/web/static/tracking");
const CACHE =
	process.env.WEBGPU_NODES_TRACKING_CACHE ??
	join(homedir(), ".cache", "webgpu-nodes", "tracking");

const MODELS = Object.keys(TRACKING_MODEL_FILES) as TrackingModel[];

type Found = { bytes: number; sha256: string };

function digest(bytes: Uint8Array): Found {
	return { bytes: bytes.byteLength, sha256: createHash("sha256").update(bytes).digest("hex") };
}

/** Whether `bytes` are the file the table names. */
function isFile(bytes: Uint8Array, file: TrackingFile): boolean {
	try {
		verifyTrackingFile(file, digest(bytes));
		return true;
	} catch {
		return false;
	}
}

async function readIfPresent(path: string): Promise<Uint8Array | undefined> {
	const blob = Bun.file(path);
	return (await blob.exists()) ? new Uint8Array(await blob.arrayBuffer()) : undefined;
}

/** The runtime's files and licences are in the package this checkout installed. */
function runtimeDirectory(): string {
	const require = createRequire(join(PLAYER, "package.json"));
	return dirname(require.resolve(`${TRACKING_RUNTIME_PACKAGE}/package.json`));
}

/** A model from the cache, or downloaded into it first; what came is checked. */
async function fetchModel(file: TrackingFile): Promise<{ bytes: Uint8Array; downloaded: boolean }> {
	if (!("url" in file.from)) throw new Error(`${file.path} has no address to download from`);
	const cached = join(CACHE, file.path);
	const kept = await readIfPresent(cached);
	if (kept && isFile(kept, file)) return { bytes: kept, downloaded: false };

	const response = await fetch(file.from.url);
	if (!response.ok) {
		throw new Error(`${file.path}: the download failed with HTTP ${String(response.status)}`);
	}
	const bytes = new Uint8Array(await response.arrayBuffer());
	verifyTrackingFile(file, digest(bytes));
	await mkdir(dirname(cached), { recursive: true });
	const partial = `${cached}.part`;
	await Bun.write(partial, bytes);
	await rename(partial, cached);
	return { bytes, downloaded: true };
}

/** A file of the runtime package, read and checked. */
async function fromPackage(file: TrackingFile, runtime: string): Promise<Uint8Array> {
	if (!("package" in file.from)) throw new Error(`${file.path} is not a package file`);
	const bytes = await readIfPresent(join(runtime, file.from.package));
	if (!bytes) throw new Error(`${file.path}: missing from ${TRACKING_RUNTIME_PACKAGE}`);
	verifyTrackingFile(file, digest(bytes));
	return bytes;
}

/** The worker: a classic script, with the vision bundle inside. */
async function buildWorker(): Promise<void> {
	const built = await Bun.build({
		entrypoints: [join(PLAYER, "src/live/tracking/worker.ts")],
		format: "iife",
		target: "browser",
		minify: true,
	});
	if (!built.success) {
		throw new Error(`the tracking worker didn't build:\n${built.logs.map(String).join("\n")}`);
	}
	const [output] = built.outputs;
	if (!output) throw new Error("the tracking worker built no output");
	await Bun.write(join(OUT, "worker.js"), await output.text());
	console.log(`Tracking worker in ${join(OUT, "worker.js")}.`);
}

async function main(part: string | undefined): Promise<void> {
	if (part === "worker") return buildWorker();
	if (part !== "models") throw new Error("Usage: tracking-files.ts models|worker");
	const runtime = runtimeDirectory();
	const files = trackingFiles(MODELS);
	let kept = 0;
	let downloaded = 0;
	let copied = 0;

	for (const file of files) {
		const target = join(OUT, file.path);
		const there = await readIfPresent(target);
		if (there && isFile(there, file)) {
			kept++;
			continue;
		}
		let bytes: Uint8Array;
		if ("package" in file.from) {
			bytes = await fromPackage(file, runtime);
			copied++;
		} else {
			const model = await fetchModel(file);
			bytes = model.bytes;
			if (model.downloaded) downloaded += bytes.byteLength;
		}
		await mkdir(dirname(target), { recursive: true });
		await Bun.write(target, bytes);
	}

	// The licences: the package's, and where the models come from.
	const licenses = join(OUT, "licenses");
	await mkdir(licenses, { recursive: true });
	for (const name of ["LICENSE", "NOTICE"]) {
		const bytes = await readIfPresent(join(runtime, name));
		if (!bytes) throw new Error(`${name} is missing from ${TRACKING_RUNTIME_PACKAGE}`);
		await Bun.write(join(licenses, name), bytes);
	}
	const sources = MODELS.map((model) => {
		const file = TRACKING_MODEL_FILES[model];
		const from = "url" in file.from ? file.from.url : file.from.package;
		return `${file.path}\n  from ${from}\n  licence Apache-2.0 (the model's Hugging Face card)`;
	});
	await Bun.write(
		join(licenses, "MODELS.txt"),
		`The tracking models are the LiteRT conversions of Google's MediaPipe models.\n\n${sources.join("\n\n")}\n`,
	);

	console.log(
		`Tracking files in ${OUT}: ${String(kept)} kept, ${String(copied)} copied from the package, ` +
			`${String(downloaded)} bytes downloaded.`,
	);
}

await main(process.argv[2]);

/** The store of passed GPU fixtures: one empty file per key in `.nx/gpu-passes`. Keys are made on the page. */
import { createHash } from "node:crypto";
import { mkdir, readdir, rename, rm, stat, utimes, writeFile } from "node:fs/promises";
import { extname, join, relative, resolve } from "node:path";

import type { KnownPasses } from "$runtime/gpu-tests";

import { ensureChromium } from "./chromium";

/** Passes not reused for this many days are removed when a run starts. */
const MAX_AGE_MS = 30 * 24 * 60 * 60 * 1000;

const REPO = resolve(import.meta.dir, "../../..");
/** A fixture folder's files that aren't assets: the page reads these itself, as JSON. */
const DATA_FILES = new Set(["project.json", "expect.json"]);

/** The TypeScript between a plan and its pixels: the player, the runtime and the page. */
const TS_DIRS = ["packages/player/src", "packages/runtime/src", "apps/web/src/routes/gpu-tests"];
/** The core's facade files that a plan passes through on its way to the page. */
const TS_CORE_FILES = [
	"packages/core/src/index.ts",
	"packages/core/src/wasm/init.ts",
	"packages/core/src/wasm/model.ts",
	"packages/core/src/wasm/plan.ts",
	"packages/core/src/wasm/render-plan.ts",
	"packages/core/src/wasm/runtime.ts",
	"packages/core/src/wasm/wire.ts",
	"packages/core/src/wasm/static.ts",
];
const TS_FILES = [
	"apps/web/ui-tests/gpu-fixtures.ts",
	"apps/web/ui-tests/gpu-passes.ts",
	"apps/web/ui-tests/harness.ts",
	"apps/web/ui-tests/chromium.ts",
	...TS_CORE_FILES,
];
/** The Rust that builds the page's WebAssembly and draws the plan; the plan and frame program are keyed as text. */
const RUST_DIRS = [
	"packages/core/crates/wasm/src",
	"packages/core/crates/player-core/src",
	"packages/core/crates/player-plan/src",
	"packages/core/crates/frame-ir/src",
	"packages/core/crates/graph-math/src",
];
/** shader-graph: the codegen that makes the plan, and the CPU evaluator and audio analysis that run at draw time. */
const EVALUATOR_DIR = "packages/core/crates/shader-graph/src";
const RUST_EXCLUDED = new Set(["node_modules"]);
const SOURCE_EXTENSIONS = new Set([".ts", ".svelte", ".rs", ".wgsl", ".toml", ".json"]);
export type PassStore = { dir: string; all: boolean };

/** Another suite may remove or rename an entry at any time after the store was listed. */
function ignoreMissing(error: unknown): undefined {
	if (!(error instanceof Error && "code" in error && error.code === "ENOENT")) throw error;
	return undefined;
}

/** Opens the store and removes the passes it hasn't used for `MAX_AGE_MS`. */
export async function openStore(
	all: boolean,
	dir: string = join(REPO, ".nx/gpu-passes"),
): Promise<PassStore> {
	await mkdir(dir, { recursive: true });
	const now = Date.now();
	for (const name of await readdir(dir)) {
		const path = join(dir, name);
		const found = await stat(path).catch(ignoreMissing);
		if (found && found.mtimeMs < now - MAX_AGE_MS) await rm(path, { force: true });
	}
	return { dir, all };
}

/** The keys the page can reuse. Empty under `GPU_TESTS_ALL`, which still records. */
export async function storedKeys(store: PassStore): Promise<string[]> {
	if (store.all) return [];
	return (await readdir(store.dir)).filter((name) => !name.startsWith("."));
}

/** Restarts the age of reused passes. */
export async function touch(store: PassStore, keys: readonly string[]): Promise<void> {
	const now = new Date();
	await Promise.all(
		keys.map((key) => utimes(join(store.dir, key), now, now).catch(ignoreMissing)),
	);
}

/**
 * Stores passes. Each is written under a temporary name and renamed into place, so an
 * entry is never half-written and two suites writing at once can't interleave.
 */
export async function record(store: PassStore, keys: readonly string[]): Promise<void> {
	await Promise.all(
		keys.map(async (key) => {
			const temporary = join(
				store.dir,
				`.${key}.${String(process.pid)}.${crypto.randomUUID()}.tmp`,
			);
			await writeFile(temporary, "");
			await rename(temporary, join(store.dir, key));
		}),
	);
}

/** The files under `dir`, skipping the excluded folders, that `keep` accepts. */
async function filesUnder(
	dir: string,
	keep: (name: string) => boolean = (name) => SOURCE_EXTENSIONS.has(extname(name)),
	out: string[] = [],
): Promise<string[]> {
	for (const entry of await readdir(dir, { withFileTypes: true })) {
		const path = join(dir, entry.name);
		if (entry.isDirectory()) {
			if (!RUST_EXCLUDED.has(entry.name)) await filesUnder(path, keep, out);
		} else if (keep(entry.name)) {
			out.push(path);
		}
	}
	return out;
}

/** A digest of the given files, by path relative to the repository and in sorted order. */
async function digestFiles(paths: readonly string[]): Promise<string> {
	const hash = createHash("sha256");
	for (const path of [...paths].sort()) {
		hash.update(JSON.stringify(relative(REPO, path)));
		hash.update(
			createHash("sha256")
				.update(await Bun.file(path).bytes())
				.digest(),
		);
	}
	return hash.digest("hex");
}

async function rustcVersion(): Promise<string> {
	const proc = Bun.spawn(["rustc", "-V"], { stdout: "pipe", stderr: "ignore" });
	return (await new Response(proc.stdout).text()).trim();
}

/** The suite, the sources a plan's pixels pass through, the Chrome pin and the toolchain. */
export async function commonDigest(): Promise<string> {
	const rust = (await Promise.all(RUST_DIRS.map((dir) => filesUnder(join(REPO, dir))))).flat();
	const ts = (await Promise.all(TS_DIRS.map((dir) => filesUnder(join(REPO, dir))))).flat();
	const files = [
		...ts,
		...TS_FILES.map((file) => join(REPO, file)),
		...rust,
		join(REPO, "packages/core/Cargo.lock"),
	];
	const hash = createHash("sha256");
	hash.update("browser-pass v1\n");
	hash.update(await rustcVersion());
	hash.update(await digestFiles(files));
	return hash.digest("hex");
}

/** shader-graph's sources, library included. */
export async function evaluatorDigest(): Promise<string> {
	return digestFiles(await filesUnder(join(REPO, EVALUATOR_DIR)));
}

/**
 * A digest of each fixture folder's files, the pictures its project names and the recorded
 * pictures its checks compare with, by folder name.
 */
export async function assetDigests(): Promise<Record<string, string>> {
	const root = join(REPO, "fixtures/gpu");
	const digests: Record<string, string> = {};
	for (const folder of await readdir(root)) {
		const files = await filesUnder(join(root, folder), (name) => !DATA_FILES.has(name));
		const project = (await Bun.file(join(root, folder, "project.json")).json()) as {
			assets?: { kind: string; hash: string }[];
		};
		const expect = (await Bun.file(join(root, folder, "expect.json")).json()) as {
			checks: { kind: string; hash?: string }[];
		};
		const pictures = (project.assets ?? [])
			.filter((asset) => asset.kind === "image")
			.map((asset) => join(REPO, "fixtures/assets/images", `${asset.hash}.png`));
		const recorded = expect.checks
			.flatMap((check) => (check.kind === "image" && check.hash ? [check.hash] : []))
			.map((hash) => join(REPO, "fixtures/assets/pictures", `${hash}.rgba32f`));
		digests[folder] = await digestFiles([...files, ...pictures, ...recorded]);
	}
	return digests;
}

/**
 * The exact version of the pinned Chrome, as its own `--version` reports it. Null where no
 * build is pinned: the page's user agent reduces the version, so its passes can't be reused.
 */
export async function chromeVersion(): Promise<string | null> {
	const binary = await ensureChromium();
	if (!binary) return null;
	const proc = Bun.spawn([binary, "--version"], { stdout: "pipe", stderr: "ignore" });
	return (await new Response(proc.stdout).text()).trim();
}

/** What the page gets: the store's keys, and what the process hashed. */
export async function knownPasses(store: PassStore): Promise<KnownPasses> {
	const browser = await chromeVersion();
	return {
		all: store.all || browser === null,
		browser: browser ?? "",
		common: await commonDigest(),
		evaluator: await evaluatorDigest(),
		assets: await assetDigests(),
		known: await storedKeys(store),
	};
}

import { existsSync } from "node:fs";
import { chmod, mkdir, rename, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";

/**
 * Chrome for Testing, the build Google publishes for automation. Bun's
 * `"chrome"` backend finds no browser on macOS unless one is installed, so the
 * UI tests fetch this build once into a cache outside the repository.
 */
const CHROME = {
	version: "160.0.8195.19",
	platform: "mac-arm64",
	sha256: "37691c711e0ed456563003c0cb073508ad9785b5f79b2485c0a83c0df98e0a0b",
} as const;

const root = join(homedir(), ".cache", "webgpu-nodes", "chromium", CHROME.version);
const appDirectory = `chrome-${CHROME.platform}`;
const binary = join(
	root,
	appDirectory,
	"Google Chrome for Testing.app",
	"Contents",
	"MacOS",
	"Google Chrome for Testing",
);

/**
 * The path to the pinned Chrome, downloading it on first use. Returns `null`
 * where only the pinned macOS arm64 build is handled, leaving Bun to find a
 * browser itself.
 */
export async function ensureChromium(): Promise<string | null> {
	if (process.platform !== "darwin" || process.arch !== "arm64") return null;
	if (existsSync(binary)) return binary;

	const url = `https://storage.googleapis.com/chrome-for-testing-public/${CHROME.version}/${CHROME.platform}/chrome-${CHROME.platform}.zip`;
	const response = await fetch(url);
	if (!response.ok) throw new Error(`downloading ${url}: HTTP ${String(response.status)}`);
	const zip = new Uint8Array(await response.arrayBuffer());
	const digest = new Bun.CryptoHasher("sha256").update(zip).digest("hex");
	if (digest !== CHROME.sha256) {
		throw new Error(`${url} has SHA-256 ${digest}, expected ${CHROME.sha256}`);
	}

	await mkdir(root, { recursive: true });
	const zipPath = join(root, "chrome.zip");
	const stage = join(root, "extract");
	await Bun.write(zipPath, zip);
	await rm(stage, { recursive: true, force: true });
	await mkdir(stage);
	// `ditto` keeps the framework's symlinks and code signature, which `unzip` can drop.
	const extract = Bun.spawn(["ditto", "-x", "-k", zipPath, stage], {
		stdout: "ignore",
		stderr: "pipe",
	});
	if ((await extract.exited) !== 0) {
		throw new Error(`extracting ${zipPath}: ${await new Response(extract.stderr).text()}`);
	}
	await rename(join(stage, appDirectory), join(root, appDirectory));
	await rm(stage, { recursive: true, force: true });
	await rm(zipPath);

	if (!existsSync(binary)) throw new Error(`the download has no browser at ${binary}`);
	return binary;
}

/**
 * A launcher for the pinned Chrome that turns on software WebGL. The headless
 * build has none by default, and the editor's WebGL 2 renderer needs it. Null
 * where the pinned build isn't used.
 */
export async function ensureWebglChromium(): Promise<string | null> {
	const chrome = await ensureChromium();
	if (!chrome) return null;
	const launcher = join(root, "webgl-chrome");
	await Bun.write(
		launcher,
		`#!/bin/sh\nexec '${chrome}' --use-angle=swiftshader --enable-unsafe-swiftshader --ignore-gpu-blocklist "$@"\n`,
	);
	await chmod(launcher, 0o755);
	return launcher;
}

if (import.meta.main) {
	console.log((await ensureChromium()) ?? "no pinned build for this platform");
}

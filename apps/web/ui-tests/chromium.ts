import { existsSync } from "node:fs";
import { chmod, mkdir, rename, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";

/**
 * Chrome for Testing, the build Google publishes for automation. Bun's
 * `"chrome"` backend finds no browser unless one is installed, so the UI tests
 * fetch this build once into a cache outside the repository.
 */
const VERSION = "160.0.8195.19";

type Build = {
	/** Chrome for Testing's name for the platform. */
	platform: string;
	sha256: string;
	/** The executable, from the extracted folder. */
	binary: string[];
	/** Flags to give the page WebGL 2, and WebGPU where it can. */
	flags: string[];
	/**
	 * Where Chrome draws. Both drop the `--disable-gpu` that Bun passes (no
	 * flag undoes it). `headless` is Bun's default. `xvfb` runs it headed, on a
	 * virtual X display of its own, and also drops `--headless`: on Linux,
	 * headless Chrome never composites a WebGPU canvas, so one copied into a
	 * 2D canvas reads back blank.
	 */
	display: "headless" | "xvfb";
	/** What the page draws with, for notes on timings. */
	renderer: string;
};

const BUILDS: Partial<Record<`${NodeJS.Platform}-${NodeJS.Architecture}`, Build>> = {
	// The GPU, through Metal, for WebGL 2 (ANGLE) and WebGPU (Dawn).
	"darwin-arm64": {
		platform: "mac-arm64",
		sha256: "37691c711e0ed456563003c0cb073508ad9785b5f79b2485c0a83c0df98e0a0b",
		binary: ["Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"],
		flags: ["--use-angle=metal", "--enable-unsafe-webgpu", "--ignore-gpu-blocklist"],
		display: "headless",
		renderer: "the GPU, through Metal",
	},
	// The GPU, through Vulkan, for WebGL 2 (ANGLE) and WebGPU (Dawn). The
	// compositor can't present to Xvfb with Vulkan, and without
	// `--disable-vulkan-surface` WebGPU gets no adapter.
	"linux-x64": {
		platform: "linux64",
		sha256: "ba295919382ff9695960754ef033405f1143183b7e2801aeafa73371850e7e88",
		binary: ["chrome"],
		flags: [
			"--ozone-platform=x11",
			"--enable-features=Vulkan",
			"--use-angle=vulkan",
			"--disable-vulkan-surface",
		],
		display: "xvfb",
		renderer: "the GPU, through Vulkan",
	},
};

const build = BUILDS[`${process.platform}-${process.arch}`];
const root = join(homedir(), ".cache", "webgpu-nodes", "chromium", VERSION);

/** What the pinned build draws with, or null where there is none. */
export const pinnedRenderer: string | null = build?.renderer ?? null;

/**
 * The path to the pinned Chrome, downloading it on first use. Returns `null`
 * on a platform with no pinned build, leaving Bun to find a browser itself.
 */
export async function ensureChromium(): Promise<string | null> {
	if (!build) return null;
	const appDirectory = `chrome-${build.platform}`;
	const binary = join(root, appDirectory, ...build.binary);
	if (existsSync(binary)) return binary;

	const url = `https://storage.googleapis.com/chrome-for-testing-public/${VERSION}/${build.platform}/${appDirectory}.zip`;
	const response = await fetch(url);
	if (!response.ok) throw new Error(`downloading ${url}: HTTP ${String(response.status)}`);
	const zip = new Uint8Array(await response.arrayBuffer());
	const digest = new Bun.CryptoHasher("sha256").update(zip).digest("hex");
	if (digest !== build.sha256) {
		throw new Error(`${url} has SHA-256 ${digest}, expected ${build.sha256}`);
	}

	await mkdir(root, { recursive: true });
	const zipPath = join(root, "chrome.zip");
	const stage = join(root, "extract");
	await Bun.write(zipPath, zip);
	await rm(stage, { recursive: true, force: true });
	await mkdir(stage);
	// On macOS, `ditto` keeps the framework's symlinks and code signature, which `unzip` can drop.
	const command =
		process.platform === "darwin"
			? ["ditto", "-x", "-k", zipPath, stage]
			: ["unzip", "-q", zipPath, "-d", stage];
	const extract = Bun.spawn(command, { stdout: "ignore", stderr: "pipe" });
	if ((await extract.exited) !== 0) {
		throw new Error(`extracting ${zipPath}: ${await new Response(extract.stderr).text()}`);
	}
	await rename(join(stage, appDirectory), join(root, appDirectory));
	await rm(stage, { recursive: true, force: true });
	await rm(zipPath);

	if (!existsSync(binary)) throw new Error(`the download has no browser at ${binary}`);
	return binary;
}

/** Drops the arguments named by the `case` pattern from the script's arguments. */
const dropArguments = (pattern: string) => `
for arg; do
	shift
	case "$arg" in ${pattern}) ;; *) set -- "$@" "$arg" ;; esac
done
`;

/**
 * Starts an Xvfb display for the Chrome the script then runs, and points it
 * there. `-terminate` ends the display when Chrome, its only client, leaves,
 * however Chrome ends. Xvfb doesn't get Bun's pipe to Chrome (fds 3 and 4).
 */
const XVFB = `
dir=$(mktemp -d)
Xvfb -displayfd 5 -nolisten tcp -terminate -screen 0 1920x1080x24 5>"$dir/display" 3>&- 4>&- >/dev/null 2>&1 &
tries=0
until [ -s "$dir/display" ]; do
	tries=$((tries + 1))
	if [ "$tries" -gt 200 ]; then echo "Xvfb didn't start" >&2; exit 1; fi
	sleep 0.05
done
DISPLAY=":$(cat "$dir/display")"
export DISPLAY
unset WAYLAND_DISPLAY
rm -rf "$dir"
`;

/**
 * Deletes the profile Bun makes for each Chrome, tens of megabytes it leaves in the temporary
 * folder, once the Chrome that takes this shell's place is gone, however it ends.
 */
const DELETE_PROFILE = `
for arg; do
	case "$arg" in --user-data-dir=*.bun-chrome)
		profile="\${arg#--user-data-dir=}"
		(
			while kill -0 $$ 2>/dev/null; do sleep 1; done
			sleep 1
			rm -rf "$profile"
		) 3>&- 4>&- >/dev/null 2>&1 </dev/null &
	;; esac
done
`;

/**
 * A launcher for the pinned Chrome with the platform's flags and display
 * (see `Build`). Null where the pinned build isn't used.
 */
export async function ensureChromiumLauncher(): Promise<string | null> {
	const chrome = await ensureChromium();
	if (!chrome || !build) return null;
	if (build.display === "xvfb" && !Bun.which("Xvfb")) {
		throw new Error(
			"the UI tests run Chrome on an Xvfb display: install it (dnf install xorg-x11-server-Xvfb, apt install xvfb)",
		);
	}
	const launcher = join(root, "launch-chrome");
	const script = [
		"#!/bin/sh",
		dropArguments(
			build.display === "xvfb"
				? "--headless | --headless=* | --disable-gpu"
				: "--disable-gpu",
		).trim(),
		build.display === "xvfb" ? XVFB.trim() : "",
		DELETE_PROFILE.trim(),
		`exec '${chrome}' ${build.flags.join(" ")} "$@"`,
		"",
	];
	await Bun.write(launcher, script.join("\n"));
	await chmod(launcher, 0o755);
	return launcher;
}

if (import.meta.main) {
	console.log((await ensureChromiumLauncher()) ?? "no pinned build for this platform");
}

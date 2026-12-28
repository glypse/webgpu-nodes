import { existsSync } from "node:fs";
import { chmod, mkdir, mkdtemp, readdir, rename, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, relative } from "node:path";

import {
	Browser,
	computeExecutablePath,
	getInstalledBrowsers,
	install,
	uninstall,
} from "@puppeteer/browsers";
// The main entry exports this at runtime, but its types leave it out.
import { PUPPETEER_REVISIONS } from "puppeteer-core/internal/revisions.js";

/**
 * The Chrome for Testing build that puppeteer-core is tested with. Updating
 * puppeteer-core moves it, and the GPU passes' keys with it (`gpu-passes.ts`).
 */
const VERSION = PUPPETEER_REVISIONS.chrome;

type Build = {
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
		flags: ["--use-angle=metal", "--enable-unsafe-webgpu", "--ignore-gpu-blocklist"],
		display: "headless",
		renderer: "the GPU, through Metal",
	},
	// The GPU, through Vulkan, for WebGL 2 (ANGLE) and WebGPU (Dawn). The
	// compositor can't present to Xvfb with Vulkan, and without
	// `--disable-vulkan-surface` WebGPU gets no adapter.
	"linux-x64": {
		flags: [
			"--ozone-platform=x11",
			"--enable-features=Vulkan",
			"--use-angle=vulkan",
			"--disable-vulkan-surface",
		],
		display: "xvfb",
		renderer: "the GPU, through Vulkan",
	},
	// TODO(windows): the flags are a guess, not run on a Windows machine. Check that WebGL 2 and
	// WebGPU both get an adapter. The batch launcher below keeps Bun's `--disable-gpu` and doesn't
	// delete Bun's profile folder as the shell one does.
	"win32-x64": {
		flags: ["--use-angle=d3d11", "--enable-unsafe-webgpu", "--ignore-gpu-blocklist"],
		display: "headless",
		renderer: "the GPU, through Direct3D 11",
	},
};

const build = BUILDS[`${process.platform}-${process.arch}`];
/** `@puppeteer/browsers` keeps its builds in a `chrome` folder under this one. */
const root = join(homedir(), ".cache", "webgpu-nodes", "chromium");

/** What the pinned build draws with, or null where there is none. */
export const pinnedRenderer: string | null = build?.renderer ?? null;

/**
 * The path to the pinned Chrome, downloading it on first use. Returns `null`
 * on a platform with no pinned build, leaving Bun to find a browser itself.
 */
export async function ensureChromium(): Promise<string | null> {
	if (!build) return null;
	const binary = computeExecutablePath({
		browser: Browser.CHROME,
		buildId: VERSION,
		cacheDir: root,
	});
	if (!existsSync(binary)) {
		await download();
		await removeOtherBuilds();
	}
	return binary;
}

/**
 * Unpacks the build in a folder of its own, then moves it into place: test files
 * running side by side must never start a browser another one is still unpacking.
 */
async function download(): Promise<void> {
	await mkdir(root, { recursive: true });
	const stage = await mkdtemp(join(root, "download-"));
	try {
		const { path } = await install({
			browser: Browser.CHROME,
			buildId: VERSION,
			cacheDir: stage,
		});
		const target = join(root, relative(stage, path));
		await mkdir(dirname(target), { recursive: true });
		await rename(path, target).catch((error: unknown) => {
			// Another test file was first.
			if (!existsSync(target)) throw error;
		});
	} finally {
		await rm(stage, { recursive: true, force: true });
	}
}

/**
 * Removes the Chrome builds in the cache that aren't `VERSION`, including the
 * folders the cache had before `@puppeteer/browsers` managed it.
 */
async function removeOtherBuilds(): Promise<void> {
	for (const installed of await getInstalledBrowsers({ cacheDir: root })) {
		if (installed.browser === Browser.CHROME && installed.buildId !== VERSION) {
			await uninstall({
				browser: installed.browser,
				buildId: installed.buildId,
				cacheDir: root,
				platform: installed.platform,
			});
		}
	}
	for (const name of await readdir(root).catch(() => [])) {
		if (/^\d+(\.\d+)+$/.test(name))
			await rm(join(root, name), { recursive: true, force: true });
	}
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
xvfb=$!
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
 * Ends what Chrome leaves behind, from a shell that outlives it: Bun's profile folder (tens of
 * megabytes in the temporary folder), and on Linux the Xvfb display, which `-terminate` keeps
 * while any client is left. Chrome forks a copy of itself that can stay stuck in a futex (a
 * thread of its GTK image loader) and holds the display open, after the browser has exited, on
 * every kind of run. It also ends Chrome when the Bun process that started it is gone and Chrome
 * is still there ten seconds later.
 */
const CLEAN_UP = `
parent=$PPID
profile=
for arg; do
	case "$arg" in --user-data-dir=*.bun-chrome) profile="\${arg#--user-data-dir=}" ;; esac
done
(
	running() {
		case "$(ps -o stat= -p "$1" 2>/dev/null)" in "" | Z*) return 1 ;; esac
	}
	orphaned=0
	while running $$; do
		if running "$parent"; then orphaned=0; else orphaned=$((orphaned + 1)); fi
		if [ "$orphaned" -gt 10 ]; then kill -9 $$ 2>/dev/null; fi
		sleep 1
	done
	if [ -n "\${xvfb:-}" ] && [ -n "$profile" ]; then
		for pid in $(pgrep -f "chrome-linux64/chrome .*user-data-dir=$profile"); do
			kill -9 "$pid" 2>/dev/null
		done
		kill "$xvfb" 2>/dev/null
	fi
	sleep 1
	if [ -n "$profile" ]; then rm -rf "$profile"; fi
) 3>&- 4>&- >/dev/null 2>&1 </dev/null &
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
	if (process.platform === "win32") {
		// Windows has no shell script to run: a batch file passes the flags on.
		const launcher = join(root, "launch-chrome.cmd");
		await Bun.write(
			launcher,
			["@echo off", `"${chrome}" ${build.flags.join(" ")} %*`, ""].join("\r\n"),
		);
		return launcher;
	}
	// `WGN_CHROME_FLAGS` is for the one test file that needs more (a fake camera), which sets it in
	// its own process: its launcher has a name of its own, so the others never run with the flags.
	const extra = process.env.WGN_CHROME_FLAGS ?? "";
	const launcher = join(
		root,
		extra ? `launch-chrome-${Bun.hash(extra).toString(36)}` : "launch-chrome",
	);
	const script = [
		"#!/bin/sh",
		dropArguments(
			build.display === "xvfb"
				? "--headless | --headless=* | --disable-gpu"
				: "--disable-gpu",
		).trim(),
		build.display === "xvfb" ? XVFB.trim() : "",
		CLEAN_UP.trim(),
		`exec '${chrome}' ${build.flags.join(" ")} ${extra} "$@"`,
		"",
	];
	// Test files run side by side: one may be starting Chrome from the script, which can't be
	// written to while it runs, so a new one takes its place whole.
	const written = `${launcher}.${String(process.pid)}`;
	await Bun.write(written, script.join("\n"));
	await chmod(written, 0o755);
	await rename(written, launcher);
	return launcher;
}

if (import.meta.main) {
	console.log((await ensureChromiumLauncher()) ?? "no pinned build for this platform");
}

/**
 * What the component export's tracking UI tests share. The zip is the editor's own
 * (`componentZip`, through the editor's test handles), unpacked. The component's files are served
 * from an origin of their own, with CORS unless a test says otherwise; the page that holds the
 * element is on a second origin, with the policy the test gives it (none by default); and
 * Chrome maps the metrics host to a listener of the test, which counts every connection. A camera is never the machine's: the file's flags give Chrome its fake one.
 */

import { createHash } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { type ExportOptions, type GraphProject } from "$core";

import { screenCentre, until } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson, waitForPicture } from "./harness";
import {
	CENTRE,
	HEIGHT,
	HOOKS,
	type Link,
	node,
	project,
	TOLERANCE_PX,
	upload,
	WIDTH,
} from "./tracking-page";

const ROOT = join(import.meta.dir, "../../..");
const PLAYER = join(ROOT, "packages/player");

/** MediaPipe's usage reports go here: the wrapper maps this host to the test's listener. */
export const METRICS_HOST = "odml.pa.googleapis.com";
/** The tag of the tracked component the tests export. */
export const TAG = "tracked-shader";

/**
 * Runs first in the component's worker, before its guard: caps its timers at 500 ms (so MediaPipe's
 * 60 s report fires within a test), and tells the page what the worker asks the browser for, and
 * every policy violation. The page listens on `tracking-export`.
 */
export const PREFIX = `
const channel = new BroadcastChannel("tracking-export");
self.addEventListener("securitypolicyviolation", (event) => {
	channel.postMessage({ violation: event.violatedDirective, blocked: event.blockedURI });
});
const realSetInterval = self.setInterval;
self.setInterval = (handler, ms, ...rest) => realSetInterval(handler, Math.min(ms ?? 0, 500), ...rest);
const realFetch = self.fetch;
self.fetch = (input, init) => {
	channel.postMessage({ asked: String(input?.url ?? input) });
	return realFetch(input, init);
};
`;

/** The zip the editor makes for `options`, as bytes: the editor's own `componentZip`. */
export async function exportZip(editor: Bun.WebView, options: ExportOptions): Promise<Uint8Array> {
	const text = await evaluateJson<string>(
		editor,
		`(async () => {
			await window.wgn.preview.upToDate();
			const bytes = await window.wgn.componentZip(${JSON.stringify(options)});
			return JSON.stringify(bytes.toBase64());
		})()`,
	);
	return new Uint8Array(Buffer.from(text, "base64"));
}

/** The zip's files by their paths. */
export async function unpack(bytes: Uint8Array): Promise<Map<string, Uint8Array<ArrayBuffer>>> {
	const files = new Map<string, Uint8Array<ArrayBuffer>>();
	for (const [path, file] of await new Bun.Archive(bytes).files()) {
		files.set(path, await file.bytes());
	}
	return files;
}

const TYPES: Record<string, string> = {
	js: "text/javascript",
	mjs: "text/javascript",
	wasm: "application/wasm",
	json: "application/json",
	md: "text/markdown",
	txt: "text/plain",
};

/** A served component: its origin, what reached it, and how it answers. */
export type Component = {
	origin: string;
	/** Every path asked of the component's origin, in order. */
	requests: string[];
	/** Whether files carry `Access-Control-Allow-Origin`, all of them or those a path's test allows (default all). */
	cors: boolean | ((path: string) => boolean);
	/** Paths answered with a 404. */
	missing: Set<string>;
	/** Whether the worker is served behind `PREFIX` (default true). */
	prefix: boolean;
	stop: () => Promise<void>;
};

/** Serves the component's files from an origin of its own. Its worker comes behind `PREFIX`. */
export function serveComponent(files: Map<string, Uint8Array<ArrayBuffer>>): Component {
	const component: Component = {
		origin: "",
		requests: [],
		cors: true,
		missing: new Set(),
		prefix: true,
		stop: () => Promise.resolve(),
	};
	const server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		fetch(request) {
			const path = decodeURIComponent(new URL(request.url).pathname.slice(1));
			component.requests.push(path);
			const headers: Record<string, string> = {};
			const cors =
				typeof component.cors === "function" ? component.cors(path) : component.cors;
			if (cors) headers["access-control-allow-origin"] = "*";
			const bytes = files.get(path);
			if (!bytes || component.missing.has(path)) {
				return new Response("not found", { status: 404, headers });
			}
			const extension = path.split(".").pop() ?? "";
			headers["content-type"] = TYPES[extension] ?? "application/octet-stream";
			if (path === "tracking/worker.js") {
				const text = new TextDecoder().decode(bytes);
				return new Response(`${component.prefix ? PREFIX : ""}${text}`, { headers });
			}
			return new Response(bytes, { headers });
		},
	});
	component.origin = server.url.origin;
	component.stop = async () => {
		await server.stop(true);
	};
	return component;
}

/** Options of the page that holds the element, given in its address as `?o=`. */
export type PageOptions = {
	/** The element's tag; the module it loads is `<tag>.js` beside the component. */
	tag?: string;
	/** How many elements the page holds, one each under the component's origin. */
	count?: number;
	/** A `<meta>` policy for the page, as its `content`. */
	csp?: string;
	/** Replaces the camera with one that is refused. */
	denyCamera?: boolean;
	/** A space above the element, so it's out of view. */
	spacer?: boolean;
};

/** The page: the hooks that count workers and camera tracks, the events, and the element's module. */
function pageHtml(options: PageOptions, component: string): string {
	const tag = options.tag ?? TAG;
	const count = options.count ?? 1;
	const policy = options.csp
		? `<meta http-equiv="Content-Security-Policy" content="${options.csp}">`
		: "";
	const elements = Array.from(
		{ length: count },
		(_, i) =>
			`<${tag} data-index="${String(i)}" renderer="webgl2" style="display:block;width:640px;height:480px;margin:0 0 8px"></${tag}>`,
	).join("");
	return `<!doctype html><meta charset="utf-8">${policy}
<script>${HOOKS}</script>
<script>
window.__events = [];
window.__asked = [];
window.__violations = [];
new BroadcastChannel("tracking-export").onmessage = (event) => {
	if ("asked" in event.data) window.__asked.push(event.data.asked);
	else window.__violations.push(event.data);
};
for (const type of ["error", "cameraerror", "trackingerror"]) {
	document.addEventListener(type, (event) => window.__events.push({ type, detail: event.detail ?? null }), true);
}
</script>
${options.denyCamera ? `<script>navigator.mediaDevices.getUserMedia = () => Promise.reject(new DOMException("The camera is refused", "NotAllowedError"));</script>` : ""}
<body style="margin:0">
${options.spacer ? '<div id="spacer" style="height:1200px"></div>' : ""}
${elements}
<script type="module" src="${component}/${tag}.js"></script>`;
}

export type Page = {
	origin: string;
	/** The address that shows the page with `options`. */
	address: (options: PageOptions) => string;
	stop: () => Promise<void>;
};

/** Serves the page that holds the element, from an origin other than the component's. */
export function servePage(component: string): Page {
	const server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		fetch(request) {
			const url = new URL(request.url);
			if (url.pathname !== "/") return new Response("not found", { status: 404 });
			const options = JSON.parse(url.searchParams.get("o") ?? "{}") as PageOptions;
			return new Response(pageHtml(options, component), {
				headers: { "content-type": "text/html" },
			});
		},
	});
	return {
		origin: server.url.origin,
		address: (options) =>
			`${server.url.origin}/?o=${encodeURIComponent(JSON.stringify(options))}`,
		stop: async () => {
			await server.stop(true);
		},
	};
}

/** A name no DNS server answers, mapped with the metrics host to prove that the map holds. */
const PROBE_HOST = "wgn-probe.invalid";

/** The test's listener, which stands in for the metrics host and counts every connection. */
export type MetricsListener = {
	/** The Chrome flag that sends the metrics host here. Bun starts one Chrome per process, with the
	 * flags of its first view, so it must be in `WGN_CHROME_FLAGS` before any view opens. */
	flag: string;
	connections: () => number;
	/** Throws unless Chrome sends mapped hosts here. Call it before any tracking runs. */
	prove: () => Promise<void>;
	stop: () => void;
};

export function metricsListener(): MetricsListener {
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
	const here = `127.0.0.1:${String(listener.port)}`;
	return {
		flag: `'--host-resolver-rules=MAP ${METRICS_HOST} ${here},MAP ${PROBE_HOST} ${here}'`,
		connections: () => connections,
		async prove() {
			// A page without a policy, which would refuse the request before the map is asked.
			const blank = Bun.serve({
				hostname: "127.0.0.1",
				port: 0,
				fetch: () =>
					new Response("<!doctype html>", { headers: { "content-type": "text/html" } }),
			});
			const view = new Bun.WebView({
				width: 100,
				height: 100,
				backend: await chromeBackend(),
			});
			try {
				await absorbFirstReload(view, blank.url.origin);
				await view.navigate(blank.url.href);
				await view.evaluate(
					`fetch("https://${PROBE_HOST}/", { mode: "no-cors" }).then(() => undefined, () => undefined)`,
				);
			} finally {
				view.close();
				await blank.stop(true);
			}
			if (connections === 0) {
				throw new Error("Chrome doesn't send the metrics host to this test's listener.");
			}
			connections = 0;
		},
		stop: () => {
			listener.stop(true);
		},
	};
}

/** An asset as the editor keeps it, with its id, name and file under `assets/`. */
export type AssetEntry = { id: string; name: string; file: string; kind: string } & Record<
	string,
	unknown
>;

/** A clip the editor encoded, as its asset and its file's bytes. */
export type Clip = { asset: AssetEntry; bytes: Uint8Array };

/** The clip: seconds, frames a second, and how far the picture moves each second, in pixels. */
export const CLIP_SECONDS = 2;
export const FPS = 30;
export const PX_PER_SECOND = 160;

/** The project that moves the picture to the right by `PX_PER_SECOND` a second of its Time. */
async function slideProject(asset: AssetEntry): Promise<GraphProject> {
	const made = await project(
		[
			node("out", "frag-output"),
			node("pic", "image", { asset: asset.id }),
			node("time", "time"),
			node("uv", "uv"),
			node("rate", "declare", {
				values: { x: PX_PER_SECOND / WIDTH, y: 0, z: 0, w: 0 },
				types: { declare: "vec2f" },
			}),
			node("speed", "mul"),
			node("shift", "sub"),
			node("read", "sample-texture", {
				values: { extension: 0, interpolation: 1, level: 0 },
			}),
		],
		[
			["time", "seconds", "speed", "operands"],
			["rate", "value", "speed", "operands"],
			["uv", "uv", "shift", "a"],
			["speed", "result", "shift", "b"],
			["pic", "texture", "read", "texture"],
			["shift", "result", "read", "uv"],
			["read", "color", "out", "color"],
		],
	);
	made.assets = [asset as unknown as NonNullable<GraphProject["assets"]>[number]];
	return made;
}

/**
 * A clip of the picture (a JPEG of `WIDTH` by `HEIGHT`) moving to the right, encoded by the editor
 * as a WebM of `CLIP_SECONDS` at `FPS`, and added to the project as the way a dropped file is.
 */
export async function slideClip(editor: Bun.WebView, picture: Uint8Array): Promise<Clip> {
	const asset: AssetEntry = {
		kind: "image",
		id: "pointing",
		name: "pointing",
		file: "assets/images/pointing.jpg",
		mime: "image/jpeg",
		bytes: picture.length,
		hash: createHash("sha256").update(picture).digest("hex"),
		width: WIDTH,
		height: HEIGHT,
	};
	await upload(editor, await slideProject(asset), [[asset.file, picture]]);
	const encoded = `window.wgn.encodeVideo(window.wgn.preview, { format: "webm", quality: "high", start: 0, duration: ${String(CLIP_SECONDS)}, fps: ${String(FPS)} })`;
	const added = await editor.evaluate(`(async () => {
		const blob = await ${encoded};
		const [added] = await window.wgn.graph.importFiles([new File([blob], "slide.webm", { type: "video/webm" })]);
		const bytes = new Uint8Array(await window.wgn.graph.assetFiles.get(added.id).arrayBuffer());
		let text = "";
		for (const byte of bytes) text += String.fromCharCode(byte);
		return JSON.stringify({ asset: added, bytes: btoa(text) });
	})()`);
	if (typeof added !== "string") throw new Error("the clip wasn't made");
	const parsed = JSON.parse(added) as { asset: AssetEntry; bytes: string };
	const bytes = Uint8Array.from(Buffer.from(parsed.bytes, "base64"));
	if (bytes.length === 0) throw new Error("the clip is empty");
	return { asset: parsed.asset, bytes };
}

/** The graph of a Body Tracking with hands on a Video of `asset`, and the index tip's colour. */
export async function trackedVideo(asset: AssetEntry): Promise<GraphProject> {
	const made = await project(
		[
			node("out", "frag-output"),
			node("vid", "video", {
				asset: asset.id,
				playback: { start: 0, speed: 1, end: "hold" },
			}),
			node("bt", "body_tracking", {
				settings: { hands: "on", body: "off", face: "off", quality: "lite" },
				values: { smoothing: 0 },
			}),
			node("pt", "body_point", { settings: { point: "righthand_indextip" } }),
			node("split", "separate-vector"),
			node("col", "declare", {
				values: { x: 0, y: 0, z: 0, w: 1 },
				types: { declare: "vec4f" },
			}),
		],
		[
			["vid", "texture", "bt", "texture"],
			["bt", "tracking", "pt", "tracking"],
			["pt", "position", "split", "v"],
			["split", "x", "col", "x"],
			["split", "y", "col", "y"],
			["pt", "depth", "col", "z"],
			["col", "value", "out", "color"],
		] satisfies Link[],
	);
	made.assets = [asset as unknown as NonNullable<GraphProject["assets"]>[number]];
	return made;
}

/** The preview's centre pixel's bytes, as the editor draws it. */
export const EDITOR_CENTRE_PIXEL = `(() => {
	const canvas = document.querySelector('[aria-label="Preview"] canvas');
	const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
	return [data[0], data[1], data[2]];
})()`;

/** Seeks the editor's preview to `seconds`, and waits until the tip is where the clip puts it. */
export async function editorAt(
	editor: Bun.WebView,
	seconds: number,
	place: { x: number; y: number },
	tolerance: number,
): Promise<number[]> {
	await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
	await waitForPicture(
		editor,
		`(() => { const [x, y] = ${CENTRE}; return Math.abs(x - ${String(place.x)}) <= ${String(tolerance)} && Math.abs(y - ${String(place.y)}) <= ${String(tolerance)}; })()`,
		`the editor's tip at ${String(seconds)} s`,
		60_000,
	);
	return evaluateJson<number[]>(editor, `JSON.stringify(${EDITOR_CENTRE_PIXEL})`);
}

/**
 * An npm export's element module, bundled as a site's bundler would: `$player` resolves to the
 * built package, and `new URL(..., import.meta.url)` keeps the component's own addresses.
 */
export async function bundleNpm(source: string, tag: string): Promise<string> {
	const dir = await mkdtemp(join(tmpdir(), "tracking-export-npm-"));
	try {
		await writeFile(join(dir, `${tag}.ts`), source);
		const bundle = await Bun.build({
			entrypoints: [join(dir, `${tag}.ts`)],
			target: "browser",
			format: "esm",
			plugins: [
				{
					name: "player-package",
					setup(build) {
						build.onResolve({ filter: /^\$player\/element\/webgl2$/ }, () => ({
							path: join(PLAYER, "dist/element-webgl2.js"),
						}));
						build.onResolve({ filter: /^\$player\/element\/webgpu$/ }, () => ({
							path: join(PLAYER, "dist/element-webgpu.js"),
						}));
						build.onResolve({ filter: /^\$player\/element$/ }, () => ({
							path: join(PLAYER, "dist/element.js"),
						}));
						build.onResolve({ filter: /^\$player\/wasm\/base$/ }, () => ({
							path: join(PLAYER, "dist/wasm/base.js"),
						}));
					},
				},
			],
		});
		const [output] = bundle.outputs;
		if (!bundle.success || !output) {
			throw new Error(
				`bundling ${tag} failed: ${bundle.logs.map((log) => log.message).join("\n")}`,
			);
		}
		return await output.text();
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
}

/** The player's base binary, which an npm element asks for beside its module. */
export async function playerWasm(): Promise<Uint8Array<ArrayBuffer>> {
	return new Uint8Array(await Bun.file(join(PLAYER, "wasm/player-core.wasm")).arrayBuffer());
}

/**
 * The tip an element draws: its centre pixel, read as a place in the picture (x, y up). The element
 * is `selector`'s, `TAG` by default.
 */
export async function tipOf(
	view: Bun.WebView,
	selector: string = TAG,
): Promise<{ x: number; y: number } | null> {
	const pixels = await screenCentre(view, selector);
	if (!pixels) return null;
	const linear = (byte: number) => {
		const c = byte / 255;
		return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
	};
	const [r = 0, g = 0] = pixels;
	return { x: linear(r) * WIDTH, y: (1 - linear(g)) * HEIGHT };
}

/** Waits until the element's tip is within `TOLERANCE_PX` of `want`. */
export async function untilTip(
	view: Bun.WebView,
	want: { x: number; y: number },
	what: string,
	selector: string = TAG,
) {
	const deadline = Date.now() + 60_000;
	let last: { x: number; y: number } | null = null;
	while (Date.now() < deadline) {
		last = await tipOf(view, selector);
		if (
			last &&
			Math.abs(last.x - want.x) <= TOLERANCE_PX &&
			Math.abs(last.y - want.y) <= TOLERANCE_PX
		) {
			return last;
		}
		await Bun.sleep(100);
	}
	throw new Error(
		`${what}: the tip is ${JSON.stringify(last)}, expected ${JSON.stringify(want)}`,
	);
}

/** Opens the page with the element in its own browser, and waits until it has drawn or failed. */
export async function openElement(page: Page, options: PageOptions = {}) {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, page.origin);
	await view.navigate(page.address({ tag: TAG, ...options }));
	await until(
		view,
		`document.querySelector(${JSON.stringify(TAG)}).drawnWith !== undefined || document.querySelector(${JSON.stringify(TAG)}).hasAttribute("failed")`,
		"the element to draw",
	);
	return view;
}

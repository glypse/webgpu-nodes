import type { BackendKind } from "./harness";

/** A render plan's JSON and its frame program's, as the core writes them. */
export type PlanText = { plan: string; frame: string };

export type KnownPasses = {
	all: boolean;
	/** The pinned Chrome's exact version. */
	browser: string;
	/** Digest of the suite's code, the sources the page runs, the Chrome pin and the toolchain. */
	common: string;
	/** Digest of shader-graph's sources, library included: the CPU reference and audio analysis run it. */
	evaluator: string;
	/** Digest of each fixture folder's asset bytes, by folder name. */
	assets: Readonly<Record<string, string>>;
	known: readonly string[];
};

export type PassKeys = { reused: string[]; passed: string[] };

export type PassFields = Readonly<Record<string, string>>;

export type PassCheck = (text: PlanText) => Promise<{ key: string; known: boolean }>;

export async function passKey(fields: PassFields): Promise<string> {
	const entries = Object.entries(fields).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
	const bytes = new TextEncoder().encode(JSON.stringify(entries));
	const digest = await crypto.subtle.digest("SHA-256", bytes);
	return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** The browser and the adapter a pass ran on. The user agent reduces the Chrome version, so `browser` gives it. */
export async function browserEnvironment(kind: BackendKind, browser: string): Promise<PassFields> {
	const fields: Record<string, string> = {
		browser,
		userAgent: navigator.userAgent,
		backend: kind,
	};
	if (kind === "webgpu") {
		const adapter = await navigator.gpu.requestAdapter();
		if (!adapter) return { ...fields, adapter: "none" };
		const info = adapter.info;
		fields.adapter = JSON.stringify([
			info.vendor,
			info.architecture,
			info.device,
			info.description,
		]);
		for (const name of Object.getOwnPropertyNames(Object.getPrototypeOf(adapter.limits))) {
			const value: unknown = Reflect.get(adapter.limits, name);
			fields[`limit ${name}`] = String(value);
		}
		return fields;
	}
	const gl = document.createElement("canvas").getContext("webgl2");
	if (!gl) return { ...fields, adapter: "none" };
	const debug = gl.getExtension("WEBGL_debug_renderer_info");
	const renderer: unknown = debug
		? gl.getParameter(debug.UNMASKED_RENDERER_WEBGL)
		: gl.getParameter(gl.RENDERER);
	fields.adapter = JSON.stringify([
		gl.getParameter(gl.VERSION),
		gl.getParameter(gl.SHADING_LANGUAGE_VERSION),
		renderer,
	]);
	for (const [name, parameter] of [
		["MAX_TEXTURE_IMAGE_UNITS", gl.MAX_TEXTURE_IMAGE_UNITS],
		["MAX_TEXTURE_SIZE", gl.MAX_TEXTURE_SIZE],
		["MAX_DRAW_BUFFERS", gl.MAX_DRAW_BUFFERS],
		["MAX_COLOR_ATTACHMENTS", gl.MAX_COLOR_ATTACHMENTS],
		["MAX_FRAGMENT_UNIFORM_VECTORS", gl.MAX_FRAGMENT_UNIFORM_VECTORS],
	] as const) {
		fields[`limit ${name}`] = String(gl.getParameter(parameter));
	}
	return fields;
}

/** The keys a run may reuse: none when everything is to be drawn. */
export function reusable({ all, known }: KnownPasses): ReadonlySet<string> {
	return new Set(all ? [] : known);
}

/** The check for one fixture. */
export function passCheck(stored: ReadonlySet<string>, fields: PassFields): PassCheck {
	return async ({ plan, frame }) => {
		const key = await passKey({ ...fields, plan, frame });
		return { key, known: stored.has(key) };
	};
}

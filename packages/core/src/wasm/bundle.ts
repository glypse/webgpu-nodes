// Bundles: zip files holding a project's or groups' JSON and the files of its
// assets. The core packs and reads the zips; the editor moves the bytes.

import type { Bundle as CoreBundle } from "../../wasm/core_wasm.js";
import type { GroupsFile } from "../generated/GroupsFile";
import { err, ok } from "../result";
import { core } from "./init";
import type { Asset, LoadError, LoadResult } from "./wire";

export type BundleKind = "project" | "groups";

/** Bytes the core hands over: each is a fresh buffer, which a Blob takes as it is. */
export type Bytes = Uint8Array<ArrayBuffer>;

export type Bundle = {
	/** The JSON the bundle holds: a project's, or a groups bundle's. */
	readonly json: string;
	/** The bytes of the file at a bundle path. */
	file(path: string): Bytes | undefined;
	/** The assets whose files aren't what they say they are. */
	altered(assets: readonly Asset[]): Asset[];
};

export type { GroupsFile };

/**
 * Reads a bundle of `kind`. Throws with the core's message when the bytes
 * aren't one.
 */
export function unpackBundle(bytes: Uint8Array, kind: BundleKind): Bundle {
	return wrap(core().unpackBundle(bytes, kind));
}

function wrap(bundle: CoreBundle): Bundle {
	return {
		get json() {
			return bundle.json;
		},
		file: (path) => bundle.file(path) as Bytes | undefined,
		altered: (assets) => JSON.parse(bundle.altered(JSON.stringify(assets))) as Asset[],
	};
}

/**
 * The files of a bundle's assets that are what they say, by asset id. Altered
 * assets are reported and left out.
 */
export function verifiedFiles(
	bundle: Bundle,
	assets: readonly Asset[],
): { files: Map<string, Bytes>; altered: Asset[] } {
	const altered = bundle.altered(assets);
	const files = new Map<string, Bytes>();
	for (const asset of assets) {
		if (altered.some((a) => a.id === asset.id)) continue;
		const data = bundle.file(asset.file);
		if (data) files.set(asset.id, data);
	}
	return { files, altered };
}

/** A bundle of `kind` holding `json` and the files of its assets, by bundle path. */
export function packBundle({
	kind,
	json,
	files,
}: {
	kind: BundleKind;
	json: string;
	files: readonly [string, Uint8Array][];
}): Bytes {
	const data = new Uint8Array(files.reduce((total, [, bytes]) => total + bytes.length, 0));
	let at = 0;
	for (const [, bytes] of files) {
		data.set(bytes, at);
		at += bytes.length;
	}
	return core().packBundle(
		kind,
		json,
		JSON.stringify(files.map(([path]) => path)),
		new Uint32Array(files.map(([, bytes]) => bytes.length)),
		data,
	) as Bytes;
}

/** Reads a groups bundle's JSON, checked as the core checks it. */
export function parseGroups(text: string): LoadResult<GroupsFile> {
	const result = JSON.parse(core().parseGroups(text)) as
		{ ok: true; value: GroupsFile } | { ok: false; error: LoadError };
	return result.ok ? ok(result.value) : err(result.error);
}

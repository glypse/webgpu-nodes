// Zips of files by relative path, written by the core. The editor moves the bytes.

import type { Bytes } from "./bundle";
import { core } from "./init";

/** A zip holding `files`, each at its relative path, in the order given. */
export function packZip(files: readonly (readonly [string, Uint8Array])[]): Bytes {
	const data = new Uint8Array(files.reduce((total, [, bytes]) => total + bytes.length, 0));
	let at = 0;
	for (const [, bytes] of files) {
		data.set(bytes, at);
		at += bytes.length;
	}
	return core().packZip(
		JSON.stringify(files.map(([path]) => path)),
		new Uint32Array(files.map(([, bytes]) => bytes.length)),
		data,
	) as Bytes;
}

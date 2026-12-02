// Asset files: the names they're stored under, their hashes and kinds.

import { core } from "./init";
import type { AssetKind } from "./wire";

export function assetFile(kind: AssetKind, id: string, filename: string): string {
	return core().assetFile(kind, id, filename);
}

/** SHA-256 of a file's bytes, hex. */
export function assetHash(bytes: Uint8Array): string {
	return core().assetHash(bytes);
}

export function assetKindOf(mime: string): AssetKind | undefined {
	return (core().assetKindOf(mime) ?? undefined) as AssetKind | undefined;
}

export function assetName(filename: string): string {
	return core().assetName(filename);
}

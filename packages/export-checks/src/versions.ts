import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";

/**
 * The directory of an installed package, found the way Node resolves a bare import from
 * `from`: the nearest `node_modules/<name>` above it. Works for packages whose `exports`
 * don't list their `package.json`.
 */
export function packageDir(name: string, from: string): string {
	for (let dir = from; ; dir = dirname(dir)) {
		const candidate = join(dir, "node_modules", name);
		if (existsSync(join(candidate, "package.json"))) return candidate;
		if (dirname(dir) === dir) break;
	}
	throw new Error(`${name} isn't installed for ${from}`);
}

/** The installed version of `name`, as its `package.json` gives it, resolved from `from`. */
export function installedVersion(name: string, from: string): string {
	const json = JSON.parse(readFileSync(join(packageDir(name, from), "package.json"), "utf8")) as {
		version: string;
	};
	return json.version;
}

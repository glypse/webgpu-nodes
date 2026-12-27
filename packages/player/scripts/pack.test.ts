import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, posix } from "node:path";

// Checks the tarball `bun pm pack` makes, as a consumer installs it. Runs over the built `dist/`:
// the `test` target depends on `build` (project.json), and the tests skip when it is absent.
const player = join(import.meta.dir, "..");
const built = existsSync(join(player, "dist", "element.d.ts"));

type Packed = {
	/** The package root inside the extracted tarball. */
	root: string;
	/** Every file the tarball holds, relative to `root`. */
	files: Set<string>;
	pkg: PackedPackageJson;
	scratch: string;
};

/** The fields of the packed `package.json` this reads. */
type PackedPackageJson = {
	name?: string;
	exports?: unknown;
	types?: string;
	typings?: string;
	main?: string;
	module?: string;
	dependencies?: Record<string, string>;
};

/** Packs the package, extracts the tarball, and lists its files. */
async function packPlayer(): Promise<Packed> {
	const scratch = await mkdtemp(join(tmpdir(), "player-pack-"));
	const pack = Bun.spawn([process.execPath, "pm", "pack", "--destination", scratch], {
		cwd: player,
		stdout: "pipe",
		stderr: "pipe",
	});
	const [out, err, code] = await Promise.all([
		new Response(pack.stdout).text(),
		new Response(pack.stderr).text(),
		pack.exited,
	]);
	if (code !== 0) throw new Error(`bun pm pack failed:\n${out}${err}`);

	const [tarball] = await Array.fromAsync(new Bun.Glob("*.tgz").scan({ cwd: scratch }));
	if (!tarball) throw new Error(`bun pm pack wrote no tarball to ${scratch}`);
	const extracted = join(scratch, "extracted");
	await mkdir(extracted);
	// Relative names: GNU tar reads `C:` in an absolute Windows path as a host.
	const tar = Bun.spawn(["tar", "-xzf", tarball, "-C", "extracted"], {
		cwd: scratch,
		stderr: "pipe",
	});
	if ((await tar.exited) !== 0) {
		throw new Error(`Extracting ${tarball} failed: ${await new Response(tar.stderr).text()}`);
	}

	// npm tarballs hold every entry under `package/`.
	const root = join(extracted, "package");
	const files = new Set(
		await Array.fromAsync(new Bun.Glob("**/*").scan({ cwd: root, dot: true, onlyFiles: true })),
	);
	const pkg = JSON.parse(await readFile(join(root, "package.json"), "utf8")) as PackedPackageJson;
	return { root, files, pkg, scratch };
}

/**
 * The repo's own condition for TypeScript sources, which the tarball doesn't ship. No consumer
 * asks for it, unlike `development`, which every Vite dev server applies.
 */
const SOURCE_CONDITION = "webgpu-nodes-source";

/** Every string target under `node` but the source condition's, named by its path and condition. */
function targetsOf(node: unknown, where: string): { where: string; target: string }[] {
	if (typeof node === "string") return [{ where, target: node }];
	if (Array.isArray(node)) {
		return node.flatMap((child, i) => targetsOf(child, `${where}[${String(i)}]`));
	}
	if (node && typeof node === "object") {
		return Object.entries(node)
			.filter(([key]) => key !== SOURCE_CONDITION)
			.flatMap(([key, child]) => targetsOf(child, `${where} > ${key}`));
	}
	return [];
}

/** Module specifiers in minified or emitted JS: `from"x"`, `import"x"` and `import("x")`. */
const SPECIFIER = /\b(?:from|import)\s*\(?\s*["']([^"']+)["']/g;

describe.skipIf(!built)("packed tarball", () => {
	let packed: Packed | undefined;
	const current = (): Packed => {
		if (packed === undefined) throw new Error("beforeAll did not pack the package");
		return packed;
	};

	beforeAll(async () => {
		packed = await packPlayer();
	}, 120_000);

	afterAll(async () => {
		if (packed) await rm(packed.scratch, { recursive: true, force: true });
	});

	test("every export target, types, main and module are in the tarball", () => {
		const { pkg, files } = current();
		const named = [
			...targetsOf(pkg.exports, "exports"),
			...[
				{ where: "types", target: pkg.types },
				{ where: "typings", target: pkg.typings },
				{ where: "main", target: pkg.main },
				{ where: "module", target: pkg.module },
			].flatMap(({ where, target }) => (target === undefined ? [] : [{ where, target }])),
		];
		expect(named.length).toBeGreaterThan(0);

		const missing = named
			.filter(({ target }) => !files.has(posix.normalize(target).replace(/^\.\//, "")))
			.map(({ where, target }) => `${where} -> ${target} is not in the tarball`);
		expect(missing).toEqual([]);
	});

	test("no export condition is one a consumer's tools apply on their own", () => {
		expect(JSON.stringify(current().pkg.exports)).not.toMatch(/"(development|production)"/);
	});

	test("source maps in the tarball point only at files in the tarball", async () => {
		const { root, files } = current();
		const offenders: string[] = [];
		for (const map of [...files].filter((f) => f.endsWith(".map"))) {
			const { sources = [] } = (await Bun.file(join(root, map)).json()) as {
				sources?: string[];
			};
			for (const source of sources) {
				const resolved = posix.normalize(posix.join(posix.dirname(map), source));
				if (resolved.startsWith("../") || !files.has(resolved)) {
					offenders.push(`${map} -> ${source} (${resolved}) is not in the tarball`);
				}
			}
		}
		if (offenders.length > 0)
			console.log(`Source maps pointing outside the tarball:\n${offenders.join("\n")}`);
		expect(offenders).toEqual([]);
	});

	test("dist imports only its dependencies and itself", async () => {
		const { root, files, pkg } = current();
		const allowed = new Set([
			...Object.keys(pkg.dependencies ?? {}),
			...(pkg.name === undefined ? [] : [pkg.name]),
		]);
		const offenders: string[] = [];
		for (const file of [...files].filter((f) => f.startsWith("dist/") && f.endsWith(".js"))) {
			for (const match of (await Bun.file(join(root, file)).text()).matchAll(SPECIFIER)) {
				const specifier = match[1] ?? "";
				if (specifier.startsWith(".") || specifier.startsWith("/")) continue;
				const parts = specifier.split("/");
				const name = specifier.startsWith("@") ? parts.slice(0, 2).join("/") : parts[0];
				if (name === undefined || !allowed.has(name)) {
					offenders.push(`${file} imports ${specifier}`);
				}
			}
		}
		expect(offenders).toEqual([]);
	});
});

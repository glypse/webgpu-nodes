import { cp, mkdir, readdir, readFile, symlink, writeFile } from "node:fs/promises";
import { dirname, join, relative } from "node:path";

import { type Export, type ExportMode, GraphModel, type GraphProject, type Language } from "$core";
import { posixPath } from "$core/host";
import { type InlineManifest, inlinePlayerFiles } from "$player";
import { build, createLogger, createServer, type Logger, type TransformResult } from "vite";

import { packageDir } from "./versions";

export const MODES: readonly ExportMode[] = ["npm", "inline"];
export const LANGUAGES: readonly Language[] = ["typescript", "javascript"];

/**
 * One props fixture, one GPU fixture, one with images and one with a camera's tracking, each
 * exported as its own element on the site.
 */
export const FIXTURES = [
	{ tag: "props-root-interface", project: "props/root-interface" },
	{ tag: "gpu-feature-output-f32", project: "gpu/feature-output-f32" },
	{ tag: "gpu-flow-zoom", project: "gpu/flow-zoom" },
	{ tag: "gpu-tracking-point", project: "gpu/tracking-point" },
] as const;

/** Vite's default limit for inlining an asset, in bytes. */
export const INLINE_LIMIT = 4096;

/** The files a camera tracker's runtime is given under `tracking/`, by the export's worker and loader. */
const TRACKING_RUNTIME = [
	"worker.js",
	"wasm/vision_wasm_internal.js",
	"wasm/vision_wasm_internal.wasm",
] as const;

/** Each tracking model's file under `tracking/`, as the export's `models` names it. */
const TRACKING_MODELS: Readonly<Record<string, string>> = {
	hands: "models/hand_landmarker.task",
	face: "models/face_landmarker.task",
	"body-lite": "models/pose_landmarker_lite.task",
	"body-full": "models/pose_landmarker_full.task",
	"body-heavy": "models/pose_landmarker_heavy.task",
};

/**
 * The files of a camera tracking export that its caller copies beside the element: the runtime and
 * the models it names under `tracking/`. The site gets stand-ins, which the bundler must find at
 * the addresses the element gives.
 */
function trackingFiles(tracking: Export["tracking"]): string[] {
	if (tracking === null) return [];
	const models = tracking.models.map((model) => {
		const file = TRACKING_MODELS[model];
		if (file === undefined) throw new Error(`the export names the model ${model}`);
		return `tracking/${file}`;
	});
	return [...TRACKING_RUNTIME.map((file) => `tracking/${file}`), ...models];
}

/** A points file the export names: its entry in `ExportTracking.points`. */
type ExportPoints = NonNullable<Export["tracking"]>["points"][number];

/**
 * A project the site exports as one element: its tag, the project, the folder its files are in
 * (`assets/` of the project, by each asset's `file`), and, for a tracked project, the bytes of each
 * points file the export names. Without `points`, a stand-in padded past the inline limit.
 */
export type SiteFixture = {
	readonly tag: string;
	readonly project: GraphProject;
	readonly assets: string;
	readonly points?: (file: ExportPoints) => Uint8Array;
};

const ROOT = join(import.meta.dir, "../../..");
const FIXTURE_DIR = join(ROOT, "fixtures");
const PLAYER = join(ROOT, "packages/player");
const SHADER = "src/lib/shader";
const SRC = "src";

/** A site on disk: the Vite project's root, its entry and element modules, relative to the root. */
export type Site = { root: string; elements: string[]; entry: string };

/** `inlinedAssets` counts the binary files Vite inlined into the JS as `data:` URLs. */
export type BuildReport = {
	warnings: string[];
	errors: string[];
	outputs: string[];
	inlinedAssets: number;
};

/** Packs `packages/player` the way `bun pm pack` does, into `into`. Returns the tarball's path. */
export async function packPlayer(into: string): Promise<string> {
	const run = Bun.spawn(["bun", "pm", "pack", "--filename", join(into, "player.tgz")], {
		cwd: PLAYER,
		stdout: "pipe",
		stderr: "pipe",
	});
	const [code, stderr] = await Promise.all([run.exited, new Response(run.stderr).text()]);
	if (code !== 0) throw new Error(`bun pm pack failed: ${stderr}`);
	return join(into, "player.tgz");
}

/**
 * Writes a site into `root`: the exports of each fixture under `src/lib/shader/` (the player
 * beside them for an inline export, the assets beside `project.bin` under `assets/`), an entry
 * that imports the elements, and the dependencies an npm site installs (`$player` extracted from
 * the tarball, its dependencies symlinked).
 */
export async function createSite(
	root: string,
	mode: ExportMode,
	language: Language,
	tarball: string,
	fixtures?: readonly SiteFixture[],
): Promise<Site> {
	const shader = join(root, SHADER);
	await mkdir(shader, { recursive: true });
	const elements: string[] = [];
	for (const fixture of fixtures ?? (await fixtureFolders())) {
		const dir = join(shader, fixture.tag);
		const model = new GraphModel(fixture.project);
		try {
			const exported = await model.exportProject({
				tag: fixture.tag,
				renderers: ["webgpu", "webgl2"],
				language,
				mode,
				framework: null,
			});
			for (const file of exported.files) {
				await mkdir(dir, { recursive: true });
				await writeFile(join(dir, file.path), bytesOf(file));
			}
			for (const path of trackingFiles(exported.tracking)) {
				await mkdir(dirname(join(dir, path)), { recursive: true });
				// Padded past Vite's inline limit, so each is emitted as a file, as the real ones are.
				const padding = "x".repeat(INLINE_LIMIT);
				await writeFile(
					join(dir, path),
					`// A stand-in for ${path}, which the export's caller copies. ${padding}\n`,
				);
			}
			for (const points of exported.tracking?.points ?? []) {
				const target = join(dir, points.file);
				await mkdir(dirname(target), { recursive: true });
				const padding = "x".repeat(INLINE_LIMIT);
				await writeFile(
					target,
					fixture.points?.(points) ??
						`// A stand-in for ${points.file}, which the export's caller copies. ${padding}\n`,
				);
			}
			for (const asset of exported.assets) {
				const source = (fixture.project.assets ?? []).find((a) => a.id === asset.id);
				if (!source) throw new Error(`${fixture.tag} has no asset ${asset.id}`);
				const target = join(dir, "assets", asset.file);
				await mkdir(dirname(target), { recursive: true });
				// A picture is stored once, by its hash, in `fixtures/assets/images` (see `fixtures/README.md`).
				const from =
					source.kind === "image"
						? join(FIXTURE_DIR, "assets/images", `${source.hash}.png`)
						: join(fixture.assets, source.file);
				await cp(from, target);
			}
			if (exported.player) {
				const manifest = JSON.parse(
					await readFile(join(PLAYER, "inline/manifest.json"), "utf8"),
				) as InlineManifest;
				for (const { from, to } of inlinePlayerFiles(manifest, exported.player)) {
					const target = join(dir, to);
					await mkdir(dirname(target), { recursive: true });
					await cp(join(PLAYER, "inline", from), target);
				}
			}
			const module = exported.files.find((file) => /\.(ts|js)$/.test(file.path));
			if (!module) throw new Error(`${fixture.tag} exports no element module`);
			elements.push(`${SHADER}/${fixture.tag}/${module.path}`);
		} finally {
			model.dispose();
		}
	}

	await installDependencies(root, tarball);
	const entry = "src/main.ts";
	await mkdir(join(root, "src"), { recursive: true });
	// The first is imported as an app does; the others each load a chunk of their own, so that Vite's
	// warning about a chunk over 500 kB is about one component, not about all of them on one page.
	const main = elements.map((element, i) => {
		const path = `"./${posixPath(relative(SRC, element)).replace(/\.(ts|js)$/, "")}"`;
		return i === 0 ? `import ${path};\n` : `void import(${path});\n`;
	});
	await writeFile(join(root, entry), main.join(""));
	await writeFile(
		join(root, "index.html"),
		`<!doctype html>\n<html lang="en">\n<body>\n${FIXTURES.map((f) => `<${f.tag}></${f.tag}>`).join("\n")}\n<script type="module" src="/${entry}"></script>\n</body>\n</html>\n`,
	);
	await writeFile(join(root, "tsconfig.json"), `${JSON.stringify(SITE_TSCONFIG, null, "\t")}\n`);
	return { root, elements, entry };
}

async function readProject(project: string): Promise<GraphProject> {
	const text = await readFile(join(FIXTURE_DIR, project, "project.json"), "utf8");
	return JSON.parse(text) as GraphProject;
}

/** The fixtures of `FIXTURES`, each project read from its folder under `fixtures/`. */
async function fixtureFolders(): Promise<SiteFixture[]> {
	return Promise.all(
		FIXTURES.map(async (fixture) => ({
			tag: fixture.tag,
			project: await readProject(fixture.project),
			assets: join(FIXTURE_DIR, fixture.project),
		})),
	);
}

/** Text files are strings and the binary `project.bin` is bytes, as the export gives them. */
function bytesOf(file: { readonly path: string; readonly contents: unknown }): string | Uint8Array {
	const contents: unknown = file.contents;
	if (typeof contents === "string") return contents;
	if (contents instanceof Uint8Array) return contents;
	throw new Error(`${file.path} has contents the site can't write`);
}

/**
 * How a directory link is made. Windows needs privilege for a directory symlink but not for a
 * junction, which takes the absolute target `packageDir` gives.
 * TODO(windows): check on a real machine that the junctions and `tar` extraction work.
 */
const DIRECTORY_LINK = process.platform === "win32" ? "junction" : "dir";

async function installDependencies(root: string, tarball: string): Promise<void> {
	const modules = join(root, "node_modules");
	const player = join(modules, "$player");
	await mkdir(player, { recursive: true });
	const extracted = await run(["tar", "-xzf", tarball, "-C", player, "--strip-components=1"]);
	if (extracted.code !== 0) throw new Error(`Extracting the player failed: ${extracted.stderr}`);
	await symlink(
		packageDir("mediabunny", import.meta.dir),
		join(modules, "mediabunny"),
		DIRECTORY_LINK,
	);
	await mkdir(join(modules, "@webgpu"), { recursive: true });
	await symlink(
		packageDir("@webgpu/types", import.meta.dir),
		join(modules, "@webgpu/types"),
		DIRECTORY_LINK,
	);
}

const SITE_TSCONFIG = {
	compilerOptions: {
		strict: true,
		allowJs: true,
		checkJs: true,
		noEmit: true,
		moduleResolution: "bundler",
		module: "esnext",
		target: "es2022",
		lib: ["es2022", "dom", "dom.iterable"],
		verbatimModuleSyntax: true,
		skipLibCheck: false,
	},
	include: ["src"],
};

async function run(
	command: string[],
	cwd?: string,
): Promise<{ code: number; stdout: string; stderr: string }> {
	const proc = Bun.spawn(command, { cwd, stdout: "pipe", stderr: "pipe" });
	const [code, stdout, stderr] = await Promise.all([
		proc.exited,
		new Response(proc.stdout).text(),
		new Response(proc.stderr).text(),
	]);
	return { code, stdout, stderr };
}

/**
 * `vite build` of the site into its `dist/`, with every warning and error the build logs
 * captured, not printed. `outputs` are the emitted files, relative to `dist/`.
 */
export async function buildSite(site: Site): Promise<BuildReport> {
	const warnings: string[] = [];
	const errors: string[] = [];
	const base = createLogger("silent", { allowClearScreen: false });
	const logger: Logger = {
		...base,
		warn: (message) => warnings.push(message),
		warnOnce: (message) => warnings.push(message),
		error: (message) => errors.push(message),
	};
	const out = join(site.root, "dist");
	try {
		await build({
			root: site.root,
			configFile: false,
			logLevel: "silent",
			customLogger: logger,
			build: { outDir: out, emptyOutDir: true },
		});
	} catch (error) {
		errors.push(error instanceof Error ? error.message : String(error));
	}
	const outputs = await listFiles(out);
	let inlinedAssets = 0;
	for (const file of outputs.filter((name) => name.endsWith(".js"))) {
		const text = await readFile(join(out, file), "utf8");
		inlinedAssets += text.match(/data:application\/octet-stream;base64,/g)?.length ?? 0;
	}
	return { warnings, errors, outputs, inlinedAssets };
}

async function listFiles(dir: string): Promise<string[]> {
	const found: string[] = [];
	for (const entry of await readdir(dir, { recursive: true, withFileTypes: true }).catch(
		() => [],
	)) {
		if (entry.isFile())
			found.push(posixPath(relative(dir, join(entry.parentPath, entry.name))));
	}
	return found.sort();
}

/** URLs the dev server transforms: modules, and its own helpers and stubs (`/@…`, `__vite-…`). */
const CODE = /\.(?:[cm]?[jt]sx?|svelte|vue)(?:\?|$)|^\/@|^__vite-/;

/** A `new URL(…, import.meta.url)` in transformed code, which names a file the module loads. */
const MODULE_URL = /new URL\("([^"]+)", import\.meta\.url\)/g;

/**
 * The dev server's view of the site: every module the entry and the elements import, transformed
 * as the browser would request it, and every file the elements name with `new URL(…,
 * import.meta.url)`. Returns one message per module or file that fails.
 */
export async function devErrors(site: Site): Promise<string[]> {
	const server = await createServer({
		root: site.root,
		configFile: false,
		logLevel: "silent",
		cacheDir: join(site.root, ".vite"),
		appType: "custom",
		server: { middlewareMode: true, hmr: false, watch: null },
		optimizeDeps: { noDiscovery: true, include: [] },
	});
	try {
		const errors: string[] = [];
		const seen = new Set<string>();
		const elements = new Set(site.elements.map((element) => `/${element}`));
		const queue = [`/${site.entry}`, ...elements];
		for (let url = queue.pop(); url !== undefined; url = queue.pop()) {
			if (seen.has(url)) continue;
			seen.add(url);
			// A browser fetches an asset (`new URL("./project.bin", import.meta.url)`) as a plain
			// file, which the dev server sends as it is: only code goes through the transform.
			if (!CODE.test(url)) {
				if (!(await Bun.file(join(site.root, url.split("?")[0] ?? url)).exists())) {
					errors.push(`${url}: not found`);
				}
				continue;
			}
			let transformed: TransformResult | null = null;
			try {
				transformed = await server.transformRequest(url);
			} catch (error) {
				errors.push(`${url}: ${error instanceof Error ? error.message : String(error)}`);
				continue;
			}
			const module = await server.moduleGraph.getModuleByUrl(url);
			for (const imported of module?.importedModules ?? []) {
				if (imported.url) queue.push(imported.url);
			}
			if (!elements.has(url)) continue;
			for (const [, reference] of transformed?.code.matchAll(MODULE_URL) ?? []) {
				if (reference === undefined) continue;
				queue.push(new URL(reference, new URL(url, "http://site/")).pathname);
			}
		}
		return errors;
	} finally {
		await server.close();
	}
}

/** `tsc --noEmit` over the site with its `tsconfig.json`: one line per error. */
export async function typecheckSite(site: Site): Promise<string[]> {
	const tsc = join(packageDir("typescript", import.meta.dir), "bin/tsc");
	const { stdout } = await run(
		[
			process.execPath,
			tsc,
			"--noEmit",
			"--pretty",
			"false",
			"-p",
			join(site.root, "tsconfig.json"),
		],
		site.root,
	);
	return stdout.split("\n").filter((line) => / error TS\d+: /.test(line));
}

/** oxlint with its default rules over the site's `src/`: one message per error (warnings aren't). */
export async function lintErrors(site: Site): Promise<string[]> {
	// The bin is a JavaScript file with a node shebang, which Windows can't start: bun runs it.
	const oxlint = join(packageDir("oxlint", import.meta.dir), "bin/oxlint");
	const { stdout, stderr } = await run(
		[process.execPath, oxlint, "-f", "json", "src"],
		site.root,
	);
	const report = JSON.parse(stdout || "{}") as {
		diagnostics?: { severity: string; filename: string; code: string; message: string }[];
	};
	if (report.diagnostics === undefined) throw new Error(`oxlint failed: ${stderr}`);
	return report.diagnostics
		.filter((d) => d.severity === "error")
		.map((d) => `${d.filename} ${d.code}: ${d.message}`);
}

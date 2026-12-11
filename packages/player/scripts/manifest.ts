/**
 * The inline export's manifest: which of its files every export needs, and which only a project
 * with video does. Pure, so the split is tested without a build.
 */

/** The parts of a Bun build metafile this reads: each output's imports and the inputs it holds. */
export type Metafile = {
	outputs: Record<
		string,
		{ imports: readonly { path: string; kind: string }[]; inputs: Record<string, unknown> }
	>;
};

/** The manifest `inline/manifest.json` holds. `files` and `video` are relative to `inline/`. */
export type Manifest = {
	format: 1;
	entry: string;
	files: string[];
	video: string[];
};

/** Where a video's code lives: any input under mediabunny's package. */
const MEDIABUNNY = /(^|\/)node_modules\/mediabunny\//;

/**
 * Splits a build's JS outputs into what the entry needs statically and what only its dynamic
 * imports reach. `entry` is the entry's output key (`./element.js`). Outputs are keyed as Bun's
 * metafile keys them, relative to the output directory; the result names them the same way, without
 * the `./`. Throws when mediabunny's code is needed statically, since then no project could skip it.
 */
export function splitOutputs(
	metafile: Metafile,
	entry: string,
): { files: string[]; video: string[] } {
	const outputs = metafile.outputs;
	if (!(entry in outputs)) throw new Error(`The build has no output ${entry}.`);
	const statically = reach(outputs, [entry], (kind) => kind !== "dynamic-import");
	const dynamicOnly = reach(
		outputs,
		[...statically].flatMap((key) => dynamicTargets(outputs, key)),
		() => true,
	);
	const video = [...dynamicOnly].filter((key) => !statically.has(key));
	const mediabunny = Object.keys(outputs).filter((key) =>
		Object.keys(outputs[key]?.inputs ?? {}).some((input) => MEDIABUNNY.test(input)),
	);
	const stray = mediabunny.filter((key) => !video.includes(key));
	if (stray.length > 0) {
		throw new Error(`mediabunny is needed without video, in ${stray.join(", ")}.`);
	}
	if (mediabunny.length === 0) throw new Error("The build has no mediabunny code.");
	return { files: [...statically].map(bare).sort(), video: video.map(bare).sort() };
}

function bare(key: string): string {
	return key.replace(/^\.\//, "");
}

function dynamicTargets(outputs: Metafile["outputs"], key: string): string[] {
	return (outputs[key]?.imports ?? [])
		.filter((i) => i.kind === "dynamic-import")
		.map((i) => i.path);
}

/** The outputs reachable from `starts` by imports `follow` accepts of their kind, starts included. */
function reach(
	outputs: Metafile["outputs"],
	starts: readonly string[],
	follow: (kind: string) => boolean,
): Set<string> {
	const seen = new Set<string>();
	const pending = [...starts];
	while (pending.length > 0) {
		const key = pending.pop();
		if (key === undefined || seen.has(key) || !(key in outputs)) continue;
		seen.add(key);
		for (const imported of outputs[key]?.imports ?? []) {
			if (follow(imported.kind)) pending.push(imported.path);
		}
	}
	return seen;
}

/** Builds the manifest: `files` and `video` prefixed with `dir`, the folder they're in. */
export function manifestOf(
	metafile: Metafile,
	entry: string,
	dir: string,
	wasm: string[],
): Manifest {
	const split = splitOutputs(metafile, entry);
	return {
		format: 1,
		entry: `${dir}/${bare(entry)}`,
		files: [...split.files.map((f) => `${dir}/${f}`), ...wasm].sort(),
		video: split.video.map((f) => `${dir}/${f}`),
	};
}

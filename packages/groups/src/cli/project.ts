import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";

import {
	type Bundle,
	type Diagnostic,
	GraphModel,
	type GraphProject,
	type GroupsFile,
	unpackBundle,
} from "$core";

/** The zip file signature: a `.wgnodes` or `.wggroups` bundle starts with it. */
const ZIP_MAGIC = [0x50, 0x4b, 0x03, 0x04];

/** A project or groups file opened as a model, with the bytes of its assets by file name. */
export type OpenedModel = {
	readonly model: GraphModel;
	readonly files: ReadonlyMap<string, Uint8Array>;
	/** The groups it held, when it is a `.wggroups` bundle. */
	readonly groups?: GroupsFile;
};

/**
 * Opens a `.wgnodes` bundle, a project JSON file, or a `.wggroups` bundle (imported
 * into an empty project). Throws with the core's message when the file isn't one.
 */
export async function openModel(path: string): Promise<OpenedModel> {
	const bytes = new Uint8Array(await readFile(path));
	const isZip = ZIP_MAGIC.every((byte, i) => bytes[i] === byte);
	if (path.endsWith(".wggroups")) {
		if (!isZip) throw new Error(`${path} isn't a groups bundle.`);
		const bundle = unpackBundle(bytes, "groups");
		const groups = JSON.parse(bundle.json) as GroupsFile;
		const model = new GraphModel();
		const imported = model.apply({ kind: "importGroups", args: { files: [groups] } }) as {
			ok: boolean;
			error?: unknown;
		};
		if (!imported.ok)
			throw new Error(`${path} doesn't import: ${JSON.stringify(imported.error)}`);
		return { model, files: new Map(), groups };
	}
	if (isZip) return fromBundle(unpackBundle(bytes, "project"));
	const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
	const project = JSON.parse(text) as GraphProject;
	return { model: new GraphModel(project), files: await assetFiles(project, dirname(path)) };
}

function fromBundle(bundle: Bundle): OpenedModel {
	const project = JSON.parse(bundle.json) as GraphProject;
	const files = new Map<string, Uint8Array>();
	for (const asset of project.assets ?? []) {
		const data = bundle.file(asset.file);
		if (data) files.set(asset.file, data);
	}
	return { model: new GraphModel(project), files };
}

/** The asset files a project JSON file names, read from the folder beside it. */
async function assetFiles(project: GraphProject, folder: string): Promise<Map<string, Uint8Array>> {
	const files = new Map<string, Uint8Array>();
	for (const asset of project.assets ?? []) {
		try {
			files.set(asset.file, new Uint8Array(await readFile(join(folder, asset.file))));
		} catch {
			// A missing file is a diagnostic, not a failure to open.
		}
	}
	return files;
}

/** The problems of an opened model, with each asset's file at hand. */
export function diagnose(opened: OpenedModel): readonly Diagnostic[] {
	const withFile = new Set(
		opened.model.assets
			.filter((asset) => opened.files.has(asset.file))
			.map((asset) => asset.id),
	);
	return opened.model.diagnostics((id) => withFile.has(id));
}

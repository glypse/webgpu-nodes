import { mkdir, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";

import { type Diagnostic, GraphModel, type GroupDefinition, groupsFile } from "$core";

import { groupsBundle } from "../bundle";
import { diagnose, type OpenedModel, openModel } from "./project";
import { findRenderer, RENDERER_MISSING, renderProject } from "./render";
import { isSource, loadSources, type SourceError } from "./sources";

/** Exit codes: 1 when a file has errors, 2 when the command can't run. */
export const EXIT_ERRORS = 1;
export const EXIT_USAGE = 2;

/** What a command prints, and the exit code it returns. */
export type Outcome = { readonly stdout?: string; readonly stderr?: string; readonly code: number };

function succeed(stdout: string): Outcome {
	return { stdout, code: 0 };
}

function fail(lines: readonly string[], code = EXIT_ERRORS): Outcome {
	return { stderr: `${lines.join("\n")}\n`, code };
}

/** A diagnostic as the CLI reports it, with the file it is about. */
export type Reported = Diagnostic & { readonly source: string };

/** `file:line: message`, or `file: message` when the line isn't known. */
export function formatSourceError(error: SourceError): string {
	const location = error.line === undefined ? error.file : `${error.file}:${String(error.line)}`;
	return `${location}: ${error.message}`;
}

/** Loads the source files and reports a group that two files both define. */
async function buildSources(files: readonly string[]): Promise<{
	readonly definitions: readonly GroupDefinition[];
	readonly errors: readonly SourceError[];
}> {
	const { groups, errors } = await loadSources(files);
	const definedIn = new Map<string, string>();
	const duplicates: SourceError[] = [];
	for (const { file, definition } of groups) {
		const earlier = definedIn.get(definition.id);
		if (earlier !== undefined && earlier !== file) {
			duplicates.push({
				file,
				message: `group "${definition.id}" is also defined in ${earlier}`,
			});
		}
		definedIn.set(definition.id, file);
	}
	return {
		definitions: groups.map((group) => group.definition),
		errors: [...errors, ...duplicates],
	};
}

/** `wgn groups build <files…> -o <out.groups>`: the groups the files export, as one bundle. */
export async function groupsBuild(files: readonly string[], out: string): Promise<Outcome> {
	if (files.length === 0) return fail(["wgn groups build needs at least one file."], EXIT_USAGE);
	const { definitions, errors } = await buildSources(files);
	if (errors.length > 0) return fail(errors.map(formatSourceError));
	if (definitions.length === 0) {
		return fail([
			"No groups: export a defineGroup result, as the default export or as a named export.",
		]);
	}
	await mkdir(dirname(resolve(out)), { recursive: true });
	await writeFile(out, groupsBundle(definitions));
	const names = definitions.map((definition) => definition.id).join(", ");
	return succeed(`Wrote ${String(definitions.length)} group(s) (${names}) to ${out}\n`);
}

/**
 * `wgn check <files…|project|.wgnodes|.groups>`: the problems of each input. Source
 * files are built into groups first, and those groups are checked as an imported
 * bundle would be.
 */
export async function check(inputs: readonly string[], json: boolean): Promise<Outcome> {
	if (inputs.length === 0) return fail(["wgn check needs a file to check."], EXIT_USAGE);
	const reported: Reported[] = [];
	const sources = inputs.filter(isSource);
	const others = inputs.filter((input) => !isSource(input));

	if (sources.length > 0) {
		const { definitions, errors } = await buildSources(sources);
		for (const error of errors) {
			reported.push(problem(error.file, error.line, "build", error.message));
		}
		if (errors.length === 0 && definitions.length > 0) {
			const model = new GraphModel();
			const imported = model.apply({
				kind: "importGroups",
				args: { files: [groupsFile(definitions)] },
			}) as { ok: boolean; error?: unknown };
			if (imported.ok) {
				for (const d of diagnose({ model, files: new Map() })) {
					reported.push({ ...d, source: sources.join(", ") });
				}
			} else {
				reported.push(
					problem(
						sources.join(", "),
						undefined,
						"import",
						JSON.stringify(imported.error),
					),
				);
			}
			for (const definition of definitions) {
				for (const d of definition.diagnostics)
					reported.push({ ...d, source: definition.id });
			}
		}
	}

	for (const input of others) {
		try {
			const opened: OpenedModel = await openModel(input);
			for (const d of diagnose(opened)) reported.push({ ...d, source: input });
		} catch (error) {
			reported.push(problem(input, undefined, "open", errorMessage(error)));
		}
	}

	const code = reported.some((d) => d.severity === "error") ? EXIT_ERRORS : 0;
	if (json) return { stdout: `${JSON.stringify(reported, null, "\t")}\n`, code };
	if (reported.length === 0) return { stdout: "No problems.\n", code };
	return { stdout: `${reported.map(formatDiagnostic).join("\n")}\n`, code };
}

/** A problem the core didn't report: a file that doesn't build or open. */
function problem(
	source: string,
	line: number | undefined,
	code: string,
	message: string,
): Reported {
	return {
		source: line === undefined ? source : `${source}:${String(line)}`,
		severity: "error",
		code,
		message,
		path: [],
	};
}

/** `file: severity code: message`, with the node, edge or socket it is about. */
export function formatDiagnostic(d: Reported): string {
	const where = [
		d.nodeId === undefined ? undefined : `node ${d.nodeId}`,
		d.edgeId === undefined ? undefined : `edge ${d.edgeId}`,
		d.socket === undefined ? undefined : `socket ${d.socket}`,
	].filter((part): part is string => part !== undefined);
	const at = where.length > 0 ? ` [${where.join(", ")}]` : "";
	const path = d.path.length > 0 ? ` (${d.path.join(" > ")})` : "";
	return `${d.source}: ${d.severity} ${d.code}: ${d.message}${at}${path}`;
}

/**
 * The core writes its builder import from its own package, `$core`; a script
 * built with this CLI imports the public package, so the import is renamed.
 */
export function publicImport(source: string): string {
	return source.replace(/^(import \{[^}]*\} from )"\$core";/m, '$1"@webgpu-nodes/groups";');
}

/** `wgn groups ts <ref> [-p project]`: the TypeScript that defines a group of a project, or of the standard library. */
export async function groupAsTs(ref: string, project: string | undefined): Promise<Outcome> {
	try {
		const model = project === undefined ? new GraphModel() : (await openModel(project)).model;
		return succeed(`${publicImport(model.groupAsTypeScript(ref))}\n`);
	} catch (error) {
		return fail([errorMessage(error)]);
	}
}

/** `wgn render <project> -o out.png`: one frame, drawn by the native renderer. */
export async function render(options: {
	readonly project: string;
	readonly out: string;
	readonly width: number;
	readonly height: number;
	readonly time: number;
}): Promise<Outcome> {
	if (!/\.(?:wgnodes|json)$/.test(options.project)) {
		return fail(
			[`${options.project} isn't a project: pass a .wgnodes bundle or a project JSON file.`],
			EXIT_USAGE,
		);
	}
	const server = findRenderer();
	if (server === undefined) return fail([RENDERER_MISSING], EXIT_USAGE);
	try {
		const summary = await renderProject(server, {
			project: resolve(options.project),
			out: resolve(options.out),
			width: options.width,
			height: options.height,
			time: options.time,
		});
		return succeed(`${summary}\nWrote ${options.out}\n`);
	} catch (error) {
		return fail([errorMessage(error)]);
	}
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

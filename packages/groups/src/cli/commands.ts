import { mkdir, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";

import { type Diagnostic, GraphModel } from "$core";

import { groupsBundle, groupsFile } from "../bundle";
import { diagnose, openModel } from "./project";
import { findRenderer, RENDERER_MISSING, renderProject } from "./render";
import { isSource, loadSources, locationOf, type SourceDiagnostic } from "./sources";

/** Exit codes: 1 when a file has errors, 2 when the command can't run. */
export const EXIT_ERRORS = 1;
export const EXIT_USAGE = 2;

/** What a command prints, and the exit code it returns. */
export type Outcome = { readonly stdout?: string; readonly stderr?: string; readonly code: number };

function succeed(stdout: string, stderr?: string): Outcome {
	return { stdout, ...(stderr === undefined ? {} : { stderr }), code: 0 };
}

function fail(lines: readonly string[], code = EXIT_ERRORS): Outcome {
	return { stderr: `${lines.join("\n")}\n`, code };
}

/** A problem as the CLI reports it: a core diagnostic, or a source file's error or note. */
export type Reported = Diagnostic & { readonly source: string };

/** `file:line:column code: message`, the form a group text error takes. */
export function formatSourceError(error: SourceDiagnostic): string {
	return `${locationOf(error)} ${error.code}: ${error.message}`;
}

/** `file:line:column warning: message`: a note on an accepted spelling. */
export function formatSourceNote(note: SourceDiagnostic): string {
	return `${locationOf(note)} warning: ${note.message}`;
}

/** `wgn groups build <files…> -o <out.wggroups>`: the groups the files define, as one bundle. */
export async function groupsBuild(files: readonly string[], out: string): Promise<Outcome> {
	if (files.length === 0) return fail(["wgn groups build needs at least one file."], EXIT_USAGE);
	const { entries, notes, errors } = await loadSources(files);
	const warnings = notes.map(formatSourceNote).join("\n");
	const stderr = warnings === "" ? undefined : `${warnings}\n`;
	if (errors.length > 0) return fail(errors.map(formatSourceError));
	if (entries.length === 0) {
		return fail(['No groups: a group text file defines one with `group <id> "Label" { … }`.']);
	}
	await mkdir(dirname(resolve(out)), { recursive: true });
	await writeFile(out, groupsBundle(entries));
	const names = entries.map((entry) => entry.id.split("@")[0]).join(", ");
	return succeed(`Wrote ${String(entries.length)} group(s) (${names}) to ${out}\n`, stderr);
}

/**
 * `wgn check <files…|project|.wgnodes|.wggroups>`: the problems of each input. Group
 * text files are built into groups first, and those groups are checked as an
 * imported bundle would be.
 */
export async function check(inputs: readonly string[], json: boolean): Promise<Outcome> {
	if (inputs.length === 0) return fail(["wgn check needs a file to check."], EXIT_USAGE);
	const reported: Reported[] = [];
	const sources = inputs.filter(isSource);
	const others = inputs.filter((input) => !isSource(input));

	if (sources.length > 0) {
		const { entries, notes, errors } = await loadSources(sources);
		for (const error of errors) reported.push(sourceProblem(error, "error"));
		for (const note of notes) reported.push(sourceProblem(note, "warning"));
		if (errors.length === 0 && entries.length > 0) {
			const model = new GraphModel();
			const imported = model.apply({
				kind: "importGroups",
				args: { files: [groupsFile(entries)] },
			}) as { ok: boolean; error?: unknown };
			if (imported.ok) {
				for (const d of diagnose({ model, files: new Map() })) {
					reported.push({ ...d, source: sources.join(", ") });
				}
			} else {
				reported.push(
					problem(sources.join(", "), "import", JSON.stringify(imported.error)),
				);
			}
		}
	}

	for (const input of others) {
		try {
			const opened = await openModel(input);
			for (const d of diagnose(opened)) reported.push({ ...d, source: input });
		} catch (error) {
			reported.push(problem(input, "open", errorMessage(error)));
		}
	}

	const code = reported.some((d) => d.severity === "error") ? EXIT_ERRORS : 0;
	if (json) return { stdout: `${JSON.stringify(reported, null, "\t")}\n`, code };
	if (reported.length === 0) return { stdout: "No problems.\n", code };
	return { stdout: `${reported.map(formatDiagnostic).join("\n")}\n`, code };
}

/** A group text error or note, as a problem the check reports. */
function sourceProblem(diagnostic: SourceDiagnostic, severity: "error" | "warning"): Reported {
	return {
		source: locationOf(diagnostic),
		severity,
		code: diagnostic.code,
		message: diagnostic.message,
		path: [],
	};
}

/** A problem the core didn't report: a file that doesn't build or open. */
function problem(source: string, code: string, message: string): Reported {
	return { source, severity: "error", code, message, path: [] };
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
 * `wgn groups print <ref> [-p project]`: a group as group text. A standard library
 * group needs no project; a group of a project needs `-p`.
 */
export async function groupsPrint(
	reference: string,
	project: string | undefined,
): Promise<Outcome> {
	try {
		const model = project === undefined ? new GraphModel() : (await openModel(project)).model;
		return succeed(`${model.groupAsText(reference)}\n`);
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

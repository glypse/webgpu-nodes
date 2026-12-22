#!/usr/bin/env node
import { parseArgs } from "node:util";

import { check, EXIT_USAGE, groupsBuild, groupsPrint, type Outcome, render } from "./cli/commands";

const USAGE = `wgn: build, check and render webgpu-nodes groups and projects.

  wgn groups build <files.wgn…> -o <out.wggroups>
                                              build the groups the group text files define; a file may
                                              call the groups of the files before it, in command order
  wgn groups print <ref> [-p <project>]       print a group as group text (a standard library group needs no project)
  wgn check <files.wgn…|project|.wgnodes|.wggroups> [--json]
                                              print each problem; exit 1 when there is an error
  wgn render <project> -o <out.png> [--size WxH] [--time seconds]
                                              draw one frame with webgpu-nodes-mcp (WGN_MCP or PATH)

Exit codes: 0 ok, 1 errors found, 2 bad usage or a missing renderer.
`;

/** Runs a parse, or reports its usage error and returns `undefined`. */
function attempt<T>(parse: () => T): T | undefined {
	try {
		return parse();
	} catch (error) {
		process.stderr.write(
			`${error instanceof Error ? error.message : String(error)}\n\n${USAGE}`,
		);
		process.exitCode = EXIT_USAGE;
		return undefined;
	}
}

/** A `WxH` size in pixels, or `undefined` when it isn't one. */
export function parseSize(text: string): { width: number; height: number } | undefined {
	const match = /^(\d+)x(\d+)$/.exec(text);
	if (!match) return undefined;
	const width = Number(match[1]);
	const height = Number(match[2]);
	if (width < 1 || height < 1 || width > 4096 || height > 4096) return undefined;
	return { width, height };
}

async function run(argv: readonly string[]): Promise<Outcome> {
	const [command, sub, ...rest] = argv;
	if (command === "groups" && sub === "build") {
		const args = attempt(() =>
			parseArgs({
				args: rest,
				options: { out: { type: "string", short: "o" } },
				allowPositionals: true,
			}),
		);
		if (!args) return { code: EXIT_USAGE };
		if (args.values.out === undefined) {
			return {
				stderr: `wgn groups build needs -o <out.wggroups>.\n\n${USAGE}`,
				code: EXIT_USAGE,
			};
		}
		return groupsBuild(args.positionals, args.values.out);
	}
	if (command === "groups" && sub === "print") {
		const args = attempt(() =>
			parseArgs({
				args: rest,
				options: { project: { type: "string", short: "p" } },
				allowPositionals: true,
			}),
		);
		if (!args) return { code: EXIT_USAGE };
		const [ref] = args.positionals;
		if (ref === undefined || args.positionals.length > 1) {
			return {
				stderr: `wgn groups print takes one group reference.\n\n${USAGE}`,
				code: EXIT_USAGE,
			};
		}
		return groupsPrint(ref, args.values.project);
	}
	if (command === "check") {
		const args = attempt(() =>
			parseArgs({
				args: sub === undefined ? [] : [sub, ...rest],
				options: { json: { type: "boolean" } },
				allowPositionals: true,
			}),
		);
		if (!args) return { code: EXIT_USAGE };
		return check(args.positionals, args.values.json ?? false);
	}
	if (command === "render") {
		const args = attempt(() =>
			parseArgs({
				args: sub === undefined ? [] : [sub, ...rest],
				options: {
					out: { type: "string", short: "o" },
					size: { type: "string", default: "640x360" },
					time: { type: "string", default: "0" },
				},
				allowPositionals: true,
			}),
		);
		if (!args) return { code: EXIT_USAGE };
		const [project] = args.positionals;
		const size = parseSize(args.values.size);
		const time = Number(args.values.time);
		if (project === undefined || args.values.out === undefined) {
			return {
				stderr: `wgn render needs a project and -o <out.png>.\n\n${USAGE}`,
				code: EXIT_USAGE,
			};
		}
		if (size === undefined) {
			return { stderr: `--size must be WxH in pixels, 1 to 4096 each.\n`, code: EXIT_USAGE };
		}
		if (!Number.isFinite(time))
			return { stderr: `--time must be a number of seconds.\n`, code: EXIT_USAGE };
		return render({ project, out: args.values.out, time, ...size });
	}
	if (command === undefined || command === "--help") return { stdout: USAGE, code: 0 };
	return { stderr: USAGE, code: EXIT_USAGE };
}

const outcome = await run(process.argv.slice(2));
if (outcome.stdout) process.stdout.write(outcome.stdout);
if (outcome.stderr) process.stderr.write(outcome.stderr);
process.exitCode = outcome.code;

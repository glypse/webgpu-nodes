import * as codeTools from "$core/code-tools";
import {
	createSystem,
	createVirtualTypeScriptEnvironment,
	type VirtualTypeScriptEnvironment,
} from "@typescript/vfs";
import { createWorker } from "@valtown/codemirror-ts/worker";
import ts from "typescript";

import { GROUPS_PACKAGE_PATH } from "./protocol";

/** What the checker's file system starts with: the ES libraries and the facade's declarations. */
export type CheckerSources = {
	/** Library declarations by file name, such as `lib.es2024.d.ts`. */
	libs: Readonly<Record<string, string>>;
	/** The declarations of `@webgpu-nodes/groups`. */
	groups: string;
};

const COMPILER_OPTIONS: ts.CompilerOptions = {
	target: ts.ScriptTarget.ES2024,
	module: ts.ModuleKind.ESNext,
	moduleResolution: ts.ModuleResolutionKind.Bundler,
	// The ES libraries only: the pane has no DOM, so `lib` names them, not `dom`.
	lib: ["es2024"],
	types: [],
	strict: true,
	noEmit: true,
	skipLibCheck: true,
	isolatedModules: true,
};

/**
 * The checker's in-memory file system: the ES libraries at the root, where the
 * compiler looks for them, and the facade as the `@webgpu-nodes/groups` package.
 */
export function checkerFiles(sources: CheckerSources): Map<string, string> {
	const files = new Map<string, string>();
	for (const [name, text] of Object.entries(sources.libs)) files.set(`/${name}`, text);
	files.set(`${GROUPS_PACKAGE_PATH}/index.d.ts`, sources.groups);
	files.set(
		`${GROUPS_PACKAGE_PATH}/package.json`,
		JSON.stringify({ name: "@webgpu-nodes/groups", types: "index.d.ts" }),
	);
	return files;
}

/** The checker's environment over `sources`: the TypeScript language service on the files above. */
export function createCheckerEnv(sources: CheckerSources): VirtualTypeScriptEnvironment {
	return createVirtualTypeScriptEnvironment(
		createSystem(checkerFiles(sources)),
		[],
		ts,
		COMPILER_OPTIONS,
	);
}

/**
 * The checker as a worker exposes it: `@valtown/codemirror-ts`' worker shape, and the
 * Oxc tools (stripping, lint and format) the pane runs on the script.
 */
export type CheckerWorker = ReturnType<typeof createWorker> & {
	strip(source: string): Promise<codeTools.StripResult>;
	lint(source: string): Promise<codeTools.LintDiagnostic[]>;
	format(source: string): Promise<codeTools.FormatResult>;
};

/** The checker, over `sources`, for `Comlink.expose`. Call `initialize` before use. */
export function createCheckerWorker(sources: CheckerSources): CheckerWorker {
	const worker = createWorker(() => createCheckerEnv(sources));
	return {
		...worker,
		strip: codeTools.strip,
		lint: codeTools.lint,
		format: codeTools.format,
	};
}

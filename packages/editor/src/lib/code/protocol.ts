/**
 * The type checker's worker, the seam the code pane talks through. It runs in its
 * own worker, so its engine (the TypeScript language service today) can change
 * without touching the pane. The checker's methods are the ones `@valtown/codemirror-ts`
 * calls (`updateFile`, `getLints`, `getAutocompletion`, `getHover`, `getEnv`): they
 * are the check, complete and hover of the pane. `strip` is the one addition.
 */

/** A script with its types removed, and the source map from its lines to the original's. */
export type Stripped = {
	code: string;
	/** A version 3 source map, as JSON. */
	map: string;
};

/** Where the pane's script is kept in the checker's file system. */
export const SCRIPT_PATH = "/main.ts";

/** Where the facade's declarations sit, so `@webgpu-nodes/groups` resolves to them. */
export const GROUPS_PACKAGE_PATH = "/node_modules/@webgpu-nodes/groups";

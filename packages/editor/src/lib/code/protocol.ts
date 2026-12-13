/**
 * The type checker's worker, the seam the code pane talks through. It runs in its
 * own worker, so its engine (the TypeScript language service today) can change
 * without touching the pane. The checker's methods are the ones `@valtown/codemirror-ts`
 * calls (`updateFile`, `getLints`, `getAutocompletion`, `getHover`, `getEnv`): they
 * are the check, complete and hover of the pane. `strip` is the one addition.
 */

/** Where the pane's script is kept in the checker's file system. */
export const SCRIPT_PATH = "/main.ts";

/** Where the facade's declarations sit, so `@webgpu-nodes/groups` resolves to them. */
export const GROUPS_PACKAGE_PATH = "/node_modules/@webgpu-nodes/groups";

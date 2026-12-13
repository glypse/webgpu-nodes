import type { CoreBindings } from "../wasm/init";

/**
 * What the facade calls on the builder: the group builder class and the standard
 * library listing. In the editor and Bun this is the WebAssembly core; the MCP
 * server's script host registers a native class with the same methods and
 * arguments, backed by the same Rust builder.
 */
export type GroupsBackend = Pick<CoreBindings, "GroupBuilderHandle" | "standardLibrary">;

let backend: GroupsBackend | undefined;

/** Sets the builder the facade drives. `index.ts` sets the WebAssembly core. */
export function setGroupsBackend(next: GroupsBackend): void {
	backend = next;
}

/** The builder the facade drives. */
export function groupsBackend(): GroupsBackend {
	if (!backend) throw new Error("The group builder isn't set up: no backend was given.");
	return backend;
}

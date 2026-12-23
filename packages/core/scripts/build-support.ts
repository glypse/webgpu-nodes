/** What the build scripts share: running a tool that has to succeed, and stopping with a message. */
import { readdirSync, statSync } from "node:fs";
import { join } from "node:path";

/** Stops the script with `message` on stderr. */
export function fail(message: string): never {
	console.error(message);
	process.exit(1);
}

/** `CARGO_TARGET_DIR` when it is set to a non-empty path, else `fallback`. */
export function cargoTargetDir(fallback: string): string {
	const given = process.env.CARGO_TARGET_DIR ?? "";
	return given === "" ? fallback : given;
}

/** Runs `command` in `cwd` with its output shown, and stops the script if it fails. */
export async function run(
	command: readonly string[],
	cwd: string,
	env: Record<string, string> = {},
): Promise<void> {
	const child = Bun.spawn([...command], {
		cwd,
		env: { ...process.env, ...env },
		stdout: "inherit",
		stderr: "inherit",
	});
	const code = await child.exited;
	if (code !== 0) fail(`${command.join(" ")} failed (exit ${String(code)})`);
}

/** The files in `dir` ending in `extension` with their sizes, as `ls -l` listed them. */
export function listFiles(dir: string, extension = ""): void {
	for (const name of readdirSync(dir)
		.filter((file) => file.endsWith(extension))
		.sort()) {
		const path = join(dir, name);
		console.log(`${String(statSync(path).size).padStart(10)} ${path}`);
	}
}

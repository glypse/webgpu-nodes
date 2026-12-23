/** What the build scripts share: running a tool that has to succeed, and stopping with a message. */
import { readdirSync, statSync } from "node:fs";
import { homedir } from "node:os";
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

/**
 * The environment of a cargo build whose output ships: panic messages name source files, and
 * without this they hold the builder's home folder, which also makes sizes differ by machine.
 */
export function shippedBuildEnv(targetDir: string): Record<string, string> {
	const rustc = (...args: string[]) =>
		Bun.spawnSync(["rustc", ...args], { cwd: join(import.meta.dir, "..") })
			.stdout.toString()
			.trim();
	const cargoHome = process.env.CARGO_HOME ?? join(homedir(), ".cargo");
	const commit = /^commit-hash: (.+)$/m.exec(rustc("-vV"))?.[1] ?? "";
	const remapped: [from: string, to: string][] = [
		[join(cargoHome, "registry/src"), "/registry"],
		// What the precompiled standard library calls itself.
		[join(rustc("--print", "sysroot"), "lib/rustlib/src/rust"), `/rustc/${commit}`],
	];
	return {
		CARGO_TARGET_DIR: targetDir,
		// Its separator allows spaces in paths, unlike RUSTFLAGS.
		CARGO_ENCODED_RUSTFLAGS: remapped
			.map(([from, to]) => `--remap-path-prefix=${from}=${to}`)
			.join("\x1f"),
	};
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

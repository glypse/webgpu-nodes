// The OS version a GPU pass depends on, for Nx's `runtime` inputs. The Rust tests
// build the same text in player-wgpu's gpu_passes: `uname -srv` on macOS and Linux, `ver` on Windows.
export function osVersion(): string {
	const command = process.platform === "win32" ? ["cmd", "/c", "ver"] : ["uname", "-srv"];
	const run = Bun.spawnSync(command, { stdout: "pipe", stderr: "ignore" });
	if (run.exitCode !== 0) process.exit(run.exitCode ?? 1);
	return run.stdout.toString().trim();
}

console.log(osVersion());

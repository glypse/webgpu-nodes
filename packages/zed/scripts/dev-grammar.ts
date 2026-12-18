/**
 * Gives a dev install the working tree's grammar, so it needs no pushed commit. Zed
 * fetches the manifest's `rev` into `grammars/<name>`, but then builds whatever that
 * name checks out there: a local branch called `rev` wins over the fetched one.
 */
import { cp, mkdir, rm } from "node:fs/promises";
import { join } from "node:path";

const root = import.meta.dir.replace(/\/scripts$/, "");

const manifest = Bun.TOML.parse(await Bun.file(join(root, "extension.toml")).text()) as {
	grammars: Record<string, { repository: string; path: string; rev: string }>;
};

async function git(cwd: string, ...args: string[]): Promise<void> {
	const run = Bun.spawn(["git", ...args], { cwd, stdout: "ignore", stderr: "pipe" });
	const [stderr, code] = await Promise.all([new Response(run.stderr).text(), run.exited]);
	if (code !== 0) throw new Error(`git ${args.join(" ")} failed (${String(code)}):\n${stderr}`);
}

for (const [name, { repository, path, rev }] of Object.entries(manifest.grammars)) {
	const checkout = join(root, "grammars", name);
	await rm(checkout, { recursive: true, force: true });
	await mkdir(checkout, { recursive: true });
	await cp(join(root, "grammar", "src"), join(checkout, path, "src"), { recursive: true });

	await git(checkout, "init", "--initial-branch", rev);
	// Zed refuses a checkout whose origin isn't the manifest's repository.
	await git(checkout, "remote", "add", "origin", repository);
	await git(checkout, "add", "--all", "--force");
	await git(
		checkout,
		...["-c", "user.name=dev", "-c", "user.email=dev@localhost", "-c", "commit.gpgsign=false"],
		...["commit", "--no-verify", "--message", "The working tree's grammar"],
	);
	console.log(`grammars/${name} holds the working tree's grammar`);
}

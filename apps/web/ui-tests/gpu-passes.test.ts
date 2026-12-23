import { afterAll, describe, expect, test } from "bun:test";
import { mkdtemp, readdir, rm, stat, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { openStore, record, storedKeys, touch } from "./gpu-passes";

const dirs: string[] = [];
async function scratch(): Promise<string> {
	const dir = await mkdtemp(join(tmpdir(), "gpu-passes-"));
	dirs.push(dir);
	return dir;
}
afterAll(async () => {
	await Promise.all(dirs.map((dir) => rm(dir, { recursive: true, force: true })));
});

describe("the pass store", () => {
	test("a recorded pass is stored, and GPU_TESTS_ALL hides it but still records", async () => {
		const dir = await scratch();
		const store = await openStore(false, dir);
		await record(store, ["key"]);
		expect(await storedKeys(store)).toEqual(["key"]);
		const all = await openStore(true, dir);
		expect(await storedKeys(all)).toEqual([]);
		await record(all, ["other"]);
		expect((await readdir(dir)).sort()).toEqual(["key", "other"]);
	});

	test("no temporary file is left behind", async () => {
		const dir = await scratch();
		const store = await openStore(false, dir);
		await record(store, ["key"]);
		expect(await readdir(dir)).toEqual(["key"]);
	});

	test("passes unused for 30 days are removed when the store opens; reuse restarts the age", async () => {
		const dir = await scratch();
		const old = new Date(Date.now() - 31 * 24 * 60 * 60 * 1000);
		const recent = new Date(Date.now() - 24 * 60 * 60 * 1000);
		await writeFile(join(dir, "old"), "");
		await utimes(join(dir, "old"), old, old);
		await writeFile(join(dir, "recent"), "");
		await utimes(join(dir, "recent"), recent, recent);
		const store = await openStore(false, dir);
		expect(await storedKeys(store)).toEqual(["recent"]);
		await touch(store, ["recent"]);
		expect((await stat(join(dir, "recent"))).mtimeMs).toBeGreaterThan(recent.getTime());
	});
});

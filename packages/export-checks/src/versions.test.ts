import { describe, expect, it, test } from "bun:test";
import { join } from "node:path";

import { exportFrameworks } from "$core";

import { installedVersion, packageDir } from "./versions";

const HERE = import.meta.dir;

describe("the tested versions are the installed ones", () => {
	for (const framework of exportFrameworks()) {
		describe(framework.label, () => {
			for (const tested of framework.tested) {
				const at = tested.lastIndexOf(" ");
				const name = tested.slice(0, at);
				const version = tested.slice(at + 1);
				test(tested, () => {
					expect(installedVersion(name, HERE)).toBe(version);
				});
			}
		});
	}
});

describe("the Angular compiler uses this package's TypeScript", () => {
	it("resolves typescript from @angular/compiler-cli to the 6.0 line", () => {
		const cli = packageDir("@angular/compiler-cli", HERE);
		const fromCli = installedVersion("typescript", join(cli, "x"));
		expect(fromCli).toMatch(/^6\.0\.\d+$/);
		expect(packageDir("typescript", join(cli, "x"))).toBe(packageDir("typescript", HERE));
	});
});

import { describe, expect, test } from "bun:test";

import { featureFixtures, fixtureFiles } from "./feature-fixtures";

describe("feature fixtures", () => {
	test("the committed files are what the script writes", async () => {
		for (const fixture of featureFixtures) {
			for (const { path, text } of await fixtureFiles(fixture)) {
				expect(await Bun.file(path).text(), path).toBe(text);
			}
		}
	});
});

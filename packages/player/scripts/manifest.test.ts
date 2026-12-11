import { describe, expect, it } from "bun:test";

import { type Metafile, splitOutputs } from "./manifest";

const MB = "../node_modules/.bun/mediabunny/node_modules/mediabunny/dist/x.js";

describe("splitOutputs", () => {
	it("puts chunks only dynamic imports reach in video, and shared chunks in files", () => {
		const metafile: Metafile = {
			outputs: {
				"./element.js": {
					imports: [
						{ path: "./shared.js", kind: "import-statement" },
						{ path: "./video.js", kind: "dynamic-import" },
					],
					inputs: { "src/element.ts": {} },
				},
				"./shared.js": { imports: [], inputs: { "src/a.ts": {} } },
				"./video.js": {
					imports: [{ path: "./shared.js", kind: "import-statement" }],
					inputs: { [MB]: {} },
				},
			},
		};
		expect(splitOutputs(metafile, "./element.js")).toEqual({
			files: ["element.js", "shared.js"],
			video: ["video.js"],
		});
	});

	it("throws when mediabunny is statically needed", () => {
		const metafile: Metafile = {
			outputs: {
				"./element.js": {
					imports: [{ path: "./video.js", kind: "import-statement" }],
					inputs: {},
				},
				"./video.js": { imports: [], inputs: { [MB]: {} } },
			},
		};
		expect(() => splitOutputs(metafile, "./element.js")).toThrow("mediabunny is needed");
	});
});

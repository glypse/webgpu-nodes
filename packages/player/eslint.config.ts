import { defineConfig, includeIgnoreFile } from "eslint/config";
import globals from "globals";

import rootConfig from "../../eslint.config";

const gitignorePath = new URL("./.gitignore", import.meta.url).pathname;

export default defineConfig(includeIgnoreFile(gitignorePath), ...rootConfig, {
	languageOptions: {
		globals: { ...globals.browser },
	},
	rules: {
		"no-undef": "off",
		// An export loads this package without the core's WASM: only types come from `$core`.
		"no-restricted-imports": [
			"error",
			{
				patterns: [
					{
						group: ["$core", "$core/*"],
						allowTypeImports: true,
						message: "$player may only import types from $core.",
					},
				],
			},
		],
	},
});

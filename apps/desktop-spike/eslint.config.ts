import { defineConfig, globalIgnores, includeIgnoreFile } from "eslint/config";

import rootConfig from "../../eslint.config";

const gitignorePath = new URL("./.gitignore", import.meta.url).pathname;

export default defineConfig(
	includeIgnoreFile(gitignorePath),
	globalIgnores(["src-tauri"]),
	...rootConfig,
	// TypeScript reports undefined names itself.
	{ rules: { "no-undef": "off" } },
);

import { defineConfig, includeIgnoreFile } from "eslint/config";
import globals from "globals";

import rootConfig from "../../eslint.config";

const gitignorePath = new URL("./.gitignore", import.meta.url).pathname;

export default defineConfig(
	includeIgnoreFile(gitignorePath),
	...rootConfig,
	{
		languageOptions: {
			globals: { ...globals.node },
		},
	},
	{
		// The fixtures are the package's own examples: they import it by name, as a user's file does.
		files: ["test/fixtures/**/*.ts"],
		rules: { "@nx/enforce-module-boundaries": "off" },
	},
);

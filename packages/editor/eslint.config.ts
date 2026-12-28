import { readFileSync } from "node:fs";

import { defineConfig, includeIgnoreFile } from "eslint/config";
import globals from "globals";
import ts from "typescript-eslint";

import rootConfig, { focusedTests } from "../../eslint.config";
import svelteConfig from "./svelte.config";

// Read from the generated union, so the rule follows the commands the core accepts. The camera
// and the active area are view state that GraphView sets, so they aren't edits to route via apply().
const COMMAND_KINDS = [
	...readFileSync(new URL("../core/src/generated/Command.ts", import.meta.url), "utf8").matchAll(
		/kind: "(\w+)"/g,
	),
]
	.map((match) => match[1])
	.filter((kind) => kind !== "setViewport" && kind !== "setActiveArea");

const appGitignorePath = new URL("./.gitignore", import.meta.url).pathname;

export default defineConfig(
	includeIgnoreFile(appGitignorePath),
	...rootConfig,
	{
		languageOptions: {
			globals: { ...globals.browser, ...globals.node },
		},
		rules: {
			"no-undef": "off",
			"no-restricted-syntax": [
				"error",
				...focusedTests,
				{
					selector: `CallExpression[callee.type="MemberExpression"][callee.object.name!="view"][callee.property.name=/^(${COMMAND_KINDS.join("|")})$/]`,
					// GraphView's navigation wrappers activate the area, then edit through apply().
					message: "Edit the model through apply()",
				},
			],
		},
	},
	{
		files: ["**/*.svelte", "**/*.svelte.ts", "**/*.svelte.js"],
		languageOptions: {
			parserOptions: {
				parser: ts.parser,
				svelteFeatures: {
					experimentalGenerics: false,
				},
				svelteConfig,
			},
		},
	},
);

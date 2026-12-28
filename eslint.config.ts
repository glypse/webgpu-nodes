import js from "@eslint/js";
import nx from "@nx/eslint-plugin";
import svelte from "eslint-plugin-svelte";
import { defineConfig, includeIgnoreFile } from "eslint/config";
import ts from "typescript-eslint";

const gitignorePath = new URL("./.gitignore", import.meta.url).pathname;

/**
 * `no-restricted-syntax` entries for a focused test, which silently skips every other test of its
 * file. A config that sets its own `no-restricted-syntax` includes them.
 */
export const focusedTests = [
	{
		selector:
			"CallExpression[callee.type='MemberExpression'][callee.property.name='only'][callee.object.name=/^(test|it|describe)$/]",
		message: "Remove `.only`: it skips every other test of the file.",
	},
	{
		selector:
			"CallExpression[callee.type='MemberExpression'][callee.property.name='only'][callee.object.type='MemberExpression'][callee.object.property.name=/^(concurrent|serial)$/]",
		message: "Remove `.only`: it skips every other test of the file.",
	},
];

export default defineConfig(
	includeIgnoreFile(gitignorePath),
	js.configs.recommended,
	...nx.configs["flat/base"],
	...ts.configs.strictTypeChecked,
	...ts.configs.stylisticTypeChecked,

	...svelte.configs.recommended,
	{
		files: [
			"**/*.ts",
			"**/*.tsx",
			"**/*.cts",
			"**/*.mts",
			"**/*.js",
			"**/*.jsx",
			"**/*.cjs",
			"**/*.mjs",
			"**/*.svelte",
			"**/*.svelte.ts",
			"**/*.svelte.js",
		],
		languageOptions: {
			parserOptions: {
				projectService: true,
				// The same for every file: typescript-eslint reloads the whole project each time
				// consecutive files differ, which made linting quadratic in the file count.
				extraFileExtensions: [".svelte"],
			},
		},
		rules: {
			"@nx/enforce-module-boundaries": [
				"error",
				{
					enforceBuildableLibDependency: true,
					allow: [
						// Allow importing eslint config files, with or without file extension
						"^.*/eslint(\\.base)?\\.config(\\.[cm]?[jt]s)?$",
					],
					depConstraints: [
						{
							sourceTag: "*",
							onlyDependOnLibsWithTags: ["*"],
						},
					],
				},
			],
			"no-restricted-syntax": ["error", ...focusedTests],
			"@typescript-eslint/consistent-type-definitions": ["error", "type"],
			"@typescript-eslint/consistent-type-imports": [
				"error",
				{ fixStyle: "inline-type-imports" },
			],
		},
	},
	{
		files: ["**/*.svelte"],
		rules: {
			"@typescript-eslint/no-confusing-void-expression": "off",
		},
	},
);

import { accessSync, constants, writeFileSync } from "node:fs";
import { delimiter, join } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { CallToolResultSchema } from "@modelcontextprotocol/sdk/types.js";

/** The binary's name on PATH, and on Windows. */
const SERVER = process.platform === "win32" ? "webgpu-nodes-mcp.exe" : "webgpu-nodes-mcp";

/**
 * The MCP server that renders: `WGN_MCP` when set (it must exist), else the
 * first `webgpu-nodes-mcp` on PATH. `undefined` when there is none.
 */
export function findRenderer(env: NodeJS.ProcessEnv = process.env): string | undefined {
	if (env.WGN_MCP) return isRunnable(env.WGN_MCP) ? env.WGN_MCP : undefined;
	for (const folder of (env.PATH ?? "").split(delimiter)) {
		if (folder === "") continue;
		const candidate = join(folder, SERVER);
		if (isRunnable(candidate)) return candidate;
	}
	return undefined;
}

function isRunnable(path: string): boolean {
	try {
		accessSync(path, constants.X_OK);
		return true;
	} catch {
		return false;
	}
}

export const RENDERER_MISSING = [
	"wgn render needs webgpu-nodes-mcp, the native renderer, and couldn't find it.",
	"Build it from a checkout of webgpu-nodes:",
	"  CARGO_TARGET_DIR=<dir> cargo build --release -p mcp-server   (in packages/core)",
	"then either put <dir>/release on PATH or set WGN_MCP=<dir>/release/webgpu-nodes-mcp.",
	"Prebuilt binaries aren't packaged yet.",
].join("\n");

/** A frame's options: the project, the time on its clock, and the size in pixels. */
export type RenderOptions = {
	readonly project: string;
	readonly time: number;
	readonly width: number;
	readonly height: number;
	readonly out: string;
};

/**
 * Renders one frame of a project through the MCP server: `project_open`, then
 * `render`. Writes the PNG to `out`. Throws with the server's message on failure.
 */
export async function renderProject(server: string, options: RenderOptions): Promise<string> {
	const transport = new StdioClientTransport({
		command: server,
		// A one-shot render: no live bridge (and no pairing code on stderr).
		args: ["--live-port", "0"],
	});
	const client = new Client({ name: "wgn", version: "0.1.0" });
	await client.connect(transport);
	try {
		const opened = CallToolResultSchema.parse(
			await client.callTool({ name: "project_open", arguments: { path: options.project } }),
		);
		if (opened.isError) throw new Error(textOf(opened.content));
		const rendered = CallToolResultSchema.parse(
			await client.callTool({
				name: "render",
				arguments: { time: options.time, width: options.width, height: options.height },
			}),
		);
		if (rendered.isError) throw new Error(textOf(rendered.content));
		const image = rendered.content.find((block) => block.type === "image");
		if (image?.type !== "image") throw new Error("The renderer returned no image.");
		writeFileSync(options.out, Buffer.from(image.data, "base64"));
		return textOf(rendered.content);
	} finally {
		await client.close();
	}
}

/** The text blocks of a tool's answer, one per line. */
function textOf(content: readonly { readonly type: string }[]): string {
	return content
		.flatMap((block) =>
			block.type === "text" && "text" in block && typeof block.text === "string"
				? [block.text]
				: [],
		)
		.join("\n");
}

import { expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { buildInline } from "./build-inline";

/**
 * Strings only mediabunny's own code holds, which survive minification: its package name and its
 * container formats. The player's calls into it (`ALL_FORMATS`, `VideoSampleSink`) are in the
 * entry, so they can't be markers.
 */
const MEDIABUNNY_MARKERS = ["mediabunny", "Matroska", "isobmff", "ftyp"];

test("the inline build splits mediabunny into a video-only chunk", async () => {
	const out = await mkdtemp(join(tmpdir(), "player-inline-"));
	try {
		const manifest = await buildInline(out);
		expect(manifest.format).toBe(1);
		expect(manifest.entry).toBe("js/element.js");
		expect(manifest.video.length).toBeGreaterThan(0);

		for (const file of [manifest.entry, ...manifest.files, ...manifest.video]) {
			expect(await Bun.file(join(out, file)).exists()).toBe(true);
		}

		for (const file of [manifest.entry, ...manifest.files.filter((f) => f.endsWith(".js"))]) {
			const text = await Bun.file(join(out, file)).text();
			for (const marker of MEDIABUNNY_MARKERS) expect(text).not.toContain(marker);
		}
		const videoText = (
			await Promise.all(manifest.video.map((file) => Bun.file(join(out, file)).text()))
		).join("\n");
		for (const marker of MEDIABUNNY_MARKERS) expect(videoText).toContain(marker);

		const written = (await Bun.file(join(out, "manifest.json")).json()) as unknown;
		expect(written).toEqual(manifest);
	} finally {
		await rm(out, { recursive: true, force: true });
	}
}, 60_000);

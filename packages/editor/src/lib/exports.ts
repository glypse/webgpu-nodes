import type { ExportOptions, GraphModel } from "$core";
import { packZip } from "$core";
import {
	type CompiledPlan,
	type FrameInputs,
	giveTracks,
	type InlineManifest,
	inlinePlayerFiles,
	type Size,
} from "$runtime";
import type * as TrackingApi from "$runtime/tracking";
import {
	BufferTarget,
	getFirstEncodableVideoCodec,
	type MkvOutputFormat,
	Mp4OutputFormat,
	Output,
	Quality,
	type VideoCodec,
	VideoSample,
	VideoSampleSource,
	WebMOutputFormat,
} from "mediabunny";

import type { Preview } from "./preview.svelte";
import { downloadFile } from "./utils";

export const VIDEO_FORMATS = {
	mp4: { label: "MP4", extension: "mp4", codecs: ["avc", "hevc", "av1", "vp9"] },
	webm: { label: "WebM", extension: "webm", codecs: ["vp9", "av1", "vp8"] },
} as const satisfies Record<string, { label: string; extension: string; codecs: VideoCodec[] }>;
export type VideoFormat = keyof typeof VIDEO_FORMATS;

export const VIDEO_QUALITIES = {
	medium: { label: "Medium", quality: new Quality("medium") },
	high: { label: "High", quality: new Quality("high") },
	"very-high": { label: "Very high", quality: new Quality("very-high") },
} as const satisfies Record<string, { label: string; quality: Quality }>;
export type VideoQuality = keyof typeof VIDEO_QUALITIES;

export type VideoExport = {
	format: VideoFormat;
	quality: VideoQuality;
	/**
	 * The id of the recording (an asset) whose live values the frames are drawn with, and its
	 * webcam pictures while they are in memory; without one the values are their defaults.
	 */
	recording?: string;
	/** Seconds of the first frame. */
	start: number;
	/** Seconds. */
	duration: number;
	fps: number;
};

/** Encoders subsample chroma by two, so frames need even sides. */
export function videoSize({ width, height }: Size): Size {
	return { width: Math.max(2, width - (width % 2)), height: Math.max(2, height - (height % 2)) };
}

export function frameCount({ duration, fps }: Pick<VideoExport, "duration" | "fps">): number {
	return Math.max(1, Math.round(duration * fps));
}

/**
 * How the encoder should read our pixels: sRGB. Videos are always exported
 * in it, BT.709's primaries being what players expect.
 */
const SAMPLE_COLOR_SPACE: VideoColorSpaceInit = {
	primaries: "bt709",
	transfer: "iec61966-2-1",
	matrix: "rgb",
	fullRange: true,
};

/**
 * Render the frames of `options` one by one, on the frame grid of its frame
 * rate whatever the playback, and encode them into a video file.
 */
export async function encodeVideo(
	preview: Preview,
	options: VideoExport,
	{
		signal,
		onProgress,
	}: { signal?: AbortSignal; onProgress?: (done: number, total: number) => void } = {},
): Promise<Blob> {
	const { extension, codecs } = VIDEO_FORMATS[options.format];
	const format: Mp4OutputFormat | MkvOutputFormat =
		options.format === "mp4" ? new Mp4OutputFormat() : new WebMOutputFormat();
	const size = videoSize(preview.output.size);
	const quality = VIDEO_QUALITIES[options.quality].quality;
	const codec = await getFirstEncodableVideoCodec(
		codecs.filter((c) => format.getSupportedVideoCodecs().includes(c)),
		{ ...size, quality },
	);
	if (!codec) {
		throw new Error(`This browser can't encode ${extension.toUpperCase()} video at this size.`);
	}

	const target = new BufferTarget();
	const output = new Output({ format, target });
	const source = new VideoSampleSource({ codec, quality });
	output.addVideoTrack(source, { frameRate: options.fps });
	await output.start();

	const total = frameCount(options);
	const first = Math.round(options.start * options.fps);
	const frameAt = (frame: number) => ({
		time: frame / options.fps,
		delta: 1 / options.fps,
		frame,
	});
	// Simulations run from the start, so the frames before the first are drawn too. The files'
	// points are read from their analyses, which must be done first.
	await preview.upToDate();
	await preview.filesReady(signal);
	let replay: Awaited<ReturnType<Preview["openReplay"]>> | undefined;
	let state: CompiledPlan | undefined;
	let releaseCameras: (() => void) | undefined;
	try {
		if (options.recording) replay = await preview.openReplay(options.recording);
		state = preview.forkProgram(replay?.inputs.source);
		// A Webcam shows the pictures recorded with the recording at the time of each frame, or
		// without one the picture it has now in every frame.
		releaseCameras = replay ? preview.showPictures(replay.pictures) : preview.holdCameras();
		// The export's plan is new, so it is given every track the replay holds, then the changes.
		let tracked = false;
		const prepare = async (inputs: FrameInputs) => {
			const { time } = inputs;
			replay?.inputs.advance(time);
			if (replay && state) giveTracks(replay.inputs, state, !tracked);
			tracked = true;
			if (state) preview.trackFiles(state, inputs);
			await replay?.pictures.prepare(time);
		};
		if (preview.simulates) {
			const before = Array.from({ length: first }, (_, frame) => frameAt(frame));
			await preview.simulate(before, size, state, signal, prepare);
		}
		for (let i = 0; i < total; i++) {
			if (signal?.aborted) throw signal.reason;
			const frame = first + i;
			await prepare(frameAt(frame));
			const pixels = await preview.readFrame(frameAt(frame), size, "srgb", state);
			const sample = new VideoSample(pixels, {
				format: "RGBX",
				codedWidth: size.width,
				codedHeight: size.height,
				timestamp: i / options.fps,
				duration: 1 / options.fps,
				colorSpace: SAMPLE_COLOR_SPACE,
			});
			await source.add(sample);
			sample.close();
			onProgress?.(i + 1, total);
		}
		await output.finalize();
	} catch (error) {
		await output.cancel();
		throw error;
	} finally {
		releaseCameras?.();
		if (replay) preview.closeReplay(replay);
		state?.destroy();
	}
	if (!target.buffer) throw new Error("The video encoder produced no data.");
	return new Blob([target.buffer], { type: format.mimeType });
}

/**
 * What a video export from the recording `recording` can't have, for the dialog to say:
 * `picturesGone` when the project reads a camera and the recording's webcam pictures are no longer
 * in memory (the page was reloaded since), so a Webcam is transparent in every frame.
 */
export function recordingNotes(preview: Preview, recording: string): { picturesGone: boolean } {
	return { picturesGone: preview.readsCamera() && !preview.pictures.has(recording) };
}

/** Download the frame shown as a PNG. */
export async function exportFrame(preview: Preview) {
	const blob = await preview.captureFrame();
	downloadFile(`frame-${String(preview.frame).padStart(5, "0")}.png`, blob);
}

/**
 * The frame at `time` seconds on the grid of `fps`, drawn at `size` by the
 * preview's shader and encoded as a PNG in the preview's colour space. The
 * simulations are stepped from the start, as an export steps them, and the
 * preview's own playhead doesn't move.
 */
export async function renderFrame(
	preview: Preview,
	time: number,
	size: Size,
	fps: number,
	/**
	 * The live values to draw with, by name (`cursor.x`); the others come from the recording that
	 * plays in the preview, if one does, and else have their defaults.
	 */
	live: Readonly<Record<string, number>> = {},
): Promise<Blob> {
	const frameAt = (frame: number) => ({ time: frame / fps, delta: 1 / fps, frame });
	const frame = Math.round(time * fps);
	await preview.upToDate();
	await preview.filesReady();
	const asset = preview.replaying?.asset;
	const replay = asset ? await preview.openReplay(asset) : undefined;
	const state = preview.forkProgram((name) => live[name] ?? replay?.inputs.source(name));
	const releaseCameras = replay?.pictures.any ? preview.showPictures(replay.pictures) : undefined;
	let pixels: Uint8ClampedArray<ArrayBuffer>;
	try {
		let tracked = false;
		const prepare = async (inputs: FrameInputs) => {
			const { time: at } = inputs;
			replay?.inputs.advance(at);
			if (replay) giveTracks(replay.inputs, state, !tracked);
			tracked = true;
			preview.trackFiles(state, inputs);
			await replay?.pictures.prepare(at);
		};
		if (preview.simulates) {
			const before = Array.from({ length: frame }, (_, i) => frameAt(i));
			await preview.simulate(before, size, state, undefined, prepare);
		}
		await prepare(frameAt(frame));
		pixels = await preview.readFrame(frameAt(frame), size, preview.output.colorSpace, state);
	} finally {
		releaseCameras?.();
		if (replay) preview.closeReplay(replay);
		state.destroy();
	}
	const canvas = new OffscreenCanvas(size.width, size.height);
	const context = canvas.getContext("2d", { colorSpace: preview.output.colorSpace });
	if (!context) throw new Error("Couldn't create a 2D canvas to encode the image.");
	context.putImageData(
		new ImageData(pixels, size.width, size.height, { colorSpace: preview.output.colorSpace }),
		0,
		0,
	);
	return canvas.convertToBlob({ type: "image/png" });
}

/** Where the app serves the inline player's bundle (`player:build-inline`), beside the page. */
const INLINE_PLAYER_URL = "/player/";

async function fetchInlineFile(path: string): Promise<Uint8Array<ArrayBuffer>> {
	const response = await fetch(`${INLINE_PLAYER_URL}${path}`);
	if (!response.ok) {
		throw new Error(
			`The inline player's ${path} isn't served (HTTP ${String(response.status)}).`,
		);
	}
	return new Uint8Array(await response.arrayBuffer());
}

/**
 * What an export refuses, as the core words it, or `null` when the export can be made. Refused
 * for a bad tag, no renderer, or a renderer or the component target that can't run the project.
 */
export function exportProblem(model: GraphModel, options: ExportOptions): string | null {
	try {
		// Refusals come before any printing, so the unprinted export is enough to tell.
		model.exportUnprinted(options);
		return null;
	} catch (error) {
		return error instanceof Error ? error.message : String(error);
	}
}

const ENCODER = new TextEncoder();

/** The site's body tracking folder, beside the page (`apps/web/static/tracking`). */
function trackingAddress(path: string): string {
	return `${import.meta.env.BASE_URL}tracking/${path}`;
}

/** Fetches a file of the site's tracking folder, which must be served. */
async function fetchTrackingFile(path: string): Promise<Uint8Array<ArrayBuffer>> {
	const response = await fetch(trackingAddress(path));
	if (!response.ok) {
		throw new Error(
			`The tracking file ${path} isn't served (HTTP ${String(response.status)}), so the component can't track.`,
		);
	}
	return new Uint8Array(await response.arrayBuffer());
}

async function sha256Hex(bytes: Uint8Array<ArrayBuffer>): Promise<string> {
	const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
	return Array.from(digest, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * The files a camera tracker runs, under `tracking/`: the worker, MediaPipe's runtime and the
 * models the export uses (each checked against its size and SHA-256), the licences and the README.
 */
async function cameraEntries(
	models: readonly string[],
	tracking: typeof TrackingApi,
): Promise<[string, Uint8Array][]> {
	const used = models.map((name) => {
		if (!tracking.isTrackingModel(name)) {
			throw new Error(`The export lists the model ${name}, which the tracking doesn't have.`);
		}
		return name;
	});
	const files = await Promise.all(
		tracking.trackingFiles(used).map(async (file): Promise<[string, Uint8Array]> => {
			const bytes = await fetchTrackingFile(file.path);
			tracking.verifyTrackingFile(file, {
				bytes: bytes.byteLength,
				sha256: await sha256Hex(bytes),
			});
			return [`tracking/${file.path}`, bytes];
		}),
	);
	const licences = await Promise.all(
		["LICENSE", "NOTICE", "MODELS.txt"].map(async (name): Promise<[string, Uint8Array]> => [
			`tracking/licenses/${name}`,
			await fetchTrackingFile(`licenses/${name}`),
		]),
	);
	return [
		["tracking/worker.js", await fetchTrackingFile("worker.js")],
		...files,
		...licences,
		["tracking/README.md", ENCODER.encode(tracking.trackingReadme(used))],
	];
}

/**
 * The zip of a component export: its files, the files of its assets under `assets/`, the points
 * of its file trackers and, for a camera tracker, the tracking under `tracking/`, and for an
 * inline export the player under `player/`, the same paths the element imports. The points are
 * those of the plan shown, so the preview must be analysed (`filesReady`) before they are written.
 */
export async function componentZip(
	model: GraphModel,
	options: ExportOptions,
	assetFile: (id: string) => Blob | undefined,
	preview: Preview,
): Promise<Uint8Array<ArrayBuffer>> {
	const exported = await model.exportProject(options);
	const entries: [string, Uint8Array][] = exported.files.map((file) => [
		file.path,
		typeof file.contents === "string" ? ENCODER.encode(file.contents) : file.contents,
	]);
	for (const asset of exported.assets) {
		const blob = assetFile(asset.id);
		if (!blob) throw new Error(`The asset ${asset.file} has no file to export.`);
		entries.push([`assets/${asset.file}`, new Uint8Array(await blob.arrayBuffer())]);
	}
	if (exported.tracking) {
		await preview.filesReady();
		const tracking = await import("$runtime/tracking");
		for (const points of exported.tracking.points) {
			const tracks = preview.trackingPoints(points);
			if (!tracks) {
				throw new Error(
					`The points of ${points.source} aren't analysed, so they can't be exported.`,
				);
			}
			const sets = points.sets.map((name) => {
				if (!tracking.isTrackingSet(name)) {
					throw new Error(
						`The export lists the set ${name}, which the tracking doesn't have.`,
					);
				}
				return name;
			});
			entries.push([points.file, await tracks.encode(sets)]);
		}
		if (exported.tracking.models.length > 0) {
			entries.push(...(await cameraEntries(exported.tracking.models, tracking)));
		}
	}
	if (exported.player) {
		const response = await fetch(`${INLINE_PLAYER_URL}manifest.json`);
		if (!response.ok)
			throw new Error(
				`The inline player's manifest isn't served (HTTP ${String(response.status)}).`,
			);
		const manifest = (await response.json()) as InlineManifest;
		for (const { from, to } of inlinePlayerFiles(manifest, exported.player)) {
			entries.push([to, await fetchInlineFile(from)]);
		}
	}
	return packZip(entries);
}

import {
	BlobSource,
	EncodedPacketSink,
	Input,
	type InputVideoTrack,
	MATROSKA,
	MP4,
	QTFF,
	type VideoSample,
	VideoSampleSink,
	WEBM,
} from "mediabunny";

import type { MediaInfo } from "./core";
import type { FilePicture } from "./media";

export function openInput(file: Blob): Input {
	return new Input({ formats: [MP4, QTFF, WEBM, MATROSKA], source: new BlobSource(file) });
}

export function sinksOf(track: InputVideoTrack) {
	return { sink: new VideoSampleSink(track), packets: new EncodedPacketSink(track) };
}

/** What a file's frames are read with: the signal that stops them, what the file turns out to be, and whether its size is allowed. */
export type FrameOptions = {
	signal?: AbortSignal;
	report: (info: MediaInfo) => void;
	checkSize: (width: number, height: number) => void;
};

/**
 * Every sample of a video file, in order, upright, read by a decoder of its own. The decoder is
 * closed at the end, when the signal aborts, or when the generator is returned.
 */
export async function* framesOf(
	file: Blob,
	{ signal, report, checkSize }: FrameOptions,
): AsyncGenerator<FilePicture, void> {
	const input = openInput(file);
	const stop = () => {
		input.dispose();
	};
	signal?.addEventListener("abort", stop, { once: true });
	let samples: AsyncGenerator<VideoSample, void> | undefined;
	try {
		const track = await input.getPrimaryVideoTrack();
		if (!track || !(await track.canDecode())) throw new Error("no decodable video track");
		const width = await track.getDisplayWidth();
		const height = await track.getDisplayHeight();
		checkSize(width, height);
		report({ width, height, duration: await input.computeDuration() });
		samples = new VideoSampleSink(track).samples(0);
		for (;;) {
			if (signal?.aborted) return;
			const next = await samples.next();
			if (next.done) return;
			const sample = next.value;
			try {
				yield {
					frame: uprightOf(sample),
					start: sample.timestamp,
					end: sample.timestamp + sample.duration,
				};
			} finally {
				sample.close();
			}
		}
	} catch (error) {
		if (signal?.aborted) return;
		throw error;
	} finally {
		signal?.removeEventListener("abort", stop);
		await samples?.return();
		input.dispose();
	}
}

/**
 * The picture of a decoded sample, turned by its rotation and flip (the display's, clockwise, then
 * flipped). Only a sample that is turned or flipped is drawn; the sample's own frame is closed here.
 */
function uprightOf(sample: VideoSample): VideoFrame {
	const frame = sample.toVideoFrame();
	if (sample.rotation === 0 && !sample.flip) return frame;
	try {
		const canvas = new OffscreenCanvas(
			Math.round(sample.displayWidth),
			Math.round(sample.displayHeight),
		);
		const ctx = canvas.getContext("2d");
		if (!ctx) throw new Error("no 2d canvas to turn a picture on");
		// The transforms apply to the picture in reverse: the flip after the turn, as the file says.
		ctx.translate(canvas.width / 2, canvas.height / 2);
		ctx.scale(sample.flip ? -1 : 1, 1);
		ctx.rotate((sample.rotation * Math.PI) / 180);
		ctx.drawImage(frame, -frame.displayWidth / 2, -frame.displayHeight / 2);
		return new VideoFrame(canvas, {
			timestamp: frame.timestamp,
			duration: frame.duration ?? undefined,
		});
	} finally {
		frame.close();
	}
}

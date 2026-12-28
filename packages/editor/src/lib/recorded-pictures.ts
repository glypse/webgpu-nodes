import type { CameraPicture, CameraPictures } from "$runtime";
import {
	ALL_FORMATS,
	BlobSource,
	BufferTarget,
	CanvasSink,
	getFirstEncodableVideoCodec,
	Input,
	Output,
	Quality,
	type VideoCodec,
	VideoSample,
	VideoSampleSource,
	WebMOutputFormat,
} from "mediabunny";

/**
 * How much the pictures of every recording may take in memory, in bytes. At the limit pictures
 * stop being recorded (the values go on).
 */
export const PICTURE_MEMORY_LIMIT = 1024 ** 3;

/** Codecs a recording's pictures are compressed with, the first this browser can encode. */
const CODECS: VideoCodec[] = ["vp9", "vp8", "av1"];

/** A problem with a recording's pictures, for the host to tell. */
export type PictureNotice = { title: string; message: string };

/**
 * The pictures of the recordings made since the page loaded, by asset id: one video of each
 * camera's pictures (by device), held as a Blob. They are never saved with the project, so a
 * reload loses them.
 */
export class PictureStore {
	private readonly kept = new Map<string, Map<string, Blob>>();

	/** Bytes held for all recordings. */
	get bytes(): number {
		let total = 0;
		for (const pictures of this.kept.values()) {
			for (const video of pictures.values()) total += video.size;
		}
		return total;
	}

	set(asset: string, pictures: Map<string, Blob>) {
		if (pictures.size > 0) this.kept.set(asset, pictures);
	}

	/** The videos of the recording `asset`, by camera device. */
	get(asset: string): ReadonlyMap<string, Blob> | undefined {
		return this.kept.get(asset);
	}

	has(asset: string): boolean {
		return this.kept.has(asset);
	}

	/** Frees the pictures of every recording but `assets`'. */
	keepOnly(assets: Iterable<string>) {
		const keep = new Set(assets);
		for (const asset of [...this.kept.keys()]) if (!keep.has(asset)) this.kept.delete(asset);
	}
}

type Recording = {
	source: VideoSampleSource;
	output: Output;
	target: BufferTarget;
	/** The latest picture's version taken, so one picture isn't taken twice. */
	version: number | undefined;
	/** Whether a picture is being compressed, or the encoder is starting: others are left out. */
	busy: boolean;
	frames: number;
};

/**
 * Compresses the pictures of the cameras a plan reads as they come, one video for each device,
 * with the project time of each picture as its timestamp. Pictures that arrive while the encoder
 * is still busy are left out, so recording never holds a frame back. Past `limit` bytes (what is
 * left of the memory the pictures of all recordings may take) no more are taken.
 */
export class PictureRecorder {
	private readonly devices = new Map<string, Recording | "none">();
	private bytes = 0;
	private told = false;

	constructor(
		private readonly limit: number,
		private readonly onNotice: (notice: PictureNotice) => void,
	) {}

	/** Bytes of compressed pictures so far. */
	get size(): number {
		return this.bytes;
	}

	private tell(title: string, message: string) {
		if (this.told) return;
		this.told = true;
		this.onNotice({ title, message });
	}

	/** Takes `picture` of camera `device`, shown at project `time`, when it is a new one. */
	add(device: string, picture: CameraPicture, time: number) {
		if (this.bytes >= this.limit) {
			this.tell(
				"Webcam pictures stopped",
				"The pictures of the recordings fill the memory set aside for them, so the rest of this recording has its values only.",
			);
			return;
		}
		const known = this.devices.get(device);
		if (known === "none") return;
		if (known === undefined) {
			this.devices.set(device, "none");
			void this.start(device, picture, time);
			return;
		}
		if (known.busy || known.version === picture.version) return;
		known.version = picture.version;
		known.busy = true;
		void this.encode(known, picture, time).finally(() => {
			known.busy = false;
		});
	}

	private async start(device: string, picture: CameraPicture, time: number) {
		try {
			const quality = new Quality("medium");
			const codec = await getFirstEncodableVideoCodec(CODECS, {
				width: picture.width,
				height: picture.height,
				quality,
			});
			if (!codec) {
				this.tell(
					"Webcam pictures not recorded",
					"This browser can't compress video here, so the recording has its values only.",
				);
				return;
			}
			const target = new BufferTarget();
			const output = new Output({ format: new WebMOutputFormat(), target });
			const source = new VideoSampleSource({
				codec,
				quality,
				onEncodedPacket: (packet) => {
					this.bytes += packet.data.byteLength;
				},
			});
			output.addVideoTrack(source);
			await output.start();
			const recording: Recording = {
				source,
				output,
				target,
				version: undefined,
				busy: true,
				frames: 0,
			};
			this.devices.set(device, recording);
			recording.version = picture.version;
			try {
				await this.encode(recording, picture, time);
			} finally {
				recording.busy = false;
			}
		} catch (error) {
			console.error("[recording] can't compress the camera's pictures", error);
			this.tell(
				"Webcam pictures not recorded",
				"The camera's pictures couldn't be compressed, so the recording has its values only.",
			);
		}
	}

	private async encode(recording: Recording, picture: CameraPicture, time: number) {
		const frame = new VideoFrame(picture.source, { timestamp: Math.round(time * 1e6) });
		const sample = new VideoSample(frame);
		try {
			await recording.source.add(sample);
			recording.frames += 1;
		} catch (error) {
			console.error("[recording] a camera's picture can't be compressed", error);
			this.tell(
				"Webcam pictures stopped",
				"The camera's pictures couldn't be compressed any further, so the rest of this recording has its values only.",
			);
		} finally {
			sample.close();
			frame.close();
		}
	}

	/** The videos of each device recorded, once their pictures are all compressed. */
	async finish(): Promise<Map<string, Blob>> {
		const videos = new Map<string, Blob>();
		for (const [device, recording] of this.devices) {
			if (recording === "none") continue;
			// The last picture may still be on its way.
			while (recording.busy) await new Promise((resolve) => setTimeout(resolve, 5));
			if (recording.frames === 0) {
				await recording.output.cancel();
				continue;
			}
			try {
				await recording.output.finalize();
				const buffer = recording.target.buffer;
				if (buffer) videos.set(device, new Blob([buffer], { type: "video/webm" }));
			} catch (error) {
				console.error("[recording] a camera's video can't be finished", error);
			}
		}
		this.devices.clear();
		return videos;
	}

	/** Gives up what was compressed so far. */
	async cancel() {
		for (const recording of this.devices.values()) {
			if (recording !== "none") await recording.output.cancel().catch(() => undefined);
		}
		this.devices.clear();
	}
}

/** Versions of recorded pictures are far from the cameras' own, which count up from 1. */
let versions = 2 ** 30;

type Replayed = {
	sink: CanvasSink;
	input: Input;
	picture: CameraPicture | undefined;
	/** The timestamp of the picture shown, so the same one isn't made again. */
	shown: number | undefined;
	wanted: number;
	/** Settles when what is wanted is shown. */
	loading: Promise<void> | undefined;
};

/**
 * The pictures of a recording's cameras, played along the project's time: each camera's video is
 * read by time, the picture shown at a time being the last one at or before it (none before the
 * first). Gives a `MediaLibrary` the cameras' pictures while the recording plays.
 */
export class RecordedPictures implements CameraPictures {
	private readonly replayed = new Map<string, Replayed>();
	private closed = false;

	private constructor(private readonly onPicture: () => void) {}

	/** Opens the videos `files` holds, by camera device; `onPicture` says a new picture is there. */
	static async open(
		files: ReadonlyMap<string, Blob> | undefined,
		onPicture: () => void,
	): Promise<RecordedPictures> {
		const pictures = new RecordedPictures(onPicture);
		for (const [device, file] of files ?? []) {
			const input = new Input({ formats: ALL_FORMATS, source: new BlobSource(file) });
			const track = await input.getPrimaryVideoTrack();
			if (!track) {
				input.dispose();
				continue;
			}
			pictures.replayed.set(device, {
				sink: new CanvasSink(track),
				input,
				picture: undefined,
				shown: undefined,
				wanted: 0,
				loading: undefined,
			});
		}
		return pictures;
	}

	/** Whether any camera's pictures are here. */
	get any(): boolean {
		return this.replayed.size > 0;
	}

	picture(device: string): CameraPicture | undefined {
		return this.replayed.get(device)?.picture;
	}

	/** Has the pictures for project `time` shown as soon as they are decoded. */
	advance(time: number) {
		for (const replayed of this.replayed.values()) void this.want(replayed, time);
	}

	/** Resolves once the pictures for project `time` are the ones shown. */
	async prepare(time: number) {
		await Promise.all([...this.replayed.values()].map((replayed) => this.want(replayed, time)));
	}

	private want(replayed: Replayed, time: number): Promise<void> {
		replayed.wanted = time;
		replayed.loading ??= this.load(replayed).finally(() => {
			replayed.loading = undefined;
		});
		return replayed.loading;
	}

	private async load(replayed: Replayed) {
		for (;;) {
			const time = replayed.wanted;
			let found: Awaited<ReturnType<CanvasSink["getCanvas"]>>;
			try {
				found = this.closed ? null : await replayed.sink.getCanvas(time);
			} catch (error) {
				console.error("[recording] can't decode a recorded picture", error);
				return;
			}
			if (this.closed) return;
			if (!found) {
				if (replayed.picture) {
					replayed.picture = undefined;
					replayed.shown = undefined;
					this.onPicture();
				}
			} else if (found.timestamp !== replayed.shown) {
				replayed.shown = found.timestamp;
				replayed.picture = {
					version: ++versions,
					width: found.canvas.width,
					height: found.canvas.height,
					source: found.canvas as CanvasImageSource,
				};
				this.onPicture();
			}
			if (replayed.wanted === time) return;
		}
	}

	close() {
		this.closed = true;
		for (const replayed of this.replayed.values()) replayed.input.dispose();
		this.replayed.clear();
	}
}

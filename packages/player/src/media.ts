import type { TextureSource, VideoPlayback } from "$core";
import {
	ALL_FORMATS,
	BlobSource,
	EncodedPacketSink,
	Input,
	type VideoSample,
	VideoSampleSink,
} from "mediabunny";

import type { Backend, Texture } from "./backend";
import { videoTime } from "./plan-helpers";

/** Videos nothing has drawn for this long are closed, freeing their decoder. */
const IDLE_SECONDS = 10;
/** How many decoded samples of a video are kept, for sources showing the frames just before. */
const RECENT_SAMPLES = 4;
/** How far ahead a video decodes frame by frame rather than looking for a later key frame. */
const SEEK_AHEAD_SECONDS = 2;

function describe(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

/** The files of a project's assets, by asset id. */
export type MediaFiles = (asset: string) => Blob | undefined;

/** The texture a program reads for each of its sources. */
export type TextureOf = (source: TextureSource) => Texture;

type Image = { file: Blob; texture?: Texture; failed?: boolean };

type OpenVideo = { sink: VideoSampleSink; packets: EncodedPacketSink; duration: number };

/**
 * Decodes the media `TextureSource`s programs read into linear textures:
 * images once, videos at the frame the project's time shows. Decoding is
 * asynchronous: until a frame is ready, the last one (or a transparent
 * texture) stands in, and `onChange` tells when there is a new one to draw.
 */
export class MediaLibrary {
	/** Called when a texture got a newly decoded frame. */
	onChange: () => void = () => undefined;
	/** Told why media can't be drawn; what stands in for it is transparent. */
	onError: (message: string) => void = () => undefined;
	private files: MediaFiles = () => undefined;
	private images = new Map<string, Image>();
	private videos = new Map<string, VideoStream>();
	/**
	 * The videos `prepare` decodes. A stream keeps the frames last decoded,
	 * which drawing `videos` at other times would otherwise replace before
	 * they're read.
	 */
	private preparedVideos = new Map<string, VideoStream>();
	constructor(private backend: Backend) {}

	/** Throws when this device can't hold a texture of this size. */
	checkSize(width: number, height: number) {
		const max = this.backend.maxTextureDimension;
		if (width > max || height > max) {
			throw new Error(
				`It's ${String(width)}×${String(height)} pixels, more than this GPU's ${String(max)}.`,
			);
		}
	}

	/** Read assets' files from `files` from now on. */
	setFiles(files: MediaFiles) {
		this.files = files;
	}

	/** A transparent 1×1 texture, read where there's nothing to read. */
	get emptyTexture(): Texture {
		return this.backend.emptyTexture;
	}

	/**
	 * The texture `source` shows at project time `time` (what the source's own
	 * `time` evaluates to, for a video), decoded so far.
	 */
	texture(source: TextureSource, time: number): Texture {
		if (source.kind !== "media") return this.emptyTexture;
		const file = this.files(source.asset);
		if (!file) return this.emptyTexture;
		if (source.video) {
			const stream = this.video(this.videos, source.asset, file, () => {
				this.onChange();
			});
			return stream.frameAt({ view: source.id, playback: source.video, time });
		}
		return this.image(source.asset, file).texture ?? this.emptyTexture;
	}

	/**
	 * Decode what `sources` show, each at the project time `timeOf` gives it,
	 * e.g. before reading an exported frame back, whatever `texture` is asked
	 * for meanwhile. Returns their textures.
	 */
	async prepare(
		sources: readonly TextureSource[],
		timeOf: (source: TextureSource) => number,
	): Promise<TextureOf> {
		const frames = new Map<string, Texture>();
		const groups = new Map<string, { stream: VideoStream; requests: VideoRequest[] }>();
		const videos: { source: TextureSource; request: VideoRequest; stream: VideoStream }[] = [];
		const loading: Promise<void>[] = [];
		for (const source of sources) {
			if (source.kind !== "media") continue;
			const file = this.files(source.asset);
			if (!file) continue;
			if (source.video) {
				const stream = this.video(this.preparedVideos, source.asset, file, () => undefined);
				const request = {
					view: source.id,
					playback: source.video,
					time: timeOf(source),
				};
				videos.push({ source, request, stream });
				const group = groups.get(source.asset) ?? { stream, requests: [] };
				group.requests.push(request);
				groups.set(source.asset, group);
			} else {
				loading.push(this.loadImage(source.asset, file));
			}
		}
		await Promise.all([
			...loading,
			...[...groups.values()].map((group) => group.stream.decode(group.requests)),
		]);
		for (const { source, request, stream } of videos) {
			frames.set(source.id, stream.current(request));
		}
		return (source) => frames.get(source.id) ?? this.texture(source, timeOf(source));
	}

	destroy() {
		for (const image of this.images.values()) image.texture?.destroy();
		for (const videos of [this.videos, this.preparedVideos]) {
			for (const video of videos.values()) video.close();
			videos.clear();
		}
		this.images.clear();
	}

	private image(asset: string, file: Blob): Image {
		const known = this.images.get(asset);
		if (known?.file === file) return known;
		void this.loadImage(asset, file).then(() => {
			this.onChange();
		});
		return this.images.get(asset) ?? { file };
	}

	private loadImage(asset: string, file: Blob): Promise<void> {
		const known = this.images.get(asset);
		if (known?.file === file && (known.texture || known.failed)) return Promise.resolve();
		known?.texture?.destroy();
		const image: Image = { file };
		this.images.set(asset, image);
		return createImageBitmap(file, { premultiplyAlpha: "none", imageOrientation: "from-image" })
			.then(async (bitmap) => {
				try {
					if (this.images.get(asset) !== image) return;
					this.checkSize(bitmap.width, bitmap.height);
					image.texture = await this.backend.uploadImage(bitmap);
				} finally {
					bitmap.close();
				}
			})
			.catch((error: unknown) => {
				image.failed = true;
				console.error("[media] can't decode an image", error);
				this.onError(`An image can't be used. ${describe(error)}`);
			});
	}

	/** The stream decoding an asset's video, one for all the sources showing it. */
	private video(
		videos: Map<string, VideoStream>,
		asset: string,
		file: Blob,
		onFrame: () => void,
	): VideoStream {
		this.closeIdleVideos();
		const known = videos.get(asset);
		if (known?.file === file) return known;
		known?.close();
		const stream = new VideoStream(file, this, onFrame);
		videos.set(asset, stream);
		return stream;
	}

	private closeIdleVideos() {
		const now = performance.now() / 1000;
		for (const videos of [this.videos, this.preparedVideos]) {
			for (const [id, stream] of videos) {
				if (now - stream.lastUsed < IDLE_SECONDS) {
					stream.dropIdleViews();
					continue;
				}
				stream.close();
				videos.delete(id);
			}
		}
	}

	/**
	 * A linear texture of `frame` turned `quarterTurns` clockwise: `target` when
	 * it's the right size, as the backend reuses it.
	 */
	uploadFrame(frame: VideoFrame, quarterTurns: number, target?: Texture): Texture {
		return this.backend.uploadVideoFrame(frame, quarterTurns, target);
	}
}

/** What a stream keeps of a source showing it: its texture, and the sample that's in it. */
type View = { texture?: Texture; shown?: VideoSample; lastUsed: number };

/** What a source asks of a stream: the project time it shows, played as its node says. */
export type VideoRequest = { view: string; playback: VideoPlayback; time: number };

/**
 * One video file, shared by every source showing it. Decodes the frames
 * the sources' times need, frame by frame while they move forward, seeking
 * otherwise, and keeps the latest few decoded samples, so a source showing
 * the frame before another's costs no decode. Only the latest request of
 * each source waiting is decoded, so a frame that must be the one asked for
 * needs a stream nothing else requests from. A source's texture only takes
 * a sample when it's read, so frames nothing draws cost no GPU time, and a
 * video decoding slower than it plays keeps moving, late, until it seeks.
 */
class VideoStream {
	lastUsed = performance.now() / 1000;
	private input: Input;
	private sink: Promise<OpenVideo | undefined>;
	private views = new Map<string, View>();
	private samples: AsyncGenerator<VideoSample, void> | undefined;
	/** The samples read most recently, in order: the last is the one read last. */
	private recent: VideoSample[] = [];
	private capacity = RECENT_SAMPLES;
	private decoding: Promise<void> | undefined;
	private wanted = new Map<string, number>();
	private duration: number | undefined;
	private closed = false;

	constructor(
		readonly file: Blob,
		private library: MediaLibrary,
		private onFrame: () => void,
	) {
		this.input = new Input({ formats: ALL_FORMATS, source: new BlobSource(file) });
		this.sink = this.open();
	}

	private async open() {
		try {
			const track = await this.input.getPrimaryVideoTrack();
			if (!track || !(await track.canDecode())) throw new Error("no decodable video track");
			this.library.checkSize(await track.getDisplayWidth(), await track.getDisplayHeight());
			return {
				sink: new VideoSampleSink(track),
				packets: new EncodedPacketSink(track),
				duration: await this.input.computeDuration(),
			};
		} catch (error) {
			console.error("[media] can't decode a video", error);
			this.library.onError(`A video can't be used. ${describe(error)}`);
			return undefined;
		}
	}

	/** The frame a source shows, decoded so far; it asks for the right one. */
	frameAt(request: VideoRequest): Texture {
		this.lastUsed = performance.now() / 1000;
		this.request([request]).catch((error: unknown) => {
			console.error("[media] can't decode a video frame", error);
		});
		return this.current(request);
	}

	/** Decode the frames sources show, together: one may need what another read. */
	async decode(requests: readonly VideoRequest[]): Promise<void> {
		this.lastUsed = performance.now() / 1000;
		this.capacity = Math.max(RECENT_SAMPLES, requests.length + 1);
		await this.request(requests);
	}

	current({ view, playback, time }: VideoRequest): Texture {
		const entry = this.view(view);
		const t = this.timeIn(playback, time);
		const sample = t === undefined ? undefined : this.sampleAt(t);
		if (sample && sample !== entry.shown) {
			const frame = sample.toVideoFrame();
			entry.texture = this.library.uploadFrame(
				frame,
				Math.round(sample.rotation / 90),
				entry.texture,
			);
			frame.close();
			entry.shown = sample;
		}
		return entry.texture && t !== undefined ? entry.texture : this.library.emptyTexture;
	}

	private view(id: string): View {
		let view = this.views.get(id);
		if (!view) {
			view = { lastUsed: 0 };
			this.views.set(id, view);
		}
		view.lastUsed = performance.now() / 1000;
		return view;
	}

	/** Frees the textures of sources nothing has drawn for a while. */
	dropIdleViews() {
		const now = performance.now() / 1000;
		for (const [id, view] of this.views) {
			if (now - view.lastUsed < IDLE_SECONDS) continue;
			view.texture?.destroy();
			this.views.delete(id);
		}
	}

	/** Video time at project time `time`, given the file's duration once known. */
	private timeIn(playback: VideoPlayback, time: number): number | undefined {
		return this.duration === undefined ? undefined : videoTime(playback, time, this.duration);
	}

	/** The sample showing at video time `t`, else the closest read before it, or after. */
	private sampleAt(t: number): VideoSample | undefined {
		const covering = this.covering(t);
		if (covering) return covering;
		let before: VideoSample | undefined;
		for (const sample of this.recent) if (sample.timestamp <= t) before = sample;
		return before ?? this.recent[0];
	}

	private covering(t: number): VideoSample | undefined {
		return this.recent.find((s) => t >= s.timestamp && t < sampleEnd(s));
	}

	private async request(requests: readonly VideoRequest[]): Promise<void> {
		const opened = await this.sink;
		if (!opened || this.closed) return;
		this.duration = opened.duration;
		for (const { view, playback, time } of requests) {
			const t = this.timeIn(playback, time);
			if (t !== undefined && !this.covering(t)) this.wanted.set(view, t);
		}
		if (this.wanted.size === 0) return;
		this.decoding ??= this.decodeWanted(opened)
			.catch((error: unknown) => {
				// Closing disposes of the input it's reading.
				if (!this.closed) throw error;
			})
			.finally(() => {
				this.decoding = undefined;
			});
		await this.decoding;
	}

	private async decodeWanted(video: OpenVideo) {
		// Sources asking in the same turn are decoded together, earliest first, so
		// reading forward to a later one doesn't throw away an earlier one's.
		await Promise.resolve();
		while (this.wanted.size > 0 && !this.closed) {
			const times = [...this.wanted.values()].sort((a, b) => a - b);
			this.wanted.clear();
			for (const t of times) await this.readTo(video, t);
		}
	}

	/** Read samples up to the one shown at video time `t`, from the last one or a seek. */
	private async readTo(video: OpenVideo, t: number) {
		if (this.covering(t)) return;
		const from = this.recent.at(-1)?.timestamp;
		if (!this.samples || from === undefined || t < from) {
			await this.seek(video, t);
		} else if (t > from + SEEK_AHEAD_SECONDS) {
			// Seeking to `t` itself decodes from its key frame without showing
			// anything, for longer than a video falling behind can spare: it
			// would be behind again by the time it got there, and never show.
			const key = await video.packets.getKeyPacket(t, { metadataOnly: true });
			if (key && key.timestamp > from) await this.seek(video, key.timestamp);
		}
		for (;;) {
			const ahead = this.recent.at(-1);
			if (ahead && sampleEnd(ahead) > t) return;
			const next = await this.samples?.next();
			if (!next || next.done) return;
			if (this.closed) {
				next.value.close();
				return;
			}
			this.recent.push(next.value);
			while (this.recent.length > this.capacity) this.recent.shift()?.close();
			this.onFrame();
		}
	}

	private async seek({ sink }: OpenVideo, t: number) {
		await this.samples?.return();
		for (const sample of this.recent) sample.close();
		this.recent = [];
		this.samples = sink.samples(t);
	}

	close() {
		this.closed = true;
		void this.samples?.return();
		for (const sample of this.recent) sample.close();
		this.recent = [];
		for (const view of this.views.values()) view.texture?.destroy();
		this.views.clear();
		this.input.dispose();
	}
}

function sampleEnd(sample: VideoSample): number {
	return sample.timestamp + sample.duration;
}

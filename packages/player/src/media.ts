import type * as MB from "mediabunny";

import type { Backend, Texture } from "./backend";
import type { MediaInfo, MediaSample } from "./core";
import { isPlainSrgb8 } from "./image-format";
import type { CameraNotice, CameraPicture, CameraPictures, Cameras } from "./live/camera";
import type * as Video from "./video";

/**
 * The video module (and with it mediabunny), loaded the first time a video is opened: a project
 * without video never fetches it. Cached; a failed load is retried by the next video.
 */
let video: Promise<typeof Video> | undefined;

function loadVideo(): Promise<typeof Video> {
	video ??= import("./video").catch((error: unknown) => {
		video = undefined;
		throw error;
	});
	return video;
}

/**
 * The device and mirroring of a source that is a camera (`frame-ir`'s `camera_source` writes the
 * names), else `undefined`. The device is the browser's id, or empty for the default camera.
 */
export function cameraOf(source: string): { device: string; mirror: boolean } | undefined {
	const match = /^camera:(mirror|plain):/.exec(source);
	if (!match) return undefined;
	return { device: source.slice(match[0].length), mirror: match[1] === "mirror" };
}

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

/**
 * A texture a plan reads from media: `key` names it within the plan (so each
 * plan's views of a video are its own), `seconds` is the video time to show
 * (NaN for nothing), or the image's.
 */
export type MediaView = { key: string; asset: string; video: boolean; seconds: number };

type Image = { file: Blob; texture?: Texture; failed?: boolean };

/** A view's texture of a camera, and the picture and mirroring it was made from. */
type CameraView = { device: string; texture?: Texture; shown?: number; mirror?: boolean };

type OpenVideo = { sink: MB.VideoSampleSink; packets: MB.EncodedPacketSink; duration: number };

/** A picture of a file, upright, and the seconds it is shown for: an image's is 0 to infinity. */
export type FilePicture = { frame: VideoFrame; start: number; end: number };

/**
 * Decodes the media a plan reads into linear textures: images once, videos at
 * the times the plan asks for. Decoding is asynchronous: until a frame is
 * ready, the last one (or a transparent texture) stands in, and `onChange`
 * tells when there is a new one to draw.
 */
export class MediaLibrary {
	/** Called when a texture got a newly decoded frame. */
	onChange: () => void = () => undefined;
	/** Told why media can't be drawn, and which asset it is; what stands in for it is transparent. */
	onError: (message: string, asset: string) => void = () => undefined;
	private files: MediaFiles = () => undefined;
	private images = new Map<string, Image>();
	private videos = new Map<string, VideoStream>();
	/** What each asset's file was found to be, and which file that was. */
	private infos = new Map<string, { file: Blob | undefined; info: MediaInfo }>();
	/** The file each asset had and the number of its latest change. */
	private versions = new Map<string, { file: Blob | undefined; version: number }>();
	private changes = 0;
	private sampleIds = 0;
	/** What cameras show: the page's, once a plan leased one (`useCameras`), or what a test gave. */
	cameras: CameraPictures | undefined;
	private cameraHub: Cameras | Promise<Cameras> | undefined;
	/** The last picture of cameras given back by who still shows it (a paused component). */
	private keptPictures = new Map<string, CameraPicture>();
	private cameraViews = new Map<string, CameraView>();
	/** The pictures a recording plays, standing in for the cameras (`replayCameras`). */
	private replay: CameraPictures | undefined;
	private held: Map<string, CameraPicture | undefined> | undefined;
	/** The cameras leased and not given back, which `destroy` gives back. */
	private cameraLeases = new Set<() => void>();

	constructor(readonly backend: Backend) {}

	/**
	 * Opens the cameras `devices` name (the default camera is the empty name) until the returned
	 * function is called, asking the browser's permission for the first. Plans reading the
	 * same device share its stream. `onNotice` is told why one gives no picture. The camera code
	 * is loaded here, so a page that reads no camera never fetches it; once it is, the lease is
	 * taken at once, so a plan can take its cameras before the plan it replaces gives them back.
	 *
	 * Given back with `keepPicture`, a camera closes and what it showed last stays, until the
	 * function is called again without it or the camera is opened again.
	 */
	useCameras(
		devices: readonly string[],
		onNotice?: (notice: CameraNotice | undefined) => void,
	): (keepPicture?: boolean) => void {
		if (devices.length === 0) return () => undefined;
		let release: (() => void) | undefined;
		let released = false;
		const hub = this.loadCameras();
		if (hub instanceof Promise) {
			hub.then(
				(loaded) => {
					if (!released) release = loaded.lease(devices, onNotice);
				},
				(error: unknown) => {
					onNotice?.({
						problem: "unsupported",
						title: "Camera unavailable",
						message: describe(error),
					});
				},
			);
		} else release = hub.lease(devices, onNotice);
		const give = (keepPicture = false) => {
			if (keepPicture) {
				for (const device of devices) {
					const picture = this.cameras?.picture(device);
					if (picture) this.keptPictures.set(device, picture);
				}
			}
			released = true;
			release?.();
			this.cameraLeases.delete(give);
			if (keepPicture) return;
			for (const device of devices) {
				if (!this.cameras?.picture(device)) this.dropCameraViews(device);
			}
		};
		this.cameraLeases.add(give);
		return give;
	}

	private loadCameras(): Cameras | Promise<Cameras> {
		this.cameraHub ??= import("./live/camera").then((module) => {
			const hub = new module.Cameras();
			hub.onPicture = () => {
				this.onChange();
			};
			this.cameras = hub;
			this.cameraHub = hub;
			return hub;
		});
		return this.cameraHub;
	}

	/**
	 * Keeps each camera's picture as it is now until the returned function is called, so frames
	 * rendered one after another (a video export) all show it, and not what the camera sees as
	 * they are drawn.
	 */
	holdCameras(): () => void {
		const held = new Map<string, CameraPicture | undefined>();
		this.held = held;
		return () => {
			if (this.held === held) this.held = undefined;
		};
	}

	/**
	 * Shows `pictures` (a recording's) in place of what the cameras see, or the cameras again with
	 * `undefined`. The host gives the cameras back while it replays: nothing here opens one. A
	 * device `pictures` has none of is transparent. The host moves the pictures along the project's
	 * time and says through `onChange` when a new one is there.
	 */
	replayCameras(pictures: CameraPictures | undefined) {
		if (this.replay === pictures) return;
		this.replay = pictures;
		for (const view of this.cameraViews.values()) view.shown = undefined;
		this.onChange();
	}

	private pictureOf(device: string): CameraPicture | undefined {
		if (this.replay) return this.replay.picture(device);
		if (!this.held) return this.cameras?.picture(device) ?? this.keptPictures.get(device);
		if (!this.held.has(device)) {
			const picture = this.cameras?.picture(device) ?? this.keptPictures.get(device);
			this.held.set(device, picture && { ...picture });
		}
		return this.held.get(device);
	}

	private dropCameraViews(device: string) {
		this.keptPictures.delete(device);
		for (const [key, view] of this.cameraViews) {
			if (view.device !== device) continue;
			view.texture?.destroy();
			this.cameraViews.delete(key);
		}
	}

	/** The texture of a camera's latest picture, uploaded when it's a new one. */
	private cameraTexture(key: string, device: string, mirror: boolean): Texture {
		const picture = this.pictureOf(device);
		if (!picture) return this.backend.emptyTexture;
		let view = this.cameraViews.get(key);
		if (!view) {
			view = { device };
			this.cameraViews.set(key, view);
		}
		// A kept picture's camera is closed: what was uploaded of it is all there is.
		const open = picture !== this.keptPictures.get(device);
		if (open) this.keptPictures.delete(device);
		if (open && (view.shown !== picture.version || view.mirror !== mirror)) {
			const frame = new VideoFrame(picture.source, { timestamp: 0 });
			try {
				view.texture = this.backend.uploadVideoFrame(frame, 0, view.texture, mirror);
			} finally {
				frame.close();
			}
			view.shown = picture.version;
			view.mirror = mirror;
		}
		return view.texture ?? this.backend.emptyTexture;
	}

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

	/** The decoded size and duration of an asset's current file, once known. */
	info(asset: string): MediaInfo | undefined {
		const camera = cameraOf(asset);
		if (camera) {
			const picture = this.pictureOf(camera.device);
			return picture && { width: picture.width, height: picture.height, duration: 0 };
		}
		const known = this.infos.get(asset);
		return known && known.file === this.files(asset) ? known.info : undefined;
	}

	/** The file an asset is now, or `undefined` when it has none: a file is replaced by another Blob. */
	file(asset: string): Blob | undefined {
		return this.files(asset);
	}

	/**
	 * A number that changes whenever what an asset's views show may have: with
	 * its file, and as it's decoded.
	 */
	version(asset: string): number {
		const camera = cameraOf(asset);
		if (camera) return this.pictureOf(camera.device)?.version ?? 0;
		const file = this.files(asset);
		const known = this.versions.get(asset);
		if (known && known.file === file) return known.version;
		return this.changed(asset);
	}

	/** Records that what an asset's views show may have changed. */
	changed(asset: string): number {
		const version = ++this.changes;
		this.versions.set(asset, { file: this.files(asset), version });
		return version;
	}

	/**
	 * The decoded samples of an asset's video, in order: what the core signs a
	 * view by. None for an image, or for a video not decoded yet.
	 */
	samples(asset: string): MediaSample[] {
		const stream = this.videos.get(asset);
		return stream && stream.file === this.files(asset) ? stream.spans() : [];
	}

	/** An id no sample of this library has had: a sample keeps its id as long as it's held. */
	newSampleId(): number {
		this.sampleIds += 1;
		return this.sampleIds;
	}

	/** The texture `view` shows, decoded so far. */
	texture(view: MediaView): Texture {
		const camera = cameraOf(view.asset);
		if (camera) return this.cameraTexture(view.key, camera.device, camera.mirror);
		const file = this.files(view.asset);
		if (!file) return this.backend.emptyTexture;
		if (view.video) {
			return this.video(view.asset, file).frameAt(view.key, view.seconds);
		}
		return this.image(view.asset, file).texture ?? this.backend.emptyTexture;
	}

	/** Resolves once what `view` shows at its time is decoded, for drawing it exactly. */
	async ready(view: MediaView): Promise<void> {
		// A camera shows the picture it has: an exact frame has no time to wait for.
		if (cameraOf(view.asset)) return;
		const file = this.files(view.asset);
		if (!file) return;
		if (view.video) {
			await this.video(view.asset, file).decode(view.key, view.seconds);
		} else {
			await this.loadImage(view.asset, file);
		}
	}

	/**
	 * Every picture of an asset's file, in order and upright: a video's from its first sample to its
	 * last, an image's one. The file is read by a decoder of its own, apart from the one the preview
	 * reads: it is closed at the end, when `signal` aborts, or when the generator is returned. The
	 * caller closes each frame it is given. An image is one that the file's type says is an image.
	 */
	async *frames(asset: string, signal?: AbortSignal): AsyncGenerator<FilePicture, void> {
		if (cameraOf(asset)) throw new Error("A camera has no file to read.");
		const file = this.files(asset);
		if (!file) throw new Error(`${asset} has no file.`);
		if (signal?.aborted) return;
		if (file.type.startsWith("image/")) {
			const bitmap = await createImageBitmap(file, {
				premultiplyAlpha: "none",
				imageOrientation: "from-image",
			});
			try {
				if (signal?.aborted) return;
				this.report(asset, file, {
					width: bitmap.width,
					height: bitmap.height,
					duration: 0,
				});
				yield { frame: new VideoFrame(bitmap, { timestamp: 0 }), start: 0, end: Infinity };
			} finally {
				bitmap.close();
			}
			return;
		}
		const mod = await loadVideo();
		yield* mod.framesOf(file, {
			signal,
			report: (info) => {
				this.report(asset, file, info);
			},
			checkSize: (width, height) => {
				this.checkSize(width, height);
			},
		});
	}

	destroy() {
		for (const give of [...this.cameraLeases]) give();
		for (const view of this.cameraViews.values()) view.texture?.destroy();
		this.cameraViews.clear();
		this.keptPictures.clear();
		for (const image of this.images.values()) image.texture?.destroy();
		for (const video of this.videos.values()) video.close();
		this.videos.clear();
		this.images.clear();
	}

	/** A linear texture of `frame` turned `quarterTurns` clockwise, reusing `target` when it fits. */
	uploadFrame(frame: VideoFrame, quarterTurns: number, target?: Texture): Texture {
		return this.backend.uploadVideoFrame(frame, quarterTurns, target);
	}

	/**
	 * Records what an asset's file turned out to be, for the plans reading it. A host with no file
	 * for the asset (an export's tracked picture, whose size and duration its points file carries)
	 * reports with none: the report then holds while the asset has no file.
	 */
	report(asset: string, file: Blob | undefined, info: MediaInfo) {
		this.infos.set(asset, { file, info });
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
		return Promise.all([
			createImageBitmap(file, { premultiplyAlpha: "none", imageOrientation: "from-image" }),
			isPlainSrgb8(file).catch(() => false),
		])
			.then(async ([bitmap, plain]) => {
				try {
					if (this.images.get(asset) !== image) return;
					this.checkSize(bitmap.width, bitmap.height);
					image.texture = await this.backend.uploadImage(bitmap, plain);
					this.changed(asset);
					const { width, height } = bitmap;
					this.report(asset, file, { width, height, duration: 0 });
				} finally {
					bitmap.close();
				}
			})
			.catch((error: unknown) => {
				image.failed = true;
				this.changed(asset);
				console.error("[media] can't decode an image", error);
				this.onError(`An image can't be used. ${describe(error)}`, asset);
			});
	}

	/** The stream decoding an asset's video, one for all the views showing it. */
	private video(asset: string, file: Blob): VideoStream {
		this.closeIdleVideos();
		const known = this.videos.get(asset);
		if (known?.file === file) return known;
		known?.close();
		const stream = new VideoStream(asset, file, this, () => {
			this.onChange();
		});
		this.videos.set(asset, stream);
		return stream;
	}

	private closeIdleVideos() {
		const now = performance.now() / 1000;
		for (const [asset, stream] of this.videos) {
			if (now - stream.lastUsed < IDLE_SECONDS) {
				stream.dropIdleViews();
				continue;
			}
			stream.close();
			this.videos.delete(asset);
		}
	}
}

/** What a stream keeps of a view showing it: its texture, and the id of the sample that's in it. */
type View = { texture?: Texture; shown?: number; lastUsed: number };

/** A decoded sample a stream holds, and its id. */
type Held = { id: number; sample: MB.VideoSample };

/**
 * One video file, shared by every view showing it. Decodes the frames the
 * views' times need, frame by frame while they move forward, seeking
 * otherwise, and keeps the latest few decoded samples, so a view showing the
 * frame before another's costs no decode. A view's texture only takes a
 * sample when it's read, so frames nothing draws cost no GPU time, and a video
 * decoding slower than it plays keeps moving, late, until it seeks.
 */
class VideoStream {
	lastUsed = performance.now() / 1000;
	private input?: MB.Input;
	private sink: Promise<OpenVideo | undefined>;
	private views = new Map<string, View>();
	private samples: AsyncGenerator<MB.VideoSample, void> | undefined;
	/** The samples read most recently, in order: the last is the one read last. */
	private recent: Held[] = [];
	private capacity = RECENT_SAMPLES;
	private decoding: Promise<void> | undefined;
	/** The video time each view is waiting for. */
	private wanted = new Map<string, number>();
	private closed = false;

	constructor(
		private asset: string,
		readonly file: Blob,
		private library: MediaLibrary,
		private onFrame: () => void,
	) {
		this.sink = this.open();
	}

	private async open(): Promise<OpenVideo | undefined> {
		try {
			const mod = await loadVideo();
			if (this.closed) return undefined;
			const input = mod.openInput(this.file);
			this.input = input;
			const track = await input.getPrimaryVideoTrack();
			if (!track || !(await track.canDecode())) throw new Error("no decodable video track");
			const width = await track.getDisplayWidth();
			const height = await track.getDisplayHeight();
			this.library.checkSize(width, height);
			const duration = await input.computeDuration();
			this.library.report(this.asset, this.file, { width, height, duration });
			return { ...mod.sinksOf(track), duration };
		} catch (error) {
			console.error("[media] can't decode a video", error);
			this.library.onError(`A video can't be used. ${describe(error)}`, this.asset);
			return undefined;
		}
	}

	/** The frame at video time `seconds` of view `key`, decoded so far; it asks for the right one. */
	frameAt(key: string, seconds: number): Texture {
		this.lastUsed = performance.now() / 1000;
		this.request([{ key, seconds }]).catch((error: unknown) => {
			console.error("[media] can't decode a video frame", error);
		});
		return this.current(key, seconds);
	}

	/** Decode the frame at `seconds` of view `key`, so `current` shows it. */
	async decode(key: string, seconds: number): Promise<void> {
		this.lastUsed = performance.now() / 1000;
		await this.request([{ key, seconds }]);
	}

	private current(key: string, t: number): Texture {
		const entry = this.view(key);
		const held = Number.isNaN(t) ? undefined : this.sampleAt(t);
		if (held && held.id !== entry.shown) {
			const frame = held.sample.toVideoFrame();
			entry.texture = this.library.uploadFrame(
				frame,
				Math.round(held.sample.rotation / 90),
				entry.texture,
			);
			frame.close();
			entry.shown = held.id;
		}
		return entry.texture && held ? entry.texture : this.library.backend.emptyTexture;
	}

	/** The samples held, as the core signs them: id, and the video seconds each covers. */
	spans(): MediaSample[] {
		return this.recent.map(({ id, sample }) => ({
			id,
			start: sample.timestamp,
			end: sampleEnd(sample),
		}));
	}

	private view(key: string): View {
		let view = this.views.get(key);
		if (!view) {
			view = { lastUsed: 0 };
			this.views.set(key, view);
		}
		view.lastUsed = performance.now() / 1000;
		return view;
	}

	/** Frees the textures of views nothing has drawn for a while. */
	dropIdleViews() {
		const now = performance.now() / 1000;
		for (const [key, view] of this.views) {
			if (now - view.lastUsed < IDLE_SECONDS) continue;
			view.texture?.destroy();
			this.views.delete(key);
		}
	}

	/**
	 * The sample showing at video time `t`, else the closest read before it, or after.
	 * The core's `sample_at` in `player-core`'s walk picks the same one; keep them in step.
	 */
	private sampleAt(t: number): Held | undefined {
		const covering = this.covering(t);
		if (covering) return covering;
		let before: Held | undefined;
		for (const held of this.recent) if (held.sample.timestamp <= t) before = held;
		return before ?? this.recent[0];
	}

	private covering(t: number): Held | undefined {
		return this.recent.find(({ sample }) => t >= sample.timestamp && t < sampleEnd(sample));
	}

	private async request(requests: readonly { key: string; seconds: number }[]): Promise<void> {
		const opened = await this.sink;
		if (!opened || this.closed) return;
		for (const { key, seconds } of requests) {
			if (!Number.isNaN(seconds) && !this.covering(seconds)) this.wanted.set(key, seconds);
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
		// Views asking in the same turn are decoded together, earliest first, so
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
		const from = this.recent.at(-1)?.sample.timestamp;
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
			if (ahead && sampleEnd(ahead.sample) > t) return;
			const next = await this.samples?.next();
			if (!next || next.done) return;
			if (this.closed) {
				next.value.close();
				return;
			}
			this.recent.push({ id: this.library.newSampleId(), sample: next.value });
			while (this.recent.length > this.capacity) this.recent.shift()?.sample.close();
			this.onFrame();
		}
	}

	private async seek({ sink }: OpenVideo, t: number) {
		await this.samples?.return();
		for (const { sample } of this.recent) sample.close();
		this.recent = [];
		this.samples = sink.samples(t);
	}

	close() {
		this.closed = true;
		void this.samples?.return();
		for (const { sample } of this.recent) sample.close();
		this.recent = [];
		for (const view of this.views.values()) view.texture?.destroy();
		this.views.clear();
		this.input?.dispose();
	}
}

function sampleEnd(sample: MB.VideoSample): number {
	return sample.timestamp + sample.duration;
}

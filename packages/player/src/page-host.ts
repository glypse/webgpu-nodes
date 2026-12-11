import type { RendererKind } from "./exported";
import { FrameLoop } from "./frame-loop";
import { Renderer } from "./renderer";
import { PLAYER_VERSION } from "./version";
import { WebGl2Backend } from "./webgl2/backend";
import { WebGpuBackend } from "./webgpu/backend";

/** A renderer choice: `auto` takes WebGPU when the browser gives it, else WebGL 2. */
export type RendererChoice = "auto" | RendererKind;

/** What the host tells an element drawing with one of its renderers. */
export type PageMember = {
	/** The renderer is gone (its device or context was lost); the element draws again on the host's next one. */
	rendererLost(renderer: Renderer): void;
	/** The renderer reported `message`, about the media `source` when given, else about the device. */
	rendererError(renderer: Renderer, message: string, source: string | undefined): void;
};

/**
 * The state the elements of one page share: a renderer per API (one GPU device, or one WebGL 2
 * context), the animation loop that draws every element, the compiled programs and decoded
 * media of the renderers, and the files of the assets they read. A renderer is made when the
 * first element asks for it and is kept until the page's last element leaves.
 */
export class PageHost {
	/** Runs the draws of every member's player, on one animation frame. */
	readonly frames = new FrameLoop();
	private members = new Set<PageMember>();
	private renderers = new Map<RendererKind, Promise<Renderer>>();
	private live = new Set<Renderer>();
	private blobs = new Map<string, Blob>();
	private fetching = new Map<string, Promise<void>>();
	private drawn = 0;
	private disposed = false;

	/** `onEmpty` is told when the last member leaves and the host's GPU resources are freed. */
	constructor(private onEmpty: (host: PageHost) => void = () => undefined) {}

	/** Frames drawn on this page, since the host was made. */
	get framesDrawn(): number {
		return this.drawn;
	}

	join(member: PageMember) {
		this.members.add(member);
	}

	leave(member: PageMember) {
		if (!this.members.delete(member) || this.members.size > 0) return;
		this.disposed = true;
		for (const renderer of this.live) renderer.destroy();
		this.live.clear();
		this.renderers.clear();
		this.blobs.clear();
		this.fetching.clear();
		this.onEmpty(this);
	}

	/** Counts a frame drawn, which the members report once its GPU work has finished. */
	countFrame() {
		this.drawn += 1;
	}

	/** Whether `renderer` is one the host has yet to lose or free. */
	holds(renderer: Renderer): boolean {
		return this.live.has(renderer);
	}

	/**
	 * A renderer for the choice, among those the export was made for, the first of them that can
	 * be made. Throws when none can.
	 */
	async rendererFor(
		choice: RendererChoice,
		offered: readonly RendererKind[],
	): Promise<{ renderer: Renderer; kind: RendererKind }> {
		const wanted = (kind: RendererKind) =>
			offered.includes(kind) && (choice === "auto" || choice === kind);
		if (wanted("webgpu")) {
			try {
				return { renderer: await this.rendererOf("webgpu"), kind: "webgpu" };
			} catch (error) {
				if (choice === "webgpu") throw error;
			}
		}
		if (wanted("webgl2")) {
			return { renderer: await this.rendererOf("webgl2"), kind: "webgl2" };
		}
		throw new Error(
			`This project was exported for ${offered.join(" and ")}, so it can't be drawn with ${choice}.`,
		);
	}

	/**
	 * Fetches an export's assets once per page, and returns the media source (the asset's URL) of
	 * each asset ID. Elements reading the same file share its decoded media.
	 */
	async assetSources(
		assets: Readonly<Record<string, string>>,
		projectUrl: string,
	): Promise<Record<string, string>> {
		const entries = await Promise.all(
			Object.entries(assets).map(async ([id, path]) => {
				const url = new URL(path, projectUrl).href;
				await this.fetchAsset(url);
				return [id, url] as const;
			}),
		);
		return Object.fromEntries(entries);
	}

	private fetchAsset(url: string): Promise<void> {
		if (this.blobs.has(url)) return Promise.resolve();
		let fetching = this.fetching.get(url);
		if (!fetching) {
			fetching = fetch(url)
				.then(async (response) => {
					if (!response.ok)
						throw new Error(`Fetching ${url}: HTTP ${String(response.status)}`);
					this.blobs.set(url, await response.blob());
				})
				.finally(() => {
					this.fetching.delete(url);
				});
			this.fetching.set(url, fetching);
		}
		return fetching;
	}

	/** The page's renderer for an API, made on first use. A failure is kept, so it isn't retried. */
	private rendererOf(kind: RendererKind): Promise<Renderer> {
		const known = this.renderers.get(kind);
		if (known) return known;
		const made: Promise<Renderer> = makeRenderer(kind).then((renderer) => {
			if (this.disposed) {
				renderer.destroy();
				throw new Error("The page's GPU resources were freed while they were being made.");
			}
			this.live.add(renderer);
			renderer.media.setFiles((url) => this.blobs.get(url));
			renderer.onError = (message, source) => {
				for (const member of this.members) member.rendererError(renderer, message, source);
			};
			void renderer.lost.then(() => {
				this.lose(kind, made, renderer);
			});
			return renderer;
		});
		this.renderers.set(kind, made);
		return made;
	}

	/** Frees a lost renderer, and tells the members that drew with it. */
	private lose(kind: RendererKind, made: Promise<Renderer>, renderer: Renderer) {
		if (this.renderers.get(kind) !== made) return;
		this.renderers.delete(kind);
		this.live.delete(renderer);
		renderer.destroy();
		for (const member of this.members) member.rendererLost(renderer);
	}
}

async function makeRenderer(kind: RendererKind): Promise<Renderer> {
	return new Renderer(kind === "webgpu" ? await WebGpuBackend.create() : WebGl2Backend.create());
}

/** The global key of the page's host: only players of the same version share one. */
const HOST_KEY = `__webgpuNodesPageHost@${PLAYER_VERSION}`;

/** The page's host, made by the first member to join and freed when the last one leaves. */
export function joinPageHost(member: PageMember): PageHost {
	const scope = globalThis as unknown as Record<string, PageHost | undefined>;
	let host = scope[HOST_KEY];
	if (!host) {
		host = new PageHost((freed) => {
			if (scope[HOST_KEY] === freed) Reflect.deleteProperty(scope, HOST_KEY);
		});
		scope[HOST_KEY] = host;
	}
	host.join(member);
	return host;
}

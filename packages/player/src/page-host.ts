import type { Backend } from "./backend";
import type { RendererKind } from "./exported";
import { FrameLoop } from "./frame-loop";
import { readUrl } from "./read-url";
import { Renderer } from "./renderer";
import { PLAYER_VERSION } from "./version";

/** A renderer choice: `auto` takes WebGPU when the browser gives it, else WebGL 2. */
export type RendererChoice = "auto" | RendererKind;

/**
 * After a renderer is lost, the host makes one more, of whichever kind; a loss of that one within
 * this long, of any kind, is not answered with another. Each GPU process crash counts against the browser, and enough of
 * them make it turn the GPU off until it restarts.
 */
export const RETRY_AFTER_LOSS_MS = 5 * 60_000;

/** Losses this close together are one: a crash of the GPU process loses every device and context. */
export const SAME_LOSS_MS = 2000;

/**
 * The backends a page host can make, by renderer kind. An element entry passes the ones it
 * bundles, so the others aren't in its module graph.
 */
export type BackendMakers = Partial<Record<RendererKind, () => Promise<Backend>>>;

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
	/** When the last loss event began, by `Date.now()`. */
	private lostAt: number | undefined;
	/** Until when no renderer is made, by `Date.now()`. */
	private blockedUntil: number | undefined;

	/**
	 * `makers` are the backends the host can draw with. `onEmpty` is told when the last member
	 * leaves and the host's GPU resources are freed.
	 */
	constructor(
		readonly makers: BackendMakers,
		private onEmpty: (host: PageHost) => void = () => undefined,
	) {}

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
			this.makers[kind] !== undefined &&
			offered.includes(kind) &&
			(choice === "auto" || choice === kind);
		let failure: Error | undefined;
		if (wanted("webgpu")) {
			try {
				return { renderer: await this.rendererOf("webgpu"), kind: "webgpu" };
			} catch (error) {
				if (choice === "webgpu") throw error;
				failure = error instanceof Error ? error : new Error(String(error));
			}
		}
		if (wanted("webgl2")) {
			return { renderer: await this.rendererOf("webgl2"), kind: "webgl2" };
		}
		if (failure) throw failure;
		const available = Object.keys(this.makers).join(" and ");
		throw new Error(
			`This project was exported for ${offered.join(" and ")}, and this element draws with ${available}.`,
		);
	}

	/**
	 * Starts making the renderer the choice prefers, before the export's renderers are known, so its
	 * device is ready about when the export's file is read. A failure stays for `rendererFor`, which
	 * then takes the next renderer the export offers.
	 */
	prepare(choice: RendererChoice): void {
		const kind = (["webgpu", "webgl2"] as const).find(
			(known) => this.makers[known] !== undefined && (choice === "auto" || choice === known),
		);
		if (kind) this.rendererOf(kind).catch(() => undefined);
	}

	/**
	 * Reads an export's assets once per page, and returns the media source of each asset ID:
	 * `urlOf` gives the URL of an asset's path in the export. Elements reading the same file share
	 * its decoded media.
	 */
	async assetSources(
		assets: Readonly<Record<string, string>>,
		urlOf: (path: string) => string,
	): Promise<Record<string, string>> {
		const entries = await Promise.all(
			Object.entries(assets).map(async ([id, path]) => {
				const url = urlOf(path);
				await this.readAsset(url);
				return [id, url] as const;
			}),
		);
		return Object.fromEntries(entries);
	}

	private readAsset(url: string): Promise<void> {
		if (this.blobs.has(url)) return Promise.resolve();
		let fetching = this.fetching.get(url);
		if (!fetching) {
			fetching = readUrl(url)
				.then((blob) => {
					this.blobs.set(url, blob);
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
		const blocked = this.blockedUntil;
		if (blocked !== undefined) {
			if (Date.now() < blocked) {
				return Promise.reject(
					new Error(
						`The GPU was lost again soon after being made again, so it isn't made a third time: that could make the browser turn the GPU off. Reload the page to try again.`,
					),
				);
			}
			this.blockedUntil = undefined;
		}
		const make = this.makers[kind];
		if (!make) return Promise.reject(new Error(`This element has no ${kind} renderer.`));
		const made: Promise<Renderer> = make().then((backend) => {
			const renderer = new Renderer(backend);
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
		const now = Date.now();
		const before = this.lostAt;
		// One crash of the GPU process takes the page's GPU device and its WebGL 2 context together.
		if (before === undefined || now - before >= SAME_LOSS_MS) this.lostAt = now;
		if (
			before !== undefined &&
			now - before >= SAME_LOSS_MS &&
			now - before < RETRY_AFTER_LOSS_MS
		) {
			this.blockedUntil = before + RETRY_AFTER_LOSS_MS;
		}
		this.live.delete(renderer);
		renderer.destroy();
		for (const member of this.members) member.rendererLost(renderer);
	}
}

/**
 * The page's host for one set of renderers, made by the first member to join and freed when the last
 * one leaves. Elements bundling different renderers each get their own host, with the backends they
 * bundle; a host keeps one GPU device or WebGL 2 context per renderer.
 */
export function joinPageHost(member: PageMember, makers: BackendMakers): PageHost {
	const key = `__webgpuNodesPageHost@${PLAYER_VERSION}/${Object.keys(makers).sort().join("+")}`;
	const scope = globalThis as unknown as Record<string, PageHost | undefined>;
	let host = scope[key];
	if (!host) {
		host = new PageHost(makers, (freed) => {
			if (scope[key] === freed) Reflect.deleteProperty(scope, key);
		});
		scope[key] = host;
	}
	host.join(member);
	return host;
}

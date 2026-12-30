import type { ColorSpace, Prop, PropsSchema } from "$core";

import type { Backend } from "./backend";
import { CanvasTarget } from "./canvas";
import type { FrameInputs } from "./core";
import type { RendererKind } from "./exported";
import type { CameraProblem } from "./live/camera";
import { type LiveInputs, startLiveInputs } from "./live/provider";
import type { ElementTracking, ElementTrackingProblem } from "./live/tracking/element";
import type { TrackingUrls } from "./live/tracking/messages";
import { type BackendMakers, joinPageHost, type PageHost, type PageMember } from "./page-host";
import { Player } from "./player";
import { type LoadedProject, loadProject } from "./project";
import {
	attributeTextOf,
	isLive,
	propFromAttribute,
	type PropValue,
	uniformOf,
	uniformsOf,
} from "./props";
import { type CompiledPlan, type Renderer } from "./renderer";

/** The renderer an element asks for: `auto` takes WebGPU when the browser gives it, else WebGL 2. */
type ShaderRenderer = "auto" | "webgpu" | "webgl2";

/** The props schema a generated element declares, so the element imports only from the player. */
export type { PropsSchema };

const RENDERERS: readonly ShaderRenderer[] = ["auto", "webgpu", "webgl2"];

/**
 * What a finger that starts on the canvas does: `scroll` leaves the page's scrolling alone, which
 * ends the finger (`pointercancel`) as the page starts to scroll; `draw` keeps it, so the
 * project gets every move and the page doesn't scroll from the canvas.
 */
export type TouchChoice = "scroll" | "draw";

/** A positive number from an attribute's text, or `undefined` when it isn't one. */
function positive(text: string | null): number | undefined {
	const value = Number(text);
	return value > 0 && Number.isFinite(value) ? value : undefined;
}

/** Everything a started element holds: its own drawing, on the page's renderer. */
type Session = {
	renderer: Renderer;
	/** The media sources the plan reads. */
	sources: ReadonlySet<string>;
	plan: CompiledPlan;
	target: CanvasTarget;
	player: Player;
	observer: ResizeObserver;
	visibility: IntersectionObserver;
	kind: RendererKind;
	colorSpace: ColorSpace;
	/** The devices the plan's live values come from, while the element plays: none for a plan that reads none. */
	inputs?: LiveInputs;
	/** Gives the plan's cameras back, while they are open: the element plays and is on screen. */
	releaseCameras?: (keepPicture?: boolean) => void;
	/** Drops the picture left on show by cameras given back when the element paused. */
	dropPicture?: () => void;
	/** The plan's trackers, when it lists any: run while the element plays and is on screen (cameras). */
	tracking?: ElementTracking;
};

/** Element classes whose prop accessors are installed already. */
const installed = new WeakSet<typeof ShaderElement>();

/**
 * A Custom Element drawing an exported project. The entry modules (`$player/element`, `/element/webgpu`,
 * `/element/webgl2`) subclass it with the backends they bundle. A generated element module subclasses
 * an entry and sets its project file's URL, its player core's URL and its props:
 *
 *     import playerCoreUrl from "$player/wasm/base";
 *     export class MyShader extends ShaderElement {
 *       static readonly projectUrl = new URL("./project.bin", import.meta.url).href;
 *       static readonly playerCoreUrl = playerCoreUrl;
 *       static readonly props: PropsSchema = { props: [...] };
 *     }
 *     customElements.define("my-shader", MyShader);
 *
 * Each prop of the project is a property of the element; a live prop (a
 * uniform) can be written while drawing, and the others are read-only, as
 * their values are compiled into the shader. Scalar live props are also
 * attributes. The canvas draws the project while connected, and frees its GPU
 * drawing when disconnected. Elements on a page share its renderer, frame loop
 * and media, and an element that's scrolled out of view stops drawing. A project
 * that can't be drawn fires an `error` event and shows the element's children.
 */
export abstract class ShaderElement extends HTMLElement {
	/** The URL of the export's `project.bin`. */
	static readonly projectUrl: string;
	/** The URL of the player core binary the export's shader language and features need. */
	static readonly playerCoreUrl: string;
	/**
	 * The URL of each asset the export reads, by its path in `project.bin`. A path without one is
	 * resolved against `projectUrl`.
	 */
	static readonly assetUrls: Readonly<Record<string, string>> = {};
	/** The addresses of the tracking files, which an export that tracks a camera sets. */
	static readonly trackingUrls?: TrackingUrls;
	/** Each file tracker's points file, by the tracker's id in the plan. */
	static readonly pointUrls: Readonly<Record<string, string>> = {};
	/** The props of the project, which the element defines accessors for before the file loads. */
	static readonly props: PropsSchema;
	/** The backends the element can draw with, which its entry module sets. */
	static readonly backends: BackendMakers = {};
	/** What `touch` is without the attribute: the export's choice. */
	static readonly touch: TouchChoice = "scroll";

	static get observedAttributes(): string[] {
		const attributes = this.props.props
			.filter(isLive)
			.flatMap((prop) => (prop.attribute === undefined ? [] : [prop.attribute]));
		return [...attributes, "renderer", "pixel-ratio", "max-pixels", "touch"];
	}

	#canvas: HTMLCanvasElement;
	/** The renderer kind the canvas's context was made for: a canvas keeps its first context type. */
	#canvasKind: RendererKind | undefined;
	#values = new Map<string, PropValue>();
	#time = 0;
	#playing = true;
	#cameraProblem: CameraProblem | undefined;
	#trackingProblem: ElementTrackingProblem | undefined;
	#session: Session | undefined;
	/** Bumped whenever a start or stop begins, so a start that finishes late frees what it made. */
	#generation = 0;
	/** The attribute the element is writing, whose change it then ignores. */
	#reflecting: string | undefined;
	#host: PageHost | undefined;
	readonly #member: PageMember = {
		rendererLost: (renderer) => {
			if (this.#session?.renderer === renderer) this.#start();
		},
		rendererError: (renderer, message, source) => {
			const session = this.#session;
			if (session?.renderer !== renderer) return;
			if (source !== undefined && !session.sources.has(source)) return;
			this.#fail(message);
		},
	};

	constructor() {
		super();
		const root = this.attachShadow({ mode: "open" });
		root.innerHTML = `<style>
			:host { display: block; position: relative; }
			canvas { display: block; width: 100%; height: 100%; }
			slot { display: none; }
			:host([failed]) canvas { display: none; }
			:host([failed]) slot { display: block; }
		</style><canvas part="canvas"></canvas><slot></slot>`;
		this.#canvas = root.querySelector("canvas") ?? document.createElement("canvas");
		this.#applyTouch();
		ShaderElement.#installProps(new.target);
	}

	/** The renderer asked for: the `renderer` attribute, `auto` when absent or not one of the choices. */
	get renderer(): ShaderRenderer {
		const choice = this.getAttribute("renderer");
		return RENDERERS.find((r) => r === choice) ?? "auto";
	}

	set renderer(choice: ShaderRenderer) {
		this.setAttribute("renderer", choice);
	}

	/** The pixel ratio the canvas draws at, instead of the device's: `undefined` for the device's. */
	get pixelRatio(): number | undefined {
		return positive(this.getAttribute("pixel-ratio"));
	}

	set pixelRatio(value: number | undefined) {
		if (value === undefined) this.removeAttribute("pixel-ratio");
		else this.setAttribute("pixel-ratio", String(value));
	}

	/** The most pixels the canvas draws, which it shrinks to fit: `undefined` for no limit. */
	get maxPixels(): number | undefined {
		return positive(this.getAttribute("max-pixels"));
	}

	set maxPixels(value: number | undefined) {
		if (value === undefined) this.removeAttribute("max-pixels");
		else this.setAttribute("max-pixels", String(value));
	}

	/**
	 * What a finger that starts on the canvas does, from the `touch` attribute: `scroll` (the
	 * export's choice unless it said `draw`) leaves the page's scrolling alone, `draw` stops it.
	 * Only a project that reads Touch or the Cursor has any use for `draw`.
	 */
	get touch(): TouchChoice {
		const choice = this.getAttribute("touch");
		return choice === "scroll" || choice === "draw"
			? choice
			: (this.constructor as typeof ShaderElement).touch;
	}

	set touch(choice: TouchChoice | undefined) {
		if (choice === undefined) this.removeAttribute("touch");
		else this.setAttribute("touch", choice);
	}

	#applyTouch() {
		this.#canvas.style.touchAction = this.touch === "draw" ? "none" : "";
	}

	/** The renderer drawing the element, once it's drawing. */
	get drawnWith(): RendererKind | undefined {
		return this.#session?.kind;
	}

	/**
	 * Why the camera a Webcam node reads gives no picture (`refused`, `none`, `busy`, `insecure`,
	 * `policy` or `unsupported`), or `undefined` while it does. The picture is transparent until
	 * then; `cameraerror` is dispatched each time a problem is found.
	 */
	get cameraProblem(): CameraProblem | undefined {
		return this.#cameraProblem;
	}

	/**
	 * Why the plan's tracking can't run (`wasm`, `worker`, `files`, `points`, `memory` or `other`),
	 * with the sentence that says why, or `undefined` while it runs. `trackingerror` is dispatched
	 * each time a problem is found. The picture is drawn all the same, without the points.
	 */
	get trackingProblem(): ElementTrackingProblem | undefined {
		return this.#trackingProblem;
	}

	/** Whether frames advance with time. Starts playing. */
	get playing(): boolean {
		return this.#session ? this.#session.player.playing : this.#playing;
	}

	set playing(playing: boolean) {
		this.#playing = playing;
		if (playing) this.#session?.player.play();
		else this.#session?.player.pause();
		this.#syncInputs();
		this.#syncCameras();
	}

	/** The project time shown, in seconds. */
	get time(): number {
		return this.#session ? this.#session.player.now.time : this.#time;
	}

	play() {
		this.playing = true;
	}

	pause() {
		this.playing = false;
	}

	/** Shows the frame at `time` seconds of the project. */
	seek(time: number) {
		this.#time = time;
		this.#session?.player.seek(time);
	}

	connectedCallback() {
		this.#host = joinPageHost(
			this.#member,
			(this.constructor as typeof ShaderElement).backends,
		);
		this.#start();
	}

	disconnectedCallback() {
		this.#stop();
		const host = this.#host;
		this.#host = undefined;
		host?.leave(this.#member);
	}

	attributeChangedCallback(name: string, _old: string | null, value: string | null) {
		if (this.#reflecting === name) return;
		if (name === "renderer") {
			if (this.isConnected) this.#start();
			return;
		}
		if (name === "pixel-ratio" || name === "max-pixels") {
			this.#resize();
			return;
		}
		if (name === "touch") {
			this.#applyTouch();
			return;
		}
		const prop = this.#liveProp(name);
		const parsed = prop && propFromAttribute(prop, value);
		if (prop && parsed !== undefined) this.#write(prop, parsed);
	}

	/** Defines the accessors of the project's props on this element's class, once. */
	static #installProps(ctor: typeof ShaderElement) {
		if (installed.has(ctor)) return;
		installed.add(ctor);
		for (const prop of ctor.props.props) {
			const live = isLive(prop);
			Object.defineProperty(ctor.prototype, prop.name, {
				configurable: true,
				enumerable: true,
				get(this: ShaderElement): PropValue {
					return this.#values.get(prop.name) ?? prop.default;
				},
				// Compiled and unused props have no setter: assigning them throws in strict code.
				set: live
					? function (this: ShaderElement, given: PropValue) {
							// Frameworks set an attribute's text as the property: read it as the attribute is.
							const parsed =
								typeof given === "string" ? propFromAttribute(prop, given) : given;
							const value = parsed ?? given;
							this.#write(prop, value);
							this.#reflect(prop, value);
						}
					: undefined,
			});
		}
	}

	#liveProp(attribute: string): Prop | undefined {
		return this.#props().props.find((p) => isLive(p) && p.attribute === attribute);
	}

	#props(): PropsSchema {
		return (this.constructor as typeof ShaderElement).props;
	}

	/** Stores a live prop's value, validating its shape first, and writes it to the plan if drawing. */
	#write(prop: Prop, value: PropValue) {
		const uniform = uniformOf(prop, value);
		this.#values.set(prop.name, value);
		if (prop.binding.kind !== "uniform") return;
		this.#session?.plan.updateUniforms({ [prop.binding.name]: uniform });
		this.#session?.player.invalidate();
	}

	#reflect(prop: Prop, value: PropValue) {
		if (prop.attribute === undefined) return;
		const text = attributeTextOf(value);
		this.#reflecting = prop.attribute;
		try {
			if (text === null) this.removeAttribute(prop.attribute);
			else if (this.getAttribute(prop.attribute) !== text)
				this.setAttribute(prop.attribute, text);
		} finally {
			this.#reflecting = undefined;
		}
	}

	/** Stops the session, if any, and starts one again on the page's renderer. */
	#start() {
		this.#stop();
		const host = this.#host;
		if (!host) return;
		const generation = this.#generation;
		void this.#create(host, generation).catch((error: unknown) => {
			if (generation === this.#generation) this.#fail(messageOf(error));
		});
	}

	/**
	 * Makes the session for the project file, unless the element has been stopped or restarted meanwhile.
	 * The page's renderer is started and the project file read at once, and the assets are read as soon
	 * as the file names them: the plan compiles while they load.
	 */
	async #create(host: PageHost, generation: number) {
		const live = () => generation === this.#generation;
		const url = (this.constructor as typeof ShaderElement).projectUrl;
		const { playerCoreUrl, assetUrls } = this.constructor as typeof ShaderElement;
		// The file's requests go out first: making a renderer can block the page while it's set up.
		const loading = loadProject(url, playerCoreUrl);
		host.prepare(this.renderer);
		const project = await loading;
		if (!live()) {
			project.core.destroy();
			return;
		}
		const sources = host.assetSources(
			project.meta.assets,
			(path) => assetUrls[path] ?? new URL(path, project.url).href,
		);
		// A failure is raised where the plan waits for the sources, or in #make, once; it's never unhandled.
		sources.catch(() => undefined);
		let picked: { renderer: Renderer; kind: RendererKind };
		try {
			picked = await host.rendererFor(this.renderer, project.meta.renderers);
		} catch (error) {
			project.core.destroy();
			throw error;
		}
		const { renderer, kind } = picked;
		if (!live()) {
			project.core.destroy();
			return;
		}
		await this.#make(host, project, renderer, kind, sources, live);
	}

	async #make(
		host: PageHost,
		project: LoadedProject,
		renderer: Renderer,
		kind: RendererKind,
		sources: Promise<Record<string, string>>,
		live: () => boolean,
	) {
		let plan: CompiledPlan;
		try {
			// An export's canvas is drawn with its last pass directly, its variant compiled with the plan;
			// the editor's preview isn't.
			plan = await renderer.compile(
				{ ...project.plan, player: project.core, sources },
				{ direct: { colorSpace: project.meta.colorSpace, premultiply: true } },
			);
			const tracking =
				plan.trackers.length > 0 ? await this.#makeTracking(plan, renderer) : undefined;
			if (!live()) {
				tracking?.stop();
				plan.destroy();
				return;
			}
			this.#makeSession(
				host,
				project,
				renderer,
				kind,
				plan,
				new Set(Object.values(await sources)),
				tracking,
			);
		} catch (error) {
			project.core.destroy();
			throw error;
		}
	}

	/**
	 * The tracking of a plan that lists trackers, made once its module has loaded. Its points files
	 * and tracking files are the element's statics; a problem is told by `trackingerror`.
	 */
	async #makeTracking(
		plan: CompiledPlan,
		renderer: Renderer,
	): Promise<ElementTracking | undefined> {
		const module = await import("./live/tracking/element").catch(() => undefined);
		if (!module) {
			this.#setTrackingProblem({
				problem: "files",
				message: "The tracking's code couldn't be loaded. Reload the page to try again.",
			});
			return undefined;
		}
		const { ElementTracking: Tracking } = module;
		const { trackingUrls, pointUrls } = this.constructor as typeof ShaderElement;
		return new Tracking({
			plan,
			media: renderer.media,
			urls: trackingUrls,
			pointUrls,
			changed: () => {
				this.#session?.player.invalidate();
			},
			problem: (problem) => {
				this.#setTrackingProblem(problem);
			},
		});
	}

	#setTrackingProblem(problem: ElementTrackingProblem | undefined) {
		this.#trackingProblem = problem;
		if (problem) this.dispatchEvent(new CustomEvent("trackingerror", { detail: problem }));
	}

	#makeSession(
		host: PageHost,
		project: LoadedProject,
		renderer: Renderer,
		kind: RendererKind,
		plan: CompiledPlan,
		sources: ReadonlySet<string>,
		tracking: ElementTracking | undefined,
	) {
		plan.setUniforms({
			...project.plan.uniforms,
			...uniformsOf(project.meta.props.props, this.#values),
		});
		if (this.#canvasKind !== undefined && this.#canvasKind !== kind) this.#replaceCanvas();
		this.#canvasKind = kind;
		const target = new CanvasTarget(renderer, this.#canvas);
		const player = new Player(
			project.clock,
			project.meta.timing,
			(frame) => this.#draw(host, frame, plan, target, renderer.backend),
			host.frames,
		);
		const observer = new ResizeObserver(() => {
			this.#resize();
		});
		const visibility = new IntersectionObserver((entries) => {
			const last = entries[entries.length - 1];
			if (last) player.shown = last.isIntersecting;
			this.#syncCameras();
		});
		this.#session = {
			renderer,
			sources,
			plan,
			target,
			player,
			observer,
			visibility,
			kind,
			colorSpace: project.meta.colorSpace,
			tracking,
		};
		this.#resize();
		observer.observe(this);
		visibility.observe(this);
		player.seek(this.#time);
		if (this.#playing) player.play();
		this.#syncInputs();
		this.#syncCameras();
		// The renderer may have been lost while the session was being made, after its loss was told.
		if (!host.holds(renderer)) this.#start();
	}

	/**
	 * Starts the devices the plan's live values come from while the element plays, and stops them
	 * (removing their listeners) while it doesn't. A paused element keeps the last values it saw.
	 */
	#syncInputs() {
		const session = this.#session;
		if (!session || session.plan.liveNames.length === 0) return;
		if (!session.player.playing) {
			session.inputs?.stop();
			return;
		}
		if (session.inputs?.running) return;
		// Nothing draws for a change while the element is paused, so nothing listens for one.
		session.inputs = startLiveInputs(session.plan.liveNames, {
			canvas: () => this.#canvas,
			changed: () => undefined,
		});
		session.plan.setLiveSource(session.inputs?.source);
	}

	/**
	 * Opens the plan's cameras, which is when the browser asks permission, while the element plays
	 * and is on screen, and gives them back (the camera's light goes off) when it is paused, scrolled
	 * out of view or removed. Paused, it keeps showing the last picture. A problem is told by `cameraerror`, and stays as `cameraProblem`.
	 */
	#syncCameras() {
		const session = this.#session;
		if (!session) return;
		const wanted = session.player.playing && session.player.shown;
		session.tracking?.sync(wanted);
		if (!wanted) {
			if (!session.releaseCameras) return;
			session.releaseCameras(true);
			session.dropPicture = session.releaseCameras;
			session.releaseCameras = undefined;
			return;
		}
		if (session.releaseCameras || session.plan.cameras.length === 0) return;
		session.releaseCameras = session.plan.useCameras((notice) => {
			if (this.#session !== session) return;
			this.#cameraProblem = notice?.problem;
			if (notice) {
				this.dispatchEvent(
					new CustomEvent("cameraerror", {
						detail: { problem: notice.problem, message: notice.message },
					}),
				);
			}
		});
	}

	/** Swaps in a fresh canvas, for a renderer whose context type the current canvas doesn't have. */
	#replaceCanvas() {
		const canvas = document.createElement("canvas");
		canvas.part = "canvas";
		this.#canvas.replaceWith(canvas);
		this.#canvas = canvas;
		this.#applyTouch();
	}

	/** Stops the session, if any, and cancels a start still waiting. */
	#stop() {
		this.#generation += 1;
		const session = this.#session;
		this.#session = undefined;
		this.toggleAttribute("failed", false);
		if (!session) return;
		session.inputs?.stop();
		session.releaseCameras?.();
		session.dropPicture?.();
		session.tracking?.stop();
		this.#cameraProblem = undefined;
		this.#trackingProblem = undefined;
		session.observer.disconnect();
		session.visibility.disconnect();
		session.player.destroy();
		session.target.destroy();
		session.plan.destroy();
	}

	/** Stops drawing and shows the children, with an `error` event saying why. */
	#fail(message: string) {
		this.#stop();
		this.toggleAttribute("failed", true);
		this.dispatchEvent(new CustomEvent("error", { detail: { message } }));
	}

	#resize() {
		const session = this.#session;
		if (!session) return;
		const { width, height } = this.#canvas.getBoundingClientRect();
		let scale = this.pixelRatio ?? (globalThis.devicePixelRatio || 1);
		const pixels = width * height * scale * scale;
		const max = this.maxPixels ?? Infinity;
		// A shrink rounds its sides down, so the canvas never has more pixels than the limit.
		const round = pixels > max ? Math.floor : Math.round;
		scale *= Math.min(1, Math.sqrt(max / pixels));
		// A side stays at least one pixel, unless the element has no size yet: the canvas can't present at zero.
		const side = (css: number) => Math.max(css && 1, round(css * scale));
		const size = { width: side(width), height: side(height) };
		if (session.target.configure(size, session.colorSpace)) session.player.invalidate();
	}

	#draw(
		host: PageHost,
		frame: FrameInputs,
		plan: CompiledPlan,
		target: CanvasTarget,
		backend: Backend,
	): Promise<void> {
		const session = this.#session;
		if (session?.plan === plan) {
			session.inputs?.advance(frame.frame, session.player.playing);
			session.tracking?.draw(frame);
		}
		return target
			.render(plan, frame)
			.then((submitted) => (submitted ? backend.done() : undefined))
			.then(() => {
				host.countFrame();
			});
	}
}

function messageOf(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

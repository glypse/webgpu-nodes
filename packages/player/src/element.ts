import type { Prop } from "$core";

import type { Backend } from "./backend";
import { CanvasTarget } from "./canvas";
import type { FrameInputs, PlayerClock, PlayerCore } from "./core";
import { type ExportedProject, type RendererKind } from "./exported";
import { Player } from "./player";
import {
	attributeTextOf,
	isLive,
	propFromAttribute,
	type PropValue,
	uniformOf,
	uniformsOf,
} from "./props";
import { type CompiledPlan, Renderer } from "./renderer";
import { WebGl2Backend } from "./webgl2/backend";
import { WebGpuBackend } from "./webgpu/backend";

/** The player core an element draws a project with, and the clock playing it. */
export type PlayerSource = { core: PlayerCore; clock: PlayerClock };

/** Makes the player core of a project, from its export. */
export type PlayerLoader = (project: ExportedProject) => Promise<PlayerSource>;

/** The renderer an element asks for: `auto` takes WebGPU when the browser gives it, else WebGL 2. */
export type ShaderRenderer = "auto" | "webgpu" | "webgl2";

const RENDERERS: readonly ShaderRenderer[] = ["auto", "webgpu", "webgl2"];

/** Everything a started element holds on the GPU. */
type Session = {
	renderer: Renderer;
	plan: CompiledPlan;
	target: CanvasTarget;
	player: Player;
	observer: ResizeObserver;
	kind: RendererKind;
};

/** Element classes whose prop accessors are installed already. */
const installed = new WeakSet<typeof ShaderElement>();

/**
 * A Custom Element drawing an exported project. A generated element.ts
 * subclasses it and sets `project`:
 *
 *     export class MyShader extends ShaderElement {
 *       static readonly project = project;
 *     }
 *     customElements.define("my-shader", MyShader);
 *
 * Each prop of the project is a property of the element; a live prop (a
 * uniform) can be written while drawing, and the others are read-only, as
 * their values are compiled into the shader. Scalar live props are also
 * attributes. The canvas draws the project while connected, and frees its GPU
 * resources when disconnected. A project that can't be drawn fires an `error`
 * event and shows the element's children.
 */
export abstract class ShaderElement extends HTMLElement {
	static readonly project: ExportedProject;
	/** Makes the player core the project draws with; an element can't draw without one. */
	static loadPlayer?: PlayerLoader;

	static get observedAttributes(): string[] {
		const attributes = this.project.props.props
			.filter(isLive)
			.flatMap((prop) => (prop.attribute === undefined ? [] : [prop.attribute]));
		return [...attributes, "renderer"];
	}

	#canvas: HTMLCanvasElement;
	#values = new Map<string, PropValue>();
	#time = 0;
	#playing = true;
	#session: Session | undefined;
	/** Bumped whenever a start or stop begins, so a start that finishes late frees what it made. */
	#generation = 0;
	/** The attribute the element is writing, whose change it then ignores. */
	#reflecting: string | undefined;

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

	/** The renderer drawing the element, once it's drawing. */
	get drawnWith(): RendererKind | undefined {
		return this.#session?.kind;
	}

	/** Whether frames advance with time. Starts playing. */
	get playing(): boolean {
		return this.#session ? this.#session.player.playing : this.#playing;
	}

	set playing(playing: boolean) {
		this.#playing = playing;
		if (playing) this.#session?.player.play();
		else this.#session?.player.pause();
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
		this.#start();
	}

	disconnectedCallback() {
		this.#stop();
	}

	attributeChangedCallback(name: string, _old: string | null, value: string | null) {
		if (this.#reflecting === name) return;
		if (name === "renderer") {
			if (this.isConnected) this.#start();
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
		for (const prop of ctor.project.props.props) {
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
		return this.#project().props.props.find((p) => isLive(p) && p.attribute === attribute);
	}

	#project(): ExportedProject {
		return (this.constructor as typeof ShaderElement).project;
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

	#start() {
		this.#stop();
		const generation = this.#generation;
		const project = this.#project();
		void this.#create(project, generation).catch((error: unknown) => {
			if (generation === this.#generation) this.#fail(messageOf(error));
		});
	}

	/** Makes the session for `project`, unless the element has been stopped or restarted meanwhile. */
	async #create(project: ExportedProject, generation: number) {
		const { renderer, kind } = await createRenderer(this.renderer, project.renderers);
		const live = () => generation === this.#generation;
		try {
			await this.#make(project, renderer, kind, live);
		} catch (error) {
			renderer.destroy();
			throw error;
		}
	}

	async #make(
		project: ExportedProject,
		renderer: Renderer,
		kind: RendererKind,
		live: () => boolean,
	) {
		const loader = (this.constructor as typeof ShaderElement).loadPlayer;
		if (!loader) throw new Error("This element has no player core to draw with.");
		const files = await loadAssets(project.assets);
		if (!live()) {
			renderer.destroy();
			return;
		}
		const source = await loader(project);
		if (!live()) {
			source.core.destroy();
			renderer.destroy();
			return;
		}
		const plan = await renderer.compile({ ...project.plan, player: source.core });
		if (!live()) {
			plan.destroy();
			renderer.destroy();
			return;
		}
		renderer.media.setFiles((id) => files.get(id));
		renderer.onError = (message) => {
			if (live()) this.#fail(message);
		};
		plan.setUniforms({
			...project.plan.uniforms,
			...uniformsOf(project.props.props, this.#values),
		});
		const target = new CanvasTarget(renderer, this.#canvas);
		const player = new Player(source.clock, project.timing, (frame) =>
			this.#draw(frame, plan, target, renderer.backend),
		);
		const observer = new ResizeObserver(() => {
			this.#resize();
		});
		this.#session = { renderer, plan, target, player, observer, kind };
		this.#resize();
		observer.observe(this);
		player.seek(this.#time);
		if (this.#playing) player.play();
	}

	/** Frees the session, if any, and cancels a start still waiting. */
	#stop() {
		this.#generation += 1;
		const session = this.#session;
		this.#session = undefined;
		this.toggleAttribute("failed", false);
		if (!session) return;
		session.observer.disconnect();
		session.player.destroy();
		session.target.destroy();
		session.plan.destroy();
		session.renderer.destroy();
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
		const scale = globalThis.devicePixelRatio || 1;
		const size = { width: Math.round(width * scale), height: Math.round(height * scale) };
		if (session.target.configure(size, this.#project().colorSpace)) session.player.invalidate();
	}

	#draw(
		frame: FrameInputs,
		plan: CompiledPlan,
		target: CanvasTarget,
		backend: Backend,
	): Promise<void> {
		return target.render(plan, frame).then(() => backend.done());
	}
}

/** A renderer for the choice, among those the project was exported for. Throws when none is available. */
async function createRenderer(
	choice: ShaderRenderer,
	renderers: readonly RendererKind[],
): Promise<{ renderer: Renderer; kind: RendererKind }> {
	const offered = (kind: RendererKind) =>
		renderers.includes(kind) && (choice === "auto" || choice === kind);
	if (offered("webgpu")) {
		try {
			const renderer = new Renderer(await WebGpuBackend.create());
			return { renderer, kind: "webgpu" };
		} catch (error) {
			if (choice === "webgpu") throw error;
		}
	}
	if (offered("webgl2")) {
		return {
			renderer: new Renderer(WebGl2Backend.create()),
			kind: "webgl2",
		};
	}
	throw new Error(
		`This project was exported for ${renderers.join(" and ")}, so it can't be drawn with ${choice}.`,
	);
}

async function loadAssets(assets: ExportedProject["assets"]): Promise<Map<string, Blob>> {
	const entries = await Promise.all(
		Object.entries(assets).map(async ([id, url]): Promise<[string, Blob]> => {
			const response = await fetch(url);
			if (!response.ok) throw new Error(`Fetching ${url}: HTTP ${String(response.status)}`);
			return [id, await response.blob()];
		}),
	);
	return new Map(entries);
}

function messageOf(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

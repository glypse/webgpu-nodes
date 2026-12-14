import { invoke } from "@tauri-apps/api/core";

type Mode = "a" | "b" | "c";

interface Rect {
	x: number;
	y: number;
	w: number;
	h: number;
}

interface PaneReport {
	rect: Rect;
	dpr: number;
	viewportW: number;
	viewportH: number;
}

interface Config {
	mode: Mode;
	platform: string;
	/** `SPIKE_SWEEP`: the scripted resize test, or null. */
	sweep: "pane" | "window" | null;
}

interface FrameSample {
	t: number;
	intervalMs: number;
}

interface Applied {
	t: number;
	rect: Rect;
}

interface Info {
	adapter: string;
	backend: string;
	surfaceFormat: string;
	surfaceFormats: string[];
	alphaMode: string;
	layerColourSpace: string;
	surfacePx: [number, number];
	surfaceScale: number;
	pageInsetPt: number;
	colour: string;
	note: string;
}

interface Snapshot {
	frames: FrameSample[];
	applied: Applied[];
	frameP50Ms: number | null;
	frameP95Ms: number | null;
	pointerEvents: number;
	lastPointer: string | null;
	error: string | null;
	info: Info;
}

interface DomSample {
	t: number;
	rect: Rect;
}

/** How much history the overlay keeps for matching native frames with DOM rectangles. */
const HISTORY_MS = 30_000;
/** The window the overlay's summary statistics are computed over. */
const WINDOW_MS = 15_000;
/** One sweep cycle of the pane (`SPIKE_SWEEP=pane`), and of the window (in Rust). */
const SWEEP_PERIOD_S = 6;

const root = document.documentElement;
const pane = requireElement("pane");
const splitter = requireElement("splitter");
const overlay = requireElement("overlay");
const modeLabel = requireElement("mode-label");
const toolbarNote = requireElement("toolbar-note");
const pointerNote = requireElement("pointer-note");

const domLog: DomSample[] = [];
const frameLog: FrameSample[] = [];
const appliedLog: Applied[] = [];
let lastSent: PaneReport | null = null;
let since = 0;
let mode: Mode = "a";
let snapshot: Snapshot | null = null;
let platform = "";

function requireElement(id: string): HTMLElement {
	const element = document.getElementById(id);
	if (!element) throw new Error(`missing #${id}`);
	return element;
}

function sameRect(a: Rect, b: Rect): boolean {
	return a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
}

function trim<T extends { t: number }>(log: T[], now: number): void {
	while (log.length > 0 && log[0].t < now - HISTORY_MS) log.shift();
}

/** The newest DOM sample at or before `t`, or undefined. */
function domAt(t: number): DomSample | undefined {
	for (let i = domLog.length - 1; i >= 0; i--) {
		if (domLog[i].t <= t) return domLog[i];
	}
	return undefined;
}

function latestApplied(t: number): Applied | undefined {
	for (let i = appliedLog.length - 1; i >= 0; i--) {
		if (appliedLog[i].t <= t) return appliedLog[i];
	}
	return undefined;
}

function percentile(values: number[], p: number): number | null {
	if (values.length === 0) return null;
	const sorted = [...values].sort((a, b) => a - b);
	const index = Math.min(sorted.length, Math.max(1, Math.ceil(p * sorted.length))) - 1;
	return sorted[index];
}

function fmt(value: number | null, digits = 1): string {
	return value === null ? "-" : value.toFixed(digits);
}

/**
 * Lag and pixel error between the DOM pane and the native rectangle.
 *
 * Lag: for each rectangle the native side started drawing with, the time since the DOM
 * first showed that rectangle, and the frames rendered in between. Error: for each native
 * frame, the largest difference between its rectangle and the DOM's at the same instant.
 * Both use this page's clock against the native side's epoch milliseconds.
 */
function syncMetrics(now: number): {
	lags: number[];
	framesBehind: number[];
	errors: number[];
	unmatched: number;
} {
	const from = now - WINDOW_MS;
	const lags: number[] = [];
	const framesBehind: number[] = [];
	let unmatched = 0;
	for (const change of appliedLog) {
		if (change.t < from) continue;
		let match: DomSample | undefined;
		for (let i = domLog.length - 1; i >= 0; i--) {
			const sample = domLog[i];
			if (sample.t > change.t) continue;
			if (sameRect(sample.rect, change.rect)) {
				match = sample;
				break;
			}
		}
		if (!match) {
			unmatched++;
			continue;
		}
		lags.push(change.t - match.t);
		framesBehind.push(frameLog.filter((f) => f.t > match.t && f.t <= change.t).length);
	}

	const errors: number[] = [];
	for (const frame of frameLog) {
		if (frame.t < from) continue;
		const native = latestApplied(frame.t);
		const dom = domAt(frame.t);
		if (!native || !dom) continue;
		errors.push(
			Math.max(
				Math.abs(native.rect.x - dom.rect.x),
				Math.abs(native.rect.y - dom.rect.y),
				Math.abs(native.rect.w - dom.rect.w),
				Math.abs(native.rect.h - dom.rect.h),
			),
		);
	}
	return { lags, framesBehind, errors, unmatched };
}

function paneReport(): PaneReport {
	const box = pane.getBoundingClientRect();
	return {
		rect: { x: box.left, y: box.top, w: box.width, h: box.height },
		dpr: window.devicePixelRatio,
		viewportW: window.innerWidth,
		viewportH: window.innerHeight,
	};
}

function sameReport(a: PaneReport, b: PaneReport): boolean {
	return (
		sameRect(a.rect, b.rect) &&
		a.dpr === b.dpr &&
		a.viewportW === b.viewportW &&
		a.viewportH === b.viewportH
	);
}

/** Samples the pane every frame and sends it to the native side when it moves. */
function frameTick(): void {
	const now = Date.now();
	const report = paneReport();
	domLog.push({ t: now, rect: report.rect });
	trim(domLog, now);
	if (!lastSent || !sameReport(lastSent, report)) {
		lastSent = report;
		void invoke("set_pane", { report });
	}
	requestAnimationFrame(frameTick);
}

function renderOverlay(now: number): void {
	if (!snapshot) return;
	const { info } = snapshot;
	const metrics = syncMetrics(now);
	const windowFrames = frameLog.filter((f) => f.t >= now - WINDOW_MS);
	const rows: [string, string][] = [
		["mode", mode.toUpperCase()],
		["platform", platform],
		["device pixel ratio", window.devicePixelRatio.toFixed(2)],
		["viewport (css px)", `${window.innerWidth} x ${window.innerHeight}`],
		["surface (px)", info.surfacePx.join(" x ")],
		["surface scale", info.surfaceScale > 0 ? info.surfaceScale.toFixed(3) : "-"],
		["page top inset (pt)", fmt(info.pageInsetPt)],
		[
			"native frame p50 / p95 (ms)",
			`${fmt(snapshot.frameP50Ms)} / ${fmt(snapshot.frameP95Ms)}`,
		],
		["frames in window", String(windowFrames.length)],
		[
			"sync lag p50 / p95 (ms)",
			`${fmt(percentile(metrics.lags, 0.5))} / ${fmt(percentile(metrics.lags, 0.95))}`,
		],
		[
			"frames behind (max)",
			metrics.framesBehind.length ? String(Math.max(...metrics.framesBehind)) : "-",
		],
		[
			"px error max / p95",
			`${fmt(Math.max(0, ...metrics.errors))} / ${fmt(percentile(metrics.errors, 0.95))}`,
		],
		["unmatched changes", String(metrics.unmatched)],
		["adapter", info.adapter || "-"],
		["backend", info.backend || "-"],
		["surface format", info.surfaceFormat || "-"],
		["surface formats", info.surfaceFormats.join(", ") || "-"],
		["alpha mode", info.alphaMode || "-"],
		["layer colour space", info.layerColourSpace || "-"],
		["project colour", info.colour || "-"],
		["pointer events", String(snapshot.pointerEvents)],
		["last pointer", snapshot.lastPointer ?? "-"],
		["error", snapshot.error ?? "none"],
	];
	overlay.replaceChildren(
		...rows.flatMap(([label, value]) => {
			const dt = document.createElement("dt");
			dt.textContent = label;
			const dd = document.createElement("dd");
			dd.textContent = value;
			return [dt, dd];
		}),
	);
}

async function pollStats(): Promise<void> {
	try {
		const next = await invoke<Snapshot>("stats_snapshot", { since });
		snapshot = next;
		for (const frame of next.frames) {
			frameLog.push(frame);
			since = Math.max(since, frame.t);
		}
		for (const change of next.applied) appliedLog.push(change);
		const now = Date.now();
		trim(frameLog, now);
		trim(appliedLog, now);
		renderOverlay(now);
		if (next.lastPointer) pointerNote.textContent = next.lastPointer;
	} catch (error) {
		toolbarNote.textContent = `stats: ${String(error)}`;
	}
}

function setMode(next: Mode): void {
	mode = next;
	root.dataset.mode = next;
	document.body.dataset.mode = next;
	modeLabel.textContent = `mode ${next.toUpperCase()}`;
	for (const button of document.querySelectorAll<HTMLButtonElement>("#modes button")) {
		button.setAttribute("aria-pressed", String(button.dataset.mode === next));
	}
}

function wirePointer(): void {
	for (const type of ["pointerdown", "pointermove", "pointerup"] as const) {
		pane.addEventListener(type, (event) => {
			void invoke("pointer", { x: event.clientX, y: event.clientY, kind: type });
		});
	}
}

/** Sets the pane's width, clamped the same way for a drag and for the sweep. */
function setPaneWidth(width: number): void {
	const clamped = Math.min(Math.max(Math.round(width), 200), window.innerWidth - 320);
	root.style.setProperty("--pane-w", `${clamped}px`);
}

/** Moves the splitter by itself, through `setPaneWidth`, between about 25% and 70% of the window. */
function startPaneSweep(): void {
	const start = performance.now();
	const step = (now: number): void => {
		const t = (now - start) / 1000;
		const share = 0.475 - 0.225 * Math.cos((2 * Math.PI * t) / SWEEP_PERIOD_S);
		setPaneWidth(window.innerWidth * share);
		requestAnimationFrame(step);
	};
	requestAnimationFrame(step);
}

function wireSplitter(): void {
	let dragging = false;
	splitter.addEventListener("pointerdown", (event) => {
		dragging = true;
		splitter.setPointerCapture(event.pointerId);
		splitter.classList.add("dragging");
	});
	splitter.addEventListener("pointermove", (event) => {
		if (!dragging) return;
		setPaneWidth(window.innerWidth - event.clientX - 3);
	});
	const end = (): void => {
		dragging = false;
		splitter.classList.remove("dragging");
	};
	splitter.addEventListener("pointerup", end);
	splitter.addEventListener("pointercancel", end);
}

function wireModes(): void {
	for (const button of document.querySelectorAll<HTMLButtonElement>("#modes button")) {
		button.addEventListener("click", () => {
			const next = button.dataset.mode as Mode;
			if (next === mode) return;
			toolbarNote.textContent = `restarting in mode ${next.toUpperCase()}...`;
			void invoke("switch_mode", { mode: next }).catch((error: unknown) => {
				toolbarNote.textContent = `switch failed: ${String(error)}`;
			});
		});
	}
}

async function start(): Promise<void> {
	const config = await invoke<Config>("config");
	setMode(config.mode);
	platform = config.platform;
	wirePointer();
	wireSplitter();
	wireModes();
	requestAnimationFrame(frameTick);
	if (config.sweep === "pane") startPaneSweep();
	setInterval(() => void pollStats(), 250);
	void pollStats();
}

void start();

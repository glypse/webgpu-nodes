/** The preview's canvas, as the clock hooks find it. */
const PREVIEW = '[aria-label="Preview"] canvas';

/**
 * Notes, in `window.__frames`, what the preview's 2D canvas (what a WebGL 2 renderer presents
 * with) shows: after each frame the test steps, and otherwise each picture `drawImage` gives the
 * canvas `window.__isTarget(canvas)` says is the one watched. A note is the project time, the
 * centre pixel, the pixels at an eighth and seven eighths of the width and the sum of a grid of
 * them. Also the listeners on the window a cursor needs (`window.__listening`), the
 * requests for a camera and its live tracks, and `window.__drive`, which moves the pointer over
 * the canvas for a number of frames the test steps: a press at 20 held to 28, a click that is down and
 * up in one task at 45, two of them at 60.
 */
export const RECORD = `window.__frames = [];
window.__isTarget = () => false;
window.__drawn = [];
window.__watchDraws = () => {
	const preview = window.wgn.preview;
	if (preview.__watched) return;
	preview.__watched = true;
	const draw = preview.draw.bind(preview);
	preview.draw = (frame) => {
		window.__drawn.push(frame.time);
		const done = draw(frame);
		if (done) window.__inFlight.push(done);
		return done;
	};
};
/** Notes what canvas shows, with the project's time. */
const note = (canvas, context) => {
	const w = canvas.width, h = canvas.height;
	const at = (x, y) => [...context.getImageData(x, y, 1, 1).data].slice(0, 3);
	let sum = 0;
	for (let i = 0; i < 8; i++) for (let j = 0; j < 8; j++) sum += at(((i + 0.5) * w / 8) | 0, ((j + 0.5) * h / 8) | 0).reduce((a, b) => a + b, 0);
	window.__frames.push([window.wgn.preview.time, ...at(w >> 1, h >> 1), ...at(w >> 3, h >> 1), ...at((7 * w) >> 3, h >> 1), sum]);
};
const draw = CanvasRenderingContext2D.prototype.drawImage;
CanvasRenderingContext2D.prototype.drawImage = function (...args) {
	const result = draw.apply(this, args);
	const canvas = this.canvas;
	if (!window.__manual && canvas.width > 0 && window.__isTarget(canvas)) note(canvas, this);
	return result;
};
const WATCHED = /^(pointer|wheel|blur)/;
const listeners = new Set();
const add = EventTarget.prototype.addEventListener;
EventTarget.prototype.addEventListener = function (type, callback, options) {
	if (this === window && WATCHED.test(type)) listeners.add(type + ":" + String(callback));
	return add.call(this, type, callback, options);
};
const remove = EventTarget.prototype.removeEventListener;
EventTarget.prototype.removeEventListener = function (type, callback, options) {
	if (this === window && WATCHED.test(type)) listeners.delete(type + ":" + String(callback));
	return remove.call(this, type, callback, options);
};
window.__listening = () => listeners.size;
window.__asked = 0;
window.__streams = [];
const devices = navigator.mediaDevices;
const real = devices.getUserMedia.bind(devices);
devices.getUserMedia = async (constraints) => {
	window.__asked += 1;
	const stream = await real(constraints);
	window.__streams.push(stream);
	return stream;
};
window.__open = () => window.__streams.flatMap((s) => s.getTracks()).filter((t) => t.readyState === "live").length;
window.__pointer = (type, x, y, buttons) => window.dispatchEvent(new PointerEvent(type, { clientX: x, clientY: y, buttons, isPrimary: true, pointerType: "mouse", bubbles: true, cancelable: true }));
window.__input = (n) => {
	const box = window.__box;
	const y = (box.top + box.bottom) / 2;
	const x = box.left + box.width * (0.15 + 0.3 * (1 + Math.sin(n / 9 + window.__phase)) / 2);
	const click = () => { window.__pointer("pointerdown", x, y, 1); window.__pointer("pointerup", x, y, 0); };
	window.__pointer("pointermove", x, y, n >= 20 && n < 28 ? 1 : 0);
	if (n === 20) window.__pointer("pointerdown", x, y, 1);
	if (n === 28) window.__pointer("pointerup", x, y, 0);
	if (n === 45) click();
	if (n === 60) { click(); click(); }
};
window.__drive = (count, phase) => {
	window.__box = document.querySelector(${JSON.stringify(PREVIEW)}).getBoundingClientRect();
	window.__phase = phase;
	window.__count = count;
	window.__n = 0;
	window.__moving = true;
};
/** Moves the pointer as __drive does, a step for each of the browser's own frames. */
window.__driveLive = (count, phase) => {
	window.__drive(count, phase);
	window.__moving = false;
	let n = 0;
	const step = () => { window.__input(n); n += 1; if (n < count) requestAnimationFrame(step); };
	requestAnimationFrame(step);
};
// The animation frames are the test's: a frame is the page's callbacks run with a timestamp
// 1000 / 60 ms after the last (or the given gap), with the pointer's events for it first, and
// the GPU's work for the frames the player drew awaited before the next one. Only the frames of
// a take (between __enter and __leave) are stepped; the rest of the page keeps the browser's.
window.__manual = false;
window.__now = 0;
window.__pending = new Map();
window.__inFlight = [];
const nativeRequest = window.requestAnimationFrame.bind(window);
const nativeCancel = window.cancelAnimationFrame.bind(window);
let nextId = 1;
const arm = (id, entry) => {
	entry.native = nativeRequest((time) => { window.__pending.delete(id); entry.cb(time); });
};
window.requestAnimationFrame = (cb) => {
	const id = nextId++;
	const entry = { cb, native: undefined };
	window.__pending.set(id, entry);
	if (!window.__manual) arm(id, entry);
	return id;
};
window.cancelAnimationFrame = (id) => {
	const entry = window.__pending.get(id);
	if (!entry) return;
	window.__pending.delete(id);
	if (entry.native !== undefined) nativeCancel(entry.native);
};
/** Starts a take: the frames the page has asked for are the test's from now on, and the player stops. */
window.__enter = () => {
	window.__manual = true;
	for (const entry of window.__pending.values()) {
		if (entry.native === undefined) continue;
		nativeCancel(entry.native);
		entry.native = undefined;
	}
	window.wgn.preview.pause();
};
/** Ends the take: the frames it left waiting go back to the browser. */
window.__leave = () => {
	window.__manual = false;
	for (const [id, entry] of window.__pending) if (entry.native === undefined) arm(id, entry);
};
window.__frame = async (gap = 1000 / 60) => {
	window.__now += gap;
	if (window.__moving) {
		window.__input(window.__n);
		window.__n += 1;
		if (window.__n >= window.__count) window.__moving = false;
	}
	for (const [id, entry] of [...window.__pending]) {
		if (entry.native !== undefined || !window.__pending.has(id)) continue;
		window.__pending.delete(id);
		entry.cb(window.__now);
	}
	await window.__noted();
};
/** Resolves once the frames drawn so far are on the canvas. */
window.__settled = async () => {
	await Promise.all(window.__inFlight.splice(0));
	await new Promise((resolve) => setTimeout(resolve));
};
/**
 * Notes what the canvas shows once the frame stepped to is drawn. Read from the canvas and not as
 * the page copies to it, since a frame like the one shown isn't presented again.
 */
window.__noted = async () => {
	await window.__settled();
	if (window.__frames.at(-1)?.[0] === window.wgn.preview.time) return;
	const canvas = document.querySelector(${JSON.stringify(PREVIEW)});
	note(canvas, canvas.getContext("2d"));
};
window.__runFrames = async (count) => {
	for (let i = 0; i < count; i++) await window.__frame();
};
/** Steps frames until the playback is at seconds; a frame in stalls is 120 ms after the last. */
window.__runUntil = async (seconds, stalls = []) => {
	for (let i = 0; window.wgn.preview.time < seconds; i++) {
		if (i > 100000) throw new Error("the playback did not reach " + seconds);
		await window.__frame(stalls.includes(i) ? 120 : 1000 / 60);
	}
};`;

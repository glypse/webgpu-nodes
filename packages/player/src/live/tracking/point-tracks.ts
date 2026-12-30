/**
 * The points of a file's people and sets, by time. An analysis (`analysis.ts`) fills one as its
 * pictures are tracked; an export's file holds one, written by `encode` and read back by `decode`.
 * `loadPoints` reads an export's file as a `FilePoints`, the same shape an analysis has, so the
 * manager takes either alike.
 *
 * A set is kept from the first picture it is seen in: a row per picture, with its time, its seen
 * flag and the numbers that vary (`LAYOUTS`). A read gives the frame shown at a time, smoothed over
 * the seen run around it (a Gaussian in time, `SIGMA_AT_ONE` seconds at smoothing 1).
 *
 * The file: a plain header (the magic, the version, the people, the models the points were made
 * with, the sets written, whether the analysis was complete and how far it covers, the length of the
 * body, and the picture's width, height and duration), then the body deflate-raw compressed, as
 * `project.bin` is. The picture's size and duration are what the player needs of a tracked file
 * whose picture an export doesn't carry: a tracker's seconds of video need its duration. The body holds, for each
 * person and each set written, a flag and, for a set that was seen, its rows: times as f64, seen
 * flags, values as f32. Each array's bytes are grouped by plane (all first bytes, then all second
 * bytes...), so the deflate finds the runs. Values are exact: they are kept in the host's byte
 * order, which is little-endian on every platform the player runs on.
 */
import type { MediaInfo } from "../../core";
import { readUrl } from "../../read-url";
import type { BodyQuality } from "./files";
import { MAX_PEOPLE, type People, TRACKING_SETS, type TrackingSet } from "./people";
import { at } from "./points";
import type { TrackerState } from "./tracker";

/** The models a file's points were made with. */
export type FileModels = {
	readonly hands: boolean;
	readonly body: boolean;
	readonly face: boolean;
	readonly quality: BodyQuality;
};

/**
 * A file's state: a tracker's (`loading`, `running`, `failed`) for an analysis, or `ready` for a
 * loaded file. `progress` is 0 to 1 by time.
 */
export type FileState = (TrackerState | { readonly state: "ready" }) & {
	readonly progress: number;
};

/**
 * The points of one file, as the manager reads them. An `Analysis` is one; `loadPoints` is the
 * other. `done` resolves once the points are all there, and rejects with a sentence when they can't be.
 */
export type FilePoints = {
	readonly state: FileState;
	/** How far the points are, 0 to 1 by time. */
	readonly progress: number;
	/** Whether every point is there: a read then answers any time of the file. */
	readonly finished: boolean;
	/** The picture's size and duration, once known: a file's points carry them. */
	readonly media: MediaInfo | undefined;
	readonly done: Promise<void>;
	/** Writes a person's set at `seconds` into `out`; false when `out` already holds those values. */
	read(
		seconds: number,
		person: number,
		set: TrackingSet,
		smoothing: number,
		out: Float32Array,
	): boolean;
	/** The bytes the points take in memory. */
	readonly bytes: number;
	/** The points themselves, once there: an export encodes them as a file (`PointTracks.encode`). */
	readonly points: PointTracks | undefined;
	close(): void;
};

/** How many numbers a set takes in the output: its points times the numbers of a point. */
export function setLength(set: TrackingSet): number {
	const layout = LAYOUTS[set];
	return layout.points * layout.stride;
}

/** Throws unless `out` is the length `set` is read into. */
export function checkSetLength(set: TrackingSet, out: Float32Array): void {
	const length = setLength(set);
	if (out.length !== length) {
		throw new RangeError(`a ${set} takes ${String(length)} numbers, not ${String(out.length)}`);
	}
}

/** The numbers a point takes in the output: `TRACKING_STRIDE` (x, y, depth, confidence, seen, metres x, y, z). */
const POINT_STRIDE = 8;
/** The seen flag's place in a point's output numbers. */
const SEEN = 4;
/** How far a Gaussian's reach is, in sigmas. */
const REACH = 3;
/** The relative slack on the reach, so that rounding of the times can't cut a frame on one side. */
const REACH_TOLERANCE = 1e-9;
/** The sigma of smoothing 1, in seconds; smoothing scales it. */
const SIGMA_AT_ONE = 0.1;

/**
 * A set's layout: how many points it has, which of a point's numbers it keeps (`slots`, in
 * People's order), and which of those are averaged when smoothed (the positions and metres, not
 * the confidence). Expressions are one number each.
 */
type Layout = {
	readonly points: number;
	/** The numbers a point takes in People's points and in the output. */
	readonly stride: number;
	readonly slots: readonly number[];
	readonly averaged: readonly boolean[];
};

const WITH_METRES = {
	slots: [0, 1, 2, 3, 5, 6, 7],
	averaged: [true, true, true, false, true, true, true],
};
const FACE = { slots: [0, 1, 2, 3], averaged: [true, true, true, false] };
const LAYOUTS: Readonly<Record<TrackingSet, Layout>> = {
	body: { points: 33, stride: POINT_STRIDE, ...WITH_METRES },
	leftHand: { points: 21, stride: POINT_STRIDE, ...WITH_METRES },
	rightHand: { points: 21, stride: POINT_STRIDE, ...WITH_METRES },
	face: { points: 478, stride: POINT_STRIDE, ...FACE },
	expression: { points: 52, stride: 1, slots: [0], averaged: [true] },
};

/** What a read last gave into an array: a change is any difference from it. */
type ReadKey = { track: Track | undefined; row: number; smoothing: number; count: number };

/** A track's arrays: one row per frame. */
type Rows = {
	readonly times: Float64Array;
	readonly seen: Uint8Array;
	readonly values: Float32Array;
};

/** Bytes of one row's time, seen flag and value. */
const TIME_BYTES = 8;
const SEEN_BYTES = 1;
const VALUE_BYTES = 4;

/** One person's set, by time: a row per frame, with the frame's seen flag and its numbers. */
class Track {
	readonly #layout: Layout;
	/** The numbers a row keeps: `points * slots.length`. */
	readonly #width: number;
	#times: Float64Array;
	#seen: Uint8Array;
	#values: Float32Array;
	#count: number;
	#started: boolean;
	/** The Gaussian's running sums, one per number of a row. */
	readonly #sums: Float64Array;
	/** The numbers of a row that are averaged when smoothed, as indices into the row. */
	readonly #averaged: Int32Array;

	constructor(layout: Layout, rows?: Rows) {
		this.#layout = layout;
		this.#width = layout.points * layout.slots.length;
		this.#times = rows?.times ?? new Float64Array(0);
		this.#seen = rows?.seen ?? new Uint8Array(0);
		this.#values = rows?.values ?? new Float32Array(0);
		this.#count = this.#times.length;
		this.#started = rows !== undefined;
		this.#sums = new Float64Array(this.#width);
		const averaged: number[] = [];
		for (let i = 0; i < this.#width; i++) {
			if (at(layout.averaged, i % layout.slots.length)) averaged.push(i);
		}
		this.#averaged = Int32Array.from(averaged);
	}

	get count(): number {
		return this.#count;
	}

	/** The bytes a row takes in the file, before it is compressed. */
	get rowBytes(): number {
		return TIME_BYTES + SEEN_BYTES + VALUE_BYTES * this.#width;
	}

	/** The rows kept, as views of exactly `count` rows. */
	get rows(): Rows {
		return {
			times: this.#times.subarray(0, this.#count),
			seen: this.#seen.subarray(0, this.#count),
			values: this.#values.subarray(0, this.#count * this.#width),
		};
	}

	get bytes(): number {
		return this.#times.byteLength + this.#seen.byteLength + this.#values.byteLength;
	}

	/** Keeps the frame at `time` (seconds). Nothing is kept until the set is seen once. */
	append(time: number, seen: boolean, source: Float32Array): void {
		if (!this.#started && !seen) return;
		this.#started = true;
		if (this.#count === this.#times.length) this.#grow();
		const row = this.#count++;
		this.#times[row] = time;
		this.#seen[row] = seen ? 1 : 0;
		const { stride, slots } = this.#layout;
		const base = row * this.#width;
		for (let p = 0; p < this.#layout.points; p++) {
			for (let c = 0; c < slots.length; c++) {
				this.#values[base + p * slots.length + c] = at(source, p * stride + at(slots, c));
			}
		}
	}

	#grow(): void {
		const capacity = Math.max(64, this.#times.length * 2);
		const times = new Float64Array(capacity);
		times.set(this.#times);
		this.#times = times;
		const seen = new Uint8Array(capacity);
		seen.set(this.#seen);
		this.#seen = seen;
		const values = new Float32Array(capacity * this.#width);
		values.set(this.#values);
		this.#values = values;
	}

	/** The last row starting at or before `seconds`, or -1 when none does. */
	rowAt(seconds: number): number {
		if (Number.isNaN(seconds) || this.#count === 0 || at(this.#times, 0) > seconds) return -1;
		let low = 0;
		let high = this.#count - 1;
		while (low < high) {
			const mid = (low + high + 1) >> 1;
			if (at(this.#times, mid) <= seconds) low = mid;
			else high = mid - 1;
		}
		return low;
	}

	/**
	 * Writes row `row` into `out`, smoothed by `smoothing` (0 to 1) over the frames of its seen run.
	 * A row not seen, or no row, is written as it is (none: nothing, `out` stays zero).
	 */
	emit(row: number, smoothing: number, out: Float32Array): void {
		if (row < 0) return;
		const { stride, slots, averaged, points } = this.#layout;
		const width = this.#width;
		const base = row * width;
		const seen = at(this.#seen, row) !== 0;
		const smooth = smoothing > 0 && seen;
		if (smooth) {
			const sigma = smoothing * SIGMA_AT_ONE;
			// A frame exactly at the reach is in it on both sides: rounding must not cut one side only.
			const reach = REACH * sigma * (1 + REACH_TOLERANCE);
			const centre = at(this.#times, row);
			let first = row;
			while (
				first > 0 &&
				at(this.#seen, first - 1) !== 0 &&
				centre - at(this.#times, first - 1) <= reach
			) {
				first--;
			}
			let last = row;
			while (
				last + 1 < this.#count &&
				at(this.#seen, last + 1) !== 0 &&
				at(this.#times, last + 1) - centre <= reach
			) {
				last++;
			}
			this.#sums.fill(0);
			let weights = 0;
			for (let r = first; r <= last; r++) {
				const d = (at(this.#times, r) - centre) / sigma;
				const weight = Math.exp(-0.5 * d * d);
				weights += weight;
				const from = r * width;
				const averaged = this.#averaged;
				for (let k = 0; k < averaged.length; k++) {
					const i = at(averaged, k);
					this.#sums[i] = at(this.#sums, i) + weight * at(this.#values, from + i);
				}
			}
			for (let p = 0; p < points; p++) {
				for (let c = 0; c < slots.length; c++) {
					const i = p * slots.length + c;
					const value = at(averaged, c)
						? at(this.#sums, i) / weights
						: at(this.#values, base + i);
					out[p * stride + at(slots, c)] = value;
				}
			}
		} else {
			for (let p = 0; p < points; p++) {
				for (let c = 0; c < slots.length; c++) {
					out[p * stride + at(slots, c)] = at(this.#values, base + p * slots.length + c);
				}
			}
		}
		if (stride === POINT_STRIDE) {
			for (let p = 0; p < points; p++) out[p * stride + SEEN] = seen ? 1 : 0;
		}
	}
}

/** Bytes whose buffer is an ArrayBuffer, as a Blob takes them. */
type Bytes = Uint8Array<ArrayBuffer>;

const MAGIC = "WGNT";
const VERSION = 2;
/**
 * Magic 4, version 1, people 2, models 1, quality 1, sets 1, complete 1, covered 8, body length 4,
 * width 4, height 4, duration 8.
 */
const HEADER_BYTES = 39;
const QUALITIES: readonly BodyQuality[] = ["lite", "full", "heavy"];
const MODEL_BITS = { hands: 1, body: 2, face: 4 } as const;
/** The most a deflate stream inflates to, per byte of it: a 258-byte match takes one bit at least. */
const MAX_INFLATE_RATIO = 1032;
const TRUNCATED = "The points file is truncated.";
const CORRUPT = "The points file is corrupt.";

/** The bytes of a typed array's view, as bytes. */
function bytesOf(view: ArrayBufferView): Uint8Array {
	return new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
}

/** Writes `source`, elements of `size` bytes, into `target` at `offset` in planes; returns the offset after. */
function toPlanes(target: Uint8Array, offset: number, source: Uint8Array, size: number): number {
	const count = source.length / size;
	for (let i = 0; i < count; i++) {
		for (let k = 0; k < size; k++) target[offset + k * count + i] = at(source, i * size + k);
	}
	return offset + source.length;
}

/** The bytes of `planes`, elements of `size` bytes, out of planes, in a new array. */
function fromPlanes(planes: Uint8Array, size: number): Uint8Array<ArrayBuffer> {
	const count = planes.length / size;
	const out = new Uint8Array(planes.length);
	for (let i = 0; i < count; i++) {
		for (let k = 0; k < size; k++) out[i * size + k] = at(planes, k * count + i);
	}
	return out;
}

/** Inflates a body of `length` bytes. Its size is checked against the header before anything is allocated. */
async function inflate(compressed: Bytes, length: number): Promise<Bytes> {
	const out = new Uint8Array(length);
	let filled = 0;
	try {
		const reader = new Blob([compressed])
			.stream()
			.pipeThrough(new DecompressionStream("deflate-raw"))
			.getReader();
		for (;;) {
			const result = await reader.read();
			if (result.done) break;
			if (filled + result.value.length > length) throw new RangeError("longer");
			out.set(result.value, filled);
			filled += result.value.length;
		}
	} catch {
		throw new Error(`${CORRUPT} Its body doesn't inflate to the length its header gives.`);
	}
	if (filled !== length) {
		throw new Error(`${CORRUPT} Its body doesn't inflate to the length its header gives.`);
	}
	return out;
}

/** The body of a file, read in order, each take checked against what is left. */
class Cursor {
	readonly #bytes: Bytes;
	#at = 0;

	constructor(bytes: Bytes) {
		this.#bytes = bytes;
	}

	get left(): number {
		return this.#bytes.length - this.#at;
	}

	take(count: number): Bytes {
		if (count > this.left) throw new Error(TRUNCATED);
		const out = this.#bytes.subarray(this.#at, this.#at + count);
		this.#at += count;
		return out;
	}
}

/** One person's set as the body holds it: its rows, checked, or none when the set was never seen. */
function readTrack(cursor: Cursor, layout: Layout): Track | undefined {
	const flag = at(cursor.take(1), 0);
	if (flag === 0) return undefined;
	if (flag !== 1) throw new Error(`${CORRUPT} A set's flag is neither 0 nor 1.`);
	const counted = cursor.take(4);
	const count = new DataView(counted.buffer, counted.byteOffset, counted.byteLength).getUint32(
		0,
		true,
	);
	if (count < 1) throw new Error(`${CORRUPT} A set that was seen has no rows.`);
	const width = layout.points * layout.slots.length;
	const rowBytes = TIME_BYTES + SEEN_BYTES + VALUE_BYTES * width;
	// Checked before anything is allocated: the rows must fit in what is left of the body.
	if (count * rowBytes > cursor.left) throw new Error(TRUNCATED);
	const times = new Float64Array(fromPlanes(cursor.take(count * TIME_BYTES), TIME_BYTES).buffer);
	const seen = new Uint8Array(cursor.take(count));
	for (const value of seen) {
		if (value > 1) throw new Error(`${CORRUPT} A seen flag is neither 0 nor 1.`);
	}
	const values = new Float32Array(
		fromPlanes(cursor.take(count * width * VALUE_BYTES), VALUE_BYTES).buffer,
	);
	for (let i = 0; i < count; i++) {
		const time = at(times, i);
		if (!Number.isFinite(time) || (i > 0 && time < at(times, i - 1))) {
			throw new Error(`${CORRUPT} Its frame times are not finite and in order.`);
		}
	}
	return new Track(layout, { times, seen, values });
}

/** The points of every person and set of a file, by time. */
export class PointTracks {
	readonly people: number;
	readonly models: FileModels;
	readonly #tracks: (Track | undefined)[][];
	#covered = Number.NEGATIVE_INFINITY;
	#complete = false;
	#media: MediaInfo | undefined;
	readonly #keys = new WeakMap<Float32Array, ReadKey>();

	/** Points of `people` people, made with `models`. */
	constructor(people: number, models: FileModels) {
		if (!Number.isInteger(people) || people < 1 || people > MAX_PEOPLE) {
			throw new RangeError(
				`people must be 1 to ${String(MAX_PEOPLE)}, not ${String(people)}`,
			);
		}
		this.people = people;
		this.models = models;
		this.#tracks = Array.from({ length: people }, () =>
			TRACKING_SETS.map((): Track | undefined => undefined),
		);
	}

	/** How far the points cover the file, in seconds: a frame before it is analysed. */
	get covered(): number {
		return this.#covered;
	}

	/** Whether every point of the file is there. */
	get complete(): boolean {
		return this.#complete;
	}

	/** The bytes kept for the points so far, typed arrays at their capacity. */
	get bytes(): number {
		let total = 0;
		for (const person of this.#tracks) {
			for (const track of person) total += track?.bytes ?? 0;
		}
		return total;
	}

	/** Says the points cover the file up to `seconds`. */
	cover(seconds: number): void {
		this.#covered = seconds;
	}

	/** Says every point of the file is there. */
	finish(): void {
		this.#complete = true;
	}

	/** The picture's size and duration the points were made from, once given. */
	get media(): MediaInfo | undefined {
		return this.#media;
	}

	/** Gives the picture's size and duration: a file's points carry them, and they must be a picture's. */
	setMedia(media: MediaInfo): void {
		const { width, height, duration } = media;
		if (!Number.isInteger(width) || width < 1 || !Number.isInteger(height) || height < 1) {
			throw new RangeError(`a picture is ${String(width)}×${String(height)}`);
		}
		if (!Number.isFinite(duration) || duration < 0) {
			throw new RangeError(`a picture lasts ${String(duration)} seconds`);
		}
		this.#media = { width, height, duration };
	}

	/**
	 * Records the points of `people` at `time` (seconds): a set is kept from the first picture it is
	 * seen in. An expression is seen with its face: the set has no seen flag of its own.
	 */
	record(time: number, people: People): void {
		for (let person = 0; person < this.people; person++) {
			for (const set of TRACKING_SETS) this.#append(person, set, time, people);
		}
	}

	#append(person: number, set: TrackingSet, time: number, people: People): void {
		const values = people.points(person, set);
		const seen =
			set === "expression"
				? at(people.points(person, "face"), SEEN) !== 0
				: at(values, SEEN) !== 0;
		const tracks = this.#tracks[person];
		if (tracks === undefined) return;
		const index = TRACKING_SETS.indexOf(set);
		let track = tracks[index];
		if (track === undefined) {
			if (!seen) return;
			track = new Track(LAYOUTS[set]);
			tracks[index] = track;
		}
		track.append(time, seen, values);
	}

	/**
	 * Writes person `person`'s points of `set` at `seconds` into `out`, laid out as `People.points`
	 * lays them out (`TRACKING_STRIDE` numbers a point; one an expression). The frame shown is the last
	 * one starting at or before `seconds`, and it is smoothed by `smoothing` (0 to 1). Before the first
	 * frame, `out` is zero. Returns whether `out` was written: false means it already holds these values
	 * (the last read into it was the same), so nothing is written. Reads allocate nothing. A frame
	 * that isn't covered yet isn't seen, rather than the last one.
	 */
	read(
		seconds: number,
		person: number,
		set: TrackingSet,
		smoothing: number,
		out: Float32Array,
	): boolean {
		checkSetLength(set, out);
		const track = this.#trackOf(person, set);
		const sm = smoothing > 0 ? Math.min(smoothing, 1) : 0;
		const covered = this.#complete || seconds < this.#covered;
		const row = covered ? (track?.rowAt(seconds) ?? -1) : -1;
		const count = sm > 0 ? (track?.count ?? 0) : 0;
		let key = this.#keys.get(out);
		if (key === undefined) {
			key = { track: undefined, row: -2, smoothing: -1, count: -1 };
			this.#keys.set(out, key);
		}
		if (key.track === track && key.row === row && key.smoothing === sm && key.count === count) {
			return false;
		}
		key.track = track;
		key.row = row;
		key.smoothing = sm;
		key.count = count;
		out.fill(0);
		track?.emit(row, sm, out);
		return true;
	}

	#trackOf(person: number, set: TrackingSet): Track | undefined {
		const tracks = this.#tracks[person];
		if (tracks === undefined) throw new RangeError(`no person ${String(person)}`);
		return tracks[TRACKING_SETS.indexOf(set)];
	}

	/**
	 * The file's bytes: the points of every person, of the sets `sets` names (all by default). The
	 * points need not be complete: the file keeps what they cover.
	 */
	async encode(sets: readonly TrackingSet[] = TRACKING_SETS): Promise<Bytes> {
		const indexes = TRACKING_SETS.flatMap((set, index) => (sets.includes(set) ? [index] : []));
		const mask = indexes.reduce((bits, index) => bits | (1 << index), 0);
		const tracks: (Track | undefined)[] = [];
		for (const person of this.#tracks) {
			for (const index of indexes) tracks.push(person[index]);
		}
		let size = 0;
		for (const track of tracks) size += 1 + (track ? 4 + track.count * track.rowBytes : 0);
		const body = new Uint8Array(size);
		const view = new DataView(body.buffer);
		let offset = 0;
		for (const track of tracks) {
			body[offset] = track ? 1 : 0;
			offset += 1;
			if (!track) continue;
			const { times, seen, values } = track.rows;
			view.setUint32(offset, track.count, true);
			offset += 4;
			offset = toPlanes(body, offset, bytesOf(times), TIME_BYTES);
			body.set(seen, offset);
			offset += seen.length;
			offset = toPlanes(body, offset, bytesOf(values), VALUE_BYTES);
		}
		const media = this.#media;
		if (!media) {
			throw new Error(
				"The points' picture has no size or duration yet, so they can't be written.",
			);
		}
		const compressed = new Uint8Array(
			await new Response(
				new Blob([body]).stream().pipeThrough(new CompressionStream("deflate-raw")),
			).arrayBuffer(),
		);
		const file = new Uint8Array(HEADER_BYTES + compressed.length);
		const head = new DataView(file.buffer);
		file.set(new TextEncoder().encode(MAGIC), 0);
		head.setUint8(4, VERSION);
		head.setUint16(5, this.people, true);
		const { hands, body: bodyModel, face, quality } = this.models;
		head.setUint8(
			7,
			(hands ? MODEL_BITS.hands : 0) |
				(bodyModel ? MODEL_BITS.body : 0) |
				(face ? MODEL_BITS.face : 0),
		);
		head.setUint8(8, QUALITIES.indexOf(quality));
		head.setUint8(9, mask);
		head.setUint8(10, this.#complete ? 1 : 0);
		head.setFloat64(11, this.#covered, true);
		head.setUint32(19, body.length, true);
		head.setUint32(23, media.width, true);
		head.setUint32(27, media.height, true);
		head.setFloat64(31, media.duration, true);
		file.set(compressed, HEADER_BYTES);
		return file;
	}

	/**
	 * The points of a file `encode` wrote. Throws a sentence for a file that isn't one, is newer, is
	 * truncated or is corrupt; the lengths it declares are checked before anything is allocated.
	 */
	static async decode(bytes: Bytes): Promise<PointTracks> {
		if (bytes.length < HEADER_BYTES) throw new Error(`${TRUNCATED} Its header is cut short.`);
		if (new TextDecoder().decode(bytes.subarray(0, MAGIC.length)) !== MAGIC) {
			throw new Error("This isn't a points file.");
		}
		const head = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
		const version = head.getUint8(4);
		if (version > VERSION) {
			throw new Error(
				`The points file is version ${String(version)}; this player reads version ${String(VERSION)}.`,
			);
		}
		if (version !== VERSION)
			throw new Error(`The points file has no version ${String(version)}.`);
		const people = head.getUint16(5, true);
		if (people < 1 || people > MAX_PEOPLE) {
			throw new Error(
				`The points file has ${String(people)} people; it has 1 to ${String(MAX_PEOPLE)}.`,
			);
		}
		const flags = head.getUint8(7);
		const quality = QUALITIES[head.getUint8(8)];
		const mask = head.getUint8(9);
		const complete = head.getUint8(10);
		const covered = head.getFloat64(11, true);
		const bodyLength = head.getUint32(19, true);
		const width = head.getUint32(23, true);
		const height = head.getUint32(27, true);
		const duration = head.getFloat64(31, true);
		const modelBits = Object.values(MODEL_BITS).reduce((all, bit) => all | bit, 0);
		if (
			(flags & ~modelBits) !== 0 ||
			quality === undefined ||
			(mask & ~((1 << TRACKING_SETS.length) - 1)) !== 0 ||
			complete > 1 ||
			Number.isNaN(covered)
		) {
			throw new Error(`${CORRUPT} Its header is malformed.`);
		}
		if (width < 1 || height < 1 || !Number.isFinite(duration) || duration < 0) {
			throw new Error(`${CORRUPT} Its header gives no picture size or duration.`);
		}
		if (bodyLength > (bytes.length - HEADER_BYTES) * MAX_INFLATE_RATIO) {
			throw new Error(`${CORRUPT} Its header gives a body longer than its bytes can hold.`);
		}
		const body = new Cursor(await inflate(bytes.subarray(HEADER_BYTES), bodyLength));
		const points = new PointTracks(people, {
			hands: (flags & MODEL_BITS.hands) !== 0,
			body: (flags & MODEL_BITS.body) !== 0,
			face: (flags & MODEL_BITS.face) !== 0,
			quality,
		});
		for (const person of points.#tracks) {
			TRACKING_SETS.forEach((set, index) => {
				if ((mask & (1 << index)) === 0) return;
				person[index] = readTrack(body, LAYOUTS[set]);
			});
		}
		if (body.left !== 0) throw new Error(`${CORRUPT} Its body has bytes past its last set.`);
		points.#covered = covered;
		points.#complete = complete === 1;
		points.#media = { width, height, duration };
		return points;
	}
}

/**
 * A file's points, loaded from `url` (an export's points file): loading until it is decoded, then
 * `ready`. A file that can't be loaded or decoded fails with its sentence, and reads give zeros.
 */
class LoadedPoints implements FilePoints {
	#points: PointTracks | undefined;
	#error: string | undefined;
	#closed = false;
	#resolve: () => void = () => undefined;
	#reject: (error: Error) => void = () => undefined;
	readonly done: Promise<void>;

	constructor(url: string) {
		this.done = new Promise<void>((resolve, reject) => {
			this.#resolve = resolve;
			this.#reject = reject;
		});
		// Nobody has to wait for `done`: a failure is also in `state`.
		this.done.catch(() => undefined);
		readUrl(url)
			.catch((error: unknown) => {
				const detail = error instanceof Error ? error.message : String(error);
				throw new Error(`The points file couldn't be loaded: ${detail}`);
			})
			.then((blob) => blob.arrayBuffer())
			.then((buffer) => PointTracks.decode(new Uint8Array(buffer)))
			.then(
				(points) => {
					if (this.#closed) return;
					this.#points = points;
					this.#resolve();
				},
				(error: unknown) => {
					if (this.#closed) return;
					const message = error instanceof Error ? error.message : String(error);
					this.#error = message;
					this.#reject(new Error(message));
				},
			);
	}

	get state(): FileState {
		if (this.#error !== undefined) {
			return { state: "failed", message: this.#error, progress: 0, fault: "points" };
		}
		if (this.#points === undefined) return { state: "loading", progress: 0 };
		return { state: "ready", progress: 1 };
	}

	get progress(): number {
		return this.#points === undefined ? 0 : 1;
	}

	get finished(): boolean {
		return this.#points !== undefined;
	}

	get bytes(): number {
		return this.#points?.bytes ?? 0;
	}

	get points(): PointTracks | undefined {
		return this.#points;
	}

	get media(): MediaInfo | undefined {
		return this.#points?.media;
	}

	read(
		seconds: number,
		person: number,
		set: TrackingSet,
		smoothing: number,
		out: Float32Array,
	): boolean {
		if (this.#points) return this.#points.read(seconds, person, set, smoothing, out);
		checkSetLength(set, out);
		out.fill(0);
		return true;
	}

	close(): void {
		if (this.#closed) return;
		this.#closed = true;
		this.#reject(new Error("The points file was closed."));
	}
}

/** The points of an export's file at `url`, loaded in the background. */
export function loadPoints(url: string): FilePoints {
	return new LoadedPoints(url);
}

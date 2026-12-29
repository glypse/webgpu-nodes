import { describe, expect, it } from "bun:test";

import { describeRecording } from "$core";

import { giveTracks, LiveRecorder, RecordedInputs, trackName } from "./recording";

/** A hand-made device: x moves a little every frame, the left button goes down at frames 3 and 7. */
function device(frame: number): Record<string, number> {
	return {
		"cursor.x": 0.1 + frame * 0.0123456789,
		"cursor.left.down": frame >= 3 && frame <= 4 ? 1 : frame === 7 ? 1 : 0,
		"cursor.left.pressed": frame === 3 || frame === 7 ? 1 : 0,
		"cursor.wheel.y": frame % 3 === 0 ? 2.5 : 0,
	};
}

const NAMES = Object.keys(device(0));
const fps = 60;

function record(frames: number, names: readonly string[] = NAMES) {
	const recorder = new LiveRecorder();
	const seen: Record<string, number>[] = [];
	for (let frame = 0; frame < frames; frame++) {
		const values = device(frame);
		// What the plan reads is what is recorded.
		const source = recorder.source((name) => values[name]);
		recorder.record(frame / fps, names, source);
		seen.push(Object.fromEntries(names.map((name) => [name, source?.(name) ?? Number.NaN])));
	}
	const bytes = recorder.finish();
	if (!bytes) throw new Error("nothing recorded");
	return { bytes, seen };
}

describe("a recording of live values", () => {
	it("plays back at the frames it was made at exactly what the plan read", () => {
		const { bytes, seen } = record(30);
		const inputs = new RecordedInputs(bytes);
		expect(inputs.names).toEqual(NAMES);
		for (const [frame, values] of seen.entries()) {
			inputs.advance(frame / fps);
			for (const name of NAMES) {
				// The very bits, not within a tolerance.
				expect(Object.is(inputs.source(name), values[name])).toBe(true);
			}
		}
		inputs.free();
	});

	it("keeps a value as the plan reads it, rounded to f32", () => {
		const recorder = new LiveRecorder();
		const read = recorder.source((name) => (name === "cursor.x" ? 0.1 : undefined));
		expect(read?.("cursor.x")).toBe(Math.fround(0.1));
		expect(read?.("cursor.y")).toBeUndefined();
		expect(recorder.source(undefined)).toBeUndefined();
	});

	it("gives the default for a name the plan didn't read until it did, and for one it stopped reading", () => {
		const recorder = new LiveRecorder();
		const values: Record<string, number> = { "cursor.x": 0.25, "cursor.inside": 1 };
		recorder.record(0, ["cursor.x"], (name) => values[name]);
		recorder.record(0.5, ["cursor.x", "cursor.inside"], (name) => values[name]);
		recorder.record(1, ["cursor.inside"], (name) => values[name]);
		const bytes = recorder.finish();
		if (!bytes) throw new Error("nothing recorded");
		const inputs = new RecordedInputs(bytes);
		inputs.advance(0);
		expect(inputs.source("cursor.inside")).toBe(0);
		inputs.advance(0.5);
		expect([inputs.source("cursor.x"), inputs.source("cursor.inside")]).toEqual([0.25, 1]);
		inputs.advance(1);
		// Not read in the last frame: the default of cursor.x, 0.5.
		expect(inputs.source("cursor.x")).toBe(0.5);
		expect(inputs.source("cursor.inside")).toBe(1);
		// A name it never held has no value, which is its default.
		expect(inputs.source("touch.count")).toBeUndefined();
		inputs.free();
	});

	it("is the asset the core describes, and doesn't have the same frame twice", () => {
		const recorder = new LiveRecorder();
		recorder.record(0, ["cursor.x"], () => 1);
		recorder.record(0, ["cursor.x"], () => 2);
		recorder.record(-1, ["cursor.x"], () => 3);
		recorder.record(Number.NaN, ["cursor.x"], () => 3);
		recorder.record(0.5, ["cursor.x"], () => 4);
		expect(recorder.frames).toBe(2);
		expect(recorder.seconds).toBe(0.5);
		const bytes = recorder.finish();
		if (!bytes) throw new Error("nothing recorded");
		const asset = describeRecording("r1", "Take", bytes);
		expect(asset).toMatchObject({
			kind: "recording",
			id: "r1",
			name: "Take",
			duration: 0.5,
			frames: 2,
			width: 0,
			height: 0,
			mime: "application/x-webgpu-nodes-recording",
		});
		expect(asset.file).toBe("assets/recordings/r1.wgrec");
		expect(new LiveRecorder().finish()).toBeUndefined();
	});

	it("refuses a damaged file, saying how", () => {
		const { bytes } = record(10);
		const attempt = (data: Uint8Array) => {
			try {
				new RecordedInputs(data);
			} catch (error) {
				return error instanceof Error ? error.message : String(error);
			}
			return "";
		};
		expect(attempt(bytes.subarray(0, 40))).toContain("cut short");
		expect(attempt(new TextEncoder().encode("not a recording at all"))).toContain(
			"isn't a recording",
		);
		const flipped = bytes.slice();
		flipped[flipped.length - 20] = (flipped[flipped.length - 20] ?? 0) ^ 0x04;
		expect(attempt(flipped)).toContain("damaged");
		expect(attempt(flipped)).toStartWith("The recording can't be read");
		expect(() => describeRecording("r", "x", flipped)).toThrow("damaged");
	});

	it("shows a press that falls between the frames of another rate, once, and a wheel in total", () => {
		const { bytes } = record(40);
		const inputs = new RecordedInputs(bytes);
		let presses = 0;
		let wheel = 0;
		// 24 frames a second, and past the end.
		for (let frame = 0; frame < 40; frame++) {
			inputs.advance(frame / 24);
			presses += inputs.source("cursor.left.pressed") ?? 0;
			wheel += inputs.source("cursor.wheel.y") ?? 0;
		}
		// Presses at frames 3 and 7, and the wheel on every third of 40 frames (14 of them).
		expect(presses).toBe(2);
		expect(wheel).toBe(14 * 2.5);
		inputs.free();
	});

	it("gives the values at the time sought, and no press", () => {
		const { bytes, seen } = record(30);
		const inputs = new RecordedInputs(bytes);
		for (let frame = 0; frame < 30; frame++) inputs.advance(frame / fps);
		inputs.seek();
		inputs.advance(3 / fps);
		expect(inputs.source("cursor.left.down")).toBe(1);
		expect(inputs.source("cursor.left.pressed")).toBe(0);
		expect(inputs.source("cursor.x")).toBe(seen[3]?.["cursor.x"]);
		inputs.free();
		expect(inputs.source("cursor.x")).toBeUndefined();
	});

	describe("tracks: sets of numbers at the rate of their host", () => {
		const f32 = (...values: number[]) => Array.from(new Float32Array(values));

		/** A hand that moves at frames 0, 4 and 9, and a face that changes at 0 and 6. */
		function recordTracks(frames: number) {
			const recorder = new LiveRecorder();
			const hand = new Float32Array(3);
			const face = new Float32Array(2);
			for (let frame = 0; frame < frames; frame++) {
				if (frame === 0 || frame === 4 || frame === 9) {
					hand.set([0.1 * (frame + 1), 0.25, Math.PI * frame]);
				}
				face.set([frame >= 6 ? 1 : 0, 2]);
				recorder.track("track.0.hand.points", hand);
				recorder.track("track.0.face.grid", face);
				recorder.record(frame / 60, ["cursor.x"], () => frame / 100);
			}
			const bytes = recorder.finish();
			if (!bytes) throw new Error("nothing recorded");
			return bytes;
		}

		it("gives each track's channels at the frames they change, exactly, and nothing between", () => {
			const inputs = new RecordedInputs(recordTracks(12));
			expect(inputs.tracks).toEqual([
				{ name: "track.0.hand.points", width: 3 },
				{ name: "track.0.face.grid", width: 2 },
			]);
			const given: [number, string, number[]][] = [];
			for (let frame = 0; frame < 12; frame++) {
				inputs.advance(frame / 60);
				inputs.readTracks((name, values) => given.push([frame, name, Array.from(values)]));
			}
			expect(given).toEqual([
				[0, "track.0.hand.points", f32(0.1, 0.25, 0)],
				[0, "track.0.face.grid", f32(0, 2)],
				[4, "track.0.hand.points", f32(0.5, 0.25, Math.PI * 4)],
				[6, "track.0.face.grid", f32(1, 2)],
				[9, "track.0.hand.points", f32(1, 0.25, Math.PI * 9)],
			]);
			inputs.free();
		});

		it("gives every track in effect when asked for all, and nothing after free", () => {
			const inputs = new RecordedInputs(recordTracks(12));
			inputs.advance(7 / 60);
			const names: string[] = [];
			inputs.readTracks((name) => names.push(name));
			expect(names).toEqual(["track.0.hand.points", "track.0.face.grid"]);
			inputs.readTracks((name) => names.push(name));
			expect(names).toHaveLength(2);
			inputs.readTracks((name) => names.push(name), true);
			expect(names).toHaveLength(4);
			inputs.free();
			inputs.readTracks(() => names.push("after free"));
			expect(names).toHaveLength(4);
		});

		it("gives a track that starts late from the frame it starts at, and reuses the array it gives", () => {
			const recorder = new LiveRecorder();
			const values = new Float32Array([0.5, 1.5]);
			for (let frame = 0; frame < 5; frame++) {
				if (frame >= 3) recorder.track("track.0.late", values);
				recorder.record(frame / 60, ["cursor.x"], () => 0);
			}
			const bytes = recorder.finish();
			if (!bytes) throw new Error("nothing recorded");
			const inputs = new RecordedInputs(bytes);
			const arrays = new Set<Float32Array>();
			const frames: number[] = [];
			for (let frame = 0; frame < 5; frame++) {
				inputs.advance(frame / 60);
				inputs.readTracks((_, given) => {
					arrays.add(given);
					frames.push(frame);
				});
			}
			expect(frames).toEqual([3]);
			expect(arrays.size).toBe(1);
			inputs.free();
		});

		it("copies the values it is given, and records a value that isn't a number as 0", () => {
			const recorder = new LiveRecorder();
			const values = new Float32Array([1, Number.NaN]);
			recorder.track("track.0.a", values);
			recorder.record(0, ["cursor.x"], () => 0);
			values.fill(9);
			recorder.record(1 / 60, ["cursor.x"], () => 0);
			const bytes = recorder.finish();
			if (!bytes) throw new Error("nothing recorded");
			const inputs = new RecordedInputs(bytes);
			const given: number[][] = [];
			inputs.advance(0);
			inputs.readTracks((_, v) => given.push(Array.from(v)));
			inputs.advance(1 / 60);
			inputs.readTracks((_, v) => given.push(Array.from(v)));
			expect(given).toEqual([[1, 0]]);
			inputs.free();
		});

		it("refuses a track whose width changes, saying so", () => {
			const recorder = new LiveRecorder();
			recorder.track("track.0.a", new Float32Array(2));
			expect(() => {
				recorder.track("track.0.a", new Float32Array(3));
			}).toThrow("has 2 values, not 3");
		});
	});
});

describe("the tracks of a body tracking", () => {
	it("names a person's set as the live names do, and gives it to the tracker the plan lists under the same id", () => {
		expect(trackName("a1b2c3d4", 1, "rightHand")).toBe("track.a1b2c3d4.1.righthand");
		const recorder = new LiveRecorder();
		const points = new Float32Array([0.5, 0.25]);
		for (let frame = 0; frame < 3; frame++) {
			recorder.track(trackName("a1b2c3d4", 0, "body"), points);
			recorder.record(frame / 60, ["cursor.x", trackName("a1b2c3d4", 0, "body")], () => 0);
		}
		const bytes = recorder.finish();
		if (!bytes) throw new Error("nothing recorded");
		const inputs = new RecordedInputs(bytes);
		// A track's points are not a live value: no column holds them.
		expect(inputs.names).toEqual(["cursor.x"]);
		const given: { tracker: number; person: number; set: number; values: number[] }[] = [];
		const plan = {
			trackers: [{ id: "ffff0000" }, { id: "a1b2c3d4" }],
			setTracking: (tracker: number, person: number, set: number, values: Float32Array) => {
				given.push({ tracker, person, set, values: Array.from(values) });
			},
		};
		inputs.advance(0);
		giveTracks(inputs, plan, false);
		expect(given).toEqual([{ tracker: 1, person: 0, set: 0, values: [0.5, 0.25] }]);
		// Nothing changed: nothing is given again, unless all is asked for.
		inputs.advance(1 / 60);
		giveTracks(inputs, plan, false);
		expect(given).toHaveLength(1);
		giveTracks(inputs, plan, true);
		expect(given).toHaveLength(2);
		inputs.free();
	});

	it("gives a plan's tracker the recorded one at its place when its id has changed", () => {
		const recorder = new LiveRecorder();
		recorder.track(trackName("a1b2c3d4", 0, "face"), new Float32Array([1]));
		recorder.record(0, ["cursor.x"], () => 0);
		const bytes = recorder.finish();
		if (!bytes) throw new Error("nothing recorded");
		const inputs = new RecordedInputs(bytes);
		const given: number[] = [];
		const plan = {
			trackers: [{ id: "99999999" }],
			setTracking: (tracker: number) => given.push(tracker),
		};
		inputs.advance(0);
		giveTracks(inputs, plan, true);
		expect(given).toEqual([0]);
		inputs.free();
	});
});

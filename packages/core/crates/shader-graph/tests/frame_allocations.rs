//! Heap allocations while the player records a frame of the perf projects. This is its own
//! test binary, so the counting allocator sees no other test. The plans are made here, as
//! `player_traces` makes them, since `player-core` can't depend on `shader-graph`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use player_core::clock::{Clock, Timing};
use player_core::player::{ColourSpace, FrameInputs, Player};
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::{GraphModel, GraphProject};

const WARM_UP: usize = 60;
const COUNTED: usize = 10;
/// Allocations allowed over the counted frames of each project: a steady frame makes none, but a
/// pool's list of free textures can still grow once in a while.
const MAX_ALLOCATIONS: u64 = 10;
const FPS: f64 = 60.0;
const CANVAS: (u32, u32) = (512, 512);

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// A perf project by name, or a GPU fixture by its folder (`gpu/<name>`).
fn load(name: &str) -> Player {
    let file = match name.strip_prefix("gpu/") {
        Some(folder) => format!("fixtures/gpu/{folder}/project.json"),
        None => format!("fixtures/perf/{name}.json"),
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .join(file);
    let json = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let project = GraphProject::from_json(&json).expect("the project loads");
    let plan = GraphModel::new(project)
        .generate()
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .plan;
    let (player_plan, program) = to_player_plan(&plan).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut player = Player::load(player_plan, program)
        .unwrap_or_else(|code| panic!("{name}: load failed with {code}"));
    player.set_canvas(CANVAS.0, CANVAS.1);
    player
}

/// Plays `frames` frames from `clock`, each with its inputs, and returns the frames' timings.
fn play(player: &mut Player, clock: &mut Clock, frames: usize) -> Vec<(u64, f64)> {
    let mut out = Vec::with_capacity(frames);
    for _ in 0..frames {
        let inputs = FrameInputs {
            time: clock.time,
            delta: clock.delta,
            frame: clock.frame as f64,
        };
        let before = ALLOCATIONS.load(Ordering::SeqCst);
        let start = Instant::now();
        player
            .frame(inputs, ColourSpace::Srgb, None, false)
            .expect("the frame records");
        let seconds = start.elapsed().as_secs_f64();
        let allocated = ALLOCATIONS.load(Ordering::SeqCst) - before;
        out.push((allocated as u64, seconds));
        clock.tick(1.0 / FPS);
        clock.drawn();
    }
    out
}

fn clock() -> Clock {
    let mut clock = Clock::new(Timing {
        fps: FPS,
        realtime: false,
    });
    clock.seek(0.0);
    clock
}

#[test]
fn frames_allocate_within_the_bound() {
    for name in ["demo", "large", "gpu/audio-level-spectrum"] {
        let mut player = load(name);
        let mut clock = clock();
        play(&mut player, &mut clock, WARM_UP);
        let counted = play(&mut player, &mut clock, COUNTED);
        let total: u64 = counted.iter().map(|(n, _)| n).sum();
        eprintln!(
            "{name}: {total} allocations over {COUNTED} frames, {:.1} per frame",
            total as f64 / COUNTED as f64
        );
        // Loops, simulations and textures given back make the rest.
        assert!(
            total <= MAX_ALLOCATIONS,
            "{name}: {total} allocations over {COUNTED} frames, more than {MAX_ALLOCATIONS}"
        );
    }
}

/// Time per frame of `player.frame` alone, after warm-up: the median of `RUNS` runs of `TIMED`
/// frames each, with time advancing by 1/60 s. Ignored by default; run with
/// `cargo test --release -p shader-graph --test frame_allocations -- --ignored --nocapture`.
#[test]
#[ignore = "a timing, run by hand in release"]
fn frame_time() {
    const TIMED: usize = 2_000;
    const RUNS: usize = 5;
    for name in ["demo", "large", "gpu/datamosh-scaled"] {
        let mut player = load(name);
        let mut clock = clock();
        play(&mut player, &mut clock, WARM_UP);
        let mut medians: Vec<f64> = (0..RUNS)
            .map(|_| {
                let mut times: Vec<f64> = play(&mut player, &mut clock, TIMED)
                    .into_iter()
                    .map(|(_, seconds)| seconds * 1e6)
                    .collect();
                times.sort_by(f64::total_cmp);
                times[times.len() / 2]
            })
            .collect();
        medians.sort_by(f64::total_cmp);
        eprintln!(
            "{name}: median {:.1} us per frame, runs {:?} us ({RUNS} runs of {TIMED} frames)",
            medians[RUNS / 2],
            medians
                .iter()
                .map(|m| (m * 10.0).round() / 10.0)
                .collect::<Vec<_>>()
        );
    }
}

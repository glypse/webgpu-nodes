//! The player's logic as a WebAssembly module with raw exports over linear
//! memory: the render plan and its frame program are loaded, and each frame's
//! command list is written into memory, where the backend reads it through
//! typed-array views. See `commands.rs` for the format.
//!
//! Return codes: 0 is success; others are listed on each export.

extern crate alloc;

// Only for the player's own module: a module linking this crate, such as the core's, would
// take the allocator too, and talc's slows down badly in a large, long-lived heap.
/// SAFETY: The module runs single-threaded (WebAssembly without threads).
#[cfg(all(target_arch = "wasm32", feature = "module"))]
#[global_allocator]
static ALLOCATOR: talc::wasm::WasmDynamicTalc = talc::wasm::new_wasm_dynamic_allocator();

/// Whether this build has the player binary's allocator, which a module linking the crate
/// must not.
pub const OWN_ALLOCATOR: bool = cfg!(feature = "module");

pub mod clock;
pub mod commands;
pub mod player;
mod reuse;
mod walk;

#[cfg(not(target_arch = "wasm32"))]
pub mod generate;

use core::cell::UnsafeCell;
use core::slice;

use frame_ir::Program;
use player::{FrameInputs, MediaInfo, Player, VideoSample};

/// The loaded player. WebAssembly runs one thread, and the exports are the only users.
struct PlayerSlot(UnsafeCell<Option<Player>>);

// SAFETY: a WebAssembly module here runs on one thread, and no export keeps a reference across calls.
unsafe impl Sync for PlayerSlot {}

static PLAYER: PlayerSlot = PlayerSlot(UnsafeCell::new(None));

fn player() -> Option<&'static mut Player> {
    // SAFETY: see `PlayerSlot`.
    unsafe { (*PLAYER.0.get()).as_mut() }
}

/// The samples `set_media_samples` takes: triples of id, start and end, as numbers.
pub fn video_samples(values: &[f64]) -> Vec<VideoSample> {
    values
        .as_chunks::<3>()
        .0
        .iter()
        .map(|[id, start, end]| VideoSample {
            id: *id as u64,
            start: *start,
            end: *end,
        })
        .collect()
}

/// Alignment of every buffer `alloc` gives, so the host can view it as floats or words.
const ALIGN: usize = 8;

/// Allocates `len` bytes for the host to write into, 8-byte aligned; 0 when that fails.
/// Free with `dealloc` and the same `len`.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    // SAFETY: the layout has a non-zero size and a power-of-two alignment.
    unsafe { alloc::alloc::alloc(layout(len)) }
}

/// Frees a buffer from `alloc`.
///
/// # Safety
/// `pointer` and `len` must be those of an `alloc(len)` call not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(pointer: *mut u8, len: usize) {
    unsafe { alloc::alloc::dealloc(pointer, layout(len)) }
}

fn layout(len: usize) -> core::alloc::Layout {
    // SAFETY: `len` is at least 1 and `ALIGN` is a power of two; the size can't
    // exceed `isize::MAX` for a buffer the host could have allocated.
    unsafe { core::alloc::Layout::from_size_align_unchecked(len.max(1), ALIGN) }
}

/// Loads a project file (`player_plan::file`) and its plan and frame program. 0; 1 when the
/// bytes aren't a project file or the plan doesn't decode; 2 when the plan refers to what it
/// doesn't have; 3 when the file is of a newer major version than this player reads.
///
/// # Safety
/// `pointer` must address `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_load(pointer: *const u8, len: usize) -> i32 {
    let bytes = unsafe { slice::from_raw_parts(pointer, len) };
    let file = match player_plan::file::File::read(bytes) {
        Ok(file) => file,
        Err(player_plan::file::FileError::NewerMajor { .. }) => return 3,
        Err(player_plan::file::FileError::Malformed) => return 1,
    };
    let Some(plan_bytes) = file.section(player_plan::file::PLAN) else {
        return 1;
    };
    let Ok((plan, program)) = postcard::from_bytes::<(player_plan::Plan, Program)>(plan_bytes)
    else {
        return 1;
    };
    match Player::load(plan, program) {
        Ok(loaded) => {
            // SAFETY: see `PlayerSlot`.
            unsafe { *PLAYER.0.get() = Some(loaded) };
            0
        }
        Err(_) => 2,
    }
}

/// Sets the format the frame is drawn into, by its code in `player_plan::Format::ALL`. 0; 1 before `player_load`; 2 for an unknown code.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_target_format(format: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    match player_plan::Format::ALL.get(format as usize) {
        Some(format) => {
            player.set_target_format(*format);
            0
        }
        None => 2,
    }
}

/// Sets the canvas size, the largest texture side and the device's uniform block alignment. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_canvas(
    width: u32,
    height: u32,
    max_dimension: u32,
    block_alignment: u32,
) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_canvas(width, height);
    player.set_limits(max_dimension, block_alignment);
    0
}

/// Sets the uniforms: postcard-encoded `Vec<(String, Vec<f64>)>`, exact for i32 and u32. With `update`
/// non-zero the named ones change and the rest stay. 0; 1 before `player_load`; 2 when it doesn't decode.
///
/// # Safety
/// `pointer` must address `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_set_uniforms(pointer: *const u8, len: usize, update: u32) -> i32 {
    let bytes = unsafe { slice::from_raw_parts(pointer, len) };
    let Ok(values) = postcard::from_bytes::<
        alloc::vec::Vec<(alloc::string::String, alloc::vec::Vec<f64>)>,
    >(bytes) else {
        return 2;
    };
    let Some(player) = player() else { return 1 };
    if update == 0 {
        player.set_uniforms(values);
    } else {
        player.update_uniforms(values);
    }
    0
}

/// Reports an asset's decoded size and duration in seconds. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_media(asset: u32, width: u32, height: u32, duration: f64) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_media(
        asset,
        MediaInfo {
            width,
            height,
            duration,
        },
    );
    0
}

/// Reports that asset `asset` now shows other pixels: `version` differs from the last one reported
/// whenever they may have changed. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_media_version(asset: u32, version: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_media_version(asset, version);
    0
}

/// Reports the decoded samples of asset `asset`'s video: `count` triples of sample id, start and
/// end in seconds, as f64s, in order. 0; 1 before `player_load`.
///
/// # Safety
/// `pointer` must address `count * 3` readable, 8-byte aligned f64s (as `alloc` gives).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_set_media_samples(
    asset: u32,
    pointer: *const f64,
    count: usize,
) -> i32 {
    let Some(player) = player() else { return 1 };
    let values = unsafe { slice::from_raw_parts(pointer, count * 3) };
    player.set_media_samples(asset, video_samples(values));
    0
}

/// With `draw_all` non-zero, every frame runs every draw, as a timing needs. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_draw_all(draw_all: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_draw_all(draw_all != 0);
    0
}

/// With `alias` zero, a pass that only copies a loop's result is drawn rather than handed over, as a
/// test compares. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_alias(alias: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_alias(alias != 0);
    0
}

/// Asks for direct drawing when `direct` is non-zero: a frame that presents to a surface draws the
/// last pass straight into it. Returns 1 when direct drawing is on after the call, which needs a
/// plan with a direct pass, else 0.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_direct(direct: u32) -> u32 {
    let Some(player) = player() else { return 0 };
    u32::from(player.set_direct(direct != 0))
}

/// Makes the next frame run every draw, after a frame's commands weren't carried out. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_invalidate() -> i32 {
    let Some(player) = player() else { return 1 };
    player.invalidate();
    0
}

/// Records the commands of a frame at `time`, `delta` and `frame`. `colour` is 1 for
/// Display P3. `present` is 0 for none, 1 for a surface (`present_target`), 2 for the
/// readback texture. `held` is non-zero when the surface already shows the frame's
/// result, so the present is left out unless a draw rewrote it. `exact` is non-zero to
/// have media decoded before its draws.
/// 0; 1 before `player_load`; a failure code from `player::ERR_*` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn player_frame(
    time: f64,
    delta: f64,
    frame: f64,
    colour: u32,
    present: u32,
    present_target: u32,
    premultiply: u32,
    held: u32,
    exact: u32,
) -> u32 {
    let Some(player) = player() else { return 1 };
    let colour = player::colour_from_code(colour);
    let present =
        player::present_from_codes(present, present_target, colour, premultiply != 0, held != 0);
    match player.frame(
        FrameInputs { time, delta, frame },
        colour,
        present,
        exact != 0,
    ) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

/// Where the last frame's commands are, in linear memory, and how many words.
#[unsafe(no_mangle)]
pub extern "C" fn player_commands_ptr() -> *const u32 {
    player().map_or(core::ptr::null(), |p| p.commands().as_ptr())
}

/// How many words of commands the last frame wrote.
#[unsafe(no_mangle)]
pub extern "C" fn player_commands_len() -> usize {
    player().map_or(0, |p| p.commands().len())
}

/// Where the data region is in linear memory: the uniform blocks and the frame's blocks.
/// Commands' byte offsets are from here. Valid until the next frame.
#[unsafe(no_mangle)]
pub extern "C" fn player_data_ptr() -> *const u8 {
    player().map_or(core::ptr::null(), |p| p.data().as_ptr())
}

/// How many bytes the data region holds.
#[unsafe(no_mangle)]
pub extern "C" fn player_data_len() -> usize {
    player().map_or(0, |p| p.data().len())
}

/// Makes the next frame recreate the backend's textures and uniforms (a lost context); the simulations start over.
#[unsafe(no_mangle)]
pub extern "C" fn player_lost() -> i32 {
    let Some(player) = player() else { return 1 };
    player.lost();
    0
}

/// Makes every simulation start over on the next frame.
#[unsafe(no_mangle)]
pub extern "C" fn player_reset_state() -> i32 {
    let Some(player) = player() else { return 1 };
    player.reset_state();
    0
}

/// The project clock: it outlives the plan, so a new plan keeps the time.
struct ClockSlot(UnsafeCell<Option<clock::Clock>>);

// SAFETY: as for `PlayerSlot`.
unsafe impl Sync for ClockSlot {}

static CLOCK: ClockSlot = ClockSlot(UnsafeCell::new(None));

fn clock() -> &'static mut clock::Clock {
    // SAFETY: see `PlayerSlot`.
    unsafe {
        (*CLOCK.0.get()).get_or_insert_with(|| {
            clock::Clock::new(clock::Timing {
                fps: 60.0,
                realtime: false,
            })
        })
    }
}

/// Sets the clock's timing: frames per second, and real time when `realtime` is non-zero. Re-snaps time.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_timing(fps: f64, realtime: u32) -> i32 {
    clock().set_timing(clock::Timing {
        fps,
        realtime: realtime != 0,
    });
    0
}

/// Advances the clock by `elapsed` seconds; 1 when a frame is due.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_tick(elapsed: f64) -> u32 {
    u32::from(clock().tick(elapsed))
}

/// The clock has drawn its current frame.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_drawn() -> i32 {
    clock().drawn();
    0
}

/// Jumps the clock to `time` seconds.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_seek(time: f64) -> i32 {
    clock().seek(time);
    0
}

/// Moves the clock by `frames` whole frames.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_step(frames: f64) -> i32 {
    clock().step(frames as i64);
    0
}

/// The clock's time, delta and frame, as `[time, delta, frame]`, written to `out` (three floats).
///
/// # Safety
/// `out` must address three writable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_clock_read(out: *mut f64) {
    let out = unsafe { slice::from_raw_parts_mut(out, 3) };
    let clock = clock();
    out[0] = clock.time;
    out[1] = clock.delta;
    out[2] = clock.frame as f64;
}

/// The texture the last frame drew into, which can be read back once submitted; 0 before a frame.
#[unsafe(no_mangle)]
pub extern "C" fn player_target() -> u32 {
    player().and_then(|p| p.target()).unwrap_or(0)
}

/// Where the name of asset `asset` is in linear memory, and how many bytes it takes; length 0 when there's no such asset.
/// Valid until the plan is unloaded.
///
/// # Safety
/// `length` must point to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_asset_name(asset: u32, length: *mut usize) -> *const u8 {
    let name = player().and_then(|p| p.asset_names().get(asset as usize));
    match name {
        Some(name) => {
            unsafe { *length = name.len() };
            name.as_ptr()
        }
        None => {
            unsafe { *length = 0 };
            core::ptr::null()
        }
    }
}

/// The name of live value `index`, in the order `player_set_live` takes their values: null past the
/// last. The bytes belong to the player.
///
/// # Safety
/// `length` must point to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_live_name(index: u32, length: *mut usize) -> *const u8 {
    let name = player().and_then(|p| p.live_names().get(index as usize));
    match name {
        Some(name) => {
            unsafe { *length = name.len() };
            name.as_ptr()
        }
        None => {
            unsafe { *length = 0 };
            core::ptr::null()
        }
    }
}

/// Sets the live values, `count` little-endian f64s in the order of `player_live_name`, for the
/// next frame. 0; 1 before `player_load`.
///
/// # Safety
/// `pointer` must address `count` f64s' bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_set_live(pointer: *const u8, count: usize) -> i32 {
    let Some(player) = player() else { return 1 };
    let values = (0..count)
        .map(|i| unsafe { core::ptr::read_unaligned(pointer.add(i * 8).cast::<f64>()) })
        .collect();
    player.set_live(values);
    0
}

/// The live value `index` the plan reads now, in the order of `player_live_name`: NaN past the
/// last, and before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_live_value(index: u32) -> f64 {
    player()
        .and_then(|p| p.live_values().get(index as usize).copied())
        .unwrap_or(f64::NAN)
}

/// How many trackers the plan runs: `player_set_tracking` numbers them by their place. 0 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_tracker_count() -> u32 {
    player().map_or(0, |p| p.trackers().len() as u32)
}

/// Writes tracker `index`'s fields to `out` as eight f64s: its kind (0 camera, 1 video, 2 image),
/// hands, body and face (each 0 or 1), quality (0 lite, 1 full, 2 heavy), people, gpu (0 or 1),
/// and the sets it reads as bits (bit `n` for `frame_ir::tracking::Set` index `n`). 0; 1 when there
/// is no such tracker, and `out` is left as it was.
///
/// # Safety
/// `out` must address eight writable f64s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_tracker_fields(index: u32, out: *mut f64) -> i32 {
    let Some(tracker) = player().and_then(|p| p.trackers().get(index as usize)) else {
        return 1;
    };
    let sets = tracker
        .sets
        .iter()
        .filter(|set| **set < 32)
        .fold(0u32, |bits, set| bits | (1u32 << *set));
    let fields = [
        match tracker.kind {
            player_plan::TrackerSource::Camera => 0.0,
            player_plan::TrackerSource::Video => 1.0,
            player_plan::TrackerSource::Image => 2.0,
        },
        f64::from(u8::from(tracker.hands)),
        f64::from(u8::from(tracker.body)),
        f64::from(u8::from(tracker.face)),
        match tracker.quality {
            player_plan::TrackerQuality::Lite => 0.0,
            player_plan::TrackerQuality::Full => 1.0,
            player_plan::TrackerQuality::Heavy => 2.0,
        },
        f64::from(tracker.people),
        f64::from(u8::from(tracker.gpu)),
        f64::from(sets),
    ];
    unsafe { slice::from_raw_parts_mut(out, fields.len()) }.copy_from_slice(&fields);
    0
}

/// Where the id of tracker `index` is in linear memory, and how many bytes it takes; length 0 when
/// there's no such tracker. Valid until the plan is unloaded.
///
/// # Safety
/// `length` must point to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_tracker_id(index: u32, length: *mut usize) -> *const u8 {
    let id = player().and_then(|p| p.trackers().get(index as usize).map(|t| t.id.as_str()));
    let (pointer, len) = tracker_text(id);
    unsafe { *length = len };
    pointer
}

/// Where the source (the media name of its picture) of tracker `index` is in linear memory, and how
/// many bytes it takes; length 0 when there's no such tracker. Valid until the plan is unloaded.
///
/// # Safety
/// `length` must point to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_tracker_source(index: u32, length: *mut usize) -> *const u8 {
    let source = player().and_then(|p| p.trackers().get(index as usize).map(|t| t.source.as_str()));
    let (pointer, len) = tracker_text(source);
    unsafe { *length = len };
    pointer
}

/// A tracker's string as the exports give it: where its bytes are and how many, null and 0 for none.
fn tracker_text(text: Option<&str>) -> (*const u8, usize) {
    match text {
        Some(text) => (text.as_ptr(), text.len()),
        None => (core::ptr::null(), 0),
    }
}

/// Tracker `index`'s smoothing for the last frame recorded, from 0 to 1: NaN before the first frame,
/// and for no such tracker.
#[unsafe(no_mangle)]
pub extern "C" fn player_tracker_smoothing(index: u32) -> f64 {
    player().map_or(f64::NAN, |p| p.tracker_smoothing(index))
}

/// Gives one person's one set of tracker `tracker`: `count` f32s, its points (`frame_ir::tracking::Set::stride`
/// numbers each), or 0 for a set not found. Sets nothing for a tracker, person or set the plan doesn't have. 0; 1 before `player_load`.
///
/// # Safety
/// `pointer` must address `count` f32s, 4-byte aligned (as `alloc` gives).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_set_tracking(
    tracker: u32,
    person: u32,
    set: u32,
    pointer: *const f32,
    count: usize,
) -> i32 {
    let Some(player) = player() else { return 1 };
    let values = unsafe { slice::from_raw_parts(pointer, count) };
    player.set_tracking(tracker, person, set, values);
    0
}

/// Writes each tracker's video seconds and smoothing for a frame at `time`, `delta` and `frame`, to
/// `out`: two f64s per tracker, in order of `player_tracker_count` (`Player::tracker_seconds`).
/// NaN where not given. Records nothing. 0; 1 before `player_load`.
///
/// # Safety
/// `out` must address `2 * player_tracker_count()` writable f64s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_tracker_seconds(
    time: f64,
    delta: f64,
    frame: f64,
    out: *mut f64,
) -> i32 {
    let Some(player) = player() else { return 1 };
    let frames = player.tracker_seconds(FrameInputs { time, delta, frame });
    let out = unsafe { slice::from_raw_parts_mut(out, frames.len() * 2) };
    for (pair, frame) in out.as_chunks_mut::<2>().0.iter_mut().zip(frames) {
        pair[0] = frame.seconds;
        pair[1] = frame.smoothing;
    }
    0
}

/// Frees the player and the frame program.
#[unsafe(no_mangle)]
pub extern "C" fn player_unload() {
    // SAFETY: see `PlayerSlot`.
    unsafe { *PLAYER.0.get() = None };
}

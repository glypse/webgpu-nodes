//! The player's logic as a WebAssembly module with raw exports over linear
//! memory: the render plan and its frame program are loaded, and each frame's
//! command list is written into memory, where the backend reads it through
//! typed-array views. See `commands.rs` for the format.
//!
//! The exports of the frame program alone (`load`, `set_refs`, `evaluate`) are
//! the earlier evaluator, kept for the core's checks; the player's are `player_*`.
//! Return codes: 0 is success; others are listed on each export.

extern crate alloc;

// Only for the player's own module: a module linking this crate, such as the core's, would
// take the allocator too, and talc's slows down badly in a large, long-lived heap.
/// SAFETY: The module runs single-threaded (WebAssembly without threads).
#[cfg(all(target_arch = "wasm32", feature = "module"))]
#[global_allocator]
static ALLOCATOR: talc::TalckWasm = talc::Talc::new(unsafe { talc::WasmHandler::new() }).lock();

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

use frame_ir::{FRAME_SLOT_WIDTH, InputSlot, Lanes, Program, Ref, Run, Schedule, write_slot};
use player::{FrameInputs, MediaInfo, Player, VideoSample};

struct State {
    program: Program,
    run: Run,
    refs: Vec<Ref>,
    /// The schedule of `refs`, built when they're set.
    schedule: Schedule,
    /// The inputs of the last evaluation other than the pass size, loops, textures and sizes.
    frame: Vec<f32>,
    /// Where each of the program's sources is in the inputs, and the sources' values of the last evaluation.
    slots: Vec<InputSlot>,
    sources: Vec<Lanes>,
}

/// The loaded frame program and the player. WebAssembly runs one thread, and the exports are the only users.
struct Loaded(UnsafeCell<Option<State>>);

// SAFETY: a WebAssembly module here runs on one thread, and no export keeps a reference across calls.
unsafe impl Sync for Loaded {}

static STATE: Loaded = Loaded(UnsafeCell::new(None));

struct PlayerSlot(UnsafeCell<Option<Player>>);

// SAFETY: as for `Loaded`.
unsafe impl Sync for PlayerSlot {}

static PLAYER: PlayerSlot = PlayerSlot(UnsafeCell::new(None));

fn state() -> Option<&'static mut State> {
    // SAFETY: see `Loaded`.
    unsafe { (*STATE.0.get()).as_mut() }
}

fn player() -> Option<&'static mut Player> {
    // SAFETY: see `Loaded`.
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

/// The floats each reference's slot holds in `evaluate`'s output.
#[unsafe(no_mangle)]
pub extern "C" fn slot_width() -> usize {
    FRAME_SLOT_WIDTH
}

/// Loads a program from its binary form. 0, or 1 when the bytes don't decode.
///
/// # Safety
/// `pointer` must address `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load(pointer: *const u8, len: usize) -> i32 {
    let bytes = unsafe { slice::from_raw_parts(pointer, len) };
    let Ok(program) = postcard::from_bytes::<Program>(bytes) else {
        return 1;
    };
    let run = program.run_state();
    let slots = program.input_slots();
    let schedule = program.schedule(&[]);
    // SAFETY: see `Loaded`.
    unsafe {
        *STATE.0.get() = Some(State {
            program,
            run,
            refs: Vec::new(),
            schedule,
            frame: Vec::new(),
            slots,
            sources: Vec::new(),
        });
    }
    0
}

/// How many flat inputs `evaluate` takes; 0 before a successful `load`.
#[unsafe(no_mangle)]
pub extern "C" fn input_length() -> usize {
    state().map_or(0, |s| s.program.input_length())
}

/// Sets the references `evaluate` writes, as `count` triples of step, register and
/// component (`u32::MAX` for the whole value). 0; 1 before a `load`; 2 when a
/// reference isn't a value outside the program's loops.
///
/// # Safety
/// `pointer` must address `count * 3` readable `u32`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_refs(pointer: *const u32, count: usize) -> i32 {
    let Some(state) = state() else {
        return 1;
    };
    let triples = unsafe { slice::from_raw_parts(pointer, count * 3) };
    let mut refs = Vec::with_capacity(count);
    for triple in triples.as_chunks::<3>().0 {
        let (step, reg, component) = (triple[0], triple[1], triple[2]);
        if !state.program.is_top_level(step as usize) {
            return 2;
        }
        refs.push(Ref {
            step,
            reg,
            component: if component == u32::MAX {
                None
            } else {
                match u8::try_from(component) {
                    Ok(c) => Some(c),
                    Err(_) => return 2,
                }
            },
        });
    }
    state.schedule = state.program.schedule(&refs);
    state.refs = refs;
    0
}

/// How many references `set_refs` gave.
#[unsafe(no_mangle)]
pub extern "C" fn ref_count() -> usize {
    state().map_or(0, |s| s.refs.len())
}

/// Evaluates the references for one frame from `inputs` into `out`,
/// `FRAME_SLOT_WIDTH` floats per reference in the order `set_refs` gave.
/// 0; 1 before a `load`; 2 when `inputs` isn't `input_length()` long; 3 when `out`
/// is too short; 4 when a value has more components than a register holds.
///
/// # Safety
/// `inputs` must address `inputs_len` readable floats and `out` `out_len`
/// writable ones.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn evaluate(
    inputs: *const f32,
    inputs_len: usize,
    out: *mut f32,
    out_len: usize,
) -> i32 {
    let Some(state) = state() else {
        return 1;
    };
    let inputs = unsafe { slice::from_raw_parts(inputs, inputs_len) };
    if inputs.len() != state.program.input_length() {
        return 2;
    }
    let out = unsafe { slice::from_raw_parts_mut(out, out_len) };
    if out.len() < state.refs.len() * FRAME_SLOT_WIDTH {
        return 3;
    }
    // The block values and uniforms are part of the frame's inputs, so they're compared too.
    let frame_base = state.program.block_base();
    let same_frame = state.frame.len() == 5 + inputs.len() - frame_base
        && state.frame[..5] == inputs[..5]
        && state.frame[5..] == inputs[frame_base..];
    if !same_frame {
        state.frame.clear();
        state.frame.extend_from_slice(&inputs[..5]);
        state.frame.extend_from_slice(&inputs[frame_base..]);
    }
    Program::source_lanes_into(&state.slots, inputs, &mut state.sources);
    let done = state.program.run(
        &mut state.run,
        &state.sources,
        !same_frame,
        &state.schedule,
        |i, value| {
            let at = i * FRAME_SLOT_WIDTH;
            write_slot(&mut out[at..at + FRAME_SLOT_WIDTH], value);
        },
    );
    if done { 0 } else { 4 }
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
            // SAFETY: see `Loaded`.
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

/// Sets the canvas size and the largest texture side. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_canvas(width: u32, height: u32, max_dimension: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_canvas(width, height);
    player.set_limits(max_dimension);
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

// SAFETY: as for `Loaded`.
unsafe impl Sync for ClockSlot {}

static CLOCK: ClockSlot = ClockSlot(UnsafeCell::new(None));

fn clock() -> &'static mut clock::Clock {
    // SAFETY: see `Loaded`.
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

/// Frees the player and the frame program.
#[unsafe(no_mangle)]
pub extern "C" fn player_unload() {
    // SAFETY: see `Loaded`.
    unsafe { *PLAYER.0.get() = None };
}

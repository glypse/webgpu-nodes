//! The player's logic as a WebAssembly module with raw exports over linear
//! memory: the render plan and its frame program are loaded, and each frame's
//! command list is written into memory, where the backend reads it through
//! typed-array views. See `commands.rs` for the format.
//!
//! The exports of the frame program alone (`load`, `set_refs`, `evaluate`) are
//! the earlier evaluator, kept for the core's checks; the player's are `player_*`.
//! Return codes: 0 is success; others are listed on each export.

extern crate alloc;

/// SAFETY: The module runs single-threaded (WebAssembly without threads).
#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOCATOR: talc::TalckWasm = talc::Talc::new(unsafe { talc::WasmHandler::new() }).lock();

pub mod clock;
pub mod commands;
pub mod player;
mod walk;

#[cfg(not(target_arch = "wasm32"))]
pub mod generate;

use core::cell::UnsafeCell;
use core::slice;

use frame_ir::{FRAME_SLOT_WIDTH, InputSlot, Lanes, Program, Ref, Run, write_slot};
use player::{ColourSpace, FrameInputs, MediaInfo, Player, Present, PresentTo};

struct State {
    program: Program,
    run: Run,
    refs: Vec<Ref>,
    /// The inputs of the last evaluation other than the pass size, loops and textures.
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
    // SAFETY: see `Loaded`.
    unsafe {
        *STATE.0.get() = Some(State {
            program,
            run,
            refs: Vec::new(),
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
    let uniform_base = state.program.uniform_base();
    let same_frame = state.frame.len() == 5 + inputs.len() - uniform_base
        && state.frame[..5] == inputs[..5]
        && state.frame[5..] == inputs[uniform_base..];
    if !same_frame {
        state.frame.clear();
        state.frame.extend_from_slice(&inputs[..5]);
        state.frame.extend_from_slice(&inputs[uniform_base..]);
    }
    Program::source_lanes_into(&state.slots, inputs, &mut state.sources);
    let done = state.program.run(
        &mut state.run,
        &state.sources,
        !same_frame,
        &state.refs,
        |i, value| {
            let at = i * FRAME_SLOT_WIDTH;
            write_slot(&mut out[at..at + FRAME_SLOT_WIDTH], value);
        },
    );
    if done { 0 } else { 4 }
}

/// Loads a render plan and its frame program, postcard-encoded as `(Plan, Program)`.
/// 0; 1 when the bytes don't decode; 2 when the plan refers to what it doesn't have.
///
/// # Safety
/// `pointer` must address `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_load(pointer: *const u8, len: usize) -> i32 {
    let bytes = unsafe { slice::from_raw_parts(pointer, len) };
    let Ok((plan, program)) = postcard::from_bytes::<(player_plan::Plan, Program)>(bytes) else {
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

/// Sets the canvas size and the largest texture side. 0; 1 before `player_load`.
#[unsafe(no_mangle)]
pub extern "C" fn player_set_canvas(width: u32, height: u32, max_dimension: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    player.set_canvas(width, height);
    player.set_limits(max_dimension);
    0
}

/// Sets the uniforms: postcard-encoded `Vec<(String, Vec<f32>)>`. With `update`
/// non-zero the named ones change and the rest stay. 0; 1 before `player_load`; 2 when it doesn't decode.
///
/// # Safety
/// `pointer` must address `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_set_uniforms(pointer: *const u8, len: usize, update: u32) -> i32 {
    let bytes = unsafe { slice::from_raw_parts(pointer, len) };
    let Ok(values) = postcard::from_bytes::<
        alloc::vec::Vec<(alloc::string::String, alloc::vec::Vec<f32>)>,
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

/// Records the commands of a frame at `time`, `delta` and `frame`. `colour` is 1 for
/// Display P3. `present` is 0 for none, 1 for a surface (`present_target`), 2 for the
/// readback texture. `exact` is non-zero to have media decoded before its draws.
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
    exact: u32,
) -> u32 {
    let Some(player) = player() else { return 1 };
    let colour = if colour == 1 {
        ColourSpace::DisplayP3
    } else {
        ColourSpace::Srgb
    };
    let present = match present {
        0 => None,
        1 => Some(Present {
            to: PresentTo::Surface(present_target),
            colour,
            premultiply: premultiply != 0,
        }),
        _ => Some(Present {
            to: PresentTo::Readback,
            colour,
            premultiply: premultiply != 0,
        }),
    };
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

/// Sets the clock's timing: frames per second, and real time when `realtime` is non-zero. Re-snaps time.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_timing(fps: f64, realtime: u32) -> i32 {
    let Some(player) = player() else { return 1 };
    player.clock.set_timing(clock::Timing {
        fps,
        realtime: realtime != 0,
    });
    0
}

/// Advances the clock by `elapsed` seconds; 1 when a frame is due.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_tick(elapsed: f64) -> u32 {
    let Some(player) = player() else { return 0 };
    u32::from(player.clock.tick(elapsed))
}

/// The clock has drawn its current frame.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_drawn() -> i32 {
    let Some(player) = player() else { return 1 };
    player.clock.drawn();
    0
}

/// Jumps the clock to `time` seconds.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_seek(time: f64) -> i32 {
    let Some(player) = player() else { return 1 };
    player.clock.seek(time);
    0
}

/// Moves the clock by `frames` whole frames.
#[unsafe(no_mangle)]
pub extern "C" fn player_clock_step(frames: f64) -> i32 {
    let Some(player) = player() else { return 1 };
    player.clock.step(frames as i64);
    0
}

/// The clock's time, delta and frame, as `[time, delta, frame]`, written to `out` (three floats).
///
/// # Safety
/// `out` must address three writable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn player_clock_read(out: *mut f64) -> i32 {
    let Some(player) = player() else { return 1 };
    let out = unsafe { slice::from_raw_parts_mut(out, 3) };
    out[0] = player.clock.time;
    out[1] = player.clock.delta;
    out[2] = player.clock.frame as f64;
    0
}

/// Frees the player and the frame program.
#[unsafe(no_mangle)]
pub extern "C" fn player_unload() {
    // SAFETY: see `Loaded`.
    unsafe { *PLAYER.0.get() = None };
}

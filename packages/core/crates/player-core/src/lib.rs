//! The player's frame evaluator as a WebAssembly module with raw exports over
//! linear memory. A component loads the lowered frame program (the bytes of
//! `FrameProgram.binary()` in the core's WASM), sets the references it wants,
//! then evaluates them each frame from the flat inputs the program's layout
//! gives. Results are written as `FRAME_SLOT_WIDTH` floats per reference.
//!
//! Return codes: 0 is success; the others are listed on each export.

extern crate alloc;

use core::cell::UnsafeCell;
use core::slice;

use frame_ir::{FRAME_SLOT_WIDTH, Program, Ref, Run, write_slot};

struct State {
    program: Program,
    run: Run,
    refs: Vec<Ref>,
    /// The inputs of the last evaluation other than the pass size, loops and textures.
    frame: Vec<f32>,
}

/// The loaded program. WebAssembly runs one thread, and the exports are the only users.
struct Loaded(UnsafeCell<Option<State>>);

// SAFETY: a WebAssembly module here runs on one thread, and no export keeps a reference across calls.
unsafe impl Sync for Loaded {}

static STATE: Loaded = Loaded(UnsafeCell::new(None));

fn state() -> Option<&'static mut State> {
    // SAFETY: see `Loaded`.
    unsafe { (*STATE.0.get()).as_mut() }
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
    // SAFETY: see `Loaded`.
    unsafe {
        *STATE.0.get() = Some(State {
            program,
            run,
            refs: Vec::new(),
            frame: Vec::new(),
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
    let sources = state.program.source_lanes(inputs);
    let done = state.program.run(
        &mut state.run,
        &sources,
        !same_frame,
        &state.refs,
        |i, value| {
            let at = i * FRAME_SLOT_WIDTH;
            write_slot(&mut out[at..at + FRAME_SLOT_WIDTH], value);
        },
    );
    if done { 0 } else { 4 }
}

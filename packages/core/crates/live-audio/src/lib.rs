//! The live path's block program, for an AudioWorklet. The worklet loads a
//! serialised `LiveProgram` and runs it one 128-sample block per call, carrying
//! state across a reload when a slot keeps its key. The exports are raw: the
//! worklet writes the input and the program into the module's memory and reads
//! the slot back, so nothing is allocated while a block runs.

use std::cell::RefCell;

use frame_ir::block::{BlockRun, HoldStats, LiveProgram};

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOCATOR: talc::TalckWasm = talc::Talc::new(unsafe { talc::WasmHandler::new() }).lock();

/// The samples in a block, one AudioWorklet quantum.
pub const BLOCK_SAMPLES: usize = 128;

/// The most sample inputs a program may take (each Audio In node is one). Blocks pass them as a stack array.
pub const MAX_SAMPLE_INPUTS: usize = 8;

struct Live {
    program: LiveProgram,
    run: BlockRun,
    holds: Vec<HoldStats>,
    input: Vec<f32>,
    slot: Vec<f32>,
}

thread_local! {
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
}

/// Replaces the program with the one serialised at `bytes`, keeping the state of
/// every slot whose key the new program has. Returns the slot length, or -1 when
/// the bytes aren't a program this module can run.
pub fn load_bytes(bytes: &[u8]) -> Result<usize, String> {
    let program: LiveProgram = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
    if program.sample_inputs() > MAX_SAMPLE_INPUTS {
        return Err(format!(
            "a live program takes at most {MAX_SAMPLE_INPUTS} audio inputs"
        ));
    }
    let slot_len = program.slot_len();
    let frame_outputs = program.program().frame_output_count();
    LIVE.with(|cell| {
        let mut cell = cell.borrow_mut();
        let run = match cell.as_ref() {
            Some(old) => program
                .program()
                .run_state_from(old.program.program(), &old.run),
            None => program.program().run_state(),
        };
        *cell = Some(Live {
            program,
            run,
            holds: Vec::with_capacity(frame_outputs),
            input: vec![0.0; BLOCK_SAMPLES],
            slot: vec![0.0; slot_len],
        });
    });
    Ok(slot_len)
}

/// Runs one block over the input and writes its slot. Returns false when no program is loaded.
pub fn process_block() -> bool {
    LIVE.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(live) = cell.as_mut() else {
            return false;
        };
        let Live {
            program,
            run,
            holds,
            input,
            slot,
        } = live;
        let refs: [&[f32]; MAX_SAMPLE_INPUTS] = [input.as_slice(); MAX_SAMPLE_INPUTS];
        program.run_into(run, &refs[..program.sample_inputs()], slot, holds);
        true
    })
}

fn with_live<T>(f: impl FnOnce(&mut Live) -> T) -> Option<T> {
    LIVE.with(|cell| cell.borrow_mut().as_mut().map(f))
}

#[unsafe(no_mangle)]
pub extern "C" fn buffer_alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len);
    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr
}

/// Frees a buffer `alloc` made with the same length.
///
/// # Safety
/// `ptr` must come from `alloc(len)` and not be freed twice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buffer_free(ptr: *mut u8, len: usize) {
    drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
}

/// Loads the program at `ptr`, `len` bytes long. Returns the slot length, or -1.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load(ptr: *const u8, len: usize) -> i32 {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    match load_bytes(bytes) {
        Ok(slot_len) => i32::try_from(slot_len).unwrap_or(-1),
        Err(_) => -1,
    }
}

/// Where the next block's samples go: `BLOCK_SAMPLES` floats. Valid until the next load.
#[unsafe(no_mangle)]
pub extern "C" fn input_ptr() -> *mut f32 {
    with_live(|live| live.input.as_mut_ptr()).unwrap_or(std::ptr::null_mut())
}

/// Where a block's slot is written: `slot_len` floats. Valid until the next load.
#[unsafe(no_mangle)]
pub extern "C" fn slot_ptr() -> *const f32 {
    with_live(|live| live.slot.as_ptr()).unwrap_or(std::ptr::null())
}

/// Runs a block over the input. Returns 1, or 0 when no program is loaded.
#[unsafe(no_mangle)]
pub extern "C" fn process() -> u32 {
    u32::from(process_block())
}

#[unsafe(no_mangle)]
pub extern "C" fn sample_inputs() -> usize {
    with_live(|live| live.program.sample_inputs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use frame_ir::Step;
    use frame_ir::block::BlockProgram;

    fn program_bytes() -> Vec<u8> {
        let program = BlockProgram::new(BLOCK_SAMPLES, Vec::<Step>::new(), Vec::new());
        postcard::to_allocvec(&LiveProgram::new(program, Vec::<u32>::new(), 0)).unwrap()
    }

    #[test]
    fn a_loaded_program_runs_blocks() {
        assert_eq!(load_bytes(&program_bytes()), Ok(0));
        assert!(process_block());
    }

    #[test]
    fn bytes_that_are_not_a_program_are_refused() {
        assert!(load_bytes(&[0xff, 0xff, 0xff]).is_err());
    }
}

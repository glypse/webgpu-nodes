//! Runs many blocks under a counting allocator. This is its own test binary
//! so no other test allocates on the same global allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use frame_ir::block::{BlockInput, BlockProgram, Reduction, Shape};
use frame_ir::block::{BlockKind, BlockStep, Wave};
use frame_ir::{FrameKind, In, Operand, PickCase, Ty};
use frame_ir::{Kernel, Lanes, Pick, PickMode, VariadicOp};

fn konst(value: f64) -> In {
    In::f32(Operand::Const(Lanes::scalar(value)))
}

fn col(reg: u32) -> In {
    In::f32(Operand::Reg {
        reg,
        component: None,
    })
}

/// Both programs run in one test: the counter is global, so parallel tests would count each other.
#[test]
fn blocks_allocate_nothing_after_the_first() {
    basic_steps_allocate_nothing();
    spectral_steps_allocate_nothing();
}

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

fn basic_steps_allocate_nothing() {
    let program = BlockProgram::new(
        128,
        vec![
            BlockStep::of(BlockKind::Wave(Box::new(Wave {
                shape: Shape::Sine,
                frequency: konst(440.0),
                amplitude: konst(1.0),
                rate: 48_000.0,
                state: 0,
                out: 0,
            }))),
            BlockStep::of(BlockKind::Frame(FrameKind::Kernel {
                kernel: Kernel::Variadic(VariadicOp::Add),
                ins: vec![(col(0), None), (konst(0.5), None)],
                output: Ty::F32,
                input: Ty::F32,
                outs: vec![1],
            })),
            BlockStep::of(BlockKind::Frame(FrameKind::Pick(Box::new(Pick {
                mode: PickMode::Index,
                selector: Some(col(1)),
                selector_ty: Ty::F32,
                cases: vec![
                    PickCase {
                        value: 0,
                        input: Some(col(0)),
                        ty: Ty::F32,
                    },
                    PickCase {
                        value: 1,
                        input: Some(col(1)),
                        ty: Ty::F32,
                    },
                ],
                out: 2,
            })))),
            BlockStep::of(BlockKind::Reduce {
                input: 2,
                reduction: Reduction::Rms,
                out: 0,
            }),
            BlockStep::of(BlockKind::Reduce {
                input: 2,
                reduction: Reduction::Peak,
                out: 1,
            }),
            BlockStep::of(BlockKind::Hold {
                input: col(2),
                reduction: Reduction::Mean,
                state: 1,
                out: 0,
            }),
        ],
        vec![1, 2],
    );
    let mut run = program.run_state();
    let input = BlockInput {
        samples: &[],
        frame: &[],
    };
    program.run_block(&mut run, input);
    program.take_frame(&mut run);

    let before = ALLOCATIONS.load(Ordering::SeqCst);
    for block in 0..2_000 {
        program.run_block(&mut run, input);
        if block % 10 == 0 {
            program.take_frame(&mut run);
        }
    }
    let after = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(after - before, 0, "allocations across 2000 blocks");
}

fn spectral_steps_allocate_nothing() {
    use frame_ir::block::{Scale, Spacing, band_ranges};
    let program = BlockProgram::new(
        128,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Spectrum {
                input: 0,
                window: 1024,
                scale: Scale::Decibels,
                state: 0,
                out: 1,
            }),
            BlockStep::of(BlockKind::Bands {
                input: 1,
                ranges: band_ranges(16, Spacing::Mel, 1024, 48_000.0),
                scale: Scale::Decibels,
                out: 2,
            }),
            BlockStep::of(BlockKind::Follow {
                input: col(2),
                attack: 0.01,
                release: 0.2,
                rectify: false,
                rate: 48_000.0,
                state: 1,
                out: 3,
            }),
            BlockStep::of(BlockKind::Onset {
                input: 1,
                threshold: 2.0,
                refractory: 0.05,
                scale: Scale::Linear,
                rate: 48_000.0,
                state: 2,
                flux: 0,
                trigger: 1,
            }),
        ],
        vec![1, 2, 3],
    );
    let mut run = program.run_state();
    let samples = [0.25f32; 128];
    let input = BlockInput {
        samples: &[&samples],
        frame: &[],
    };
    program.run_block(&mut run, input);

    let before = ALLOCATIONS.load(Ordering::SeqCst);
    for _ in 0..2_000 {
        program.run_block(&mut run, input);
    }
    let after = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(after - before, 0, "allocations across 2000 spectral blocks");
}

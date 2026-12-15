//! Runs many blocks under a counting allocator. This is its own test binary
//! so no other test allocates on the same global allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use frame_ir::block::{Arg, BlockInput, BlockProgram, PickCase, Reduction, Reg, Shape, Step};
use frame_ir::{Kernel, Lanes, PickMode, VariadicOp};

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

#[test]
fn many_blocks_allocate_nothing_after_the_first() {
    let program = BlockProgram::new(
        128,
        vec![
            Step::Wave {
                shape: Shape::Sine,
                frequency: Arg::Const(Lanes::scalar(440.0)),
                amplitude: Arg::Const(Lanes::scalar(1.0)),
                rate: 48_000.0,
                state: 0,
                out: 0,
            },
            Step::Kernel {
                kernel: Kernel::Variadic(VariadicOp::Add),
                ins: vec![Arg::Column(0), Arg::Const(Lanes::scalar(0.5))],
                outs: vec![Reg::Column(1)],
            },
            Step::Pick {
                mode: PickMode::Index,
                selector: Arg::Column(1),
                cases: vec![
                    PickCase {
                        value: 0,
                        arg: Arg::Column(0),
                    },
                    PickCase {
                        value: 1,
                        arg: Arg::Column(1),
                    },
                ],
                out: Reg::Column(2),
            },
            Step::Reduce {
                input: 2,
                reduction: Reduction::Rms,
                out: 0,
            },
            Step::Reduce {
                input: 2,
                reduction: Reduction::Peak,
                out: 1,
            },
            Step::Hold {
                input: Arg::Column(2),
                reduction: Reduction::Mean,
                state: 1,
                out: 0,
            },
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

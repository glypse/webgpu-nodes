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

const N: usize = 16;

fn wave_program(frequency: f64, amplitude: f64, state_key: u64) -> BlockProgram {
    BlockProgram::new(
        N,
        vec![
            BlockStep::of(BlockKind::Wave(Box::new(Wave {
                shape: Shape::Sine,
                frequency: konst(frequency),
                amplitude: konst(amplitude),
                rate: 16.0 * 1000.0,
                state: 0,
                out: 0,
            }))),
            BlockStep::of(BlockKind::Reduce {
                input: 0,
                reduction: Reduction::Rms,
                out: 1,
            }),
            BlockStep::of(BlockKind::Reduce {
                input: 0,
                reduction: Reduction::Peak,
                out: 2,
            }),
        ],
        vec![state_key],
    )
}

#[test]
fn a_sine_block_has_rms_and_peak_of_its_amplitude() {
    // 1 kHz at 16 kHz is 16 samples a cycle: a block of 16 holds exactly one.
    let program = wave_program(1000.0, 0.5, 1);
    let mut run = program.run_state();
    program.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    assert!((run.scalar(1).v[0] - 0.5 / 2f64.sqrt()).abs() < 1e-6);
    assert!((run.scalar(2).v[0] - 0.5).abs() < 1e-6);
}

#[test]
fn a_wave_continues_across_blocks_and_restarts_in_a_fresh_run() {
    let program = wave_program(1000.0, 1.0, 1);
    let mut run = program.run_state();
    let mut first = Vec::new();
    for _ in 0..3 {
        program.run_block(
            &mut run,
            BlockInput {
                samples: &[],
                frame: &[],
            },
        );
        first.push(run.elements(0).collect::<Vec<f64>>());
    }
    // 1 kHz at 16 kHz is 16 samples a cycle, so each 16-sample block repeats the last.
    assert_eq!(first[0], first[1]);
    assert_eq!(first[1], first[2]);
    let mut fresh = program.run_state();
    program.run_block(
        &mut fresh,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    assert_eq!(fresh.elements(0).collect::<Vec<f64>>(), first[0].as_slice());
}

#[test]
fn hold_reduces_samples_since_the_last_frame_then_starts_again() {
    let program = BlockProgram::new(
        4,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Hold {
                input: col(0),
                reduction: Reduction::Mean,
                state: 0,
                out: 0,
            }),
        ],
        vec![7],
    );
    let mut run = program.run_state();
    let a = [1.0f32, 2.0, 3.0, 4.0];
    let b = [-5.0f32, 0.0, 0.0, 1.0];
    program.run_block(
        &mut run,
        BlockInput {
            samples: &[&a],
            frame: &[],
        },
    );
    program.run_block(
        &mut run,
        BlockInput {
            samples: &[&b],
            frame: &[],
        },
    );
    program.take_frame(&mut run);
    assert!((run.frame_output(0) - (10.0 - 4.0) / 8.0).abs() < 1e-9);
    // A frame with no samples keeps the last value.
    program.take_frame(&mut run);
    assert!((run.frame_output(0) - (10.0 - 4.0) / 8.0).abs() < 1e-9);
}

#[test]
fn hold_latest_and_peak_over_several_blocks() {
    let mk = |reduction| {
        BlockProgram::new(
            2,
            vec![
                BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
                BlockStep::of(BlockKind::Hold {
                    input: col(0),
                    reduction,
                    state: 0,
                    out: 0,
                }),
            ],
            vec![1],
        )
    };
    let blocks: [[f32; 2]; 3] = [[0.2, -0.9], [0.5, 0.1], [0.3, 0.4]];
    for (reduction, expected) in [(Reduction::Latest, 0.4), (Reduction::Peak, 0.9)] {
        let program = mk(reduction);
        let mut run = program.run_state();
        for block in &blocks {
            program.run_block(
                &mut run,
                BlockInput {
                    samples: &[block],
                    frame: &[],
                },
            );
        }
        program.take_frame(&mut run);
        assert!(
            (run.frame_output(0) - expected).abs() < 1e-6,
            "{reduction:?}"
        );
    }
}

#[test]
fn a_column_kernel_runs_over_every_sample() {
    let program = BlockProgram::new(
        4,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Frame(FrameKind::Kernel {
                kernel: Kernel::Variadic(VariadicOp::Add),
                ins: vec![(col(0), None), (konst(10.0), None)],
                output: Ty::F32,
                input: Ty::F32,
                outs: vec![1],
            })),
        ],
        vec![],
    );
    let mut run = program.run_state();
    let x = [1.0f32, 2.0, 3.0, 4.0];
    program.run_block(
        &mut run,
        BlockInput {
            samples: &[&x],
            frame: &[],
        },
    );
    assert_eq!(
        run.elements(1).collect::<Vec<f64>>(),
        &[11.0, 12.0, 13.0, 14.0]
    );
}

#[test]
fn a_column_selector_picks_each_sample_by_mask() {
    let case = |value, arg: In| PickCase {
        value,
        input: Some(arg),
        ty: Ty::F32,
    };
    let program = BlockProgram::new(
        4,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Frame(FrameKind::Pick(Box::new(Pick {
                mode: PickMode::Index,
                selector: Some(col(0)),
                selector_ty: Ty::F32,
                cases: vec![case(0, konst(100.0)), case(1, col(0)), case(2, konst(-1.0))],
                out: 1,
            })))),
        ],
        vec![],
    );
    let mut run = program.run_state();
    let x = [0.0f32, 1.0, 2.0, 9.0];
    program.run_block(
        &mut run,
        BlockInput {
            samples: &[&x],
            frame: &[],
        },
    );
    // Out of range indices take the nearest case: 9 picks case 2.
    assert_eq!(
        run.elements(1).collect::<Vec<f64>>(),
        &[100.0, 1.0, -1.0, -1.0]
    );
}

#[test]
fn a_scalar_selector_picks_one_case_for_the_block() {
    let program = BlockProgram::new(
        4,
        vec![BlockStep::of(BlockKind::Frame(FrameKind::Pick(Box::new(
            Pick {
                mode: PickMode::Match,
                selector: Some(In::f32(Operand::Source(0))),
                selector_ty: Ty::F32,
                cases: vec![
                    PickCase {
                        value: 1,
                        input: Some(konst(5.0)),
                        ty: Ty::F32,
                    },
                    PickCase {
                        value: 2,
                        input: Some(konst(6.0)),
                        ty: Ty::F32,
                    },
                ],
                out: 0,
            },
        ))))],
        vec![],
    );
    let mut run = program.run_state();
    program.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[2.0],
        },
    );
    assert_eq!(run.scalar(0).v[0], 6.0);
}

#[test]
fn state_carries_to_a_program_with_the_same_key_only() {
    let before = wave_program(1000.0, 1.0, 42);
    let mut run = before.run_state();
    before.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    before.run_block(
        &mut run,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );

    let same = wave_program(1000.0, 1.0, 42);
    let carried = same.run_state_from(&before, &run);
    let mut carried = carried;
    let mut expected = same.run_state();
    same.run_block(
        &mut expected,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    same.run_block(
        &mut expected,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    same.run_block(
        &mut carried,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    same.run_block(
        &mut expected,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    assert_eq!(
        carried.elements(0).collect::<Vec<f64>>(),
        expected.elements(0).collect::<Vec<f64>>()
    );

    let edited = wave_program(1000.0, 1.0, 99);
    let mut reset = edited.run_state_from(&before, &run);
    let mut fresh = edited.run_state();
    edited.run_block(
        &mut reset,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    edited.run_block(
        &mut fresh,
        BlockInput {
            samples: &[],
            frame: &[],
        },
    );
    assert_eq!(
        reset.elements(0).collect::<Vec<f64>>(),
        fresh.elements(0).collect::<Vec<f64>>()
    );
}

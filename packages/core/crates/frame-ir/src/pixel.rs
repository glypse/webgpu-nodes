//! The pixel tier's steps and runs: a batch of pixels, or the invocations of a
//! workgroup. Every step runs for the whole batch before the next one does, so
//! a step reading another element's value finds it there, as the barriers
//! around workgroup memory make it on a GPU.

use crate::exec::Elements;
use crate::program::{
    FrameKind, In, Pick, Program, Repeat, Reuse, Run, StepKind, input_len, read, set_len, widest,
    widest_len,
};
use crate::schedule::{Entry, Schedule};
use crate::value::Lanes;

/// A pixel step: a frame step, or one of the pixel tier's.
#[derive(Clone, Debug, PartialEq)]
pub enum PixelKind {
    Frame(FrameKind),
    /// Asks the host for the values of `outs`, given `args`, once per element
    /// (once for the whole batch when no argument differs between elements).
    Host {
        id: u32,
        args: Vec<In>,
        outs: Vec<u32>,
    },
    /// Keeps each element's `input` for the others to read. An element that
    /// never runs it holds an empty value.
    Share {
        input: In,
        out: u32,
    },
    /// The value element `index` shared in register `shared`, the last element's past the end.
    Gather {
        shared: u32,
        index: In,
        out: u32,
    },
}

/// Computes what only the caller can: `id` is the host step's.
pub trait PixelHost {
    fn call(&self, id: u32, args: &[Lanes], outs: &mut [Lanes]);
}

impl StepKind for PixelKind {
    type Host<'a> = &'a dyn PixelHost;

    fn exec(&self, run: &mut Run, sources: &[Lanes], elements: Elements<'_>, host: &dyn PixelHost) {
        match self {
            Self::Frame(_) => {}
            Self::Host { id, args, outs } => {
                let count = widest(run, args.iter().map(|&arg| Some(arg)));
                let mut values = std::mem::take(&mut run.scratch);
                let mut results = std::mem::take(&mut run.nexts);
                for i in elements.each(count) {
                    values.clear();
                    values.extend(args.iter().map(|&arg| read(run, sources, arg, i)));
                    results.clear();
                    results.resize(outs.len(), Lanes::default());
                    host.call(*id, &values, &mut results);
                    for (&out, &value) in outs.iter().zip(&results) {
                        run.put(out, i, value);
                    }
                }
                run.scratch = values;
                run.nexts = results;
            }
            Self::Share { input, out } => {
                for i in elements.each(run.len_of(*out)) {
                    let value = read(run, sources, *input, i);
                    run.put(*out, i, value);
                }
            }
            Self::Gather { shared, index, out } => {
                let last = run.len_of(*shared) - 1;
                for i in elements.each(widest(run, [Some(*index)])) {
                    let wanted = read(run, sources, *index, i).v[0].max(0.0) as usize;
                    let value = run.reg(*shared, wanted.min(last));
                    run.put(*out, i, value);
                }
            }
        }
    }

    fn frame(&self) -> Option<&FrameKind> {
        match self {
            Self::Frame(kind) => Some(kind),
            _ => None,
        }
    }

    fn set_loop_lens(&self, batch: u32, lens: &mut Vec<u32>) {
        if let Self::Frame(kind) = self {
            kind.set_loop_lens(batch, lens);
        }
    }

    fn set_lens(&self, batch: u32, lens: &mut Vec<u32>) {
        match self {
            Self::Frame(kind) => kind.set_lens(batch, lens),
            Self::Host { args, outs, .. } => {
                let len = widest_len(lens, args.iter().map(|&arg| Some(arg)));
                for &out in outs {
                    set_len(lens, out, len);
                }
            }
            Self::Share { out, .. } => set_len(lens, *out, batch),
            Self::Gather { index, out, .. } => {
                let len = input_len(lens, Some(*index));
                set_len(lens, *out, len);
            }
        }
    }
}

/// A step and the steps that run inside it, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum PixelStep {
    Step(PixelKind),
    /// A repeat and its body.
    Repeat(Repeat, Vec<PixelStep>),
    /// A pick and what each of its cases computes, run for the elements picking it.
    Pick(Pick, Vec<Vec<PixelStep>>),
}

/// The length of a register holding a value per element, until a run says how many there are.
const PER_ELEMENT: u32 = 2;

/// A program of the pixel tier, run over any number of elements.
pub struct PixelProgram {
    program: Program<PixelKind>,
    schedule: Schedule,
    /// The registers shares write.
    shared: Vec<u32>,
}

impl PixelProgram {
    /// A program of `steps`, with `repeats` repeats. The first `inputs`
    /// registers are the caller's, a value per element.
    pub fn new(steps: Vec<PixelStep>, inputs: u32, repeats: u32) -> Self {
        let mut flat = Flat {
            // Read back by nothing, but it gives the caller's registers their length.
            kinds: (0..inputs)
                .map(|out| PixelKind::Share {
                    input: In::f32(crate::program::Operand::Const(Lanes::default())),
                    out,
                })
                .collect(),
            bodies: vec![Vec::new(); repeats as usize],
        };
        let top = flat.list(steps);
        let shared = flat.kinds[inputs as usize..]
            .iter()
            .filter_map(|kind| match kind {
                PixelKind::Share { out, .. } => Some(*out),
                _ => None,
            })
            .collect();
        let steps = flat
            .kinds
            .into_iter()
            .map(crate::program::Step::of)
            .collect();
        let mut program = Program::new(PER_ELEMENT as usize, steps, Vec::new());
        program.repeats = repeats;
        Self {
            program,
            schedule: Schedule {
                refs: Vec::new(),
                top,
                bodies: flat.bodies,
                sources: Vec::new(),
                stable_sources: Vec::new(),
            },
            shared,
        }
    }

    /// Registers for a run over `count` elements.
    pub fn run_state(&self, count: usize) -> Run {
        let per_element = |len| if len == 1 { 1 } else { count };
        self.program.run_state_with(per_element, count == 1)
    }

    /// Computes every step, the caller's registers having been set.
    pub fn run(&self, run: &mut Run, host: &dyn PixelHost) {
        for &reg in &self.shared {
            for i in 0..run.len_of(reg) {
                run.put(reg, i, Lanes::default());
            }
        }
        self.program.exec_list(
            run,
            &[],
            host,
            &self.schedule.top,
            &self.schedule.bodies,
            Elements::All,
        );
    }
}

impl Run {
    /// Sets element `i` of register `reg`, one of the caller's.
    pub fn set(&mut self, reg: u32, i: usize, value: Lanes) {
        self.put(reg, i, value);
    }

    /// `input` as element `i` reads it.
    pub fn value(&self, input: In, i: usize) -> Lanes {
        read(self, &[], input, i)
    }
}

/// The steps placed so far, and the lists of the repeats' bodies.
struct Flat {
    kinds: Vec<PixelKind>,
    bodies: Vec<Vec<Entry>>,
}

impl Flat {
    /// Places `steps`, what a step runs before the step itself, and gives the list that runs them.
    fn list(&mut self, steps: Vec<PixelStep>) -> Vec<Entry> {
        steps
            .into_iter()
            .map(|step| match step {
                PixelStep::Step(kind) => self.step(kind),
                PixelStep::Repeat(repeat, body) => {
                    let index = repeat.index as usize;
                    self.bodies[index] = self.list(body);
                    self.step(PixelKind::Frame(FrameKind::Repeat(Box::new(repeat))))
                }
                PixelStep::Pick(pick, cases) => {
                    let cases = cases.into_iter().map(|case| self.list(case)).collect();
                    self.kinds
                        .push(PixelKind::Frame(FrameKind::Pick(Box::new(pick))));
                    Entry::Pick {
                        step: self.kinds.len() as u32 - 1,
                        reuse: Reuse::Varies,
                        cases,
                    }
                }
            })
            .collect()
    }

    fn step(&mut self, kind: PixelKind) -> Entry {
        self.kinds.push(kind);
        Entry::Step {
            step: self.kinds.len() as u32 - 1,
            reuse: Reuse::Varies,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::kernel::{Kernel, VariadicOp};
    use crate::program::{Operand, PickCase, PickMode, RepeatItem};
    use crate::value::Ty;

    /// Records its calls; answers the sum of the arguments' first components, times 10.
    #[derive(Default)]
    struct Sums(RefCell<Vec<(u32, Vec<f64>)>>);

    impl PixelHost for Sums {
        fn call(&self, id: u32, args: &[Lanes], outs: &mut [Lanes]) {
            let args: Vec<f64> = args.iter().map(|a| a.v[0]).collect();
            outs[0] = Lanes::scalar(args.iter().sum::<f64>() * 10.0);
            self.0.borrow_mut().push((id, args));
        }
    }

    fn reg(reg: u32) -> In {
        In::f32(Operand::Reg {
            reg,
            component: None,
        })
    }

    fn konst(value: f64) -> In {
        In::f32(Operand::Const(Lanes::scalar(value)))
    }

    fn host(id: u32, args: Vec<In>, out: u32) -> PixelStep {
        PixelStep::Step(PixelKind::Host {
            id,
            args,
            outs: vec![out],
        })
    }

    fn add(a: In, b: In, out: u32) -> PixelStep {
        PixelStep::Step(PixelKind::Frame(FrameKind::Kernel {
            kernel: Kernel::Variadic(VariadicOp::Add),
            ins: vec![(a, None), (b, None)],
            output: Ty::F32,
            input: Ty::F32,
            outs: vec![out],
        }))
    }

    fn share(input: In, out: u32) -> PixelStep {
        PixelStep::Step(PixelKind::Share { input, out })
    }

    fn gather(shared: u32, index: In, out: u32) -> PixelStep {
        PixelStep::Step(PixelKind::Gather { shared, index, out })
    }

    fn index_pick(selector: In, cases: [In; 2], out: u32) -> Pick {
        Pick {
            mode: PickMode::Index,
            selector: Some(selector),
            selector_ty: Ty::F32,
            cases: cases
                .into_iter()
                .enumerate()
                .map(|(value, input)| PickCase {
                    value: value as i64,
                    input: Some(input),
                    ty: Ty::F32,
                })
                .collect(),
            out,
        }
    }

    /// Register `out` per element, with `inputs[r][i]` in register `r` of element `i`, and the host's calls.
    fn run(
        steps: Vec<PixelStep>,
        repeats: u32,
        inputs: &[&[f64]],
        out: u32,
    ) -> (Vec<Lanes>, Vec<(u32, Vec<f64>)>) {
        let count = inputs[0].len();
        let program = PixelProgram::new(steps, inputs.len() as u32, repeats);
        let mut state = program.run_state(count);
        for (r, values) in inputs.iter().enumerate() {
            for (i, &value) in values.iter().enumerate() {
                state.set(r as u32, i, Lanes::scalar(value));
            }
        }
        let sums = Sums::default();
        program.run(&mut state, &sums);
        let values = (0..count).map(|i| state.value(reg(out), i)).collect();
        (values, sums.0.into_inner())
    }

    fn firsts(values: &[Lanes]) -> Vec<f64> {
        values.iter().map(|v| v.v[0]).collect()
    }

    #[test]
    fn a_host_step_is_asked_per_element_and_once_when_its_arguments_are_shared() {
        let steps = vec![
            host(7, vec![reg(0), konst(1.0)], 1),
            host(8, vec![konst(2.0)], 2),
            add(reg(1), reg(2), 3),
        ];
        let (values, calls) = run(steps, 0, &[&[1.0, 2.0, 3.0]], 3);
        assert_eq!(firsts(&values), [40.0, 50.0, 60.0]);
        assert_eq!(
            calls,
            [
                (7, vec![1.0, 1.0]),
                (7, vec![2.0, 1.0]),
                (7, vec![3.0, 1.0]),
                (8, vec![2.0]),
            ]
        );
    }

    #[test]
    fn a_gather_reads_what_every_element_shared_clamped_to_the_batch() {
        let steps = vec![
            add(reg(0), konst(0.5), 2),
            share(reg(2), 3),
            gather(3, reg(1), 4),
        ];
        let inputs: [&[f64]; 2] = [&[10.0, 20.0, 30.0], &[2.0, -4.0, 9.0]];
        let (values, _) = run(steps, 0, &inputs, 4);
        assert_eq!(firsts(&values), [30.5, 10.5, 30.5]);
    }

    #[test]
    fn an_element_that_shares_nothing_leaves_an_empty_value() {
        // Element 0 takes case 0, which shares nothing. A second run starts empty again.
        let pick = PixelStep::Pick(
            index_pick(reg(0), [konst(0.0), reg(2)], 3),
            vec![vec![], vec![share(reg(0), 2)]],
        );
        let steps = vec![pick, gather(2, konst(0.0), 4)];
        let program = PixelProgram::new(steps, 1, 0);
        let mut state = program.run_state(2);
        for selectors in [[1.0, 0.0], [0.0, 1.0]] {
            for (i, s) in selectors.into_iter().enumerate() {
                state.set(0, i, Lanes::scalar(s));
            }
            program.run(&mut state, &Sums::default());
            let expected = if selectors[0] == 1.0 {
                Lanes::scalar(1.0)
            } else {
                Lanes::default()
            };
            assert_eq!(state.value(reg(4), 1), expected);
        }
    }

    #[test]
    fn a_gather_with_one_index_for_all_reads_for_every_element_of_its_case() {
        // Elements 1 and 2 take case 1, whose read has one index for every element.
        let pick = PixelStep::Pick(
            index_pick(reg(0), [konst(-1.0), reg(4)], 5),
            vec![vec![], vec![gather(3, konst(2.0), 4)]],
        );
        let steps = vec![share(reg(1), 3), pick];
        let inputs: [&[f64]; 2] = [&[0.0, 1.0, 1.0], &[10.0, 20.0, 30.0]];
        let (values, _) = run(steps, 0, &inputs, 5);
        assert_eq!(firsts(&values), [-1.0, 30.0, 30.0]);
    }

    #[test]
    fn a_pick_asks_the_host_only_for_the_elements_of_each_case() {
        let pick = PixelStep::Pick(
            index_pick(reg(0), [reg(2), reg(3)], 4),
            vec![
                vec![host(1, vec![reg(1)], 2)],
                vec![host(2, vec![reg(1)], 3)],
            ],
        );
        let inputs: [&[f64]; 2] = [&[0.0, 1.0, 0.0], &[5.0, 6.0, 7.0]];
        let (values, calls) = run(vec![pick], 0, &inputs, 4);
        assert_eq!(firsts(&values), [50.0, 60.0, 70.0]);
        assert_eq!(calls, [(1, vec![5.0]), (1, vec![7.0]), (2, vec![6.0])]);
    }

    #[test]
    fn a_repeat_shares_and_gathers_each_iteration_and_a_done_element_keeps_its_share() {
        // Each element adds its left neighbour's value, as shared at the start of the
        // iteration. Element 0 loops once, the others twice.
        let repeat = Repeat {
            index: 0,
            iterations: reg(1),
            max: 8,
            items: vec![RepeatItem {
                initial: reg(0),
                next: reg(6),
                ty: Ty::F32,
                reg: 3,
            }],
        };
        let body = vec![
            share(reg(3), 4),
            gather(4, reg(2), 5),
            add(reg(3), reg(5), 6),
        ];
        let inputs: [&[f64]; 3] = [&[1.0, 10.0, 100.0], &[1.0, 2.0, 2.0], &[0.0, 0.0, 1.0]];
        let (values, _) = run(vec![PixelStep::Repeat(repeat, body)], 1, &inputs, 3);
        // Iteration 1: 1+1, 10+1, 100+10. Iteration 2: element 0's share is still 1.
        assert_eq!(firsts(&values), [2.0, 12.0, 121.0]);
    }

    #[test]
    fn a_batch_of_one_runs_as_a_larger_one_does() {
        let steps = || {
            vec![
                host(1, vec![reg(0)], 1),
                share(reg(1), 2),
                gather(2, konst(3.0), 3),
                add(reg(3), reg(0), 4),
            ]
        };
        let (one, _) = run(steps(), 0, &[&[2.0]], 4);
        let (two, _) = run(steps(), 0, &[&[2.0, 2.0]], 4);
        assert_eq!(one[0], two[0]);
        assert_eq!(firsts(&one), [22.0]);
    }
}

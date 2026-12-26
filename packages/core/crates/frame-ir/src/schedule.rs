//! The steps a set of references reads, in the order to run them. A schedule is
//! built once per set of references, so running a frame walks no dependencies.
//!
//! A pick's case is run only when the pick selects it: a step read by one case
//! only (and by nothing else that runs unconditionally) sits in that case's
//! list. Stateful steps always run, so they and what they read are never guarded.

use crate::program::{FrameKind, In, Operand, Program, Ref, Reuse, Source, Step, StepKind};

/// One step of a schedule. A pick runs the lists of the cases it selects,
/// before its own output is written.
#[derive(Clone, Debug)]
pub(crate) enum Entry {
    Step {
        step: u32,
        /// How the step's value is kept, see `Reuse`.
        reuse: Reuse,
    },
    Pick {
        step: u32,
        reuse: Reuse,
        /// Each case's entries, by the pick's case index.
        cases: Vec<Vec<Entry>>,
    },
}

impl Entry {
    fn key(&self) -> u32 {
        match self {
            Self::Step { step, .. } | Self::Pick { step, .. } => *step,
        }
    }
}

/// Where a step runs: the chain of (pick step, case index) it's guarded by,
/// or `None` when it runs unconditionally.
type Guard = Option<Vec<(u32, u32)>>;

/// The lists to run for a set of references: the top-level steps, and each
/// repeat's body by its scope (`repeat index + 1`, so `bodies[scope - 1]`).
#[derive(Clone, Debug)]
pub struct Schedule {
    pub(crate) refs: Vec<Ref>,
    pub(crate) top: Vec<Entry>,
    pub(crate) bodies: Vec<Vec<Entry>>,
    /// The sources the scheduled steps read, ascending: the only ones `Program::run` reads.
    pub(crate) sources: Vec<u32>,
    /// The stable sources (see `Source::is_stable`) the stable steps read, ascending. `Program::run`
    /// compares their values with the last run's, and forgets the stable values when one changed.
    pub(crate) stable_sources: Vec<u32>,
}

impl Schedule {
    /// The references the schedule writes, in the order of its outputs.
    pub fn refs(&self) -> &[Ref] {
        &self.refs
    }

    /// The indices of the sources the schedule reads, ascending. `Program::run` reads no others,
    /// so a caller may leave the rest of its sources unset.
    pub fn sources(&self) -> &[u32] {
        &self.sources
    }
}

impl Program<FrameKind> {
    /// The schedule for `refs`, the values to compute each frame.
    pub fn schedule(&self, refs: &[Ref]) -> Schedule {
        self.schedule_with(refs, true)
    }

    /// `schedule`, or with every step unguarded when `guarded` is false: each
    /// pick then runs all its cases, as the executor did before guards.
    pub(crate) fn schedule_with(&self, refs: &[Ref], guarded: bool) -> Schedule {
        let count = self.steps.len();
        let mut needed = vec![false; count];
        let mut stack: Vec<u32> = refs.iter().map(|r| r.step).collect();
        while let Some(step) = stack.pop() {
            let index = step as usize;
            if needed[index] {
                continue;
            }
            needed[index] = true;
            stack.extend_from_slice(&self.steps[index].deps);
        }

        // Which step produces each register, to find the step a pick's case reads.
        let mut producer = vec![u32::MAX; self.lens.len()];
        for (step, outputs) in self.outputs.iter().enumerate() {
            for (_, reg) in outputs.iter() {
                if let Some(slot) = producer.get_mut(*reg as usize) {
                    *slot = step as u32;
                }
            }
        }

        let mut roots = vec![false; count];
        for r in refs {
            roots[r.step as usize] = true;
        }
        if !guarded {
            roots
                .iter_mut()
                .zip(&needed)
                .for_each(|(root, &need)| *root |= need);
        }
        for (index, step) in self.steps.iter().enumerate() {
            if step.kind.frame().is_none() {
                roots[index] = true;
            }
        }

        // Each step's guard, from its users: a step shared by any unconditional
        // user, or by two different cases, runs unconditionally. Users come after
        // the steps they read, so a descending pass sees every user first.
        let mut acc: Vec<Option<Guard>> = vec![None; count];
        let mut guards: Vec<Guard> = vec![None; count];
        for index in (0..count).rev() {
            if !needed[index] {
                continue;
            }
            let guard = if roots[index] {
                None
            } else {
                acc[index].clone().unwrap_or(None)
            };
            for (dep, case) in read_edges(self, index, &producer) {
                let dep_index = dep as usize;
                if !needed[dep_index] {
                    continue;
                }
                let edge: Guard = if self.steps[dep_index].scope != self.steps[index].scope {
                    None
                } else if let Some(case) = case {
                    let mut path = guard.clone().unwrap_or_default();
                    path.push((index as u32, case));
                    Some(path)
                } else {
                    guard.clone()
                };
                acc[dep_index] = Some(match acc[dep_index].take() {
                    None => edge,
                    Some(prev) if prev == edge => prev,
                    Some(_) => None,
                });
            }
            guards[index] = guard;
        }

        let mut lists: Vec<Vec<Entry>> = vec![Vec::new(); self.repeats as usize + 1];
        // Picks first, the last one first, so every case has its pick to go into:
        // a pick comes after the picks its cases read.
        for pass in [true, false] {
            for index in (0..count).rev() {
                if !needed[index] {
                    continue;
                }
                let is_pick = matches!(*self.steps[index].kind, FrameKind::Pick(_));
                if is_pick != pass {
                    continue;
                }
                let step = &self.steps[index];
                let reuse = step.reuse;
                let entry = if is_pick {
                    let cases = match &*step.kind {
                        FrameKind::Pick(p) => vec![Vec::new(); p.cases.len()],
                        _ => Vec::new(),
                    };
                    Entry::Pick {
                        step: index as u32,
                        reuse,
                        cases,
                    }
                } else {
                    Entry::Step {
                        step: index as u32,
                        reuse,
                    }
                };
                let scope = step.scope as usize;
                insert(&mut lists[scope], guards[index].as_deref(), entry);
            }
        }
        for list in &mut lists {
            sort_entries(list);
        }
        let top = lists.remove(0);
        let needed_steps = || {
            self.steps
                .iter()
                .zip(&needed)
                .filter(|(_, need)| **need)
                .map(|(step, _)| step)
        };
        let sources = read_sources(&self.sources, needed_steps(), |_| true);
        let stable_sources = read_sources(
            &self.sources,
            needed_steps().filter(|step| step.reuse == Reuse::Stable),
            Source::is_stable,
        );
        Schedule {
            refs: refs.to_vec(),
            top,
            bodies: lists,
            sources,
            stable_sources,
        }
    }
}

/// The sources `steps` read that `keep` accepts, ascending, each once.
fn read_sources<'a>(
    sources: &[Source],
    steps: impl Iterator<Item = &'a Step<FrameKind>>,
    keep: impl Fn(&Source) -> bool,
) -> Vec<u32> {
    let mut used = vec![false; sources.len()];
    for step in steps {
        step.kind.for_each_input(|input| {
            if let Operand::Source(source) = input.from {
                used[source as usize] = true;
            }
        });
    }
    used.iter()
        .enumerate()
        .filter(|(source, marked)| **marked && keep(&sources[*source]))
        .map(|(source, _)| source as u32)
        .collect()
}

/// Each step a step reads, as (producer, the case of a pick it's read for).
/// A pick reads its selector unguarded and each case's input for that case.
fn read_edges(
    program: &Program<FrameKind>,
    index: usize,
    producer: &[u32],
) -> Vec<(u32, Option<u32>)> {
    let step_of = |input: Option<In>| match input.map(|input| input.from) {
        Some(Operand::Reg { reg, .. }) => producer
            .get(reg as usize)
            .copied()
            .filter(|&step| step != u32::MAX),
        _ => None,
    };
    let FrameKind::Pick(pick) = &*program.steps[index].kind else {
        return program.steps[index]
            .deps
            .iter()
            .map(|&dep| (dep, None))
            .collect();
    };
    let mut edges: Vec<(u32, Option<u32>)> = step_of(pick.selector)
        .map(|step| (step, None))
        .into_iter()
        .collect();
    for (case, c) in pick.cases.iter().enumerate() {
        if let Some(step) = step_of(c.input) {
            edges.push((step, Some(case as u32)));
        }
    }
    edges
}

/// Places `entry` into `list` under `guard`, creating nothing: the pick it's
/// guarded by is already in the list.
fn insert(list: &mut Vec<Entry>, guard: Option<&[(u32, u32)]>, entry: Entry) {
    match guard {
        None | Some([]) => list.push(entry),
        Some([(pick, case), rest @ ..]) => {
            match list.iter_mut().find(|e| e.key() == *pick) {
                Some(Entry::Pick { cases, .. }) => {
                    insert(&mut cases[*case as usize], Some(rest), entry);
                }
                // Run whatever the pick selects: slower, but never a missing value.
                _ => {
                    debug_assert!(false, "a guard names a pick that isn't scheduled");
                    list.push(entry);
                }
            }
        }
    }
}

fn sort_entries(list: &mut [Entry]) {
    // Each step is in one list once, so the keys are distinct and an unstable sort is the same.
    list.sort_unstable_by_key(Entry::key);
    for entry in list {
        if let Entry::Pick { cases, .. } = entry {
            for case in cases {
                sort_entries(case);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::kernel::{Kernel, UnaryOp};
    use crate::program::{FrameKind, In, Operand, Pick, PickCase, PickMode, Source, Step};
    use crate::value::{Lanes, Ty};

    const CASES: usize = 4;
    const CHAIN: usize = 80;
    const PERIOD: u64 = 200;
    const FRAMES: u64 = 20_000;

    /// A step computing register `reg` (its step's index) from register `input`.
    fn kernel(input: u32, reg: u32, op: UnaryOp) -> Step<FrameKind> {
        let ty = Ty::F32;
        Step::new(
            0,
            vec![input],
            Reuse::Frame,
            FrameKind::Kernel {
                kernel: Kernel::Unary(op),
                ins: vec![(
                    In {
                        from: Operand::Reg {
                            reg: input,
                            component: None,
                        },
                        ty,
                    },
                    Some(ty),
                )],
                output: ty,
                input: ty,
                outs: vec![reg],
            },
        )
    }

    /// A pick of `CASES` cases, each a chain of `CHAIN` kernels on the frame's
    /// time, selected by the selector source as an index. Register and step
    /// numbers are the same, so the pick's reference is its step's index.
    fn switch_program() -> (Program<FrameKind>, Ref) {
        let ty = Ty::F32;
        let read = |reg: u32, source: u32, reuse: Reuse| {
            Step::<FrameKind>::new(
                0,
                Vec::new(),
                reuse,
                FrameKind::Read {
                    input: In {
                        from: Operand::Source(source),
                        ty,
                    },
                    ty: None,
                    out: reg,
                },
            )
        };
        let mut steps: Vec<Step<FrameKind>> = vec![read(0, 0, Reuse::Varies)];
        let mut case_outputs = Vec::new();
        for _ in 0..CASES {
            let mut previous = steps.len() as u32;
            steps.push(read(previous, 1, Reuse::Frame));
            for link in 0..CHAIN {
                let reg = steps.len() as u32;
                let op = if link % 2 == 0 {
                    UnaryOp::Sin
                } else {
                    UnaryOp::Exp
                };
                steps.push(kernel(previous, reg, op));
                previous = reg;
            }
            case_outputs.push(previous);
        }
        let cases = case_outputs
            .iter()
            .enumerate()
            .map(|(case, &reg)| PickCase {
                value: case as i64,
                input: Some(In {
                    from: Operand::Reg {
                        reg,
                        component: None,
                    },
                    ty,
                }),
                ty,
            })
            .collect();
        let pick_reg = steps.len() as u32;
        let mut deps = vec![0];
        deps.extend(case_outputs.iter().copied());
        steps.push(Step::new(
            0,
            deps,
            Reuse::Varies,
            FrameKind::Pick(Box::new(Pick {
                mode: PickMode::Index,
                selector: Some(In {
                    from: Operand::Reg {
                        reg: 0,
                        component: None,
                    },
                    ty,
                }),
                selector_ty: ty,
                cases,
                out: pick_reg,
            })),
        ));
        let count = steps.len();
        let mut program = Program::new(1, steps, Vec::new());
        program.sources = vec![Source::Time, Source::Frame];
        program.outputs = (0..count)
            .map(|i| vec![("value".to_owned(), i as u32)].into())
            .collect();
        let reference = Ref {
            step: pick_reg,
            reg: pick_reg,
            component: None,
        };
        (program, reference)
    }

    /// A pick whose selected case reads another pick's value, which reads a kernel's.
    #[test]
    fn a_pick_read_by_another_picks_case_runs() {
        let ty = Ty::F32;
        let from = |reg: u32| In {
            from: Operand::Reg {
                reg,
                component: None,
            },
            ty,
        };
        let pick = |reg: u32, cases: [u32; 2]| {
            Step::<FrameKind>::new(
                0,
                vec![cases[0], cases[1]],
                Reuse::Frame,
                FrameKind::Pick(Box::new(Pick {
                    mode: PickMode::Index,
                    selector: Some(In {
                        from: Operand::Const(Lanes::scalar(1.0)),
                        ty,
                    }),
                    selector_ty: ty,
                    cases: cases
                        .iter()
                        .enumerate()
                        .map(|(value, &reg)| PickCase {
                            value: value as i64,
                            input: Some(from(reg)),
                            ty,
                        })
                        .collect(),
                    out: reg,
                })),
            )
        };
        let read = |reg: u32| {
            Step::<FrameKind>::new(
                0,
                Vec::new(),
                Reuse::Frame,
                FrameKind::Read {
                    input: In {
                        from: Operand::Source(0),
                        ty,
                    },
                    ty: None,
                    out: reg,
                },
            )
        };
        // 5 picks 4, which rounds 3, which picks 2, which rounds 0.
        let steps = vec![
            read(0),
            read(1),
            kernel(0, 2, UnaryOp::Round),
            pick(3, [1, 2]),
            kernel(3, 4, UnaryOp::Round),
            pick(5, [1, 4]),
        ];
        let count = steps.len() as u32;
        let mut program = Program::new(1, steps, Vec::new());
        program.sources = vec![Source::Time];
        program.outputs = (0..count)
            .map(|i| vec![("value".to_owned(), i)].into())
            .collect();
        let refs = [Ref {
            step: 5,
            reg: 5,
            component: None,
        }];
        for guarded in [false, true] {
            let schedule = program.schedule_with(&refs, guarded);
            let mut value = None;
            assert!(program.run(
                &mut program.run_state(),
                &[Lanes::scalar(7.0)],
                true,
                &schedule,
                |_, v| value = Some(v[0]),
            ));
            assert_eq!(value, Some(7.0), "guarded: {guarded}");
        }
    }

    fn median(mut v: Vec<f64>) -> f64 {
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    }

    /// Per frame, two passes of the same references: the first computes the
    /// frame's values, the second reuses them. The selector changes every
    /// `PERIOD` frames. Reports steady frames and the frames the selector changed on.
    #[test]
    #[ignore = "timing, run in release with --nocapture"]
    fn switch_timings() {
        let (program, reference) = switch_program();
        let refs = [reference];
        for (label, guarded) in [("all cases", false), ("picked only", true)] {
            let schedule = program.schedule_with(&refs, guarded);
            let mut run = program.run_state();
            let mut steady = Vec::new();
            let mut switched = Vec::new();
            let mut sink = 0.0;
            for frame in 0..FRAMES {
                let selector = ((frame / PERIOD) % CASES as u64) as f64;
                let sources = [Lanes::scalar(selector), Lanes::scalar(frame as f64 / 60.0)];
                let start = Instant::now();
                for pass in 0..2 {
                    assert!(
                        program.run(&mut run, &sources, pass == 0, &schedule, |_, v| {
                            sink += v[0];
                        })
                    );
                }
                let micros = start.elapsed().as_secs_f64() * 1e6;
                if frame > 0 && frame % PERIOD == 0 {
                    switched.push(micros);
                } else {
                    steady.push(micros);
                }
            }
            let steady_worst = steady.iter().copied().fold(0.0, f64::max);
            let switch_worst = switched.iter().copied().fold(0.0, f64::max);
            println!(
                "{label}: steady median {:.2} us, worst {:.2} us; selector-change frames median {:.2} us, worst {:.2} us (sink {sink})",
                median(steady.clone()),
                steady_worst,
                median(switched.clone()),
                switch_worst,
            );
        }
    }
}

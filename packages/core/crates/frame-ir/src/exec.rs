//! Runs a frame program's steps: the steps a frame's values read, in the order
//! of a schedule. The block tier runs the same frame kinds (see `block`).

use crate::kernel::Kernel;
use crate::ops::{curve_lanes, index_switch_case, match_case};
use crate::program::{
    FirstOrZero, FrameKind, In, Inputs, Pick, PickMode, Program, Repeat, Run, StepKind, TextureFn,
    elements_of, read, read_as, widest,
};
use crate::schedule::{Entry, Schedule};
use crate::value::{LANES, Lanes, Scalar, Ty, as_kind};

/// The elements a step runs for: every element of its batch, or those listed.
#[derive(Clone, Copy)]
pub(crate) enum Elements<'a> {
    All,
    Only(&'a [u32]),
}

impl<'a> Elements<'a> {
    /// The elements to run a step over, of a batch of `count` elements. A step
    /// of one value (`count` of one) runs once, whatever the set.
    fn each(self, count: usize) -> ElementIter<'a> {
        match self {
            Self::Only(list) if count > 1 => ElementIter::Only(list.iter()),
            _ => ElementIter::All(0..count),
        }
    }

    fn is_all(self) -> bool {
        matches!(self, Self::All)
    }
}

pub(crate) enum ElementIter<'a> {
    All(std::ops::Range<usize>),
    Only(std::slice::Iter<'a, u32>),
}

impl Iterator for ElementIter<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        match self {
            Self::All(range) => range.next(),
            Self::Only(list) => list.next().map(|&i| i as usize),
        }
    }
}

impl<K: StepKind> Program<K> {
    /// Computes the values of the schedule's references, given the sources'
    /// values `sources` (in the order of `self.sources`). `new_frame` forgets
    /// the values that are the same for a whole frame. Calls `write` with each
    /// value, in the order of the references. False when a step's value has
    /// more components than a register holds: then nothing was written.
    pub fn run(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        new_frame: bool,
        schedule: &Schedule,
        write: impl FnMut(usize, &[f64]),
    ) -> bool {
        self.run_with(run, sources, Inputs::default(), new_frame, schedule, write)
    }

    /// `run`, with the caller's columns and texture reads.
    pub fn run_with(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        inputs: Inputs<'_>,
        new_frame: bool,
        schedule: &Schedule,
        mut write: impl FnMut(usize, &[f64]),
    ) -> bool {
        run.set_columns(inputs.columns);
        run.epoch += 1;
        if new_frame || run.frame_epoch == 0 {
            run.frame_epoch = run.epoch;
            run.epoch += 1;
        }
        run.overflow = false;
        self.exec_list(
            run,
            sources,
            inputs.textures,
            &schedule.top,
            &schedule.bodies,
            Elements::All,
        );
        if run.overflow {
            // What it computed can't be kept.
            run.stamps.iter_mut().for_each(|s| *s = 0);
            run.frame_epoch = 0;
            return false;
        }
        for (i, r) in schedule.refs.iter().enumerate() {
            let value = run.reg(r.reg, 0);
            match r.component {
                None => write(i, value.as_slice()),
                Some(c) => {
                    let c = usize::from(c);
                    write(i, &[if c < value.n { value.v[c] } else { 0.0 }]);
                }
            }
        }
        true
    }

    /// Runs a list of a schedule in order, for the `elements` it applies to.
    /// A step that is the same for the whole frame is run only if no earlier
    /// pass of the frame ran it over every element.
    pub(crate) fn exec_list(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        textures: Option<TextureFn<'_>>,
        list: &[Entry],
        bodies: &[Vec<Entry>],
        elements: Elements,
    ) {
        for entry in list {
            match entry {
                Entry::Step { step, constant } => {
                    let index = *step as usize;
                    if *constant && run.stamps[index] == run.frame_epoch {
                        continue;
                    }
                    self.exec_step(run, sources, textures, index, bodies, elements);
                    if *constant && elements.is_all() {
                        run.stamps[index] = run.frame_epoch;
                    }
                }
                Entry::Pick {
                    step,
                    constant,
                    cases,
                } => {
                    let index = *step as usize;
                    if *constant && run.stamps[index] == run.frame_epoch {
                        continue;
                    }
                    let Some(FrameKind::Pick(pick)) = self.steps[index].kind.frame() else {
                        continue;
                    };
                    if run.flat {
                        let chosen = pick_case(run, sources, pick, 0);
                        if let Some(case) = chosen.and_then(|c| cases.get(c)) {
                            self.exec_list(run, sources, textures, case, bodies, Elements::All);
                        }
                    } else {
                        // Each case runs for the elements that select it, of `elements`; a case
                        // no element selects doesn't run.
                        let inputs = std::iter::once(pick.selector)
                            .chain(pick.cases.iter().map(|c| c.input));
                        let count = widest(run, inputs);
                        let mut groups: Vec<Vec<u32>> =
                            cases.iter().map(|_| run.take_list()).collect();
                        for i in elements.each(count) {
                            if let Some(case) = pick_case(run, sources, pick, i) {
                                groups[case].push(i as u32);
                            }
                        }
                        for (case, group) in cases.iter().zip(&groups) {
                            if !group.is_empty() {
                                self.exec_list(
                                    run,
                                    sources,
                                    textures,
                                    case,
                                    bodies,
                                    Elements::Only(group),
                                );
                            }
                        }
                        for group in groups {
                            run.give_list(group);
                        }
                    }
                    self.exec_step(run, sources, textures, index, bodies, elements);
                    if *constant && elements.is_all() {
                        run.stamps[index] = run.frame_epoch;
                    }
                }
            }
        }
    }

    /// Runs the frame step at `index`. `bodies` are a repeat's body lists by scope.
    fn exec_step(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        textures: Option<TextureFn<'_>>,
        index: usize,
        bodies: &[Vec<Entry>],
        elements: Elements,
    ) {
        if let Some(kind) = self.steps[index].kind.frame() {
            self.exec_frame_kind(run, sources, textures, kind, bodies, elements);
        }
    }

    /// Runs one frame kind over `elements`. `bodies` are the body lists of the
    /// repeats, by scope; a block program passes none, so its repeats run no body.
    pub(crate) fn exec_frame_kind(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        textures: Option<TextureFn<'_>>,
        kind: &FrameKind,
        bodies: &[Vec<Entry>],
        elements: Elements,
    ) {
        match kind {
            FrameKind::Kernel {
                kernel,
                ins,
                output,
                input,
                outs,
            } => {
                if run.flat
                    && let [out] = outs.as_slice()
                    && let Some(value) = float_kernel(run, sources, kernel, ins, *output)
                {
                    run.put(*out, 0, value);
                    return;
                }
                let count = widest(run, ins.iter().map(|(input, _)| Some(*input)));
                for i in elements.each(count) {
                    run.scratch.clear();
                    for &(arg, ty) in ins {
                        let value = read(run, sources, arg, i);
                        let value = match ty {
                            Some(ty) => value.convert(arg.ty, ty),
                            None => value,
                        };
                        run.scratch.push(value);
                    }
                    if run.indices.len() < run.scratch.len() {
                        run.indices = (0..run.scratch.len() as u32).collect();
                    }
                    let mut out = [Lanes::default(); LANES];
                    kernel.apply(
                        &run.scratch,
                        &run.indices[..run.scratch.len()],
                        *output,
                        *input,
                        &mut out,
                    );
                    for (&reg, value) in outs.iter().zip(out) {
                        run.put(reg, i, value);
                    }
                }
            }
            FrameKind::Read { input, ty, out } => {
                for i in elements.each(elements_of(run, Some(*input))) {
                    let value = read(run, sources, *input, i);
                    let value = match ty {
                        Some(ty) => value.convert(input.ty, *ty),
                        None => value,
                    };
                    run.put(*out, i, value);
                }
            }
            FrameKind::Input {
                input,
                ty,
                coerce,
                out,
            } => {
                for i in elements.each(elements_of(run, *input)) {
                    let value = read_as(run, sources, *input, *ty, i);
                    let value = match coerce {
                        Some(ty) => value.coerce(*ty),
                        None => value,
                    };
                    run.put(*out, i, value);
                }
            }
            FrameKind::Texel { size, level, outs } => {
                let size = read(run, sources, *size, 0);
                let at = |i: usize| if i < size.n { size.v[i] } else { 1.0 };
                let (base, tall, levels) = (at(0), at(1), at(2));
                let wanted = level.map_or(0.0, |l| {
                    let value =
                        read(run, sources, l, 0).convert(l.ty, Ty::new(crate::Scalar::I32, 1));
                    if value.n > 0 { value.v[0] } else { 0.0 }
                });
                let clamped = wanted.max(0.0).min(levels - 1.0);
                let width = (base / 2f64.powf(clamped)).floor().max(1.0);
                let height = (tall / 2f64.powf(clamped)).floor().max(1.0);
                run.put(outs[0], 0, Lanes::of(&[width, height]));
                run.put(
                    outs[1],
                    0,
                    Lanes::of(&[
                        f64::from((1.0 / width) as f32),
                        f64::from((1.0 / height) as f32),
                    ]),
                );
                run.put(outs[2], 0, Lanes::scalar(levels));
            }
            FrameKind::Texture { texture, args, out } => {
                for i in elements.each(widest(run, args.iter().map(|(arg, _)| Some(*arg)))) {
                    run.scratch.clear();
                    for &(arg, ty) in args {
                        let value = read(run, sources, arg, i).convert(arg.ty, ty);
                        run.scratch.push(value);
                    }
                    let value = textures.map_or_else(Lanes::default, |read_texture| {
                        read_texture(texture.as_str(), &run.scratch)
                    });
                    run.put(*out, i, value);
                }
            }
            FrameKind::Repeat(r) => self.exec_repeat(run, sources, textures, r, bodies, elements),
            FrameKind::Curve(c) => {
                for i in elements.each(widest(run, [c.factor, c.value])) {
                    let factor = read_as(run, sources, c.factor, c.factor_ty, i).first_or_zero();
                    let value = read_as(run, sources, c.value, c.value_ty, i);
                    run.put(c.out, i, curve_lanes(&c.points, factor, &value, c.output));
                }
            }
            FrameKind::Ramp(r) => {
                let inputs = r
                    .stops
                    .iter()
                    .flat_map(|stop| [stop.position, stop.color])
                    .chain([r.factor])
                    .chain(r.modes.iter().map(|(input, _)| *input));
                for i in elements.each(widest(run, inputs)) {
                    let mut stops = std::mem::take(&mut run.stops);
                    stops.clear();
                    for s in &r.stops {
                        let position =
                            read_as(run, sources, s.position, Ty::F32, i).first_or_zero();
                        let color = read_as(run, sources, s.color, s.color_ty, i);
                        stops.push((position, color));
                    }
                    let mut modes = [0.0; 3];
                    for (slot, (input, ty)) in modes.iter_mut().zip(&r.modes) {
                        *slot = read_as(run, sources, *input, *ty, i).first_or_zero();
                    }
                    let factor = read_as(run, sources, r.factor, r.factor_ty, i).first_or_zero();
                    let color = crate::ops::ramp_lanes(
                        &stops,
                        factor,
                        modes,
                        r.output,
                        &mut run.ramp_scratch,
                    );
                    run.stops = stops;
                    run.put(r.out, i, color);
                }
            }
            FrameKind::Pick(p) => {
                let inputs = std::iter::once(p.selector).chain(p.cases.iter().map(|c| c.input));
                for i in elements.each(widest(run, inputs)) {
                    let value = match pick_case(run, sources, p, i) {
                        Some(case) => {
                            read_as(run, sources, p.cases[case].input, p.cases[case].ty, i)
                        }
                        None => Lanes::scalar(0.0),
                    };
                    run.put(p.out, i, value);
                }
            }
        }
    }

    /// Runs a repeat for each element of `elements`. An element runs its own
    /// count of iterations, and its items keep their final values once it's done.
    fn exec_repeat(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        textures: Option<TextureFn<'_>>,
        repeat: &Repeat,
        bodies: &[Vec<Entry>],
        elements: Elements,
    ) {
        let index = repeat.index as usize;
        let count = repeat
            .items
            .iter()
            .map(|item| run.len_of(item.reg))
            .fold(elements_of(run, Some(repeat.iterations)), usize::max);
        let mut counts = run.take_list();
        counts.resize(count, 0);
        for i in elements.each(count) {
            let value = read(run, sources, repeat.iterations, i)
                .convert(repeat.iterations.ty, Ty::new(crate::Scalar::I32, 1));
            let wanted = if value.n > 0 { value.v[0] } else { 0.0 };
            counts[i] = wanted.max(0.0).min(f64::from(repeat.max)) as u32;
        }
        let longest = counts.iter().copied().max().unwrap_or(0);

        for i in elements.each(count) {
            for item in &repeat.items {
                let value = read(run, sources, item.initial, i).convert(item.initial.ty, item.ty);
                run.put(item.reg, i, value);
            }
        }
        let body = bodies.get(index).map_or(&[][..], Vec::as_slice);
        let mut active = run.take_list();
        for iteration in 0..longest {
            run.active[index] = Some(f64::from(iteration));
            let body_elements = if run.flat {
                Elements::All
            } else {
                active.clear();
                active.extend(
                    elements
                        .each(count)
                        .filter(|&i| u64::from(counts[i]) > u64::from(iteration))
                        .map(|i| i as u32),
                );
                Elements::Only(&active)
            };
            self.exec_list(run, sources, textures, body, bodies, body_elements);
            if run.flat {
                self.advance_items(run, sources, repeat, 0);
            } else {
                for &i in &active {
                    self.advance_items(run, sources, repeat, i as usize);
                }
            }
        }
        run.give_list(active);
        run.active[index] = None;
        run.give_list(counts);
    }

    /// Sets each of a repeat's items to its next value, for element `i`.
    fn advance_items(&self, run: &mut Run, sources: &[Lanes], repeat: &Repeat, i: usize) {
        run.nexts.clear();
        for item in &repeat.items {
            let value = read(run, sources, item.next, i).convert(item.next.ty, item.ty);
            run.nexts.push(value);
        }
        for (k, item) in repeat.items.iter().enumerate() {
            let value = run.nexts[k];
            run.put(item.reg, i, value);
        }
    }
}

/// A float kernel's value for a batch of one, as `Kernel::apply` gives it with each
/// input converted, without its generic path. None for another kernel or output kind.
fn float_kernel(
    run: &Run,
    sources: &[Lanes],
    kernel: &Kernel,
    ins: &[(In, Option<Ty>)],
    output: Ty,
) -> Option<Lanes> {
    if output.kind != Scalar::F32 || ins.len() > LANES {
        return None;
    }
    let mut values = [Lanes::default(); LANES];
    for (slot, &(arg, ty)) in values.iter_mut().zip(ins) {
        let value = read(run, sources, arg, 0);
        *slot = match ty {
            Some(ty) => value.convert(arg.ty, ty),
            None => value,
        };
    }
    let at = |i: usize| {
        if i < ins.len() {
            values[i]
        } else {
            Lanes::default()
        }
    };
    let width = output.components().min(LANES);
    let mut out = Lanes {
        v: [0.0; LANES],
        n: width,
    };
    // A lane past an input's width reads as zero, as `Lanes::lane` gives it, and the result is rounded to f32.
    match kernel {
        Kernel::Unary(op) => {
            let e = at(0);
            for (i, lane) in out.v.iter_mut().enumerate().take(width) {
                let mapped = if e.n == 1 {
                    op.float(e.v[0])
                } else if i < e.n {
                    op.float(e.v[i])
                } else {
                    0.0
                };
                *lane = as_kind(Scalar::F32, mapped);
            }
            Some(out)
        }
        Kernel::Binary { op, .. } => {
            let (a, b) = (at(0), at(1));
            let count = a.n.max(b.n);
            for (i, lane) in out.v.iter_mut().enumerate().take(width) {
                let mapped = if count == 1 {
                    op.float(a.lane(0), b.lane(0))
                } else if i < count {
                    op.float(a.lane(i), b.lane(i))
                } else {
                    0.0
                };
                *lane = as_kind(Scalar::F32, mapped);
            }
            Some(out)
        }
        Kernel::Variadic(op) => {
            let first = if ins.is_empty() {
                Lanes::scalar(0.0)
            } else {
                at(0)
            };
            let mut folded = first.coerce(output);
            for i in 1..ins.len() {
                folded = crate::value::zip_lanes(&[folded, at(i)], |n| op.float(n[0], n[1]))
                    .coerce(output);
            }
            Some(folded)
        }
        _ => None,
    }
}

/// The case index a pick selects for element `i`, if any.
fn pick_case(run: &Run, sources: &[Lanes], pick: &Pick, i: usize) -> Option<usize> {
    let selected = read_as(run, sources, pick.selector, pick.selector_ty, i).first_or_zero();
    let value = match pick.mode {
        PickMode::Match => match_case(pick.cases.iter().map(|c| c.value), selected),
        PickMode::Index => index_switch_case(pick.cases.len(), selected),
    };
    pick.cases.iter().position(|c| c.value == value)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::time::Instant;

    use super::*;
    use crate::kernel::{Kernel, VariadicOp};
    use crate::program::{
        Operand, Pick, PickCase, PickMode, Ref, Repeat, RepeatItem, Step, register_lens,
    };
    use crate::schedule::Schedule;
    use crate::value::Ty;

    fn reg(reg: u32) -> In {
        In {
            from: Operand::Reg {
                reg,
                component: None,
            },
            ty: Ty::F32,
        }
    }

    fn konst(value: f64) -> In {
        In {
            from: Operand::Const(Lanes::scalar(value)),
            ty: Ty::F32,
        }
    }

    /// A loop's item, as its body reads it.
    fn item(repeat: u32, reg: u32) -> In {
        In {
            from: Operand::LoopItem { repeat, reg },
            ty: Ty::F32,
        }
    }

    fn step(scope: u32, kind: FrameKind) -> Step<FrameKind> {
        Step {
            scope,
            deps: Vec::new(),
            constant: false,
            kind,
        }
    }

    /// `out` is `a + b`, per element.
    fn add(scope: u32, out: u32, a: In, b: In) -> Step<FrameKind> {
        step(
            scope,
            FrameKind::Kernel {
                kernel: Kernel::Variadic(VariadicOp::Add),
                ins: vec![(a, Some(Ty::F32)), (b, Some(Ty::F32))],
                output: Ty::F32,
                input: Ty::F32,
                outs: vec![out],
            },
        )
    }

    /// A loop of `iterations` per element, over items given as `(initial, next, register)`.
    fn repeat(
        scope: u32,
        index: u32,
        iterations: In,
        items: Vec<(In, In, u32)>,
    ) -> Step<FrameKind> {
        step(
            scope,
            FrameKind::Repeat(Box::new(Repeat {
                index,
                iterations,
                max: 64,
                items: items
                    .into_iter()
                    .map(|(initial, next, reg)| RepeatItem {
                        initial,
                        next,
                        ty: Ty::F32,
                        reg,
                    })
                    .collect(),
            })),
        )
    }

    /// A pick of `cases`, given as `(value, input)`, that writes `out`.
    fn pick(
        scope: u32,
        mode: PickMode,
        selector: In,
        cases: Vec<(i64, In)>,
        out: u32,
    ) -> Step<FrameKind> {
        step(
            scope,
            FrameKind::Pick(Box::new(Pick {
                mode,
                selector: Some(selector),
                selector_ty: Ty::F32,
                cases: cases
                    .into_iter()
                    .map(|(value, input)| PickCase {
                        value,
                        input: Some(input),
                        ty: Ty::F32,
                    })
                    .collect(),
                out,
            })),
        )
    }

    /// The registers a step writes.
    fn written(kind: &FrameKind) -> Vec<u32> {
        match kind {
            FrameKind::Kernel { outs, .. } => outs.clone(),
            FrameKind::Pick(pick) => vec![pick.out],
            FrameKind::Texture { out, .. } => vec![*out],
            FrameKind::Repeat(repeat) => repeat.items.iter().map(|item| item.reg).collect(),
            _ => Vec::new(),
        }
    }

    /// A program of `steps` over `batch` elements. Registers `0..seed_count` are
    /// seeds, given per element by `evaluate`; each step's dependencies are the
    /// steps that write what it reads.
    fn program_for(
        batch: usize,
        steps: &[Step<FrameKind>],
        seed_count: usize,
    ) -> Program<FrameKind> {
        let mut producer = HashMap::new();
        for (index, step) in steps.iter().enumerate() {
            for reg in written(&step.kind) {
                producer.insert(reg, index as u32);
            }
        }
        let steps: Vec<Step<FrameKind>> = steps
            .iter()
            .map(|step| {
                let mut deps = Vec::new();
                step.kind.for_each_input(|input| {
                    if let Operand::Reg { reg, .. } = input.from
                        && let Some(&producer) = producer.get(&reg)
                    {
                        deps.push(producer);
                    }
                });
                deps.sort_unstable();
                deps.dedup();
                Step {
                    deps,
                    ..step.clone()
                }
            })
            .collect();
        let mut program = Program::new(batch, steps.clone(), Vec::new());
        program.lens = register_lens(batch as u32, &steps, vec![batch as u32; seed_count]);
        program.outputs = steps
            .iter()
            .map(|step| {
                written(&step.kind)
                    .into_iter()
                    .enumerate()
                    .map(|(k, reg)| (format!("out{k}"), reg))
                    .collect()
            })
            .collect();
        program.repeats = steps
            .iter()
            .filter(|step| matches!(step.kind, FrameKind::Repeat(_)))
            .count() as u32;
        program
    }

    /// The schedule of `program` for the registers `refs`, the steps that write them.
    fn schedule_of(program: &Program<FrameKind>, refs: &[u32]) -> Schedule {
        let refs: Vec<Ref> = refs
            .iter()
            .map(|&reg| Ref {
                step: program
                    .outputs
                    .iter()
                    .position(|outs| outs.iter().any(|(_, r)| *r == reg))
                    .expect("a register a step writes") as u32,
                reg,
                component: None,
            })
            .collect();
        program.schedule(&refs)
    }

    /// Runs `steps` over `batch` elements, where seed register `s` holds `seeds[s][i]`
    /// for element `i`. Returns each register in `reads`, per element.
    fn evaluate(
        batch: usize,
        steps: &[Step<FrameKind>],
        seeds: &[Vec<f64>],
        refs: &[u32],
        reads: &[u32],
    ) -> Vec<Vec<f64>> {
        let program = program_for(batch, steps, seeds.len());
        let schedule = schedule_of(&program, refs);
        let mut run = program.run_state();
        for (s, values) in seeds.iter().enumerate() {
            let (base, _) = run.spans[s];
            for (i, &value) in values.iter().enumerate() {
                run.regs[base + i] = Lanes::scalar(value);
            }
        }
        assert!(program.run(&mut run, &[], true, &schedule, |_, _| {}));
        reads
            .iter()
            .map(|&reg| run.elements(reg).collect())
            .collect()
    }

    /// `evaluate`, checked against running each element alone: the one-element
    /// run is the executor's batch-of-one path, which runs each pick's chosen
    /// case and no other.
    fn evaluate_per_element(
        batch: usize,
        steps: &[Step<FrameKind>],
        seeds: &[Vec<f64>],
        refs: &[u32],
        reads: &[u32],
    ) -> Vec<Vec<f64>> {
        let batched = evaluate(batch, steps, seeds, refs, reads);
        for element in 0..batch {
            let alone: Vec<Vec<f64>> = seeds.iter().map(|s| vec![s[element]]).collect();
            let single = evaluate(1, steps, &alone, refs, reads);
            for (k, reg) in reads.iter().enumerate() {
                assert_eq!(
                    batched[k][element], single[k][0],
                    "register {reg}, element {element}"
                );
            }
        }
        batched
    }

    #[test]
    fn a_repeat_runs_each_elements_own_count() {
        let counts = vec![0.0, 1.0, 2.0, 3.0, 5.0, 0.0, 4.0, 2.0];
        let initial = vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0];
        let steps = vec![
            repeat(0, 0, reg(0), vec![(reg(1), reg(3), 2)]),
            add(1, 3, item(0, 2), konst(1.0)),
        ];
        let out = evaluate_per_element(8, &steps, &[counts.clone(), initial.clone()], &[2], &[2]);
        let expected: Vec<f64> = initial.iter().zip(&counts).map(|(i, c)| i + c).collect();
        assert_eq!(out[0], expected);
    }

    #[test]
    fn nested_repeats_take_their_own_counts_per_element() {
        let outer = vec![0.0, 1.0, 2.0, 3.0];
        let inner = vec![4.0, 0.0, 2.0, 1.0];
        let steps = vec![
            repeat(0, 0, reg(0), vec![(konst(0.0), reg(4), 2)]),
            repeat(1, 1, reg(1), vec![(item(0, 2), reg(5), 4)]),
            add(2, 5, item(1, 4), konst(1.0)),
        ];
        let out = evaluate_per_element(4, &steps, &[outer.clone(), inner.clone()], &[2], &[2]);
        let expected: Vec<f64> = outer.iter().zip(&inner).map(|(o, i)| o * i).collect();
        assert_eq!(out[0], expected);
    }

    #[test]
    fn a_pick_runs_each_case_only_for_the_elements_that_select_it() {
        let selector = vec![0.0, 1.0, 2.0, 0.0, 1.0, 2.0, 2.0, 0.0];
        let base = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let steps = vec![
            add(0, 10, reg(1), konst(100.0)),
            add(0, 11, reg(1), konst(200.0)),
            add(0, 12, reg(1), konst(300.0)),
            pick(
                0,
                PickMode::Index,
                reg(0),
                vec![(0, reg(10)), (1, reg(11)), (2, reg(12))],
                13,
            ),
        ];
        let out = evaluate_per_element(
            8,
            &steps,
            &[selector.clone(), base.clone()],
            &[13],
            &[13, 10, 11, 12],
        );
        for element in 0..8 {
            let case = selector[element] as usize;
            assert_eq!(out[0][element], base[element] + 100.0 * (case as f64 + 1.0));
            for (k, reads) in out[1..].iter().enumerate() {
                let want = if k == case {
                    base[element] + 100.0 * (k as f64 + 1.0)
                } else {
                    0.0
                };
                assert_eq!(reads[element], want, "case {k}, element {element}");
            }
        }
    }

    #[test]
    fn a_pick_where_every_element_selects_one_case_runs_only_that_case() {
        let selector = vec![1.0, 1.0, 1.0, 1.0];
        let base = vec![1.0, 2.0, 3.0, 4.0];
        let steps = vec![
            add(0, 10, reg(1), konst(100.0)),
            add(0, 11, reg(1), konst(200.0)),
            add(0, 13, reg(1), konst(300.0)),
            pick(
                0,
                PickMode::Index,
                reg(0),
                vec![(0, reg(10)), (1, reg(11)), (2, reg(13))],
                12,
            ),
        ];
        let out = evaluate_per_element(
            4,
            &steps,
            &[selector, base.clone()],
            &[12],
            &[12, 10, 11, 13],
        );
        let expected: Vec<f64> = base.iter().map(|b| b + 200.0).collect();
        assert_eq!(out[0], expected);
        assert_eq!(out[1], vec![0.0; 4]);
        assert_eq!(out[3], vec![0.0; 4]);
    }

    #[test]
    fn a_match_pick_with_no_matching_case_uses_the_first() {
        let selector = vec![7.0, 8.0, 9.0, 1.0];
        let base = vec![1.0, 2.0, 3.0, 4.0];
        let steps = vec![
            add(0, 10, reg(1), konst(100.0)),
            add(0, 11, reg(1), konst(200.0)),
            pick(
                0,
                PickMode::Match,
                reg(0),
                vec![(1, reg(10)), (2, reg(11))],
                12,
            ),
        ];
        let out = evaluate_per_element(4, &steps, &[selector, base.clone()], &[12], &[12, 10, 11]);
        let expected: Vec<f64> = base.iter().map(|b| b + 100.0).collect();
        assert_eq!(out[0], expected);
        assert_eq!(out[2], vec![0.0; 4]);
    }

    #[test]
    fn a_pick_without_cases_gives_zero() {
        let steps = vec![pick(0, PickMode::Index, reg(0), Vec::new(), 1)];
        let out = evaluate_per_element(3, &steps, &[vec![0.0, 1.0, 2.0]], &[1], &[1]);
        assert_eq!(out[0], vec![0.0; 3]);
    }

    #[test]
    fn a_pick_inside_a_repeat_picks_per_element_on_each_iteration() {
        let counts = vec![0.0, 1.0, 2.0, 3.0, 4.0, 2.0];
        let start = vec![0.0, 1.0, 2.0, 3.0, 0.0, 5.0];
        let steps = vec![
            repeat(0, 0, reg(0), vec![(reg(1), reg(5), 2)]),
            pick(
                1,
                PickMode::Index,
                item(0, 2),
                vec![(0, reg(6)), (1, reg(7)), (2, reg(8))],
                5,
            ),
            add(1, 6, item(0, 2), konst(1.0)),
            add(1, 7, item(0, 2), konst(10.0)),
            add(1, 8, item(0, 2), konst(100.0)),
        ];
        evaluate_per_element(6, &steps, &[counts, start], &[2], &[2, 5, 6, 7, 8]);
    }

    #[test]
    fn a_repeat_inside_a_pick_case_runs_for_the_elements_that_select_it() {
        let selector = vec![0.0, 1.0, 0.0, 2.0, 2.0, 1.0];
        let counts = vec![3.0, 2.0, 0.0, 4.0, 1.0, 5.0];
        let start = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let steps = vec![
            repeat(0, 0, reg(1), vec![(reg(2), reg(4), 3)]),
            add(1, 4, item(0, 3), konst(1.0)),
            add(0, 5, reg(2), konst(1000.0)),
            repeat(0, 1, reg(1), vec![(reg(2), reg(7), 6)]),
            add(2, 7, item(1, 6), konst(2.0)),
            pick(
                0,
                PickMode::Index,
                reg(0),
                vec![(0, reg(3)), (1, reg(5)), (2, reg(6))],
                9,
            ),
        ];
        let out = evaluate_per_element(
            6,
            &steps,
            &[selector.clone(), counts.clone(), start.clone()],
            &[9],
            &[9],
        );
        let expected: Vec<f64> = (0..6)
            .map(|i| match selector[i] as usize {
                0 => start[i] + counts[i],
                1 => start[i] + 1000.0,
                _ => start[i] + 2.0 * counts[i],
            })
            .collect();
        assert_eq!(out[0], expected);
    }

    fn vec2() -> Ty {
        Ty::new(Scalar::F32, 2)
    }

    /// Element `i` of a caller's column.
    fn column(column: u32, ty: Ty) -> In {
        In {
            from: Operand::Column(column),
            ty,
        }
    }

    /// The UV of element `i`: exact in binary, so the results compare equal.
    fn uv(i: usize) -> Lanes {
        Lanes::of(&[i as f64 / 8.0, 1.0 - i as f64 / 8.0])
    }

    fn uv_column(batch: usize) -> Vec<Lanes> {
        (0..batch).map(uv).collect()
    }

    /// A batch's run of `steps`, where seed `s` holds `seeds[s][i]` for element `i`,
    /// with the caller's `columns` and `textures`.
    fn run_frame(
        batch: usize,
        steps: &[Step<FrameKind>],
        seeds: &[Vec<f64>],
        columns: &[Vec<Lanes>],
        textures: Option<TextureFn<'_>>,
        refs: &[u32],
    ) -> Run {
        let program = program_for(batch, steps, seeds.len());
        let schedule = schedule_of(&program, refs);
        let mut run = program.run_state();
        for (s, values) in seeds.iter().enumerate() {
            let (base, _) = run.spans[s];
            for (i, &value) in values.iter().enumerate() {
                run.regs[base + i] = Lanes::scalar(value);
            }
        }
        let slices: Vec<&[Lanes]> = columns.iter().map(Vec::as_slice).collect();
        let inputs = Inputs {
            columns: &slices,
            textures,
        };
        assert!(program.run_with(&mut run, &[], inputs, true, &schedule, |_, _| {}));
        run
    }

    #[test]
    fn a_column_read_through_kernels_gives_each_element_its_own_value() {
        let offset = In {
            from: Operand::Const(Lanes::of(&[0.5, 0.25])),
            ty: vec2(),
        };
        let steps = vec![step(
            0,
            FrameKind::Kernel {
                kernel: Kernel::Variadic(VariadicOp::Add),
                ins: vec![(column(0, vec2()), Some(vec2())), (offset, Some(vec2()))],
                output: vec2(),
                input: vec2(),
                outs: vec![1],
            },
        )];
        let batched = run_frame(5, &steps, &[], &[uv_column(5)], None, &[1]);
        for i in 0..5 {
            let expected = [uv(i).v[0] + 0.5, uv(i).v[1] + 0.25];
            let alone = run_frame(1, &steps, &[], &[vec![uv(i)]], None, &[1]);
            assert_eq!(batched.reg(1, i).as_slice(), &expected[..], "element {i}");
            assert_eq!(
                batched.reg(1, i).as_slice(),
                alone.reg(1, 0).as_slice(),
                "element {i} alone"
            );
        }
    }

    #[test]
    fn a_texture_read_gives_each_element_its_own_coordinates() {
        let steps = vec![step(
            0,
            FrameKind::Texture {
                texture: "albedo".into(),
                args: vec![(column(0, vec2()), vec2()), (konst(0.5), Ty::F32)],
                out: 1,
            },
        )];
        let calls = RefCell::new(Vec::new());
        let fetch = |texture: &str, args: &[Lanes]| {
            calls.borrow_mut().push((
                texture.to_string(),
                args[0].v[0],
                args[0].v[1],
                args[1].v[0],
            ));
            Lanes::of(&[args[0].v[0], args[0].v[1], args[1].v[0], 1.0])
        };
        let fetch_fn: TextureFn<'_> = &fetch;
        let batch = 4;
        let run = run_frame(
            batch,
            &steps,
            &[],
            &[uv_column(batch)],
            Some(fetch_fn),
            &[1],
        );
        for i in 0..batch {
            let expected = [uv(i).v[0], uv(i).v[1], 0.5, 1.0];
            assert_eq!(run.reg(1, i).as_slice(), &expected[..], "element {i}");
        }
        let calls = calls.into_inner();
        assert_eq!(calls.len(), batch);
        for (i, (texture, u, v, level)) in calls.iter().enumerate() {
            assert_eq!(texture, "albedo");
            assert_eq!((*u, *v, *level), (uv(i).v[0], uv(i).v[1], 0.5));
        }
    }

    #[test]
    fn a_texture_read_in_a_repeat_is_called_for_the_active_elements_only() {
        let counts = vec![0.0, 1.0, 2.0, 3.0];
        let iteration = In {
            from: Operand::LoopIteration(0),
            ty: Ty::F32,
        };
        let steps = vec![
            repeat(0, 0, reg(0), vec![(konst(0.0), reg(2), 3)]),
            step(
                1,
                FrameKind::Texture {
                    texture: "albedo".into(),
                    args: vec![(column(0, vec2()), vec2()), (iteration, Ty::F32)],
                    out: 2,
                },
            ),
        ];
        let calls = RefCell::new(Vec::new());
        let fetch = |_: &str, args: &[Lanes]| {
            calls.borrow_mut().push((args[0].v[0], args[1].v[0]));
            Lanes::scalar(0.0)
        };
        let fetch_fn: TextureFn<'_> = &fetch;
        run_frame(
            4,
            &steps,
            std::slice::from_ref(&counts),
            &[uv_column(4)],
            Some(fetch_fn),
            &[3],
        );

        let mut expected: Vec<(f64, f64)> = Vec::new();
        for (i, &count) in counts.iter().enumerate() {
            for k in 0..count as usize {
                expected.push((uv(i).v[0], k as f64));
            }
        }
        let mut calls = calls.into_inner();
        calls.sort_by(|a, b| a.partial_cmp(b).unwrap());
        expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(calls, expected);
    }

    #[test]
    fn a_texture_read_in_a_pick_case_is_called_for_the_elements_that_select_it() {
        let selector = vec![0.0, 1.0, 0.0, 1.0];
        let steps = vec![
            step(
                0,
                FrameKind::Texture {
                    texture: "albedo".into(),
                    args: vec![(column(0, vec2()), vec2()), (konst(0.0), Ty::F32)],
                    out: 10,
                },
            ),
            add(0, 11, konst(7.0), konst(1.0)),
            pick(
                0,
                PickMode::Index,
                reg(0),
                vec![(0, reg(10)), (1, reg(11))],
                12,
            ),
        ];
        let calls = RefCell::new(Vec::new());
        let fetch = |_: &str, args: &[Lanes]| {
            calls.borrow_mut().push(args[0].v[0]);
            Lanes::of(&[args[0].v[0], args[0].v[1], args[1].v[0], 1.0])
        };
        let fetch_fn: TextureFn<'_> = &fetch;
        let run = run_frame(
            4,
            &steps,
            &[selector],
            &[uv_column(4)],
            Some(fetch_fn),
            &[12],
        );
        assert_eq!(calls.into_inner(), vec![uv(0).v[0], uv(2).v[0]]);
        assert_eq!(run.reg(12, 0).as_slice(), &[uv(0).v[0]][..]);
        assert_eq!(run.reg(12, 1).as_slice(), &[8.0][..]);
        assert_eq!(run.reg(12, 2).as_slice(), &[uv(2).v[0]][..]);
    }

    /// Times one frame of a loop over `BATCH` elements that holds a pick, against the same
    /// frame run once per element.
    #[test]
    #[ignore = "timing, run in release with --nocapture"]
    fn batch_timings() {
        const BATCH: usize = 256;
        const FRAMES: usize = 2000;
        let median = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let counts: Vec<f64> = (0..BATCH).map(|i| (i % 9) as f64).collect();
        let base: Vec<f64> = (0..BATCH).map(|i| i as f64).collect();
        let seeds = [counts, base];
        let steps = vec![
            repeat(0, 0, reg(0), vec![(reg(1), reg(5), 3)]),
            pick(
                1,
                PickMode::Index,
                item(0, 3),
                vec![(0, reg(6)), (1, reg(7)), (2, reg(8))],
                5,
            ),
            add(1, 6, item(0, 3), konst(1.0)),
            add(1, 7, item(0, 3), konst(10.0)),
            add(1, 8, item(0, 3), konst(100.0)),
        ];
        let program = program_for(BATCH, &steps, seeds.len());
        let schedule = schedule_of(&program, &[3]);
        let mut run = program.run_state();
        for (s, values) in seeds.iter().enumerate() {
            let (at, _) = run.spans[s];
            for (i, &value) in values.iter().enumerate() {
                run.regs[at + i] = Lanes::scalar(value);
            }
        }
        let mut sink = 0.0;
        let mut batched = Vec::new();
        for _ in 0..FRAMES {
            let start = Instant::now();
            assert!(program.run(&mut run, &[], true, &schedule, |_, v| sink += v[0]));
            batched.push(start.elapsed().as_secs_f64() * 1e6);
        }

        let single = program_for(1, &steps, seeds.len());
        let schedule_one = schedule_of(&single, &[3]);
        let mut runs: Vec<Run> = (0..BATCH).map(|_| single.run_state()).collect();
        for (element, run_one) in runs.iter_mut().enumerate() {
            for (s, values) in seeds.iter().enumerate() {
                run_one.regs[run_one.spans[s].0] = Lanes::scalar(values[element]);
            }
        }
        let mut alone = Vec::new();
        for _ in 0..FRAMES / 10 {
            let start = Instant::now();
            for run_one in &mut runs {
                assert!(single.run(run_one, &[], true, &schedule_one, |_, v| sink += v[0]));
            }
            alone.push(start.elapsed().as_secs_f64() * 1e6);
        }
        println!(
            "loop with a pick: batch of {BATCH} median {:.2} us per frame; {BATCH} single-element runs median {:.2} us (sink {sink})",
            median(batched),
            median(alone),
        );
    }
}

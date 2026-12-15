//! Runs a program: the steps a frame's values read, or every step over a block
//! of samples.

use crate::ops::{curve_lanes, index_switch_case, match_case};
use crate::program::{
    FirstOrZero, Kind, PickMode, Program, Ref, Repeat, Run, elements_of, read, read_as, widest,
};
use crate::value::{LANES, Lanes, Ty};

impl Program {
    /// Computes the values of `refs`, given the sources' values `sources` (in
    /// the order of `self.sources`). `new_frame` forgets the values that are
    /// the same for a whole frame. Calls `write` with each value, in order.
    /// False when a step's value has more components than a register holds:
    /// then nothing was written.
    pub fn run(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        new_frame: bool,
        refs: &[Ref],
        mut write: impl FnMut(usize, &[f64]),
    ) -> bool {
        run.epoch += 1;
        if new_frame || run.frame_epoch == 0 {
            run.frame_epoch = run.epoch;
            run.epoch += 1;
        }
        run.overflow = false;
        // The steps to run: those the values read, but the ones still holding
        // their value for this frame or run.
        run.stack.clear();
        run.stack.extend(refs.iter().map(|r| r.step));
        run.order.clear();
        while let Some(step) = run.stack.pop() {
            let index = step as usize;
            if run.marked[index] || self.holds(run, index) {
                continue;
            }
            run.marked[index] = true;
            run.order.push(step);
            run.stack.extend_from_slice(&self.steps[index].deps);
        }
        run.order.sort_unstable();
        for scope in &mut run.by_scope {
            scope.clear();
        }
        for &step in &run.order {
            run.marked[step as usize] = false;
            run.by_scope[self.steps[step as usize].scope as usize].push(step);
        }
        let top = std::mem::take(&mut run.by_scope[0]);
        self.exec(run, sources, &[], &top);
        run.by_scope[0] = top;
        if run.overflow {
            // What it computed can't be kept.
            run.stamps.iter_mut().for_each(|s| *s = 0);
            run.frame_epoch = 0;
            return false;
        }
        for (i, r) in refs.iter().enumerate() {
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

    /// Runs every step, in order, over one batch: `sources` and `samples` are
    /// read as the steps name them. A block program runs this each block.
    pub(crate) fn run_all(&self, run: &mut Run, sources: &[Lanes], samples: &[&[f32]]) {
        for index in 0..self.steps.len() {
            self.exec_step(run, sources, samples, index);
        }
    }

    fn holds(&self, run: &Run, index: usize) -> bool {
        let step = &self.steps[index];
        step.scope == 0
            && run.stamps[index]
                == if step.constant {
                    run.frame_epoch
                } else {
                    run.epoch
                }
    }

    fn exec(&self, run: &mut Run, sources: &[Lanes], samples: &[&[f32]], steps: &[u32]) {
        for &step in steps {
            let index = step as usize;
            self.exec_step(run, sources, samples, index);
            if self.steps[index].scope == 0 {
                run.stamps[index] = if self.steps[index].constant {
                    run.frame_epoch
                } else {
                    run.epoch
                };
            }
        }
    }

    fn exec_step(&self, run: &mut Run, sources: &[Lanes], samples: &[&[f32]], index: usize) {
        match &self.steps[index].kind {
            Kind::Kernel {
                kernel,
                ins,
                output,
                input,
                outs,
            } => {
                let count = widest(run, ins.iter().map(|(input, _)| Some(*input)));
                for i in 0..count {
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
            Kind::Read { input, ty, out } => {
                for i in 0..elements_of(run, Some(*input)) {
                    let value = read(run, sources, *input, i);
                    let value = match ty {
                        Some(ty) => value.convert(input.ty, *ty),
                        None => value,
                    };
                    run.put(*out, i, value);
                }
            }
            Kind::Input {
                input,
                ty,
                coerce,
                out,
            } => {
                for i in 0..elements_of(run, *input) {
                    let value = read_as(run, sources, *input, *ty, i);
                    let value = match coerce {
                        Some(ty) => value.coerce(*ty),
                        None => value,
                    };
                    run.put(*out, i, value);
                }
            }
            Kind::Texel { size, level, outs } => {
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
            Kind::Repeat(r) => self.exec_repeat(run, sources, samples, r),
            Kind::Curve(c) => {
                for i in 0..widest(run, [c.factor, c.value]) {
                    let factor = read_as(run, sources, c.factor, c.factor_ty, i).first_or_zero();
                    let value = read_as(run, sources, c.value, c.value_ty, i);
                    run.put(c.out, i, curve_lanes(&c.points, factor, &value, c.output));
                }
            }
            Kind::Ramp(r) => {
                let inputs = r
                    .stops
                    .iter()
                    .flat_map(|stop| [stop.position, stop.color])
                    .chain([r.factor])
                    .chain(r.modes.iter().map(|(input, _)| *input));
                for i in 0..widest(run, inputs) {
                    let stops: Vec<(f64, Lanes)> = r
                        .stops
                        .iter()
                        .map(|s| {
                            let position =
                                read_as(run, sources, s.position, Ty::F32, i).first_or_zero();
                            (position, read_as(run, sources, s.color, s.color_ty, i))
                        })
                        .collect();
                    let stops: Vec<(f64, &[f64])> =
                        stops.iter().map(|(p, c)| (*p, c.as_slice())).collect();
                    let mut modes = [0.0; 3];
                    for (slot, (input, ty)) in modes.iter_mut().zip(&r.modes) {
                        *slot = read_as(run, sources, *input, *ty, i).first_or_zero();
                    }
                    let factor = read_as(run, sources, r.factor, r.factor_ty, i).first_or_zero();
                    let out = crate::ops::ramp_color(&stops, factor, modes, r.output);
                    run.put(r.out, i, Lanes::of(&out));
                }
            }
            Kind::Pick(p) => {
                let inputs = std::iter::once(p.selector).chain(p.cases.iter().map(|c| c.input));
                for i in 0..widest(run, inputs) {
                    let selected =
                        read_as(run, sources, p.selector, p.selector_ty, i).first_or_zero();
                    let value = match p.mode {
                        PickMode::Match => match_case(p.cases.iter().map(|c| c.value), selected),
                        PickMode::Index => index_switch_case(p.cases.len(), selected),
                    };
                    let value = match p.cases.iter().find(|c| c.value == value) {
                        Some(case) => read_as(run, sources, case.input, case.ty, i),
                        None => Lanes::scalar(0.0),
                    };
                    run.put(p.out, i, value);
                }
            }
            kind => crate::block::exec(run, sources, samples, self.batch(), kind),
        }
    }

    fn exec_repeat(&self, run: &mut Run, sources: &[Lanes], samples: &[&[f32]], repeat: &Repeat) {
        let wanted = {
            let value = read(run, sources, repeat.iterations, 0)
                .convert(repeat.iterations.ty, Ty::new(crate::Scalar::I32, 1));
            if value.n > 0 { value.v[0] } else { 0.0 }
        };
        let count = wanted.max(0.0).min(f64::from(repeat.max)) as usize;
        run.nexts.clear();
        for item in &repeat.items {
            let value = read(run, sources, item.initial, 0).convert(item.initial.ty, item.ty);
            run.nexts.push(value);
        }
        for (k, item) in repeat.items.iter().enumerate() {
            let value = run.nexts[k];
            run.put(item.reg, 0, value);
        }
        let scope = repeat.index as usize + 1;
        let body = std::mem::take(&mut run.by_scope[scope]);
        for iteration in 0..count {
            run.active[repeat.index as usize] = Some(iteration as f64);
            self.exec(run, sources, samples, &body);
            run.nexts.clear();
            for item in &repeat.items {
                let value = read(run, sources, item.next, 0).convert(item.next.ty, item.ty);
                run.nexts.push(value);
            }
            for (k, item) in repeat.items.iter().enumerate() {
                let value = run.nexts[k];
                run.put(item.reg, 0, value);
            }
        }
        run.active[repeat.index as usize] = None;
        run.by_scope[scope] = body;
    }
}

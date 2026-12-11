//! Evaluates a [`Program`] for one frame, computing only the steps the wanted
//! values read, and keeping each value for as long as it holds.

use crate::program::{In, Kind, Program, Ref, Repeat, Run, exec_value, read};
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
        self.exec(run, sources, &top);
        run.by_scope[0] = top;
        if run.overflow {
            // What it computed can't be kept.
            run.stamps.iter_mut().for_each(|s| *s = 0);
            run.frame_epoch = 0;
            return false;
        }
        for (i, r) in refs.iter().enumerate() {
            let value = run.regs[r.reg as usize];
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

    fn exec(&self, run: &mut Run, sources: &[Lanes], steps: &[u32]) {
        for &step in steps {
            let index = step as usize;
            self.exec_step(run, sources, index);
            if self.steps[index].scope == 0 {
                run.stamps[index] = if self.steps[index].constant {
                    run.frame_epoch
                } else {
                    run.epoch
                };
            }
        }
    }

    fn exec_step(&self, run: &mut Run, sources: &[Lanes], index: usize) {
        match &self.steps[index].kind {
            Kind::Kernel {
                kernel,
                ins,
                output,
                input,
                outs,
            } => {
                run.scratch.clear();
                for &(input, ty) in ins {
                    let value = read(run, sources, input);
                    run.scratch.push(match ty {
                        Some(ty) => value.convert(input.ty, ty),
                        None => value,
                    });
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
                    run.regs[reg as usize] = value;
                }
            }
            Kind::Read { input, ty, out } => {
                let value = read(run, sources, *input);
                run.regs[*out as usize] = match ty {
                    Some(ty) => value.convert(input.ty, *ty),
                    None => value,
                };
            }
            Kind::Input {
                input,
                ty,
                coerce,
                out,
            } => {
                let value = In::read(run, sources, *input, *ty);
                run.regs[*out as usize] = match coerce {
                    Some(ty) => value.coerce(*ty),
                    None => value,
                };
            }
            Kind::Texel { size, level, outs } => {
                let size = read(run, sources, *size);
                let at = |i: usize| if i < size.n { size.v[i] } else { 1.0 };
                let (base, tall, levels) = (at(0), at(1), at(2));
                let wanted = level.map_or(0.0, |l| {
                    let value = read(run, sources, l).convert(l.ty, Ty::new(crate::Scalar::I32, 1));
                    if value.n > 0 { value.v[0] } else { 0.0 }
                });
                let clamped = wanted.max(0.0).min(levels - 1.0);
                let width = (base / 2f64.powf(clamped)).floor().max(1.0);
                let height = (tall / 2f64.powf(clamped)).floor().max(1.0);
                run.regs[outs[0] as usize] = Lanes::of(&[width, height]);
                run.regs[outs[1] as usize] = Lanes::of(&[
                    f64::from((1.0 / width) as f32),
                    f64::from((1.0 / height) as f32),
                ]);
                run.regs[outs[2] as usize] = Lanes::scalar(levels);
            }
            Kind::Repeat(r) => self.exec_repeat(run, sources, r),
            kind @ (Kind::Curve(_) | Kind::Ramp(_) | Kind::Pick(_)) => {
                exec_value(run, sources, kind);
            }
        }
    }

    fn exec_repeat(&self, run: &mut Run, sources: &[Lanes], repeat: &Repeat) {
        let wanted = {
            let value = read(run, sources, repeat.iterations)
                .convert(repeat.iterations.ty, Ty::new(crate::Scalar::I32, 1));
            if value.n > 0 { value.v[0] } else { 0.0 }
        };
        let count = wanted.max(0.0).min(f64::from(repeat.max)) as usize;
        run.nexts.clear();
        for item in &repeat.items {
            let value = read(run, sources, item.initial).convert(item.initial.ty, item.ty);
            run.nexts.push(value);
        }
        for (item, value) in repeat.items.iter().zip(&run.nexts) {
            run.regs[item.reg as usize] = *value;
        }
        let scope = repeat.index as usize + 1;
        let body = std::mem::take(&mut run.by_scope[scope]);
        for iteration in 0..count {
            run.active[repeat.index as usize] = Some(iteration as f64);
            self.exec(run, sources, &body);
            run.nexts.clear();
            for item in &repeat.items {
                let value = read(run, sources, item.next).convert(item.next.ty, item.ty);
                run.nexts.push(value);
            }
            for (item, value) in repeat.items.iter().zip(&run.nexts) {
                run.regs[item.reg as usize] = *value;
            }
        }
        run.active[repeat.index as usize] = None;
        run.by_scope[scope] = body;
    }
}

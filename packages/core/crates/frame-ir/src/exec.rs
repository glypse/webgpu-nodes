//! Runs a frame program's steps: the steps a frame's values read, in the order
//! of a schedule. The block tier runs the same frame kinds (see `block`).

use crate::kernel::Kernel;
use crate::ops::{curve_lanes, index_switch_case, match_case};
use crate::program::{
    FirstOrZero, FrameKind, In, PickMode, Program, Repeat, Run, StepKind, elements_of, read,
    read_as, widest,
};
use crate::schedule::{Entry, Schedule};
use crate::value::{LANES, Lanes, Scalar, Ty, as_kind};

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
        mut write: impl FnMut(usize, &[f64]),
    ) -> bool {
        run.epoch += 1;
        if new_frame || run.frame_epoch == 0 {
            run.frame_epoch = run.epoch;
            run.epoch += 1;
        }
        run.overflow = false;
        self.exec_list(run, sources, &schedule.top, &schedule.bodies);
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

    /// Runs a list of a schedule in order. A step that is the same for the
    /// whole frame is run only if no earlier pass of the frame ran it.
    pub(crate) fn exec_list(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        list: &[Entry],
        bodies: &[Vec<Entry>],
    ) {
        for entry in list {
            match entry {
                Entry::Step { step, constant } => {
                    let index = *step as usize;
                    if *constant && run.stamps[index] == run.frame_epoch {
                        continue;
                    }
                    self.exec_step(run, sources, index, bodies);
                    if *constant {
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
                        let chosen = pick_case(run, sources, pick);
                        if let Some(case) = chosen.and_then(|c| cases.get(c)) {
                            self.exec_list(run, sources, case, bodies);
                        }
                    } else {
                        for case in cases {
                            self.exec_list(run, sources, case, bodies);
                        }
                    }
                    self.exec_step(run, sources, index, bodies);
                    if *constant {
                        run.stamps[index] = run.frame_epoch;
                    }
                }
            }
        }
    }

    /// Runs the frame step at `index`. `bodies` are a repeat's body lists by scope.
    fn exec_step(&self, run: &mut Run, sources: &[Lanes], index: usize, bodies: &[Vec<Entry>]) {
        if let Some(kind) = self.steps[index].kind.frame() {
            self.exec_frame_kind(run, sources, kind, bodies);
        }
    }

    /// Runs one frame kind. `bodies` are the body lists of the repeats, by
    /// scope; a block program passes none, so its repeats run no body.
    pub(crate) fn exec_frame_kind(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        kind: &FrameKind,
        bodies: &[Vec<Entry>],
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
            FrameKind::Read { input, ty, out } => {
                for i in 0..elements_of(run, Some(*input)) {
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
                for i in 0..elements_of(run, *input) {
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
            FrameKind::Repeat(r) => self.exec_repeat(run, sources, r, bodies),
            FrameKind::Curve(c) => {
                for i in 0..widest(run, [c.factor, c.value]) {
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
                for i in 0..widest(run, inputs) {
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
        }
    }

    fn exec_repeat(
        &self,
        run: &mut Run,
        sources: &[Lanes],
        repeat: &Repeat,
        bodies: &[Vec<Entry>],
    ) {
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
        let body = bodies
            .get(repeat.index as usize)
            .map_or(&[][..], Vec::as_slice);
        for iteration in 0..count {
            run.active[repeat.index as usize] = Some(iteration as f64);
            self.exec_list(run, sources, body, bodies);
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

/// The case index a pick of a batch of one selects, if any.
fn pick_case(run: &Run, sources: &[Lanes], pick: &crate::program::Pick) -> Option<usize> {
    let selected = read_as(run, sources, pick.selector, pick.selector_ty, 0).first_or_zero();
    let value = match pick.mode {
        PickMode::Match => match_case(pick.cases.iter().map(|c| c.value), selected),
        PickMode::Index => index_switch_case(pick.cases.len(), selected),
    };
    pick.cases.iter().position(|c| c.value == value)
}

//! A frame program compiled to be evaluated many times a frame: steps over
//! registers of up to four components, with no allocation but for nodes run
//! by their `cpu` function. Only the steps the values asked for read are run,
//! and those the same for the whole frame are run once a frame.
//!
//! A step's value is computed from the steps it reads, the sources and the
//! iteration of each loop it is in. Programs whose steps read a later step
//! (a cycle), a step in a loop they aren't in, or a value of more than four
//! components are rejected by `CompiledFrame::new`.

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;
use thiserror::Error;

use super::program::{
    FrameEnv, FrameInput, FrameProgram, FrameRef, FrameSource, InputFrom, LoopBodies, NodeStep,
    StepKind, frame_constant_steps, step_inputs,
};
use crate::nodes::cpu::{Kernel, LANES, Lanes};
use crate::passes::Size;
use crate::types::{CpuCtx, CpuInputs, Value, WgslType};
use crate::zones::ITERATION_HANDLE;

#[derive(Clone, Copy)]
enum Operand {
    Const(Lanes),
    Reg { reg: u32, component: Option<u8> },
    Source(u32),
    LoopIteration(u32),
    LoopItem { repeat: u32, reg: u32 },
}

/// What a step reads, and the type of the value read.
#[derive(Clone, Copy)]
struct In {
    from: Operand,
    ty: WgslType,
}

struct KernelStep {
    kernel: Kernel,
    /// Each input read, and the type the node reads it as: none for an
    /// input not given, which reads as a zero.
    ins: Vec<(In, Option<WgslType>)>,
    output: WgslType,
    input: WgslType,
    /// The register of each of the kernel's outputs.
    outs: Vec<u32>,
}

struct GenericStep {
    inputs: Vec<(String, In)>,
    operands: Vec<(String, Vec<In>)>,
    params: Vec<(String, In)>,
    outs: Vec<(String, u32)>,
}

struct RepeatItem {
    initial: In,
    next: In,
    ty: WgslType,
    /// The item's value while the loop runs and once it's done.
    reg: u32,
}

struct RepeatStep {
    index: u32,
    iterations: In,
    max: u32,
    items: Vec<RepeatItem>,
}

enum Kind {
    Kernel(Box<KernelStep>),
    Generic(Box<GenericStep>),
    Read {
        input: In,
        ty: Option<WgslType>,
        out: u32,
    },
    Texel {
        size: In,
        level: Option<In>,
        outs: [u32; 3],
    },
    Repeat(Box<RepeatStep>),
}

struct Compiled {
    kind: Kind,
    /// The repeat whose body it's in, as an index of `repeats`, plus one; zero outside loops.
    scope: u32,
    /// The steps it reads.
    deps: Vec<u32>,
    /// Whether it's the same for the whole frame.
    constant: bool,
}

/// A frame program compiled for `CompiledRun`.
pub struct CompiledFrame {
    steps: Vec<Compiled>,
    /// Each step's registers, by output handle.
    outputs: Vec<Vec<(String, u32)>>,
    registers: usize,
    /// The program's sources, in the order `run` takes their values.
    sources: Vec<FrameSource>,
    repeats: usize,
}

/// Where a reference's value is: its step, register and component.
#[derive(Clone, Copy, Debug)]
pub struct CompiledRef {
    step: u32,
    reg: u32,
    component: Option<u8>,
}

/// What a run keeps between runs: the registers, and which steps they hold
/// the values of.
pub struct CompiledRun {
    regs: Vec<Lanes>,
    /// The epoch each step was last run in.
    stamps: Vec<u64>,
    epoch: u64,
    frame_epoch: u64,
    marked: Vec<bool>,
    order: Vec<u32>,
    by_scope: Vec<Vec<u32>>,
    stack: Vec<u32>,
    active: Vec<Option<f64>>,
    scratch: Vec<Lanes>,
    indices: Vec<u32>,
    nexts: Vec<Lanes>,
    /// Set by a node whose `cpu` gave a value registers can't hold.
    overflow: bool,
}

/// Why `CompiledFrame::new` can't compile a program.
#[derive(Debug, Error)]
pub enum FrameProgramError {
    #[error("the loop \"{0}\" is declared by more than one repeat step")]
    DuplicateLoop(String),
    #[error("a step is in the loop \"{0}\", which no repeat step declares")]
    UnknownLoop(String),
    #[error("the loop \"{0}\" runs inside itself")]
    LoopCycle(String),
    #[error("a literal has {0} components, more than a register holds")]
    LiteralTooWide(usize),
    #[error("step {reader} reads step {step}, which doesn't come before it")]
    ForwardReference { step: usize, reader: usize },
    #[error("step {reader} reads step {step}, which runs in a loop it isn't in")]
    ReferenceOutOfLoop { step: usize, reader: usize },
    #[error("a reference reads component {0}, past what a register holds")]
    ComponentOutOfRange(usize),
    #[error("a step reads the state of the loop \"{loop_id}\" outside its body")]
    LoopReadOutsideBody { loop_id: String },
}

/// The steps a step's input reads.
fn input_step(input: &FrameInput) -> Option<usize> {
    match &input.from {
        InputFrom::Ref { reference } => Some(reference.step),
        _ => None,
    }
}

struct Builder<'p> {
    program: &'p FrameProgram,
    repeat_of: FxHashMap<&'p str, u32>,
    scopes: Vec<u32>,
    /// Each repeat's enclosing scope.
    parents: Vec<u32>,
    outputs: Vec<Vec<(String, u32)>>,
    registers: usize,
    sources: Vec<FrameSource>,
    source_index: FxHashMap<FrameSource, u32>,
    /// The index of each repeat step, by its index among the repeats.
    repeat_steps: Vec<usize>,
}

impl<'p> Builder<'p> {
    fn reg(&mut self) -> u32 {
        self.registers += 1;
        (self.registers - 1) as u32
    }

    /// The register of an output of a step, made when first asked for.
    fn output(&mut self, step: usize, handle: &str) -> u32 {
        if let Some((_, reg)) = self.outputs[step].iter().find(|(h, _)| h == handle) {
            return *reg;
        }
        let reg = self.reg();
        self.outputs[step].push((handle.to_owned(), reg));
        reg
    }

    /// Whether `scope` is `outer` or inside it.
    fn within(&self, mut scope: u32, outer: u32) -> bool {
        loop {
            if scope == outer {
                return true;
            }
            if scope == 0 {
                return false;
            }
            scope = self.parents[scope as usize - 1];
        }
    }

    fn input(
        &mut self,
        input: &FrameInput,
        reader: usize,
        scope: u32,
    ) -> Result<In, FrameProgramError> {
        let from = match &input.from {
            InputFrom::Literal { literal } => {
                if literal.len() > LANES {
                    return Err(FrameProgramError::LiteralTooWide(literal.len()));
                }
                Operand::Const(Lanes::of(literal))
            }
            InputFrom::Ref { reference } => {
                let step = reference.step;
                // A later step would be a cycle, and one in a loop the reader
                // isn't in has no value outside its loop's run.
                let owner = match self.scopes.get(step) {
                    Some(&owner) if step < reader => owner,
                    _ => {
                        return Err(FrameProgramError::ForwardReference { step, reader });
                    }
                };
                if !self.within(scope, owner) {
                    return Err(FrameProgramError::ReferenceOutOfLoop { step, reader });
                }
                Operand::Reg {
                    reg: self.output(step, &reference.output),
                    component: match reference.component {
                        None => None,
                        Some(c) => Some(
                            u8::try_from(c)
                                .map_err(|_| FrameProgramError::ComponentOutOfRange(c))?,
                        ),
                    },
                }
            }
            InputFrom::Source { source } => {
                let index = match self.source_index.get(source) {
                    Some(&index) => index,
                    None => {
                        let index = self.sources.len() as u32;
                        self.sources.push(source.clone());
                        self.source_index.insert(source.clone(), index);
                        index
                    }
                };
                Operand::Source(index)
            }
            InputFrom::Loop { loop_id, item } => match self.repeat_of.get(loop_id.as_str()) {
                None => Operand::Const(Lanes::scalar(0.0)),
                // Read outside its loop's body, it would hold whichever
                // iteration was running when first read.
                Some(&repeat) if !self.within(scope, repeat + 1) => {
                    return Err(FrameProgramError::LoopReadOutsideBody {
                        loop_id: loop_id.clone(),
                    });
                }
                Some(&repeat) if item == ITERATION_HANDLE => Operand::LoopIteration(repeat),
                Some(&repeat) => {
                    let index = self.repeat_index(repeat);
                    let has_item = matches!(
                        &self.program.steps[index].kind,
                        StepKind::Repeat(r) if r.items.iter().any(|i| &i.id == item)
                    );
                    if has_item {
                        Operand::LoopItem {
                            repeat,
                            reg: self.output(index, item),
                        }
                    } else {
                        Operand::Const(Lanes::scalar(0.0))
                    }
                }
            },
        };
        Ok(In { from, ty: input.ty })
    }

    fn repeat_index(&self, repeat: u32) -> usize {
        self.repeat_steps.get(repeat as usize).copied().unwrap_or(0)
    }

    fn node(
        &mut self,
        node: &NodeStep,
        index: usize,
        scope: u32,
    ) -> Result<Kind, FrameProgramError> {
        if let Some(kernel) = node.kernel.0 {
            let mut ins = Vec::new();
            let ty_of = |id: &str| node.input_types.get(id).copied().unwrap_or(WgslType::F32);
            for id in kernel.inputs(&node.resolved_inputs) {
                let ty = ty_of(&id);
                if kernel.is_variadic() {
                    for operand in node.operands.get(&id).into_iter().flatten() {
                        ins.push((self.input(operand, index, scope)?, Some(ty)));
                    }
                } else {
                    ins.push(match node.inputs.get(&id) {
                        Some(input) => (self.input(input, index, scope)?, Some(ty)),
                        None => (
                            In {
                                from: Operand::Const(Lanes::scalar(0.0)),
                                ty: WgslType::F32,
                            },
                            None,
                        ),
                    });
                }
            }
            let input = kernel.type_input().map_or(WgslType::F32, ty_of);
            let outs = kernel
                .outputs()
                .iter()
                .map(|id| self.output(index, id))
                .collect();
            return Ok(Kind::Kernel(Box::new(KernelStep {
                kernel,
                ins,
                output: node.output_type,
                input,
                outs,
            })));
        }
        let inputs = node
            .inputs
            .iter()
            .map(|(id, i)| Ok((id.clone(), self.input(i, index, scope)?)))
            .collect::<Result<Vec<_>, FrameProgramError>>()?;
        let operands = node
            .operands
            .iter()
            .map(|(id, list)| {
                let list = list
                    .iter()
                    .map(|i| self.input(i, index, scope))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((id.clone(), list))
            })
            .collect::<Result<Vec<_>, FrameProgramError>>()?;
        let params = node
            .params
            .iter()
            .map(|(id, i)| Ok((id.clone(), self.input(i, index, scope)?)))
            .collect::<Result<Vec<_>, FrameProgramError>>()?;
        for id in node.output_types.keys() {
            self.output(index, id);
        }
        Ok(Kind::Generic(Box::new(GenericStep {
            inputs,
            operands,
            params,
            // Filled once every reader has asked for the outputs it reads.
            outs: Vec::new(),
        })))
    }
}

impl CompiledFrame {
    /// `program` compiled to run, or why it can't be.
    pub fn new(program: &FrameProgram, bodies: &LoopBodies) -> Result<Self, FrameProgramError> {
        let constant = frame_constant_steps(program, bodies);
        let mut repeat_of = FxHashMap::default();
        let mut loop_names = Vec::new();
        for step in &program.steps {
            if let StepKind::Repeat(repeat) = &step.kind {
                let next = repeat_of.len() as u32;
                if repeat_of.insert(repeat.id.as_str(), next).is_some() {
                    return Err(FrameProgramError::DuplicateLoop(repeat.id.clone()));
                }
                loop_names.push(repeat.id.as_str());
            }
        }
        let mut scopes = Vec::with_capacity(program.steps.len());
        for step in &program.steps {
            scopes.push(match &step.loop_id {
                None => 0,
                Some(id) => {
                    repeat_of
                        .get(id.as_str())
                        .ok_or_else(|| FrameProgramError::UnknownLoop(id.clone()))?
                        + 1
                }
            });
        }
        let mut parents = vec![0; repeat_of.len()];
        let mut repeat = 0;
        for (index, step) in program.steps.iter().enumerate() {
            if matches!(step.kind, StepKind::Repeat(_)) {
                parents[repeat] = scopes[index];
                repeat += 1;
            }
        }
        // A loop inside itself, through the loops around it, never ends.
        for start in 1..=parents.len() as u32 {
            let cycle = || FrameProgramError::LoopCycle(loop_names[start as usize - 1].to_owned());
            let mut at = parents[start as usize - 1];
            for _ in 0..=parents.len() {
                if at == start {
                    return Err(cycle());
                }
                if at == 0 {
                    break;
                }
                at = parents[at as usize - 1];
            }
            if at != 0 {
                return Err(cycle());
            }
        }
        let mut builder = Builder {
            program,
            repeat_of,
            scopes,
            parents,
            outputs: vec![Vec::new(); program.steps.len()],
            registers: 0,
            sources: Vec::new(),
            source_index: FxHashMap::default(),
            repeat_steps: program
                .steps
                .iter()
                .enumerate()
                .filter(|(_, s)| matches!(s.kind, StepKind::Repeat(_)))
                .map(|(i, _)| i)
                .collect(),
        };
        let mut steps = Vec::with_capacity(program.steps.len());
        let mut repeat = 0u32;
        for (index, step) in program.steps.iter().enumerate() {
            let scope = builder.scopes[index];
            let kind = match &step.kind {
                StepKind::Node(node) => builder.node(node, index, scope)?,
                StepKind::Read { input, ty } => Kind::Read {
                    input: builder.input(input, index, scope)?,
                    ty: *ty,
                    out: builder.output(index, "value"),
                },
                StepKind::Texel { size, level } => Kind::Texel {
                    size: builder.input(size, index, scope)?,
                    level: match level {
                        Some(level) => Some(builder.input(level, index, scope)?),
                        None => None,
                    },
                    outs: [
                        builder.output(index, "size"),
                        builder.output(index, "texel"),
                        builder.output(index, "levels"),
                    ],
                },
                StepKind::Repeat(r) => {
                    let own = repeat + 1;
                    let mut items = Vec::with_capacity(r.items.len());
                    for item in &r.items {
                        let next = builder.input(&item.next, index, own)?;
                        items.push(RepeatItem {
                            initial: builder.input(&item.initial, index, scope)?,
                            next,
                            ty: item.ty,
                            reg: builder.output(index, &item.id),
                        });
                    }
                    let kind = Kind::Repeat(Box::new(RepeatStep {
                        index: repeat,
                        iterations: builder.input(&r.iterations, index, scope)?,
                        max: r.max,
                        items,
                    }));
                    repeat += 1;
                    kind
                }
            };
            let deps = step_inputs(step)
                .into_iter()
                .filter_map(input_step)
                .map(|s| s as u32)
                .collect();
            steps.push(Compiled {
                kind,
                scope,
                deps,
                constant: constant.get(index).copied().unwrap_or(false),
            });
        }
        // Generic steps write every output read of them; the others are zero.
        for (index, step) in steps.iter_mut().enumerate() {
            if let Kind::Generic(generic) = &mut step.kind {
                generic.outs = builder.outputs[index].clone();
            }
        }
        Ok(Self {
            steps,
            outputs: builder.outputs,
            registers: builder.registers,
            sources: builder.sources,
            repeats: repeat as usize,
        })
    }

    /// The sources whose values `run` takes, in order.
    pub fn sources(&self) -> &[FrameSource] {
        &self.sources
    }

    /// The values of the sources in `env`, in the order of `sources()`, for `run`.
    pub fn source_values(&self, env: &FrameEnv<'_>) -> Vec<Lanes> {
        self.sources
            .iter()
            .map(|source| source_lanes(source, env))
            .collect()
    }

    /// Where the value of `reference` is, if it's a value of the program
    /// outside loops that it computes.
    pub fn locate(&self, reference: &FrameRef) -> Option<CompiledRef> {
        let step = self.steps.get(reference.step)?;
        if step.scope != 0 {
            return None;
        }
        let (_, reg) = self.outputs[reference.step]
            .iter()
            .find(|(h, _)| *h == reference.output)?;
        Some(CompiledRef {
            step: reference.step as u32,
            reg: *reg,
            component: match reference.component {
                None => None,
                Some(c) => Some(u8::try_from(c).ok()?),
            },
        })
    }

    /// A run of the program, with nothing computed yet.
    pub fn run_state(&self) -> CompiledRun {
        CompiledRun {
            regs: vec![Lanes::scalar(0.0); self.registers],
            stamps: vec![0; self.steps.len()],
            epoch: 0,
            frame_epoch: 0,
            marked: vec![false; self.steps.len()],
            order: Vec::new(),
            by_scope: vec![Vec::new(); self.repeats + 1],
            stack: Vec::new(),
            active: vec![None; self.repeats],
            scratch: Vec::new(),
            indices: Vec::new(),
            nexts: Vec::new(),
            overflow: false,
        }
    }

    /// The values of `refs`, for the sources' values `sources` (in the order
    /// of `sources()`). `new_frame` forgets the values that are the same for a
    /// whole frame. Calls `write` with each value, in order. False when a
    /// node's `cpu` gave a value registers can't hold: then nothing was written.
    pub fn run(
        &self,
        program: &FrameProgram,
        run: &mut CompiledRun,
        sources: &[Lanes],
        new_frame: bool,
        refs: &[CompiledRef],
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
        self.exec(program, run, sources, &top);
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

    fn holds(&self, run: &CompiledRun, index: usize) -> bool {
        let step = &self.steps[index];
        step.scope == 0
            && run.stamps[index]
                == if step.constant {
                    run.frame_epoch
                } else {
                    run.epoch
                }
    }

    fn exec(
        &self,
        program: &FrameProgram,
        run: &mut CompiledRun,
        sources: &[Lanes],
        steps: &[u32],
    ) {
        for &step in steps {
            let index = step as usize;
            self.exec_step(program, run, sources, index);
            if self.steps[index].scope == 0 {
                run.stamps[index] = if self.steps[index].constant {
                    run.frame_epoch
                } else {
                    run.epoch
                };
            }
        }
    }

    fn exec_step(
        &self,
        program: &FrameProgram,
        run: &mut CompiledRun,
        sources: &[Lanes],
        index: usize,
    ) {
        match &self.steps[index].kind {
            Kind::Kernel(k) => {
                run.scratch.clear();
                for &(input, ty) in &k.ins {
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
                k.kernel.apply(
                    &run.scratch,
                    &run.indices[..run.scratch.len()],
                    k.output,
                    k.input,
                    &mut out,
                );
                for (&reg, value) in k.outs.iter().zip(out) {
                    run.regs[reg as usize] = value;
                }
            }
            Kind::Generic(g) => {
                let StepKind::Node(node) = &program.steps[index].kind else {
                    return;
                };
                self.exec_generic(node, g, run, sources);
            }
            Kind::Read { input, ty, out } => {
                let value = read(run, sources, *input);
                run.regs[*out as usize] = match ty {
                    Some(ty) => value.convert(input.ty, *ty),
                    None => value,
                };
            }
            Kind::Texel { size, level, outs } => {
                let size = read(run, sources, *size);
                let at = |i: usize| if i < size.n { size.v[i] } else { 1.0 };
                let (base, tall, levels) = (at(0), at(1), at(2));
                let wanted = level.map_or(0.0, |l| {
                    let value = read(run, sources, l).convert(l.ty, WgslType::I32);
                    if value.n > 0 { value.v[0] } else { 0.0 }
                });
                let clamped = wanted.max(0.0).min(levels - 1.0);
                let width = (base / 2f64.powf(clamped)).floor().max(1.0);
                let height = (tall / 2f64.powf(clamped)).floor().max(1.0);
                run.regs[outs[0] as usize] = lanes(&[width, height]);
                run.regs[outs[1] as usize] = lanes(&[
                    f64::from((1.0 / width) as f32),
                    f64::from((1.0 / height) as f32),
                ]);
                run.regs[outs[2] as usize] = Lanes::scalar(levels);
            }
            Kind::Repeat(r) => self.exec_repeat(program, run, sources, r),
        }
    }

    fn exec_repeat(
        &self,
        program: &FrameProgram,
        run: &mut CompiledRun,
        sources: &[Lanes],
        repeat: &RepeatStep,
    ) {
        let wanted = {
            let value =
                read(run, sources, repeat.iterations).convert(repeat.iterations.ty, WgslType::I32);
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
            self.exec(program, run, sources, &body);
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

    fn exec_generic(
        &self,
        node: &NodeStep,
        g: &GenericStep,
        run: &mut CompiledRun,
        sources: &[Lanes],
    ) {
        let params: BTreeMap<String, Vec<f64>> = g
            .params
            .iter()
            .map(|(key, input)| {
                let value = read(run, sources, *input).convert(input.ty, WgslType::F32);
                (key.clone(), value.to_vec())
            })
            .collect();
        let outputs = {
            let inputs = GenericInputs {
                node,
                step: g,
                run,
                sources,
            };
            (node.cpu.0)(&CpuCtx {
                inputs: &inputs,
                input_types: &node.input_types,
                output_types: &node.output_types,
                output_type: node.output_type,
                resolved_inputs: &node.resolved_inputs,
                data: &node.data,
                params: &params,
            })
        };
        for (handle, reg) in &g.outs {
            run.regs[*reg as usize] = match outputs.get(handle) {
                Some(value) if value.len() > LANES => {
                    run.overflow = true;
                    Lanes::scalar(0.0)
                }
                Some(value) => Lanes::of(value),
                None => Lanes::scalar(0.0),
            };
        }
    }
}

fn lanes(values: &[f64]) -> Lanes {
    Lanes::of(values)
}

/// An input's value as read, before the reader converts it.
fn read(run: &CompiledRun, sources: &[Lanes], input: In) -> Lanes {
    match input.from {
        Operand::Const(value) => value,
        Operand::Reg { reg, component } => {
            let value = run.regs[reg as usize];
            match component {
                None => value,
                Some(c) => {
                    let c = usize::from(c);
                    Lanes::scalar(if c < value.n { value.v[c] } else { 0.0 })
                }
            }
        }
        Operand::Source(index) => sources
            .get(index as usize)
            .copied()
            .unwrap_or_else(|| Lanes::scalar(0.0)),
        Operand::LoopIteration(repeat) => Lanes::scalar(run.active[repeat as usize].unwrap_or(0.0)),
        Operand::LoopItem { repeat, reg } => match run.active[repeat as usize] {
            Some(_) => run.regs[reg as usize],
            None => Lanes::scalar(0.0),
        },
    }
}

struct GenericInputs<'a> {
    node: &'a NodeStep,
    step: &'a GenericStep,
    run: &'a CompiledRun,
    sources: &'a [Lanes],
}

impl GenericInputs<'_> {
    fn type_of(&self, id: &str) -> WgslType {
        self.node
            .input_types
            .get(id)
            .copied()
            .unwrap_or(WgslType::F32)
    }
}

impl CpuInputs for GenericInputs<'_> {
    fn input(&self, id: &str) -> Value {
        let ty = self.type_of(id);
        self.step.inputs.iter().find(|(i, _)| i == id).map_or_else(
            || vec![0.0],
            |(_, input)| {
                read(self.run, self.sources, *input)
                    .convert(input.ty, ty)
                    .to_vec()
            },
        )
    }

    fn operands(&self, id: &str) -> Vec<Value> {
        let ty = self.type_of(id);
        self.step
            .operands
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, list)| {
                list.iter()
                    .map(|input| {
                        read(self.run, self.sources, *input)
                            .convert(input.ty, ty)
                            .to_vec()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn is_present(&self, id: &str) -> bool {
        self.node.present.iter().any(|p| p == id)
    }
}

/// The value of a source in an environment.
fn source_lanes(source: &FrameSource, env: &FrameEnv<'_>) -> Lanes {
    match source {
        FrameSource::Time => Lanes::scalar(env.time),
        FrameSource::Delta => Lanes::scalar(env.delta),
        FrameSource::Frame => Lanes::scalar(env.frame),
        FrameSource::Canvas => lanes(&[f64::from(env.canvas.width), f64::from(env.canvas.height)]),
        FrameSource::PassSize => lanes(&[
            f64::from(env.pass_size.width),
            f64::from(env.pass_size.height),
        ]),
        FrameSource::Iteration(id) => {
            Lanes::scalar(env.iteration.and_then(|f| f(id)).unwrap_or(0.0))
        }
        FrameSource::TextureSize(id) => {
            let (size, levels) = env
                .texture_size
                .and_then(|f| f(id))
                .unwrap_or((Size::new(1, 1), None));
            lanes(&[
                f64::from(size.width),
                f64::from(size.height),
                f64::from(levels.unwrap_or(1)),
            ])
        }
        FrameSource::Uniform(name) => env.uniforms.iter().find(|(n, _)| n == name).map_or_else(
            || Lanes::scalar(0.0),
            |(_, v)| Lanes::of(&v.0.iter().map(|c| f64::from(*c)).collect::<Vec<_>>()),
        ),
    }
}

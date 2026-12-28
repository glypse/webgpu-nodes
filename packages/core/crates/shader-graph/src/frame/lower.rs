//! Lowers a frame program to the `frame-ir` program that runs it. The steps
//! read their operands from registers, sources or constants; this module
//! resolves each reference to its register and each node to its operation.

use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};
use thiserror::Error;

use super::program::{
    FrameEnv, FrameInput, FrameProgram, FrameRef, FrameSource, InputFrom, LoopBodies, NodeStep,
    StepKind, frame_reuse_after, step_inputs,
};
use crate::enums::{
    MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle, case_value,
};
use crate::nodes::FALLBACK;
use crate::nodes::color_ramp::{
    COLOR_RAMP, RAMP_FACTOR, RAMP_HUE, RAMP_INTERPOLATION, RAMP_SPACE, color_ramp_stops,
    position_key,
};
use crate::nodes::cpu::{KernelIo, LANES, Lanes};
use crate::nodes::dynamic::{INDEX_SWITCH, INDEX_SWITCH_INDEX};
use crate::types::WgslType;
use crate::zones::ITERATION_HANDLE;
use frame_ir::{
    Curve, FrameKind, In, Operand, Pick, PickCase, PickMode, Program, Ramp, RampStop, Ref, Repeat,
    RepeatItem, Source, Step, Ty,
};

/// Why a frame program can't be lowered to run.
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
    #[error("the node type \"{0}\" has no CPU evaluation to lower")]
    UnloweredNode(String),
}

/// The steps a step's input reads.
fn input_step(input: &FrameInput) -> Option<usize> {
    match &input.from {
        InputFrom::Ref { reference } => Some(reference.step),
        _ => None,
    }
}

fn source_of(source: &FrameSource, names: &crate::codegen::UniformNames) -> Source {
    match source {
        FrameSource::Time => Source::Time,
        FrameSource::Delta => Source::Delta,
        FrameSource::Frame => Source::Frame,
        FrameSource::Canvas => Source::Canvas,
        FrameSource::PassSize => Source::PassSize,
        FrameSource::Iteration(id) => Source::Iteration(id.clone()),
        FrameSource::TextureSize(id) => Source::TextureSize(id.clone()),
        FrameSource::BufferLength(id) => Source::BufferLength(id.clone()),
        FrameSource::Block(id) => Source::Block(id.clone()),
        FrameSource::Live(name) => Source::Live(name.clone()),
        FrameSource::Uniform(id) => Source::Uniform(names.name(*id).to_string()),
    }
}

/// A step's registers by output handle: shared with the program a step was taken from, until
/// lowering reads another of the step's outputs.
#[derive(Clone)]
enum Outs {
    Shared(Rc<[(String, u32)]>),
    Own(Vec<(String, u32)>),
}

impl Outs {
    fn find(&self, handle: &str) -> Option<u32> {
        let list: &[(String, u32)] = match self {
            Self::Shared(list) => list,
            Self::Own(list) => list,
        };
        list.iter().find(|(h, _)| h == handle).map(|(_, reg)| *reg)
    }

    fn push(&mut self, output: (String, u32)) {
        match self {
            Self::Own(list) => list.push(output),
            Self::Shared(list) => {
                let mut own = list.to_vec();
                own.push(output);
                *self = Self::Own(own);
            }
        }
    }

    fn shared(self) -> Rc<[(String, u32)]> {
        match self {
            Self::Shared(list) => list,
            Self::Own(list) => list.into(),
        }
    }
}

struct Builder<'p> {
    program: &'p FrameProgram,
    repeat_of: FxHashMap<&'p str, u32>,
    scopes: Vec<u32>,
    /// Each repeat's enclosing scope.
    parents: Vec<u32>,
    outputs: Vec<Outs>,
    registers: usize,
    sources: Vec<Source>,
    source_index: FxHashMap<Source, u32>,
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
        if let Some(reg) = self.outputs[step].find(handle) {
            return reg;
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
        let repeat_of = &self.repeat_of;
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
                let source = source_of(source, &self.program.names);
                let index = match self.source_index.get(&source) {
                    Some(&index) => index,
                    None => {
                        let index = self.sources.len() as u32;
                        self.sources.push(source.clone());
                        self.source_index.insert(source, index);
                        index
                    }
                };
                Operand::Source(index)
            }
            InputFrom::Loop { loop_id, item } => match repeat_of.get(loop_id.as_str()) {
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
                        self.program.steps[index].kind(),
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
        Ok(In {
            from,
            ty: input.ty.into(),
        })
    }

    fn repeat_index(&self, repeat: u32) -> usize {
        self.repeat_steps.get(repeat as usize).copied().unwrap_or(0)
    }

    /// An input of a node by id, lowered if the node gives it.
    fn node_input(
        &mut self,
        node: &NodeStep,
        id: &str,
        index: usize,
        scope: u32,
    ) -> Result<Option<In>, FrameProgramError> {
        node.inputs
            .get(id)
            .map(|input| self.input(input, index, scope))
            .transpose()
    }

    fn node(
        &mut self,
        node: &NodeStep,
        index: usize,
        scope: u32,
    ) -> Result<FrameKind, FrameProgramError> {
        if let Some(kernel) = node.kernel.0 {
            let mut ins = Vec::new();
            let ty_of = |id: &str| node.input_types.get(id).copied().unwrap_or(WgslType::F32);
            for id in kernel.inputs(&node.resolved_inputs) {
                let ty = ty_of(&id);
                if kernel.is_variadic() {
                    for operand in node.operands.get(&id).into_iter().flatten() {
                        ins.push((self.input(operand, index, scope)?, Some(ty.into())));
                    }
                } else {
                    ins.push(match node.inputs.get(&id) {
                        Some(input) => (self.input(input, index, scope)?, Some(ty.into())),
                        None => (
                            In {
                                from: Operand::Const(Lanes::scalar(0.0)),
                                ty: Ty::F32,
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
            return Ok(FrameKind::Kernel {
                kernel,
                ins,
                output: node.output_type.into(),
                input: input.into(),
                outs,
            });
        }
        let ty_of = |id: &str| node.input_types.get(id).copied().unwrap_or(WgslType::F32);
        for id in node.output_types.keys() {
            self.output(index, id);
        }
        let output = node.output_type;
        match node.node_type.as_str() {
            "curve" => {
                let factor = self.node_input(node, "factor", index, scope)?;
                let value = self.node_input(node, "value", index, scope)?;
                Ok(FrameKind::Curve(Box::new(Curve {
                    points: node
                        .data
                        .curve
                        .clone()
                        .unwrap_or_else(crate::curve::linear_curve),
                    factor,
                    factor_ty: ty_of("factor").into(),
                    value,
                    value_ty: ty_of("value").into(),
                    output: output.into(),
                    out: self.output(index, "result"),
                })))
            }
            COLOR_RAMP => {
                let mut stops = Vec::new();
                for (i, stop) in color_ramp_stops(&node.data).iter().enumerate() {
                    stops.push(RampStop {
                        position: match node.params.get(&position_key(i)) {
                            Some(input) => Some(self.input(input, index, scope)?),
                            None => None,
                        },
                        color: self.node_input(node, &stop.id, index, scope)?,
                        color_ty: ty_of(&stop.id).into(),
                    });
                }
                let mut modes = Vec::new();
                for id in [RAMP_INTERPOLATION, RAMP_SPACE, RAMP_HUE] {
                    modes.push((self.node_input(node, id, index, scope)?, ty_of(id).into()));
                }
                Ok(FrameKind::Ramp(Box::new(Ramp {
                    stops,
                    factor: self.node_input(node, RAMP_FACTOR, index, scope)?,
                    factor_ty: ty_of(RAMP_FACTOR).into(),
                    modes: modes.try_into().expect("three modes"),
                    output: output.into(),
                    out: self.output(index, "color"),
                })))
            }
            MATCH | INDEX_SWITCH => {
                let (mode, selector_id) = if node.node_type == MATCH {
                    (PickMode::Match, MATCH_SELECTOR)
                } else {
                    (PickMode::Index, INDEX_SWITCH_INDEX)
                };
                let mut cases = Vec::new();
                for input in node.resolved_inputs.iter() {
                    let Some(value) = case_value(&input.id) else {
                        continue;
                    };
                    let id = case_handle(value);
                    cases.push(PickCase {
                        value,
                        input: self.node_input(node, &id, index, scope)?,
                        ty: ty_of(&id).into(),
                    });
                }
                Ok(FrameKind::Pick(Box::new(Pick {
                    mode,
                    selector: self.node_input(node, selector_id, index, scope)?,
                    selector_ty: ty_of(selector_id).into(),
                    cases,
                    out: self.output(index, "result"),
                })))
            }
            WIDTH_SWITCH => {
                let case = case_handle(
                    node.input_types
                        .get(WIDTH_SWITCH_VALUE)
                        .copied()
                        .unwrap_or(WgslType::F32)
                        .components() as i64,
                );
                Ok(FrameKind::Input {
                    input: self.node_input(node, &case, index, scope)?,
                    ty: ty_of(&case).into(),
                    coerce: None,
                    out: self.output(index, "result"),
                })
            }
            FALLBACK => {
                let chosen = if node
                    .present
                    .iter()
                    .any(|p| p == crate::nodes::FALLBACK_VALUE)
                {
                    crate::nodes::FALLBACK_VALUE
                } else {
                    crate::nodes::FALLBACK_DEFAULT
                };
                Ok(FrameKind::Input {
                    input: self.node_input(node, chosen, index, scope)?,
                    ty: ty_of(chosen).into(),
                    coerce: Some(output.into()),
                    out: self.output(index, "result"),
                })
            }
            other => Err(FrameProgramError::UnloweredNode(other.to_owned())),
        }
    }
}

/// The loops, textures, block values, live values and uniforms of a program's inputs, as `layout`
/// lists the sources: each in order of first use, the layout of a flat array of inputs.
type InputLayout = (
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<(String, u8)>,
);

fn input_layout(layout: &[(FrameSource, u8)], names: &crate::codegen::UniformNames) -> InputLayout {
    let mut loops = Vec::new();
    let mut textures = Vec::new();
    let mut blocks = Vec::new();
    let mut live = Vec::new();
    let mut uniforms = Vec::new();
    for (source, components) in layout {
        match source {
            FrameSource::Iteration(id) => loops.push(id.clone()),
            FrameSource::TextureSize(id) | FrameSource::BufferLength(id) => {
                textures.push(id.clone())
            }
            FrameSource::Block(id) => blocks.push(id.clone()),
            FrameSource::Live(name) => live.push(name.clone()),
            FrameSource::Uniform(id) => uniforms.push((names.name(*id).to_string(), *components)),
            FrameSource::Time
            | FrameSource::Delta
            | FrameSource::Frame
            | FrameSource::Canvas
            | FrameSource::PassSize => {}
        }
    }
    (loops, textures, blocks, live, uniforms)
}

/// Whether `source` is one the layout of inputs lists.
fn in_layout(source: &FrameSource) -> bool {
    matches!(
        source,
        FrameSource::Iteration(_)
            | FrameSource::TextureSize(_)
            | FrameSource::BufferLength(_)
            | FrameSource::Block(_)
            | FrameSource::Live(_)
            | FrameSource::Uniform(_)
    )
}

/// What lowering has counted once it has lowered a step.
#[derive(Clone, Copy, Debug)]
struct Mark {
    registers: u32,
    sources: u32,
    layout: u32,
}

/// What lowering a program leaves for lowering another that starts with the same steps (see
/// `lower_frame_after`).
#[derive(Clone, Debug, Default)]
pub struct Lowering {
    /// The sources the layout of inputs lists, in order of first use, with a uniform's
    /// component count.
    layout: Vec<(FrameSource, u8)>,
    /// What had been counted after each step.
    marks: Vec<Mark>,
}

/// A program lowered earlier, which a later one that starts with the same steps takes up from.
pub struct Lowered<'a> {
    pub program: &'a FrameProgram,
    pub lowered: &'a Program,
    pub lowering: &'a Lowering,
}

/// `program` lowered to run, or why it can't be.
pub fn lower_frame(
    program: &FrameProgram,
    bodies: &LoopBodies,
) -> Result<Program, FrameProgramError> {
    lower_frame_after(program, bodies, None).map(|(lowered, _)| lowered)
}

/// `lower_frame`, taking up from a program lowered earlier where the two have the same steps
/// (the same `Rc`s, which a plan reusing an earlier one's frame values keeps): what is lowered
/// of a step depends only on the steps before it, so these steps' lowering, and what the builder
/// had counted after them, are those of the earlier program. The result is what lowering all of
/// `program` would give, with what a later program takes up from.
pub fn lower_frame_after(
    program: &FrameProgram,
    bodies: &LoopBodies,
    earlier: Option<Lowered<'_>>,
) -> Result<(Program, Lowering), FrameProgramError> {
    let mut repeat_of = FxHashMap::default();
    let mut loop_names = Vec::new();
    for step in &program.steps {
        if let StepKind::Repeat(repeat) = step.kind() {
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
        if matches!(step.kind(), StepKind::Repeat(_)) {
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
    let count = program.steps.len();
    // The steps the two programs have in common, from the first.
    let kept = earlier.as_ref().map_or(0, |earlier| {
        // Steps in loops, and the loops' own, are never kept: their registers and the reuse of
        // the steps reading them depend on the steps that come after.
        let shared = program
            .steps
            .iter()
            .zip(&earlier.program.steps)
            .take_while(|(a, b)| {
                Rc::ptr_eq(a, b) && a.loop_id.is_none() && !matches!(a.kind(), StepKind::Repeat(_))
            })
            .count();
        shared
            .min(earlier.lowering.marks.len())
            .min(earlier.lowered.steps.len())
    });
    // A step's reuse depends on the steps before it alone, and those it was lowered with are
    // these: only the new steps' are worked out.
    let kept_reuse: Vec<frame_ir::Reuse> = earlier.as_ref().map_or_else(Vec::new, |earlier| {
        earlier.lowered.steps[..kept]
            .iter()
            .map(|s| s.reuse)
            .collect()
    });
    let reuse = frame_reuse_after(program, bodies, &kept_reuse);
    let mut builder = Builder {
        program,
        repeat_of,
        scopes,
        parents,
        outputs: vec![Outs::Own(Vec::new()); count],
        registers: 0,
        sources: Vec::new(),
        source_index: FxHashMap::default(),
        repeat_steps: program
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s.kind(), StepKind::Repeat(_)))
            .map(|(i, _)| i)
            .collect(),
    };
    let mut steps = Vec::with_capacity(count);
    let mut marks = Vec::with_capacity(count);
    let mut layout: Vec<(FrameSource, u8)> = Vec::new();
    let mut seen: FxHashSet<FrameSource> = FxHashSet::default();
    let mut repeat = 0u32;
    if let Some(earlier) = earlier.as_ref().filter(|_| kept > 0) {
        let mark = earlier.lowering.marks[kept - 1];
        steps.extend_from_slice(&earlier.lowered.steps[..kept]);
        marks.extend_from_slice(&earlier.lowering.marks[..kept]);
        for (at, outputs) in earlier.lowered.outputs[..kept].iter().enumerate() {
            // Registers made after these steps, for what read them later, are not made here.
            builder.outputs[at] = match outputs.last() {
                Some((_, reg)) if *reg >= mark.registers => {
                    let made = outputs.partition_point(|(_, reg)| *reg < mark.registers);
                    Outs::Own(outputs[..made].to_vec())
                }
                _ => Outs::Shared(outputs.clone()),
            };
        }
        builder.registers = mark.registers as usize;
        builder.sources = earlier.lowered.sources[..mark.sources as usize].to_vec();
        for (at, source) in builder.sources.iter().enumerate() {
            builder.source_index.insert(source.clone(), at as u32);
        }
        layout.extend_from_slice(&earlier.lowering.layout[..mark.layout as usize]);
        seen.extend(layout.iter().map(|(source, _)| source.clone()));
    }
    for (index, step) in program.steps.iter().enumerate().skip(kept.min(steps.len())) {
        let scope = builder.scopes[index];
        let kind = match step.kind() {
            StepKind::Node(node) => builder.node(node, index, scope)?,
            StepKind::Read { input, ty } => FrameKind::Read {
                input: builder.input(input, index, scope)?,
                ty: ty.map(Into::into),
                out: builder.output(index, "value"),
            },
            StepKind::Texel { size, level } => FrameKind::Texel {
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
                        ty: item.ty.into(),
                        reg: builder.output(index, &item.id),
                    });
                }
                let kind = FrameKind::Repeat(Box::new(Repeat {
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
            .filter_map(input_step)
            .map(|s| s as u32)
            .collect();
        for input in step_inputs(step) {
            if let InputFrom::Source { source } = &input.from
                && in_layout(source)
                && !seen.contains(source)
            {
                seen.insert(source.clone());
                layout.push((source.clone(), input.ty.components() as u8));
            }
        }
        steps.push(Step::new(
            scope,
            deps,
            reuse.get(index - kept).copied().unwrap_or_default(),
            kind,
        ));
        marks.push(Mark {
            registers: builder.registers as u32,
            sources: builder.sources.len() as u32,
            layout: layout.len() as u32,
        });
    }
    let (loops, textures, blocks, live, uniforms) = input_layout(&layout, &program.names);
    // A frame program is a batch of one, so every register holds one value, and it keeps no state.
    let lowered = Program {
        batch: 1,
        steps,
        outputs: builder.outputs.into_iter().map(Outs::shared).collect(),
        lens: vec![1; builder.registers],
        sources: builder.sources,
        repeats: repeat,
        loops,
        textures,
        blocks,
        live,
        uniforms,
        state_keys: Vec::new(),
        state_kinds: Vec::new(),
        frame_outputs: 0,
    };
    Ok((lowered, Lowering { layout, marks }))
}

/// Where the value of `reference` is in `program`, if it's a value outside loops that the program computes.
pub fn locate_value(program: &Program, reference: &FrameRef) -> Option<Ref> {
    if !program.is_top_level(reference.step) {
        return None;
    }
    let reg = program.output_register(reference.step, &reference.output)?;
    Some(Ref {
        step: reference.step as u32,
        reg,
        component: match reference.component {
            None => None,
            Some(c) => Some(u8::try_from(c).ok()?),
        },
    })
}

/// The values of `program`'s sources in `env`, in the order of `program.sources`, for `Program::run`.
pub fn frame_source_values(program: &Program, env: &FrameEnv<'_>) -> Vec<Lanes> {
    let texture_size = |id: &str| -> Option<([u32; 2], Option<u32>)> {
        env.texture_size
            .and_then(|f| f(id))
            .map(|(size, levels)| ([size.width, size.height], levels))
    };
    let uniforms: Vec<(String, &[f64])> = env
        .uniforms
        .iter()
        .map(|(name, value)| (name.clone(), value.values.as_slice()))
        .collect();
    let view = frame_ir::Env {
        time: env.time,
        delta: env.delta,
        frame: env.frame,
        canvas: [env.canvas.width, env.canvas.height],
        pass_size: [env.pass_size.width, env.pass_size.height],
        iteration: env.iteration,
        texture_size: Some(&texture_size),
        blocks: env.blocks,
        live: env.live,
        uniforms: &uniforms,
    };
    program.source_values(&view)
}

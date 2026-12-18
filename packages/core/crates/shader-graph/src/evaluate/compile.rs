//! Compiles what a graph computes for one output into a [`Program`].
//!
//! Each node output, and each input's value as converted to the input's type,
//! is compiled once into a register. A node is compiled once the values it
//! reads are: an attempt that finds one missing compiles it first, on an
//! explicit stack, so a chain of links is never recursed along. An attempt
//! emits nothing until every value it reads is there.
//!
//! Steps go into blocks: the root, a repeat zone's body (run once per
//! iteration), or a case of a Match or Index Switch picked at runtime (run only
//! when picked). A value is reused in the block it was compiled in and the
//! blocks within it. A pure step goes to the outermost block its inputs allow,
//! so what a zone's body reads but doesn't change is computed once, though
//! never out of a case: a case's work is only done when picked. Steps reading
//! only constants are computed while compiling.
//!
//! What's computed and reported is what evaluating node by node would give:
//! each input converted from its link's source type, a group computing every
//! input it's given, a node that can't be evaluated reported only when reached.

use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::enums::{MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle};
use std::cell::RefCell;

use crate::graph::{GROUP_INPUT, GraphDocument, GraphModel, GraphNode, GraphProject, NODE_GROUP};
use crate::nodes::cpu::{Kernel, KernelIo, LANES, Lanes, stored_value};
use crate::nodes::resolve_descriptor;
use crate::nodes::{
    FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE, INDEX_SWITCH, INDEX_SWITCH_INDEX, INVOCATION,
    INVOCATION_LOCAL, INVOCATION_LOCAL_INDEX, INVOCATION_WORKGROUP, INVOCATION_WORKGROUP_SIZE,
    LOAD_TEXEL, READ_INDEX, SAMPLE_TEXTURE, SAMPLE_TEXTURE_LEVEL, SHARE_VALUE, SHARED_HANDLE,
    TEXTURE_SIZE, TEXTURE_SIZE_LEVEL, WORKGROUP_READ, WORKGROUP_SHARE, case_values,
    index_switch_case, match_case,
};
use crate::passes::{TextureResolution, TextureSource, loop_id};
use crate::types::{
    CpuCtx, CpuFn, CpuInputs, NodeDescriptor, ResolvedNodeTypes, TypeBindings, TypeResolver, Value,
    WgslType, make_type,
};
use crate::zones::{
    COMPUTE_INPUT, ITERATION_HANDLE, ITERATIONS_HANDLE, PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT,
    REPEAT_INPUT, REPEAT_OUTPUT, TEXEL_HANDLE, zone_items, zone_max_iterations,
};

use super::program::{
    Body, ChooseStep, GenericStep, INVOCATION_DOMAIN_SIZE as DOMAIN_REG,
    INVOCATION_LOCAL as LOCAL_REG, INVOCATION_LOCAL_INDEX as LOCAL_INDEX_REG, INVOCATION_TEXEL,
    INVOCATION_WORKGROUP as WORKGROUP_REG, INVOCATION_WORKGROUP_SIZE as WORKGROUP_SIZE_REG,
    KernelStep, LoadStep, LoopStep, Pick, Program, RESERVED_REGISTERS, SampleStep, SizeOutput,
    SizeStep, Step, UV, gamut_clip,
};
use super::{EvalError, Evaluator, Target};

/// What a register holds for a node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Port {
    /// An output.
    Out(String),
    /// What an input reads, as the input's type.
    In(String),
    /// One link of a variadic input, as the input's type.
    Operand(String, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    instance: u32,
    node: u32,
    port: Port,
}

#[derive(Clone, Debug)]
struct Task {
    block: u32,
    key: Key,
}

/// A compiled value.
#[derive(Clone, Copy, Debug)]
struct Val {
    reg: u32,
    /// Known while compiling: its register holds it from the start.
    konst: bool,
    /// The block whose steps compute it.
    home: u32,
    /// A type the value already is exactly (its width, and each component
    /// rounded or wrapped to its kind), so converting it to that type changes nothing.
    norm: Option<WgslType>,
}

/// A repeat zone whose body a block is.
struct Zone {
    instance: u32,
    start: u32,
    iteration: u32,
    /// Each item's register, and the type it always holds, if the zone's
    /// input and output read it as the same type.
    state: Vec<(String, u32, Option<WgslType>)>,
}

struct Block {
    parent: Option<u32>,
    depth: u32,
    /// A case, run only when picked: steps aren't moved out of it.
    lazy: bool,
    steps: Vec<Step>,
    memo: FxHashMap<Key, Val>,
    zone: Option<Zone>,
}

/// What an attempt to compile a value found missing.
type Need<T> = Result<T, Task>;

struct Compiler<'e, 'm> {
    ev: &'e Evaluator<'m>,
    blocks: Vec<Block>,
    init: Vec<Lanes>,
    /// Zone bodies, by the block running the zone, its instance and its Repeat Input.
    loops: FxHashMap<(u32, u32, u32), u32>,
    /// Case blocks, by the block picking, the instance, the node and the case.
    cases: FxHashMap<(u32, u32, u32, i64), u32>,
    /// Instances by id, the root's first.
    insts: Vec<Rc<Inst<'m>>>,
    /// Each group node's instance, by its instance's id and its index.
    children: FxHashMap<(u32, u32), Option<u32>>,
    /// The workgroup array each Workgroup Share writes, by its instance and node.
    arrays: FxHashMap<(u32, u32), u32>,
}

/// The program computing `target`.
pub(super) fn compile(ev: &Evaluator<'_>, target: &Target) -> Result<Program, EvalError> {
    let mut c = Compiler::new(ev);
    // What the groups along the path are given is computed, as the path is entered.
    let mut instance = c.insts[0].clone();
    for id in &target.path {
        let child = instance
            .doc
            .node_index(id)
            .and_then(|group| Some((group, c.child(&instance, group)?)));
        let Some((group, child)) = child else {
            return Err(EvalError(format!("no definition for \"{id}\"")));
        };
        for task in c.group_inputs(0, &instance, group) {
            c.resolve(task);
        }
        instance = child;
    }
    let Some(node) = instance.doc.node_index(&target.node) else {
        if target.input {
            return Err(EvalError(format!("no node \"{}\"", target.node)));
        }
        let failed = c.fail(0, format!("no node \"{}\"", target.node));
        return Ok(c.finish(failed, None));
    };
    let port = if target.input {
        Port::In(target.handle.clone())
    } else {
        Port::Out(target.handle.clone())
    };
    let result = c.resolve(Task {
        block: 0,
        key: Key {
            instance: instance.id,
            node: node as u32,
            port,
        },
    });
    let result_type = (!target.input)
        .then(|| raw_output_type(&instance, node, &target.handle).map(WgslType::value_type))
        .flatten();
    Ok(c.finish(result, result_type))
}

/// A document as computed for one group node (the root for the empty path):
/// what the interpreter's frames were, with the nodes' types and descriptors kept.
struct Inst<'m> {
    id: u32,
    path: Vec<String>,
    doc: &'m GraphDocument,
    bindings: TypeBindings,
    /// The instance computing the group node this one is computed for, and that node's index.
    parent: Option<(u32, u32)>,
    project: &'m GraphProject,
    resolver: &'m TypeResolver,
    types: RefCell<Vec<Option<Rc<ResolvedNodeTypes>>>>,
    descriptors: RefCell<Vec<Option<Arc<NodeDescriptor>>>>,
}

impl<'m> Inst<'m> {
    fn new(
        id: u32,
        path: Vec<String>,
        doc: &'m GraphDocument,
        bindings: TypeBindings,
        parent: Option<(u32, u32)>,
        model: &'m GraphModel,
    ) -> Self {
        let count = doc.nodes().len();
        Self {
            id,
            path,
            doc,
            bindings,
            parent,
            project: model.project(),
            resolver: model.resolver(),
            types: RefCell::new(vec![None; count]),
            descriptors: RefCell::new(vec![None; count]),
        }
    }

    fn types(&self, node: &GraphNode) -> Rc<ResolvedNodeTypes> {
        let Some(index) = self.doc.index_of(node) else {
            return self.resolver.resolve(self.project, node, &self.bindings);
        };
        if let Some(known) = &self.types.borrow()[index] {
            return known.clone();
        }
        let types = self.resolver.resolve(self.project, node, &self.bindings);
        self.types.borrow_mut()[index] = Some(types.clone());
        types
    }

    fn descriptor(&self, node: &GraphNode) -> Arc<NodeDescriptor> {
        let Some(index) = self.doc.index_of(node) else {
            return resolve_descriptor(node, self.project);
        };
        if let Some(known) = &self.descriptors.borrow()[index] {
            return known.clone();
        }
        let descriptor = resolve_descriptor(node, self.project);
        self.descriptors.borrow_mut()[index] = Some(descriptor.clone());
        descriptor
    }
}

fn raw_output_type(instance: &Inst<'_>, node: usize, handle: &str) -> Option<WgslType> {
    instance
        .types(&instance.doc.nodes()[node])
        .resolved_outputs
        .iter()
        .find(|o| o.id == handle)
        .map(|o| o.ty)
}

fn first(value: Lanes) -> f64 {
    value.as_slice().first().copied().unwrap_or(0.0)
}

/// The type of an input as a node's `cpu` reads it.
fn cpu_input_type(types: &ResolvedNodeTypes, id: &str) -> WgslType {
    types
        .input_types
        .get(id)
        .map_or(WgslType::F32, |t| t.value_type())
}

/// The type a kernel's outputs already are.
fn kernel_norm(kernel: &Kernel, output: WgslType, ins: &[Val]) -> Option<WgslType> {
    match kernel {
        Kernel::ComponentCount | Kernel::Reduce { .. } => None,
        Kernel::Separate => ins
            .first()
            .and_then(|v| v.norm)
            .map(|t| make_type(t.kind(), 1)),
        Kernel::Declare => {
            let kind = ins.first()?.norm?.kind();
            let scalars = ins.iter().all(|v| {
                v.norm
                    .is_some_and(|t| t.kind() == kind && t.components() == 1)
            });
            (scalars && ins.len() <= LANES).then(|| make_type(kind, ins.len()))
        }
        Kernel::Distance | Kernel::Length => Some(WgslType::F32),
        Kernel::Cross => Some(WgslType::Vec3f),
        Kernel::Reroute => ins.first().and_then(|v| v.norm),
        _ => Some(output),
    }
}

impl<'e, 'm> Compiler<'e, 'm> {
    fn new(ev: &'e Evaluator<'m>) -> Self {
        Self {
            ev,
            blocks: vec![Block {
                parent: None,
                depth: 0,
                lazy: false,
                steps: Vec::new(),
                memo: FxHashMap::default(),
                zone: None,
            }],
            // The pixel's UV, then a compute zone's invocation.
            init: vec![Lanes::default(); RESERVED_REGISTERS],
            loops: FxHashMap::default(),
            cases: FxHashMap::default(),
            insts: vec![Rc::new(Inst::new(
                0,
                Vec::new(),
                ev.model.root(),
                TypeBindings::new(),
                None,
                ev.model,
            ))],
            children: FxHashMap::default(),
            arrays: FxHashMap::default(),
        }
    }

    /// The instance computing the group node at `node` of `instance`'s
    /// document, bound as that node's types bind it.
    fn child(&mut self, instance: &Rc<Inst<'m>>, node: usize) -> Option<Rc<Inst<'m>>> {
        let key = (instance.id, node as u32);
        let id = match self.children.get(&key) {
            Some(known) => *known,
            None => {
                let group = &instance.doc.nodes()[node];
                let made = group
                    .definition_ref()
                    .and_then(|r| self.ev.model.project().document(r))
                    .map(|doc| {
                        let id = self.insts.len() as u32;
                        let mut path = instance.path.clone();
                        path.push(group.id.clone());
                        let bindings = instance.types(group).bindings.clone().unwrap_or_default();
                        let made = Inst::new(id, path, doc, bindings, Some(key), self.ev.model);
                        self.insts.push(Rc::new(made));
                        id
                    });
                self.children.insert(key, made);
                made
            }
        };
        id.map(|id| self.insts[id as usize].clone())
    }

    fn finish(mut self, result: Val, result_type: Option<WgslType>) -> Program {
        let mut steps = Vec::new();
        self.flatten(0, &mut steps);
        Program::new(steps, self.init, result.reg, result_type, self.arrays.len())
    }

    /// Moves a block's steps to the end of `out`, with the blocks of its loops
    /// and cases after their steps.
    fn flatten(&mut self, block: u32, out: &mut Vec<Step>) {
        let steps = std::mem::take(&mut self.blocks[block as usize].steps);
        for step in steps {
            let at = out.len();
            match step {
                Step::Loop(mut l) => {
                    let Body::Block(body) = l.body else {
                        out.push(Step::Loop(l));
                        continue;
                    };
                    // Held in place until its body is placed after it.
                    out.push(Step::Fail(String::new()));
                    let start = out.len() as u32;
                    self.flatten(body, out);
                    l.body = Body::Range(start, out.len() as u32);
                    out[at] = Step::Loop(l);
                }
                Step::Choose(mut c) => {
                    out.push(Step::Fail(String::new()));
                    for case in &mut c.cases {
                        if let Body::Block(body) = case.1 {
                            let start = out.len() as u32;
                            self.flatten(body, out);
                            case.1 = Body::Range(start, out.len() as u32);
                        }
                    }
                    c.end = out.len() as u32;
                    out[at] = Step::Choose(c);
                }
                other => out.push(other),
            }
        }
    }

    // Registers and blocks.

    /// A value a compute zone's invocation gives, held in its reserved register.
    fn invocation_reg(&self, reg: u32) -> Val {
        Val {
            reg,
            konst: false,
            home: 0,
            norm: None,
        }
    }

    fn reg(&mut self, value: Lanes) -> u32 {
        self.init.push(value);
        (self.init.len() - 1) as u32
    }

    fn konst(&mut self, value: Lanes, norm: Option<WgslType>) -> Val {
        Val {
            reg: self.reg(value),
            konst: true,
            home: 0,
            norm,
        }
    }

    fn konst_of(&mut self, value: &[f64], norm: Option<WgslType>) -> Val {
        self.konst(Lanes::of(value), norm)
    }

    fn block(&mut self, parent: u32, lazy: bool, zone: Option<Zone>) -> u32 {
        let depth = self.blocks[parent as usize].depth + 1;
        self.blocks.push(Block {
            parent: Some(parent),
            depth,
            lazy,
            steps: Vec::new(),
            memo: FxHashMap::default(),
            zone,
        });
        (self.blocks.len() - 1) as u32
    }

    /// `block` and the blocks around it, innermost first.
    fn chain(&self, block: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(block), |b| self.blocks[*b as usize].parent)
    }

    fn lookup(&self, block: u32, key: &Key) -> Option<Val> {
        self.chain(block)
            .find_map(|b| self.blocks[b as usize].memo.get(key).copied())
    }

    /// The outermost block a pure step reading `ins` may go to from `block`.
    fn target(&self, block: u32, ins: &[Val]) -> u32 {
        let mut target = self
            .chain(block)
            .find(|b| self.blocks[*b as usize].lazy)
            .unwrap_or(0);
        for v in ins {
            if self.blocks[v.home as usize].depth > self.blocks[target as usize].depth {
                target = v.home;
            }
        }
        target
    }

    /// Emits a pure step writing `dst`, from `ins`, where they allow.
    fn pure(
        &mut self,
        block: u32,
        ins: &[Val],
        step: Step,
        dst: u32,
        norm: Option<WgslType>,
    ) -> Val {
        let home = self.target(block, ins);
        self.blocks[home as usize].steps.push(step);
        Val {
            reg: dst,
            konst: false,
            home,
            norm,
        }
    }

    /// Emits a step that can report an error, in `block` itself.
    fn effect(&mut self, block: u32, step: Step, dst: u32, norm: Option<WgslType>) -> Val {
        self.blocks[block as usize].steps.push(step);
        Val {
            reg: dst,
            konst: false,
            home: block,
            norm,
        }
    }

    /// Zero, reporting `message` when `block` runs.
    fn fail(&mut self, block: u32, message: String) -> Val {
        let reg = self.reg(Lanes::scalar(0.0));
        self.effect(block, Step::Fail(message), reg, None)
    }

    fn convert(&mut self, block: u32, v: Val, from: WgslType, to: WgslType) -> Val {
        if from == to && v.norm == Some(to) {
            return v;
        }
        if v.konst {
            let value = self.init[v.reg as usize].convert(from.into(), to.into());
            return self.konst(value, Some(to));
        }
        let dst = self.reg(Lanes::default());
        self.pure(
            block,
            &[v],
            Step::Convert {
                src: v.reg,
                from,
                to,
                dst,
            },
            dst,
            Some(to),
        )
    }

    fn coerce(&mut self, block: u32, v: Val, ty: WgslType) -> Val {
        if v.norm == Some(ty) {
            return v;
        }
        if v.konst {
            let value = self.init[v.reg as usize].coerce(ty.into());
            return self.konst(value, Some(ty));
        }
        let dst = self.reg(Lanes::default());
        self.pure(
            block,
            &[v],
            Step::Coerce {
                src: v.reg,
                ty,
                dst,
            },
            dst,
            Some(ty),
        )
    }

    // The driver.

    fn need(&self, block: u32, instance: u32, node: usize, port: Port) -> Need<Val> {
        let key = Key {
            instance,
            node: node as u32,
            port,
        };
        self.lookup(block, &key).ok_or(Task { block, key })
    }

    fn need_in(&self, block: u32, instance: u32, node: usize, id: &str) -> Need<Val> {
        self.need(block, instance, node, Port::In(id.to_owned()))
    }

    /// Compiles a value and everything it reads.
    fn resolve(&mut self, root: Task) -> Val {
        if let Some(found) = self.lookup(root.block, &root.key) {
            return found;
        }
        let mut visiting: FxHashSet<Key> = FxHashSet::default();
        visiting.insert(root.key.clone());
        let mut stack = vec![root.clone()];
        while let Some(top) = stack.last().cloned() {
            if self.lookup(top.block, &top.key).is_some() {
                stack.pop();
                visiting.remove(&top.key);
                continue;
            }
            match self.attempt(&top) {
                Ok(value) => {
                    self.blocks[value.home as usize]
                        .memo
                        .insert(top.key.clone(), value);
                    stack.pop();
                    visiting.remove(&top.key);
                }
                Err(dep) => {
                    if visiting.contains(&dep.key) {
                        let id = self.node_id(&dep.key);
                        let failed = self.fail(dep.block, format!("\"{id}\" depends on itself"));
                        self.blocks[failed.home as usize]
                            .memo
                            .insert(dep.key, failed);
                    } else {
                        visiting.insert(dep.key.clone());
                        stack.push(dep);
                    }
                }
            }
        }
        self.lookup(root.block, &root.key)
            .unwrap_or_else(|| self.konst(Lanes::scalar(0.0), None))
    }

    fn node_id(&self, key: &Key) -> String {
        let instance = self.insts[key.instance as usize].clone();
        instance.doc.nodes()[key.node as usize].id.clone()
    }

    fn attempt(&mut self, task: &Task) -> Need<Val> {
        let instance = self.insts[task.key.instance as usize].clone();
        let node = task.key.node as usize;
        match &task.key.port {
            Port::In(id) => self.input(task.block, &instance, node, id),
            Port::Operand(id, index) => {
                let types = instance.types(&instance.doc.nodes()[node]);
                let ty = types.input_type(id).unwrap_or(WgslType::F32).value_type();
                let node_id = &instance.doc.nodes()[node].id;
                let edge = instance
                    .doc
                    .edges_into(node_id)
                    .filter(|e| e.target_handle == *id)
                    .nth(*index);
                match edge {
                    Some(e) => self.linked(task.block, &instance, &e.source, &e.source_handle, ty),
                    None => Ok(self.konst(Lanes::scalar(0.0), None)),
                }
            }
            Port::Out(handle) => self.output(task.block, &instance, node, handle),
        }
    }

    /// The tasks computing every value group node `group` of `instance` gives its group.
    fn group_inputs(&self, block: u32, instance: &Rc<Inst<'m>>, group: usize) -> Vec<Task> {
        let node = &instance.doc.nodes()[group];
        let descriptor = instance.descriptor(node);
        let types = instance.types(node);
        descriptor
            .inputs
            .iter()
            .filter(|i| {
                !types
                    .input_type(&i.id)
                    .unwrap_or(WgslType::F32)
                    .is_texture()
            })
            .map(|i| Task {
                block,
                key: Key {
                    instance: instance.id,
                    node: group as u32,
                    port: Port::In(i.id.clone()),
                },
            })
            .collect()
    }

    // Inputs.

    /// What a node's input reads, as its type: its link's value, or the stored one.
    fn input(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize, id: &str) -> Need<Val> {
        let graph_node = &instance.doc.nodes()[node];
        let types = instance.types(graph_node);
        let ty = types.input_type(id).unwrap_or(WgslType::F32).value_type();
        let edge = instance
            .doc
            .edges_into(&graph_node.id)
            .find(|e| e.target_handle == id);
        match edge {
            Some(e) => self.linked(block, instance, &e.source, &e.source_handle, ty),
            None => {
                let descriptor = instance.descriptor(graph_node);
                let stored = graph_node
                    .data
                    .values
                    .get(id)
                    .or_else(|| descriptor.default_value(id));
                Ok(self.konst_of(&stored_value(stored, ty), Some(ty)))
            }
        }
    }

    /// A link's value as `ty`, converted from the type its source output
    /// carries. A texture-typed source is its colour at the pixel.
    fn linked(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        source: &str,
        handle: &str,
        ty: WgslType,
    ) -> Need<Val> {
        let Some(from) = instance.doc.node_index(source) else {
            let failed = self.fail(block, format!("no node \"{source}\""));
            return Ok(self.coerce(block, failed, ty));
        };
        let raw = raw_output_type(instance, from, handle);
        if raw.is_some_and(WgslType::is_shared) {
            return self.need(block, instance.id, from, Port::Out(handle.to_owned()));
        }
        if raw.is_some_and(WgslType::is_texture) {
            let texture = Box::new(self.ev.sources.output(&instance.path, source, handle));
            let dst = self.reg(Lanes::default());
            return Ok(self.effect(
                block,
                Step::TextureColor { texture, ty, dst },
                dst,
                Some(ty),
            ));
        }
        let value = self.need(block, instance.id, from, Port::Out(handle.to_owned()))?;
        Ok(match raw {
            Some(raw) => self.convert(block, value, raw.value_type(), ty),
            None => self.coerce(block, value, ty),
        })
    }

    // Outputs.

    fn output(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Need<Val> {
        let graph_node = &instance.doc.nodes()[node];
        let id = graph_node.id.as_str();
        let options = self.ev.options;
        Ok(match graph_node.node_type.as_str() {
            GROUP_INPUT => return self.group_input(block, instance, handle),
            NODE_GROUP => return self.group(block, instance, node, handle),
            REPEAT_INPUT => self.repeat_input(block, instance, node, handle),
            REPEAT_OUTPUT => return self.repeat_output(block, instance, node, handle),
            PASS_REPEAT_INPUT | PASS_REPEAT_OUTPUT => {
                self.loop_value(block, instance, node, handle)
            }
            SAMPLE_TEXTURE => return self.sample(block, instance, node, handle),
            LOAD_TEXEL => return self.load_texel(block, instance, node),
            WORKGROUP_SHARE => return self.share(block, instance, node),
            WORKGROUP_READ => return self.read(block, instance, node),
            TEXTURE_SIZE => return self.texture_size(block, instance, node, handle),
            "resolution" => self.konst_of(&options.resolution, None),
            "uv" => Val {
                reg: UV,
                konst: false,
                home: 0,
                norm: None,
            },
            COMPUTE_INPUT => match handle {
                TEXEL_HANDLE => self.invocation_reg(INVOCATION_TEXEL),
                _ => Val {
                    reg: UV,
                    konst: false,
                    home: 0,
                    norm: None,
                },
            },
            INVOCATION => self.invocation_reg(match handle {
                INVOCATION_LOCAL => LOCAL_REG,
                INVOCATION_WORKGROUP => WORKGROUP_REG,
                INVOCATION_LOCAL_INDEX => LOCAL_INDEX_REG,
                INVOCATION_WORKGROUP_SIZE => WORKGROUP_SIZE_REG,
                _ => DOMAIN_REG,
            }),
            "time" => {
                let clock = options.clock;
                let value = if handle == "frame" {
                    clock.frame
                } else {
                    clock.time
                };
                self.konst(Lanes::scalar(value), None)
            }
            "delta" => self.konst(Lanes::scalar(options.clock.delta), None),
            "display-gamut-clip" => {
                let color = self.need_in(block, instance.id, node, "color")?;
                let space = match options.color_space {
                    crate::graph::ColorSpace::Srgb => graph_math::color::ColorSpace::Srgb,
                    crate::graph::ColorSpace::DisplayP3 => graph_math::color::ColorSpace::DisplayP3,
                };
                if color.konst {
                    let clipped = gamut_clip(self.init[color.reg as usize], space);
                    self.konst(clipped, None)
                } else {
                    let dst = self.reg(Lanes::default());
                    let step = Step::Gamut {
                        src: color.reg,
                        space,
                        dst,
                    };
                    self.pure(block, &[color], step, dst, None)
                }
            }
            MATCH => return self.match_node(block, instance, node),
            INDEX_SWITCH => return self.index_switch(block, instance, node),
            WIDTH_SWITCH => {
                let types = instance.types(graph_node);
                let width = cpu_input_type(&types, WIDTH_SWITCH_VALUE).components();
                return self.need_in(block, instance.id, node, &case_handle(width as i64));
            }
            FALLBACK => {
                let present = instance
                    .doc
                    .edges_into(id)
                    .any(|e| e.target_handle == FALLBACK_VALUE);
                let chosen = if present {
                    FALLBACK_VALUE
                } else {
                    FALLBACK_DEFAULT
                };
                let value = self.need_in(block, instance.id, node, chosen)?;
                let ty = instance.types(graph_node).output_type.value_type();
                self.coerce(block, value, ty)
            }
            _ => {
                let descriptor = instance.descriptor(graph_node);
                if let Some(kernel) = &descriptor.kernel {
                    let kernel = kernel(&graph_node.data);
                    return self.kernel(block, instance, node, handle, kernel);
                }
                match descriptor.cpu.clone() {
                    Some(cpu) => return self.generic(block, instance, node, handle, cpu),
                    None => self.fail(
                        block,
                        format!("can't evaluate a \"{}\" node", graph_node.node_type),
                    ),
                }
            }
        })
    }

    fn group_input(&mut self, block: u32, instance: &Rc<Inst<'m>>, handle: &str) -> Need<Val> {
        let missing = || format!("no value for group input \"{handle}\"");
        let Some((parent, group)) = instance.parent else {
            return Ok(self.fail(block, missing()));
        };
        let outer = self.insts[parent as usize].clone();
        let node = &outer.doc.nodes()[group as usize];
        let descriptor = outer.descriptor(node);
        let types = outer.types(node);
        let given = descriptor.inputs.iter().any(|i| {
            i.id == handle
                && !types
                    .input_type(&i.id)
                    .unwrap_or(WgslType::F32)
                    .is_texture()
        });
        if !given {
            return Ok(self.fail(block, missing()));
        }
        self.need_in(block, parent, group as usize, handle)
    }

    fn group(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Need<Val> {
        let id = &instance.doc.nodes()[node].id;
        let Some(child) = self.child(instance, node) else {
            return Ok(self.fail(block, format!("no definition for \"{id}\"")));
        };
        for task in self.group_inputs(block, instance, node) {
            if self.lookup(task.block, &task.key).is_none() {
                return Err(task);
            }
        }
        let Some(out) = child.doc.output_node_of(handle) else {
            return Ok(self.fail(block, "no group output".to_owned()));
        };
        let out = child.doc.index_of(out).unwrap_or(usize::MAX);
        self.need_in(block, child.id, out, handle)
    }

    fn repeat_input(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Val {
        let found = self.chain(block).find(|b| {
            self.blocks[*b as usize]
                .zone
                .as_ref()
                .is_some_and(|z| z.instance == instance.id && z.start == node as u32)
        });
        let Some(home) = found else {
            let id = &instance.doc.nodes()[node].id;
            return self.fail(
                block,
                format!("repeat input \"{id}\" read outside its zone"),
            );
        };
        let zone = self.blocks[home as usize].zone.as_ref();
        let reg = zone.and_then(|z| {
            if handle == ITERATION_HANDLE {
                Some((z.iteration, None))
            } else {
                z.state
                    .iter()
                    .find(|(id, ..)| id == handle)
                    .map(|(_, reg, norm)| (*reg, *norm))
            }
        });
        match reg {
            Some((reg, norm)) => Val {
                reg,
                konst: false,
                home,
                norm,
            },
            None => self.konst(Lanes::scalar(0.0), None),
        }
    }

    /// A repeat zone run to its end: its items' final values.
    fn repeat_output(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Need<Val> {
        let output = &instance.doc.nodes()[node];
        let start = instance.doc.nodes().iter().position(|n| {
            n.is(REPEAT_INPUT) && n.data.paired_output.as_deref() == Some(output.id.as_str())
        });
        let Some(start) = start else {
            return Ok(self.fail(block, format!("no Repeat Input for \"{}\"", output.id)));
        };
        let items = zone_items(Some(output));
        let iterations = self.need_in(block, instance.id, start, ITERATIONS_HANDLE)?;
        let mut initial = Vec::with_capacity(items.len());
        for item in &items {
            initial.push(self.need_in(block, instance.id, start, &item.id)?);
        }
        let body = match self.loops.get(&(block, instance.id, start as u32)) {
            Some(&body) => body,
            None => {
                let (start_types, output_types) = (
                    instance.types(&instance.doc.nodes()[start]),
                    instance.types(output),
                );
                let iteration = self.reg(Lanes::scalar(0.0));
                let state = items
                    .iter()
                    .map(|i| {
                        // Initial and next values are each read as their input's type.
                        let first = start_types.input_type(&i.id).map(WgslType::value_type);
                        let next = output_types.input_type(&i.id).map(WgslType::value_type);
                        let norm = first.filter(|t| Some(*t) == next);
                        (i.id.clone(), self.reg(Lanes::scalar(0.0)), norm)
                    })
                    .collect();
                let zone = Zone {
                    instance: instance.id,
                    start: start as u32,
                    iteration,
                    state,
                };
                let body = self.block(block, false, Some(zone));
                self.loops.insert((block, instance.id, start as u32), body);
                body
            }
        };
        let mut next = Vec::with_capacity(items.len());
        for item in &items {
            next.push(self.need_in(body, instance.id, node, &item.id)?);
        }
        let zone = self.blocks[body as usize].zone.as_ref();
        let (iteration, state) = zone.map_or((0, Vec::new()), |z| (z.iteration, z.state.clone()));
        let mut next_regs = Vec::with_capacity(next.len());
        for v in next {
            // A next value read straight from the state is copied first: the
            // items are updated one after the other.
            if state.iter().any(|(_, r, _)| *r == v.reg) {
                let dst = self.reg(Lanes::default());
                self.blocks[body as usize]
                    .steps
                    .push(Step::Copy { src: v.reg, dst });
                next_regs.push(dst);
            } else {
                next_regs.push(v.reg);
            }
        }
        let step = LoopStep {
            count: iterations.reg,
            max: zone_max_iterations(&instance.doc.nodes()[start]),
            iteration,
            init: state
                .iter()
                .zip(&initial)
                .map(|((_, s, _), v)| (*s, v.reg))
                .collect(),
            next: state
                .iter()
                .zip(next_regs)
                .map(|((_, s, _), r)| (*s, r))
                .collect(),
            body: Body::Block(body),
        };
        self.blocks[block as usize]
            .steps
            .push(Step::Loop(Box::new(step)));
        let values: Vec<(String, Val)> = state
            .into_iter()
            .map(|(id, reg, norm)| {
                let value = Val {
                    reg,
                    konst: false,
                    home: block,
                    norm,
                };
                (id, value)
            })
            .collect();
        Ok(self.outputs(instance, node, handle, values))
    }

    /// An item or the iteration of a Repeat Passes boundary.
    fn loop_value(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Val {
        let id = instance.doc.nodes()[node].id.clone();
        let zones = self.ev.sources.zones_of(instance.doc);
        let Some(zone) = zones.zone_of_boundary.get(&id).cloned() else {
            return self.fail(block, format!("\"{id}\" isn't in a paired zone"));
        };
        let dst = self.reg(Lanes::scalar(0.0));
        if handle == ITERATION_HANDLE {
            let step = Step::LoopIteration {
                loop_id: loop_id(&instance.path, &zone),
                zone,
                dst,
            };
            return self.effect(block, step, dst, None);
        }
        let TextureResolution::Source(TextureSource::Loop(read)) =
            self.ev.sources.output(&instance.path, &id, handle)
        else {
            return self.fail(block, format!("\"{handle}\" isn't an item of \"{zone}\""));
        };
        let Some(ty) = raw_output_type(instance, node, handle) else {
            return self.fail(block, format!("\"{handle}\" has no type"));
        };
        if ty.is_texture() {
            return self.fail(block, format!("\"{handle}\" is a texture"));
        }
        let step = Step::LoopItem {
            read: Box::new(read),
            ty: ty.value_type(),
            dst,
        };
        self.effect(block, step, dst, None)
    }

    fn texture_input(&self, instance: &Inst<'m>, node: usize) -> TextureResolution {
        let id = &instance.doc.nodes()[node].id;
        self.ev.sources.input(&instance.path, id, "texture")
    }

    fn sample(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Need<Val> {
        let id = &instance.doc.nodes()[node].id;
        let linked_uv = instance.doc.edges_into(id).any(|e| e.target_handle == "uv");
        let uv = if linked_uv {
            Some(self.need_in(block, instance.id, node, "uv")?.reg)
        } else {
            None
        };
        let interpolation = self.need_in(block, instance.id, node, "interpolation")?.reg;
        let extension = self.need_in(block, instance.id, node, "extension")?.reg;
        let level = self
            .need_in(block, instance.id, node, SAMPLE_TEXTURE_LEVEL)?
            .reg;
        let texture = self.texture_input(instance, node);
        let dst = self.reg(Lanes::default());
        let step = SampleStep {
            texture,
            uv,
            interpolation,
            extension,
            level,
            alpha: handle == "alpha",
            dst,
        };
        Ok(self.effect(block, Step::Sample(Box::new(step)), dst, None))
    }

    /// A Workgroup Share's write. Its output is the workgroup array it writes, read by a Workgroup Read.
    fn share(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let value = self.need_in(block, instance.id, node, SHARE_VALUE)?;
        let next = self.arrays.len() as u32;
        let array = *self
            .arrays
            .entry((instance.id, node as u32))
            .or_insert(next);
        let dst = self.reg(Lanes::default());
        Ok(self.effect(
            block,
            Step::Share {
                src: value.reg,
                array,
            },
            dst,
            None,
        ))
    }

    /// A Workgroup Read: the element of the array its Share writes, at `index`. The
    /// Share is compiled before the read, so the read's step follows the write's.
    fn read(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        self.need_in(block, instance.id, node, SHARED_HANDLE)?;
        let index = self.need_in(block, instance.id, node, READ_INDEX)?.reg;
        let id = instance.doc.nodes()[node].id.as_str();
        let share = instance
            .doc
            .edges_into(id)
            .find(|e| e.target_handle == SHARED_HANDLE)
            .and_then(|e| instance.doc.node_index(&e.source))
            .and_then(|s| self.arrays.get(&(instance.id, s as u32)).copied());
        let Some(array) = share else {
            return Ok(self.fail(
                block,
                "a Workgroup Read reads no Workgroup Share".to_owned(),
            ));
        };
        let dst = self.reg(Lanes::default());
        Ok(self.effect(block, Step::Read { array, index, dst }, dst, None))
    }

    fn load_texel(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let level = self.need_in(block, instance.id, node, "level")?.reg;
        let texel = self.need_in(block, instance.id, node, "texel")?.reg;
        let ty = instance
            .types(&instance.doc.nodes()[node])
            .output_type
            .value_type();
        let texture = self.texture_input(instance, node);
        let dst = self.reg(Lanes::default());
        let step = LoadStep {
            texture,
            level,
            texel,
            ty,
            dst,
        };
        Ok(self.effect(block, Step::Load(Box::new(step)), dst, Some(ty)))
    }

    fn texture_size(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
    ) -> Need<Val> {
        let output = match handle {
            "levels" => SizeOutput::Levels,
            "texel" => SizeOutput::Texel,
            _ => SizeOutput::Size,
        };
        let level = if output == SizeOutput::Levels {
            UV
        } else {
            self.need_in(block, instance.id, node, TEXTURE_SIZE_LEVEL)?
                .reg
        };
        let texture = self.texture_input(instance, node);
        let dst = self.reg(Lanes::default());
        let step = SizeStep {
            texture,
            level,
            output,
            dst,
        };
        Ok(self.effect(block, Step::Size(Box::new(step)), dst, None))
    }

    fn match_node(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let selector = self.need_in(block, instance.id, node, MATCH_SELECTOR)?;
        let cases = case_values(&instance.types(&instance.doc.nodes()[node]).resolved_inputs);
        if selector.konst {
            let picked = match_case(
                cases.iter().copied(),
                first(self.init[selector.reg as usize]),
            );
            return self.need_in(block, instance.id, node, &case_handle(picked));
        }
        let candidates = if cases.is_empty() {
            vec![0]
        } else {
            cases.clone()
        };
        self.choose(
            block,
            instance,
            node,
            selector,
            Pick::Match(cases),
            &candidates,
        )
    }

    fn index_switch(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let index = self.need_in(block, instance.id, node, INDEX_SWITCH_INDEX)?;
        let count = case_values(&instance.types(&instance.doc.nodes()[node]).resolved_inputs).len();
        if index.konst {
            let picked = index_switch_case(count, first(self.init[index.reg as usize]));
            return self.need_in(block, instance.id, node, &case_handle(picked));
        }
        let candidates: Vec<i64> = (0..count.max(1) as i64).collect();
        self.choose(
            block,
            instance,
            node,
            index,
            Pick::Index(count),
            &candidates,
        )
    }

    /// A case picked at runtime by `selector`, each case computed in a block of its own.
    fn choose(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        selector: Val,
        pick: Pick,
        candidates: &[i64],
    ) -> Need<Val> {
        let mut cases = Vec::with_capacity(candidates.len());
        let mut norms = Vec::with_capacity(candidates.len());
        for &value in candidates {
            let key = (block, instance.id, node as u32, value);
            let case = match self.cases.get(&key) {
                Some(&case) => case,
                None => {
                    let case = self.block(block, true, None);
                    self.cases.insert(key, case);
                    case
                }
            };
            let result = self.need_in(case, instance.id, node, &case_handle(value))?;
            norms.push(result.norm);
            cases.push((value, Body::Block(case), result.reg));
        }
        let norm = norms
            .first()
            .copied()
            .flatten()
            .filter(|n| norms.iter().all(|m| *m == Some(*n)));
        let dst = self.reg(Lanes::scalar(0.0));
        let step = ChooseStep {
            selector: selector.reg,
            pick,
            cases,
            dst,
            end: 0,
        };
        Ok(self.effect(block, Step::Choose(Box::new(step)), dst, norm))
    }

    /// The registers of a node's outputs, with each one's value memoised, and
    /// the value of `handle` among them (zero when it isn't one).
    fn outputs(
        &mut self,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
        outputs: impl IntoIterator<Item = (String, Val)>,
    ) -> Val {
        let mut found = None;
        for (id, value) in outputs {
            if id == handle {
                found = Some(value);
            }
            let key = Key {
                instance: instance.id,
                node: node as u32,
                port: Port::Out(id),
            };
            self.blocks[value.home as usize].memo.insert(key, value);
        }
        found.unwrap_or_else(|| self.konst(Lanes::scalar(0.0), None))
    }

    fn operands(
        &self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        id: &str,
    ) -> Need<Vec<Val>> {
        let node_id = &instance.doc.nodes()[node].id;
        let count = instance
            .doc
            .edges_into(node_id)
            .filter(|e| e.target_handle == id)
            .count();
        (0..count)
            .map(|i| self.need(block, instance.id, node, Port::Operand(id.to_owned(), i)))
            .collect()
    }

    fn kernel(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
        kernel: Kernel,
    ) -> Need<Val> {
        let graph_node = &instance.doc.nodes()[node];
        let types = instance.types(graph_node);
        let mut ins = Vec::new();
        for id in kernel.inputs(&types.resolved_inputs) {
            if kernel.is_variadic() {
                ins.extend(self.operands(block, instance, node, &id)?);
            } else {
                ins.push(self.need_in(block, instance.id, node, &id)?);
            }
        }
        if matches!(kernel, Kernel::Reroute) {
            // Its output is its input as it reads it: the same register.
            let value = ins
                .first()
                .copied()
                .unwrap_or_else(|| self.konst(Lanes::default(), None));
            return Ok(self.outputs(instance, node, handle, [("out".to_owned(), value)]));
        }
        let output = types.output_type.value_type();
        let input = kernel
            .type_input()
            .map_or(WgslType::F32, |id| cpu_input_type(&types, id));
        let norm = kernel_norm(&kernel, output, &ins);
        let names = kernel.outputs();
        let regs: Vec<u32> = ins.iter().map(|v| v.reg).collect();
        let values: Vec<(String, Val)> = if ins.iter().all(|v| v.konst) {
            let mut out = [Lanes::default(); LANES];
            kernel.apply(&self.init, &regs, output.into(), input.into(), &mut out);
            names
                .iter()
                .zip(out)
                .map(|(id, value)| ((*id).to_owned(), self.konst(value, norm)))
                .collect()
        } else {
            let outs: Vec<u32> = names.iter().map(|_| self.reg(Lanes::default())).collect();
            let step = Step::Kernel(Box::new(KernelStep {
                kernel,
                ins: regs.into(),
                outs: outs.clone().into(),
                output,
                input,
            }));
            let home = self.target(block, &ins);
            self.blocks[home as usize].steps.push(step);
            names
                .iter()
                .zip(outs)
                .map(|(id, reg)| {
                    let value = Val {
                        reg,
                        konst: false,
                        home,
                        norm,
                    };
                    ((*id).to_owned(), value)
                })
                .collect()
        };
        Ok(self.outputs(instance, node, handle, values))
    }

    /// A node computed by its `cpu` function. It's run once while compiling,
    /// on the values known then, to find the inputs it reads: if they're all
    /// constants, that run gives its outputs.
    fn generic(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        handle: &str,
        cpu: CpuFn,
    ) -> Need<Val> {
        let graph_node = &instance.doc.nodes()[node];
        let types = instance.types(graph_node);
        let mut inputs = Vec::new();
        let mut operands = Vec::new();
        for input in &types.resolved_inputs {
            if input.variadic {
                operands.push((
                    input.id.clone(),
                    self.operands(block, instance, node, &input.id)?,
                ));
            } else {
                inputs.push((
                    input.id.clone(),
                    self.need_in(block, instance.id, node, &input.id)?,
                ));
            }
        }
        let descriptor = instance.descriptor(graph_node);
        let mut step = GenericStep {
            cpu,
            data: graph_node.data.clone(),
            input_types: types
                .input_types
                .iter()
                .map(|(id, t)| (id.clone(), t.value_type()))
                .collect(),
            output_types: types
                .resolved_outputs
                .iter()
                .map(|o| (o.id.clone(), o.ty.value_type()))
                .collect(),
            output_type: types.output_type.value_type(),
            resolved_inputs: types.resolved_inputs.clone(),
            params: descriptor
                .params
                .iter()
                .map(|p| (p.key.clone(), p.value.clone()))
                .collect(),
            inputs: Vec::new(),
            operands: Vec::new(),
            present: instance
                .doc
                .edges_into(&graph_node.id)
                .map(|e| e.target_handle.clone())
                .collect(),
            outs: Vec::new(),
        };
        let mut tried = try_cpu(&step, &self.init, &inputs, &operands);
        let unresolved: Vec<String> = tried
            .inputs
            .iter()
            .filter(|id| !inputs.iter().any(|(i, _)| i == *id))
            .cloned()
            .collect();
        if !unresolved.is_empty() {
            for id in unresolved {
                let value = self.need_in(block, instance.id, node, &id)?;
                inputs.push((id, value));
            }
            tried = try_cpu(&step, &self.init, &inputs, &operands);
        }
        let mut ins = Vec::new();
        for (id, value) in inputs
            .into_iter()
            .filter(|(id, _)| tried.inputs.contains(id))
        {
            step.inputs.push((id, value.reg));
            ins.push(value);
        }
        for (id, values) in operands
            .into_iter()
            .filter(|(id, _)| tried.operands.contains(id))
        {
            step.operands
                .push((id, values.iter().map(|v| v.reg).collect()));
            ins.extend(values);
        }
        let mut names: Vec<String> = types
            .resolved_outputs
            .iter()
            .map(|o| o.id.clone())
            .collect();
        if !names.iter().any(|n| n == handle) {
            names.push(handle.to_owned());
        }
        let values: Vec<(String, Val)> = if tried.constant {
            names
                .into_iter()
                .map(|id| {
                    let value = tried
                        .outputs
                        .get(&id)
                        .map_or_else(|| Lanes::scalar(0.0), |v| Lanes::of(v));
                    let value = self.konst(value, None);
                    (id, value)
                })
                .collect()
        } else {
            step.outs = names
                .iter()
                .map(|id| (id.clone(), self.reg(Lanes::default())))
                .collect();
            let outs = step.outs.clone();
            let home = self.target(block, &ins);
            self.blocks[home as usize]
                .steps
                .push(Step::Generic(Box::new(step)));
            outs.into_iter()
                .map(|(id, reg)| {
                    let value = Val {
                        reg,
                        konst: false,
                        home,
                        norm: None,
                    };
                    (id, value)
                })
                .collect()
        };
        Ok(self.outputs(instance, node, handle, values))
    }
}

/// What running a node's `cpu` while compiling found.
struct Tried {
    /// The inputs and variadic inputs it read.
    inputs: Vec<String>,
    operands: Vec<String>,
    /// Whether all it read was constant, so `outputs` are its outputs.
    constant: bool,
    outputs: std::collections::BTreeMap<String, Value>,
}

/// Runs a node's `cpu` on its inputs' values where they're constants, and on
/// zeros where they aren't.
fn try_cpu(
    step: &GenericStep,
    init: &[Lanes],
    inputs: &[(String, Val)],
    operands: &[(String, Vec<Val>)],
) -> Tried {
    struct Recorder<'a> {
        step: &'a GenericStep,
        init: &'a [Lanes],
        inputs: &'a [(String, Val)],
        operands: &'a [(String, Vec<Val>)],
        read: std::cell::RefCell<(Vec<String>, Vec<String>)>,
        constant: std::cell::Cell<bool>,
    }
    impl Recorder<'_> {
        fn value(&self, value: Option<&Val>, id: &str) -> Value {
            match value.filter(|v| v.konst) {
                Some(v) => self.init[v.reg as usize].to_vec(),
                None => {
                    self.constant.set(false);
                    vec![0.0; self.step.input_types.get(id).map_or(1, |t| t.components())]
                }
            }
        }
    }
    impl CpuInputs for Recorder<'_> {
        fn input(&self, id: &str) -> Value {
            let mut read = self.read.borrow_mut();
            if !read.0.iter().any(|i| i == id) {
                read.0.push(id.to_owned());
            }
            let found = self.inputs.iter().find(|(i, _)| i == id).map(|(_, v)| v);
            self.value(found, id)
        }

        fn operands(&self, id: &str) -> Vec<Value> {
            let mut read = self.read.borrow_mut();
            if !read.1.iter().any(|i| i == id) {
                read.1.push(id.to_owned());
            }
            let found = self.operands.iter().find(|(i, _)| i == id);
            found.map_or_else(Vec::new, |(_, values)| {
                values.iter().map(|v| self.value(Some(v), id)).collect()
            })
        }

        fn is_present(&self, id: &str) -> bool {
            self.step.present.iter().any(|p| p == id)
        }
    }
    let recorder = Recorder {
        step,
        init,
        inputs,
        operands,
        read: Default::default(),
        constant: std::cell::Cell::new(true),
    };
    let outputs = (step.cpu)(&CpuCtx {
        inputs: &recorder,
        input_types: &step.input_types,
        output_types: &step.output_types,
        output_type: step.output_type,
        resolved_inputs: &step.resolved_inputs,
        data: &step.data,
        params: &step.params,
    });
    let (inputs, operands) = recorder.read.into_inner();
    Tried {
        inputs,
        operands,
        constant: recorder.constant.get(),
        outputs,
    }
}

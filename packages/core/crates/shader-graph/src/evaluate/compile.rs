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

use frame_ir::pixel::{PixelKind, PixelProgram, PixelStep};
use frame_ir::{FrameKind, In, Operand, Pick, PickCase, PickMode, Repeat, RepeatItem};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::enums::{MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle};
use std::cell::RefCell;

use crate::given::{Place, given_inputs, is_given};
use crate::graph::{
    GROUP_INPUT, GraphDocument, GraphEdge, GraphModel, GraphNode, GraphProject, NODE_GROUP,
};
use crate::nodes::cpu::{Kernel, KernelIo, LANES, Lanes, stored_value};
use crate::nodes::resolve_descriptor;
use crate::nodes::{
    BUFFER_INDEX, BUFFER_INPUT, BUFFER_LENGTH, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE,
    INDEX_SWITCH, INDEX_SWITCH_INDEX, INVOCATION, INVOCATION_LOCAL, INVOCATION_LOCAL_INDEX,
    INVOCATION_WORKGROUP, INVOCATION_WORKGROUP_SIZE, LOAD_TEXEL, READ_BUFFER, READ_INDEX,
    SAMPLE_TEXTURE, SAMPLE_TEXTURE_LEVEL, SAMPLE_TEXTURE_UV, SHARE_VALUE, SHARED_HANDLE,
    TEXTURE_SIZE, TEXTURE_SIZE_LEVEL, WORKGROUP_READ, WORKGROUP_SHARE, case_values,
    index_switch_case, match_case,
};
use crate::passes::{BufferSource, TextureResolution, TextureSource, loop_id};
use crate::types::{
    CpuCtx, CpuFn, CpuInputs, NodeDescriptor, ResolvedNodeTypes, TypeBindings, TypeResolver, Value,
    WgslType, make_type,
};
use crate::zones::{
    COMPUTE_INPUT, ITERATION_HANDLE, ITERATIONS_HANDLE, PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT,
    REPEAT_INPUT, REPEAT_OUTPUT, TEXEL_HANDLE, zone_items, zone_max_iterations,
};

use super::program::{
    GenericStep, HostStep, INVOCATION_DOMAIN_SIZE as DOMAIN_REG, INVOCATION_LOCAL as LOCAL_REG,
    INVOCATION_LOCAL_INDEX as LOCAL_INDEX_REG, INVOCATION_TEXEL,
    INVOCATION_WORKGROUP as WORKGROUP_REG, INVOCATION_WORKGROUP_SIZE as WORKGROUP_SIZE_REG,
    Program, RESERVED_REGISTERS, SizeOutput, UV, gamut_clip,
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
    /// Where it's read from: a constant is known while compiling.
    from: Operand,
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
    /// Its index among the program's repeats.
    repeat: u32,
    /// Each item's register, and the type it always holds, if the zone's
    /// input and output read it as the same type.
    state: Vec<(String, u32, Option<WgslType>)>,
}

/// A step in a block, with the blocks it runs.
enum Placed {
    Step(PixelKind),
    /// A repeat and its body's block.
    Repeat(Repeat, u32),
    /// A pick and its cases' blocks.
    Pick(Pick, Vec<u32>),
}

struct Block {
    parent: Option<u32>,
    depth: u32,
    /// A case, run only when picked: steps aren't moved out of it.
    lazy: bool,
    steps: Vec<Placed>,
    memo: FxHashMap<Key, Val>,
    zone: Option<Zone>,
}

/// What an attempt to compile a value found missing.
type Need<T> = Result<T, Task>;

struct Compiler<'e, 'm> {
    ev: &'e Evaluator<'m>,
    blocks: Vec<Block>,
    hosts: Vec<HostStep>,
    /// The registers and repeats allotted so far.
    registers: u32,
    repeats: u32,
    /// Zone bodies, by the block running the zone, its instance and its Repeat Input.
    loops: FxHashMap<(u32, u32, u32), u32>,
    /// Case blocks, by the block picking, the instance, the node and the case.
    cases: FxHashMap<(u32, u32, u32, i64), u32>,
    /// Instances by id, the root's first.
    insts: Vec<Rc<Inst<'m>>>,
    /// Each group node's instance, by its instance's id and its index.
    children: FxHashMap<(u32, u32), Option<u32>>,
    /// The register each Workgroup Share writes, by its instance and node.
    shares: FxHashMap<(u32, u32), u32>,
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

/// An instance, followed out through the group nodes it is computed for.
#[derive(Clone)]
struct InstPlace<'a, 'm> {
    insts: &'a [Rc<Inst<'m>>],
    instance: Rc<Inst<'m>>,
}

impl Place for InstPlace<'_, '_> {
    fn node(&self, id: &str) -> Option<&GraphNode> {
        self.instance.doc.node(id)
    }

    fn link_into<'a>(&'a self, node: &'a str, input: &str) -> Option<&'a GraphEdge> {
        self.instance
            .doc
            .edges_into(node)
            .find(|e| e.target_handle == input)
    }

    fn falls_back(&self, node: &str, input: &str) -> bool {
        self.instance.doc.node(node).is_some_and(|n| {
            self.instance
                .descriptor(n)
                .input(input)
                .is_some_and(|i| i.fallback)
        })
    }

    fn linked_inputs(&self, node: &str) -> Vec<String> {
        self.instance
            .doc
            .edges_into(node)
            .map(|e| e.target_handle.clone())
            .collect()
    }

    fn outward(&self) -> Option<(Self, String)> {
        let (parent, group) = self.instance.parent?;
        let outer = self.insts[parent as usize].clone();
        let id = outer.doc.nodes().get(group as usize)?.id.clone();
        Some((
            Self {
                insts: self.insts,
                instance: outer,
            },
            id,
        ))
    }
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

const fn register(reg: u32) -> Operand {
    Operand::Reg {
        reg,
        component: None,
    }
}

impl Val {
    fn constant(&self) -> Option<Lanes> {
        match self.from {
            Operand::Const(value) => Some(value),
            _ => None,
        }
    }

    /// The operand reading it as it is.
    fn raw(&self) -> In {
        In::f32(self.from)
    }

    /// The operand reading it as the `ty` it has.
    fn typed(&self, ty: WgslType) -> In {
        In {
            from: self.from,
            ty: ty.into(),
        }
    }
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
            hosts: Vec::new(),
            registers: RESERVED_REGISTERS,
            repeats: 0,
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
            shares: FxHashMap::default(),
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
        let steps = self.tree(0);
        Program {
            pixels: PixelProgram::new(steps, RESERVED_REGISTERS, self.repeats),
            hosts: self.hosts,
            result: result.raw(),
            result_type,
            workgroup: !self.shares.is_empty(),
            pool: RefCell::default(),
        }
    }

    /// A block's steps, each with the steps of the blocks it runs.
    fn tree(&mut self, block: u32) -> Vec<PixelStep> {
        let steps = std::mem::take(&mut self.blocks[block as usize].steps);
        steps
            .into_iter()
            .map(|step| match step {
                Placed::Step(kind) => PixelStep::Step(kind),
                Placed::Repeat(repeat, body) => PixelStep::Repeat(repeat, self.tree(body)),
                Placed::Pick(pick, cases) => {
                    let cases = cases.into_iter().map(|case| self.tree(case)).collect();
                    PixelStep::Pick(pick, cases)
                }
            })
            .collect()
    }

    // Registers and blocks.

    /// A value the run gives each element, in its reserved register.
    fn given(&self, reg: u32) -> Val {
        Val {
            from: register(reg),
            home: 0,
            norm: None,
        }
    }

    fn reg(&mut self) -> u32 {
        self.registers += 1;
        self.registers - 1
    }

    fn konst(&self, value: Lanes, norm: Option<WgslType>) -> Val {
        Val {
            from: Operand::Const(value),
            home: 0,
            norm,
        }
    }

    fn konst_of(&self, value: &[f64], norm: Option<WgslType>) -> Val {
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

    fn place(&mut self, block: u32, step: Placed) {
        self.blocks[block as usize].steps.push(step);
    }

    /// Emits a pure frame step writing `dst`, from `ins`, where they allow.
    fn pure(
        &mut self,
        block: u32,
        ins: &[Val],
        step: FrameKind,
        dst: u32,
        norm: Option<WgslType>,
    ) -> Val {
        let home = self.target(block, ins);
        self.place(home, Placed::Step(PixelKind::Frame(step)));
        Val {
            from: register(dst),
            home,
            norm,
        }
    }

    /// Emits a host step in `block` itself, its outputs in the registers returned.
    fn host(&mut self, block: u32, step: HostStep, args: Vec<In>, outs: usize) -> Vec<u32> {
        let id = self.hosts.len() as u32;
        self.hosts.push(step);
        let outs: Vec<u32> = (0..outs).map(|_| self.reg()).collect();
        let step = PixelKind::Host {
            id,
            args,
            outs: outs.clone(),
        };
        self.place(block, Placed::Step(step));
        outs
    }

    /// Emits a host step that can report an error, in `block` itself.
    fn effect(&mut self, block: u32, step: HostStep, args: Vec<In>, norm: Option<WgslType>) -> Val {
        let outs = self.host(block, step, args, 1);
        Val {
            from: register(outs[0]),
            home: block,
            norm,
        }
    }

    /// Zero, reporting `message` when `block` runs.
    fn fail(&mut self, block: u32, message: String) -> Val {
        self.effect(block, HostStep::Fail(message), Vec::new(), None)
    }

    fn convert(&mut self, block: u32, v: Val, from: WgslType, to: WgslType) -> Val {
        if from == to && v.norm == Some(to) {
            return v;
        }
        if let Some(value) = v.constant() {
            return self.konst(value.convert(from.into(), to.into()), Some(to));
        }
        let out = self.reg();
        let step = FrameKind::Read {
            input: v.typed(from),
            ty: Some(to.into()),
            out,
        };
        self.pure(block, &[v], step, out, Some(to))
    }

    fn coerce(&mut self, block: u32, v: Val, ty: WgslType) -> Val {
        if v.norm == Some(ty) {
            return v;
        }
        if let Some(value) = v.constant() {
            return self.konst(value.coerce(ty.into()), Some(ty));
        }
        let home = self.target(block, &[v]);
        self.effect(home, HostStep::Coerce(ty), vec![v.raw()], Some(ty))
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
                    .is_resource()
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
            let texture = self.ev.sources.output(&instance.path, source, handle);
            let step = HostStep::TextureColor { texture, ty };
            let uv = self.given(UV).raw();
            return Ok(self.effect(block, step, vec![uv], Some(ty)));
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
            READ_BUFFER => return self.read_buffer(block, instance, node),
            BUFFER_LENGTH => return Ok(self.buffer_length(block, instance, node)),
            "resolution" => self.konst_of(&options.resolution, None),
            "uv" => self.given(UV),
            COMPUTE_INPUT => match handle {
                TEXEL_HANDLE => self.given(INVOCATION_TEXEL),
                _ => self.given(UV),
            },
            INVOCATION => self.given(match handle {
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
                match color.constant() {
                    Some(value) => self.konst(gamut_clip(value, space), None),
                    None => {
                        let home = self.target(block, &[color]);
                        self.effect(home, HostStep::Gamut(space), vec![color.raw()], None)
                    }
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
                let present = self.is_given(instance, id, FALLBACK_VALUE);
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

    /// `instance` as a place `given` asks about.
    fn place_of(&self, instance: &Rc<Inst<'m>>) -> InstPlace<'_, 'm> {
        InstPlace {
            insts: &self.insts,
            instance: instance.clone(),
        }
    }

    /// Whether an input is given a value, as `given` has it.
    fn is_given(&self, instance: &Rc<Inst<'m>>, node: &str, input: &str) -> bool {
        is_given(self.place_of(instance), node, input)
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
                    .is_resource()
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
        let from = zone.and_then(|z| {
            if handle == ITERATION_HANDLE {
                Some((Operand::LoopIteration(z.repeat), None))
            } else {
                z.state
                    .iter()
                    .find(|(id, ..)| id == handle)
                    .map(|(_, reg, norm)| (register(*reg), *norm))
            }
        });
        match from {
            Some((from, norm)) => Val { from, home, norm },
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
        let (start_types, output_types) = (
            instance.types(&instance.doc.nodes()[start]),
            instance.types(output),
        );
        // Initial and next values are each read as their input's type.
        let read_as =
            |types: &ResolvedNodeTypes, id: &str| types.input_type(id).map(WgslType::value_type);
        let body = match self.loops.get(&(block, instance.id, start as u32)) {
            Some(&body) => body,
            None => {
                let state = items
                    .iter()
                    .map(|i| {
                        let next = read_as(&output_types, &i.id);
                        let norm = read_as(&start_types, &i.id).filter(|t| Some(*t) == next);
                        (i.id.clone(), self.reg(), norm)
                    })
                    .collect();
                let zone = Zone {
                    instance: instance.id,
                    start: start as u32,
                    repeat: self.repeats,
                    state,
                };
                self.repeats += 1;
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
        let (index, state) = zone.map_or((0, Vec::new()), |z| (z.repeat, z.state.clone()));
        let typed = |value: Val, types: &ResolvedNodeTypes, id: &str| {
            value.typed(read_as(types, id).unwrap_or(WgslType::F32))
        };
        let repeat = Repeat {
            index,
            iterations: typed(iterations, &start_types, ITERATIONS_HANDLE),
            max: zone_max_iterations(&instance.doc.nodes()[start]),
            items: state
                .iter()
                .zip(initial.into_iter().zip(next))
                .map(|((id, reg, _), (initial, next))| {
                    let initial = typed(initial, &start_types, id);
                    RepeatItem {
                        initial,
                        next: typed(next, &output_types, id),
                        ty: initial.ty,
                        reg: *reg,
                    }
                })
                .collect(),
        };
        self.place(block, Placed::Repeat(repeat, body));
        let values: Vec<(String, Val)> = state
            .into_iter()
            .map(|(id, reg, norm)| {
                let value = Val {
                    from: register(reg),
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
        if handle == ITERATION_HANDLE {
            let step = HostStep::LoopIteration {
                loop_id: loop_id(&instance.path, &zone),
                zone,
            };
            return self.effect(block, step, Vec::new(), None);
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
        let step = HostStep::LoopItem {
            read,
            ty: ty.value_type(),
        };
        let uv = self.given(UV).raw();
        self.effect(block, step, vec![uv], None)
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
        let sample = &instance.doc.nodes()[node];
        let given_uv = self.is_given(instance, &sample.id, SAMPLE_TEXTURE_UV);
        let uv = if given_uv {
            self.need_in(block, instance.id, node, "uv")?
        } else {
            self.given(UV)
        };
        let args = vec![
            uv.raw(),
            self.need_in(block, instance.id, node, "interpolation")?
                .raw(),
            self.need_in(block, instance.id, node, "extension")?.raw(),
            self.need_in(block, instance.id, node, SAMPLE_TEXTURE_LEVEL)?
                .raw(),
        ];
        let step = HostStep::Sample {
            texture: self.texture_input(instance, node),
            alpha: handle == "alpha",
        };
        Ok(self.effect(block, step, args, None))
    }

    /// A Workgroup Share: each invocation's value, kept for a Workgroup Read.
    fn share(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        // Every invocation shares, so the share and its value go outside any case that
        // only some invocations run.
        let home = self
            .chain(block)
            .find(|b| !self.blocks[*b as usize].lazy)
            .unwrap_or(0);
        let value = self.need_in(home, instance.id, node, SHARE_VALUE)?;
        let known = self.shares.get(&(instance.id, node as u32)).copied();
        let out = known.unwrap_or_else(|| self.reg());
        self.shares.insert((instance.id, node as u32), out);
        let step = PixelKind::Share {
            input: value.raw(),
            out,
        };
        self.place(home, Placed::Step(step));
        Ok(Val {
            from: register(out),
            home,
            norm: None,
        })
    }

    /// A Workgroup Read: what the invocation at `index` shared. The Share is
    /// compiled before the read, so the read's step follows it.
    fn read(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        self.need_in(block, instance.id, node, SHARED_HANDLE)?;
        let index = self.need_in(block, instance.id, node, READ_INDEX)?;
        let id = instance.doc.nodes()[node].id.as_str();
        let share = instance
            .doc
            .edges_into(id)
            .find(|e| e.target_handle == SHARED_HANDLE)
            .and_then(|e| instance.doc.node_index(&e.source))
            .and_then(|s| self.shares.get(&(instance.id, s as u32)).copied());
        let Some(shared) = share else {
            return Ok(self.fail(
                block,
                "a Workgroup Read reads no Workgroup Share".to_owned(),
            ));
        };
        let out = self.reg();
        let step = PixelKind::Gather {
            shared,
            index: index.raw(),
            out,
        };
        self.place(block, Placed::Step(step));
        Ok(Val {
            from: register(out),
            home: block,
            norm: None,
        })
    }

    fn buffer_input(&self, instance: &Inst<'m>, node: usize) -> Option<BufferSource> {
        let id = &instance.doc.nodes()[node].id;
        self.ev
            .sources
            .buffer_input(&instance.path, id, BUFFER_INPUT)
    }

    fn read_buffer(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let ty = instance
            .types(&instance.doc.nodes()[node])
            .output_type
            .value_type();
        // Unlinked, it reads nothing: zero.
        let Some(buffer) = self.buffer_input(instance, node) else {
            let zero = self.konst(Lanes::scalar(0.0), None);
            return Ok(self.coerce(block, zero, ty));
        };
        let index = self.need_in(block, instance.id, node, BUFFER_INDEX)?;
        let step = HostStep::BufferRead(buffer);
        Ok(self.effect(block, step, vec![index.raw()], Some(ty)))
    }

    fn buffer_length(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Val {
        match self.buffer_input(instance, node) {
            Some(buffer) => {
                let step = HostStep::BufferLength(buffer);
                self.effect(block, step, Vec::new(), Some(WgslType::U32))
            }
            None => self.konst(Lanes::scalar(0.0), None),
        }
    }

    fn load_texel(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let args = vec![
            self.need_in(block, instance.id, node, "level")?.raw(),
            self.need_in(block, instance.id, node, "texel")?.raw(),
        ];
        let ty = instance
            .types(&instance.doc.nodes()[node])
            .output_type
            .value_type();
        let texture = self.texture_input(instance, node);
        Ok(self.effect(block, HostStep::Load { texture, ty }, args, Some(ty)))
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
            self.konst(Lanes::scalar(0.0), None)
        } else {
            self.need_in(block, instance.id, node, TEXTURE_SIZE_LEVEL)?
        };
        let texture = self.texture_input(instance, node);
        let step = HostStep::Size { texture, output };
        Ok(self.effect(block, step, vec![level.raw()], None))
    }

    fn match_node(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let selector = self.need_in(block, instance.id, node, MATCH_SELECTOR)?;
        let cases = case_values(&instance.types(&instance.doc.nodes()[node]).resolved_inputs);
        if let Some(value) = selector.constant() {
            let picked = match_case(cases.iter().copied(), first(value));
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
            PickMode::Match,
            &candidates,
        )
    }

    fn index_switch(&mut self, block: u32, instance: &Rc<Inst<'m>>, node: usize) -> Need<Val> {
        let index = self.need_in(block, instance.id, node, INDEX_SWITCH_INDEX)?;
        let count = case_values(&instance.types(&instance.doc.nodes()[node]).resolved_inputs).len();
        if let Some(value) = index.constant() {
            let picked = index_switch_case(count, first(value));
            return self.need_in(block, instance.id, node, &case_handle(picked));
        }
        let candidates: Vec<i64> = (0..count.max(1) as i64).collect();
        self.choose(block, instance, node, index, PickMode::Index, &candidates)
    }

    /// A case picked at runtime by `selector`, each case computed in a block of its own.
    fn choose(
        &mut self,
        block: u32,
        instance: &Rc<Inst<'m>>,
        node: usize,
        selector: Val,
        mode: PickMode,
        candidates: &[i64],
    ) -> Need<Val> {
        let types = instance.types(&instance.doc.nodes()[node]);
        let mut cases = Vec::with_capacity(candidates.len());
        let mut blocks = Vec::with_capacity(candidates.len());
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
            let id = case_handle(value);
            let result = self.need_in(case, instance.id, node, &id)?;
            let input = result.typed(
                types
                    .input_type(&id)
                    .map_or(WgslType::F32, WgslType::value_type),
            );
            norms.push(result.norm);
            blocks.push(case);
            cases.push(PickCase {
                value,
                input: Some(input),
                ty: input.ty,
            });
        }
        let norm = norms
            .first()
            .copied()
            .flatten()
            .filter(|n| norms.iter().all(|m| *m == Some(*n)));
        let out = self.reg();
        let selector = selector.raw();
        let pick = Pick {
            mode,
            selector: Some(selector),
            selector_ty: selector.ty,
            cases,
            out,
        };
        self.place(block, Placed::Pick(pick, blocks));
        Ok(Val {
            from: register(out),
            home: block,
            norm,
        })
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
        let known: Option<Vec<Lanes>> = ins.iter().map(Val::constant).collect();
        let values: Vec<(String, Val)> = if let Some(known) = known {
            let mut out = [Lanes::default(); LANES];
            let all: Vec<u32> = (0..known.len() as u32).collect();
            kernel.apply(&known, &all, output.into(), input.into(), &mut out);
            names
                .iter()
                .zip(out)
                .map(|(id, value)| ((*id).to_owned(), self.konst(value, norm)))
                .collect()
        } else {
            let outs: Vec<u32> = names.iter().map(|_| self.reg()).collect();
            let step = FrameKind::Kernel {
                kernel,
                ins: ins.iter().map(|v| (v.raw(), None)).collect(),
                output: output.into(),
                input: input.into(),
                outs: outs.clone(),
            };
            let home = self.target(block, &ins);
            self.place(home, Placed::Step(PixelKind::Frame(step)));
            names
                .iter()
                .zip(outs)
                .map(|(id, reg)| {
                    let value = Val {
                        from: register(reg),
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
            present: given_inputs(&self.place_of(instance), graph_node),
            outs: Vec::new(),
        };
        let mut tried = try_cpu(&step, &inputs, &operands);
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
            tried = try_cpu(&step, &inputs, &operands);
        }
        let mut ins = Vec::new();
        for (id, value) in inputs
            .into_iter()
            .filter(|(id, _)| tried.inputs.contains(id))
        {
            step.inputs.push((id, ins.len()));
            ins.push(value);
        }
        for (id, values) in operands
            .into_iter()
            .filter(|(id, _)| tried.operands.contains(id))
        {
            let args = (ins.len()..ins.len() + values.len()).collect();
            step.operands.push((id, args));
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
            step.outs.clone_from(&names);
            let home = self.target(block, &ins);
            let args = ins.iter().map(Val::raw).collect();
            let outs = self.host(home, HostStep::Generic(Box::new(step)), args, names.len());
            names
                .into_iter()
                .zip(outs)
                .map(|(id, reg)| {
                    let value = Val {
                        from: register(reg),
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
fn try_cpu(step: &GenericStep, inputs: &[(String, Val)], operands: &[(String, Vec<Val>)]) -> Tried {
    struct Recorder<'a> {
        step: &'a GenericStep,
        inputs: &'a [(String, Val)],
        operands: &'a [(String, Vec<Val>)],
        read: std::cell::RefCell<(Vec<String>, Vec<String>)>,
        constant: std::cell::Cell<bool>,
    }
    impl Recorder<'_> {
        fn value(&self, value: Option<&Val>, id: &str) -> Value {
            match value.and_then(Val::constant) {
                Some(value) => value.to_vec(),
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

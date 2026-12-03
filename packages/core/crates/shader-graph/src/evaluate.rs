//! Evaluates a graph on the CPU, for the nodes that have a CPU
//! implementation: graphs without a GPU, for tests and tools.
//!
//! A node's closure reads its inputs as it runs. An input that isn't computed
//! yet ends the attempt there, and the input's output becomes the next thing
//! to compute, on an explicit stack. So a chain of links is never recursed
//! along, however long it is.
//!
//! Textures are computed where they're read: a render's texels are computed
//! one at a time when sampled, and kept for the next read.

mod texture;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::codegen::CodegenGraph;
use crate::frame::{FrameCompiler, FrameCompilerOptions, FrameEnv, FrameRef, FrameValues};
use crate::graph::{ColorSpace, GROUP_INPUT, GraphDocument, GraphModel, GraphNode, NODE_GROUP};
use crate::nodes::cpu::{coerce, convert, stored_value};
use crate::nodes::{
    LOAD_TEXEL, SAMPLE_TEXTURE, SAMPLE_TEXTURE_LEVEL, TEXTURE_SIZE, TEXTURE_SIZE_LEVEL,
};
use crate::passes::{
    LoopRead, LoopSource, Size, SizeBase, SizeEnv, SocketRef, StateItem, TextureFormat,
    TextureResolution, TextureSize, TextureSource, TextureSources, loop_id, mip_level_count,
    mip_weights, resolve_size,
};
use crate::types::{
    CpuCtx, CpuInputs, NodeDescriptor, ResolvedNodeTypes, ScalarKind, TypeBindings, Value,
    WgslType,
};
use crate::zones::{
    ITERATION_HANDLE, ITERATIONS_HANDLE, PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT, REPEAT_INPUT,
    REPEAT_OUTPUT, zone_max_iterations,
};
use texture::{
    CpuTexture, LoopItems, Scope, Texels, LINEAR, TRANSPARENT,
    address, canvas_colour, field_color, mix, pack_texel, scope_key, store_texel, with_loop,
};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct EvalError(pub String);

/// What a graph is evaluated for.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalOptions {
    /// The gamut of the target drawn to.
    pub color_space: ColorSpace,
    /// The size of the canvas drawn to, in pixels.
    pub resolution: [f64; 2],
    /// What the Time, Delta and Frame nodes read; zero when the frame has no clock.
    pub clock: Clock,
}

/// The frame inputs of the Time, Delta and Frame nodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clock {
    pub time: f64,
    pub delta: f64,
    pub frame: f64,
}

impl Default for EvalOptions {
    fn default() -> Self {
        Self {
            color_space: ColorSpace::Srgb,
            resolution: [1.0, 1.0],
            clock: Clock::default(),
        }
    }
}

/// The largest side of a texture: WebGPU's default device limit.
const MAX_TEXTURE_DIMENSION: u32 = 8192;

/// An output of a node: the node's id and the output's handle.
type Key = (String, String);

struct ZoneState {
    iteration: usize,
    state: BTreeMap<String, Value>,
}

/// One group instance's document as computed.
struct Frame<'m> {
    doc: &'m GraphDocument,
    /// Which instance of the document this is (see `Evaluator::instance_of`).
    instance: usize,
    /// The group nodes the document is computed through, from the root.
    path: Vec<String>,
    uv: [f64; 2],
    /// The size of the canvas the pixel is drawn to, in pixels.
    resolution: [f64; 2],
    bindings: TypeBindings,
    group_inputs: BTreeMap<String, Value>,
    /// The current state of the repeat zones being run, by Repeat Input id.
    zones: BTreeMap<String, ZoneState>,
    /// The final state of the zones run in this frame, by Repeat Output id.
    finals: RefCell<BTreeMap<String, BTreeMap<String, Value>>>,
    /// Outputs computed so far, by node id and then handle.
    computed: RefCell<HashMap<String, HashMap<String, Value>>>,
    /// Outputs on the work stack of a computation, to stop a cycle.
    visiting: RefCell<HashSet<Key>>,
}

impl<'m> Frame<'m> {
    fn new(
        doc: &'m GraphDocument,
        instance: usize,
        bindings: TypeBindings,
        path: Vec<String>,
        uv: [f64; 2],
        resolution: [f64; 2],
    ) -> Self {
        Self {
            doc,
            instance,
            path,
            uv,
            resolution,
            bindings,
            group_inputs: BTreeMap::new(),
            zones: BTreeMap::new(),
            finals: RefCell::default(),
            computed: RefCell::default(),
            visiting: RefCell::default(),
        }
    }

    fn computed_value(&self, node: &str, handle: &str) -> Option<Value> {
        self.computed
            .borrow()
            .get(node)
            .and_then(|outputs| outputs.get(handle))
            .cloned()
    }

    fn is_computed(&self, node: &str, handle: &str) -> bool {
        self.computed
            .borrow()
            .get(node)
            .is_some_and(|outputs| outputs.contains_key(handle))
    }

    fn set_computed(&self, node: &str, handle: &str, value: Value) {
        self.computed
            .borrow_mut()
            .entry(node.to_owned())
            .or_default()
            .insert(handle.to_owned(), value);
    }
}

/// What one evaluator shares between the pixels it computes: the textures
/// they read, drawn once and kept.
struct Evaluator<'m> {
    model: &'m GraphModel,
    options: EvalOptions,
    sources: Rc<TextureSources<'m>>,
    frames: Rc<FrameCompiler<'m>>,
    failure: RefCell<Option<EvalError>>,
    /// Set while an attempt runs: `Some(None)` until it reads an output that
    /// isn't computed, then that output. `None` outside an attempt.
    probe: RefCell<Option<Option<Key>>>,
    /// The loops being run around what's computed.
    scope: RefCell<Rc<Scope>>,
    next_texture: Cell<usize>,
    /// Render textures, by texture id and scope.
    renders: RefCell<HashMap<String, Rc<CpuTexture>>>,
    /// Repeat Passes items as their loop ends, by loop id and scope.
    loops: RefCell<HashMap<String, Rc<LoopItems>>>,
    /// The size and mip levels of each texture made so far, by texture id.
    sizes: RefCell<HashMap<String, (Size, u32)>>,
    /// Textures whose size is being worked out: it can't depend on itself.
    sizing: RefCell<HashSet<String>>,
    /// The mip levels of each texture past its own, by texture id.
    mips: RefCell<HashMap<usize, Vec<Rc<CpuTexture>>>>,
    /// Instance ids by the path of group nodes they're computed through.
    instances: RefCell<HashMap<String, usize>>,
    /// A node's resolved types and descriptor, by instance then node id: they
    /// don't change between the pixels computed.
    types: RefCell<HashMap<usize, HashMap<String, Arc<ResolvedNodeTypes>>>>,
    descriptors: RefCell<HashMap<usize, HashMap<String, Arc<NodeDescriptor>>>>,
}

fn graph(model: &GraphModel) -> CodegenGraph<'_> {
    CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    }
}

/// Compute an output of a node of the root document on the CPU, for the node
/// types having a CPU implementation. An error on any other node type.
pub fn evaluate(model: &GraphModel, node: &str, handle: &str) -> Result<Value, EvalError> {
    evaluate_with(model, node, handle, &EvalOptions::default(), [0.5, 0.5])
}

/// The output at the pixel `uv` (origin bottom-left, as the UV node gives it).
pub fn evaluate_with(
    model: &GraphModel,
    node: &str,
    handle: &str,
    options: &EvalOptions,
    uv: [f64; 2],
) -> Result<Value, EvalError> {
    Evaluator::new(model, *options).value_at(node, handle, uv)
}

impl GraphModel {
    /// The canvas colour (RGBA, four numbers per pixel, in `pixels`' order) of
    /// an output of the root document, at each pixel's UV (origin bottom-left).
    /// Each colour is `canvas_colour` of the output's value there: the same
    /// value as `evaluate_with` gives per pixel, computed with the textures
    /// the pixels share built once.
    pub fn cpu_evaluate_pixels(
        &self,
        node: &str,
        handle: &str,
        options: &EvalOptions,
        pixels: &[[f64; 2]],
    ) -> Result<Vec<f64>, EvalError> {
        let evaluator = Evaluator::new(self, *options);
        let mut colours = Vec::with_capacity(pixels.len() * 4);
        for uv in pixels {
            let value = evaluator.value_at(node, handle, *uv)?;
            colours.extend(canvas_colour(&value));
        }
        Ok(colours)
    }
}

/// What the attempt at an output found.
enum Attempt {
    /// Every output of the node, computed.
    Done(BTreeMap<String, Value>),
    /// The first output it read that isn't computed yet.
    Missing(Key),
}

fn single(handle: &str, value: Value) -> BTreeMap<String, Value> {
    BTreeMap::from([(handle.to_owned(), value)])
}

struct NodeInputs<'e, 'm> {
    evaluator: &'e Evaluator<'m>,
    frame: &'e Frame<'m>,
    node: &'e GraphNode,
}

impl CpuInputs for NodeInputs<'_, '_> {
    fn input(&self, id: &str) -> Value {
        self.evaluator.input(self.frame, self.node, id)
    }

    fn operands(&self, id: &str) -> Vec<Value> {
        self.evaluator.operands(self.frame, self.node, id)
    }

    fn is_present(&self, id: &str) -> bool {
        self.frame
            .doc
            .edges_into(&self.node.id)
            .any(|e| e.target_handle == id)
    }
}

fn pair(value: &[f64]) -> [f64; 2] {
    [value.first().copied().unwrap_or(0.0), value.get(1).copied().unwrap_or(0.0)]
}

impl<'m> Evaluator<'m> {
    fn new(model: &'m GraphModel, options: EvalOptions) -> Self {
        let sources = Rc::new(TextureSources::new(graph(model)));
        let frames = FrameCompiler::new(
            graph(model),
            sources.clone(),
            FrameCompilerOptions {
                uniform_scopes: Vec::new(),
                texture_size: true,
            },
        );
        Self {
            model,
            options,
            sources,
            frames,
            failure: RefCell::default(),
            probe: RefCell::new(None),
            scope: RefCell::new(Rc::new(Scope::new())),
            next_texture: Cell::new(0),
            renders: RefCell::default(),
            loops: RefCell::default(),
            sizes: RefCell::default(),
            sizing: RefCell::default(),
            mips: RefCell::default(),
            instances: RefCell::default(),
            types: RefCell::default(),
            descriptors: RefCell::default(),
        }
    }

    fn instance_of(&self, path: &[String]) -> usize {
        let mut instances = self.instances.borrow_mut();
        let next = instances.len();
        *instances.entry(path.join("\u{1}")).or_insert(next)
    }

    fn value_at(&self, node: &str, handle: &str, uv: [f64; 2]) -> Result<Value, EvalError> {
        *self.failure.borrow_mut() = None;
        let frame = Frame::new(
            self.model.root(),
            self.instance_of(&[]),
            TypeBindings::new(),
            Vec::new(),
            uv,
            self.options.resolution,
        );
        let value = self.output(&frame, node, handle);
        match self.failure.take() {
            Some(error) => Err(error),
            None => Ok(value),
        }
    }

    fn record(&self, error: EvalError) {
        self.failure.borrow_mut().get_or_insert(error);
    }

    fn fail(&self, message: impl Into<String>) -> Value {
        self.record(EvalError(message.into()));
        vec![0.0]
    }

    /// `result`'s value, or `fallback` with its error recorded.
    fn or_fail<T>(&self, result: Result<T, EvalError>, fallback: T) -> T {
        result.unwrap_or_else(|error| {
            self.record(error);
            fallback
        })
    }

    fn types_in(&self, frame: &Frame<'m>, node: &GraphNode) -> Arc<ResolvedNodeTypes> {
        if let Some(found) = self
            .types
            .borrow()
            .get(&frame.instance)
            .and_then(|nodes| nodes.get(&node.id))
        {
            return found.clone();
        }
        let resolved = self
            .model
            .resolver()
            .resolve(self.model.project(), node, &frame.bindings);
        self.types
            .borrow_mut()
            .entry(frame.instance)
            .or_default()
            .insert(node.id.clone(), resolved.clone());
        resolved
    }

    fn descriptor_in(&self, frame: &Frame<'m>, node: &GraphNode) -> Arc<NodeDescriptor> {
        if let Some(found) = self
            .descriptors
            .borrow()
            .get(&frame.instance)
            .and_then(|nodes| nodes.get(&node.id))
        {
            return found.clone();
        }
        let descriptor = self.model.resolve_descriptor(node);
        self.descriptors
            .borrow_mut()
            .entry(frame.instance)
            .or_default()
            .insert(node.id.clone(), descriptor.clone());
        descriptor
    }

    fn canvas(&self) -> Size {
        Size::new(
            self.options.resolution[0] as u32,
            self.options.resolution[1] as u32,
        )
    }

    fn current_scope(&self) -> Rc<Scope> {
        self.scope.borrow().clone()
    }

    /// Runs `f` as a computation of its own, in `scope`: reads inside it compute
    /// what they need rather than ending an attempt around them.
    fn detached<T>(&self, scope: Rc<Scope>, f: impl FnOnce() -> T) -> T {
        let outer_probe = self.probe.replace(None);
        let outer_scope = self.scope.replace(scope);
        let value = f();
        self.scope.replace(outer_scope);
        self.probe.replace(outer_probe);
        value
    }

    fn nested<T>(&self, f: impl FnOnce() -> T) -> T {
        self.detached(self.current_scope(), f)
    }

    /// Whether the attempt running has already read an output it needs.
    fn ended(&self) -> bool {
        matches!(*self.probe.borrow(), Some(Some(_)))
    }

    /// The frame computing the group node `node` of `frame`'s document, its inputs from there.
    fn group_frame(&self, frame: &Frame<'m>, node: &GraphNode) -> Option<Frame<'m>> {
        let project = self.model.project();
        let doc = project.document(node.definition_ref()?)?;
        let descriptor = self.descriptor_in(frame, node);
        let resolved = self.types_in(frame, node);
        let mut path = frame.path.clone();
        path.push(node.id.clone());
        let mut inner = Frame::new(
            doc,
            self.instance_of(&path),
            resolved.bindings.clone().unwrap_or_default(),
            path,
            frame.uv,
            frame.resolution,
        );
        for input in &descriptor.inputs {
            let ty = resolved.input_type(&input.id).unwrap_or(WgslType::F32);
            if !ty.is_texture() {
                inner
                    .group_inputs
                    .insert(input.id.clone(), self.input(frame, node, &input.id));
            }
        }
        Some(inner)
    }

    /// The frame computing the document at `path`, for the pixel `uv` of a canvas of `resolution`.
    fn frame_at(
        &self,
        path: &[String],
        uv: [f64; 2],
        resolution: [f64; 2],
    ) -> Result<Frame<'m>, EvalError> {
        let mut at = Frame::new(
            self.model.root(),
            self.instance_of(&[]),
            TypeBindings::new(),
            Vec::new(),
            uv,
            resolution,
        );
        for id in path {
            let doc = at.doc;
            let node = doc
                .node(id)
                .ok_or_else(|| EvalError(format!("no group node \"{id}\"")))?;
            at = self
                .nested(|| self.group_frame(&at, node))
                .ok_or_else(|| EvalError(format!("no definition for \"{id}\"")))?;
        }
        Ok(at)
    }

    fn input(&self, frame: &Frame<'m>, node: &GraphNode, input_id: &str) -> Value {
        let types = self.types_in(frame, node);
        let ty = types
            .input_type(input_id)
            .unwrap_or(WgslType::F32)
            .value_type();
        if let Some(edge) = frame
            .doc
            .edges_into(&node.id)
            .find(|e| e.target_handle == input_id)
        {
            return self.linked_value(frame, &edge.source, &edge.source_handle, ty);
        }
        let descriptor = self.descriptor_in(frame, node);
        let stored = node
            .data
            .values
            .get(input_id)
            .or_else(|| descriptor.default_value(input_id));
        stored_value(stored, ty)
    }

    fn operands(&self, frame: &Frame<'m>, node: &GraphNode, input_id: &str) -> Vec<Value> {
        let types = self.types_in(frame, node);
        let ty = types
            .input_type(input_id)
            .unwrap_or(WgslType::F32)
            .value_type();
        frame
            .doc
            .edges_into(&node.id)
            .filter(|e| e.target_handle == input_id)
            .map(|e| self.linked_value(frame, &e.source, &e.source_handle, ty))
            .collect()
    }

    /// A link's value as `ty`, converted from the type its source output carries.
    /// A texture-typed source is sampled at the pixel.
    fn linked_value(&self, frame: &Frame<'m>, source: &str, handle: &str, ty: WgslType) -> Value {
        if self
            .raw_output_type(frame, source, handle)
            .is_some_and(WgslType::is_texture)
        {
            return self.texture_color(frame, source, handle, ty);
        }
        let value = self.output(frame, source, handle);
        match self.output_type(frame, source, handle) {
            Some(from) => convert(&value, from, ty),
            None => coerce(&value, ty),
        }
    }

    /// A texture as the colour it shows at the pixel: a render of the canvas'
    /// size read exactly, any other stretched over the canvas.
    fn texture_color(&self, frame: &Frame<'m>, source: &str, handle: &str, ty: WgslType) -> Value {
        let resolution = self.sources.output(&frame.path, source, handle);
        let Some((found, texture)) = self.resolved_or_fail(resolution, frame.resolution) else {
            return vec![0.0; ty.components()];
        };
        let exact = matches!(found, TextureSource::Render { .. } | TextureSource::Loop(_))
            && f64::from(texture.size.width) == frame.resolution[0]
            && f64::from(texture.size.height) == frame.resolution[1];
        let color = if exact {
            let (w, h) = (f64::from(texture.size.width), f64::from(texture.size.height));
            self.texel_at(
                &texture,
                (frame.uv[0] * w).floor() as i64,
                ((1.0 - frame.uv[1]) * h).floor() as i64,
            )
        } else {
            self.sample(&texture, frame.uv, LINEAR, 0, 0.0)
        };
        coerce(&color, ty)
    }

    fn output_type(&self, frame: &Frame<'m>, node_id: &str, handle: &str) -> Option<WgslType> {
        self.raw_output_type(frame, node_id, handle)
            .map(WgslType::value_type)
    }

    fn raw_output_type(&self, frame: &Frame<'m>, node_id: &str, handle: &str) -> Option<WgslType> {
        let node = frame.doc.node(node_id)?;
        self.types_in(frame, node)
            .resolved_outputs
            .iter()
            .find(|o| o.id == handle)
            .map(|o| o.ty)
    }

    /// An output's value. Inside an attempt, an output that isn't computed ends
    /// the attempt; outside one, it is computed by [`Self::drive`].
    fn output(&self, frame: &Frame<'m>, node_id: &str, handle: &str) -> Value {
        if let Some(done) = frame.computed_value(node_id, handle) {
            return done;
        }
        if let Some(missing) = self.probe.borrow_mut().as_mut() {
            missing.get_or_insert((node_id.to_owned(), handle.to_owned()));
            return vec![0.0];
        }
        self.drive(frame, (node_id.to_owned(), handle.to_owned()));
        frame
            .computed_value(node_id, handle)
            .unwrap_or_else(|| vec![0.0])
    }

    /// Computes `root` and everything it reads, with an explicit stack.
    fn drive(&self, frame: &Frame<'m>, root: Key) {
        frame.visiting.borrow_mut().insert(root.clone());
        let mut stack = vec![root];
        while let Some(top) = stack.last().cloned() {
            if frame.is_computed(&top.0, &top.1) {
                stack.pop();
                frame.visiting.borrow_mut().remove(&top);
                continue;
            }
            match self.attempt(frame, &top) {
                Attempt::Done(outputs) => {
                    stack.pop();
                    frame.visiting.borrow_mut().remove(&top);
                    let own = outputs.get(&top.1).cloned().unwrap_or_else(|| vec![0.0]);
                    for (id, value) in outputs {
                        frame.set_computed(&top.0, &id, value);
                    }
                    if !frame.is_computed(&top.0, &top.1) {
                        frame.set_computed(&top.0, &top.1, own);
                    }
                }
                Attempt::Missing(dep) => {
                    if frame.visiting.borrow().contains(&dep) {
                        self.fail(format!("\"{}\" depends on itself", dep.0));
                        frame.set_computed(&dep.0, &dep.1, vec![0.0]);
                    } else {
                        frame.visiting.borrow_mut().insert(dep.clone());
                        stack.push(dep);
                    }
                }
            }
        }
    }

    /// Computes a node once, reading its inputs; stops at the first one not yet computed.
    fn attempt(&self, frame: &Frame<'m>, key: &Key) -> Attempt {
        let failure = self.failure.borrow().clone();
        let outer = self.probe.replace(Some(None));
        let outputs = self.compute(frame, &key.0, &key.1);
        let missing = self.probe.replace(outer).flatten();
        match missing {
            Some(dep) => {
                // What the attempt reported on its placeholder reads is not the node's result.
                *self.failure.borrow_mut() = failure;
                Attempt::Missing(dep)
            }
            None => Attempt::Done(outputs),
        }
    }

    fn compute(&self, frame: &Frame<'m>, node_id: &str, handle: &str) -> BTreeMap<String, Value> {
        let Some(node) = frame.doc.node(node_id) else {
            return single(handle, self.fail(format!("no node \"{node_id}\"")));
        };
        match node.node_type.as_str() {
            GROUP_INPUT => {
                let value =
                    frame.group_inputs.get(handle).cloned().unwrap_or_else(|| {
                        self.fail(format!("no value for group input \"{handle}\""))
                    });
                return single(handle, value);
            }
            NODE_GROUP => {
                let Some(inner) = self.group_frame(frame, node) else {
                    return single(
                        handle,
                        self.fail(format!("no definition for \"{node_id}\"")),
                    );
                };
                if self.ended() {
                    return single(handle, vec![0.0]);
                }
                let Some(out) = inner.doc.output_node_of(handle) else {
                    return single(handle, self.fail("no group output"));
                };
                let value = self.nested(|| self.input(&inner, out, handle));
                return single(handle, value);
            }
            REPEAT_INPUT => {
                let Some(zone) = frame.zones.get(node_id) else {
                    return single(
                        handle,
                        self.fail(format!("repeat input \"{node_id}\" read outside its zone")),
                    );
                };
                let value = if handle == ITERATION_HANDLE {
                    vec![zone.iteration as f64]
                } else {
                    zone.state.get(handle).cloned().unwrap_or_else(|| vec![0.0])
                };
                return single(handle, value);
            }
            REPEAT_OUTPUT => {
                let finals = self.nested(|| self.run_zone(frame, node));
                let value = finals.get(handle).cloned().unwrap_or_else(|| vec![0.0]);
                return single(handle, value);
            }
            PASS_REPEAT_INPUT | PASS_REPEAT_OUTPUT => {
                let value = self.or_fail(self.loop_value(frame, node, handle), vec![0.0]);
                return single(handle, value);
            }
            SAMPLE_TEXTURE => {
                let value = self.or_fail(self.sample_node(frame, node), vec![0.0; 4]);
                let value = if handle == "alpha" {
                    vec![value.get(3).copied().unwrap_or(0.0)]
                } else {
                    value
                };
                return single(handle, value);
            }
            LOAD_TEXEL => {
                let value = self.or_fail(self.load_texel_node(frame, node), vec![0.0; 4]);
                return single(handle, value);
            }
            TEXTURE_SIZE => {
                let value = self.or_fail(self.texture_size_node(frame, node, handle), vec![0.0]);
                return single(handle, value);
            }
            "resolution" => return single(handle, self.options.resolution.to_vec()),
            "uv" => return single(handle, frame.uv.to_vec()),
            "time" => {
                let clock = self.options.clock;
                let value = if handle == "frame" {
                    clock.frame
                } else {
                    clock.time
                };
                return single(handle, vec![value]);
            }
            "delta" => return single(handle, vec![self.options.clock.delta]),
            "display-gamut-clip" => {
                let c = self.input(frame, node, "color");
                let at = |i: usize| c.get(i).copied().unwrap_or(0.0);
                let space = match self.options.color_space {
                    ColorSpace::Srgb => graph_math::color::ColorSpace::Srgb,
                    ColorSpace::DisplayP3 => graph_math::color::ColorSpace::DisplayP3,
                };
                let clipped = graph_math::color::clip_to_gamut(
                    graph_math::color::Rgb::new(at(0), at(1), at(2)),
                    space,
                );
                return single(handle, vec![clipped.r, clipped.g, clipped.b]);
            }
            _ => {}
        }
        let descriptor = self.descriptor_in(frame, node);
        let Some(cpu) = descriptor.cpu.clone() else {
            return single(
                handle,
                self.fail(format!("can't evaluate a \"{}\" node", node.node_type)),
            );
        };
        let resolved = self.types_in(frame, node);
        let input_types: BTreeMap<String, WgslType> = resolved
            .input_types
            .iter()
            .map(|(id, t)| (id.clone(), t.value_type()))
            .collect();
        let output_types: BTreeMap<String, WgslType> = resolved
            .resolved_outputs
            .iter()
            .map(|o| (o.id.clone(), o.ty.value_type()))
            .collect();
        let inputs = NodeInputs {
            evaluator: self,
            frame,
            node,
        };
        let params: BTreeMap<String, Vec<f64>> = descriptor
            .params
            .iter()
            .map(|p| (p.key.clone(), p.value.clone()))
            .collect();
        let ctx = CpuCtx {
            inputs: &inputs,
            input_types: &input_types,
            output_types: &output_types,
            output_type: resolved.output_type.value_type(),
            resolved_inputs: &resolved.resolved_inputs,
            data: &node.data,
            params: &params,
        };
        cpu(&ctx)
    }

    /// Run a repeat zone to its end, as its loop does: every next value from the current ones.
    fn run_zone(&self, frame: &Frame<'m>, output: &GraphNode) -> BTreeMap<String, Value> {
        if let Some(done) = frame.finals.borrow().get(&output.id) {
            return done.clone();
        }
        let Some(start) =
            frame.doc.nodes().iter().find(|n| {
                n.is(REPEAT_INPUT) && n.data.paired_output.as_deref() == Some(&output.id)
            })
        else {
            self.fail(format!("no Repeat Input for \"{}\"", output.id));
            return BTreeMap::new();
        };
        let items = crate::zones::zone_items(Some(output));
        let iterations = self
            .input(frame, start, ITERATIONS_HANDLE)
            .first()
            .copied()
            .unwrap_or(0.0);
        let count = iterations
            .trunc()
            .max(0.0)
            .min(f64::from(zone_max_iterations(start))) as usize;
        let mut state: BTreeMap<String, Value> = items
            .iter()
            .map(|i| (i.id.clone(), self.input(frame, start, &i.id)))
            .collect();
        for iteration in 0..count {
            let inner = Frame {
                doc: frame.doc,
                instance: frame.instance,
                path: frame.path.clone(),
                uv: frame.uv,
                resolution: frame.resolution,
                bindings: frame.bindings.clone(),
                group_inputs: frame.group_inputs.clone(),
                zones: frame
                    .zones
                    .iter()
                    .map(|(id, z)| {
                        (
                            id.clone(),
                            ZoneState {
                                iteration: z.iteration,
                                state: z.state.clone(),
                            },
                        )
                    })
                    .chain([(
                        start.id.clone(),
                        ZoneState {
                            iteration,
                            state: state.clone(),
                        },
                    )])
                    .collect(),
                finals: RefCell::default(),
                computed: RefCell::default(),
                visiting: RefCell::default(),
            };
            state = items
                .iter()
                .map(|i| (i.id.clone(), self.input(&inner, output, &i.id)))
                .collect();
        }
        frame
            .finals
            .borrow_mut()
            .insert(output.id.clone(), state.clone());
        state
    }

    // Textures.

    fn new_texture(
        &self,
        size: Size,
        levels: u32,
        format: TextureFormat,
        texels: Texels,
    ) -> CpuTexture {
        let id = self.next_texture.get();
        self.next_texture.set(id + 1);
        CpuTexture {
            id,
            size,
            levels,
            format,
            texels,
            memo: RefCell::default(),
        }
    }

    /// The texture a source reads, as drawn for a frame of `resolution`.
    fn texture_of(
        &self,
        source: &TextureSource,
        resolution: [f64; 2],
    ) -> Result<Rc<CpuTexture>, EvalError> {
        match source {
            TextureSource::Empty => Ok(Rc::new(self.new_texture(
                Size::new(1, 1),
                1,
                TextureFormat::Rgba16Float,
                Texels::Empty,
            ))),
            TextureSource::Media { .. } => Err(EvalError(
                "image and video assets aren't evaluated on the CPU".to_owned(),
            )),
            TextureSource::State { .. } => Err(EvalError(
                "a simulation's state isn't evaluated on the CPU".to_owned(),
            )),
            TextureSource::Loop(read) => self.loop_texture(read),
            TextureSource::Render {
                id,
                target,
                size,
                format,
                mips,
                draw,
            } => self.render_texture(id, target, size, *format, *mips, draw.as_ref(), resolution),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_texture(
        &self,
        id: &str,
        target: &SocketRef,
        size: &TextureSize,
        format: TextureFormat,
        mips: bool,
        draw: Option<&crate::passes::RenderDraw>,
        resolution: [f64; 2],
    ) -> Result<Rc<CpuTexture>, EvalError> {
        let scope = self.current_scope();
        let key = format!("{id}@{}", scope_key(&scope));
        if let Some(found) = self.renders.borrow().get(&key) {
            return Ok(found.clone());
        }
        if !self.sizing.borrow_mut().insert(id.to_owned()) {
            return Err(EvalError(
                "a texture's size can't depend on itself".to_owned(),
            ));
        }
        let sized = self.size_of(size, draw.and_then(|d| d.like.as_deref()));
        self.sizing.borrow_mut().remove(id);
        let size = sized?;
        let levels = if mips { mip_level_count(size) } else { 1 };
        self.sizes
            .borrow_mut()
            .insert(id.to_owned(), (size, levels));
        let resolution = if draw.is_some() {
            [f64::from(size.width), f64::from(size.height)]
        } else {
            resolution
        };
        let texture = Rc::new(self.new_texture(
            size,
            levels,
            format,
            Texels::Render {
                target: target.clone(),
                draw: draw.cloned(),
                resolution,
                scope: scope.clone(),
            },
        ));
        self.renders.borrow_mut().insert(key, texture.clone());
        Ok(texture)
    }

    fn loop_texture(&self, read: &LoopSource) -> Result<Rc<CpuTexture>, EvalError> {
        if read.read == LoopRead::Final {
            let items = self.run_loop(&read.loop_ref)?;
            return Ok(items
                .get(&read.texture)
                .cloned()
                .unwrap_or_else(|| self.empty_texture()));
        }
        let scope = self.current_scope();
        Ok(scope
            .get(&read.loop_ref.id())
            .and_then(|l| l.items.get(&read.texture).cloned())
            .unwrap_or_else(|| self.empty_texture()))
    }

    /// Transparent black at the canvas' size: what an item reads before its
    /// loop has made it (its size reads the canvas, as its size does).
    fn empty_texture(&self) -> Rc<CpuTexture> {
        Rc::new(self.new_texture(
            self.canvas(),
            1,
            TextureFormat::Rgba16Float,
            Texels::Empty,
        ))
    }

    /// Runs a Repeat Passes loop to its end, its items made as each iteration reads them: the
    /// initial ones from the input's items, each next one from the output's.
    fn run_loop(
        &self,
        loop_ref: &crate::passes::LoopRef,
    ) -> Result<Rc<LoopItems>, EvalError> {
        let outer = self.current_scope();
        let key = format!("{}@{}", loop_ref.id(), scope_key(&outer));
        if let Some(done) = self.loops.borrow().get(&key) {
            return Ok(done.clone());
        }
        let state = self
            .sources
            .loop_state(&loop_ref.path, &loop_ref.zone)
            .ok_or_else(|| EvalError(format!("no Repeat Passes zone \"{}\"", loop_ref.zone)))?;
        let zone_frame = self.frame_at(&loop_ref.path, [0.5, 0.5], self.options.resolution)?;
        let doc = zone_frame.doc;
        let start = doc.node(&loop_ref.zone).ok_or_else(|| {
            EvalError(format!("no Repeat Passes Input \"{}\"", loop_ref.zone))
        })?;
        let output = start.data.paired_output.clone().unwrap_or_default();
        let iterations = self
            .nested(|| self.input(&zone_frame, start, ITERATIONS_HANDLE))
            .first()
            .copied()
            .unwrap_or(0.0);
        let count = iterations
            .trunc()
            .max(0.0)
            .min(f64::from(zone_max_iterations(start))) as usize;

        let initial = with_loop(&outer, &loop_ref, 0, Rc::new(LoopItems::new()));
        let mut current = self.loop_items(&state.items, &loop_ref.path, &loop_ref.zone, &initial, &outer)?;
        for iteration in 0..count {
            let scope = with_loop(&outer, &loop_ref, iteration, current.clone());
            current = self.loop_items(&state.items, &loop_ref.path, &output, &scope, &scope)?;
        }
        self.loops.borrow_mut().insert(key, current.clone());
        Ok(current)
    }

    /// The item textures of a loop's step: sized in `sizing`, each texel computed
    /// from `node`'s input in `texels`.
    fn loop_items(
        &self,
        items: &[StateItem],
        path: &[String],
        node: &str,
        sizing: &Rc<Scope>,
        texels: &Rc<Scope>,
    ) -> Result<Rc<LoopItems>, EvalError> {
        let mut made = LoopItems::new();
        for item in items {
            let size = self.detached(sizing.clone(), || {
                self.size_of(&item.size, item.like.as_deref())
            })?;
            let texture = self.new_texture(
                size,
                1,
                item.format,
                Texels::LoopItem {
                    path: path.to_vec(),
                    node: node.to_owned(),
                    item: item.item.id.clone(),
                    ty: item.value_type(),
                    scope: texels.clone(),
                },
            );
            made.insert(item.texture.clone(), Rc::new(texture));
        }
        Ok(Rc::new(made))
    }

    /// An item of a Repeat Passes boundary at the pixel, or its iteration.
    fn loop_value(
        &self,
        frame: &Frame<'m>,
        node: &GraphNode,
        handle: &str,
    ) -> Result<Value, EvalError> {
        let instance = self
            .sources
            .instance(&frame.path)
            .ok_or_else(|| EvalError("no document instance".to_owned()))?;
        let zone = instance
            .zones
            .zone_of_boundary
            .get(&node.id)
            .cloned()
            .ok_or_else(|| EvalError(format!("\"{}\" isn't in a paired zone", node.id)))?;
        if handle == ITERATION_HANDLE {
            let scope = self.current_scope();
            let found = scope
                .get(&loop_id(&frame.path, &zone))
                .ok_or_else(|| {
                    EvalError(format!("repeat passes input \"{zone}\" read outside its loop"))
                })?;
            return Ok(vec![found.iteration as f64]);
        }
        let TextureResolution::Source(TextureSource::Loop(read)) =
            self.sources.output(&frame.path, &node.id, handle)
        else {
            return Err(EvalError(format!("\"{handle}\" isn't an item of \"{zone}\"")));
        };
        let ty = self
            .raw_output_type(frame, &node.id, handle)
            .ok_or_else(|| EvalError(format!("\"{handle}\" has no type")))?;
        if ty.is_texture() {
            return Err(EvalError(format!("\"{handle}\" is a texture")));
        }
        let texture = self.loop_texture(&read)?;
        Ok(coerce(&self.texel_at_pixel(&texture, frame), ty.value_type()))
    }

    /// The size a size makes, in pixels. `like` is the texture the size is relative to, if any.
    fn size_of(&self, size: &TextureSize, like: Option<&TextureSource>) -> Result<Size, EvalError> {
        let base = match size {
            TextureSize::Scale {
                of: SizeBase::Resource(id),
                ..
            } => Some((id.clone(), self.resource_size(id, like)?)),
            _ => None,
        };
        let frame = |reference: &FrameRef| self.frame_value(reference);
        let resource = |id: &str| {
            base.as_ref()
                .filter(|(b, _)| b == id)
                .map(|(_, found)| *found)
        };
        let env = SizeEnv {
            canvas: self.canvas(),
            resource: &resource,
            max_dimension: MAX_TEXTURE_DIMENSION,
            frame: Some(&frame),
        };
        resolve_size(size, &env).map_err(|error| EvalError(error.to_string()))
    }

    fn resource_size(&self, id: &str, like: Option<&TextureSource>) -> Result<Size, EvalError> {
        if let Some(like) = like.filter(|l| l.id() == id) {
            return Ok(self.texture_of(like, self.options.resolution)?.size);
        }
        let source = self
            .sources
            .by_id(id)
            .ok_or_else(|| EvalError(format!("Unknown resource \"{id}\" in a size.")))?;
        Ok(self.texture_of(&source, self.options.resolution)?.size)
    }

    /// The value of a frame reference, as the frame program computes it now.
    fn frame_value(&self, reference: &FrameRef) -> f64 {
        self.resolve_sized();
        let program = self.frames.program();
        let scope = self.current_scope();
        let iteration = |id: &str| scope.get(id).map(|l| l.iteration as f64);
        let sizes = self.sizes.borrow();
        let texture_size = |id: &str| {
            sizes
                .get(id)
                .map(|(size, levels)| (*size, Some(*levels)))
        };
        let canvas = self.canvas();
        let env = FrameEnv {
            time: self.options.clock.time,
            delta: self.options.clock.delta,
            frame: self.options.clock.frame,
            canvas,
            pass_size: canvas,
            iteration: Some(&iteration),
            texture_size: Some(&texture_size),
            ..FrameEnv::default()
        };
        FrameValues::new(&program, env)
            .value(reference)
            .first()
            .copied()
            .unwrap_or(0.0)
    }

    /// Makes the textures the frame program reads the sizes of, so their sizes are known.
    fn resolve_sized(&self) {
        for source in self.frames.sized_textures() {
            if self.sizing.borrow().contains(&source.id()) {
                continue;
            }
            let _ = self.texture_of(&source, self.options.resolution);
        }
    }

    /// A texture input's texture, if the input reads one.
    fn texture_input(
        &self,
        frame: &Frame<'m>,
        node: &GraphNode,
        input_id: &str,
    ) -> Result<Rc<CpuTexture>, EvalError> {
        let resolution = self.sources.input(&frame.path, &node.id, input_id);
        let (_, texture) = self.resolved_texture(resolution, frame.resolution)?;
        Ok(texture)
    }

    fn resolved_or_fail(
        &self,
        resolution: TextureResolution,
        canvas: [f64; 2],
    ) -> Option<(TextureSource, Rc<CpuTexture>)> {
        self.resolved_texture(resolution, canvas)
            .map_err(|error| self.record(error))
            .ok()
    }

    fn resolved_texture(
        &self,
        resolution: TextureResolution,
        canvas: [f64; 2],
    ) -> Result<(TextureSource, Rc<CpuTexture>), EvalError> {
        match resolution {
            TextureResolution::Source(source) => {
                let texture = self.texture_of(&source, canvas)?;
                Ok((source, texture))
            }
            TextureResolution::Invalid { reason, .. } => Err(EvalError(reason)),
        }
    }

    /// The texel of `texture` at `(x, y)`, its coordinates clamped into it.
    fn texel_at(&self, texture: &Rc<CpuTexture>, x: i64, y: i64) -> Value {
        let cx = x.clamp(0, i64::from(texture.size.width) - 1) as u32;
        let cy = y.clamp(0, i64::from(texture.size.height) - 1) as u32;
        self.texel(texture, cx, cy)
    }

    /// The texel of `texture` at the pixel `frame` computes.
    fn texel_at_pixel(&self, texture: &Rc<CpuTexture>, frame: &Frame<'m>) -> Value {
        let (w, h) = (f64::from(texture.size.width), f64::from(texture.size.height));
        self.texel_at(
            texture,
            (frame.uv[0] * w).floor() as i64,
            ((1.0 - frame.uv[1]) * h).floor() as i64,
        )
    }

    /// A texel, computed if it hasn't been yet.
    fn texel(&self, texture: &Rc<CpuTexture>, x: u32, y: u32) -> Value {
        if let Some(done) = texture.memo.borrow().get(&(x, y)) {
            return done.clone();
        }
        let value = match &texture.texels {
            Texels::Empty => vec![0.0; 4],
            Texels::Mip { parent } => self.mip_texel(parent, x, y),
            Texels::Render {
                target,
                draw,
                resolution,
                scope,
            } => {
                let result = self.render_texel(texture, target, draw.as_ref(), *resolution, scope, x, y);
                self.or_fail(result, vec![0.0; 4])
            }
            Texels::LoopItem {
                path,
                node,
                item,
                ty,
                scope,
            } => {
                let result = self.loop_texel(texture, path, node, item, *ty, scope, x, y);
                self.or_fail(result, vec![0.0; 4])
            }
        };
        texture.memo.borrow_mut().insert((x, y), value.clone());
        value
    }

    /// The texel of a texture whose texels a render writes: the target's value
    /// at the texel's pixel, drawn as its item or as a colour.
    #[allow(clippy::too_many_arguments)]
    fn render_texel(
        &self,
        texture: &CpuTexture,
        target: &SocketRef,
        draw: Option<&crate::passes::RenderDraw>,
        resolution: [f64; 2],
        scope: &Rc<Scope>,
        x: u32,
        y: u32,
    ) -> Result<Value, EvalError> {
        let (uv, at_resolution) = texel_pixel(texture, x, y, draw.is_some(), resolution);
        self.detached(scope.clone(), || {
            let at = self.frame_at(&target.path, uv, at_resolution)?;
            let doc = at.doc;
            let node = doc
                .node(&target.node)
                .ok_or_else(|| EvalError(format!("no node \"{}\"", target.node)))?;
            Ok(match draw {
                Some(draw) => {
                    let ty = draw
                        .run
                        .iter()
                        .find(|i| i.item == target.handle)
                        .map_or(WgslType::Vec4f, |i| i.ty);
                    let value = self.input(&at, node, &target.handle);
                    pack_texel(&value, ty, texture.format)
                }
                None => {
                    let ty = self
                        .output_type(&at, &target.node, &target.handle)
                        .unwrap_or(WgslType::F32);
                    let value = self.output(&at, &target.node, &target.handle);
                    field_color(&value, ty)
                }
            })
        })
    }

    /// The texel of a Repeat Passes item at `(x, y)`: the node's input for it, stored as the item's format keeps it.
    #[allow(clippy::too_many_arguments)]
    fn loop_texel(
        &self,
        texture: &CpuTexture,
        path: &[String],
        node: &str,
        item: &str,
        ty: WgslType,
        scope: &Rc<Scope>,
        x: u32,
        y: u32,
    ) -> Result<Value, EvalError> {
        let (uv, at_resolution) = texel_pixel(texture, x, y, true, self.options.resolution);
        self.detached(scope.clone(), || {
            let at = self.frame_at(path, uv, at_resolution)?;
            let doc = at.doc;
            let source = doc
                .node(node)
                .ok_or_else(|| EvalError(format!("no node \"{node}\"")))?;
            let value = self.input(&at, source, item);
            Ok(store_texel(&value, ty, texture.format))
        })
    }

    /// The box-filtered texel of a mip level, from the level before it.
    fn mip_texel(&self, parent: &Rc<CpuTexture>, x: u32, y: u32) -> Value {
        let column = mip_weights(parent.size.height, y);
        let row = mip_weights(parent.size.width, x);
        let mut mean = vec![0.0; 4];
        for (dy, wy) in column.weights.iter().enumerate() {
            for (dx, wx) in row.weights.iter().enumerate() {
                let texel = self.texel_at(
                    parent,
                    i64::from(row.first) + dx as i64,
                    i64::from(column.first) + dy as i64,
                );
                for (c, mean_c) in mean.iter_mut().enumerate() {
                    *mean_c += texel.get(c).copied().unwrap_or(0.0) * wx * wy;
                }
            }
        }
        mean
    }

    /// Mip level `level` of a texture, made from the levels before it.
    fn mip(&self, texture: &Rc<CpuTexture>, level: u32) -> Rc<CpuTexture> {
        if level == 0 {
            return texture.clone();
        }
        let mut chains = self.mips.borrow_mut();
        let chain = chains.entry(texture.id).or_default();
        while chain.len() < level as usize {
            let parent = chain.last().cloned().unwrap_or_else(|| texture.clone());
            let size = Size::new(
                (parent.size.width / 2).max(1),
                (parent.size.height / 2).max(1),
            );
            chain.push(Rc::new(self.new_texture(
                size,
                1,
                texture.format,
                Texels::Mip { parent },
            )));
        }
        chain[level as usize - 1].clone()
    }

    /// A texture sampled at `uv`, at `level` (fractional levels blend the two either side).
    fn sample(
        &self,
        texture: &Rc<CpuTexture>,
        uv: [f64; 2],
        interpolation: i64,
        extension: i64,
        level: f64,
    ) -> Value {
        let (u, v) = (uv[0], 1.0 - uv[1]);
        let outside = u < 0.0 || u > 1.0 || v < 0.0 || v > 1.0;
        if extension == TRANSPARENT && outside {
            return vec![0.0; 4];
        }
        let smooth = interpolation == LINEAR && texture.format.scalar() == ScalarKind::F32;
        let top = f64::from(texture.levels - 1);
        let lod = level.max(0.0).min(top);
        if smooth && lod.fract() != 0.0 {
            let base = lod.floor();
            let t = lod - base;
            let lower = self.mip(texture, base as u32);
            let upper = self.mip(texture, base as u32 + 1);
            let a = self.sample_level(&lower, u, v, smooth, extension);
            let b = self.sample_level(&upper, u, v, smooth, extension);
            return mix(&a, &b, t);
        }
        let whole = self.mip(texture, lod.round_ties_even() as u32);
        self.sample_level(&whole, u, v, smooth, extension)
    }

    /// A texture level sampled at texture coordinates `(u, v)`: bilinearly if `smooth`, else the nearest texel.
    fn sample_level(
        &self,
        texture: &Rc<CpuTexture>,
        u: f64,
        v: f64,
        smooth: bool,
        extension: i64,
    ) -> Value {
        let (w, h) = (texture.size.width, texture.size.height);
        if smooth {
            let x = u * f64::from(w) - 0.5;
            let y = v * f64::from(h) - 0.5;
            let (x0, y0) = (x.floor(), y.floor());
            let (tx, ty) = (x - x0, y - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let at = |dx: i64, dy: i64| {
                self.texel(
                    texture,
                    address(x0 + dx, w, extension),
                    address(y0 + dy, h, extension),
                )
            };
            return mix(&mix(&at(0, 0), &at(1, 0), tx), &mix(&at(0, 1), &at(1, 1), tx), ty);
        }
        let x = (u * f64::from(w)).floor() as i64;
        let y = (v * f64::from(h)).floor() as i64;
        self.texel(
            texture,
            address(x, w, extension),
            address(y, h, extension),
        )
    }

    /// The value of a Sample Texture node: its colour, at the uv input or the pixel.
    fn sample_node(&self, frame: &Frame<'m>, node: &GraphNode) -> Result<Value, EvalError> {
        let texture = self.texture_input(frame, node, "texture")?;
        let uv = if frame
            .doc
            .edges_into(&node.id)
            .any(|e| e.target_handle == "uv")
        {
            pair(&self.input(frame, node, "uv"))
        } else {
            frame.uv
        };
        let interpolation = self.input(frame, node, "interpolation").first().copied().unwrap_or(0.0) as i64;
        let extension = self.input(frame, node, "extension").first().copied().unwrap_or(0.0) as i64;
        let level = self.input(frame, node, SAMPLE_TEXTURE_LEVEL).first().copied().unwrap_or(0.0);
        Ok(self.sample(&texture, uv, interpolation, extension, level))
    }

    /// A texel of a texture at integer coordinates and a mip level, as Load Texel gives it.
    fn load_texel_node(&self, frame: &Frame<'m>, node: &GraphNode) -> Result<Value, EvalError> {
        let texture = self.texture_input(frame, node, "texture")?;
        let level = self.input(frame, node, "level").first().copied().unwrap_or(0.0).trunc();
        let level = level.max(0.0).min(f64::from(texture.levels - 1)) as u32;
        let texel = self.input(frame, node, "texel");
        let x = texel.first().copied().unwrap_or(0.0).trunc() as i64;
        let y = texel.get(1).copied().unwrap_or(0.0).trunc() as i64;
        let mip = self.mip(&texture, level);
        let value = self.texel_at(&mip, x, y);
        let ty = self
            .types_in(frame, node)
            .output_type
            .value_type();
        Ok(coerce(&value, ty))
    }

    /// A texture's size, mip count or texel size, as Texture Size gives them.
    fn texture_size_node(
        &self,
        frame: &Frame<'m>,
        node: &GraphNode,
        handle: &str,
    ) -> Result<Value, EvalError> {
        let texture = self.texture_input(frame, node, "texture")?;
        let levels = texture.levels;
        if handle == "levels" {
            return Ok(vec![f64::from(levels)]);
        }
        let level = self
            .input(frame, node, TEXTURE_SIZE_LEVEL)
            .first()
            .copied()
            .unwrap_or(0.0)
            .trunc();
        let level = level.max(0.0).min(f64::from(levels - 1)) as u32;
        let mip = self.mip(&texture, level);
        let (w, h) = (f64::from(mip.size.width), f64::from(mip.size.height));
        Ok(if handle == "texel" {
            vec![f64::from((1.0 / w) as f32), f64::from((1.0 / h) as f32)]
        } else {
            vec![w, h]
        })
    }
}

/// The UV and resolution of the pixel a texel is computed at. A texture drawn at
/// its own size is computed at that size; one read as a colour at the canvas'.
fn texel_pixel(
    texture: &CpuTexture,
    x: u32,
    y: u32,
    drawn_at_size: bool,
    resolution: [f64; 2],
) -> ([f64; 2], [f64; 2]) {
    let (w, h) = (f64::from(texture.size.width), f64::from(texture.size.height));
    let uv = [(f64::from(x) + 0.5) / w, 1.0 - (f64::from(y) + 0.5) / h];
    let at_resolution = if drawn_at_size { [w, h] } else { resolution };
    (uv, at_resolution)
}

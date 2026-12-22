//! Evaluates a graph on the CPU, for the nodes that have a CPU
//! implementation: graphs without a GPU, for tests and tools.
//!
//! What's evaluated is compiled once into a program (see `compile`) of the
//! shared engine, `frame_ir`: groups inlined, repeat zones as loops, constants
//! folded. A program runs over a batch of pixels.
//!
//! Textures are computed where they're read: a render's texels are computed
//! one at a time when sampled, each by the program of what it draws, and kept
//! for the next read.

mod compile;
mod dispatch;
mod program;
mod texture;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::codegen::CodegenGraph;
use crate::frame::{
    FrameCompiler, FrameCompilerOptions, FrameEnv, FrameRef, frame_source_values, locate_value,
    loop_bodies, lower_frame,
};
use crate::graph::{ColorSpace, GraphModel};
use crate::nodes::CUSTOM_COMPUTE;
use crate::nodes::cpu::{Lanes, coerce};
use crate::passes::{
    BufferSource, LoopRead, LoopSource, RenderDraw, SimulationRef, SimulationState, Size, SizeBase,
    SizeEnv, SocketRef, TextureFormat, TextureResolution, TextureSize, TextureSource,
    TextureSources, mip_level_count, mip_weights, resolve_size,
};
use crate::types::{ScalarKind, Value, WgslType};
use program::{Invocation, Pixel, Program, SizeOutput};
use texture::{
    ComputeTexels, CpuTexture, LANES, LINEAR, LoopItems, Scope, TRANSPARENT, TexelCache, Texels,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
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

/// The pixels computed together.
const BATCH: usize = 256;

/// The largest side of a texture: WebGPU's default device limit.
const MAX_TEXTURE_DIMENSION: u32 = 8192;

/// What a program computes: an output of a node of the document computed at
/// `path`, or the value one of its inputs reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Target {
    path: Vec<String>,
    node: String,
    handle: String,
    input: bool,
}

/// What one evaluator shares between the pixels it computes: the programs it
/// runs, and the textures they read, drawn once and kept.
struct Evaluator<'m> {
    model: &'m GraphModel,
    options: EvalOptions,
    sources: Rc<TextureSources<'m>>,
    frames: Rc<FrameCompiler<'m>>,
    failure: RefCell<Option<EvalError>>,
    programs: RefCell<FxHashMap<Target, Result<Rc<Program>, EvalError>>>,
    /// The loops being run around what's computed.
    scope: RefCell<Rc<Scope>>,
    next_texture: Cell<usize>,
    /// Render textures, by texture id and scope.
    renders: RefCell<FxHashMap<String, Rc<CpuTexture>>>,
    /// Compute zones with buffer items, run whole, by zone and scope.
    dispatches: RefCell<FxHashMap<String, Rc<dispatch::Dispatched>>>,
    /// Repeat Passes items as their loop ends, by loop id and scope.
    loops: RefCell<FxHashMap<String, Rc<LoopItems>>>,
    /// The size and mip levels of each texture made so far, by texture id.
    sizes: RefCell<FxHashMap<String, (Size, u32)>>,
    /// Textures whose size is being worked out: it can't depend on itself.
    sizing: RefCell<FxHashSet<String>>,
    /// The mip levels of each texture past its own, by texture id.
    mips: RefCell<FxHashMap<usize, Vec<Rc<CpuTexture>>>>,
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
    let evaluator = Evaluator::new(model, *options);
    let values = evaluator.values_at(&Target::output(node, handle), &[uv])?;
    Ok(values[0].to_vec())
}

impl GraphModel {
    /// The canvas colour (RGBA, four numbers per pixel, in `pixels`' order) of
    /// an output of the root document, at each pixel's UV (origin bottom-left).
    /// Each colour is `canvas_colour` of the output's value there: the same
    /// value as `evaluate_with` gives per pixel, computed with the program and
    /// the textures the pixels share built once.
    pub fn cpu_evaluate_pixels(
        &self,
        node: &str,
        handle: &str,
        options: &EvalOptions,
        pixels: &[[f64; 2]],
    ) -> Result<Vec<f64>, EvalError> {
        let evaluator = Evaluator::new(self, *options);
        let target = Target::output(node, handle);
        let mut colours = Vec::with_capacity(pixels.len() * 4);
        for batch in pixels.chunks(BATCH) {
            for value in evaluator.values_at(&target, batch)? {
                colours.extend(canvas_colour(value.as_slice()));
            }
        }
        Ok(colours)
    }
}

impl Target {
    fn output(node: &str, handle: &str) -> Self {
        Self {
            path: Vec::new(),
            node: node.to_owned(),
            handle: handle.to_owned(),
            input: false,
        }
    }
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
            programs: RefCell::default(),
            scope: RefCell::new(Rc::new(Scope::new())),
            next_texture: Cell::new(0),
            renders: RefCell::default(),
            dispatches: RefCell::default(),
            loops: RefCell::default(),
            sizes: RefCell::default(),
            sizing: RefCell::default(),
            mips: RefCell::default(),
        }
    }

    /// The program computing `target`, compiled on first use.
    fn program(&self, target: &Target) -> Result<Rc<Program>, EvalError> {
        if let Some(known) = self.programs.borrow().get(target) {
            return known.clone();
        }
        let compiled = compile::compile(self, target).map(Rc::new);
        self.programs
            .borrow_mut()
            .insert(target.clone(), compiled.clone());
        compiled
    }

    /// `target`'s value at each of the canvas' pixels `uvs`, or the first error met.
    fn values_at(&self, target: &Target, uvs: &[[f64; 2]]) -> Result<Vec<Lanes>, EvalError> {
        let program = self.program(target)?;
        *self.failure.borrow_mut() = None;
        let pixels: Vec<Pixel> = uvs.iter().copied().map(Pixel::at).collect();
        let values = program.run(self, self.options.resolution, &pixels);
        self.failure.take().map_or(Ok(values), Err)
    }

    /// `target`'s value at the pixel `uv` of a canvas of `resolution`; errors are recorded.
    fn run(
        &self,
        target: &Target,
        uv: [f64; 2],
        resolution: [f64; 2],
    ) -> Result<(Value, Option<WgslType>), EvalError> {
        let program = self.program(target)?;
        let value = program.run(self, resolution, &[Pixel::at(uv)])[0].to_vec();
        Ok((value, program.result_type))
    }

    fn record(&self, error: EvalError) {
        self.failure.borrow_mut().get_or_insert(error);
    }

    /// `result`'s value, or `fallback` with its error recorded.
    fn or_fail<T>(&self, result: Result<T, EvalError>, fallback: T) -> T {
        result.unwrap_or_else(|error| {
            self.record(error);
            fallback
        })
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

    /// Runs `f` in `scope`.
    fn detached<T>(&self, scope: Rc<Scope>, f: impl FnOnce() -> T) -> T {
        let outer_scope = self.scope.replace(scope);
        let value = f();
        self.scope.replace(outer_scope);
        value
    }

    /// A texture as the colour it shows at the pixel: a render of the canvas'
    /// size read exactly, any other stretched over the canvas.
    fn texture_color(
        &self,
        texture: &TextureResolution,
        uv: [f64; 2],
        resolution: [f64; 2],
        ty: WgslType,
    ) -> Value {
        let Some((found, texture)) = self.resolved_or_fail(texture, resolution) else {
            return vec![0.0; ty.components()];
        };
        let exact = matches!(found, TextureSource::Render { .. } | TextureSource::Loop(_))
            && f64::from(texture.size.width) == resolution[0]
            && f64::from(texture.size.height) == resolution[1];
        let color = if exact {
            self.texel_at_pixel(&texture, uv).to_vec()
        } else {
            self.sample(&texture, uv, LINEAR, 0, 0.0)
        };
        coerce(&color, ty)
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
            cache: RefCell::new(TexelCache::new(size)),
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
            TextureSource::Array { .. } => Err(EvalError(
                "arrays of audio aren't evaluated on the CPU".to_owned(),
            )),
            TextureSource::State { .. } => Err(EvalError(
                "a simulation's state isn't evaluated on the CPU".to_owned(),
            )),
            TextureSource::Loop(read) => self.loop_texture(read),
            TextureSource::Compute {
                zone,
                item,
                format,
                size,
                ..
            } => self.compute_texture(zone, item, *format, size),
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
        draw: Option<&RenderDraw>,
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
        let sized = self.size_of(
            size,
            draw.and_then(|d| d.like.as_deref()),
            MAX_TEXTURE_DIMENSION,
        );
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

    /// An item of a compute zone: its texture, which each texel's invocation writes.
    fn compute_texture(
        &self,
        zone: &SimulationRef,
        item: &str,
        format: TextureFormat,
        size: &TextureSize,
    ) -> Result<Rc<CpuTexture>, EvalError> {
        let scope = self.current_scope();
        let key = format!("compute:{}:{item}@{}", zone.id(), scope_key(&scope));
        if let Some(found) = self.renders.borrow().get(&key) {
            return Ok(found.clone());
        }
        let instance = self.sources.instance(&zone.path);
        let node = instance.as_ref().and_then(|i| i.doc.node(&zone.zone));
        if node.is_some_and(|n| n.is(CUSTOM_COMPUTE)) {
            return Err(EvalError(format!(
                "can't evaluate a \"{CUSTOM_COMPUTE}\" node"
            )));
        }
        let not_zone = || EvalError(format!("\"{}\" isn't a compute zone", zone.zone));
        let state = self
            .sources
            .compute_state(&zone.path, &zone.zone)
            .ok_or_else(not_zone)?;
        if !state.buffers.is_empty()
            || state
                .items
                .iter()
                .any(|i| self.sources.is_scattered(&state, &i.item.id))
        {
            let run = self.dispatched(zone)?;
            return run.textures.get(item).cloned().ok_or_else(not_zone);
        }
        let found = state
            .items
            .iter()
            .find(|i| i.item.id == item)
            .ok_or_else(not_zone)?;
        let dispatch = self.sources.compute_dispatch(&state).ok_or_else(not_zone)?;
        if !self.sizing.borrow_mut().insert(found.texture.clone()) {
            return Err(EvalError(
                "a texture's size can't depend on itself".to_owned(),
            ));
        }
        let sizes = self
            .size_of(size, found.like.as_deref(), MAX_TEXTURE_DIMENSION)
            .and_then(|own| {
                let domain = self.domain_size(&state, &dispatch.domain, dispatch.texels)?;
                Ok((own, domain))
            });
        self.sizing.borrow_mut().remove(&found.texture);
        let (texture_size, domain) = sizes?;
        self.sizes
            .borrow_mut()
            .insert(found.texture.clone(), (texture_size, 1));
        let texels = Texels::Compute(Box::new(ComputeTexels {
            path: zone.path.clone(),
            node: self
                .sources
                .instance(&zone.path)
                .and_then(|i| i.zones.zones.get(&zone.zone).map(|z| z.output_id.clone()))
                .ok_or_else(not_zone)?,
            item: item.to_owned(),
            ty: found.ty,
            format,
            domain: [f64::from(domain.width), f64::from(domain.height)],
            workgroup: dispatch.workgroup,
            texels_per_workgroup: dispatch.texels,
            scope: scope.clone(),
        }));
        let texture = Rc::new(self.new_texture(texture_size, 1, format, texels));
        self.renders.borrow_mut().insert(key, texture.clone());
        Ok(texture)
    }

    fn loop_texture(&self, read: &LoopSource) -> Result<Rc<CpuTexture>, EvalError> {
        if read.read == LoopRead::Final {
            let items = self.run_loop(&read.loop_ref)?;
            return Ok(items
                .textures
                .get(&read.texture)
                .cloned()
                .unwrap_or_else(|| self.empty_texture()));
        }
        let scope = self.current_scope();
        Ok(scope
            .get(&read.loop_ref.id())
            .and_then(|l| l.items.textures.get(&read.texture).cloned())
            .unwrap_or_else(|| self.empty_texture()))
    }

    /// Transparent black at the canvas' size: what an item reads before its
    /// loop has made it (its size reads the canvas, as its size does).
    fn empty_texture(&self) -> Rc<CpuTexture> {
        Rc::new(self.new_texture(self.canvas(), 1, TextureFormat::Rgba16Float, Texels::Empty))
    }

    /// Runs a Repeat Passes loop to its end, its items made as each iteration reads them: the
    /// initial ones from the input's items, each next one from the output's.
    fn run_loop(&self, loop_ref: &crate::passes::LoopRef) -> Result<Rc<LoopItems>, EvalError> {
        let outer = self.current_scope();
        let key = format!("{}@{}", loop_ref.id(), scope_key(&outer));
        if let Some(done) = self.loops.borrow().get(&key) {
            return Ok(done.clone());
        }
        let state = self
            .sources
            .loop_state(&loop_ref.path, &loop_ref.zone)
            .ok_or_else(|| EvalError(format!("no Repeat Passes zone \"{}\"", loop_ref.zone)))?;
        let instance = self
            .sources
            .instance(&loop_ref.path)
            .ok_or_else(|| EvalError("no document instance".to_owned()))?;
        let start = instance
            .doc
            .node(&loop_ref.zone)
            .ok_or_else(|| EvalError(format!("no Repeat Passes Input \"{}\"", loop_ref.zone)))?;
        let output = start.data.paired_output.clone().unwrap_or_default();
        let iterations = Target {
            path: loop_ref.path.clone(),
            node: loop_ref.zone.clone(),
            handle: crate::zones::ITERATIONS_HANDLE.to_owned(),
            input: true,
        };
        let (iterations, _) = self.run(&iterations, [0.5, 0.5], self.options.resolution)?;
        let iterations = iterations.first().copied().unwrap_or(0.0);
        let count = iterations
            .trunc()
            .max(0.0)
            .min(f64::from(crate::zones::zone_max_iterations(start))) as usize;

        let initial = with_loop(&outer, loop_ref, 0, Rc::new(LoopItems::default()));
        let mut current = self.loop_items(&state, &loop_ref.zone, &initial, &outer)?;
        for iteration in 0..count {
            let scope = with_loop(&outer, loop_ref, iteration, current.clone());
            current = self.loop_items(&state, &output, &scope, &scope)?;
        }
        self.loops.borrow_mut().insert(key, current.clone());
        Ok(current)
    }

    /// The items of a loop's step: textures sized in `sizing`, each texel computed
    /// from `node`'s input in `texels`, and buffers copied from those linked to it, read in
    /// `texels`, as far as both reach.
    fn loop_items(
        &self,
        state: &SimulationState,
        node: &str,
        sizing: &Rc<Scope>,
        texels: &Rc<Scope>,
    ) -> Result<Rc<LoopItems>, EvalError> {
        let path = &state.reference.path;
        let mut made = LoopItems::default();
        for item in &state.items {
            let size = self.detached(sizing.clone(), || {
                self.size_of(&item.size, item.like.as_deref(), MAX_TEXTURE_DIMENSION)
            })?;
            let texture = self.new_texture(
                size,
                1,
                item.format,
                Texels::LoopItem {
                    path: path.clone(),
                    node: node.to_owned(),
                    item: item.item.id.clone(),
                    ty: item.value_type(),
                    scope: texels.clone(),
                },
            );
            made.textures.insert(item.texture.clone(), Rc::new(texture));
        }
        for item in &state.kept_buffers {
            let source = self.sources.buffer_input(path, node, &item.item.id);
            let elements = self.detached(sizing.clone(), || {
                let buffer = BufferSource::kept_loop(&state.reference, item, LoopRead::Next);
                self.buffer_length(&buffer)
            })?;
            let mut copied = match source {
                Some(source) => self
                    .detached(texels.clone(), || self.buffer_elements(&source))?
                    .as_ref()
                    .clone(),
                None => Vec::new(),
            };
            copied.resize(elements as usize, vec![0.0; item.element.ty().components()]);
            made.buffers.insert(item.buffer.clone(), Rc::new(copied));
        }
        Ok(Rc::new(made))
    }

    /// The iteration of a Repeat Passes loop being run.
    fn loop_iteration(&self, loop_id: &str, zone: &str) -> Result<Value, EvalError> {
        let scope = self.current_scope();
        let found = scope.get(loop_id).ok_or_else(|| {
            EvalError(format!(
                "repeat passes input \"{zone}\" read outside its loop"
            ))
        })?;
        Ok(vec![found.iteration as f64])
    }

    /// An item of a Repeat Passes boundary at the pixel, as `ty`.
    fn loop_item(&self, read: &LoopSource, uv: [f64; 2], ty: WgslType) -> Result<Value, EvalError> {
        let texture = self.loop_texture(read)?;
        Ok(coerce(&self.texel_at_pixel(&texture, uv), ty))
    }

    /// The size a size makes, in pixels, at most `max_dimension` a side. `like` is the
    /// texture the size is relative to, if any.
    fn size_of(
        &self,
        size: &TextureSize,
        like: Option<&TextureSource>,
        max_dimension: u32,
    ) -> Result<Size, EvalError> {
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
            max_dimension,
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
    /// Compiled on each call: the program is still growing while it's evaluated.
    /// A program that can't compile, or a reference it can't locate, records
    /// an error and reads as zero.
    fn frame_value(&self, reference: &FrameRef) -> f64 {
        let program = self.frames.program();
        let bodies = loop_bodies(&program);
        let compiled = match lower_frame(&program, &bodies) {
            Ok(compiled) => compiled,
            Err(error) => {
                self.record(EvalError(error.to_string()));
                return 0.0;
            }
        };
        let Some(place) = locate_value(&compiled, reference) else {
            self.record(EvalError(format!(
                "The frame value of \"{}\" of step {} can't be computed.",
                reference.output, reference.step
            )));
            return 0.0;
        };
        let schedule = compiled.schedule(&[place]);
        let read: Vec<&frame_ir::Source> = schedule
            .sources()
            .iter()
            .map(|&i| &compiled.sources[i as usize])
            .collect();
        self.resolve_sized(read.iter().filter_map(|source| match source {
            frame_ir::Source::TextureSize(id) => Some(id.as_str()),
            _ => None,
        }));
        for source in &read {
            if let frame_ir::Source::BufferLength(id) = source
                && let Some(buffer) = self.sources.buffer_by_id(id)
            {
                match self.buffer_length(&buffer) {
                    Ok(length) => {
                        let size = (Size::new(length, 1), 1);
                        self.sizes.borrow_mut().insert(id.clone(), size);
                    }
                    Err(error) => self.record(error),
                }
            }
        }
        let scope = self.current_scope();
        let iteration = |id: &str| scope.get(id).map(|l| l.iteration as f64);
        let sizes = self.sizes.borrow();
        let texture_size = |id: &str| sizes.get(id).map(|(size, levels)| (*size, Some(*levels)));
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
        let sources = frame_source_values(&compiled, &env);
        let mut value = 0.0;
        let done = compiled.run(
            &mut compiled.run_state(),
            &sources,
            true,
            &schedule,
            |_, v| value = v.first().copied().unwrap_or(0.0),
        );
        if !done {
            self.record(EvalError(
                "A frame value has more components than a register holds.".to_owned(),
            ));
        }
        value
    }

    /// Makes the textures `ids`, whose sizes a frame value reads, so their sizes are known.
    /// Only those the value depends on: making another could need the size of the texture
    /// this value is for.
    fn resolve_sized<'i>(&self, ids: impl Iterator<Item = &'i str>) {
        let sized = self.frames.sized_textures();
        for id in ids {
            if self.sizing.borrow().contains(id) {
                continue;
            }
            if let Some(source) = sized.iter().find(|s| s.id() == id) {
                let _ = self.texture_of(source, self.options.resolution);
            }
        }
    }

    fn resolved_or_fail<'r>(
        &self,
        resolution: &'r TextureResolution,
        canvas: [f64; 2],
    ) -> Option<(&'r TextureSource, Rc<CpuTexture>)> {
        self.resolved_texture(resolution, canvas)
            .map_err(|error| self.record(error))
            .ok()
    }

    fn resolved_texture<'r>(
        &self,
        resolution: &'r TextureResolution,
        canvas: [f64; 2],
    ) -> Result<(&'r TextureSource, Rc<CpuTexture>), EvalError> {
        match resolution {
            TextureResolution::Source(source) => {
                let texture = self.texture_of(source, canvas)?;
                Ok((source, texture))
            }
            TextureResolution::Invalid { reason, .. } => Err(EvalError(reason.clone())),
        }
    }

    /// The texel of `texture` at `(x, y)`, its coordinates clamped into it.
    fn texel_at(&self, texture: &Rc<CpuTexture>, x: i64, y: i64) -> [f64; LANES] {
        let cx = x.clamp(0, i64::from(texture.size.width) - 1) as u32;
        let cy = y.clamp(0, i64::from(texture.size.height) - 1) as u32;
        self.texel(texture, cx, cy)
    }

    /// The texel of `texture` at the pixel `uv`.
    fn texel_at_pixel(&self, texture: &Rc<CpuTexture>, uv: [f64; 2]) -> [f64; LANES] {
        let (w, h) = (
            f64::from(texture.size.width),
            f64::from(texture.size.height),
        );
        self.texel_at(
            texture,
            (uv[0] * w).floor() as i64,
            ((1.0 - uv[1]) * h).floor() as i64,
        )
    }

    /// A texel, computed if it hasn't been yet.
    fn texel(&self, texture: &Rc<CpuTexture>, x: u32, y: u32) -> [f64; LANES] {
        if let Some(done) = texture.cache.borrow().get(x, y) {
            return done;
        }
        let value = match &texture.texels {
            Texels::Empty => vec![0.0; 4],
            Texels::Mip { parent } => self.mip_texel(parent, x, y),
            Texels::Compute(compute) => {
                let result = self.compute_texels(texture, compute, x, y);
                self.or_fail(result, vec![0.0; 4])
            }
            Texels::Render {
                target,
                draw,
                resolution,
                scope,
            } => {
                let result =
                    self.render_texel(texture, target, draw.as_ref(), *resolution, scope, x, y);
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
        let texel = lanes(&value);
        texture.cache.borrow_mut().set(x, y, texel);
        texel
    }

    /// The texel of a texture whose texels a render writes: the target's value
    /// at the texel's pixel, drawn as its item or as a colour.
    #[allow(clippy::too_many_arguments)]
    fn render_texel(
        &self,
        texture: &CpuTexture,
        target: &SocketRef,
        draw: Option<&RenderDraw>,
        resolution: [f64; 2],
        scope: &Rc<Scope>,
        x: u32,
        y: u32,
    ) -> Result<Value, EvalError> {
        let (uv, at_resolution) = texel_pixel(texture, x, y, draw.is_some(), resolution);
        let program = Target {
            path: target.path.clone(),
            node: target.node.clone(),
            handle: target.handle.clone(),
            input: draw.is_some(),
        };
        self.detached(scope.clone(), || {
            let (value, ty) = self.run(&program, uv, at_resolution)?;
            Ok(match draw {
                Some(draw) => {
                    let ty = draw
                        .run
                        .iter()
                        .find(|i| i.item == target.handle)
                        .map_or(WgslType::Vec4f, |i| i.ty);
                    pack_texel(&value, ty, texture.format)
                }
                None => field_color(&value, ty.unwrap_or(WgslType::F32)),
            })
        })
    }

    /// The texel at `(x, y)` of a compute zone's item, as the invocation that
    /// writes it computes it: workgroup `texel / texels`, local id `texel % texels`.
    /// A program with workgroup memory runs the whole workgroup in lockstep, which
    /// computes every texel of it: they're all stored in the texture's cache.
    fn compute_texels(
        &self,
        texture: &CpuTexture,
        compute: &ComputeTexels,
        x: u32,
        y: u32,
    ) -> Result<Value, EvalError> {
        let [wx, wy] = compute.workgroup;
        let [tx, ty] = compute.texels_per_workgroup.map(|t| t.max(1));
        let inside = |texel: [u32; 2]| {
            f64::from(texel[0]) < compute.domain[0] && f64::from(texel[1]) < compute.domain[1]
        };
        if !inside([x, y]) {
            return Ok(vec![0.0; 4]);
        }
        let target = Target {
            path: compute.path.clone(),
            node: compute.node.clone(),
            handle: compute.item.clone(),
            input: true,
        };
        let program = self.program(&target)?;
        let local = [x % tx, y % ty];
        let workgroup = [x / tx, y / ty];
        let lids: Vec<[u32; 2]> = if !program.workgroup {
            vec![local]
        } else {
            (0..wy)
                .flat_map(|ly| (0..wx).map(move |lx| [lx, ly]))
                .collect()
        };
        let texel_of = |lid: [u32; 2]| {
            [
                workgroup[0] * tx + lid[0].min(tx - 1),
                workgroup[1] * ty + lid[1].min(ty - 1),
            ]
        };
        let values = self.detached(compute.scope.clone(), || {
            let pixels: Vec<Pixel> = lids
                .iter()
                .map(|&lid| {
                    let texel = texel_of(lid);
                    Pixel {
                        uv: [
                            (f64::from(texel[0]) + 0.5) / compute.domain[0],
                            1.0 - (f64::from(texel[1]) + 0.5) / compute.domain[1],
                        ],
                        invocation: Invocation {
                            texel: [f64::from(texel[0]), f64::from(texel[1])],
                            local: [f64::from(lid[0]), f64::from(lid[1])],
                            workgroup: [f64::from(workgroup[0]), f64::from(workgroup[1])],
                            local_index: f64::from(lid[1] * wx + lid[0]),
                            workgroup_size: [f64::from(wx), f64::from(wy)],
                            domain: compute.domain,
                        },
                    }
                })
                .collect();
            program.run(self, compute.domain, &pixels)
        });
        let mut requested = None;
        for (lid, value) in lids.iter().zip(values) {
            let texel = texel_of(*lid);
            let writes = lid[0] < tx
                && lid[1] < ty
                && inside(texel)
                && texel[0] < texture.size.width
                && texel[1] < texture.size.height;
            if !writes {
                continue;
            }
            let stored = store_texel(value.as_slice(), compute.ty, compute.format);
            if *lid == local {
                requested = Some(stored.clone());
            }
            texture
                .cache
                .borrow_mut()
                .set(texel[0], texel[1], lanes(&stored));
        }
        requested.ok_or_else(|| EvalError(format!("texel ({x}, {y}) isn't written by its zone")))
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
        let program = Target {
            path: path.to_vec(),
            node: node.to_owned(),
            handle: item.to_owned(),
            input: true,
        };
        self.detached(scope.clone(), || {
            let (value, _) = self.run(&program, uv, at_resolution)?;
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

    /// Filtering hardware keeps linear weights to 8 fractional bits, so a weight within a
    /// 256th of 0 or 1 is exactly that end: float error at a texel's centre must not blend
    /// in its neighbour. Matches `texture_bilinear`.
    fn snap_weight(t: f64) -> f64 {
        let nearest = t.round();
        if (t - nearest).abs() <= 1.0 / 256.0 {
            nearest
        } else {
            t
        }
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
            let (tx, ty) = (Self::snap_weight(x - x0), Self::snap_weight(y - y0));
            let (x0, y0) = (x0 as i64, y0 as i64);
            let at = |dx: i64, dy: i64| {
                self.texel(
                    texture,
                    address(x0 + dx, w, extension),
                    address(y0 + dy, h, extension),
                )
            };
            return mix(
                &mix(&at(0, 0), &at(1, 0), tx),
                &mix(&at(0, 1), &at(1, 1), tx),
                ty,
            );
        }
        let x = (u * f64::from(w)).floor() as i64;
        let y = (v * f64::from(h)).floor() as i64;
        self.texel(texture, address(x, w, extension), address(y, h, extension))
            .to_vec()
    }

    /// The colour of a Sample Texture node at `uv`.
    fn sample_node(
        &self,
        texture: &TextureResolution,
        resolution: [f64; 2],
        uv: [f64; 2],
        interpolation: i64,
        extension: i64,
        level: f64,
    ) -> Result<Value, EvalError> {
        let (_, texture) = self.resolved_texture(texture, resolution)?;
        Ok(self.sample(&texture, uv, interpolation, extension, level))
    }

    /// A texel of a texture at integer coordinates and a mip level, as Load Texel gives it, as `ty`.
    fn load_texel_node(
        &self,
        texture: &TextureResolution,
        resolution: [f64; 2],
        level: f64,
        texel: &[f64],
        ty: WgslType,
    ) -> Result<Value, EvalError> {
        let (_, texture) = self.resolved_texture(texture, resolution)?;
        let level = level.trunc().max(0.0).min(f64::from(texture.levels - 1)) as u32;
        let x = texel.first().copied().unwrap_or(0.0).trunc() as i64;
        let y = texel.get(1).copied().unwrap_or(0.0).trunc() as i64;
        let mip = self.mip(&texture, level);
        Ok(coerce(&self.texel_at(&mip, x, y), ty))
    }

    /// A texture's size, mip count or texel size, as Texture Size gives them.
    fn texture_size_node(
        &self,
        texture: &TextureResolution,
        resolution: [f64; 2],
        output: SizeOutput,
        level: f64,
    ) -> Result<Value, EvalError> {
        let (_, texture) = self.resolved_texture(texture, resolution)?;
        let levels = texture.levels;
        if output == SizeOutput::Levels {
            return Ok(vec![f64::from(levels)]);
        }
        let level = level.trunc().max(0.0).min(f64::from(levels - 1)) as u32;
        let mip = self.mip(&texture, level);
        let (w, h) = (f64::from(mip.size.width), f64::from(mip.size.height));
        Ok(if output == SizeOutput::Texel {
            vec![f64::from((1.0 / w) as f32), f64::from((1.0 / h) as f32)]
        } else {
            vec![w, h]
        })
    }
}

fn lanes(value: &[f64]) -> [f64; LANES] {
    let mut out = [0.0; LANES];
    out.copy_from_slice(value);
    out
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
    let (w, h) = (
        f64::from(texture.size.width),
        f64::from(texture.size.height),
    );
    let uv = [(f64::from(x) + 0.5) / w, 1.0 - (f64::from(y) + 0.5) / h];
    let at_resolution = if drawn_at_size { [w, h] } else { resolution };
    (uv, at_resolution)
}

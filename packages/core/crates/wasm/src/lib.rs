//! The core's WebAssembly bindings: the model the editor edits, the frame
//! programs the runtime evaluates per frame, and the static data it imports.
//!
//! Everything crosses as JSON strings, typed arrays, or handles to what stays
//! in the core (frame programs). Errors are JS errors
//! carrying the Rust message.

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use graph_math::curve::{self, CurvePoint, CurvePointKind, HandleSide, Vec2};
use graph_math::ramp::{self, RampColorStop, RampModes, RampStop, Vec4};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use shader_graph::assets::{self, AssetKind, BundleKind, VideoEnd};
use shader_graph::codegen::{ShaderOptions, UniformValue, plan_key, plan_uniform_inputs};
use shader_graph::evaluate::EvalOptions;
use shader_graph::frame::{
    CompiledFrame, CompiledRef, CompiledRun, FRAME_SLOT_WIDTH, FrameCache, FrameEnv, FrameProgram,
    FrameRef, FrameSource, InputFrom, LoopBodies, evaluate_frame_slots, frame_dependencies,
    loop_bodies,
};
use shader_graph::graph::queries::{
    CachedPlan, Query, QueryError, input_def_json, project_json_text,
};
use shader_graph::graph::{
    Bounds, EMPTY_FRAME_SIZE, LAYOUT_FRAME, Size as FrameSize, analyze_frames,
    estimate_frame_header, frame_rects, load_error_json, parse_groups, union_of,
};
use shader_graph::graph::{
    Command, CommandError, FrameTint, GraphModel, GraphNode, GraphProject, IdSource,
    MAX_ASSET_SIDE, MAX_ASSETS, MAX_BUNDLE_BYTES, MAX_CASES, MAX_CHAIN_LENGTH, MAX_CODE_LENGTH,
    MAX_DEFINITIONS, MAX_EDGES_PER_DOCUMENT, MAX_GROUP_DEPTH, MAX_ID_LENGTH, MAX_JSON_BYTES,
    MAX_LABEL_LENGTH, MAX_LIST_LENGTH, MAX_NODES_PER_DOCUMENT, MAX_NOTE_LENGTH,
    MAX_PASS_ITERATIONS, MAX_PROJECT_NODES, static_data,
};
use shader_graph::library;
use shader_graph::nodes::DYNAMIC_NODE_TYPES;
use shader_graph::nodes::cpu::{LANES, Lanes};
use shader_graph::nodes::{RAMP_HUE, RAMP_INTERPOLATION, RAMP_SPACE};
use shader_graph::passes::{
    MAX_COLOR_ATTACHMENT_BYTES, MAX_COLOR_ATTACHMENTS, Size, TextureFormat,
};
use shader_graph::types::NodeWidget;
use shader_graph::types::{
    EnumVariant, GroupHandleDef, HandleType, InputOwner, NodeData, ScalarKind, TypeBindings,
    TypeVariable, ZoneItem,
};
use shader_graph::types::{SamplerAddress, SamplerFilter, WgslType};
use shader_graph::zones::{DEFAULT_MAX_ITERATIONS, ZoneKind};
use shader_graph::{enums, nodes, types, zones};
use wasm_bindgen::prelude::*;

mod color;
mod menu;

fn js_error(message: impl std::fmt::Display) -> JsError {
    JsError::new(&message.to_string())
}

fn parse<T: serde::de::DeserializeOwned>(text: &str, what: &str) -> Result<T, JsError> {
    serde_json::from_str(text).map_err(|e| js_error(format!("{what} isn't valid JSON: {e}")))
}

fn to_text(value: &Value) -> Result<String, JsError> {
    serde_json::to_string(value).map_err(js_error)
}

/// A project being edited: commands in, patches and query answers out.
#[wasm_bindgen]
pub struct Core {
    model: GraphModel,
}

#[wasm_bindgen]
impl Core {
    /// `sequential_ids` gives ids `id1`, `id2`, ... (tests and scenarios); otherwise random UUIDs.
    #[wasm_bindgen(constructor)]
    pub fn new(project_json: &str, sequential_ids: bool) -> Result<Core, JsError> {
        let project =
            GraphProject::from_json(project_json).map_err(|e| js_error(format!("{e:?}")))?;
        let ids = if sequential_ids {
            IdSource::sequential()
        } else {
            IdSource::Random
        };
        Ok(Core {
            model: GraphModel::with_ids(project, ids),
        })
    }

    /// Applies a `{ kind, args }` command; returns `{ result, patch }`.
    pub fn apply(&mut self, command_json: &str) -> Result<String, JsError> {
        let command: Command = serde_json::from_str(command_json)
            .map_err(|e| js_error(CommandError::Invalid(e.to_string())))?;
        let applied = self.model.apply(&command).map_err(js_error)?;
        applied.to_json_text().map_err(js_error)
    }

    /// Answers a `{ kind, args }` read; see `shader_graph::graph::queries`.
    pub fn query(&mut self, query_json: &str) -> Result<String, JsError> {
        let query: Query = serde_json::from_str(query_json)
            .map_err(|e| js_error(QueryError::Invalid(e.to_string())))?;
        self.model.query_text(&query).map_err(js_error)
    }

    /// The canvas colour (RGBA, four numbers per pixel) of an output of the root
    /// document at each pixel. `pixels` are flat UV pairs (origin bottom-left);
    /// `options_json` is a `shader_graph::evaluate::EvalOptions`.
    #[wasm_bindgen(js_name = cpuEvaluatePixels)]
    pub fn cpu_evaluate_pixels(
        &self,
        node: &str,
        handle: &str,
        options_json: &str,
        pixels: &[f64],
    ) -> Result<Vec<f64>, JsError> {
        let options: EvalOptions = parse(options_json, "the options")?;
        let (uvs, rest) = pixels.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(js_error("the pixels are not pairs of numbers"));
        }
        self.model
            .cpu_evaluate_pixels(node, handle, &options, uvs)
            .map_err(js_error)
    }

    /// The saved project, as the editor writes it.
    #[wasm_bindgen(js_name = projectJson)]
    pub fn project_json(&self) -> Result<String, JsError> {
        project_json_text(&self.model).map_err(js_error)
    }

    /// The key identifying a render plan's programs: equal keys compile to the same pipelines.
    #[wasm_bindgen(js_name = planKey)]
    pub fn plan_key(&self, options_json: &str) -> Result<String, JsError> {
        Ok(plan_key(&self.render_plan(options_json)?.plan))
    }

    /// A node's settings, default data and widget, as its descriptor gives them in this project.
    #[wasm_bindgen(js_name = nodeDescriptor)]
    pub fn node_descriptor(&self, node_json: &str) -> Result<String, JsError> {
        let node: GraphNode = parse(node_json, "the node")?;
        let descriptor = self.model.resolve_descriptor(&node);
        let settings: Vec<Value> = descriptor
            .settings
            .iter()
            .map(|setting| {
                json!({
                    "key": setting.key,
                    "label": setting.label,
                    "options": setting
                        .options
                        .iter()
                        .map(|(value, label)| json!({ "value": value, "label": label }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        let widget = match &descriptor.widget {
            None => Value::Null,
            Some(NodeWidget::Code) => json!({ "kind": "code" }),
            Some(NodeWidget::Cases) => json!({ "kind": "cases" }),
            Some(NodeWidget::Curve) => json!({ "kind": "curve" }),
            Some(NodeWidget::Ramp) => json!({ "kind": "ramp" }),
            Some(NodeWidget::Items) => json!({ "kind": "items" }),
            Some(NodeWidget::Asset(kind)) => json!({
                "kind": "asset",
                "media": serde_json::to_value(kind).map_err(js_error)?,
            }),
            Some(NodeWidget::Color(group)) => serde_json::to_value(group).map_err(js_error)?,
        };
        to_text(&json!({
            "settings": settings,
            "defaultData": serde_json::to_value(&descriptor.default_data).map_err(js_error)?,
            "widget": widget,
        }))
    }

    /// The uniform inputs of a render plan: the names whose values come from uniforms.
    #[wasm_bindgen(js_name = planUniformInputs)]
    pub fn plan_uniform_inputs(&self, options_json: &str) -> Result<String, JsError> {
        to_text(&json!(plan_uniform_inputs(
            &self.render_plan(options_json)?.plan
        )))
    }
}

impl Core {
    /// The model's cached plan for `options_json`, so a plan is generated once per change.
    fn render_plan(&self, options_json: &str) -> Result<Rc<CachedPlan>, JsError> {
        let options: PlanOptions = parse(options_json, "the plan options")?;
        self.model
            .render_plan(&ShaderOptions {
                uniform_scopes: options.uniform_scopes,
            })
            .map_err(js_error)
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct PlanOptions {
    uniform_scopes: Vec<String>,
}

/// A frame program, kept in the core: a plan's (`Core::frame_program`), or
/// one read from JSON. The runtime evaluates it through `FrameEvaluator`s,
/// so a plan's program never crosses the boundary.
#[wasm_bindgen(js_name = FrameProgram)]
pub struct FrameProgramHandle {
    inner: Rc<ProgramInner>,
}

enum ProgramSource {
    /// Shares the cached plan rather than copying its program out.
    Plan(Rc<CachedPlan>),
    Own(FrameProgram),
}

struct ProgramInner {
    source: ProgramSource,
    bodies: LoopBodies,
    /// Made for the first evaluator: none when it can't be compiled.
    compiled: OnceCell<Option<CompiledFrame>>,
    loops: Vec<String>,
    textures: Vec<String>,
    uniforms: Vec<(String, usize)>,
}

impl ProgramInner {
    fn new(source: ProgramSource) -> Self {
        let mut loops = Vec::new();
        let mut textures = Vec::new();
        let mut uniforms: Vec<(String, usize)> = Vec::new();
        let mut seen: FxHashSet<&FrameSource> = FxHashSet::default();
        let program = match &source {
            ProgramSource::Plan(plan) => &plan.plan.frame,
            ProgramSource::Own(program) => program,
        };
        for input in program.inputs() {
            let InputFrom::Source { source } = &input.from else {
                continue;
            };
            if !seen.insert(source) {
                continue;
            }
            match source {
                FrameSource::Iteration(id) => loops.push(id.clone()),
                FrameSource::TextureSize(id) => textures.push(id.clone()),
                FrameSource::Uniform(name) => uniforms.push((name.clone(), input.ty.components())),
                FrameSource::Time
                | FrameSource::Delta
                | FrameSource::Frame
                | FrameSource::Canvas
                | FrameSource::PassSize => {}
            }
        }
        let bodies = loop_bodies(program);
        Self {
            source,
            bodies,
            compiled: OnceCell::new(),
            loops,
            textures,
            uniforms,
        }
    }

    fn program(&self) -> &FrameProgram {
        match &self.source {
            ProgramSource::Plan(plan) => &plan.plan.frame,
            ProgramSource::Own(program) => program,
        }
    }

    fn compiled(&self) -> Option<&CompiledFrame> {
        self.compiled
            .get_or_init(|| CompiledFrame::new(self.program(), &self.bodies))
            .as_ref()
    }

    /// Where each of the compiled program's sources is in the inputs.
    fn source_inputs(&self, compiled: &CompiledFrame) -> Vec<SourceInput> {
        let texture_base = FIXED_INPUTS + self.loops.len();
        let loops: FxHashMap<&str, usize> = self
            .loops
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let textures: FxHashMap<&str, usize> = self
            .textures
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let mut uniforms =
            FxHashMap::with_capacity_and_hasher(self.uniforms.len(), Default::default());
        let mut at = texture_base + 3 * self.textures.len();
        for (name, components) in &self.uniforms {
            uniforms.insert(name.as_str(), SourceInput::Uniform(at, *components));
            at += components;
        }
        compiled
            .sources()
            .iter()
            .map(|source| match source {
                FrameSource::Time => SourceInput::Scalar(0),
                FrameSource::Delta => SourceInput::Scalar(1),
                FrameSource::Frame => SourceInput::Scalar(2),
                FrameSource::Canvas => SourceInput::Size(3),
                FrameSource::PassSize => SourceInput::Size(5),
                FrameSource::Iteration(id) => {
                    loops.get(id.as_str()).map_or(SourceInput::Missing, |i| {
                        SourceInput::Iteration(FIXED_INPUTS + i)
                    })
                }
                FrameSource::TextureSize(id) => {
                    SourceInput::Texture(textures.get(id.as_str()).map(|i| texture_base + 3 * i))
                }
                FrameSource::Uniform(name) => uniforms
                    .get(name.as_str())
                    .copied()
                    .unwrap_or(SourceInput::Missing),
            })
            .collect()
    }

    fn input_length(&self) -> usize {
        FIXED_INPUTS
            + self.loops.len()
            + 3 * self.textures.len()
            + self.uniforms.iter().map(|(_, c)| c).sum::<usize>()
    }
}

/// A render plan as `Core::render_plan_parts` gives it: the `renderPlan`
/// query's JSON, and its frame program, which stays in the core.
#[wasm_bindgen]
pub struct RenderPlanParts {
    json: String,
    plan: Rc<CachedPlan>,
}

#[wasm_bindgen]
impl RenderPlanParts {
    /// The plan's JSON, taken out: a second call gives an empty string.
    #[wasm_bindgen(js_name = takeJson)]
    pub fn take_json(&mut self) -> String {
        std::mem::take(&mut self.json)
    }

    pub fn frame(&self) -> FrameProgramHandle {
        FrameProgramHandle {
            inner: Rc::new(ProgramInner::new(ProgramSource::Plan(self.plan.clone()))),
        }
    }
}

#[wasm_bindgen]
impl Core {
    /// The render plan for `options_json`: the `renderPlan` query's answer, and its frame program.
    #[wasm_bindgen(js_name = renderPlanParts)]
    pub fn render_plan_parts(&self, options_json: &str) -> Result<RenderPlanParts, JsError> {
        let options: PlanOptions = parse(options_json, "the plan options")?;
        let (plan, json) = self
            .model
            .render_plan_text(&ShaderOptions {
                uniform_scopes: options.uniform_scopes,
            })
            .map_err(js_error)?;
        Ok(RenderPlanParts { json, plan })
    }
}

#[wasm_bindgen(js_class = FrameProgram)]
impl FrameProgramHandle {
    /// A program from its JSON form (`{ steps }`), as tests write them.
    #[wasm_bindgen(js_name = fromJson)]
    pub fn from_json(program_json: &str) -> Result<FrameProgramHandle, JsError> {
        let mut program: FrameProgram = parse(program_json, "the frame program")?;
        program.restore_evaluators().map_err(js_error)?;
        Ok(FrameProgramHandle {
            inner: Rc::new(ProgramInner::new(ProgramSource::Own(program))),
        })
    }

    /// The input layout of its evaluators (see `FrameEvaluator`): the input
    /// count, loop and texture ids, and uniform names with their component
    /// counts, in input order.
    pub fn layout(&self) -> Result<String, JsError> {
        let inner = &self.inner;
        to_text(&json!({
            "inputs": inner.input_length(),
            "loops": inner.loops,
            "textures": inner.textures,
            "uniforms": inner.uniforms.iter().map(|(name, components)| json!({ "name": name, "components": components })).collect::<Vec<_>>(),
        }))
    }

    /// The loops and textures the given references read, as `{ loops, textures }`.
    pub fn dependencies(&self, refs_json: &str) -> Result<String, JsError> {
        let refs: Vec<FrameRef> = parse(refs_json, "the frame references")?;
        let deps = frame_dependencies(self.inner.program(), &refs);
        to_text(&json!({
            "loops": deps.loops,
            "textures": deps.textures,
        }))
    }

    /// An evaluator of the program, with no references to evaluate yet.
    pub fn evaluator(&self) -> FrameEvaluator {
        let inner = &self.inner;
        let compiled = inner.compiled();
        FrameEvaluator {
            cache: FrameCache::new(inner.program(), &inner.bodies),
            run: compiled.map(CompiledFrame::run_state),
            source_inputs: compiled.map_or_else(Vec::new, |c| inner.source_inputs(c)),
            sources: Vec::new(),
            located: Vec::new(),
            picked: Vec::new(),
            program: inner.clone(),
            refs: Vec::new(),
            frame: Vec::new(),
        }
    }
}

/// Values of a frame program, all evaluated by one call a frame from inputs,
/// one f32 each, in the order its program's `layout` gives:
/// time, delta, frame, canvas width and height, pass width and height; then
/// each loop's iteration (NaN when it isn't running); then each texture's
/// width, height and mip levels (0 without mips), or a NaN width when its
/// size is unknown; then each uniform's components.
#[wasm_bindgen]
pub struct FrameEvaluator {
    program: Rc<ProgramInner>,
    refs: Vec<FrameRef>,
    /// Where each reference is in the compiled program, if it's compiled and has it.
    located: Vec<Option<CompiledRef>>,
    /// The state of runs of the compiled program.
    run: Option<CompiledRun>,
    source_inputs: Vec<SourceInput>,
    sources: Vec<Lanes>,
    picked: Vec<CompiledRef>,
    /// Kept by the interpreted evaluations, of programs that aren't compiled.
    cache: FrameCache,
    /// The inputs the cache was kept for, but the pass size and the loops' and textures'.
    frame: Vec<f32>,
}

const FIXED_INPUTS: usize = 7;

/// Where a source of a compiled program is in an evaluator's inputs.
#[derive(Clone, Copy)]
enum SourceInput {
    Scalar(usize),
    Size(usize),
    Iteration(usize),
    Texture(Option<usize>),
    Uniform(usize, usize),
    Missing,
}

impl SourceInput {
    /// The source's value, as `FrameValues` reads it from the environment
    /// the inputs describe.
    fn lanes(self, inputs: &[f32]) -> Lanes {
        let size = |at: usize| {
            Lanes::of(&[
                f64::from(inputs[at].round() as u32),
                f64::from(inputs[at + 1].round() as u32),
            ])
        };
        match self {
            Self::Scalar(at) => Lanes::scalar(f64::from(inputs[at])),
            Self::Size(at) => size(at),
            Self::Iteration(at) => {
                let value = f64::from(inputs[at]);
                Lanes::scalar(if value.is_nan() { 0.0 } else { value })
            }
            Self::Texture(Some(at)) if !inputs[at].is_nan() => {
                let levels = inputs[at + 2].round() as u32;
                let mut value = size(at);
                value.v[2] = f64::from(if levels > 0 { levels } else { 1 });
                value.n = 3;
                value
            }
            Self::Texture(_) => Lanes::of(&[1.0, 1.0, 1.0]),
            Self::Uniform(at, components) => {
                let mut value = Lanes::scalar(0.0);
                value.n = components.min(LANES);
                for (lane, input) in value.v.iter_mut().zip(&inputs[at..at + value.n]) {
                    *lane = f64::from(*input);
                }
                value
            }
            Self::Missing => Lanes::scalar(0.0),
        }
    }
}

/// Writes a value into a slot of `FRAME_SLOT_WIDTH` floats: its length, then its components.
fn write_slot(slot: &mut [f32], value: &[f64]) {
    let kept = value.len().min(FRAME_SLOT_WIDTH - 1);
    slot[0] = kept as f32;
    for (i, component) in slot[1..].iter_mut().enumerate() {
        *component = value.get(i).map_or(0.0, |v| *v as f32);
    }
}

#[wasm_bindgen]
impl FrameEvaluator {
    /// Adds a reference (`FrameRef` JSON) to what `evaluate` writes; returns its slot.
    pub fn add(&mut self, ref_json: &str) -> Result<usize, JsError> {
        let reference: FrameRef = parse(ref_json, "the frame reference")?;
        self.located
            .push(self.program.compiled().and_then(|c| c.locate(&reference)));
        self.refs.push(reference);
        Ok(self.refs.len() - 1)
    }

    /// How many floats `evaluate` writes per slot: the value's length, then its components.
    #[wasm_bindgen(getter, js_name = slotWidth)]
    pub fn slot_width(&self) -> usize {
        FRAME_SLOT_WIDTH
    }

    /// Evaluates the references of `slots`, for one frame, from `inputs`
    /// (see the type's docs) into `out`, `slotWidth` floats each in the order
    /// of `slots`: as many as fit. Inputs only other references read can be anything.
    pub fn evaluate(
        &mut self,
        inputs: &[f32],
        slots: &[u32],
        out: &mut [f32],
    ) -> Result<(), JsError> {
        let program = &*self.program;
        let expected = program.input_length();
        if inputs.len() != expected {
            return Err(js_error(format!(
                "expected {expected} inputs, got {}",
                inputs.len()
            )));
        }
        let loops = &inputs[FIXED_INPUTS..FIXED_INPUTS + program.loops.len()];
        let texture_base = FIXED_INPUTS + program.loops.len();
        let uniform_base = texture_base + 3 * program.textures.len();
        let same_frame = self.frame.len() == 5 + inputs.len() - uniform_base
            && self.frame[..5] == inputs[..5]
            && self.frame[5..] == inputs[uniform_base..];
        if !same_frame {
            self.cache.clear();
            self.frame.clear();
            self.frame.extend_from_slice(&inputs[..5]);
            self.frame.extend_from_slice(&inputs[uniform_base..]);
        }
        if let (Some(compiled), Some(run)) = (program.compiled(), self.run.as_mut()) {
            self.picked.clear();
            for &slot in slots {
                match self.located.get(slot as usize).copied().flatten() {
                    Some(place) => self.picked.push(place),
                    None => break,
                }
            }
            if self.picked.len() == slots.len() {
                self.sources.clear();
                self.sources
                    .extend(self.source_inputs.iter().map(|s| s.lanes(inputs)));
                let done = compiled.run(
                    program.program(),
                    run,
                    &self.sources,
                    !same_frame,
                    &self.picked,
                    |i, value| {
                        if let Some(slot) = out.as_chunks_mut::<FRAME_SLOT_WIDTH>().0.get_mut(i) {
                            write_slot(slot, value);
                        }
                    },
                );
                if done {
                    return Ok(());
                }
            }
        }
        let refs = slots
            .iter()
            .map(|&slot| {
                self.refs
                    .get(slot as usize)
                    .ok_or_else(|| js_error(format!("no frame reference in slot {slot}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut uniforms = Vec::with_capacity(program.uniforms.len());
        let mut at = texture_base + 3 * program.textures.len();
        for (name, components) in &program.uniforms {
            let values = inputs[at..at + components].to_vec();
            uniforms.push((name.clone(), UniformValue(values)));
            at += components;
        }
        let iteration = |id: &str| {
            let index = program.loops.iter().position(|l| l == id)?;
            Some(f64::from(loops[index])).filter(|v| !v.is_nan())
        };
        let texture_size = |id: &str| {
            let index = program.textures.iter().position(|t| t == id)?;
            let at = texture_base + 3 * index;
            if inputs[at].is_nan() {
                return None;
            }
            let size = Size {
                width: inputs[at].round() as u32,
                height: inputs[at + 1].round() as u32,
            };
            let levels = inputs[at + 2].round() as u32;
            Some((size, (levels > 0).then_some(levels)))
        };
        let env = FrameEnv {
            time: f64::from(inputs[0]),
            delta: f64::from(inputs[1]),
            frame: f64::from(inputs[2]),
            canvas: Size {
                width: inputs[3].round() as u32,
                height: inputs[4].round() as u32,
            },
            pass_size: Size {
                width: inputs[5].round() as u32,
                height: inputs[6].round() as u32,
            },
            iteration: Some(&iteration),
            texture_size: Some(&texture_size),
            uniforms: &uniforms,
        };
        evaluate_frame_slots(
            program.program(),
            &program.bodies,
            env,
            &mut self.cache,
            refs,
            out,
        );
        Ok(())
    }
}

/// The node types the editor lists, with their sockets and settings.
#[wasm_bindgen(js_name = nodeRegistry)]
pub fn node_registry() -> Result<String, JsError> {
    to_text(&static_data::node_registry_json().map_err(js_error)?)
}

/// The standard library's current entries, in menu order, each with its
/// definition and the library entries it depends on.
#[wasm_bindgen(js_name = standardLibrary)]
pub fn standard_library() -> Result<String, JsError> {
    let mut value = static_data::standard_library_json();
    let Value::Array(entries) = &mut value else {
        return Err(js_error("the standard library isn't a list"));
    };
    for (json, entry) in entries.iter_mut().zip(library::entries()) {
        let Value::Object(map) = json else {
            return Err(js_error("a library entry isn't an object"));
        };
        map.insert("definition".to_owned(), to_value(&entry.definition)?);
        map.insert("dependencies".to_owned(), json!(entry.dependencies));
    }
    to_text(&value)
}

#[wasm_bindgen(js_name = defaultSettings)]
pub fn default_settings() -> Result<String, JsError> {
    to_text(&static_data::default_settings_json().map_err(js_error)?)
}

#[wasm_bindgen(js_name = defaultScreen)]
pub fn default_screen() -> Result<String, JsError> {
    to_text(&static_data::default_screen())
}

/// The limits and enumerations the editor checks its input against.
#[wasm_bindgen]
pub fn constants() -> Result<String, JsError> {
    let mut value = static_data::limits_json();
    let Value::Object(map) = &mut value else {
        return Err(js_error("the limits aren't an object"));
    };
    let limits = [
        ("maxCases", u64::from(MAX_CASES)),
        ("maxPassIterations", u64::from(MAX_PASS_ITERATIONS)),
        ("maxDefinitions", MAX_DEFINITIONS as u64),
        ("maxNodesPerDocument", MAX_NODES_PER_DOCUMENT as u64),
        ("maxEdgesPerDocument", MAX_EDGES_PER_DOCUMENT as u64),
        ("maxProjectNodes", MAX_PROJECT_NODES as u64),
        ("maxChainLength", MAX_CHAIN_LENGTH as u64),
        ("maxGroupDepth", MAX_GROUP_DEPTH as u64),
        ("maxListLength", MAX_LIST_LENGTH as u64),
        ("maxAssets", MAX_ASSETS as u64),
        ("maxIdLength", MAX_ID_LENGTH as u64),
        ("maxLabelLength", MAX_LABEL_LENGTH as u64),
        ("maxNoteLength", MAX_NOTE_LENGTH as u64),
        ("maxCodeLength", MAX_CODE_LENGTH as u64),
        ("maxJsonBytes", MAX_JSON_BYTES as u64),
        ("maxBundleBytes", MAX_BUNDLE_BYTES),
        ("maxAssetSide", u64::from(MAX_ASSET_SIDE)),
        (
            "maxSimulationColorAttachments",
            MAX_COLOR_ATTACHMENTS as u64,
        ),
        (
            "maxColorAttachmentBytes",
            u64::from(MAX_COLOR_ATTACHMENT_BYTES),
        ),
    ];
    for (key, limit) in limits {
        map.insert(key.to_owned(), json!(limit));
    }
    map.insert(
        "defaultMaxIterations".to_owned(),
        json!(DEFAULT_MAX_ITERATIONS),
    );
    map.insert("layoutFrame".to_owned(), json!(LAYOUT_FRAME));
    map.insert(
        "bundleExtensions".to_owned(),
        json!({
            "project": BundleKind::Project.extension(),
            "groups": BundleKind::Groups.extension(),
        }),
    );
    map.insert(
        "rampSettings".to_owned(),
        json!({
            "interpolation": RAMP_INTERPOLATION,
            "space": RAMP_SPACE,
            "hue": RAMP_HUE,
        }),
    );
    map.insert(
        "rampInterpolations".to_owned(),
        variant_list(&ramp::RAMP_INTERPOLATIONS),
    );
    map.insert("rampSpaces".to_owned(), variant_list(&ramp::RAMP_SPACES));
    map.insert("rampHues".to_owned(), variant_list(&ramp::RAMP_HUES));
    map.insert(
        "floatTypes".to_owned(),
        json!(
            WgslType::ALL
                .into_iter()
                .filter(|t| t.kind() == ScalarKind::F32)
                .map(WgslType::id)
                .collect::<Vec<_>>()
        ),
    );
    map.insert(
        "socketTypes".to_owned(),
        json!(
            WgslType::ALL
                .into_iter()
                .map(WgslType::id)
                .chain(std::iter::once("texture"))
                .collect::<Vec<_>>()
        ),
    );
    map.insert("dynamicNodeTypes".to_owned(), json!(DYNAMIC_NODE_TYPES));
    map.insert("colorSpaces".to_owned(), json!(["srgb", "display-p3"]));
    map.insert(
        "wgslTypes".to_owned(),
        json!(WgslType::ALL.map(WgslType::id)),
    );
    map.insert(
        "textureFormats".to_owned(),
        json!(TextureFormat::ALL.map(TextureFormat::id)),
    );
    map.insert(
        "frameTints".to_owned(),
        json!(FrameTint::ALL.map(FrameTint::id)),
    );
    map.insert(
        "samplerFilters".to_owned(),
        json!([SamplerFilter::Linear.id(), SamplerFilter::Nearest.id()]),
    );
    map.insert(
        "samplerAddresses".to_owned(),
        json!([
            SamplerAddress::Clamp.id(),
            SamplerAddress::Repeat.id(),
            SamplerAddress::Mirror.id()
        ]),
    );
    map.insert(
        "assetKinds".to_owned(),
        json!([to_value(AssetKind::Image)?, to_value(AssetKind::Video)?]),
    );
    map.insert(
        "videoEnds".to_owned(),
        json!([
            to_value(VideoEnd::Loop)?,
            to_value(VideoEnd::Hold)?,
            to_value(VideoEnd::Transparent)?
        ]),
    );
    to_text(&value)
}

fn variant_list(variants: &[(i64, &str)]) -> Value {
    Value::Array(
        variants
            .iter()
            .map(|(value, label)| json!({ "value": value, "label": label }))
            .collect(),
    )
}

fn to_value<T: Serialize>(value: T) -> Result<Value, JsError> {
    serde_json::to_value(value).map_err(js_error)
}

// ── Curve and ramp maths ────────────────────────────────────────────────────
//
// Pure functions over the points and stops as JSON. The editors call them per
// pointer move, with a few points each.

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String, JsError> {
    serde_json::to_string(value).map_err(js_error)
}

fn points_arg(text: &str) -> Result<Vec<CurvePoint>, JsError> {
    parse(text, "the curve's points")
}

fn stops_arg(text: &str) -> Result<Vec<RampStop>, JsError> {
    parse(text, "the ramp's stops")
}

fn side_arg(text: &str) -> Result<HandleSide, JsError> {
    match text {
        "left" => Ok(HandleSide::Left),
        "right" => Ok(HandleSide::Right),
        other => Err(js_error(format!("\"{other}\" isn't a handle side"))),
    }
}

#[derive(Serialize)]
struct Indexed<'a> {
    points: &'a [CurvePoint],
    index: usize,
}

fn indexed(points: &[CurvePoint], index: usize) -> Result<String, JsError> {
    to_json(&Indexed { points, index })
}

#[derive(Serialize)]
struct Handles {
    left: Vec2,
    right: Vec2,
}

#[derive(Serialize)]
struct AddedStop<'a> {
    stops: &'a [RampStop],
    stop: &'a RampStop,
}

#[wasm_bindgen(js_name = curveSegments)]
pub fn curve_segments(points: &str) -> Result<String, JsError> {
    to_json(&curve::curve_segments(&points_arg(points)?))
}

#[wasm_bindgen(js_name = segmentPoint)]
pub fn segment_point(segment: &str, t: f64) -> Result<String, JsError> {
    let segment: [Vec2; 4] = parse(segment, "the segment")?;
    to_json(&curve::segment_point(&segment, t))
}

#[wasm_bindgen(js_name = evaluateCurve)]
pub fn evaluate_curve(points: &str, x: f64) -> Result<f64, JsError> {
    Ok(curve::evaluate_curve(&points_arg(points)?, x))
}

#[wasm_bindgen(js_name = pointHandles)]
pub fn point_handles(point: &str) -> Result<String, JsError> {
    let point: CurvePoint = parse(point, "the point")?;
    let (left, right) = point.handles();
    to_json(&Handles { left, right })
}

#[wasm_bindgen(js_name = addCurvePoint)]
pub fn add_curve_point(points: &str, x: f64, y: f64) -> Result<String, JsError> {
    let (next, index) = curve::add_curve_point(&points_arg(points)?, x, y);
    indexed(&next, index)
}

#[wasm_bindgen(js_name = insertCurvePoint)]
pub fn insert_curve_point(points: &str, x: f64) -> Result<String, JsError> {
    let (next, index) = curve::insert_curve_point(&points_arg(points)?, x);
    indexed(&next, index)
}

#[wasm_bindgen(js_name = removeCurvePoint)]
pub fn remove_curve_point(points: &str, index: usize) -> Result<String, JsError> {
    to_json(&curve::remove_curve_point(&points_arg(points)?, index))
}

#[wasm_bindgen(js_name = moveCurvePoint)]
pub fn move_curve_point(points: &str, index: usize, x: f64, y: f64) -> Result<String, JsError> {
    to_json(&curve::move_curve_point(&points_arg(points)?, index, x, y))
}

#[wasm_bindgen(js_name = moveCurveHandle)]
pub fn move_curve_handle(
    points: &str,
    index: usize,
    side: &str,
    offset: &str,
) -> Result<String, JsError> {
    let offset: Vec2 = parse(offset, "the handle's offset")?;
    to_json(&curve::move_curve_handle(
        &points_arg(points)?,
        index,
        side_arg(side)?,
        offset,
    ))
}

#[wasm_bindgen(js_name = setCurvePointKind)]
pub fn set_curve_point_kind(points: &str, index: usize, kind: &str) -> Result<String, JsError> {
    let kind: CurvePointKind = serde_json::from_value(Value::String(kind.to_owned()))
        .map_err(|_| js_error(format!("\"{kind}\" isn't a point kind")))?;
    to_json(&curve::set_curve_point_kind(
        &points_arg(points)?,
        index,
        kind,
    ))
}

#[wasm_bindgen(js_name = flipCurveX)]
pub fn flip_curve_x(points: &str) -> Result<String, JsError> {
    to_json(&curve::flip_curve_x(&points_arg(points)?))
}

#[wasm_bindgen(js_name = flipCurveY)]
pub fn flip_curve_y(points: &str) -> Result<String, JsError> {
    to_json(&curve::flip_curve_y(&points_arg(points)?))
}

/// The curves a user starts from, `{ id, label, points }` each.
#[wasm_bindgen(js_name = curvePresets)]
pub fn curve_presets() -> Result<String, JsError> {
    let presets: Vec<Value> = curve::curve_presets()
        .into_iter()
        .map(|preset| {
            json!({
                "id": preset.id,
                "label": preset.label,
                "points": preset.points,
            })
        })
        .collect();
    to_json(&presets)
}

#[wasm_bindgen(js_name = linearCurve)]
pub fn linear_curve() -> Result<String, JsError> {
    to_json(&curve::linear_curve())
}

/// A colour stop as a ramp evaluates it: position and linear colour.
#[derive(Deserialize)]
struct ColorStopWire {
    position: f64,
    color: Vec4,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModesWire {
    interpolation: i64,
    space: i64,
    hue: i64,
}

#[wasm_bindgen(js_name = addRampStop)]
pub fn add_ramp_stop(stops: &str, position: f64) -> Result<String, JsError> {
    let (next, stop) = ramp::add_ramp_stop(&stops_arg(stops)?, position);
    to_json(&AddedStop {
        stops: &next,
        stop: &stop,
    })
}

#[wasm_bindgen(js_name = newStopPosition)]
pub fn new_stop_position(stops: &str, selected: Option<String>) -> Result<f64, JsError> {
    Ok(ramp::new_stop_position(
        &stops_arg(stops)?,
        selected.as_deref(),
    ))
}

#[wasm_bindgen(js_name = removeRampStop)]
pub fn remove_ramp_stop(stops: &str, id: &str) -> Result<String, JsError> {
    to_json(&ramp::remove_ramp_stop(&stops_arg(stops)?, id))
}

#[wasm_bindgen(js_name = moveRampStop)]
pub fn move_ramp_stop(stops: &str, id: &str, position: f64) -> Result<String, JsError> {
    to_json(&ramp::move_ramp_stop(&stops_arg(stops)?, id, position))
}

#[wasm_bindgen(js_name = flipRamp)]
pub fn flip_ramp(stops: &str) -> Result<String, JsError> {
    to_json(&ramp::flip_ramp(&stops_arg(stops)?))
}

#[wasm_bindgen(js_name = distributeRamp)]
pub fn distribute_ramp(stops: &str) -> Result<String, JsError> {
    to_json(&ramp::distribute_ramp(&stops_arg(stops)?))
}

/// A colour ramp node's stops, sorted and clamped as the node holds them.
#[wasm_bindgen(js_name = colorRampStops)]
pub fn color_ramp_stops(data: &str) -> Result<String, JsError> {
    let data: NodeData = parse(data, "the node's data")?;
    to_json(&nodes::color_ramp_stops(&data))
}

/// The colour (linear RGB and alpha) of a ramp at `x`. `stops` are `{ position, color }`.
#[wasm_bindgen(js_name = evaluateRamp)]
pub fn evaluate_ramp(stops: &str, x: f64, modes: &str) -> Result<String, JsError> {
    let stops: Vec<ColorStopWire> = parse(stops, "the colour stops")?;
    let stops: Vec<RampColorStop> = stops
        .into_iter()
        .map(|s| RampColorStop {
            position: s.position,
            color: s.color,
        })
        .collect();
    let modes: ModesWire = parse(modes, "the ramp's modes")?;
    let modes = RampModes {
        interpolation: modes.interpolation,
        space: modes.space,
        hue: modes.hue,
    };
    to_json(&ramp::evaluate_ramp(&stops, x, modes))
}

// ── Rules on graph data ─────────────────────────────────────────────────────
//
// The model's own rules, asked about one value at a time: the editor shows
// them but decides nothing.

fn zone_kind_from_id(id: Option<&str>) -> Option<ZoneKind> {
    [ZoneKind::Repeat, ZoneKind::Simulation, ZoneKind::Passes]
        .into_iter()
        .find(|kind| Some(kind.id()) == id)
}

#[wasm_bindgen(js_name = isZoneNodeType)]
pub fn is_zone_node_type(node_type: &str) -> bool {
    zones::is_zone_node_type(node_type)
}

/// The id of the kind of zone a node type bounds (`repeat`, `simulation`, `passes`).
#[wasm_bindgen(js_name = zoneKindOf)]
pub fn zone_kind_id_of(node_type: &str) -> Option<String> {
    zones::zone_kind_of(node_type).map(|kind| kind.id().to_owned())
}

#[wasm_bindgen(js_name = keepsTextures)]
pub fn keeps_textures(kind: Option<String>) -> bool {
    zones::keeps_textures(zone_kind_from_id(kind.as_deref()))
}

#[wasm_bindgen(js_name = zoneItems)]
pub fn zone_items(output: &str) -> Result<String, JsError> {
    let output: Option<GraphNode> = parse(output, "the zone's output node")?;
    to_json(&zones::zone_items(output.as_ref()))
}

#[wasm_bindgen(js_name = zoneMaxIterations)]
pub fn zone_max_iterations(input: &str) -> Result<u32, JsError> {
    let input: GraphNode = parse(input, "the zone's input node")?;
    Ok(zones::zone_max_iterations(&input))
}

#[wasm_bindgen(js_name = isInferredItem)]
pub fn is_inferred_item(item: &str) -> Result<bool, JsError> {
    let item: ZoneItem = parse(item, "the zone item")?;
    Ok(zones::is_inferred_item(&item))
}

#[wasm_bindgen(js_name = nextVariantValue)]
pub fn next_variant_value(variants: &str) -> Result<f64, JsError> {
    let variants: Vec<EnumVariant> = parse(variants, "the variants")?;
    Ok(enums::next_variant_value(&variants) as f64)
}

#[wasm_bindgen(js_name = offeredFor)]
pub fn offered_for(variant: &str, ty: Option<String>) -> Result<bool, JsError> {
    let variant: EnumVariant = parse(variant, "the variant")?;
    let ty = wgsl_arg(ty)?;
    Ok(enums::offered_for(&variant, ty))
}

#[wasm_bindgen(js_name = ownerExists)]
pub fn owner_exists(handles: &str, owner: &str) -> Result<bool, JsError> {
    let handles: Vec<GroupHandleDef> = parse(handles, "the handles")?;
    let owner: Option<InputOwner> = parse(owner, "the owner")?;
    Ok(enums::owner_exists(&handles, owner.as_ref()))
}

/// The types a variable's enum is shown for, as WGSL type ids.
#[wasm_bindgen(js_name = variantTypes)]
pub fn variant_types(handle: &str, variable: &str) -> Result<String, JsError> {
    let handle: GroupHandleDef = parse(handle, "the handle")?;
    let variable: TypeVariable = parse(variable, "the type variable")?;
    to_json(&enums::variant_types(&handle, &variable))
}

/// The type a socket has with the bindings of a group node, or null when it's inferred.
#[wasm_bindgen(js_name = boundType)]
pub fn bound_type(
    handle_type: &str,
    variables: &str,
    bindings: &str,
) -> Result<Option<String>, JsError> {
    let handle_type: HandleType = parse(handle_type, "the socket type")?;
    let variables: Vec<TypeVariable> = parse(variables, "the type variables")?;
    let bindings: TypeBindings = parse(bindings, "the bindings")?;
    Ok(types::bound_type(&handle_type, &variables, &bindings).map(|t| t.id().to_owned()))
}

#[wasm_bindgen(js_name = canCompile)]
pub fn can_compile(handle: &str) -> Result<bool, JsError> {
    let handle: GroupHandleDef = parse(handle, "the handle")?;
    Ok(handle.can_compile())
}

/// The input a group's input handle gives its group nodes, as `resolveNodeInputs` writes it.
#[wasm_bindgen(js_name = groupInputDef)]
pub fn group_input_def(handle: &str, variables: &str) -> Result<String, JsError> {
    let handle: GroupHandleDef = parse(handle, "the handle")?;
    let variables: Vec<TypeVariable> = parse(variables, "the type variables")?;
    to_text(&input_def_json(&nodes::group_input_def(&handle, &variables)).map_err(js_error)?)
}

#[wasm_bindgen(js_name = indexSwitchCases)]
pub fn index_switch_cases(data: &str) -> Result<u32, JsError> {
    let data: NodeData = parse(data, "the node's data")?;
    Ok(nodes::index_switch_cases(&data))
}

#[wasm_bindgen(js_name = customSockets)]
pub fn custom_sockets(data: &str) -> Result<String, JsError> {
    let data: NodeData = parse(data, "the node's data")?;
    to_json(&nodes::custom_sockets(&data))
}

#[wasm_bindgen(js_name = mipsProblem)]
pub fn mips_problem(data: &str) -> Result<Option<String>, JsError> {
    let data: NodeData = parse(data, "the node's data")?;
    Ok(nodes::mips_problem(&data))
}

#[wasm_bindgen(js_name = renderItemFormat)]
pub fn render_item_format(item: &str) -> Result<String, JsError> {
    let item: ZoneItem = parse(item, "the render item")?;
    Ok(nodes::render_item_format(&item).id().to_owned())
}

#[wasm_bindgen(js_name = renderItemType)]
pub fn render_item_type(item: &str) -> Result<String, JsError> {
    let item: ZoneItem = parse(item, "the render item")?;
    Ok(nodes::render_item_type(&item).id().to_owned())
}

/// Whether a node's links out are drawn as tags: a reroute that hides them.
#[wasm_bindgen(js_name = hidesLinks)]
pub fn hides_links(node: &str) -> Result<bool, JsError> {
    let node: Option<GraphNode> = parse(node, "the node")?;
    Ok(node.is_some_and(|n| n.is("reroute") && n.data.hide_links == Some(true)))
}

/// The value of an enum setting: the node's own when it's one of the options, else the first option.
#[wasm_bindgen(js_name = settingValue)]
pub fn setting_value(data: &str, setting: &str) -> Result<String, JsError> {
    #[derive(Deserialize)]
    struct Choice {
        value: String,
    }
    #[derive(Deserialize)]
    struct SettingWire {
        key: String,
        options: Vec<Choice>,
    }
    let data: NodeData = parse(data, "the node's data")?;
    let setting: SettingWire = parse(setting, "the setting")?;
    let stored = data.settings.get(&setting.key);
    let chosen = setting
        .options
        .iter()
        .find(|o| stored == Some(&o.value))
        .or_else(|| setting.options.first());
    Ok(chosen.map_or_else(String::new, |o| o.value.clone()))
}

fn wgsl_arg(ty: Option<String>) -> Result<Option<WgslType>, JsError> {
    ty.map(|id| WgslType::from_id(&id).ok_or_else(|| js_error(format!("\"{id}\" isn't a type"))))
        .transpose()
}

// ── Frames ──────────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Copy)]
struct BoxWire {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl From<BoxWire> for Bounds {
    fn from(b: BoxWire) -> Self {
        Bounds {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        }
    }
}

impl From<Bounds> for BoxWire {
    fn from(b: Bounds) -> Self {
        BoxWire {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SizeWire {
    width: f64,
    height: f64,
}

/// A zone's bubble: the box around it, drawn for the frames holding both its boundaries.
#[derive(Deserialize)]
struct BubbleWire {
    input: String,
    output: String,
    #[serde(rename = "box")]
    rect: BoxWire,
}

#[wasm_bindgen(js_name = analyzeFrames)]
pub fn analyze_frames_json(nodes: &str) -> Result<String, JsError> {
    let nodes: Vec<GraphNode> = parse(nodes, "the nodes")?;
    let analysis = analyze_frames(&nodes);
    let frames: Map<String, Value> = analysis
        .frames
        .iter()
        .map(|(id, frame)| {
            let mut descendants: Vec<&String> = frame.descendants.iter().collect();
            descendants.sort();
            (
                id.clone(),
                json!({
                    "id": frame.id,
                    "parent": frame.parent,
                    "depth": frame.depth,
                    "children": frame.children,
                    "descendants": descendants,
                }),
            )
        })
        .collect();
    let frame_of: Map<String, Value> = analysis
        .frame_of
        .iter()
        .map(|(node, frame)| (node.clone(), json!(frame)))
        .collect();
    to_json(&json!({ "frames": frames, "frameOf": frame_of }))
}

/// The box of every frame, by id. `rects` gives each node's box, `headers` each
/// frame's header size; `bubbles` are the zone bubbles a frame encloses.
#[wasm_bindgen(js_name = frameRects)]
pub fn frame_rects_json(
    nodes: &str,
    rects: &str,
    headers: &str,
    bubbles: &str,
) -> Result<String, JsError> {
    let nodes: Vec<GraphNode> = parse(nodes, "the nodes")?;
    let rects: FxHashMap<String, BoxWire> = parse(rects, "the node boxes")?;
    let headers: FxHashMap<String, SizeWire> = parse(headers, "the frame headers")?;
    let bubbles: Vec<BubbleWire> = parse(bubbles, "the zone bubbles")?;
    let analysis = analyze_frames(&nodes);
    let boxes = frame_rects(
        &analysis,
        |id| rects.get(id).copied().map(Bounds::from),
        |id| {
            headers.get(id).map_or(EMPTY_FRAME_SIZE, |h| FrameSize {
                width: h.width,
                height: h.height,
            })
        },
        |id| {
            let Some(inside) = analysis.frames.get(id).map(|f| &f.descendants) else {
                return Vec::new();
            };
            bubbles
                .iter()
                .filter(|b| inside.contains(&b.input) && inside.contains(&b.output))
                .map(|b| Bounds::from(b.rect))
                .collect()
        },
    );
    let by_id: BTreeMap<String, BoxWire> = boxes
        .into_iter()
        .map(|(id, b)| (id, BoxWire::from(b)))
        .collect();
    to_json(&by_id)
}

/// The box enclosing every given box, or null for none.
#[wasm_bindgen(js_name = unionOf)]
pub fn union_of_json(boxes: &str) -> Result<String, JsError> {
    let boxes: Vec<BoxWire> = parse(boxes, "the boxes")?;
    let bounds: Vec<Bounds> = boxes.into_iter().map(Bounds::from).collect();
    match union_of(&bounds) {
        Some(b) => to_json(&BoxWire::from(b)),
        None => Ok("null".to_owned()),
    }
}

/// A frame's header size, from its label and note, when it isn't measured.
#[wasm_bindgen(js_name = estimateFrameHeader)]
pub fn estimate_frame_header_json(label: &str, note: Option<String>) -> Result<String, JsError> {
    let size = estimate_frame_header(label, note.as_deref());
    to_json(&SizeWire {
        width: size.width,
        height: size.height,
    })
}

// ── Assets and bundles ──────────────────────────────────────────────────────

fn asset_kind_arg(kind: &str) -> Result<AssetKind, JsError> {
    serde_json::from_value(Value::String(kind.to_owned()))
        .map_err(|_| js_error(format!("\"{kind}\" isn't an asset kind")))
}

fn bundle_kind_arg(kind: &str) -> Result<BundleKind, JsError> {
    match kind {
        "project" => Ok(BundleKind::Project),
        "groups" => Ok(BundleKind::Groups),
        other => Err(js_error(format!("\"{other}\" isn't a bundle kind"))),
    }
}

#[wasm_bindgen(js_name = assetFile)]
pub fn asset_file(kind: &str, id: &str, filename: &str) -> Result<String, JsError> {
    Ok(assets::asset_file(asset_kind_arg(kind)?, id, filename))
}

#[wasm_bindgen(js_name = assetHash)]
pub fn asset_hash(bytes: &[u8]) -> String {
    assets::asset_hash(bytes)
}

/// The asset kind a MIME type stands for, or null.
#[wasm_bindgen(js_name = assetKindOf)]
pub fn asset_kind_of(mime: &str) -> Result<Option<String>, JsError> {
    match assets::asset_kind_of(mime) {
        Some(kind) => Ok(Some(
            serde_json::to_value(kind)
                .map_err(js_error)?
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )),
        None => Ok(None),
    }
}

#[wasm_bindgen(js_name = assetName)]
pub fn asset_name(filename: &str) -> String {
    assets::asset_name(filename).to_owned()
}

/// A bundle of `kind` holding `json` and files: `paths` a JSON list of bundle
/// paths, `lengths` each file's byte count, `data` their bytes end to end.
#[wasm_bindgen(js_name = packBundle)]
pub fn pack_bundle(
    kind: &str,
    json: &str,
    paths: &str,
    lengths: &[u32],
    data: &[u8],
) -> Result<Vec<u8>, JsError> {
    let paths: Vec<String> = parse(paths, "the bundle's paths")?;
    if paths.len() != lengths.len() {
        return Err(js_error("each file needs one length"));
    }
    let mut files = Vec::with_capacity(paths.len());
    let mut at = 0usize;
    for (path, length) in paths.iter().zip(lengths) {
        let end = at + *length as usize;
        let bytes = data
            .get(at..end)
            .ok_or_else(|| js_error("the files' lengths exceed their data"))?;
        files.push((path.as_str(), bytes));
        at = end;
    }
    assets::pack_bundle(bundle_kind_arg(kind)?, json, files).map_err(js_error)
}

/// A bundle read from bytes, its files held until the editor takes them.
#[wasm_bindgen]
pub struct Bundle {
    inner: shader_graph::assets::Bundle,
}

#[wasm_bindgen(js_name = unpackBundle)]
pub fn unpack_bundle(bytes: &[u8], kind: &str) -> Result<Bundle, JsError> {
    let inner = assets::unpack_bundle(bytes, bundle_kind_arg(kind)?).map_err(js_error)?;
    Ok(Bundle { inner })
}

#[wasm_bindgen]
impl Bundle {
    /// The bundle's JSON: a project's, or a groups bundle's.
    #[wasm_bindgen(getter)]
    pub fn json(&self) -> String {
        self.inner.json.clone()
    }

    /// The bytes of the file at a bundle path, if the bundle has one.
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.inner.files.get(path).cloned()
    }

    /// The assets (a JSON list of `Asset`s) whose files aren't what they say they are.
    pub fn altered(&self, assets_json: &str) -> Result<String, JsError> {
        let assets: Vec<shader_graph::assets::Asset> = parse(assets_json, "the assets")?;
        let verified = assets::verified_files(self.inner.clone(), &assets);
        to_json(&verified.altered)
    }
}

/// The JSON of a groups bundle, read as the editor imports it:
/// `{ ok: true, value }`, or `{ ok: false, error }` with the error's kind and details.
#[wasm_bindgen(js_name = parseGroups)]
pub fn parse_groups_json(text: &str) -> Result<String, JsError> {
    match parse_groups(text) {
        Ok(groups) => to_json(&json!({ "ok": true, "value": groups })),
        Err(error) => to_json(&json!({ "ok": false, "error": load_error_json(&error) })),
    }
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

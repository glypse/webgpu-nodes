//! The core's WebAssembly bindings: the model the editor edits, the frame
//! programs the runtime evaluates per frame, and the static data it imports.
//!
//! Everything crosses as JSON strings, typed arrays, or handles to what stays
//! in the core (frame programs). Errors are JS errors
//! carrying the Rust message.

use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::rc::Rc;

use frame_ir::{FIXED_INPUTS, InputSlot};
use graph_math::curve::{self, CurvePoint, CurvePointKind, HandleSide, Vec2};
use graph_math::ramp::{self, RampColorStop, RampModes, RampStop, Vec4};
use player_core::clock::{Clock, Timing};
use player_core::player::{FrameInputs, Player, error_text};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};
use shader_graph::archive;
use shader_graph::assets::{self, AssetKind, BundleKind, VideoEnd};
use shader_graph::codegen::{ShaderOptions, plan_key, plan_uniform_inputs, to_player_plan_lowered};
use shader_graph::evaluate::EvalOptions;
use shader_graph::frame::{
    FRAME_SLOT_WIDTH, FrameProgram, FrameRef, frame_dependencies, locate_value, loop_bodies,
    lower_frame,
};
use shader_graph::graph::queries::{
    CachedPlan, Query, QueryError, input_def_json, project_json_text,
};
use shader_graph::graph::{
    Bounds, EMPTY_FRAME_SIZE, LAYOUT_FRAME, Size as FrameSize, analyze_frames,
    estimate_frame_header, frame_rects, load_error_json, parse_groups, union_of,
};
use shader_graph::graph::{
    FrameTint, GraphModel, GraphNode, GraphProject, IdSource, MAX_ASSET_SIDE, MAX_ASSETS,
    MAX_BUNDLE_BYTES, MAX_CASES, MAX_CHAIN_LENGTH, MAX_CODE_LENGTH, MAX_DEFINITIONS,
    MAX_EDGES_PER_DOCUMENT, MAX_GROUP_DEPTH, MAX_ID_LENGTH, MAX_JSON_BYTES, MAX_LABEL_LENGTH,
    MAX_LIST_LENGTH, MAX_NODES_PER_DOCUMENT, MAX_NOTE_LENGTH, MAX_PASS_ITERATIONS,
    MAX_PROJECT_NODES, static_data,
};
use shader_graph::library;
use shader_graph::node_tables;
use shader_graph::nodes::DYNAMIC_NODE_TYPES;
use shader_graph::nodes::cpu::Lanes;
use shader_graph::nodes::{RAMP_HUE, RAMP_INTERPOLATION, RAMP_SPACE};
use shader_graph::passes::{MAX_COLOR_ATTACHMENT_BYTES, MAX_COLOR_ATTACHMENTS, TextureFormat};
use shader_graph::types::NodeWidget;
use shader_graph::types::{
    EnumVariant, GroupHandleDef, HandleType, InputOwner, NodeData, SOCKET_TYPES, ScalarKind,
    TypeBindings, TypeVariable, ZoneItem,
};
use shader_graph::types::{SamplerAddress, SamplerFilter, WgslType};
use shader_graph::zones::{DEFAULT_MAX_ITERATIONS, ZoneKind};
use shader_graph::{enums, nodes, types, zones};
use wasm_bindgen::prelude::*;

// talc, the player binary's allocator, slows down with every edit in the core's large heap.
const _: () = assert!(!player_core::OWN_ALLOCATOR);

/// A plan allocates millions of small blocks: with these lists it is made faster than with
/// dlmalloc alone (measured in `docs/plans/faster-edits.md`, idea 8).
#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOCATOR: size_class_alloc::SizeClasses<std::alloc::System> =
    size_class_alloc::SizeClasses::new(std::alloc::System);

mod audio;
mod color;
mod group_text_analysis;
mod menu;
mod recording;

fn js_error(message: impl std::fmt::Display) -> JsError {
    JsError::new(&message.to_string())
}

/// The fixtures of one node table (`fixtures/nodes/<node>.json`), as a JSON array.
#[wasm_bindgen(js_name = nodeFixtures)]
pub fn node_fixtures(table_json: &str) -> Result<String, JsError> {
    let table = node_tables::parse(table_json).map_err(js_error)?;
    let fixtures = node_tables::expand(&table).map_err(js_error)?;
    serde_json::to_string(&fixtures).map_err(js_error)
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
    text_reads: std::cell::RefCell<Option<group_text_analysis::TextReads>>,
    rebuilds: group_text::edit::Rebuilds,
    /// The serials of the passes in the last plan `render_plan_parts` gave out, which the front end holds.
    shared_passes: std::cell::RefCell<std::collections::HashSet<u64>>,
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
            model: GraphModel::with_ids_replacing_reached(project, ids, &[]),
            text_reads: std::cell::RefCell::new(None),
            rebuilds: group_text::edit::Rebuilds::default(),
            shared_passes: std::cell::RefCell::new(std::collections::HashSet::new()),
        })
    }

    /// Applies a `{ kind, args }` command; returns `{ result, patch }`.
    pub fn apply(&mut self, command_json: &str) -> Result<String, JsError> {
        let applied = self.model.apply_json(command_json).map_err(js_error)?;
        applied.to_json_text().map_err(js_error)
    }

    /// Answers a `{ kind, args }` read; see `shader_graph::graph::queries`.
    pub fn query(&mut self, query_json: &str) -> Result<String, JsError> {
        let query: Query = serde_json::from_str(query_json)
            .map_err(|e| js_error(QueryError::Invalid(e.to_string())))?;
        self.model.query_text(&query).map_err(js_error)
    }

    /// The errors of a group text edit at the group `path_json` (a JSON array of
    /// group ids; `[]` for the root), or its notes when it compiles. Applies nothing.
    #[wasm_bindgen(js_name = groupTextCheck)]
    pub fn group_text_check(&self, text: &str, path_json: &str) -> Result<String, JsError> {
        let path: Vec<String> = parse(path_json, "path")?;
        let check = group_text::edit::check(text, &self.model, &path);
        to_text(&check.to_json())
    }

    /// Applies a group text edit at `path_json` as one undo step. On a text error
    /// nothing is applied and the answer is `{ ok: false, errors, notes }`; on success
    /// `{ ok: true, result, patch, report, notes }`.
    #[wasm_bindgen(js_name = groupTextApply)]
    pub fn group_text_apply(&mut self, text: &str, path_json: &str) -> Result<String, JsError> {
        let path: Vec<String> = parse(path_json, "path")?;
        match group_text::edit::apply(text, &mut self.model, &path) {
            Ok(applied) => {
                let mut out = applied.to_json().map_err(js_error)?;
                out["ok"] = Value::Bool(true);
                to_text(&out)
            }
            Err(group_text::edit::ApplyError::Text(errors)) => {
                let errors: Vec<Value> = errors.iter().map(group_text::Error::to_json).collect();
                to_text(&json!({ "ok": false, "errors": errors, "notes": [] }))
            }
            Err(group_text::edit::ApplyError::Command(error)) => Err(js_error(error)),
        }
    }

    /// Completions at the UTF-16 `offset` of `text` for an edit at `path_json`, as a
    /// JSON array of `{ label, kind, detail? }`.
    #[wasm_bindgen(js_name = groupTextCompletions)]
    pub fn group_text_completions(
        &self,
        text: &str,
        offset: u32,
        path_json: &str,
    ) -> Result<String, JsError> {
        let path: Vec<String> = parse(path_json, "path")?;
        let Some(byte) = group_text::complete::byte_offset(text, offset as usize) else {
            return to_text(&json!([]));
        };
        let items = group_text::complete::complete(text, byte, &self.model, &path);
        to_text(&Value::Array(items.iter().map(|c| c.to_json()).collect()))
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

    /// The project's own definitions, by key: those that aren't the standard library's, which
    /// `libraryKeys` names and `libraryDefinition` gives. A mirror starts from these and the
    /// library's keys, not from the saved project.
    #[wasm_bindgen(js_name = definitionsJson)]
    pub fn definitions_json(&self) -> Result<String, JsError> {
        let definitions = &self.model.project().definitions;
        map_json(
            definitions
                .iter()
                .filter(|(key, _)| !definitions.is_librarys(key)),
        )
    }

    /// The keys of the standard library's own documents the project holds, in its order.
    #[wasm_bindgen(js_name = libraryKeys)]
    pub fn library_keys(&self) -> Result<String, JsError> {
        let definitions = &self.model.project().definitions;
        let keys: Vec<&String> = definitions
            .iter()
            .map(|(key, _)| key)
            .filter(|key| definitions.is_librarys(key))
            .collect();
        serde_json::to_string(&keys).map_err(js_error)
    }

    /// Whether an Audio In of the project is set to the microphone.
    #[wasm_bindgen(js_name = usesMicrophone)]
    pub fn uses_microphone(&self) -> bool {
        shader_graph::frame::uses_microphone(self.model.project())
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
                        .enumerate()
                        .map(|(at, (value, label))| {
                            shader_graph::graph::static_data::option_json(setting, at, value, label)
                        })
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
            Some(NodeWidget::Camera) => json!({ "kind": "camera" }),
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
                glsl: options.glsl,
                uniform_scopes: options.uniform_scopes,
                interface_only: options.interface_only,
                no_folding: options.no_folding,
                no_hoisting: options.no_hoisting,
            })
            .map_err(js_error)
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct PlanOptions {
    uniform_scopes: Vec<String>,
    interface_only: bool,
    glsl: bool,
    no_folding: bool,
    no_hoisting: bool,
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
    /// The lowered program, which holds the loops, textures, blocks, live values and uniforms of its inputs.
    compiled: Rc<frame_ir::Program>,
}

impl ProgramInner {
    fn new(source: ProgramSource) -> Result<Self, JsError> {
        let compiled = match &source {
            ProgramSource::Plan(plan) => plan.lowered_frame().map_err(js_error)?,
            ProgramSource::Own(program) => {
                Rc::new(lower_frame(program, &loop_bodies(program)).map_err(js_error)?)
            }
        };
        Ok(Self { source, compiled })
    }

    fn program(&self) -> &FrameProgram {
        match &self.source {
            ProgramSource::Plan(plan) => &plan.plan.frame,
            ProgramSource::Own(program) => program,
        }
    }

    fn input_length(&self) -> usize {
        FIXED_INPUTS
            + self.compiled.loops.len()
            + 3 * self.compiled.textures.len()
            + self.compiled.blocks.len()
            + self.compiled.live.len()
            + self
                .compiled
                .uniforms
                .iter()
                .map(|(_, c)| usize::from(*c))
                .sum::<usize>()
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

    pub fn frame(&self) -> Result<FrameProgramHandle, JsError> {
        Ok(FrameProgramHandle {
            inner: Rc::new(ProgramInner::new(ProgramSource::Plan(self.plan.clone()))?),
        })
    }

    /// The frame program's JSON: the part of the plan that `takeJson` doesn't carry.
    #[wasm_bindgen(js_name = frameJson)]
    pub fn frame_json(&self) -> Result<String, JsError> {
        serde_json::to_string(&self.plan.plan.frame).map_err(js_error)
    }
}

#[wasm_bindgen]
impl Core {
    /// The render plan for `options_json`: the `renderPlan` query's answer, and its frame program.
    /// `whole` writes every pass in full, as the text the plan's fixtures key on. Otherwise a pass
    /// the front end got in the last plan given out this way is written as `{"kept":serial}`, and the
    /// rest carry their `serial`: the front end keeps the passes it has (see `forgetPasses`).
    #[wasm_bindgen(js_name = renderPlanParts)]
    pub fn render_plan_parts(
        &self,
        options_json: &str,
        whole: bool,
    ) -> Result<RenderPlanParts, JsError> {
        let options: PlanOptions = parse(options_json, "the plan options")?;
        let options = ShaderOptions {
            glsl: options.glsl,
            uniform_scopes: options.uniform_scopes,
            interface_only: options.interface_only,
            no_folding: options.no_folding,
            no_hoisting: options.no_hoisting,
        };
        if whole {
            let (plan, json) = self.model.render_plan_text(&options).map_err(js_error)?;
            return Ok(RenderPlanParts { json, plan });
        }
        let (plan, json, serials) = self
            .model
            .render_plan_shared_text(&options, &self.shared_passes.borrow())
            .map_err(js_error)?;
        *self.shared_passes.borrow_mut() = serials.into_iter().collect();
        Ok(RenderPlanParts { json, plan })
    }

    /// Forgets the passes the front end holds, so the next plan is written whole: for a front end
    /// that failed to take the last plan given out.
    #[wasm_bindgen(js_name = forgetPasses)]
    pub fn forget_passes(&self) {
        self.shared_passes.borrow_mut().clear();
    }

    /// Drops the plan the core let go of last: called when the caller is idle, after its answers.
    #[wasm_bindgen(js_name = releaseRetiredPlan)]
    pub fn release_retired_plan(&self) {
        self.model.release_retired_plan();
    }
}

#[wasm_bindgen]
impl RenderPlanParts {
    /// The player of the plan (`player-core`): its own textures, uniforms and simulation state.
    pub fn player(&self) -> Result<PlayerCore, JsError> {
        let program = self.plan.lowered_frame().map_err(js_error)?;
        let plan = to_player_plan_lowered(&self.plan.plan, &program).map_err(js_error)?;
        let inner = Player::load(plan, program).map_err(|code| js_error(error_text(code)))?;
        Ok(PlayerCore { inner })
    }
}

/// A plan's player, as `player-core` runs it: the same API as its raw exports. Frames
/// are recorded into linear memory, read through the views the accessors give.
#[wasm_bindgen(js_name = PlayerCore)]
pub struct PlayerCore {
    inner: Player,
}

#[wasm_bindgen(js_class = PlayerCore)]
impl PlayerCore {
    /// Another player of the same plan, with its own textures, uniforms and simulation state.
    pub fn fork(&self) -> PlayerCore {
        PlayerCore {
            inner: self.inner.fork(),
        }
    }

    #[wasm_bindgen(js_name = setCanvas)]
    pub fn set_canvas(
        &mut self,
        width: u32,
        height: u32,
        max_dimension: u32,
        block_alignment: u32,
    ) {
        self.inner.set_canvas(width, height);
        self.inner.set_limits(max_dimension, block_alignment);
    }

    #[wasm_bindgen(js_name = setMedia)]
    pub fn set_media(&mut self, asset: u32, width: u32, height: u32, duration: f64) {
        self.inner.set_media(
            asset,
            player_core::player::MediaInfo {
                width,
                height,
                duration,
            },
        );
    }

    /// Reports the decoded samples of an asset's video, as `values` triples of sample id, start and
    /// end in seconds, in order.
    #[wasm_bindgen(js_name = setMediaSamples)]
    pub fn set_media_samples(&mut self, asset: u32, values: &[f64]) {
        self.inner
            .set_media_samples(asset, player_core::video_samples(values));
    }

    /// Draws the frame into the format numbered `format` in `player_plan::Format::ALL`; the target is made again.
    #[wasm_bindgen(js_name = setTargetFormat)]
    pub fn set_target_format(&mut self, format: u32) -> Result<(), JsError> {
        let format = player_plan::Format::ALL
            .get(format as usize)
            .ok_or_else(|| js_error("an unknown texture format"))?;
        self.inner.set_target_format(*format);
        Ok(())
    }

    /// Sets the uniforms from `json`, an array of `[name, components]` with components as numbers; with `update`, only the named ones change.
    #[wasm_bindgen(js_name = setUniforms)]
    pub fn set_uniforms(&mut self, json: &str, update: bool) -> Result<(), JsError> {
        let values: Vec<(String, Vec<f64>)> = parse(json, "the uniforms")?;
        if update {
            self.inner.update_uniforms(values);
        } else {
            self.inner.set_uniforms(values);
        }
        Ok(())
    }

    /// The plan's asset ids as a JSON array, in the order media requests number them.
    #[wasm_bindgen(js_name = assetNames)]
    pub fn asset_names(&self) -> Result<String, JsError> {
        serde_json::to_string(self.inner.asset_names()).map_err(js_error)
    }

    /// The Block to Frame nodes the frame reads, as a JSON array: `setBlocks` takes their values in this order.
    #[wasm_bindgen(js_name = blockNames)]
    pub fn block_names(&self) -> Result<String, JsError> {
        serde_json::to_string(self.inner.block_names()).map_err(js_error)
    }

    /// The values of the Block to Frame nodes for the next frame, in `blockNames` order.
    #[wasm_bindgen(js_name = setBlocks)]
    pub fn set_blocks(&mut self, values: &[f64]) {
        self.inner.set_blocks(values.to_vec());
    }

    /// The live values the frame reads, as a JSON array of names: `setLive` takes their values in this order.
    #[wasm_bindgen(js_name = liveNames)]
    pub fn live_names(&self) -> Result<String, JsError> {
        serde_json::to_string(self.inner.live_names()).map_err(js_error)
    }

    /// The live values for the next frame, in `liveNames` order. Without a call each is its default.
    #[wasm_bindgen(js_name = setLive)]
    pub fn set_live(&mut self, values: &[f64]) {
        self.inner.set_live(values.to_vec());
    }

    /// The live values the plan reads now, in `liveNames` order: what `setLive` gave, or the defaults.
    #[wasm_bindgen(js_name = liveValues)]
    pub fn live_values(&self) -> Vec<f64> {
        self.inner.live_values().to_vec()
    }

    /// The trackers whose values the plan reads, as a JSON array (`setTracking` numbers them by
    /// their place in it): `{ id, source, kind, hands, body, face, sets, quality, people, gpu }`.
    /// Their smoothing is `trackerSmoothing`.
    pub fn trackers(&self) -> Result<String, JsError> {
        let list: Vec<serde_json::Value> = self
            .inner
            .trackers()
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "source": t.source,
                    "kind": match t.kind {
                        player_plan::TrackerSource::Camera => "camera",
                        player_plan::TrackerSource::Video => "video",
                        player_plan::TrackerSource::Image => "image",
                    },
                    "hands": t.hands,
                    "body": t.body,
                    "face": t.face,
                    "sets": t.sets,
                    "quality": match t.quality {
                        player_plan::TrackerQuality::Lite => "lite",
                        player_plan::TrackerQuality::Full => "full",
                        player_plan::TrackerQuality::Heavy => "heavy",
                    },
                    "people": t.people,
                    "gpu": t.gpu,
                })
            })
            .collect();
        serde_json::to_string(&list).map_err(js_error)
    }

    /// A tracker's smoothing (`trackers` numbers them), from 0 to 1, for the last frame recorded:
    /// NaN before the first frame or for no such tracker.
    #[wasm_bindgen(js_name = trackerSmoothing)]
    pub fn tracker_smoothing(&self, tracker: u32) -> f64 {
        self.inner.tracker_smoothing(tracker)
    }

    /// Each tracker's video seconds and smoothing for a frame with these inputs, in the order of
    /// `trackers`, two numbers each: the seconds (NaN for one that isn't a video or isn't shown)
    /// then the smoothing (NaN where it can't be read). Records nothing.
    #[wasm_bindgen(js_name = trackerSeconds)]
    pub fn tracker_seconds(&mut self, time: f64, delta: f64, frame: f64) -> Vec<f64> {
        let inputs = FrameInputs { time, delta, frame };
        self.inner
            .tracker_seconds(inputs)
            .iter()
            .flat_map(|frame| [frame.seconds, frame.smoothing])
            .collect()
    }

    /// One person's one set of a tracker (`set` is `frame_ir::tracking::Set::index`): its points'
    /// numbers, `Set::stride` each, or none for a set not found. Returns whether they changed.
    #[wasm_bindgen(js_name = setTracking)]
    pub fn set_tracking(&mut self, tracker: u32, person: u32, set: u32, values: &[f32]) -> bool {
        self.inner.set_tracking(tracker, person, set, values)
    }

    /// The block arrays the plan writes, as JSON `{ node, handle, length }`, in the order `setArrays` takes them.
    #[wasm_bindgen(js_name = arraySources)]
    pub fn array_sources(&self) -> Result<String, JsError> {
        let sources: Vec<_> = self
            .inner
            .array_sources()
            .into_iter()
            .map(|(node, handle, length)| json!({ "node": node, "handle": handle, "length": length }))
            .collect();
        to_text(&json!(sources))
    }

    /// The block arrays' values for the next frame, one after another, in `arraySources` order.
    #[wasm_bindgen(js_name = setArrays)]
    pub fn set_arrays(&mut self, values: &[f32]) {
        self.inner.set_arrays(values);
    }

    /// Records the commands of a frame. `present` is 0 for none, 1 for the surface `target`, else the readback texture.
    #[allow(clippy::too_many_arguments)]
    pub fn frame(
        &mut self,
        time: f64,
        delta: f64,
        frame: f64,
        display_p3: bool,
        present: u32,
        target: u32,
        premultiply: bool,
        held: bool,
        exact: bool,
    ) -> Result<(), JsError> {
        let colour = if display_p3 {
            player_core::player::ColourSpace::DisplayP3
        } else {
            player_core::player::ColourSpace::Srgb
        };
        let present =
            player_core::player::present_from_codes(present, target, colour, premultiply, held);
        self.inner
            .frame(
                player_core::player::FrameInputs { time, delta, frame },
                colour,
                present,
                exact,
            )
            .map_err(|code| js_error(error_text(code)))
    }

    /// Where the last frame's commands are in linear memory, as `u32` words.
    #[wasm_bindgen(js_name = commandsPtr)]
    pub fn commands_ptr(&self) -> usize {
        self.inner.commands().as_ptr() as usize
    }

    #[wasm_bindgen(js_name = commandsLen)]
    pub fn commands_len(&self) -> usize {
        self.inner.commands().len()
    }

    /// Where the data region is in linear memory: the uniform blocks, then each frame's blocks.
    #[wasm_bindgen(js_name = dataPtr)]
    pub fn data_ptr(&self) -> usize {
        self.inner.data().as_ptr() as usize
    }

    #[wasm_bindgen(js_name = dataLen)]
    pub fn data_len(&self) -> usize {
        self.inner.data().len()
    }

    /// The texture the last frame drew into, which can be read back once submitted; 0 before a frame.
    pub fn target(&self) -> u32 {
        self.inner.target().unwrap_or(0)
    }

    /// Reports that an asset shows other pixels: `version` differs from the last one reported
    /// whenever they may have changed.
    #[wasm_bindgen(js_name = setMediaVersion)]
    pub fn set_media_version(&mut self, asset: u32, version: u32) {
        self.inner.set_media_version(asset, version);
    }

    /// Runs every draw of every frame, as a timing needs.
    #[wasm_bindgen(js_name = setDrawAll)]
    pub fn set_draw_all(&mut self, draw_all: bool) {
        self.inner.set_draw_all(draw_all);
    }

    /// Draws the passes that only copy a loop's result, instead of handing its texture over: for
    /// tests that compare the two.
    #[wasm_bindgen(js_name = setAlias)]
    pub fn set_alias(&mut self, alias: bool) {
        self.inner.set_alias(alias);
    }

    /// Asks for direct drawing, which a frame presenting to a surface then draws the last pass
    /// into. Returns whether it is on, which needs a plan with a direct pass.
    #[wasm_bindgen(js_name = setDirect)]
    pub fn set_direct(&mut self, direct: bool) -> bool {
        self.inner.set_direct(direct)
    }

    /// Makes the next frame run every draw, after a frame's commands weren't carried out.
    pub fn invalidate(&mut self) {
        self.inner.invalidate();
    }

    /// Makes the next frame recreate every texture, as after a lost context.
    pub fn lost(&mut self) {
        self.inner.lost();
    }

    #[wasm_bindgen(js_name = resetState)]
    pub fn reset_state(&mut self) {
        self.inner.reset_state();
    }
}

/// The project clock: time, delta and frame, driven by the host. It outlives plans.
#[wasm_bindgen(js_name = PlayerClock)]
pub struct PlayerClock {
    inner: Clock,
}

#[wasm_bindgen(js_class = PlayerClock)]
impl PlayerClock {
    #[wasm_bindgen(constructor)]
    pub fn new(fps: f64, realtime: bool) -> PlayerClock {
        PlayerClock {
            inner: Clock::new(Timing { fps, realtime }),
        }
    }

    #[wasm_bindgen(js_name = setTiming)]
    pub fn set_timing(&mut self, fps: f64, realtime: bool) {
        self.inner.set_timing(Timing { fps, realtime });
    }

    /// Advances by `elapsed` seconds; true when a frame is due.
    pub fn tick(&mut self, elapsed: f64) -> bool {
        self.inner.tick(elapsed)
    }

    pub fn drawn(&mut self) {
        self.inner.drawn();
    }

    pub fn seek(&mut self, time: f64) {
        self.inner.seek(time);
    }

    pub fn step(&mut self, frames: f64) {
        self.inner.step(frames as i64);
    }

    /// The time, delta and frame, as `[time, delta, frame]`.
    pub fn read(&self) -> Vec<f64> {
        vec![self.inner.time, self.inner.delta, self.inner.frame as f64]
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
            inner: Rc::new(ProgramInner::new(ProgramSource::Own(program))?),
        })
    }

    /// The input layout of its evaluators (see `FrameEvaluator`): the input
    /// count, loop and texture ids, and uniform names with their component
    /// counts, in input order.
    pub fn layout(&self) -> Result<String, JsError> {
        let inner = &self.inner;
        to_text(&json!({
            "inputs": inner.input_length(),
            "loops": inner.compiled.loops,
            "textures": inner.compiled.textures,
            "blocks": inner.compiled.blocks,
            "live": inner.compiled.live.iter().map(|name| json!({ "name": name, "default": frame_ir::live::default_of(name) })).collect::<Vec<_>>(),
            "uniforms": inner.compiled.uniforms.iter().map(|(name, components)| json!({ "name": name, "components": components })).collect::<Vec<_>>(),
        }))
    }

    /// The program's lowered form as postcard bytes, for the player (`crates/player-core`).
    pub fn binary(&self) -> Result<Vec<u8>, JsError> {
        postcard::to_allocvec(&self.inner.compiled).map_err(js_error)
    }

    /// Where each reference (`FrameRef` JSON array) is in the lowered program, as
    /// `step, register, component` triplets; the component is `u32::MAX` for a whole value.
    pub fn locate(&self, refs_json: &str) -> Result<Vec<u32>, JsError> {
        let refs: Vec<FrameRef> = parse(refs_json, "the frame references")?;
        let mut out = Vec::with_capacity(refs.len() * 3);
        for reference in &refs {
            let place = locate_value(&self.inner.compiled, reference).ok_or_else(|| {
                js_error("a frame reference isn't a value the program computes outside its loops")
            })?;
            out.push(place.step);
            out.push(place.reg);
            out.push(place.component.map_or(u32::MAX, u32::from));
        }
        Ok(out)
    }

    /// The loops and textures the given references read, as `{ loops, textures }`.
    pub fn dependencies(&self, refs_json: &str) -> Result<String, JsError> {
        let refs: Vec<FrameRef> = parse(refs_json, "the frame references")?;
        let deps = frame_dependencies(self.inner.program(), &refs);
        to_text(&json!({
            "loops": deps.loops,
            "textures": deps.textures,
            "blocks": deps.blocks,
            "live": deps.live,
        }))
    }

    /// An evaluator of the program, with no references to evaluate yet.
    pub fn evaluator(&self) -> FrameEvaluator {
        let inner = &self.inner;
        FrameEvaluator {
            run: inner.compiled.run_state(),
            source_slots: inner.compiled.input_slots(),
            sources: Vec::new(),
            located: Vec::new(),
            schedules: Vec::new(),
            picked: Vec::new(),
            program: inner.clone(),
            frame: Vec::new(),
        }
    }
}

/// How many slot sets a `FrameEvaluator` keeps schedules for before starting over.
const SCHEDULE_CACHE: usize = 64;

/// Values of a frame program, all evaluated by one call a frame from inputs,
/// one f32 each, in the order its program's `layout` gives:
/// time, delta, frame, canvas width and height, pass width and height; then
/// each loop's iteration (NaN when it isn't running); then each texture's
/// width, height and mip levels (0 without mips), or a NaN width when its
/// size is unknown; then each uniform's components.
#[wasm_bindgen]
pub struct FrameEvaluator {
    program: Rc<ProgramInner>,
    /// Where each added reference is in the compiled program, by slot.
    located: Vec<frame_ir::Ref>,
    /// Each slot set evaluated so far, with its schedule.
    schedules: Vec<(Vec<u32>, frame_ir::Schedule)>,
    run: frame_ir::Run,
    /// Where each of the program's sources is in the flat inputs.
    source_slots: Vec<InputSlot>,
    sources: Vec<Lanes>,
    picked: Vec<frame_ir::Ref>,
    /// The inputs of the last evaluation that aren't the pass size, loops, or textures.
    frame: Vec<f32>,
}

#[wasm_bindgen]
impl FrameEvaluator {
    /// Adds a reference (`FrameRef` JSON) to what `evaluate` writes; returns its slot.
    /// The reference must be a value the program computes outside its loops.
    pub fn add(&mut self, ref_json: &str) -> Result<usize, JsError> {
        let reference: FrameRef = parse(ref_json, "the frame reference")?;
        let place = locate_value(&self.program.compiled, &reference).ok_or_else(|| {
            js_error("the frame reference isn't a value the program computes outside its loops")
        })?;
        self.located.push(place);
        Ok(self.located.len() - 1)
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
        // The block values and uniforms are frame inputs, so a change to either starts a new frame.
        let frame_base = program.compiled.block_base();
        let same_frame = self.frame.len() == 5 + inputs.len() - frame_base
            && self.frame[..5] == inputs[..5]
            && self.frame[5..] == inputs[frame_base..];
        if !same_frame {
            self.frame.clear();
            self.frame.extend_from_slice(&inputs[..5]);
            self.frame.extend_from_slice(&inputs[frame_base..]);
        }
        self.picked.clear();
        for &slot in slots {
            let place = self
                .located
                .get(slot as usize)
                .copied()
                .ok_or_else(|| js_error(format!("no frame reference in slot {slot}")))?;
            self.picked.push(place);
        }
        frame_ir::Program::source_lanes_into(&self.source_slots, inputs, &mut self.sources);
        let index = match self
            .schedules
            .iter()
            .position(|(key, _)| key.as_slice() == slots)
        {
            Some(index) => index,
            None => {
                if self.schedules.len() >= SCHEDULE_CACHE {
                    self.schedules.clear();
                }
                let schedule = program.compiled.schedule(&self.picked);
                self.schedules.push((slots.to_vec(), schedule));
                self.schedules.len() - 1
            }
        };
        let done = program.compiled.run(
            &mut self.run,
            &self.sources,
            !same_frame,
            &self.schedules[index].1,
            |i, value| {
                if let Some(slot) = out.as_chunks_mut::<FRAME_SLOT_WIDTH>().0.get_mut(i) {
                    frame_ir::write_slot(slot, value);
                }
            },
        );
        if done {
            Ok(())
        } else {
            Err(js_error(
                "a node's value has more components than a register holds",
            ))
        }
    }
}

/// The node types the editor lists, with their sockets and settings.
#[wasm_bindgen(js_name = nodeRegistry)]
pub fn node_registry() -> Result<String, JsError> {
    to_text(&static_data::node_registry_json().map_err(js_error)?)
}

/// The standard library's own definition of `reference`, as every project holds it until it changes it.
#[wasm_bindgen(js_name = libraryDefinition)]
pub fn library_definition(reference: &str) -> Result<String, JsError> {
    let entry = library::entries()
        .iter()
        .find(|entry| entry.reference == reference)
        .ok_or_else(|| js_error(format!("the library has no definition \"{reference}\"")))?;
    serde_json::to_string(&**entry.definition()).map_err(js_error)
}

/// `entries` as a JSON object in their order.
fn map_json<K: Serialize, V: Serialize>(
    entries: impl Iterator<Item = (K, V)>,
) -> Result<String, JsError> {
    let mut out = Vec::new();
    serde_json::Serializer::new(&mut out)
        .collect_map(entries)
        .map_err(js_error)?;
    String::from_utf8(out).map_err(js_error)
}

/// The standard library's current entries, in menu order, each with its
/// widget and the library entries it depends on. Their definitions come from `libraryDefinition`.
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
        if let Some(widget) = &entry.widget {
            map.insert("widget".to_owned(), to_value(widget)?);
        }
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

/// The frameworks a component export can wrap its element in, with what each targets and is tested with.
#[wasm_bindgen(js_name = exportFrameworks)]
pub fn export_frameworks() -> Result<String, JsError> {
    serde_json::to_string(&shader_graph::export::frameworks()).map_err(js_error)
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
        json!(SOCKET_TYPES.map(WgslType::id)),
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
        json!([
            to_value(AssetKind::Image)?,
            to_value(AssetKind::Video)?,
            to_value(AssetKind::Audio)?,
            to_value(AssetKind::Recording)?
        ]),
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
// The model's own rules, asked about one value at a time.

fn zone_kind_from_id(id: Option<&str>) -> Option<ZoneKind> {
    [
        ZoneKind::Repeat,
        ZoneKind::Simulation,
        ZoneKind::Passes,
        ZoneKind::Compute,
    ]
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

#[wasm_bindgen(js_name = hasTextureItems)]
pub fn has_texture_items(kind: Option<String>) -> bool {
    zones::has_texture_items(zone_kind_from_id(kind.as_deref()))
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

/// Builds a group text file into its groups, with no model. `earlier_json` is the
/// `GroupEntry` JSON array of the files built before it, which its groups may call.
/// Answers `{ ok: true, entries, notes }`, or `{ ok: false, errors, notes: [] }` on
/// any error (nothing is built); throws only when `earlier_json` isn't entries.
#[wasm_bindgen(js_name = buildGroupText)]
pub fn build_group_text(text: &str, earlier_json: &str) -> Result<String, JsError> {
    let earlier: Vec<shader_graph::graph::GroupEntry> = parse(earlier_json, "the earlier groups")?;
    match group_text::build_after(text, &earlier) {
        Ok(built) => {
            let notes: Vec<Value> = built.notes.iter().map(group_text::Note::to_json).collect();
            to_text(&json!({ "ok": true, "entries": built.entries, "notes": notes }))
        }
        Err(errors) => {
            let errors: Vec<Value> = errors.iter().map(group_text::Error::to_json).collect();
            to_text(&json!({ "ok": false, "errors": errors, "notes": [] }))
        }
    }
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

/// A zip of files: `paths` a JSON list of relative paths, `lengths` each file's
/// byte count, `data` their bytes end to end.
#[wasm_bindgen(js_name = packZip)]
pub fn pack_zip(paths: &str, lengths: &[u32], data: &[u8]) -> Result<Vec<u8>, JsError> {
    let paths: Vec<String> = parse(paths, "the zip's paths")?;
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
    archive::pack(files).map_err(js_error)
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

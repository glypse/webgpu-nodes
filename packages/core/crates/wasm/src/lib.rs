//! The core's WebAssembly bindings: the model the editor edits, the frame
//! programs the runtime evaluates per frame, and the static data it imports.
//!
//! Everything crosses as JSON strings or typed arrays. Errors are JS errors
//! carrying the Rust message.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};
use shader_graph::assets::{AssetKind, VideoEnd};
use shader_graph::codegen::UniformValue;
use shader_graph::frame::{
    FrameEnv, FrameProgram, FrameRef, FrameSource, InputFrom, evaluate_frame, frame_dependencies,
};
use shader_graph::graph::queries::project_json_text;
use shader_graph::library;
use shader_graph::nodes::DYNAMIC_NODE_TYPES;
use shader_graph::graph::{
    COMMAND_NAMES, FrameTint, GraphModel, GraphProject, IdSource, MAX_ASSET_SIDE, MAX_ASSETS, MAX_BUNDLE_BYTES,
    MAX_CASES, MAX_CHAIN_LENGTH, MAX_CODE_LENGTH, MAX_DEFINITIONS, MAX_EDGES_PER_DOCUMENT,
    MAX_GROUP_DEPTH, MAX_ID_LENGTH, MAX_JSON_BYTES, MAX_LABEL_LENGTH, MAX_LIST_LENGTH,
    MAX_NODES_PER_DOCUMENT, MAX_NOTE_LENGTH, MAX_PASS_ITERATIONS, MAX_PROJECT_NODES, static_data,
};
use shader_graph::passes::{
    MAX_COLOR_ATTACHMENT_BYTES, MAX_COLOR_ATTACHMENTS, Size, TextureFormat,
};
use shader_graph::types::{SamplerAddress, SamplerFilter, WgslType};
use wasm_bindgen::prelude::*;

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
        let command: Value = parse(command_json, "the command")?;
        let applied = self.model.apply(&command).map_err(js_error)?;
        to_text(&applied.to_json().map_err(js_error)?)
    }

    /// Answers a `{ kind, args }` read; see `shader_graph::graph::queries`.
    pub fn query(&mut self, query_json: &str) -> Result<String, JsError> {
        let query: Value = parse(query_json, "the query")?;
        self.model.query_text(&query).map_err(js_error)
    }

    /// The saved project, as the editor writes it.
    #[wasm_bindgen(js_name = projectJson)]
    pub fn project_json(&self) -> Result<String, JsError> {
        project_json_text(&self.model).map_err(js_error)
    }
}

/// The inputs of a frame program's evaluation, one f32 each, in the order
/// `FrameEvaluator::layout` gives:
/// time, delta, frame, canvas width and height, pass width and height; then
/// each loop's iteration (NaN when it isn't running); then each texture's
/// width, height and mip levels (0 without mips), or a NaN width when its
/// size is unknown; then each uniform's components.
#[wasm_bindgen]
pub struct FrameEvaluator {
    program: FrameProgram,
    refs: Vec<FrameRef>,
    loops: Vec<String>,
    textures: Vec<String>,
    uniforms: Vec<(String, usize)>,
}

const FIXED_INPUTS: usize = 7;

#[wasm_bindgen]
impl FrameEvaluator {
    /// `program_json` is a frame program as the plans carry it; `refs_json`
    /// lists the values to evaluate, in the order `evaluate` writes them.
    #[wasm_bindgen(constructor)]
    pub fn new(program_json: &str, refs_json: &str) -> Result<FrameEvaluator, JsError> {
        let mut program: FrameProgram = parse(program_json, "the frame program")?;
        program.restore_evaluators().map_err(js_error)?;
        let refs: Vec<FrameRef> = parse(refs_json, "the frame references")?;
        let mut loops = Vec::new();
        let mut textures = Vec::new();
        let mut uniforms: Vec<(String, usize)> = Vec::new();
        for input in program.inputs() {
            let InputFrom::Source { source } = &input.from else {
                continue;
            };
            match source {
                FrameSource::Iteration(id) => push_unique(&mut loops, id),
                FrameSource::TextureSize(id) => push_unique(&mut textures, id),
                FrameSource::Uniform(name) => {
                    if !uniforms.iter().any(|(n, _)| n == name) {
                        uniforms.push((name.clone(), input.ty.components()));
                    }
                }
                FrameSource::Time
                | FrameSource::Delta
                | FrameSource::Frame
                | FrameSource::Canvas
                | FrameSource::PassSize => {}
            }
        }
        Ok(FrameEvaluator {
            program,
            refs,
            loops,
            textures,
            uniforms,
        })
    }

    /// The input layout: loop and texture ids, and uniform names with their
    /// component counts, in input order.
    pub fn layout(&self) -> Result<String, JsError> {
        to_text(&json!({
            "inputs": self.input_length(),
            "loops": self.loops,
            "textures": self.textures,
            "uniforms": self.uniforms.iter().map(|(name, components)| json!({ "name": name, "components": components })).collect::<Vec<_>>(),
        }))
    }

    /// Evaluates the references for one frame from `inputs` (see the type's docs): their values, flattened.
    pub fn evaluate(&mut self, inputs: &[f32]) -> Result<Vec<f32>, JsError> {
        let expected = self.input_length();
        if inputs.len() != expected {
            return Err(js_error(format!(
                "expected {expected} inputs, got {}",
                inputs.len()
            )));
        }
        let iterations: BTreeMap<&str, f64> = self
            .loops
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), f64::from(inputs[FIXED_INPUTS + i])))
            .collect();
        let texture_base = FIXED_INPUTS + self.loops.len();
        let sizes: BTreeMap<&str, (Size, Option<u32>)> = self
            .textures
            .iter()
            .enumerate()
            .filter(|(i, _)| !inputs[texture_base + 3 * i].is_nan())
            .map(|(i, id)| {
                let at = texture_base + 3 * i;
                let size = Size {
                    width: inputs[at].round() as u32,
                    height: inputs[at + 1].round() as u32,
                };
                let levels = inputs[at + 2].round() as u32;
                (id.as_str(), (size, (levels > 0).then_some(levels)))
            })
            .collect();
        let mut uniforms = Vec::with_capacity(self.uniforms.len());
        let mut at = texture_base + 3 * self.textures.len();
        for (name, components) in &self.uniforms {
            let values = inputs[at..at + components].to_vec();
            uniforms.push((name.clone(), UniformValue(values)));
            at += components;
        }
        let iteration = |id: &str| iterations.get(id).copied().filter(|v| !v.is_nan());
        let texture_size = |id: &str| sizes.get(id).copied();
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
        Ok(evaluate_frame(&self.program, env, &self.refs))
    }

    /// The loops and textures the given references read, as `{ loops, textures }`.
    pub fn dependencies(&self, refs_json: &str) -> Result<String, JsError> {
        let refs: Vec<FrameRef> = parse(refs_json, "the frame references")?;
        let deps = frame_dependencies(&self.program, &refs);
        to_text(&json!({
            "loops": deps.loops,
            "textures": deps.textures,
        }))
    }
}

impl FrameEvaluator {
    fn input_length(&self) -> usize {
        FIXED_INPUTS
            + self.loops.len()
            + 3 * self.textures.len()
            + self.uniforms.iter().map(|(_, c)| c).sum::<usize>()
    }
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|known| known == id) {
        list.push(id.to_owned());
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
        map.insert("definition".to_owned(), to_value(&entry.definition));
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
    map.insert("commandKinds".to_owned(), json!(COMMAND_NAMES));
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
        json!([to_value(AssetKind::Image), to_value(AssetKind::Video)]),
    );
    map.insert(
        "videoEnds".to_owned(),
        json!([
            to_value(VideoEnd::Loop),
            to_value(VideoEnd::Hold),
            to_value(VideoEnd::Transparent)
        ]),
    );
    to_text(&value)
}

fn to_value<T: Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

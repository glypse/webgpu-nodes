//! The core's WebAssembly bindings: the model the editor edits, the frame
//! programs the runtime evaluates per frame, and the static data it imports.
//!
//! Everything crosses as JSON strings or typed arrays. Errors are JS errors
//! carrying the Rust message.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use shader_graph::codegen::UniformValue;
use shader_graph::frame::{
    FrameEnv, FrameProgram, FrameRef, FrameSource, InputFrom, evaluate_frame, frame_dependencies,
};
use shader_graph::graph::queries::project_json_text;
use shader_graph::graph::{GraphModel, GraphProject, IdSource, static_data};
use shader_graph::passes::Size;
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
        let answer = self.model.query(&query).map_err(js_error)?;
        to_text(&answer)
    }

    /// A document as saved, by definition key (`__root__` for the root); `null` if there is none.
    pub fn document(&self, reference: &str) -> Result<String, JsError> {
        match self.model.project().document(reference) {
            Some(doc) => serde_json::to_string(doc).map_err(js_error),
            None => Ok("null".to_owned()),
        }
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
/// width, height and mip levels (0 without mips); then each uniform's
/// components.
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

    /// Evaluates the references for one frame from `inputs` (see the type's docs) into `out`.
    pub fn evaluate(&mut self, inputs: &[f32], out: &mut [f32]) -> Result<(), JsError> {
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
        let values = evaluate_frame(&self.program, env, &self.refs);
        if values.len() != out.len() {
            return Err(js_error(format!(
                "the references give {} values, out holds {}",
                values.len(),
                out.len()
            )));
        }
        out.copy_from_slice(&values);
        Ok(())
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

/// The standard library's current entries, in menu order.
#[wasm_bindgen(js_name = standardLibrary)]
pub fn standard_library() -> Result<String, JsError> {
    to_text(&static_data::standard_library_json())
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
    to_text(&static_data::limits_json())
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

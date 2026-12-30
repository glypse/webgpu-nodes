//! `project.bin`: the player's plan and frame program (postcard), the render
//! plan's shaders and layouts (JSON), and the export's metadata (JSON), in the
//! container `player_plan::file` defines. The container is then shrunk (see
//! `project_minify.rs`) and carries its own magic, `WGNZ`.

use std::collections::BTreeMap;

use player_plan::file::{META, PLAN, RENDER};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::{AssetFileName, ExportError, Renderer, asset_path};
use crate::codegen::{RenderPlan, render_plan_wire_json, to_player_plan};
use crate::graph::{ColorSpace, GraphProject, TimingSettings};
use crate::passes::TextureFormat;
use crate::props::PropsSchema;

/// The render section as the player reads it. The types are generated for the
/// player (`export_bindings`): `packages/player/src/exported.ts` uses them. Members
/// the editor's wire format carries and the player never reads (a pass's id and
/// reads, a texture's source, the frame's field names) are left out.
#[derive(Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportedPlan {
    resources: Vec<ExportedResource>,
    passes: Vec<ExportedNode>,
    uniforms: BTreeMap<String, ExportedUniform>,
}

/// A resource the player keeps a format for: a transient texture, a state or
/// a loop texture.
#[derive(Deserialize, Serialize, TS)]
#[ts(optional_fields)]
pub struct ExportedResource {
    id: String,
    #[ts(type = "\"transient\" | \"state\" | \"loop\"")]
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<TextureFormat>,
}

/// A plan node. A copy carries nothing the player reads; it only keeps the
/// passes it sits among in order.
#[derive(Deserialize, Serialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ExportedNode {
    Render {
        program: ExportedShader,
        writes: Vec<String>,
    },
    Compute {
        program: ExportedCompute,
    },
    Loop {
        start: Vec<ExportedNode>,
        body: Vec<ExportedNode>,
        next: Vec<ExportedNode>,
    },
    Copy,
}

/// A uniform's value: one number, or its components, as the player's `UniformValue`.
#[derive(Deserialize, Serialize, TS)]
#[serde(transparent)]
#[ts(
    type = "number | [number, number] | [number, number, number] | [number, number, number, number]"
)]
pub struct ExportedUniform(UniformComponents);

/// The components of a uniform, as JSON: a number for one, an array otherwise.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum UniformComponents {
    One(f64),
    Many(Vec<f64>),
}

#[derive(Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(optional_fields)]
pub struct ExportedShader {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    vertex_entry: String,
    fragment_entry: String,
    #[serde(flatten)]
    bindings: ExportedBindings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    glsl: Option<ExportedGlsl>,
}

#[derive(Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(optional_fields)]
pub struct ExportedCompute {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    entry: String,
    #[serde(flatten)]
    bindings: ExportedBindings,
    storage: Vec<ExportedStorage>,
}

/// What a program binds: its uniform blocks, textures, samplers and buffers.
#[derive(Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(optional_fields)]
pub struct ExportedBindings {
    frame: ExportedBlock,
    uniforms: ExportedBlock,
    frame_values: ExportedBlock,
    textures: Vec<ExportedTexture>,
    samplers: Vec<ExportedSampler>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    buffers: Option<Vec<ExportedBuffer>>,
}

#[derive(Deserialize, Serialize, TS)]
pub struct ExportedBlock {
    binding: u32,
    size: u32,
}

#[derive(Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportedTexture {
    binding: u32,
    #[ts(type = "\"float\" | \"unfilterable-float\" | \"sint\" | \"uint\"")]
    sample_type: String,
}

#[derive(Deserialize, Serialize, TS)]
pub struct ExportedSampler {
    binding: u32,
    #[ts(type = "\"nearest\" | \"linear\"")]
    filter: String,
    #[ts(type = "\"clamp\" | \"repeat\" | \"mirror\"")]
    address: String,
}

#[derive(Deserialize, Serialize, TS)]
pub struct ExportedBuffer {
    binding: u32,
    write: bool,
}

#[derive(Deserialize, Serialize, TS)]
pub struct ExportedStorage {
    binding: u32,
    format: TextureFormat,
}

/// A program's GLSL, or why it has none.
#[derive(Deserialize, Serialize, TS)]
#[serde(untagged)]
pub enum ExportedGlsl {
    #[serde(rename_all = "camelCase")]
    Program {
        vertex_source: String,
        fragment_source: String,
        blocks: Vec<ExportedGlslBlock>,
        samplers: Vec<ExportedGlslSampler>,
    },
    Failure {
        error: String,
    },
}

#[derive(Deserialize, Serialize, TS)]
pub struct ExportedGlslBlock {
    binding: u32,
    name: String,
}

#[derive(Deserialize, Serialize, TS)]
pub struct ExportedGlslSampler {
    name: String,
    texture: u32,
    sampler: Option<u32>,
}

/// The render section of `plan` for the renderers asked for.
fn render_section(plan: &RenderPlan, webgpu: bool, webgl2: bool) -> Result<Value, ExportError> {
    let mut render = render_plan_wire_json(plan);
    if !webgpu {
        minify::remove_members(&mut render, "code");
    }
    if !webgl2 {
        minify::remove_members(&mut render, "glsl");
    }
    let mut section: ExportedPlan = serde_json::from_value(render)?;
    section
        .resources
        .retain(|r| matches!(r.kind.as_str(), "transient" | "state" | "loop"));
    Ok(serde_json::to_value(&section)?)
}

#[path = "project_minify.rs"]
mod minify;

/// The metadata section: generated for the player (`exported.ts` uses it).
#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportMeta {
    props: PropsSchema,
    renderers: Vec<Renderer>,
    /// Each asset's file, by its id, relative to `project.bin`.
    assets: BTreeMap<String, String>,
    timing: TimingSettings,
    color_space: ColorSpace,
}

/// The export's `project.bin`, and the plan's trackers as the file names them: their ids are renamed
/// with the rest of the plan, their sources are the project's asset ids.
pub(super) fn file(
    project: &GraphProject,
    plan: &RenderPlan,
    props: &PropsSchema,
    renderers: &[Renderer],
    assets: &[AssetFileName],
) -> Result<(Vec<u8>, Vec<player_plan::Tracker>), ExportError> {
    let (player_plan, program) = to_player_plan(plan)?;
    // The sources are the project's own ids: the export renames them with the rest of the plan.
    let project_sources: Vec<String> = player_plan
        .trackers
        .iter()
        .map(|t| t.source.clone())
        .collect();
    let mut plan_value = serde_json::to_value(&(player_plan, program))?;
    let mut render = render_section(
        plan,
        renderers.contains(&Renderer::Webgpu),
        renderers.contains(&Renderer::Webgl2),
    )?;
    let mut meta = serde_json::to_value(ExportMeta {
        props: props.clone(),
        renderers: renderers.to_vec(),
        assets: assets
            .iter()
            .map(|a| (a.id.clone(), asset_path(&a.file)))
            .collect(),
        timing: project.settings.timing,
        color_space: project.settings.color_space,
    })?;

    minify::strip_shader_text(&mut render);
    // An asset's path names its file, which is not renamed: only its id is.
    let paths = meta
        .as_object_mut()
        .and_then(|m| m.remove("assets"))
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    let names = minify::shorten_names(&mut [&mut plan_value, &mut render, &mut meta]);
    let assets: serde_json::Map<String, Value> = paths
        .into_iter()
        .map(|(id, path)| (names.text(&id), path))
        .collect();
    if let Some(m) = meta.as_object_mut() {
        m.insert("assets".to_owned(), Value::Object(assets));
    }

    let (player_plan, program): (player_plan::Plan, frame_ir::Program) =
        serde_json::from_value(plan_value)?;
    let mut trackers = player_plan.trackers.clone();
    for (tracker, source) in trackers.iter_mut().zip(project_sources) {
        tracker.source = source;
    }
    let plan_bytes = postcard::to_allocvec(&(player_plan, program))?;
    let render_bytes = serde_json::to_vec(&render)?;
    let meta_bytes = serde_json::to_vec(&meta)?;
    let container = player_plan::file::write(&[
        (PLAN, &plan_bytes),
        (RENDER, &render_bytes),
        (META, &meta_bytes),
    ]);
    Ok((minify::compress(&container), trackers))
}

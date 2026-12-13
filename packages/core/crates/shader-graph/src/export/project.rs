//! `project.bin`: the player's plan and frame program (postcard), the render
//! plan's shaders and layouts (JSON), and the export's metadata (JSON), in the
//! container `player_plan::file` defines. The container is then shrunk (see
//! `project_minify.rs`) and carries its own magic, `WGNZ`.

use std::collections::BTreeMap;

use player_plan::file::{META, PLAN, RENDER};
use serde::Serialize;

use super::{AssetFileName, ExportError, Renderer, asset_path};
use crate::codegen::{RenderPlan, render_plan_wire_json, to_player_plan};
use crate::graph::{ColorSpace, GraphProject, TimingSettings};
use crate::props::PropsSchema;

#[path = "project_minify.rs"]
mod minify;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Meta<'a> {
    props: &'a PropsSchema,
    renderers: &'a [Renderer],
    /// Each asset's file, by its id, relative to `project.bin`.
    assets: BTreeMap<&'a str, String>,
    timing: TimingSettings,
    color_space: ColorSpace,
}

pub(super) fn file(
    project: &GraphProject,
    plan: &RenderPlan,
    props: &PropsSchema,
    renderers: &[Renderer],
    assets: &[AssetFileName],
) -> Result<Vec<u8>, ExportError> {
    let (player_plan, program) = to_player_plan(plan)?;
    let mut plan_value = serde_json::to_value(&(player_plan, program))?;
    let mut render = render_plan_wire_json(plan);
    let mut meta = serde_json::to_value(Meta {
        props,
        renderers,
        assets: assets
            .iter()
            .map(|a| (a.id.as_str(), asset_path(&a.file)))
            .collect(),
        timing: project.settings.timing,
        color_space: project.settings.color_space,
    })?;

    if !renderers.contains(&Renderer::Webgpu) {
        minify::remove_members(&mut render, "code");
    }
    if !renderers.contains(&Renderer::Webgl2) {
        minify::remove_members(&mut render, "glsl");
    }
    minify::strip_shader_text(&mut render);
    minify::shorten_names(&mut [&mut plan_value, &mut render, &mut meta]);

    let (player_plan, program): (player_plan::Plan, frame_ir::Program) =
        serde_json::from_value(plan_value)?;
    let plan_bytes = postcard::to_allocvec(&(player_plan, program))?;
    let render_bytes = serde_json::to_vec(&render)?;
    let meta_bytes = serde_json::to_vec(&meta)?;
    let container = player_plan::file::write(&[
        (PLAN, &plan_bytes),
        (RENDER, &render_bytes),
        (META, &meta_bytes),
    ]);
    Ok(minify::compress(&container))
}

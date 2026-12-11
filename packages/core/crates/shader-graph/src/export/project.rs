//! `project.bin`: the player's plan and frame program (postcard), the render
//! plan's shaders and layouts (JSON), and the export's metadata (JSON), in the
//! container `player_plan::file` defines.

use std::collections::BTreeMap;

use player_plan::file::{META, PLAN, RENDER};
use serde::Serialize;

use super::{AssetFileName, ExportError, Renderer};
use crate::codegen::{RenderPlan, render_plan_wire_json, to_player_plan};
use crate::graph::{ColorSpace, GraphProject, TimingSettings};
use crate::props::PropsSchema;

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
    let plan_bytes = postcard::to_allocvec(&(player_plan, program))?;
    let render = serde_json::to_vec(&render_plan_wire_json(plan))?;
    let meta = serde_json::to_vec(&Meta {
        props,
        renderers,
        assets: assets
            .iter()
            .map(|a| (a.id.as_str(), format!("assets/{}", a.file)))
            .collect(),
        timing: project.settings.timing,
        color_space: project.settings.color_space,
    })?;
    Ok(player_plan::file::write(&[
        (PLAN, &plan_bytes),
        (RENDER, &render),
        (META, &meta),
    ]))
}

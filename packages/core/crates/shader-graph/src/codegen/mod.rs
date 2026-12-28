//! WGSL code generation and the program (frame and uniform layout) around it.

mod dependencies;
mod fold;
mod generate;
mod glsl;
mod hash;
mod helpers;
mod lets;
mod literals;
mod plan;
mod player;
mod program;
mod reads;
mod renumber;
mod target;
mod texture_read;
pub(crate) mod uniform_names;
mod wire;

pub use dependencies::*;
pub use generate::*;
pub use glsl::*;
pub use hash::*;
pub use helpers::*;
pub use literals::*;
pub use plan::*;
pub use player::{PlayerPlanError, to_player_plan, to_player_plan_lowered};
pub use program::*;
pub use reads::*;
pub use target::{
    ComputeBuffer, LoopStage, LoopTarget, RenderTextureTarget, ShaderTarget, SimulationStage,
    SimulationTarget,
};
pub use texture_read::*;
pub use uniform_names::{UniformId, UniformNames, UniformTable};
pub use wire::*;

use crate::graph::GraphProject;
use crate::types::TypeResolver;

/// A generated frame: the program drawing it, after the passes it reads from.
#[derive(Clone, Debug)]
pub struct Program {
    /// The pass drawing the frame (the plan's last).
    pub program: Box<ShaderProgram>,
    /// The uniform values of every pass.
    pub uniforms: Vec<(UniformId, UniformValue)>,
    /// The lines of `program`'s code each node's statements are on, by node id.
    pub line_map: std::collections::BTreeMap<String, std::ops::Range<usize>>,
    pub plan: Box<RenderPlan>,
}

/// Generate the program drawing a project's root document.
pub fn generate_program(
    project: &GraphProject,
    resolver: &TypeResolver,
    options: &ShaderOptions,
) -> Result<Program, CodegenError> {
    let plan = generate_render_plan(CodegenGraph { project, resolver }, options)?;
    let target = plan
        .target()
        .ok_or_else(|| CodegenError::Unsupported("the frame has no pass".to_owned()))?;
    let PassProgram::Render(program) = &target.program else {
        return Err(CodegenError::Unsupported(
            "the frame is drawn by a compute pass".to_owned(),
        ));
    };
    Ok(Program {
        program: Box::new(program.clone()),
        uniforms: plan.uniforms.clone(),
        line_map: target.line_map.clone(),
        plan: Box::new(plan),
    })
}

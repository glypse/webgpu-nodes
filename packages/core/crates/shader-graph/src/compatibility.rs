//! Which targets a project runs on, and the nodes keeping it from each.
//!
//! Derived from a render plan's passes, so a node counts when its code is in
//! one. Nodes that don't reach the output have no code there.

use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;
use naga::{DerivativeAxis, DerivativeControl, Expression, Handle, ImageQuery, MathFunction};
use serde::Serialize;

use crate::codegen::{PassDecl, RenderPlan, ResourceDecl, plan_passes, var_name};
use crate::frame::{FrameSource, InputFrom, step_inputs};
use crate::nodes::custom_function_name;

/// What a target draws with, as far as the analysis cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Target {
    #[serde(rename = "webgl2")]
    WebGl2,
    Component,
}

/// A feature of a project that a target lacks.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Requirement {
    /// A pass writes more colour attachments than the target guarantees.
    ColorTargets { count: usize },
    /// A Custom WGSL node calls a built-in the target's shading language lacks, by its WGSL name.
    WgslBuiltin { name: String },
    /// A Custom WGSL node samples one texture with two samplers, which GLSL ES 3.00 can't: a texture is combined with one sampler there.
    TextureSamplers,
    /// A developer node, which only runs in the editor.
    EditorOnly,
    /// The project draws with compute passes, which the `compute` tier of the player runs.
    Compute,
    /// The project runs nodes on the CPU, which the `cpu` tier of the player runs.
    CpuTier,
    /// The project reads audio analysed in the editor, which exports don't carry yet.
    Audio,
}

/// The player binary a project runs in: the base one, with the features the
/// project's tier requirements need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Tier {
    Base,
    Compute,
    Cpu,
    ComputeCpu,
}

impl Tier {
    /// The smallest tier with the features `requirements` name. Requirements
    /// that aren't tier features are ignored.
    pub fn covering(requirements: &[Requirement]) -> Tier {
        let compute = requirements.contains(&Requirement::Compute);
        let cpu = requirements.contains(&Requirement::CpuTier);
        match (compute, cpu) {
            (false, false) => Tier::Base,
            (true, false) => Tier::Compute,
            (false, true) => Tier::Cpu,
            (true, true) => Tier::ComputeCpu,
        }
    }

    /// The tier's name: the element names its binary by it, and the build names its file by it.
    pub fn name(self) -> &'static str {
        match self {
            Tier::Base => "base",
            Tier::Compute => "compute",
            Tier::Cpu => "cpu",
            Tier::ComputeCpu => "compute-cpu",
        }
    }
}

/// The tier requirements of `plan`: compute passes and buffers need the `compute` tier.
pub fn tier_requirements(plan: &RenderPlan) -> Vec<Requirement> {
    let compute = plan_passes(&plan.passes)
        .iter()
        .any(|pass| pass.program.compute().is_some() || !pass.program.buffers().is_empty());
    // A state zone's buffers are copied with no pass of their own.
    let buffers = plan.resources.iter().any(|r| {
        matches!(
            r,
            ResourceDecl::StateBuffer { .. }
                | ResourceDecl::LoopBuffer { .. }
                | ResourceDecl::Tracked { .. }
        )
    });
    if compute || buffers {
        vec![Requirement::Compute]
    } else {
        Vec::new()
    }
}

/// A node of the project: the group instances it is computed through, from the root, then its own id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NodePath {
    pub path: Vec<String>,
    pub node: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Incompatibility {
    pub target: Target,
    pub requirement: Requirement,
    pub nodes: Vec<NodePath>,
}

/// The colour attachments WebGL2 guarantees a draw can write.
const WEBGL2_COLOR_TARGETS: usize = 4;

type Found = IndexMap<(Target, Requirement), Vec<NodePath>>;

/// What keeps `plan`'s passes from each target, in plan order.
pub fn of_plan(plan: &RenderPlan) -> Vec<Incompatibility> {
    let mut found = Found::new();
    for pass in plan.flat_passes() {
        pass_incompatibilities(&mut found, pass);
    }
    for node in &plan.tracked_nodes {
        record(&mut found, Target::WebGl2, Requirement::Compute, node);
        record(&mut found, Target::Component, Requirement::Compute, node);
    }
    for node in audio_nodes(plan) {
        record(&mut found, Target::Component, Requirement::Audio, &node);
    }
    found
        .into_iter()
        .map(|((target, requirement), nodes)| Incompatibility {
            target,
            requirement,
            nodes,
        })
        .collect()
}

fn record(found: &mut Found, target: Target, requirement: Requirement, node: &NodePath) {
    let nodes = found.entry((target, requirement)).or_default();
    if !nodes.contains(node) {
        nodes.push(node.clone());
    }
}

/// The root's block-rate nodes a plan reads: the sources of its arrays and of
/// its frame values reduced from block values.
fn audio_nodes(plan: &RenderPlan) -> Vec<NodePath> {
    let arrays = plan.resources.iter().filter_map(|resource| match resource {
        ResourceDecl::Array { node, .. } => Some(node.clone()),
        _ => None,
    });
    let frame_blocks = plan.frame.steps.iter().flat_map(|step| {
        step_inputs(step).filter_map(|input| match &input.from {
            InputFrom::Source {
                source: FrameSource::Block(id),
            } => Some(id.clone()),
            _ => None,
        })
    });
    let mut seen = std::collections::BTreeSet::new();
    arrays
        .chain(frame_blocks)
        .filter(|id| seen.insert(id.clone()))
        .map(|id| NodePath {
            path: Vec::new(),
            node: id,
        })
        .collect()
}

fn pass_incompatibilities(found: &mut Found, pass: &PassDecl) {
    let count = pass.writes.len();
    if count > WEBGL2_COLOR_TARGETS
        && let Some(node) = &pass.source_node
    {
        record(
            found,
            Target::WebGl2,
            Requirement::ColorTargets { count },
            node,
        );
    }
    // A compute pass needs a node to be reported against: the zone or custom node it came from.
    if (pass.program.compute().is_some() || !pass.program.buffers().is_empty())
        && let Some(node) = &pass.source_node
    {
        record(found, Target::WebGl2, Requirement::Compute, node);
        record(found, Target::Component, Requirement::Compute, node);
    }
    let builtins = custom_builtins(pass.program.code(), &pass.custom_nodes);
    for (node, names) in pass.custom_nodes.iter().zip(builtins) {
        for name in names {
            record(
                found,
                Target::WebGl2,
                Requirement::WgslBuiltin { name },
                node,
            );
        }
    }
    let samples_twice = custom_multi_sampled(pass.program.code(), &pass.custom_nodes);
    for (node, twice) in pass.custom_nodes.iter().zip(samples_twice) {
        if twice {
            record(found, Target::WebGl2, Requirement::TextureSamplers, node);
        }
    }
    for node in &pass.dev_nodes {
        record(found, Target::Component, Requirement::EditorOnly, node);
    }
}

/// For each of `nodes`, the Custom WGSL nodes of a program, the built-ins its
/// function calls that GLSL ES 3.00 lacks.
fn custom_builtins(code: &str, nodes: &[NodePath]) -> Vec<Vec<String>> {
    if nodes.is_empty() {
        return Vec::new();
    }
    let module = match naga::front::wgsl::parse_str(code) {
        Ok(module) => module,
        Err(error) => {
            log::warn!("a pass's shader doesn't parse, so its built-ins aren't checked: {error}");
            return vec![Vec::new(); nodes.len()];
        }
    };
    nodes
        .iter()
        .map(|node| {
            let function = custom_function_name(&var_name(&node.node));
            let mut names: Vec<String> = Vec::new();
            for (_, func) in module
                .functions
                .iter()
                .filter(|(_, f)| f.name.as_deref() == Some(function.as_str()))
            {
                for (_, expression) in func.expressions.iter() {
                    if let Some(name) = unsupported_builtin(expression)
                        && !names.contains(&name)
                    {
                        names.push(name);
                    }
                }
            }
            names
        })
        .collect()
}

/// For each of `nodes`, whether its function samples a texture argument through
/// two different sampler arguments.
fn custom_multi_sampled(code: &str, nodes: &[NodePath]) -> Vec<bool> {
    if nodes.is_empty() {
        return Vec::new();
    }
    let Ok(module) = naga::front::wgsl::parse_str(code) else {
        return vec![false; nodes.len()];
    };
    nodes
        .iter()
        .map(|node| {
            let function = custom_function_name(&var_name(&node.node));
            module
                .functions
                .iter()
                .filter(|(_, f)| f.name.as_deref() == Some(function.as_str()))
                .any(|(_, func)| {
                    let argument = |h: Handle<Expression>| match func.expressions[h] {
                        Expression::FunctionArgument(i) => Some(i),
                        _ => None,
                    };
                    let mut samplers: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
                    for (_, expression) in func.expressions.iter() {
                        if let Expression::ImageSample { image, sampler, .. } = expression
                            && let (Some(texture), Some(sampler)) =
                                (argument(*image), argument(*sampler))
                        {
                            samplers.entry(texture).or_default().insert(sampler);
                        }
                    }
                    samplers.values().any(|s| s.len() > 1)
                })
        })
        .collect()
}

/// The WGSL name of the built-in `expression` calls, if GLSL ES 3.00 lacks it.
///
/// Derived from naga 30's GLSL backend for `Embedded { version: 300 }`. Those
/// it rejects for that version, or writes as a name ES 3.00 doesn't have
/// (`reverseBits` is `bitfieldReverse`, `ldexp` is written as is), are listed.
/// Those it polyfills stay valid and aren't: `fma` (a * b + c), `frexp` and
/// `modf`, the pack and unpack variants it has a fallback for, and the
/// integer bit counts. Fine and coarse derivatives are listed because naga
/// drops the control on ES 3.00 and computes the coarse one.
fn unsupported_builtin(expression: &Expression) -> Option<String> {
    let name = match expression {
        Expression::Math {
            fun: MathFunction::ReverseBits,
            ..
        } => "reverseBits",
        Expression::Math {
            fun: MathFunction::Ldexp,
            ..
        } => "ldexp",
        Expression::Math {
            fun: MathFunction::Pack4x8snorm,
            ..
        } => "pack4x8snorm",
        Expression::Math {
            fun: MathFunction::Pack4x8unorm,
            ..
        } => "pack4x8unorm",
        Expression::ImageQuery {
            query: ImageQuery::NumLevels,
            ..
        } => "textureNumLevels",
        Expression::ImageQuery {
            query: ImageQuery::NumSamples,
            ..
        } => "textureNumSamples",
        Expression::ImageSample {
            gather: Some(_),
            depth_ref: Some(_),
            ..
        } => "textureGatherCompare",
        Expression::ImageSample {
            gather: Some(_),
            offset: Some(_),
            ..
        } => "textureGather",
        Expression::Derivative {
            axis,
            ctrl: ctrl @ (DerivativeControl::Fine | DerivativeControl::Coarse),
            ..
        } => return Some(derivative_name(*axis, *ctrl)),
        _ => return None,
    };
    Some(name.to_owned())
}

fn derivative_name(axis: DerivativeAxis, ctrl: DerivativeControl) -> String {
    let base = match axis {
        DerivativeAxis::X => "dpdx",
        DerivativeAxis::Y => "dpdy",
        DerivativeAxis::Width => "fwidth",
    };
    let suffix = match ctrl {
        DerivativeControl::Fine => "Fine",
        DerivativeControl::Coarse => "Coarse",
        DerivativeControl::None => "",
    };
    format!("{base}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_needing_nothing_picks_the_base_tier() {
        assert_eq!(Tier::covering(&[]), Tier::Base);
        let built_in = Requirement::WgslBuiltin {
            name: "reverseBits".to_owned(),
        };
        assert_eq!(Tier::covering(&[built_in]), Tier::Base);
    }

    #[test]
    fn each_tier_requirement_picks_the_tier_that_has_it() {
        assert_eq!(Tier::covering(&[Requirement::Compute]), Tier::Compute);
        assert_eq!(Tier::covering(&[Requirement::CpuTier]), Tier::Cpu);
        assert_eq!(
            Tier::covering(&[Requirement::CpuTier, Requirement::Compute]),
            Tier::ComputeCpu
        );
    }

    fn builtins_of(body: &str) -> Vec<String> {
        let node = "n";
        let function = custom_function_name(&var_name(node));
        let code = format!(
            "fn {function}(t: texture_2d<f32>, m: texture_multisampled_2d<f32>, s: sampler, x: f32) -> f32 {{\n{body}\n}}"
        );
        let nodes = [NodePath {
            path: Vec::new(),
            node: node.to_owned(),
        }];
        custom_builtins(&code, &nodes).remove(0)
    }

    #[test]
    fn texture_queries_and_gathers_that_es_300_lacks_are_named() {
        let found = builtins_of(
            "let levels = textureNumLevels(t);
             let samples = textureNumSamples(m);
             let g = textureGather(0, t, s, vec2f(0.5), vec2i(1, 1));
             return f32(levels + samples) + g.x;",
        );
        assert_eq!(
            found,
            ["textureNumLevels", "textureNumSamples", "textureGather"]
        );
    }

    #[test]
    fn built_ins_naga_polyfills_for_es_300_are_not_named() {
        let found = builtins_of(
            "let a = fma(x, x, x);
             let b = frexp(x).fract + modf(x).fract;
             let c = pack2x16unorm(vec2f(x, x)) + pack4xU8(vec4u(1u, 2u, 3u, 4u));
             let d = unpack4x8unorm(1u).x + dpdy(x) + countOneBits(1u);
             return a + b + f32(c) + d.x;",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn derivatives_with_a_fine_or_coarse_control_are_named() {
        let found = builtins_of("return dpdxCoarse(x) + fwidthFine(x) + dpdyFine(x);");
        assert_eq!(found, ["dpdxCoarse", "fwidthFine", "dpdyFine"]);
    }

    #[test]
    fn packs_that_es_300_rejects_are_named() {
        let found = builtins_of("return f32(pack4x8snorm(vec4f(x)) + pack4x8unorm(vec4f(x)));");
        assert_eq!(found, ["pack4x8snorm", "pack4x8unorm"]);
    }
}

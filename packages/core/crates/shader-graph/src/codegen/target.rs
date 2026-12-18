//! What a shader draws besides the fragment output: a socket's value, some
//! of a simulation's or a loop's state items, or some items of a Render Texture.

use serde::Serialize;

use super::generate::CodegenError;
use super::program::{
    COMPUTE_TEXEL, ComputeDomain, ComputeParts, ComputeProgram, TextureBinding,
    build_compute_program, storage_texture_name,
};
use crate::compatibility::NodePath;
use crate::passes::{
    LoopRead, RenderItemDraw, SimulationRef, SocketRef, StateItem, TextureFormat, TextureSource,
    path_key, texel_type,
};
use crate::types::WgslType;

/// A simulation's state at its start (its initial values), or this frame's (its step).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SimulationStage {
    Start,
    Step,
}

impl SimulationStage {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Step => "step",
        }
    }
}

/// Some of a simulation's state items, at a stage, each drawn into the texture keeping it.
#[derive(Clone, Debug, PartialEq)]
pub struct SimulationTarget {
    pub simulation: SimulationRef,
    pub stage: SimulationStage,
    pub items: Vec<StateItem>,
}

/// Some of a Render Texture node's items, each drawn into the texture it gives.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderTextureTarget {
    pub path: Vec<String>,
    pub node: String,
    pub items: Vec<RenderItemDraw>,
}

/// What a Repeat Passes zone's stage computes: the items' initial values, or
/// their next ones, each drawn into the texture of its stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopStage {
    Start,
    Next,
}

impl LoopStage {
    /// The texture read the stage's items are drawn into.
    pub const fn written(self) -> LoopRead {
        match self {
            Self::Start => LoopRead::Current,
            Self::Next => LoopRead::Next,
        }
    }
}

/// Some of a Repeat Passes zone's items, each drawn into the texture its stage writes.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopTarget {
    pub loop_ref: SimulationRef,
    pub stage: LoopStage,
    pub items: Vec<StateItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShaderTarget {
    /// An output, drawn as a colour.
    Socket(SocketRef),
    Simulation(SimulationTarget),
    RenderTexture(RenderTextureTarget),
    Loop(LoopTarget),
    Compute(Box<ComputeTarget>),
}

/// What a shader computes in a group nested at `path` (group node ids, from
/// the document at hand), besides its seeds: each group on the way gives it
/// its caller as fields of its outputs it doesn't have, so a shader can draw
/// any socket, or compute any simulation, of any group instance.
#[derive(Clone, Debug)]
pub(super) struct Probe {
    pub path: Vec<String>,
    pub kind: ProbeKind,
}

#[derive(Clone, Debug)]
pub(super) enum ProbeKind {
    Socket {
        node: String,
        handle: String,
    },
    Simulation {
        zone: String,
        stage: SimulationStage,
        items: Vec<StateItem>,
    },
    /// A Repeat Passes zone's stage, as the step of the zone for `Next`.
    Loop {
        zone: String,
        stage: SimulationStage,
        items: Vec<StateItem>,
    },
    Textures {
        node: String,
        items: Vec<RenderItemDraw>,
    },
}

impl Probe {
    /// The probe of a fragment's target; `None` for a compute target, which has no fragment.
    pub fn of(target: &ShaderTarget) -> Option<Self> {
        Some(match target {
            ShaderTarget::Socket(s) => Self {
                path: s.path.clone(),
                kind: ProbeKind::Socket {
                    node: s.node.clone(),
                    handle: s.handle.clone(),
                },
            },
            ShaderTarget::Simulation(t) => Self {
                path: t.simulation.path.clone(),
                kind: ProbeKind::Simulation {
                    zone: t.simulation.zone.clone(),
                    stage: t.stage,
                    items: t.items.clone(),
                },
            },
            ShaderTarget::RenderTexture(t) => Self {
                path: t.path.clone(),
                kind: ProbeKind::Textures {
                    node: t.node.clone(),
                    items: t.items.clone(),
                },
            },
            ShaderTarget::Loop(t) => Self {
                path: t.loop_ref.path.clone(),
                kind: ProbeKind::Loop {
                    zone: t.loop_ref.zone.clone(),
                    stage: match t.stage {
                        LoopStage::Start => SimulationStage::Start,
                        LoopStage::Next => SimulationStage::Step,
                    },
                    items: t.items.clone(),
                },
            },
            ShaderTarget::Compute(_) => return None,
        })
    }

    /// The node the probe is computed at, where it's computed: the group node
    /// it goes through, else the socket's own. A simulation's isn't a node here.
    pub fn seed_node(&self) -> &str {
        match (self.path.first(), &self.kind) {
            (Some(inner), _) => inner,
            (None, ProbeKind::Simulation { .. } | ProbeKind::Loop { .. }) => "",
            (None, ProbeKind::Socket { node, .. } | ProbeKind::Textures { node, .. }) => node,
        }
    }

    /// The probe of the group node it goes through at its level, as that group computes it.
    pub fn inner(&self) -> Self {
        Self {
            path: self.path.iter().skip(1).cloned().collect(),
            kind: self.kind.clone(),
        }
    }

    pub fn key(&self) -> String {
        let at = |node: &String| path_key(self.path.iter().chain([node]));
        match &self.kind {
            ProbeKind::Socket { node, handle } => format!("{}:{handle}", at(node)),
            ProbeKind::Textures { node, items } => {
                let items: Vec<&str> = items.iter().map(|i| i.item.as_str()).collect();
                format!("{}:textures:{}", at(node), items.join(","))
            }
            ProbeKind::Simulation { zone, stage, items }
            | ProbeKind::Loop { zone, stage, items } => {
                let items: Vec<&str> = items.iter().map(|i| i.texture.as_str()).collect();
                format!("{}:{}:{}", at(zone), stage.id(), items.join(","))
            }
        }
    }

    /// The types of the values a probe gives: a colour, or a texel per item.
    pub fn types(&self) -> Vec<WgslType> {
        match &self.kind {
            ProbeKind::Socket { .. } => vec![WgslType::Vec4f],
            ProbeKind::Simulation { items, .. } | ProbeKind::Loop { items, .. } => {
                items.iter().map(|i| texel_type(i.format)).collect()
            }
            ProbeKind::Textures { items, .. } => {
                items.iter().map(|i| texel_type(i.format)).collect()
            }
        }
    }

    /// The output struct field of a group giving its caller the probe's `index`th value.
    pub fn field(index: usize) -> String {
        format!("viewer{index}")
    }
}

/// A compute pass's work: a body over the texels of `output`, one invocation
/// each, made for the texture of `node`. Compute zones (phase 10) and Custom
/// Compute (phase 11) will make these from graphs; until then only the Compute
/// Invert test node does.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputeTarget {
    /// The texture the body reads, by `runtime_input`.
    pub input: TextureSource,
    /// The resource written, a storage texture of `format`.
    pub output: String,
    pub format: TextureFormat,
    /// The node whose texture this pass makes.
    pub node: NodePath,
}

/// Workgroup invocations WebGPU guarantees (its default limit).
const MAX_WORKGROUP_INVOCATIONS: u32 = 256;
/// The workgroup size of the test body.
const TEST_WORKGROUP: [u32; 2] = [8, 8];

impl ComputeTarget {
    /// The program of the target's body, which inverts `input` into `output`.
    pub fn program(&self) -> Result<ComputeProgram, CodegenError> {
        let [x, y] = TEST_WORKGROUP;
        if x * y > MAX_WORKGROUP_INVOCATIONS {
            return Err(CodegenError::Unsupported(format!(
                "a compute pass's workgroup has {} invocations; WebGPU allows {MAX_WORKGROUP_INVOCATIONS}",
                x * y
            )));
        }
        let body = format!(
            "\tlet runtime_size = vec2i(textureDimensions({storage}));
\tif (all({COMPUTE_TEXEL} < runtime_size)) {{
\t\tlet runtime_color = textureLoad(runtime_input, {COMPUTE_TEXEL}, 0);
\t\ttextureStore({storage}, {COMPUTE_TEXEL}, vec4f(vec3f(1.0) - runtime_color.rgb, runtime_color.a));
\t}}",
            storage = storage_texture_name(0),
        );
        let textures = [TextureBinding {
            name: "runtime_input".to_owned(),
            source: self.input.clone(),
            levels: false,
            sampler: None,
        }];
        let storage = [self.format];
        Ok(build_compute_program(&ComputeParts {
            body: &body,
            workgroup_size: TEST_WORKGROUP,
            uniforms: &[],
            frame_values: &[],
            textures: &textures,
            samplers: &[],
            storage: &storage,
            workgroup_memory: 0,
            domain: ComputeDomain {
                resource: self.output.clone(),
                texels_per_workgroup: TEST_WORKGROUP,
            },
        }))
    }
}

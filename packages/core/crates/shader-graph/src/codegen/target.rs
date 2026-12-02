//! What a shader draws besides the fragment output: a socket's value, some
//! of a simulation's or a loop's state items, or some items of a Render Texture.

use serde::Serialize;

use crate::passes::{
    LoopRead, RenderItemDraw, SimulationRef, SocketRef, StateItem, path_key, texel_type,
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
    pub fn of(target: &ShaderTarget) -> Self {
        match target {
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
        }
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

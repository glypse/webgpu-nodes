//! What a shader draws besides the fragment output: a socket's value, some
//! of a simulation's or a loop's state items, or some items of a Render Texture.

use serde::Serialize;

use super::generate::CodegenError;
use std::collections::BTreeMap;
use std::ops::Range;

use super::generate::ShaderSource;
use super::program::{
    BufferAccess, BufferBinding, ComputeDomain, ComputeParts, ComputeProgram, DomainSource,
    FRAGMENT_VAR, FRAME_VAR, RUNTIME_INVOCATION_VAR, buffer_name, build_compute_program,
    storage_texture_name,
};
use crate::passes::{
    BufferSource, DispatchDomain, LoopRead, RenderItemDraw, SimulationRef, SocketRef, StateItem,
    TextureFormat, path_key, texel_type,
};
use crate::types::{BufferMode, WgslType};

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

/// One item of a compute zone: the texture it writes, one texel per invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputeItem {
    pub item: String,
    /// The texture the item's values are written to (see `TextureSource::Compute`).
    pub texture: String,
    pub format: TextureFormat,
    /// Whether it's of another size than the domain, so only invocations inside both write it.
    pub clipped: bool,
    /// Whether it's written where its position input says, rather than at the texel.
    pub scattered: bool,
}

/// The dispatch of a compute zone or a Custom Compute node: every item, computed once
/// per invocation by the nodes in the zone, or by the node's code (see `ComputeZoneTarget::program`).
#[derive(Clone, Debug, PartialEq)]
pub struct ComputeZoneTarget {
    /// The zone, or the node.
    pub zone: SimulationRef,
    /// Whether it's a Custom Compute node's.
    pub kernel: bool,
    /// The zone's items, in order.
    pub items: Vec<ComputeItem>,
    /// The buffers the dispatch writes.
    pub buffers: Vec<ComputeBuffer>,
    pub workgroup_size: [u32; 2],
    pub texels_per_workgroup: [u32; 2],
    /// What the dispatch covers: an item of `items`, or a size.
    pub domain: DispatchDomain,
}

/// A buffer a compute zone's dispatch writes.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputeBuffer {
    pub item: String,
    /// The item's name, which a Custom Compute node's code calls the buffer.
    pub label: String,
    pub source: BufferSource,
    pub mode: BufferMode,
}

impl ComputeBuffer {
    pub fn access(&self) -> BufferAccess {
        BufferAccess::Write {
            atomic: self.mode.is_atomic(),
            fill: self.mode.fill(self.source.element()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShaderTarget {
    /// An output, drawn as a colour.
    Socket(SocketRef),
    Simulation(SimulationTarget),
    RenderTexture(RenderTextureTarget),
    Loop(LoopTarget),
    ComputeZone(Box<ComputeZoneTarget>),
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
    /// Some items of a compute zone, one texel each, then the element and
    /// index of each buffer item, then the position of each scattered item, in
    /// the order given.
    Compute {
        zone: String,
        items: Vec<ComputeItem>,
        buffers: Vec<ComputeBuffer>,
    },
    /// The items of a Custom Compute node, one texel each, in the order given.
    Kernel {
        node: String,
        items: Vec<ComputeItem>,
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
            ShaderTarget::ComputeZone(z) => {
                let (id, items) = (z.zone.zone.clone(), z.items.clone());
                Self {
                    path: z.zone.path.clone(),
                    kind: if z.kernel {
                        ProbeKind::Kernel { node: id, items }
                    } else {
                        ProbeKind::Compute {
                            zone: id,
                            items,
                            buffers: z.buffers.clone(),
                        }
                    },
                }
            }
        })
    }

    /// The node the probe is computed at, where it's computed: the group node
    /// it goes through, else the socket's own. A simulation's isn't a node here.
    pub fn seed_node(&self) -> &str {
        match (self.path.first(), &self.kind) {
            (Some(inner), _) => inner,
            (
                None,
                ProbeKind::Simulation { .. } | ProbeKind::Loop { .. } | ProbeKind::Compute { .. },
            ) => "",
            (
                None,
                ProbeKind::Socket { node, .. }
                | ProbeKind::Textures { node, .. }
                | ProbeKind::Kernel { node, .. },
            ) => node,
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
            ProbeKind::Compute {
                zone,
                items,
                buffers,
            } => {
                let items: Vec<&str> = items
                    .iter()
                    .map(|i| i.item.as_str())
                    .chain(buffers.iter().map(|b| b.item.as_str()))
                    .collect();
                format!("{}:compute:{}", at(zone), items.join(","))
            }
            ProbeKind::Kernel { node, items } => {
                let items: Vec<&str> = items.iter().map(|i| i.item.as_str()).collect();
                format!("{}:compute:{}", at(node), items.join(","))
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
            ProbeKind::Compute { items, buffers, .. } => items
                .iter()
                .map(|i| texel_type(i.format))
                .chain(
                    buffers
                        .iter()
                        .flat_map(|b| [b.source.element().ty(), WgslType::U32]),
                )
                .chain(
                    items
                        .iter()
                        .filter(|i| i.scattered)
                        .map(|_| WgslType::Vec2i),
                )
                .collect(),
            // A kernel of buffers only gives nothing, and a struct can't be empty.
            ProbeKind::Kernel { items, .. } if items.is_empty() => vec![WgslType::Vec4f],
            ProbeKind::Kernel { items, .. } => items.iter().map(|i| texel_type(i.format)).collect(),
        }
    }

    /// The output struct field of a group giving its caller the probe's `index`th value.
    pub fn field(index: usize) -> String {
        format!("viewer{index}")
    }
}

/// Workgroup invocations WebGPU guarantees (its default limit).
pub(crate) const MAX_WORKGROUP_INVOCATIONS: u32 = 256;

impl ComputeZoneTarget {
    /// The compute program of a zone's dispatch: each invocation computes its
    /// texel with the zone's nodes (`frag` in `source`) and stores every item at it.
    /// With the lines of the zone's nodes, numbered in the program.
    pub fn program(
        &self,
        source: &ShaderSource,
        names: &super::UniformNames,
    ) -> Result<(ComputeProgram, BTreeMap<String, Range<usize>>), CodegenError> {
        let [x, y] = self.workgroup_size;
        if x * y > MAX_WORKGROUP_INVOCATIONS {
            return Err(CodegenError::Unsupported(format!(
                "a compute zone's workgroup has {} invocations; WebGPU allows {MAX_WORKGROUP_INVOCATIONS}",
                x * y
            )));
        }
        let (domain, extent) = match &self.domain {
            DispatchDomain::Item(index) => {
                let Some(item) = self.items.get(*index) else {
                    return Err(CodegenError::Unsupported(
                        "a compute zone has no item to dispatch over".to_owned(),
                    ));
                };
                (
                    DomainSource::Resource(item.texture.clone()),
                    format!("vec2f(textureDimensions({}))", storage_texture_name(*index)),
                )
            }
            // A compute pass's resolution is what it's dispatched over.
            DispatchDomain::Size(size) => (
                DomainSource::Size(size.clone()),
                format!("{FRAME_VAR}.resolution"),
            ),
        };
        let [tx, ty] = self.texels_per_workgroup;
        if tx > x || ty > y {
            return Err(CodegenError::Unsupported(format!(
                "a compute zone's texels per workgroup ({tx} by {ty}) can't be more than its workgroup ({x} by {y})"
            )));
        }
        let mut body = format!(
            "\t{RUNTIME_INVOCATION_VAR}.local = lid.xy;
\t{RUNTIME_INVOCATION_VAR}.workgroup = wid.xy;
\t{RUNTIME_INVOCATION_VAR}.local_index = lindex;
\t{RUNTIME_INVOCATION_VAR}.workgroup_size = vec2u({x}u, {y}u);
\tlet runtime_texel = wid.xy * vec2u({tx}u, {ty}u) + min(lid.xy, vec2u({tx}u, {ty}u) - 1u);
\t{FRAGMENT_VAR}.position = vec2f(runtime_texel) + 0.5;
\tlet runtime_domain = {extent};
\t{FRAGMENT_VAR}.uv = vec2f({FRAGMENT_VAR}.position.x / runtime_domain.x, 1.0 - {FRAGMENT_VAR}.position.y / runtime_domain.y);
\tlet runtime_values = frag({FRAGMENT_VAR}.uv);
"
        );
        let mut storage = Vec::with_capacity(self.items.len());
        let mut position = self.items.len() + 2 * self.buffers.len();
        // Invocations past a workgroup's texels repeat its last texel, with other
        // local ids: only the invocation a texel belongs to writes it.
        for (k, item) in self.items.iter().enumerate() {
            let name = storage_texture_name(k);
            let (at, target, inside) = if item.scattered {
                let at = format!("runtime_values.t{position}");
                position += 1;
                // A negative coordinate converts to one past any texture.
                (
                    at.clone(),
                    format!("vec2u({at})"),
                    " && all(runtime_texel < vec2u(runtime_domain))",
                )
            } else {
                let inside = if item.clipped {
                    " && all(runtime_texel < vec2u(runtime_domain))"
                } else {
                    ""
                };
                (
                    "vec2i(runtime_texel)".to_owned(),
                    "runtime_texel".to_owned(),
                    inside,
                )
            };
            body.push_str(&format!(
                "\tif (all(lid.xy < vec2u({tx}u, {ty}u)) && all({target} < vec2u(textureDimensions({name}))){inside}) {{
\t\ttextureStore({name}, {at}, runtime_values.t{k});
\t}}
"
            ));
            storage.push(item.format);
        }
        let mut buffers = source.buffers.clone();
        for (k, written) in self.buffers.iter().enumerate() {
            // A kernel's code writes its own buffers.
            if self.kernel {
                buffers.push(BufferBinding {
                    name: written.label.clone(),
                    source: written.source.clone(),
                    access: written.access(),
                });
                continue;
            }
            let name = buffer_name(buffers.len());
            let value = self.items.len() + 2 * k;
            let index = value + 1;
            let store = match written.mode {
                BufferMode::Write => {
                    format!("{name}[runtime_values.t{index}] = runtime_values.t{value};")
                }
                BufferMode::Add => {
                    format!("atomicAdd(&{name}[runtime_values.t{index}], runtime_values.t{value});")
                }
                BufferMode::Min => {
                    format!("atomicMin(&{name}[runtime_values.t{index}], runtime_values.t{value});")
                }
                BufferMode::Max => {
                    format!("atomicMax(&{name}[runtime_values.t{index}], runtime_values.t{value});")
                }
            };
            body.push_str(&format!(
                "\tif (all(lid.xy < vec2u({tx}u, {ty}u)) && all(runtime_texel < vec2u(runtime_domain)) && runtime_values.t{index} < arrayLength(&{name})) {{
\t\t{store}
\t}}
"
            ));
            buffers.push(BufferBinding {
                name,
                source: written.source.clone(),
                access: written.access(),
            });
        }
        let mut program = build_compute_program(&ComputeParts {
            fragment: &source.fragment,
            targets: source.targets.as_deref(),
            body: &body,
            workgroup_size: self.workgroup_size,
            uniforms: &source.uniforms,
            names,
            frame_values: &source.frame_values,
            textures: &source.textures,
            samplers: &source.samplers,
            storage: &storage,
            buffers: &buffers,
            workgroup_memory: source.workgroup_memory,
            domain: ComputeDomain {
                of: domain,
                texels_per_workgroup: self.texels_per_workgroup,
            },
        });
        for (stored, item) in program.storage.iter_mut().zip(&self.items) {
            stored.scattered = item.scattered;
        }
        // The fragment is copied into the program verbatim, after its declarations.
        let base = program
            .code
            .find(&source.fragment)
            .map_or(0, |at| program.code[..at].matches('\n').count());
        let line_map = source
            .line_map
            .iter()
            .map(|(id, lines)| (id.clone(), base + lines.start..base + lines.end))
            .collect();
        Ok((program, line_map))
    }
}

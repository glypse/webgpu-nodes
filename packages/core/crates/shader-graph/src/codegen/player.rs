//! A render plan as the player runs it: the plan's resources and passes by
//! index, with each frame value reference lowered to the frame program's form.
//! `player-core` draws from this and never sees the editor's types.

use std::collections::{BTreeMap, BTreeSet};

use player_plan::{
    Arg, Base, Binding, Block, BufferCopy, Dispatch, DispatchOver, Field, Format,
    FrameRef as PlayerRef, Loop, LoopBuffer, LoopItem, LoopRead, Node, Pass, Playback, Read,
    Resource, Scalar, Size, Source, Stage, Tracker, TrackerQuality, TrackerSource, TrackerVideo,
    VideoEnd,
};

use super::plan::{
    CopyDecl, LoopDecl, PLAN_TARGET, PassSimulation, PlanNode, RenderPlan, ResourceDecl,
    plan_loops, plan_passes,
};
use super::program::{
    BufferAccess, ComputeProgram, DomainSource, FRAME_VAR, PassProgram, ProgramBuffer,
    ProgramTexture, UniformBlock, UniformField, UniformScalar, read_fields,
};
use crate::assets::{VideoEnd as EditorEnd, VideoPlayback};
use crate::frame::{FrameProgramError, FrameRef, locate_value, loop_bodies, lower_frame};
use crate::nodes::tracking::Quality;
use crate::passes::{
    FrameArg, SizeBase, StateRead, TextureFormat, TextureSize, TextureSource, TrackerSourceKind,
};

/// Why a plan can't be read by the player: a reference its frame program doesn't have.
#[derive(Debug, thiserror::Error)]
pub enum PlayerPlanError {
    #[error("the frame program can't be located: {0}")]
    Frame(#[from] FrameProgramError),
    #[error("the plan refers to {0}, which it doesn't have")]
    Unknown(String),
    /// A compute pass writes resources its program doesn't store (transients and loop items), or writes them out of step with its storage textures.
    #[error("compute pass {0} writes resources it can't store as storage textures")]
    Storage(String),
}

/// The plan as the player reads it, and its frame program lowered to the executable form.
pub fn to_player_plan(
    plan: &RenderPlan,
) -> Result<(player_plan::Plan, frame_ir::Program), PlayerPlanError> {
    let compiled = lower_frame(&plan.frame, &loop_bodies(&plan.frame))?;
    let out = to_player_plan_lowered(plan, &compiled)?;
    Ok((out, compiled))
}

/// The plan as the player reads it, given its frame program already lowered
/// (`CachedPlan::lowered_frame`), which must be the lowering of `plan.frame`.
pub fn to_player_plan_lowered(
    plan: &RenderPlan,
    compiled: &frame_ir::Program,
) -> Result<player_plan::Plan, PlayerPlanError> {
    let converter = Converter::new(plan, compiled)?;
    let nodes = plan
        .passes
        .iter()
        .map(|node| converter.node(node))
        .collect::<Result<Vec<_>, _>>()?;
    let resources = plan
        .resources
        .iter()
        .map(|r| converter.resource(r))
        .collect::<Result<Vec<_>, _>>()?;
    let trackers = converter.trackers.list.clone();
    let uniforms = plan
        .uniforms
        .iter()
        .map(|(name, value)| {
            (
                plan.frame.names.name(*name).to_string(),
                value.values.clone(),
            )
        })
        .collect();
    Ok(player_plan::Plan {
        resources,
        nodes,
        uniforms,
        assets: converter.assets.names.clone(),
        simulations: converter.simulations.names.clone(),
        state_textures: converter.states.len() as u32,
        loop_textures: converter.loop_textures.len() as u32,
        loops: plan_loops(&plan.passes).len() as u32,
        passes: plan_passes(&plan.passes).len() as u32,
        trackers,
    })
}

/// The trackers a plan runs, and which of them each resource reads.
struct Trackers {
    list: Vec<Tracker>,
}

impl Trackers {
    /// The trackers whose values the plan reads: those of `plan` with a model that is on and
    /// that a live value or a buffer of the plan reads.
    fn of<'p>(
        plan: &'p RenderPlan,
        compiled: &'p frame_ir::Program,
    ) -> Result<Self, PlayerPlanError> {
        let mut read: BTreeMap<&'p str, BTreeSet<frame_ir::tracking::Set>> = BTreeMap::new();
        let mut mark = |tracker: &'p str, set: frame_ir::tracking::Set| {
            read.entry(tracker).or_default().insert(set);
        };
        for name in &compiled.live {
            if let Some(found) = frame_ir::tracking::parse(name) {
                mark(found.tracker, found.set);
            }
        }
        for resource in &plan.resources {
            if let ResourceDecl::Tracked { tracker, set, .. } = resource {
                mark(tracker, *set);
            }
        }
        let list = plan
            .trackers
            .iter()
            .filter_map(|decl| {
                let reads = read.get(decl.id.as_str())?;
                // A model is on when it's on in the node and some set it finds is read.
                let reads_model =
                    |model: frame_ir::tracking::Model| reads.iter().any(|set| set.model() == model);
                let hands = decl.hands && reads_model(frame_ir::tracking::Model::Hands);
                let body = decl.body && reads_model(frame_ir::tracking::Model::Body);
                let face = decl.face && reads_model(frame_ir::tracking::Model::Face);
                let model_on = |set: &frame_ir::tracking::Set| match set.model() {
                    frame_ir::tracking::Model::Hands => hands,
                    frame_ir::tracking::Model::Body => body,
                    frame_ir::tracking::Model::Face => face,
                };
                let sets: Vec<u32> = reads
                    .iter()
                    .filter(|set| model_on(set))
                    .map(|set| set.index() as u32)
                    .collect();
                (hands || body || face).then(|| {
                    Ok(Tracker {
                        id: decl.id.clone(),
                        source: decl.source.clone(),
                        kind: match decl.kind {
                            TrackerSourceKind::Camera => TrackerSource::Camera,
                            TrackerSourceKind::Video => TrackerSource::Video,
                            TrackerSourceKind::Image => TrackerSource::Image,
                        },
                        hands,
                        body,
                        face,
                        sets,
                        quality: match decl.quality {
                            Quality::Lite => TrackerQuality::Lite,
                            Quality::Full => TrackerQuality::Full,
                            Quality::Heavy => TrackerQuality::Heavy,
                        },
                        people: decl.people,
                        gpu: decl.gpu,
                        smoothing: player_arg(compiled, &decl.smoothing)?,
                        video: decl
                            .video
                            .as_ref()
                            .map(|video| {
                                Ok::<_, PlayerPlanError>(TrackerVideo {
                                    playback: playback(video.playback),
                                    time: video
                                        .time
                                        .as_ref()
                                        .map(|time| player_arg(compiled, time))
                                        .transpose()?,
                                })
                            })
                            .transpose()?,
                    })
                })
            })
            .collect::<Result<_, PlayerPlanError>>()?;
        Ok(Self { list })
    }

    fn index_of(&self, id: &str) -> u32 {
        self.list
            .iter()
            .position(|t| t.id == id)
            .map_or(u32::MAX, |at| at as u32)
    }
}

/// Names by index, in the order first met.
#[derive(Default)]
struct Names {
    names: Vec<String>,
    index: BTreeMap<String, u32>,
}

impl Names {
    fn len(&self) -> usize {
        self.names.len()
    }

    fn of(&mut self, name: &str) -> u32 {
        if let Some(&i) = self.index.get(name) {
            return i;
        }
        let i = self.names.len() as u32;
        self.names.push(name.to_owned());
        self.index.insert(name.to_owned(), i);
        i
    }
}

struct Converter<'a> {
    compiled: &'a frame_ir::Program,
    /// The buffers, by id.
    buffers: BTreeSet<&'a str>,
    /// The transients and loop items, by id: the resources a compute pass may write.
    storable: BTreeSet<&'a str>,
    /// The loop textures a compute pass writes an item of: their items are storage textures.
    storage_loops: BTreeSet<&'a str>,
    resource_index: BTreeMap<&'a str, u32>,
    loop_index: BTreeMap<&'a str, u32>,
    pass_index: BTreeMap<&'a str, u32>,
    assets: Names,
    simulations: Names,
    states: Names,
    loop_textures: Names,
    trackers: Trackers,
}

impl<'a> Converter<'a> {
    fn new(plan: &'a RenderPlan, compiled: &'a frame_ir::Program) -> Result<Self, PlayerPlanError> {
        let resource_index = plan
            .resources
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id(), i as u32))
            .collect();
        let loop_index = plan_loops(&plan.passes)
            .iter()
            .enumerate()
            .map(|(i, l)| (l.id.as_str(), i as u32))
            .collect();
        let pass_index = plan_passes(&plan.passes)
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id.as_str(), i as u32))
            .collect();
        let compute_writes: BTreeSet<&str> = plan_passes(&plan.passes)
            .iter()
            .filter(|pass| pass.program.compute().is_some())
            .flat_map(|pass| pass.writes.iter().map(String::as_str))
            .collect();
        let storable = plan
            .resources
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    ResourceDecl::Transient { .. } | ResourceDecl::Loop { .. }
                )
            })
            .map(|r| r.id())
            .collect();
        let storage_loops = plan
            .resources
            .iter()
            .filter_map(|r| match r {
                ResourceDecl::Loop { id, texture, .. } if compute_writes.contains(id.as_str()) => {
                    Some(texture.as_str())
                }
                _ => None,
            })
            .collect();
        let buffers = plan
            .resources
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    ResourceDecl::Buffer { .. } | ResourceDecl::Tracked { .. }
                )
            })
            .map(|r| r.id())
            .collect();
        let mut converter = Self {
            compiled,
            buffers,
            storable,
            storage_loops,
            resource_index,
            loop_index,
            pass_index,
            assets: Names::default(),
            simulations: Names::default(),
            states: Names::default(),
            loop_textures: Names::default(),
            trackers: Trackers::of(plan, compiled)?,
        };
        // Every name is numbered here, in the order the plan lists them, so resources and
        // passes refer to the same index however they're met.
        for resource in &plan.resources {
            match resource {
                ResourceDecl::Media { asset, .. } => {
                    converter.assets.of(asset);
                }
                ResourceDecl::State {
                    texture,
                    simulation,
                    ..
                } => {
                    converter.states.of(texture);
                    converter.simulations.of(simulation);
                }
                ResourceDecl::Loop { texture, .. } => {
                    converter.loop_textures.of(texture);
                }
                ResourceDecl::StateBuffer {
                    buffer, simulation, ..
                } => {
                    converter.states.of(buffer);
                    converter.simulations.of(simulation);
                }
                ResourceDecl::LoopBuffer { buffer, .. } => {
                    converter.loop_textures.of(buffer);
                }
                _ => {}
            }
        }
        for decl in plan_loops(&plan.passes) {
            for item in &decl.items {
                converter.loop_textures.of(&item.texture);
            }
            for item in &decl.buffers {
                converter.loop_textures.of(&item.buffer);
            }
        }
        // A video tracker's file is in the plan's assets, which the host gives its duration.
        for tracker in &converter.trackers.list {
            if tracker.video.is_some() {
                converter.assets.of(&tracker.source);
            }
        }
        Ok(converter)
    }

    fn resource(&self, resource: &ResourceDecl) -> Result<Resource, PlayerPlanError> {
        Ok(match resource {
            ResourceDecl::Transient {
                id,
                size,
                format,
                mips,
            } => Resource::Transient {
                id: id.clone(),
                size: self.size(size)?,
                format: format_of(*format),
                mips: *mips,
            },
            ResourceDecl::Array {
                id,
                node,
                handle,
                length,
            } => Resource::Array {
                id: id.clone(),
                node: node.clone(),
                handle: handle.clone(),
                length: *length,
            },
            ResourceDecl::Media {
                id,
                asset,
                video,
                time,
            } => Resource::Media {
                id: id.clone(),
                asset: self.assets.index[asset.as_str()],
                playback: video.map(playback),
                time: time.as_ref().map(|t| self.arg(t)).transpose()?,
            },
            ResourceDecl::State {
                id,
                texture,
                read,
                format,
                size,
                simulation,
            } => Resource::State {
                id: id.clone(),
                texture: self.states.index[texture.as_str()],
                read: read_of(*read),
                format: format_of(*format),
                size: self.size(size)?,
                simulation: self.simulations.index[simulation.as_str()],
            },
            ResourceDecl::Loop {
                id,
                texture,
                read,
                loop_id,
                ..
            } => Resource::Loop {
                id: id.clone(),
                texture: self.loop_textures.index[texture.as_str()],
                read: loop_read_of(*read),
                loop_: self.loop_of(loop_id)?,
            },
            ResourceDecl::Empty { id } => Resource::Empty { id: id.clone() },
            ResourceDecl::Tracked {
                id,
                tracker,
                person,
                set,
                length,
            } => Resource::Tracked {
                id: id.clone(),
                tracker: self.trackers.index_of(tracker),
                person: *person,
                set: set.index() as u32,
                length: match length {
                    FrameArg::Literal(n) => *n as u32,
                    FrameArg::Frame(_) => return Err(PlayerPlanError::Unknown(id.clone())),
                },
            },
            ResourceDecl::Buffer {
                id,
                element,
                length,
            } => Resource::Buffer {
                id: id.clone(),
                stride: element.stride(),
                length: self.arg(length)?,
            },
            ResourceDecl::StateBuffer {
                id,
                buffer,
                read,
                element,
                length,
                simulation,
            } => Resource::StateBuffer {
                id: id.clone(),
                buffer: self.states.index[buffer.as_str()],
                read: read_of(*read),
                stride: element.stride(),
                length: self.arg(length)?,
                simulation: self.simulations.index[simulation.as_str()],
            },
            ResourceDecl::LoopBuffer {
                id,
                buffer,
                read,
                element,
                loop_id,
            } => Resource::LoopBuffer {
                id: id.clone(),
                buffer: self.loop_textures.index[buffer.as_str()],
                read: loop_read_of(*read),
                stride: element.stride(),
                loop_: self.loop_of(loop_id)?,
            },
        })
    }

    fn loop_of(&self, id: &str) -> Result<u32, PlayerPlanError> {
        self.loop_index
            .get(id)
            .copied()
            .ok_or_else(|| PlayerPlanError::Unknown(format!("loop {id}")))
    }

    fn resource_of(&self, id: &str) -> Result<u32, PlayerPlanError> {
        self.resource_index
            .get(id)
            .copied()
            .ok_or_else(|| PlayerPlanError::Unknown(format!("resource {id}")))
    }

    fn node(&self, node: &PlanNode) -> Result<Node, PlayerPlanError> {
        match node {
            PlanNode::Pass(pass) => self.pass(pass).map(Node::Pass),
            PlanNode::Loop(decl) => self.nodes_of_loop(decl).map(Node::Loop),
            PlanNode::Copy(copy) => self.copy(copy).map(Node::Copy),
        }
    }

    fn copy(&self, copy: &CopyDecl) -> Result<BufferCopy, PlayerPlanError> {
        Ok(BufferCopy {
            source: copy
                .source
                .as_deref()
                .map(|id| self.resource_of(id))
                .transpose()?,
            target: self.resource_of(&copy.target)?,
            keep: copy
                .keep
                .as_ref()
                .map(|(id, skip)| {
                    Ok::<_, PlayerPlanError>((self.resource_of(id)?, self.arg(skip)?))
                })
                .transpose()?,
            simulation: copy.simulation.as_ref().map(|s| self.stage(s)),
        })
    }

    fn stage(&self, s: &PassSimulation) -> Stage {
        Stage {
            simulation: self.simulations.index[s.id.as_str()],
            start: s.stage == Some(super::target::SimulationStage::Start),
        }
    }

    fn nodes_of_loop(&self, decl: &LoopDecl) -> Result<Loop, PlayerPlanError> {
        let nodes = |list: &[PlanNode]| {
            list.iter()
                .map(|n| self.node(n))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Loop {
            id: decl.id.clone(),
            index: self.loop_of(&decl.id)?,
            iterations: self.arg(&decl.iterations)?,
            max: decl.max,
            items: decl
                .items
                .iter()
                .map(|item| {
                    Ok(LoopItem {
                        texture: self.loop_textures.index[item.texture.as_str()],
                        format: format_of(item.format),
                        size: self.size(&item.size)?,
                        storage: self.storage_loops.contains(item.texture.as_str()),
                    })
                })
                .collect::<Result<Vec<_>, PlayerPlanError>>()?,
            buffers: decl
                .buffers
                .iter()
                .map(|item| {
                    Ok(LoopBuffer {
                        buffer: self.loop_textures.index[item.buffer.as_str()],
                        stride: item.element.stride(),
                        length: self.arg(&item.length)?,
                    })
                })
                .collect::<Result<Vec<_>, PlayerPlanError>>()?,
            start: nodes(&decl.start)?,
            body: nodes(&decl.body)?,
            next: nodes(&decl.next)?,
        })
    }

    fn pass(&self, decl: &super::plan::PassDecl) -> Result<Pass, PlayerPlanError> {
        let index = self
            .pass_index
            .get(decl.id.as_str())
            .copied()
            .ok_or_else(|| PlayerPlanError::Unknown(format!("pass {}", decl.id)))?;
        // The program binds its buffers; `writes` here is what it draws or stores into.
        let textures: Vec<&str> = decl
            .writes
            .iter()
            .map(String::as_str)
            .filter(|id| !self.buffers.contains(id))
            .collect();
        let writes = textures
            .iter()
            .map(|&id| {
                if id == PLAN_TARGET {
                    Ok(player_plan::TARGET)
                } else {
                    self.resource_of(id)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let program = &decl.program;
        let refs = program.frame_value_refs();
        let dispatch = match program.compute() {
            Some(compute) => Some(self.dispatch(decl, &textures, compute)?),
            None => None,
        };
        Ok(Pass {
            id: decl.id.clone(),
            index,
            simulation: decl.simulation.as_ref().map(|s| self.stage(s)),
            writes,
            bindings: program
                .textures()
                .iter()
                .map(|t| self.binding(t))
                .chain(program.buffers().iter().map(|b| self.buffer_binding(b)))
                .collect::<Result<Vec<_>, _>>()?,
            frame: self.frame_block(program, refs)?,
            uniforms: self.uniform_block(program.uniforms()),
            values: self.block(program.frame_values(), refs, true)?,
            dispatch,
            copy: decl.simulation.is_none() && program.render().is_some_and(|r| r.copies_texture),
        })
    }

    /// A compute pass's dispatch, whose domain is one of its storage textures (its `writes`).
    fn dispatch(
        &self,
        decl: &super::plan::PassDecl,
        writes: &[&str],
        compute: &ComputeProgram,
    ) -> Result<Dispatch, PlayerPlanError> {
        let storage = || PlayerPlanError::Storage(decl.id.clone());
        if writes.len() != compute.storage.len() {
            return Err(storage());
        }
        let domain = match &compute.domain.of {
            DomainSource::Resource(resource) => DispatchOver::Write(
                writes
                    .iter()
                    .position(|id| id == resource)
                    .ok_or_else(storage)? as u32,
            ),
            DomainSource::Size(size) => DispatchOver::Size(self.size(size)?),
        };
        // Storage textures are made for transients and loop items, the resources a plan keeps between frames.
        if !writes.iter().all(|id| self.storable.contains(id)) {
            return Err(PlayerPlanError::Storage(decl.id.clone()));
        }
        Ok(Dispatch {
            over: domain,
            texels: compute.domain.texels_per_workgroup,
            clear: compute
                .storage
                .iter()
                .zip(0..)
                .filter(|(stored, _)| stored.scattered)
                .fold(0, |mask, (_, at)| mask | 1u32.checked_shl(at).unwrap_or(0)),
        })
    }

    fn binding(&self, texture: &ProgramTexture) -> Result<Binding, PlayerPlanError> {
        let source = match &texture.source {
            TextureSource::Media { id, .. }
            | TextureSource::Render { id, .. }
            | TextureSource::Array { id, .. } => Source::Resource(self.resource_of(id)?),
            TextureSource::State { texture, read, .. } => Source::State {
                texture: self.states.index[texture.as_str()],
                read: read_of(*read),
            },
            TextureSource::Loop(source) => Source::Resource(self.resource_of(&source.id)?),
            TextureSource::Compute { id, .. } => Source::Resource(self.resource_of(id)?),
            TextureSource::Empty => Source::Empty,
        };
        Ok(Binding {
            source,
            levels: texture.levels.clone(),
        })
    }

    fn buffer_binding(&self, buffer: &ProgramBuffer) -> Result<Binding, PlayerPlanError> {
        Ok(Binding {
            source: Source::Buffer {
                resource: self.resource_of(buffer.source.id())?,
                fill: match buffer.access {
                    BufferAccess::Read => None,
                    BufferAccess::Write { fill, .. } => Some(fill),
                },
            },
            levels: None,
        })
    }

    fn uniform_block(&self, block: &UniformBlock) -> Block {
        Block {
            size: block.size,
            fields: block
                .fields
                .iter()
                .map(|(name, field)| field_of(name, field, None))
                .collect(),
        }
    }

    /// The frame block with only the fields the program reads: the player writes what the block
    /// lists, and takes a pass as changed when what it writes does.
    fn frame_block(
        &self,
        program: &PassProgram,
        refs: &BTreeMap<String, FrameRef>,
    ) -> Result<Block, PlayerPlanError> {
        let mut block = self.block(program.frame(), refs, false)?;
        if let Some(read) = read_fields(program.code(), FRAME_VAR) {
            block
                .fields
                .retain(|field| read.contains(field.name.as_str()));
        }
        Ok(block)
    }

    /// A block whose fields are read from the program's frame values (`values`, by `refs`), or are the frame's own.
    fn block(
        &self,
        block: &UniformBlock,
        refs: &BTreeMap<String, FrameRef>,
        values: bool,
    ) -> Result<Block, PlayerPlanError> {
        let mut fields = Vec::with_capacity(block.fields.len());
        for (name, field) in &block.fields {
            let value = if values {
                match refs.get(name) {
                    Some(reference) => Some(self.frame_ref(reference)?),
                    None => None,
                }
            } else {
                None
            };
            fields.push(field_of(name, field, value));
        }
        Ok(Block {
            size: block.size,
            fields,
        })
    }

    fn frame_ref(&self, reference: &FrameRef) -> Result<PlayerRef, PlayerPlanError> {
        frame_location(self.compiled, reference)
    }

    fn arg(&self, arg: &FrameArg) -> Result<Arg, PlayerPlanError> {
        player_arg(self.compiled, arg)
    }

    fn size(&self, size: &TextureSize) -> Result<Size, PlayerPlanError> {
        Ok(match size {
            TextureSize::Scale { scale, of } => Size::Scale {
                scale: self.arg(scale)?,
                of: match of {
                    SizeBase::Canvas => Base::Canvas,
                    SizeBase::Resource(id) => Base::Resource(self.resource_of(id)?),
                },
            },
            TextureSize::Pixels { width, height } => Size::Pixels {
                width: self.arg(width)?,
                height: self.arg(height)?,
            },
        })
    }
}

fn field_of(name: &str, field: &UniformField, value: Option<PlayerRef>) -> Field {
    Field {
        name: name.to_owned(),
        offset: field.offset,
        scalar: match field.scalar {
            UniformScalar::F32 => Scalar::F32,
            UniformScalar::U32 => Scalar::U32,
            UniformScalar::I32 => Scalar::I32,
        },
        components: field.components,
        value,
    }
}

fn format_of(format: TextureFormat) -> Format {
    match format {
        TextureFormat::Rgba16Float => Format::Rgba16Float,
        TextureFormat::Rg16Float => Format::Rg16Float,
        TextureFormat::R16Float => Format::R16Float,
        TextureFormat::Rgba32Float => Format::Rgba32Float,
        TextureFormat::Rg32Float => Format::Rg32Float,
        TextureFormat::R32Float => Format::R32Float,
        TextureFormat::Rgba8Unorm => Format::Rgba8Unorm,
        TextureFormat::Rgba32Uint => Format::Rgba32Uint,
        TextureFormat::Rg32Uint => Format::Rg32Uint,
        TextureFormat::R32Uint => Format::R32Uint,
        TextureFormat::Rgba32Sint => Format::Rgba32Sint,
        TextureFormat::Rg32Sint => Format::Rg32Sint,
        TextureFormat::R32Sint => Format::R32Sint,
    }
}

fn read_of(read: StateRead) -> Read {
    match read {
        StateRead::Previous => Read::Previous,
        StateRead::Current => Read::Current,
    }
}

fn loop_read_of(read: crate::passes::LoopRead) -> LoopRead {
    match read {
        crate::passes::LoopRead::Current => LoopRead::Current,
        crate::passes::LoopRead::Next => LoopRead::Next,
        crate::passes::LoopRead::Final => LoopRead::Final,
    }
}

fn playback(video: VideoPlayback) -> Playback {
    Playback {
        start: video.start,
        speed: video.speed,
        end: match video.end {
            EditorEnd::Loop => VideoEnd::Loop,
            EditorEnd::Hold => VideoEnd::Hold,
            EditorEnd::Transparent => VideoEnd::Transparent,
        },
    }
}

/// A frame value a plan's number is, as the player reads it: a location in the frame program.
fn player_arg(compiled: &frame_ir::Program, arg: &FrameArg) -> Result<Arg, PlayerPlanError> {
    Ok(match arg {
        FrameArg::Literal(v) => Arg::Literal(*v),
        FrameArg::Frame(reference) => Arg::Frame(frame_location(compiled, reference)?),
    })
}

/// Where a frame value is in the frame program the player runs.
fn frame_location(
    compiled: &frame_ir::Program,
    reference: &FrameRef,
) -> Result<PlayerRef, PlayerPlanError> {
    let located = locate_value(compiled, reference)
        .ok_or_else(|| PlayerPlanError::Unknown(format!("frame value {}", reference.output)))?;
    Ok(PlayerRef {
        step: located.step,
        reg: located.reg,
        component: located.component,
    })
}

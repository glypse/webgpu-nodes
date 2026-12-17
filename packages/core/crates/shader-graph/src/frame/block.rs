//! Lowers the block-rate values of a root document to a `Program`: one
//! step per block-rate node, in dependency order, reading block values from
//! registers and frame values from the frame inputs the caller gives each block.

use std::hash::{Hash, Hasher};

use frame_ir::block::{
    BlockKind, BlockProgram, BlockStep, Reduction, Scale, Shape, Spacing, Wave, band_ranges,
};
use frame_ir::{FrameKind, In, Lanes, Operand, Ty};
use rustc_hash::{FxHashMap, FxHashSet};
use thiserror::Error;

use super::block_rate::{BlockRates, Rate};
use crate::graph::{GraphEdge, GraphNode, GraphProject};
use crate::nodes::block::{
    AUDIO_IN, BANDS, BLOCK_LENGTH, BLOCK_RATE, BLOCK_TO_FRAME, BLOCK_WAVE, ENVELOPE, LEVEL, ONSET,
    SMOOTH, SPECTRUM, band_count_of, window_of,
};
use crate::nodes::cpu::KernelIo;
use crate::nodes::resolve_descriptor;
use crate::types::{InputValue, ScalarValue, TypeBindings, TypeResolver};

/// A block tier's audio input: the Audio In node whose samples a block's
/// sample input carries, and the channel it takes (`None` for the mix). A
/// microphone input takes the live input, which is mono.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioInput {
    pub node: String,
    pub asset: Option<String>,
    pub channel: Option<usize>,
    pub microphone: bool,
}

/// A root document's block tier, ready to run block by block.
pub struct BlockTier {
    pub program: BlockProgram,
    /// Where each block-rate output is, by node id and handle.
    registers: FxHashMap<(String, String), u32>,
    /// The frame values each block reads, by source node id and handle, in the order of `Operand::Source`.
    pub frame_inputs: Vec<(String, String)>,
    /// The Block to Frame nodes, by the index of their frame output.
    pub frame_outputs: Vec<String>,
    /// The audio inputs, by the index of the sample input each block gives them.
    pub audio_inputs: Vec<AudioInput>,
}

impl BlockTier {
    /// The register of output `handle` of block-rate node `node`.
    pub fn register(&self, node: &str, handle: &str) -> Option<u32> {
        self.registers
            .get(&(node.to_owned(), handle.to_owned()))
            .copied()
    }
}

#[derive(Debug, Error)]
pub enum BlockTierError {
    #[error("{node}: {reason}")]
    Refused { node: String, reason: String },
    #[error("{node} has no block-rate lowering")]
    Unlowered { node: String },
    #[error("{node}: {reason}")]
    Invalid { node: String, reason: String },
}

/// Lowers the root document's block tier.
pub fn lower_block_tier(project: &GraphProject) -> Result<BlockTier, BlockTierError> {
    let root = project.root();
    let rates = BlockRates::new(project);
    let mut wanted = Vec::new();
    for node in root.nodes() {
        let rate = rates.rate(&node.id);
        if node.is(BLOCK_TO_FRAME) {
            if let Rate::Refused(reason) = rate {
                return Err(BlockTierError::Refused {
                    node: node.id.clone(),
                    reason,
                });
            }
            wanted.push(node.id.clone());
        } else if rate == Rate::Block {
            wanted.push(node.id.clone());
        }
    }

    // Dependencies first, found with an explicit stack.
    let mut order = Vec::new();
    let mut done = FxHashSet::default();
    for start in wanted {
        let mut stack = vec![(start, false)];
        while let Some((id, expanded)) = stack.pop() {
            if done.contains(&id) {
                continue;
            }
            if expanded {
                done.insert(id.clone());
                order.push(id);
                continue;
            }
            stack.push((id.clone(), true));
            for edge in root.edges_into(&id) {
                if rates.rate(&edge.source) == Rate::Block && !done.contains(&edge.source) {
                    stack.push((edge.source.clone(), false));
                }
            }
        }
    }

    let mut lowering = Lowering {
        project,
        rates: &rates,
        resolver: TypeResolver::new(),
        steps: Vec::new(),
        state_keys: Vec::new(),
        lens: Vec::new(),
        columns: Vec::new(),
        registers: FxHashMap::default(),
        fingerprints: FxHashMap::default(),
        frame_inputs: Vec::new(),
        frame_outputs: Vec::new(),
        audio_inputs: Vec::new(),
    };
    for id in &order {
        lowering.node(id)?;
    }
    let program = BlockProgram::new(BLOCK_LENGTH as usize, lowering.steps, lowering.state_keys);
    debug_assert!(
        program.lens.len() == lowering.lens.len()
            && program
                .lens
                .iter()
                .zip(&lowering.lens)
                .all(|(a, b)| *a as usize == *b)
    );
    Ok(BlockTier {
        program,
        registers: lowering.registers,
        frame_inputs: lowering.frame_inputs,
        frame_outputs: lowering.frame_outputs,
        audio_inputs: lowering.audio_inputs,
    })
}

struct Lowering<'a, 'p> {
    project: &'p GraphProject,
    rates: &'a BlockRates<'p>,
    resolver: TypeResolver,
    steps: Vec<BlockStep>,
    state_keys: Vec<u64>,
    /// The length of each register, by index: one for a value of the block, the block's length for a column.
    lens: Vec<usize>,
    /// Whether each register is a column, by index.
    columns: Vec<bool>,
    registers: FxHashMap<(String, String), u32>,
    /// Each block-rate node's key: its definition and what it reads, so a
    /// state keyed by it survives edits elsewhere.
    fingerprints: FxHashMap<String, u64>,
    frame_inputs: Vec<(String, String)>,
    frame_outputs: Vec<String>,
    audio_inputs: Vec<AudioInput>,
}

impl Lowering<'_, '_> {
    fn push(&mut self, kind: BlockKind) {
        self.steps.push(BlockStep::of(kind));
    }

    fn scalar(&mut self) -> u32 {
        self.register(1, false)
    }

    fn column(&mut self, len: usize) -> u32 {
        self.register(len, true)
    }

    fn register(&mut self, len: usize, column: bool) -> u32 {
        self.lens.push(len);
        self.columns.push(column);
        (self.lens.len() - 1) as u32
    }

    fn len_of(&self, reg: u32) -> usize {
        self.lens[reg as usize]
    }

    /// The register an argument reads when it's a column.
    fn column_of(&self, arg: In) -> Option<u32> {
        match arg.from {
            Operand::Reg { reg, .. } if self.columns[reg as usize] => Some(reg),
            _ => None,
        }
    }

    fn fail(node: &GraphNode, reason: impl Into<String>) -> BlockTierError {
        BlockTierError::Invalid {
            node: node.id.clone(),
            reason: reason.into(),
        }
    }

    fn node(&mut self, id: &str) -> Result<(), BlockTierError> {
        let project = self.project;
        let Some(node) = project.root().node(id) else {
            return Ok(());
        };
        let edges: Vec<GraphEdge> = project.root().edges_into(id).cloned().collect();
        let key = self.fingerprint(node, &edges);
        self.fingerprints.insert(id.to_owned(), key);

        if node.is(BLOCK_WAVE) {
            let descriptor = resolve_descriptor(node, self.project);
            let frequency = match edges.iter().find(|e| e.target_handle == "frequency") {
                Some(edge) => self.arg(node, edge)?,
                None => konst(literal(node, &descriptor, "frequency")),
            };
            let amplitude = match edges.iter().find(|e| e.target_handle == "amplitude") {
                Some(edge) => self.arg(node, edge)?,
                None => konst(literal(node, &descriptor, "amplitude")),
            };
            let shape = if node.data.settings.get("shape").is_some_and(|s| s == "ramp") {
                Shape::Ramp
            } else {
                Shape::Sine
            };
            let state = self.state(key);
            let out = self.column(BLOCK_LENGTH as usize);
            self.push(BlockKind::Wave(Box::new(Wave {
                shape,
                frequency,
                amplitude,
                rate: BLOCK_RATE,
                state,
                out,
            })));
            self.registers
                .insert((id.to_owned(), "samples".to_owned()), out);
            return Ok(());
        }

        if node.is(AUDIO_IN) {
            // "mix" and unknown choices take the mix; numbers are 1-based channels.
            let channel = node
                .data
                .settings
                .get("channel")
                .and_then(|c| c.parse::<usize>().ok())
                .and_then(|c| c.checked_sub(1));
            let microphone =
                node.data.settings.get("source").map(String::as_str) == Some("microphone");
            let sample = self.audio_inputs.len() as u32;
            self.audio_inputs.push(AudioInput {
                node: id.to_owned(),
                asset: node.data.asset.clone(),
                channel,
                microphone,
            });
            let out = self.column(BLOCK_LENGTH as usize);
            self.push(BlockKind::Load { sample, out });
            self.registers
                .insert((id.to_owned(), "samples".to_owned()), out);
            return Ok(());
        }

        if node.is(LEVEL) {
            let samples = self.column_input(node, &edges, "samples")?;
            for (handle, reduction) in [("rms", Reduction::Rms), ("peak", Reduction::Peak)] {
                let out = self.scalar();
                self.push(BlockKind::Reduce {
                    input: samples,
                    reduction,
                    out,
                });
                self.registers
                    .insert((id.to_owned(), handle.to_owned()), out);
            }
            return Ok(());
        }

        if node.is(SPECTRUM) {
            let input = self.column_input(node, &edges, "samples")?;
            let window = window_of(&node.data);
            let scale = scale_of(node);
            let state = self.state(key);
            let out = self.column(window as usize / 2);
            self.push(BlockKind::Spectrum {
                input,
                window,
                scale,
                state,
                out,
            });
            self.registers
                .insert((id.to_owned(), "spectrum".to_owned()), out);
            return Ok(());
        }

        if node.is(BANDS) {
            let input = self.column_input(node, &edges, "spectrum")?;
            // A spectrum's bins are half its window, so the window follows from its length.
            let window = self.len_of(input) * 2;
            let spacing = match node.data.settings.get("spacing").map(String::as_str) {
                Some("mel") => Spacing::Mel,
                _ => Spacing::Log,
            };
            let count = band_count_of(&node.data) as usize;
            let ranges = band_ranges(count, spacing, window, BLOCK_RATE);
            let scale = self.spectrum_scale(&edges, "spectrum");
            let out = self.column(ranges.len());
            self.push(BlockKind::Bands {
                input,
                ranges,
                scale,
                out,
            });
            self.registers
                .insert((id.to_owned(), "bands".to_owned()), out);
            return Ok(());
        }

        if node.is(SMOOTH) || node.is(ENVELOPE) {
            let descriptor = resolve_descriptor(node, self.project);
            let value = self.input(node, &edges, "value")?;
            let (attack, release, rectify) = if node.is(SMOOTH) {
                let time = self.number(node, &descriptor, &edges, "time")?;
                (time, time, false)
            } else {
                (
                    self.number(node, &descriptor, &edges, "attack")?,
                    self.number(node, &descriptor, &edges, "release")?,
                    true,
                )
            };
            let out = match self.column_of(value) {
                Some(source) => self.column(self.len_of(source)),
                None => self.scalar(),
            };
            let state = self.state(key);
            self.push(BlockKind::Follow {
                input: value,
                attack,
                release,
                rectify,
                rate: BLOCK_RATE,
                state,
                out,
            });
            self.registers
                .insert((id.to_owned(), "value".to_owned()), out);
            return Ok(());
        }

        if node.is(ONSET) {
            let descriptor = resolve_descriptor(node, self.project);
            let input = self.column_input(node, &edges, "spectrum")?;
            let threshold = self.number(node, &descriptor, &edges, "threshold")?;
            let refractory = self.number(node, &descriptor, &edges, "refractory")?;
            let scale = self.spectrum_scale(&edges, "spectrum");
            let flux = self.scalar();
            let trigger = self.scalar();
            let state = self.state(key);
            self.push(BlockKind::Onset {
                input,
                threshold,
                refractory,
                scale,
                rate: BLOCK_RATE,
                state,
                flux,
                trigger,
            });
            self.registers
                .insert((id.to_owned(), "flux".to_owned()), flux);
            self.registers
                .insert((id.to_owned(), "trigger".to_owned()), trigger);
            return Ok(());
        }

        if node.is(BLOCK_TO_FRAME) {
            let input = self.input(node, &edges, "value")?;
            let reduction = match node.data.settings.get("reduce").map(String::as_str) {
                Some("peak") => Reduction::Peak,
                Some("mean") => Reduction::Mean,
                _ => Reduction::Latest,
            };
            let state = self.state(key);
            let out = self.frame_outputs.len() as u32;
            self.frame_outputs.push(id.to_owned());
            self.push(BlockKind::Hold {
                input,
                reduction,
                state,
                out,
            });
            return Ok(());
        }

        self.kernel_node(node, &edges)
    }

    fn kernel_node(&mut self, node: &GraphNode, edges: &[GraphEdge]) -> Result<(), BlockTierError> {
        let descriptor = resolve_descriptor(node, self.project);
        let Some(make) = descriptor.kernel.clone() else {
            return Err(BlockTierError::Unlowered {
                node: node.id.clone(),
            });
        };
        let kernel = make(&node.data);
        let resolved = self
            .resolver
            .resolve(self.project, node, &TypeBindings::new());
        let mut ins = Vec::new();
        for id in kernel.inputs(&resolved.resolved_inputs) {
            if kernel.is_variadic() {
                for edge in edges.iter().filter(|e| e.target_handle == id) {
                    ins.push(self.arg(node, edge)?);
                }
            } else {
                ins.push(match edges.iter().find(|e| e.target_handle == id) {
                    Some(edge) => self.arg(node, edge)?,
                    None => konst(literal(node, &descriptor, &id)),
                });
            }
        }
        // Over a column the kernel runs element by element, so its outputs are columns of its inputs' length.
        let column_len = ins
            .iter()
            .find_map(|arg| self.column_of(*arg).map(|r| self.len_of(r)));
        let mut outs = Vec::new();
        for handle in kernel.outputs() {
            let reg = match column_len {
                Some(len) => self.column(len),
                None => self.scalar(),
            };
            outs.push(reg);
            self.registers
                .insert((node.id.clone(), (*handle).to_owned()), reg);
        }
        self.push(BlockKind::Frame(FrameKind::Kernel {
            kernel,
            ins: ins.into_iter().map(|arg| (arg, None)).collect(),
            output: Ty::F32,
            input: Ty::F32,
            outs,
        }));
        Ok(())
    }

    /// The argument of input `handle`: its edge's value, or nothing for an unlinked one.
    fn input(
        &mut self,
        node: &GraphNode,
        edges: &[GraphEdge],
        handle: &str,
    ) -> Result<In, BlockTierError> {
        match edges.iter().find(|e| e.target_handle == handle) {
            Some(edge) => self.arg(node, edge),
            None => Err(Self::fail(node, format!("input \"{handle}\" has no value"))),
        }
    }

    /// The column register of input `handle`, which must be a block of samples or bins.
    fn column_input(
        &mut self,
        node: &GraphNode,
        edges: &[GraphEdge],
        handle: &str,
    ) -> Result<u32, BlockTierError> {
        let arg = self.input(node, edges, handle)?;
        self.column_of(arg).ok_or_else(|| {
            Self::fail(
                node,
                format!("input \"{handle}\" needs an array, not a value."),
            )
        })
    }

    /// A number a node takes unlinked (a time, a threshold): its own value, or the descriptor's default.
    fn number(
        &mut self,
        node: &GraphNode,
        descriptor: &crate::types::NodeDescriptor,
        edges: &[GraphEdge],
        handle: &str,
    ) -> Result<f64, BlockTierError> {
        if edges.iter().any(|e| e.target_handle == handle) {
            return Err(Self::fail(
                node,
                format!("\"{handle}\" is a setting: it can't be linked yet."),
            ));
        }
        Ok(literal(node, descriptor, handle))
    }

    /// The scale of the spectrum that feeds input `handle`, which is linear unless that spectrum is in decibels.
    fn spectrum_scale(&self, edges: &[GraphEdge], handle: &str) -> Scale {
        let source = edges
            .iter()
            .find(|e| e.target_handle == handle)
            .and_then(|e| self.project.root().node(&e.source));
        match source {
            Some(source) if source.is(SPECTRUM) => scale_of(source),
            _ => Scale::Linear,
        }
    }

    /// The argument an edge gives: a block register, or a frame value held for the block.
    fn arg(&mut self, node: &GraphNode, edge: &GraphEdge) -> Result<In, BlockTierError> {
        match self.rates.rate(&edge.source) {
            Rate::Block => {
                let key = (edge.source.clone(), edge.source_handle.clone());
                match self.registers.get(&key) {
                    Some(&reg) => Ok(In::f32(Operand::Reg {
                        reg,
                        component: None,
                    })),
                    None => Err(Self::fail(
                        node,
                        format!("reads {} before it's lowered", edge.source),
                    )),
                }
            }
            Rate::Frame => {
                let key = (edge.source.clone(), edge.source_handle.clone());
                let index = match self.frame_inputs.iter().position(|k| *k == key) {
                    Some(index) => index,
                    None => {
                        self.frame_inputs.push(key);
                        self.frame_inputs.len() - 1
                    }
                };
                Ok(In::f32(Operand::Source(index as u32)))
            }
            Rate::Refused(reason) => Err(BlockTierError::Refused {
                node: node.id.clone(),
                reason,
            }),
        }
    }

    /// The state slot for a key, allocated on first use.
    fn state(&mut self, key: u64) -> u32 {
        self.state_keys.push(key);
        (self.state_keys.len() - 1) as u32
    }

    fn fingerprint(&self, node: &GraphNode, edges: &[GraphEdge]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        node.id.hash(&mut hasher);
        node.node_type.hash(&mut hasher);
        serde_json::to_string(&node.data)
            .unwrap_or_default()
            .hash(&mut hasher);
        for edge in edges {
            edge.target_handle.hash(&mut hasher);
            edge.source_handle.hash(&mut hasher);
            match self.fingerprints.get(&edge.source) {
                Some(upstream) => upstream.hash(&mut hasher),
                None => edge.source.hash(&mut hasher),
            }
        }
        hasher.finish()
    }
}

/// A spectrum node's scale setting: decibels when it says so, else linear.
fn scale_of(node: &GraphNode) -> Scale {
    match node.data.settings.get("scale").map(String::as_str) {
        Some("db") => Scale::Decibels,
        _ => Scale::Linear,
    }
}

/// An unlinked input's value: the node's own, else the descriptor's default.
fn literal(node: &GraphNode, descriptor: &crate::types::NodeDescriptor, handle: &str) -> f64 {
    let value = node
        .data
        .values
        .get(handle)
        .or_else(|| descriptor.default_data.values.get(handle));
    match value {
        Some(InputValue::Scalar(ScalarValue::Num(n))) => *n,
        _ => 0.0,
    }
}

/// A block-rate operand of a constant.
fn konst(value: f64) -> In {
    In::f32(Operand::Const(Lanes::scalar(value)))
}

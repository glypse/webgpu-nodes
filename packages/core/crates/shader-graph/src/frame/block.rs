//! Lowers the block-rate values of a root document to a `BlockProgram`: one
//! step per block-rate node, in dependency order, reading block values from
//! registers and frame values from the frame inputs the caller gives each block.

use std::hash::{Hash, Hasher};

use frame_ir::Lanes;
use frame_ir::block::{Arg, BlockProgram, Reduction, Reg, Shape, Step};
use rustc_hash::{FxHashMap, FxHashSet};
use thiserror::Error;

use super::block_rate::{BlockRates, Rate};
use crate::graph::{GraphEdge, GraphNode, GraphProject};
use crate::nodes::block::{BLOCK_LENGTH, BLOCK_RATE, BLOCK_TO_FRAME, BLOCK_WAVE, LEVEL};
use crate::nodes::cpu::KernelIo;
use crate::nodes::resolve_descriptor;
use crate::types::{InputValue, ScalarValue, TypeBindings, TypeResolver};

/// A root document's block tier, ready to run block by block.
pub struct BlockTier {
    pub program: BlockProgram,
    /// Where each block-rate output is, by node id and handle.
    registers: FxHashMap<(String, String), Reg>,
    /// The frame values each block reads, by source node id and handle, in the order of `Arg::Frame`.
    pub frame_inputs: Vec<(String, String)>,
    /// The Block to Frame nodes, by the index of their frame output.
    pub frame_outputs: Vec<String>,
}

impl BlockTier {
    /// The register of output `handle` of block-rate node `node`.
    pub fn register(&self, node: &str, handle: &str) -> Option<Reg> {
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
        scalars: 0,
        columns: 0,
        registers: FxHashMap::default(),
        fingerprints: FxHashMap::default(),
        frame_inputs: Vec::new(),
        frame_outputs: Vec::new(),
    };
    for id in &order {
        lowering.node(id)?;
    }
    let program = BlockProgram::new(BLOCK_LENGTH as usize, lowering.steps, lowering.state_keys);
    Ok(BlockTier {
        program,
        registers: lowering.registers,
        frame_inputs: lowering.frame_inputs,
        frame_outputs: lowering.frame_outputs,
    })
}

struct Lowering<'a, 'p> {
    project: &'p GraphProject,
    rates: &'a BlockRates<'p>,
    resolver: TypeResolver,
    steps: Vec<Step>,
    state_keys: Vec<u64>,
    scalars: u32,
    columns: u32,
    registers: FxHashMap<(String, String), Reg>,
    /// Each block-rate node's key: its definition and what it reads, so a
    /// state keyed by it survives edits elsewhere.
    fingerprints: FxHashMap<String, u64>,
    frame_inputs: Vec<(String, String)>,
    frame_outputs: Vec<String>,
}

impl Lowering<'_, '_> {
    fn scalar(&mut self) -> u32 {
        self.scalars += 1;
        self.scalars - 1
    }

    fn column(&mut self) -> u32 {
        self.columns += 1;
        self.columns - 1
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
                None => Arg::Const(Lanes::scalar(literal(node, &descriptor, "frequency"))),
            };
            let amplitude = match edges.iter().find(|e| e.target_handle == "amplitude") {
                Some(edge) => self.arg(node, edge)?,
                None => Arg::Const(Lanes::scalar(literal(node, &descriptor, "amplitude"))),
            };
            let shape = if node.data.settings.get("shape").is_some_and(|s| s == "ramp") {
                Shape::Ramp
            } else {
                Shape::Sine
            };
            let state = self.state(key);
            let out = self.column();
            self.steps.push(Step::Wave {
                shape,
                frequency,
                amplitude,
                rate: BLOCK_RATE,
                state,
                out,
            });
            self.registers
                .insert((id.to_owned(), "samples".to_owned()), Reg::Column(out));
            return Ok(());
        }

        if node.is(LEVEL) {
            let Arg::Column(samples) = self.input(node, &edges, "samples")? else {
                return Err(Self::fail(node, "Level reads a block of samples."));
            };
            for (handle, reduction) in [("rms", Reduction::Rms), ("peak", Reduction::Peak)] {
                let out = self.scalar();
                self.steps.push(Step::Reduce {
                    input: samples,
                    reduction,
                    out,
                });
                self.registers
                    .insert((id.to_owned(), handle.to_owned()), Reg::Scalar(out));
            }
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
            self.steps.push(Step::Hold {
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
                    None => Arg::Const(Lanes::scalar(literal(node, &descriptor, &id))),
                });
            }
        }
        let mut outs = Vec::new();
        for handle in kernel.outputs() {
            let out = self.scalar();
            outs.push(Reg::Scalar(out));
            self.registers
                .insert((node.id.clone(), (*handle).to_owned()), Reg::Scalar(out));
        }
        self.steps.push(Step::Kernel { kernel, ins, outs });
        Ok(())
    }

    /// The argument of input `handle`: its edge's value, or nothing for an unlinked one.
    fn input(
        &mut self,
        node: &GraphNode,
        edges: &[GraphEdge],
        handle: &str,
    ) -> Result<Arg, BlockTierError> {
        match edges.iter().find(|e| e.target_handle == handle) {
            Some(edge) => self.arg(node, edge),
            None => Err(Self::fail(node, format!("input \"{handle}\" has no value"))),
        }
    }

    /// The argument an edge gives: a block register, or a frame value held for the block.
    fn arg(&mut self, node: &GraphNode, edge: &GraphEdge) -> Result<Arg, BlockTierError> {
        match self.rates.rate(&edge.source) {
            Rate::Block => {
                let key = (edge.source.clone(), edge.source_handle.clone());
                match self.registers.get(&key) {
                    Some(Reg::Scalar(r)) => Ok(Arg::Scalar(*r)),
                    Some(Reg::Column(r)) => Ok(Arg::Column(*r)),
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
                Ok(Arg::Frame(index as u32))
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

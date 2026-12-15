//! The block rate: which values are computed once per block of samples, and
//! how a link crosses between block, frame and pixel. Computed over the root
//! document, memoised per node; nodes of groups aren't looked into yet.

use std::cell::RefCell;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::graph::{GraphEdge, GraphNode, GraphProject};
use crate::nodes::block::{
    ARRAY_TO_TEXTURE, AUDIO_IN, BLOCK_CONSUMERS, BLOCK_TO_FRAME, BLOCK_WAVE, LEVEL,
};
use crate::nodes::resolve_descriptor;
use crate::types::{TypeBindings, TypeResolver, WgslType};

/// How often a node's outputs are computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rate {
    /// Once per frame, or constant.
    Frame,
    /// Once per block of samples.
    Block,
    /// It can't be computed at the rate its inputs are at; the reason says why.
    Refused(String),
}

/// What a link does with its source's rate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockLink {
    /// Neither end is at block rate.
    Frame,
    /// A frame value into a block-rate input, held for every block until the next frame.
    Held,
    /// A block value into a block-rate node.
    Block,
    /// A block value reduced to a frame value by a Block to Frame node.
    Reduced,
    Refused(String),
}

pub struct BlockRates<'p> {
    project: &'p GraphProject,
    types: TypeResolver,
    memo: RefCell<FxHashMap<String, Rate>>,
    visiting: RefCell<FxHashSet<String>>,
}

impl<'p> BlockRates<'p> {
    pub fn new(project: &'p GraphProject) -> Self {
        Self {
            project,
            types: TypeResolver::new(),
            memo: RefCell::default(),
            visiting: RefCell::default(),
        }
    }

    /// The rate of the outputs of root node `node`.
    pub fn rate(&self, node: &str) -> Rate {
        if let Some(found) = self.memo.borrow().get(node) {
            return found.clone();
        }
        // Explicit stack, so a long chain of links isn't recursed down.
        let mut stack = vec![(node.to_owned(), false)];
        while let Some((id, expanded)) = stack.pop() {
            if self.memo.borrow().contains_key(&id) {
                continue;
            }
            if !expanded {
                if !self.visiting.borrow_mut().insert(id.clone()) {
                    continue;
                }
                stack.push((id.clone(), true));
                for source in self.sources(&id) {
                    if !self.memo.borrow().contains_key(&source)
                        && !self.visiting.borrow().contains(&source)
                    {
                        stack.push((source, false));
                    }
                }
            } else {
                let rate = self.compute(&id);
                self.visiting.borrow_mut().remove(&id);
                self.memo.borrow_mut().insert(id, rate);
            }
        }
        self.memo
            .borrow()
            .get(node)
            .cloned()
            .unwrap_or_else(|| Rate::Refused("Nothing gives this value.".to_owned()))
    }

    /// What `edge` of the root document does with its source's rate.
    pub fn link(&self, edge: &GraphEdge) -> BlockLink {
        match self.rate(&edge.source) {
            Rate::Refused(reason) => BlockLink::Refused(reason),
            Rate::Frame => {
                if self.rate(&edge.target) == Rate::Block {
                    BlockLink::Held
                } else {
                    BlockLink::Frame
                }
            }
            Rate::Block => {
                let Some(target) = self.node(&edge.target) else {
                    return BlockLink::Refused("Nothing takes this value.".to_owned());
                };
                if target.is(BLOCK_TO_FRAME) {
                    return BlockLink::Reduced;
                }
                match self.accepts_block(target, &edge.target_handle) {
                    Ok(()) => BlockLink::Block,
                    Err(reason) => BlockLink::Refused(reason),
                }
            }
        }
    }

    fn node(&self, id: &str) -> Option<&'p GraphNode> {
        self.project.root().node(id)
    }

    fn sources(&self, id: &str) -> Vec<String> {
        self.project
            .root()
            .edges_into(id)
            .map(|e| e.source.clone())
            .collect()
    }

    fn compute(&self, id: &str) -> Rate {
        let Some(node) = self.node(id) else {
            return Rate::Refused("Nothing gives this value.".to_owned());
        };
        if node.is(BLOCK_WAVE) || node.is(AUDIO_IN) {
            return Rate::Block;
        }
        let edges: Vec<&GraphEdge> = self.project.root().edges_into(id).collect();
        if node.is(ARRAY_TO_TEXTURE) {
            // A texture, not a value: it's uploaded from the block's array each frame.
            return match edges.iter().find(|e| e.target_handle == "array") {
                None => {
                    Rate::Refused("Array to Texture needs an array linked from a block.".to_owned())
                }
                Some(edge) => match self.rate(&edge.source) {
                    Rate::Block => Rate::Frame,
                    Rate::Frame => Rate::Refused(
                        "Array to Texture reads an array of a block, not a frame value.".to_owned(),
                    ),
                    refused => refused,
                },
            };
        }
        if node.is(LEVEL) {
            return match edges.iter().find(|e| e.target_handle == "samples") {
                None => Rate::Refused("Level needs its samples linked from a block.".to_owned()),
                Some(edge) => match self.rate(&edge.source) {
                    Rate::Block => Rate::Block,
                    Rate::Frame => {
                        Rate::Refused("Level reads a block, not a frame value.".to_owned())
                    }
                    refused => refused,
                },
            };
        }
        let mut block_inputs = false;
        for edge in &edges {
            match self.rate(&edge.source) {
                Rate::Refused(reason) => return Rate::Refused(reason),
                Rate::Frame => {}
                Rate::Block => {
                    block_inputs = true;
                    if node.is(BLOCK_TO_FRAME) {
                        continue;
                    }
                    if let Err(reason) = self.accepts_block(node, &edge.target_handle) {
                        return Rate::Refused(reason);
                    }
                }
            }
        }
        if node.is(BLOCK_TO_FRAME) {
            Rate::Frame
        } else if block_inputs {
            Rate::Block
        } else if BLOCK_CONSUMERS.iter().any(|t| node.is(t)) {
            Rate::Refused(format!(
                "{} needs block samples linked to it.",
                resolve_descriptor(node, self.project).label
            ))
        } else {
            Rate::Frame
        }
    }

    /// Whether `node`'s input `handle` takes a block value, and why not.
    fn accepts_block(&self, node: &GraphNode, handle: &str) -> Result<(), String> {
        if node.is(ARRAY_TO_TEXTURE) {
            return Ok(());
        }
        let descriptor = resolve_descriptor(node, self.project);
        let frame_input = descriptor.inputs.iter().any(|i| i.id == handle && i.frame);
        if frame_input {
            return Err(format!(
                "{} needs a value that's the same for the whole frame: reduce the block with Block to Frame.",
                descriptor.label
            ));
        }
        if self.is_capable(node) {
            return Ok(());
        }
        if descriptor.cpu.is_none() {
            return Err(format!(
                "{} is computed per pixel: a block value reaches pixels only through a frame value or a texture.",
                descriptor.label
            ));
        }
        Err(format!(
            "{} isn't computed at block rate yet.",
            descriptor.label
        ))
    }

    /// Whether a node computes block values: a block source, Level, or a
    /// kernel over one-component floats.
    fn is_capable(&self, node: &GraphNode) -> bool {
        if node.is(BLOCK_WAVE) || BLOCK_CONSUMERS.iter().any(|t| node.is(t)) {
            return true;
        }
        let descriptor = resolve_descriptor(node, self.project);
        if descriptor.kernel.is_none() {
            return false;
        }
        let resolved = self.types.resolve(self.project, node, &TypeBindings::new());
        resolved.output_type == WgslType::F32
            && resolved.input_types.values().all(|t| *t == WgslType::F32)
    }
}

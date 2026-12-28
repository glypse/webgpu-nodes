//! Runs a block tier over whole audio ahead of time and keeps what its blocks
//! produced, so seeking reads a block at a time rather than running again.

use std::collections::BTreeMap;

use frame_ir::block::{BlockInput, HoldStats, LiveProgram, Reduction};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::block::{BlockTier, BlockTierError, lower_block_tier};
use crate::assets::DecodedAudio;
use crate::graph::GraphProject;
use crate::nodes::block::{ARRAY_TO_TEXTURE, AUDIO_IN, BLOCK_LENGTH, BLOCK_RATE};

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TrackError {
    #[error("{0} has no audio to read")]
    MissingAudio(String),
    #[error("{0} asks for a channel the audio doesn't have")]
    NoChannel(String),
    #[error("{node} has no output \"{handle}\"")]
    NoOutput { node: String, handle: String },
    #[error("the block tier reads frame values, which a whole-file analysis can't give yet")]
    FrameInputs,
    #[error("a live analysis needs every Audio In on the microphone, or none")]
    FileInLive,
    #[error("{0}")]
    Lowering(String),
    #[error("the analysis can't be read: {0}")]
    Corrupt(String),
}

impl From<BlockTierError> for TrackError {
    fn from(error: BlockTierError) -> Self {
        Self::Lowering(error.to_string())
    }
}

/// How a Block to Frame node reduces the samples since the last frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Reduce {
    Peak,
    Mean,
    Latest,
}

impl From<Reduction> for Reduce {
    fn from(reduction: Reduction) -> Self {
        match reduction {
            Reduction::Rms | Reduction::Peak => Self::Peak,
            Reduction::Mean => Self::Mean,
            Reduction::Latest => Self::Latest,
        }
    }
}

/// A tapped array output: its node, handle, the offset of its values in a block's row, and its width.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Tap {
    node: String,
    handle: String,
    offset: usize,
    width: usize,
}

/// A Block to Frame node's stats for every block, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct HoldTrack {
    node: String,
    reduction: Reduce,
    stats: Vec<HoldStats>,
}

/// The values of tapped block outputs for every block of a file, and the
/// stats of each Block to Frame node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockTrack {
    taps: Vec<Tap>,
    row: usize,
    blocks: usize,
    values: Vec<f32>,
    holds: Vec<HoldTrack>,
}

/// The block containing `seconds`, clamped to a file of `blocks` blocks.
fn block_index(seconds: f64, blocks: usize) -> usize {
    let index = (seconds * BLOCK_RATE / BLOCK_LENGTH as f64).floor();
    index.clamp(0.0, (blocks - 1) as f64) as usize
}

impl BlockTrack {
    pub fn blocks(&self) -> usize {
        self.blocks
    }

    /// Tap `tap` of block `block`.
    pub fn block(&self, block: usize, tap: usize) -> Option<&[f32]> {
        if block >= self.blocks {
            return None;
        }
        let Tap { offset, width, .. } = self.taps.get(tap)?;
        let start = block * self.row + offset;
        Some(&self.values[start..start + width])
    }

    /// Tap `tap` at `seconds` into the file: the block containing that time, or
    /// the nearest block when the time is past either end.
    pub fn at(&self, seconds: f64, tap: usize) -> Option<&[f32]> {
        if self.blocks == 0 {
            return None;
        }
        self.block(block_index(seconds, self.blocks), tap)
    }

    /// The array tap of output `handle` of `node`, if the analysis tapped it.
    pub fn tap_of(&self, node: &str, handle: &str) -> Option<usize> {
        self.taps
            .iter()
            .position(|t| t.node == node && t.handle == handle)
    }

    /// The array tapped as `node`'s `handle` at `seconds`, from the last block
    /// that has ended by then: what a block-rate array has when a frame at that
    /// time is drawn. Before the first block ends, the array is silence.
    pub fn array_at(&self, node: &str, handle: &str, seconds: f64) -> Option<Vec<f32>> {
        let tap = self.tap_of(node, handle)?;
        let width = self.taps[tap].width;
        let Some(block) = self.completed(seconds) else {
            return Some(vec![0.0; width]);
        };
        self.block(block, tap).map(<[f32]>::to_vec)
    }

    /// The value of the Block to Frame node `node` at a frame at `seconds` that
    /// lasted `delta`: its reduction over the blocks that ended since the
    /// previous frame. With none, the value of the last block that ended.
    pub fn hold(&self, node: &str, seconds: f64, delta: f64) -> Option<f64> {
        let track = self.holds.iter().find(|h| h.node == node)?;
        let Some(last) = self.completed(seconds) else {
            return Some(0.0);
        };
        let first = self.first_in_window(seconds - delta).min(last);
        let window = &track.stats[first..=last];
        Some(match track.reduction {
            Reduce::Latest => window.last().map_or(0.0, |s| s.latest),
            Reduce::Peak => window.iter().fold(0.0_f64, |m, s| m.max(s.peak)),
            Reduce::Mean => {
                let (sum, count) = window.iter().fold((0.0, 0u64), |(sum, count), s| {
                    (sum + s.sum, count + s.count)
                });
                if count == 0 { 0.0 } else { sum / count as f64 }
            }
        })
    }

    /// The index of the last block that has ended by `seconds`, if one has.
    fn completed(&self, seconds: f64) -> Option<usize> {
        if self.blocks == 0 {
            return None;
        }
        let ended = (seconds * BLOCK_RATE / BLOCK_LENGTH as f64).floor();
        if ended < 1.0 {
            return None;
        }
        Some((ended as usize - 1).min(self.blocks - 1))
    }

    /// The first block that ends after `seconds`.
    fn first_in_window(&self, seconds: f64) -> usize {
        let ended = (seconds * BLOCK_RATE / BLOCK_LENGTH as f64).floor();
        ended.max(0.0) as usize
    }

    /// The track as bytes, for handing a worker's analysis to the page.
    pub fn to_bytes(&self) -> Result<Vec<u8>, TrackError> {
        postcard::to_allocvec(self).map_err(|e| TrackError::Corrupt(e.to_string()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, TrackError> {
        postcard::from_bytes(bytes).map_err(|e| TrackError::Corrupt(e.to_string()))
    }
}

/// The samples each of a tier's audio inputs gets, from the decoded assets by id.
pub fn audio_samples(
    tier: &BlockTier,
    assets: &BTreeMap<String, DecodedAudio>,
) -> Result<Vec<Vec<f32>>, TrackError> {
    tier.audio_inputs
        .iter()
        .map(|input| {
            // A microphone has no file: a whole-file analysis reads it as silence.
            if input.microphone {
                return Ok(Vec::new());
            }
            let audio = input
                .asset
                .as_deref()
                .and_then(|id| assets.get(id))
                .ok_or_else(|| TrackError::MissingAudio(input.node.clone()))?;
            audio
                .samples(input.channel)
                .ok_or_else(|| TrackError::NoChannel(input.node.clone()))
        })
        .collect()
}

/// The `(node, handle)` outputs the root's Array to Texture nodes read, which a
/// whole-file analysis taps so the runtime can upload them.
pub fn array_taps(project: &GraphProject) -> Vec<(String, String)> {
    let root = project.root();
    root.nodes()
        .iter()
        .filter(|node| node.is(ARRAY_TO_TEXTURE))
        .flat_map(|node| {
            root.edges_into(&node.id)
                .filter(|edge| edge.target_handle == "array")
                .map(|edge| (edge.source.clone(), edge.source_handle.clone()))
        })
        .collect()
}

/// Analyses the root document's audio over every block, tapping the arrays its
/// Array to Texture nodes read. `assets` are the decoded audio files by asset id.
pub fn analyse_project(
    project: &GraphProject,
    assets: &BTreeMap<String, DecodedAudio>,
) -> Result<BlockTrack, TrackError> {
    let tier = lower_block_tier(project)?;
    let samples = audio_samples(&tier, assets)?;
    let taps = array_taps(project);
    let taps: Vec<(&str, &str)> = taps
        .iter()
        .map(|(node, handle)| (node.as_str(), handle.as_str()))
        .collect();
    analyse(&tier, &samples, &taps)
}

/// Where each tapped output sits in a block's row of values, and its register.
fn tap_layout(
    tier: &BlockTier,
    taps: &[(&str, &str)],
) -> Result<(Vec<u32>, Vec<Tap>, usize), TrackError> {
    let program = &tier.program;
    let mut registers = Vec::with_capacity(taps.len());
    let mut layout = Vec::with_capacity(taps.len());
    let mut row = 0;
    for &(node, handle) in taps {
        let reg = tier
            .register(node, handle)
            .ok_or_else(|| TrackError::NoOutput {
                node: node.to_owned(),
                handle: handle.to_owned(),
            })?;
        let width = program.column_len(reg);
        layout.push(Tap {
            node: node.to_owned(),
            handle: handle.to_owned(),
            offset: row,
            width,
        });
        row += width;
        registers.push(reg);
    }
    Ok((registers, layout, row))
}

/// Runs `tier` over every block of `samples` (one vector per audio input, in
/// the order of `tier.audio_inputs`), keeping the outputs `taps` names as
/// `(node, handle)` pairs and every Block to Frame's stats. Samples past a
/// shorter input's end are silence.
pub fn analyse(
    tier: &BlockTier,
    samples: &[Vec<f32>],
    taps: &[(&str, &str)],
) -> Result<BlockTrack, TrackError> {
    if !tier.frame_inputs.is_empty() {
        return Err(TrackError::FrameInputs);
    }
    let program = &tier.program;
    let (registers, layout, row) = tap_layout(tier, taps)?;

    let reductions = program.frame_reductions();
    let mut holds: Vec<HoldTrack> = tier
        .frame_outputs
        .iter()
        .zip(&reductions)
        .map(|(node, reduction)| HoldTrack {
            node: node.clone(),
            reduction: (*reduction).into(),
            stats: Vec::new(),
        })
        .collect();

    let length = samples.iter().map(Vec::len).max().unwrap_or(0);
    let blocks = length.div_ceil(BLOCK_LENGTH as usize);
    let block_len = BLOCK_LENGTH as usize;
    let mut run = program.run_state();
    let mut buffers = vec![[0f32; BLOCK_LENGTH as usize]; samples.len()];
    let mut values = Vec::with_capacity(blocks * row);
    let mut block_holds = Vec::with_capacity(holds.len());
    for block in 0..blocks {
        let start = block * block_len;
        for (buffer, source) in buffers.iter_mut().zip(samples) {
            for (i, slot) in buffer.iter_mut().enumerate() {
                *slot = source.get(start + i).copied().unwrap_or(0.0);
            }
        }
        let slices: Vec<&[f32]> = buffers.iter().map(|b| b.as_slice()).collect();
        program.run_block(
            &mut run,
            BlockInput {
                samples: &slices,
                frame: &[],
            },
        );
        for &reg in &registers {
            values.extend(run.elements(reg).map(|x| x as f32));
        }
        program.take_block_holds(&mut run, &mut block_holds);
        for (track, stats) in holds.iter_mut().zip(&block_holds) {
            track.stats.push(*stats);
        }
    }
    Ok(BlockTrack {
        taps: layout,
        row,
        blocks,
        values,
        holds,
    })
}

/// What a live reader needs to take a slot apart (see `LiveProgram`): where
/// each tapped output and each frame output's hold sits, and how the holds reduce.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LiveLayout {
    pub samples: usize,
    /// Whether the Audio Ins read the microphone. A live program is only run when they do.
    pub microphone: bool,
    pub slot_len: usize,
    taps: Vec<Tap>,
    holds: Vec<LiveHold>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct LiveHold {
    node: String,
    reduction: Reduce,
}

/// Whether an Audio In of any definition is set to the microphone: a project without one
/// has no live tier to lower.
pub fn uses_microphone(project: &GraphProject) -> bool {
    project.documents_with_library().any(|(_, definition, _)| {
        definition.nodes().iter().any(|node| {
            node.is(AUDIO_IN)
                && node.data.settings.get("source").map(String::as_str) == Some("microphone")
        })
    })
}

/// The program a live reader runs block by block, and the layout of its slots.
/// Audio Ins either all read the microphone or none does: a live program gives
/// every sample input the microphone, so it can't mix in a file.
pub fn live_tier(project: &GraphProject) -> Result<(LiveProgram, LiveLayout), TrackError> {
    let tier = lower_block_tier(project)?;
    if !tier.frame_inputs.is_empty() {
        return Err(TrackError::FrameInputs);
    }
    let microphones = tier
        .audio_inputs
        .iter()
        .filter(|input| input.microphone)
        .count();
    if microphones > 0 && microphones < tier.audio_inputs.len() {
        return Err(TrackError::FileInLive);
    }
    let taps = array_taps(project);
    let taps: Vec<(&str, &str)> = taps
        .iter()
        .map(|(node, handle)| (node.as_str(), handle.as_str()))
        .collect();
    let (registers, taps, _) = tap_layout(&tier, &taps)?;
    let holds = tier
        .frame_outputs
        .iter()
        .zip(tier.program.frame_reductions())
        .map(|(node, reduction)| LiveHold {
            node: node.clone(),
            reduction: reduction.into(),
        })
        .collect();
    let samples = tier.audio_inputs.len();
    let program = LiveProgram::new(tier.program, registers, samples);
    let layout = LiveLayout {
        samples,
        microphone: microphones > 0,
        slot_len: program.slot_len(),
        taps,
        holds,
    };
    Ok((program, layout))
}

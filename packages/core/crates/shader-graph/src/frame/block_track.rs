//! Runs a block tier over whole audio ahead of time and keeps what its blocks
//! produced, so seeking reads the block at a time rather than running again.

use std::collections::BTreeMap;

use frame_ir::block::{BlockInput, Reg};
use thiserror::Error;

use super::block::BlockTier;
use crate::assets::DecodedAudio;
use crate::nodes::block::{BLOCK_LENGTH, BLOCK_RATE};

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
}

/// The values of tapped block outputs for every block of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockTrack {
    /// Each tap's offset within a block's row, and its width (1 for a scalar).
    taps: Vec<(usize, usize)>,
    row: usize,
    blocks: usize,
    values: Vec<f32>,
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
        let (offset, width) = *self.taps.get(tap)?;
        let start = block * self.row + offset;
        Some(&self.values[start..start + width])
    }

    /// Tap `tap` at `seconds` into the file: the block containing that time, or
    /// the nearest block when the time is past either end.
    pub fn at(&self, seconds: f64, tap: usize) -> Option<&[f32]> {
        if self.blocks == 0 {
            return None;
        }
        let index = (seconds * BLOCK_RATE / BLOCK_LENGTH as f64).floor();
        self.block(index.clamp(0.0, (self.blocks - 1) as f64) as usize, tap)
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

/// Runs `tier` over every block of `samples` (one vector per audio input, in
/// the order of `tier.audio_inputs`), keeping the outputs `taps` names as
/// `(node, handle)` pairs. Samples past a shorter input's end are silence.
pub fn analyse(
    tier: &BlockTier,
    samples: &[Vec<f32>],
    taps: &[(&str, &str)],
) -> Result<BlockTrack, TrackError> {
    if !tier.frame_inputs.is_empty() {
        return Err(TrackError::FrameInputs);
    }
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
        let width = match reg {
            Reg::Scalar(_) => 1,
            Reg::Column(r) => program.column_len(r),
        };
        layout.push((row, width));
        row += width;
        registers.push(reg);
    }

    let length = samples.iter().map(Vec::len).max().unwrap_or(0);
    let blocks = length.div_ceil(BLOCK_LENGTH as usize);
    let block_len = BLOCK_LENGTH as usize;
    let mut run = program.run_state();
    let mut buffers = vec![[0f32; BLOCK_LENGTH as usize]; samples.len()];
    let mut values = Vec::with_capacity(blocks * row);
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
        for reg in &registers {
            match reg {
                Reg::Scalar(r) => values.push(run.scalar(*r).v[0] as f32),
                Reg::Column(r) => values.extend(run.column(*r).iter().map(|&x| x as f32)),
            }
        }
    }
    Ok(BlockTrack {
        taps: layout,
        row,
        blocks,
        values,
    })
}

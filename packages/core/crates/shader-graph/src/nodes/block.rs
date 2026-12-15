//! Nodes of the block tier: block-rate values, one array of samples per block.

use crate::types::{NodeCategory, NodeInputDef, NodeOutputDef, NodeSetting, WgslType};

use super::builders::*;

type D = crate::types::NodeDescriptor;

/// Samples in a block: every block value is an array of this length.
pub const BLOCK_LENGTH: u32 = 128;
/// Samples a second. Every source is resampled to this rate.
pub const BLOCK_RATE: f64 = 48_000.0;

pub const LEVEL: &str = "level";
pub const BLOCK_TO_FRAME: &str = "block-to-frame";
pub const BLOCK_WAVE: &str = "test-block-wave";

const REDUCE: &str = "reduce";

fn block_array() -> WgslType {
    WgslType::Array(BLOCK_LENGTH)
}

pub(super) fn block_nodes() -> Vec<D> {
    // Developer-only until a live source and a frame crossing make them usable end to end.
    let level = D::new(LEVEL, "Level", NodeCategory::Misc)
        .dev()
        .inputs(vec![NodeInputDef::new(
            "samples",
            "Samples",
            &[block_array()],
        )])
        .outputs(vec![
            NodeOutputDef::new("rms", "RMS", WgslType::F32),
            NodeOutputDef::new("peak", "Peak", WgslType::F32),
        ])
        .static_outputs();
    let to_frame = D::new(BLOCK_TO_FRAME, "Block to Frame", NodeCategory::Misc)
        .dev()
        .inputs(vec![NodeInputDef::new(
            "value",
            "Value",
            &[WgslType::F32, block_array()],
        )])
        .outputs(vec![NodeOutputDef::new("value", "Value", WgslType::F32)])
        .settings(vec![NodeSetting::new(
            REDUCE,
            "Reduce",
            &[("latest", "Latest"), ("peak", "Peak"), ("mean", "Mean")],
        )])
        .static_outputs();
    let wave = D::new(BLOCK_WAVE, "⚠ Test: Block Wave", NodeCategory::Misc)
        .dev()
        .settings(vec![NodeSetting::new(
            "shape",
            "Shape",
            &[("sine", "Sine"), ("ramp", "Ramp")],
        )])
        .inputs(vec![
            NodeInputDef::new("frequency", "Frequency", &[WgslType::F32]),
            NodeInputDef::new("amplitude", "Amplitude", &[WgslType::F32]),
        ])
        .defaults(float_values([("frequency", 440.0), ("amplitude", 1.0)]))
        .outputs(vec![NodeOutputDef::new(
            "samples",
            "Samples",
            block_array(),
        )])
        .static_outputs();
    vec![level, to_frame, wave]
}

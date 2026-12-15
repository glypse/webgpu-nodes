//! Nodes of the block tier: block-rate values, one array of samples per block.

use crate::assets::AssetKind;
use crate::types::{
    NodeCategory, NodeData, NodeInputDef, NodeOutputDef, NodeSetting, NodeWidget, WgslType,
};

use super::builders::*;

type D = crate::types::NodeDescriptor;

/// Samples in a block: every block value is an array of this length.
pub const BLOCK_LENGTH: u32 = 128;
/// Samples a second. Every source is resampled to this rate.
pub const BLOCK_RATE: f64 = 48_000.0;

pub const AUDIO_IN: &str = "audio-in";
pub const LEVEL: &str = "level";
pub const SPECTRUM: &str = "spectrum";
pub const BANDS: &str = "bands";
pub const SMOOTH: &str = "smooth";
pub const ENVELOPE: &str = "envelope";
pub const ONSET: &str = "onset";
pub const BLOCK_TO_FRAME: &str = "block-to-frame";
pub const ARRAY_TO_TEXTURE: &str = "array-to-texture";
pub const BLOCK_WAVE: &str = "test-block-wave";

/// Node types that compute block values from block values.
pub const BLOCK_CONSUMERS: [&str; 6] = [LEVEL, SPECTRUM, BANDS, SMOOTH, ENVELOPE, ONSET];

/// Whether a node type is computed by the block tier. Those have no shader code
/// of their own: a block value reaches a pixel only through a frame value or a texture.
pub fn is_block_tier_node(type_id: &str) -> bool {
    [
        AUDIO_IN,
        LEVEL,
        SPECTRUM,
        BANDS,
        SMOOTH,
        ENVELOPE,
        ONSET,
        BLOCK_TO_FRAME,
        BLOCK_WAVE,
        ARRAY_TO_TEXTURE,
    ]
    .contains(&type_id)
}

/// The settings of an Audio In node: the mix of all channels, or one of them (1-based).
const CHANNEL: &str = "channel";
const WINDOW: &str = "window";
const SCALE: &str = "scale";
const COUNT: &str = "count";
const SPACING: &str = "spacing";

/// Where an Audio In's samples come from: its file, or the microphone (live, see `frame::block_live`).
const SOURCE: &str = "source";
const SOURCE_OPTIONS: [(&str, &str); 2] = [("file", "File"), ("microphone", "Microphone")];

const CHANNEL_OPTIONS: [(&str, &str); 9] = [
    ("mix", "Mix"),
    ("1", "1"),
    ("2", "2"),
    ("3", "3"),
    ("4", "4"),
    ("5", "5"),
    ("6", "6"),
    ("7", "7"),
    ("8", "8"),
];
const WINDOW_OPTIONS: [(&str, &str); 3] = [("512", "512"), ("1024", "1024"), ("2048", "2048")];
const SCALE_OPTIONS: [(&str, &str); 2] = [("linear", "Linear"), ("db", "Decibels")];
const COUNT_OPTIONS: [(&str, &str); 3] = [("8", "8"), ("16", "16"), ("32", "32")];
const SPACING_OPTIONS: [(&str, &str); 2] = [("log", "Logarithmic"), ("mel", "Mel")];

/// The spectrum lengths a node taking one accepts: those of the windows.
const SPECTRUM_TYPES: [WgslType; 3] = [
    WgslType::Array(256),
    WgslType::Array(512),
    WgslType::Array(1024),
];

/// The arrays an Array to Texture node takes: every length a block value has.
const ARRAY_TYPES: [WgslType; 7] = [
    WgslType::Array(BLOCK_LENGTH),
    WgslType::Array(256),
    WgslType::Array(512),
    WgslType::Array(1024),
    WgslType::Array(8),
    WgslType::Array(16),
    WgslType::Array(32),
];

const REDUCE: &str = "reduce";

fn block_array() -> WgslType {
    WgslType::Array(BLOCK_LENGTH)
}

/// The window a spectrum node's setting picks: its bins are half of it.
pub fn window_of(data: &NodeData) -> u32 {
    window_setting().value(data).parse().unwrap_or(512)
}

/// The number of bands a Bands node's setting picks.
pub fn band_count_of(data: &NodeData) -> u32 {
    count_setting().value(data).parse().unwrap_or(8)
}

fn window_setting() -> NodeSetting {
    NodeSetting::new(WINDOW, "Window", &WINDOW_OPTIONS)
}

fn scale_setting() -> NodeSetting {
    NodeSetting::new(SCALE, "Scale", &SCALE_OPTIONS)
}

fn count_setting() -> NodeSetting {
    NodeSetting::new(COUNT, "Bands", &COUNT_OPTIONS)
}

fn spacing_setting() -> NodeSetting {
    NodeSetting::new(SPACING, "Spacing", &SPACING_OPTIONS)
}

/// The mix or one channel of an audio asset, or the microphone, as samples for each block.
fn audio_in_descriptor() -> D {
    let mut d = D::new(AUDIO_IN, "Audio In", NodeCategory::Input)
        .aliases(&["Sound", "Audio File In", "Music"])
        .settings(vec![
            NodeSetting::new(SOURCE, "Source", &SOURCE_OPTIONS),
            NodeSetting::new(CHANNEL, "Channel", &CHANNEL_OPTIONS),
        ])
        .outputs(vec![NodeOutputDef::new(
            "samples",
            "Samples",
            block_array(),
        )])
        .static_outputs()
        .defaults(NodeData::default());
    d.widget = Some(NodeWidget::Asset(AssetKind::Audio));
    d
}

/// The bins of a windowed spectrum: `window / 2` of them, bin `k` at `k * rate / window`.
pub fn spectrum_descriptor(data: &NodeData) -> D {
    let bins = window_of(data) / 2;
    D::new(SPECTRUM, "Spectrum", NodeCategory::Misc)
        .aliases(&["FFT", "Frequency Spectrum"])
        .settings(vec![window_setting(), scale_setting()])
        .inputs(vec![NodeInputDef::new(
            "samples",
            "Samples",
            &[block_array()],
        )])
        .outputs(vec![NodeOutputDef::new(
            "spectrum",
            "Spectrum",
            WgslType::Array(bins),
        )])
        .static_outputs()
}

/// The power mean of a spectrum's magnitudes over each band.
pub fn bands_descriptor(data: &NodeData) -> D {
    D::new(BANDS, "Bands", NodeCategory::Misc)
        .settings(vec![count_setting(), spacing_setting()])
        .inputs(vec![NodeInputDef::new(
            "spectrum",
            "Spectrum",
            &SPECTRUM_TYPES,
        )])
        .outputs(vec![NodeOutputDef::new(
            "bands",
            "Bands",
            WgslType::Array(band_count_of(data)),
        )])
        .static_outputs()
}

/// A one-pole follower of a value, moving towards it with the time constant `time` (seconds).
fn smooth_descriptor() -> D {
    D::new(SMOOTH, "Smooth", NodeCategory::Misc)
        .inputs(vec![
            NodeInputDef::new("value", "Value", &[WgslType::F32, block_array()]),
            NodeInputDef::new("time", "Time", &[WgslType::F32]),
        ])
        .outputs(vec![NodeOutputDef::new("value", "Value", WgslType::F32)])
        .primary("value")
        .defaults(float_values([("time", 0.05)]))
}

/// A follower of a value's magnitude, rising with `attack` and falling with `release` seconds.
fn envelope_descriptor() -> D {
    D::new(ENVELOPE, "Envelope", NodeCategory::Misc)
        .inputs(vec![
            NodeInputDef::new("value", "Value", &[WgslType::F32, block_array()]),
            NodeInputDef::new("attack", "Attack", &[WgslType::F32]),
            NodeInputDef::new("release", "Release", &[WgslType::F32]),
        ])
        .outputs(vec![NodeOutputDef::new("value", "Value", WgslType::F32)])
        .primary("value")
        .defaults(float_values([("attack", 0.01), ("release", 0.2)]))
}

/// The spectral flux of a spectrum against its running mean, and a trigger where it
/// is `threshold` times that mean (at most once per `refractory` seconds).
fn onset_descriptor() -> D {
    D::new(ONSET, "Onset", NodeCategory::Misc)
        .inputs(vec![
            NodeInputDef::new("spectrum", "Spectrum", &SPECTRUM_TYPES),
            NodeInputDef::new("threshold", "Threshold", &[WgslType::F32]),
            NodeInputDef::new("refractory", "Refractory", &[WgslType::F32]),
        ])
        .outputs(vec![
            NodeOutputDef::new("flux", "Flux", WgslType::F32),
            NodeOutputDef::new("trigger", "Trigger", WgslType::F32),
        ])
        .defaults(float_values([("threshold", 2.0), ("refractory", 0.05)]))
        .static_outputs()
}

/// A block-rate array as a 1D texture, one texel per element, rewritten each frame.
fn array_to_texture_descriptor() -> D {
    D::new(ARRAY_TO_TEXTURE, "Array to Texture", NodeCategory::Texture)
        .inputs(vec![NodeInputDef::new("array", "Array", &ARRAY_TYPES)])
        .outputs(vec![NodeOutputDef::new(
            "texture",
            "Texture",
            WgslType::Texture,
        )])
        .static_outputs()
}

pub(super) fn block_nodes() -> Vec<D> {
    let level = D::new(LEVEL, "Level", NodeCategory::Misc)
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
    let to_frame = D::new(BLOCK_TO_FRAME, "Block to Frame", NodeCategory::Converter)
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
    vec![
        audio_in_descriptor(),
        level,
        to_frame,
        wave,
        spectrum_descriptor(&NodeData::default()),
        bands_descriptor(&NodeData::default()),
        smooth_descriptor(),
        envelope_descriptor(),
        onset_descriptor(),
        array_to_texture_descriptor(),
    ]
}

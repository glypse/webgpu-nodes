//! Audio for the browser: clips the page decodes or Rust reads from WAV, the
//! block tier run over them ahead of time, and the stored analysis read by frame.

use std::collections::BTreeMap;

use shader_graph::assets::{DecodedAudio, ImportFile, decode_wav, describe_decoded_audio};
use shader_graph::frame::{BlockTrack, analyse_project, live_tier};
use shader_graph::graph::GraphProject;
use wasm_bindgen::prelude::*;

use crate::js_error;

/// One audio file's decoded channels, resampled to the block rate.
#[wasm_bindgen(js_name = AudioClip)]
pub struct AudioClip {
    inner: DecodedAudio,
}

#[wasm_bindgen(js_class = AudioClip)]
impl AudioClip {
    /// A WAV file's audio, read in Rust.
    #[wasm_bindgen(js_name = fromWav)]
    pub fn from_wav(bytes: &[u8]) -> Result<AudioClip, JsError> {
        Ok(Self {
            inner: decode_wav(bytes).map_err(js_error)?,
        })
    }

    /// Audio the page decoded: each channel's `samples` in turn, `channels` of them, at `rate` Hz.
    #[wasm_bindgen(js_name = fromChannels)]
    pub fn from_channels(samples: &[f32], channels: u32, rate: u32) -> Result<AudioClip, JsError> {
        let count = channels as usize;
        if count == 0 || !samples.len().is_multiple_of(count) {
            return Err(js_error("the samples aren't a whole number of frames"));
        }
        let frames = samples.len() / count;
        let planar = samples.chunks(frames.max(1)).map(<[f32]>::to_vec).collect();
        Ok(Self {
            inner: DecodedAudio::from_channels(planar, rate).map_err(js_error)?,
        })
    }

    pub fn channels(&self) -> u32 {
        self.inner.channel_count() as u32
    }

    pub fn seconds(&self) -> f64 {
        self.inner.seconds
    }
}

/// The clips of a project's audio assets, by asset id.
#[derive(Default)]
#[wasm_bindgen(js_name = AudioSet)]
pub struct AudioSet {
    clips: BTreeMap<String, DecodedAudio>,
}

#[wasm_bindgen(js_class = AudioSet)]
impl AudioSet {
    #[wasm_bindgen(constructor)]
    pub fn new() -> AudioSet {
        Self::default()
    }

    pub fn add(&mut self, asset: &str, clip: &AudioClip) {
        self.clips.insert(asset.to_owned(), clip.inner.clone());
    }
}

/// The block tier of `project_json` run over every block of `clips`.
#[wasm_bindgen(js_name = analyseAudio)]
pub fn analyse_audio(project_json: &str, clips: &AudioSet) -> Result<BlockTrackHandle, JsError> {
    let project = GraphProject::from_json(project_json).map_err(|e| js_error(format!("{e:?}")))?;
    let inner = analyse_project(&project, &clips.clips).map_err(js_error)?;
    Ok(BlockTrackHandle { inner })
}

/// A whole file's analysis, read by the frame at any time.
#[wasm_bindgen(js_name = BlockTrack)]
pub struct BlockTrackHandle {
    inner: BlockTrack,
}

#[wasm_bindgen(js_class = BlockTrack)]
impl BlockTrackHandle {
    #[wasm_bindgen(js_name = fromBytes)]
    pub fn from_bytes(bytes: &[u8]) -> Result<BlockTrackHandle, JsError> {
        Ok(Self {
            inner: BlockTrack::from_bytes(bytes).map_err(js_error)?,
        })
    }

    #[wasm_bindgen(js_name = toBytes)]
    pub fn to_bytes(&self) -> Result<Vec<u8>, JsError> {
        self.inner.to_bytes().map_err(js_error)
    }

    pub fn blocks(&self) -> usize {
        self.inner.blocks()
    }

    /// The value of the Block to Frame node `node` at a frame at `time` lasting `delta`; NaN when there's no such node.
    pub fn hold(&self, node: &str, time: f64, delta: f64) -> f64 {
        self.inner.hold(node, time, delta).unwrap_or(f64::NAN)
    }

    /// The array tapped as `node`'s `handle` at `time`, or nothing when it isn't tapped.
    #[wasm_bindgen(js_name = arrayAt)]
    pub fn array_at(&self, node: &str, handle: &str, time: f64) -> Option<Vec<f32>> {
        self.inner.array_at(node, handle, time)
    }
}

/// An imported audio file's asset description, as JSON, from its decoded audio.
#[wasm_bindgen(js_name = describeAudio)]
pub fn describe_audio(
    id: &str,
    name: &str,
    mime: &str,
    bytes: &[u8],
    clip: &AudioClip,
) -> Result<String, JsError> {
    let asset = describe_decoded_audio(id, ImportFile { name, mime, bytes }, &clip.inner);
    serde_json::to_string(&asset).map_err(js_error)
}

/// The live program of a project's block tier (every Audio In reads the microphone), serialised for the worklet.
#[wasm_bindgen(js_name = liveProgram)]
pub fn live_program(project_json: &str) -> Result<Vec<u8>, JsError> {
    let project = GraphProject::from_json(project_json).map_err(|e| js_error(format!("{e:?}")))?;
    let (program, _) = live_tier(&project).map_err(js_error)?;
    postcard::to_allocvec(&program).map_err(js_error)
}

/// The layout of the slots `liveProgram` writes, as JSON.
#[wasm_bindgen(js_name = liveLayout)]
pub fn live_layout(project_json: &str) -> Result<String, JsError> {
    let project = GraphProject::from_json(project_json).map_err(|e| js_error(format!("{e:?}")))?;
    let (_, layout) = live_tier(&project).map_err(js_error)?;
    serde_json::to_string(&layout).map_err(js_error)
}

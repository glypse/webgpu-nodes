//! Recordings of live values for the browser: the file written from what a host measured, its
//! description as an asset, and a playback that gives the values of each frame in place of the
//! devices (`frame-ir`'s `recording.rs` says how).

use frame_ir::recording::{Playback, Recording};
use shader_graph::assets::NoVideos;
use shader_graph::assets::{ImportFile, RECORDING_MIME, describe_asset};
use wasm_bindgen::prelude::*;

use crate::js_error;

/// A recording's file, from `names` (a JSON list), the `times` of its frames and their `values`:
/// the column of each name in turn, a value for each frame. A NaN is the default of its name.
#[wasm_bindgen(js_name = encodeRecording)]
pub fn encode_recording(names: &str, times: &[f64], values: &[f32]) -> Result<Vec<u8>, JsError> {
    let names: Vec<String> = serde_json::from_str(names).map_err(js_error)?;
    let frames = times.len();
    if frames == 0 || values.len() != names.len() * frames {
        return Err(js_error(
            "the values aren't a column of every frame for every name",
        ));
    }
    let columns = if names.is_empty() {
        Vec::new()
    } else {
        values.chunks(frames).map(<[f32]>::to_vec).collect()
    };
    let recording = Recording::new(names, times.to_vec(), columns).map_err(js_error)?;
    Ok(recording.to_bytes())
}

/// The asset of a recording's file, as JSON; refused when the file isn't a readable recording.
#[wasm_bindgen(js_name = describeRecording)]
pub fn describe_recording(id: &str, name: &str, bytes: &[u8]) -> Result<String, JsError> {
    // The file keeps the extension of recordings; the asset's name is without it.
    let filename = format!("{name}.wgrec");
    let file = ImportFile {
        name: &filename,
        mime: RECORDING_MIME,
        bytes,
    };
    let asset = describe_asset(id, file, &NoVideos).map_err(js_error)?;
    serde_json::to_string(&asset).map_err(js_error)
}

/// A recording played along the project's time.
#[wasm_bindgen(js_name = RecordingPlayback)]
pub struct RecordingPlayback {
    inner: Playback,
}

#[wasm_bindgen(js_class = RecordingPlayback)]
impl RecordingPlayback {
    /// Reads a recording's file, refusing a damaged one with a sentence that says why.
    #[wasm_bindgen(js_name = fromBytes)]
    pub fn from_bytes(bytes: &[u8]) -> Result<RecordingPlayback, JsError> {
        let recording = Recording::from_bytes(bytes)
            .map_err(|e| js_error(format!("The recording can't be read: {e}.")))?;
        Ok(Self {
            inner: Playback::new(recording),
        })
    }

    /// The next `advance` is a jump in time: it gives the values then and replays no event.
    pub fn seek(&mut self) {
        self.inner.seek();
    }

    /// Moves to the frame at project `time` seconds.
    pub fn advance(&mut self, time: f64) {
        self.inner.advance(time);
    }

    /// The value of `name` at the frame advanced to, or NaN when it wasn't recorded.
    pub fn value(&self, name: &str) -> f64 {
        self.inner.value(name).unwrap_or(f64::NAN)
    }

    /// The names recorded, as a JSON list.
    pub fn names(&self) -> String {
        serde_json::to_string(self.inner.recording().names()).unwrap_or_default()
    }

    pub fn frames(&self) -> usize {
        self.inner.recording().frames()
    }

    /// Seconds: the time of the last frame.
    pub fn duration(&self) -> f64 {
        self.inner.recording().duration()
    }
}

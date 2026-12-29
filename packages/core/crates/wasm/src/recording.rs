//! Recordings of live values for the browser: the file written from what a host measured, its
//! description as an asset, and a playback that gives the values of each frame in place of the
//! devices (`frame-ir`'s `recording.rs` says how).

use frame_ir::recording::{Playback, Recording, Track};
use shader_graph::assets::NoVideos;
use shader_graph::assets::{ImportFile, RECORDING_MIME, describe_asset};
use wasm_bindgen::prelude::*;

use crate::js_error;

/// The shape of one track of a recording's file: its name, its `width` channels and `changes`, the
/// number of times it changes. The changes' frames and channels come as arrays of all the tracks.
#[derive(serde::Deserialize)]
struct TrackShape {
    name: String,
    width: usize,
    changes: usize,
}

/// A recording's file, from `names` (a JSON list), the `times` of its frames and their `values`:
/// the column of each name in turn, a value for each frame. A NaN is the default of its name.
/// `tracks` is a JSON list of each track's shape; `frames` holds the frame of each change of all
/// the tracks in turn, and `track_values` the channels of each change of all of them in turn.
#[wasm_bindgen(js_name = encodeRecording)]
pub fn encode_recording(
    names: &str,
    times: &[f64],
    values: &[f32],
    tracks: &str,
    frames: &[u32],
    track_values: &[f32],
) -> Result<Vec<u8>, JsError> {
    let names: Vec<String> = serde_json::from_str(names).map_err(js_error)?;
    let shapes: Vec<TrackShape> = serde_json::from_str(tracks).map_err(js_error)?;
    let frame_count = times.len();
    if frame_count == 0 || values.len() != names.len() * frame_count {
        return Err(js_error(
            "the values aren't a column of every frame for every name",
        ));
    }
    let columns = if names.is_empty() {
        Vec::new()
    } else {
        values.chunks(frame_count).map(<[f32]>::to_vec).collect()
    };
    let mut built = Vec::with_capacity(shapes.len());
    let (mut at, mut channel_at): (usize, usize) = (0, 0);
    for shape in shapes {
        let changes = at
            .checked_add(shape.changes)
            .and_then(|end| frames.get(at..end))
            .ok_or_else(|| js_error("the frames of the tracks aren't all there"))?;
        let channels = shape
            .width
            .checked_mul(shape.changes)
            .and_then(|n| track_values.get(channel_at..channel_at + n))
            .ok_or_else(|| js_error("the channels of the tracks aren't all there"))?;
        let track = Track::new(
            shape.name,
            shape.width,
            changes.iter().map(|f| *f as usize).collect(),
            channels.to_vec(),
        )
        .map_err(js_error)?;
        built.push(track);
        at += shape.changes;
        channel_at += shape.width * shape.changes;
    }
    if at != frames.len() || channel_at != track_values.len() {
        return Err(js_error(
            "the tracks don't account for all their frames and channels",
        ));
    }
    let recording = Recording::new(names, times.to_vec(), columns)
        .and_then(|r| r.with_tracks(built))
        .map_err(js_error)?;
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

    /// The tracks, as a JSON list of each one's `name` and `width`; a track's index is its place
    /// in the list.
    pub fn tracks(&self) -> String {
        let tracks: Vec<serde_json::Value> = self
            .inner
            .recording()
            .tracks()
            .iter()
            .map(|t| serde_json::json!({ "name": t.name(), "width": t.width() }))
            .collect();
        serde_json::to_string(&tracks).unwrap_or_default()
    }

    /// The channels of track `index` at the frame advanced to, written into `out` (as wide as the
    /// track) when its change isn't `last`, the change last written into `out`. Returns the change
    /// in effect, or -1 before the track's first change (or for no such track).
    pub fn track(&self, index: usize, out: &mut [f32], last: i32) -> Result<i32, JsError> {
        let Some((values, change)) = self.inner.track_at(index) else {
            return Ok(-1);
        };
        let change = i32::try_from(change).map_err(js_error)?;
        if change != last {
            if out.len() != values.len() {
                return Err(js_error("the array isn't as wide as the track"));
            }
            out.copy_from_slice(values);
        }
        Ok(change)
    }

    pub fn frames(&self) -> usize {
        self.inner.recording().frames()
    }

    /// Seconds: the time of the last frame.
    pub fn duration(&self) -> f64 {
        self.inner.recording().duration()
    }
}

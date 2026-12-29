//! Recordings of live values: what a host measured (`live.rs` names each value) for every frame
//! it drew, kept raw, and played back in place of the devices.
//!
//! # File format
//!
//! Little-endian, in this order:
//!
//! | Part   | Bytes                  | Holds                                                    |
//! | ------ | ---------------------- | -------------------------------------------------------- |
//! | magic  | 4                      | `WGNR`                                                   |
//! | header | 16                     | `u32` version, `u32` names, `u32` frames, `u32` tracks   |
//! | names  | `2 + length`, each     | `u16` length, then that many bytes of text               |
//! | times  | 8 per frame            | `f64` project seconds, strictly increasing               |
//! | values | 4 per frame, per name  | `f32` columns, one for each name in the order of the names |
//! | tracks | see below, each        | a set of numbers a host gave at its own rate             |
//! | check  | 4                      | `u32` CRC-32 of every byte before it                     |
//!
//! A track is `u16` length and its name, `u32` width, `u32` changes, then the frame of each change
//! (`u32`, strictly increasing, below the frame count), then one channel for each of the width:
//! `u8` 0 and one `f32` when the channel never changes over the track, or `u8` 1 and an `f32` for
//! each change. Before a track's first change it gives nothing.
//!
//! A value the device didn't give at a frame is its default (`live::default_of`) in the file: a
//! host writes NaN for it, which [`Recording::new`] replaces. A file whose size, checksum, names,
//! times, values or tracks aren't as above is refused by [`Recording::from_bytes`], with a sentence
//! that says which.
//!
//! # Playback
//!
//! A [`Playback`] gives the values of the frames a host draws, by project time. At the times
//! recorded it gives exactly the values recorded. At any other it follows each name's
//! [`Kind`](crate::live::Kind): a level is the last value at or before the time, an event is shown
//! for one frame each, in order, and a sum is what was recorded since the frame before. After a
//! [`Playback::seek`], or at a time it didn't come to by playing, only levels are given: no event
//! is replayed. Past the end the levels stay, buttons are up (`live::released_at_end`) and no
//! event or movement is left. A track is a level too: its channels are those of the change in
//! effect at the frame of the time.

use std::collections::HashMap;
use std::fmt;

use crate::live::{self, Kind};

const MAGIC: [u8; 4] = *b"WGNR";
/// The version of the format this module reads and writes.
pub const VERSION: u32 = 1;
/// The most names a recording holds.
pub const MAX_NAMES: usize = 4096;
/// The most frames a recording holds: at 240 a second, over 19 hours.
pub const MAX_FRAMES: usize = 1 << 24;
/// The longest a name can be, in bytes.
pub const MAX_NAME_BYTES: usize = 128;
/// How far apart two times can be and still be the same frame, in seconds.
pub const TIME_TOLERANCE: f64 = 1e-6;
/// The most tracks a recording holds.
pub const MAX_TRACKS: usize = 256;
/// The most channels a track holds.
pub const MAX_TRACK_WIDTH: usize = 8192;

const HEADER_BYTES: usize = 20;
const CHECK_BYTES: usize = 4;

/// Whether `name` is the name of a value or a track: lowercase letters, digits and dots.
fn tame(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.')
}

/// Why a recording couldn't be made or read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordingError {
    /// The bytes don't begin as a recording does.
    NotARecording,
    /// A version this code doesn't read.
    Version(u32),
    /// The file ends before what its header says it holds.
    Truncated,
    /// The file goes on past what its header says it holds.
    TrailingBytes,
    /// The checksum isn't the bytes'.
    Checksum,
    /// A name, time or value that can't be.
    Invalid(String),
}

impl fmt::Display for RecordingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotARecording => write!(f, "it isn't a recording"),
            Self::Version(v) => write!(
                f,
                "it was made by a newer version of the editor (format {v}, this reads {VERSION})"
            ),
            Self::Truncated => write!(f, "it is cut short: the file ends before its frames do"),
            Self::TrailingBytes => write!(f, "it has bytes the recording doesn't account for"),
            Self::Checksum => write!(f, "it is damaged: its contents aren't what was saved"),
            Self::Invalid(why) => write!(f, "it is damaged: {why}"),
        }
    }
}

impl std::error::Error for RecordingError {}

fn invalid(why: impl Into<String>) -> RecordingError {
    RecordingError::Invalid(why.into())
}

/// A set of numbers a host gives at its own rate (a hand's points, a face's expressions): each
/// channel's value is kept at the frames where the track changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    name: String,
    /// The frame of each change, strictly increasing.
    frames: Vec<usize>,
    /// One for each channel.
    channels: Vec<Channel>,
}

#[derive(Clone, Debug, PartialEq)]
enum Channel {
    /// The same value at every change: stored once.
    Constant(f32),
    /// Its value at each change, in order.
    Varying(Vec<f32>),
}

impl Track {
    /// A track named `name` of `width` channels, changing at `frames` to `values`: the channels of
    /// each change in turn. A channel whose value is the same at every change is stored once.
    pub fn new(
        name: String,
        width: usize,
        frames: Vec<usize>,
        values: Vec<f32>,
    ) -> Result<Self, RecordingError> {
        if width == 0 || width > MAX_TRACK_WIDTH {
            return Err(invalid(format!(
                "a track has {width} channels, from 1 to {MAX_TRACK_WIDTH}"
            )));
        }
        if frames.len().checked_mul(width) != Some(values.len()) {
            return Err(invalid(
                "its values aren't a channel of every change of the track",
            ));
        }
        let channels = (0..width)
            .map(|c| {
                let column: Vec<f32> = values.iter().skip(c).step_by(width).copied().collect();
                let constant = column
                    .first()
                    .filter(|first| column.iter().all(|v| v.to_bits() == first.to_bits()))
                    .copied();
                constant.map_or_else(|| Channel::Varying(column), Channel::Constant)
            })
            .collect();
        Self::from_channels(name, frames, channels)
    }

    fn from_channels(
        name: String,
        frames: Vec<usize>,
        channels: Vec<Channel>,
    ) -> Result<Self, RecordingError> {
        let track = Self {
            name,
            frames,
            channels,
        };
        if !tame(&track.name) {
            return Err(invalid(format!(
                "\"{}\" isn't the name of a track",
                track.name.escape_debug()
            )));
        }
        if track.frames.is_empty() {
            return Err(invalid(format!(
                "the track \"{}\" never changes",
                track.name
            )));
        }
        if track.frames.windows(2).any(|w| w[1] <= w[0]) {
            return Err(invalid(format!(
                "the changes of \"{}\" aren't in order of frame",
                track.name
            )));
        }
        for channel in &track.channels {
            let ok = match channel {
                Channel::Constant(v) => v.is_finite(),
                Channel::Varying(values) => {
                    values.len() == track.frames.len() && values.iter().all(|v| v.is_finite())
                }
            };
            if !ok {
                return Err(invalid(format!(
                    "a value of \"{}\" isn't a number",
                    track.name
                )));
            }
        }
        Ok(track)
    }

    /// The name of the track.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The number of channels.
    pub fn width(&self) -> usize {
        self.channels.len()
    }

    /// The frame of each change, in order.
    pub fn change_frames(&self) -> &[usize] {
        &self.frames
    }

    /// The change in effect at `frame`: the last one at or before it, or `None` before the first.
    fn change_at(&self, frame: usize) -> Option<usize> {
        self.frames.partition_point(|f| *f <= frame).checked_sub(1)
    }

    /// Writes the channels of change `change` into `out`, one for each channel.
    fn fill(&self, change: usize, out: &mut [f32]) {
        for (channel, slot) in self.channels.iter().zip(out) {
            *slot = match channel {
                Channel::Constant(v) => *v,
                Channel::Varying(values) => values[change],
            };
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.name.len() as u16).to_le_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out.extend_from_slice(&(self.channels.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.frames.len() as u32).to_le_bytes());
        for frame in &self.frames {
            out.extend_from_slice(&(*frame as u32).to_le_bytes());
        }
        for channel in &self.channels {
            match channel {
                Channel::Constant(v) => {
                    out.push(0);
                    out.extend_from_slice(&v.to_le_bytes());
                }
                Channel::Varying(values) => {
                    out.push(1);
                    for v in values {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
    }
}

/// Live values over time, as the host measured them.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    names: Vec<String>,
    times: Vec<f64>,
    /// One column of values for each name, a value for each time.
    columns: Vec<Vec<f32>>,
    tracks: Vec<Track>,
}

impl Recording {
    /// A recording of `columns` (one for each of `names`, a value for each of `times`). A NaN is
    /// the default of its name.
    pub fn new(
        names: Vec<String>,
        times: Vec<f64>,
        mut columns: Vec<Vec<f32>>,
    ) -> Result<Self, RecordingError> {
        for (name, column) in names.iter().zip(&mut columns) {
            let default = live::default_of(name) as f32;
            for value in column.iter_mut().filter(|v| v.is_nan()) {
                *value = default;
            }
        }
        let recording = Self {
            names,
            times,
            columns,
            tracks: Vec::new(),
        };
        recording.check()?;
        Ok(recording)
    }

    /// The same recording with `tracks` (each of which changes at frames of it).
    pub fn with_tracks(mut self, tracks: Vec<Track>) -> Result<Self, RecordingError> {
        self.tracks = tracks;
        self.check()?;
        Ok(self)
    }

    fn check(&self) -> Result<(), RecordingError> {
        if self.names.len() > MAX_NAMES {
            return Err(invalid(format!("it names more than {MAX_NAMES} values")));
        }
        if self.times.is_empty() {
            return Err(invalid("it has no frames"));
        }
        if self.times.len() > MAX_FRAMES {
            return Err(invalid(format!("it has more than {MAX_FRAMES} frames")));
        }
        if self.columns.len() != self.names.len()
            || self.columns.iter().any(|c| c.len() != self.times.len())
        {
            return Err(invalid(
                "its values aren't a column of every frame for every name",
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for name in &self.names {
            if !tame(name) {
                return Err(invalid(format!(
                    "\"{}\" isn't the name of a value",
                    name.escape_debug()
                )));
            }
            if !seen.insert(name.as_str()) {
                return Err(invalid(format!("\"{name}\" is named twice")));
            }
        }
        if self.times.iter().any(|t| !t.is_finite() || *t < 0.0) {
            return Err(invalid("a frame's time isn't a number of seconds"));
        }
        if self.times.windows(2).any(|w| w[1] <= w[0]) {
            return Err(invalid("its frames aren't in order of time"));
        }
        if self.columns.iter().flatten().any(|v| !v.is_finite()) {
            return Err(invalid("a value isn't a number"));
        }
        if self.tracks.len() > MAX_TRACKS {
            return Err(invalid(format!("it has more than {MAX_TRACKS} tracks")));
        }
        let mut named = std::collections::HashSet::new();
        for track in &self.tracks {
            if !named.insert(track.name.as_str()) {
                return Err(invalid(format!(
                    "the track \"{}\" is named twice",
                    track.name
                )));
            }
            if track.frames.last().is_some_and(|f| *f >= self.times.len()) {
                return Err(invalid(format!(
                    "the track \"{}\" changes at a frame it doesn't have",
                    track.name
                )));
            }
        }
        Ok(())
    }

    /// The tracks, in the order of the file.
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// The names recorded, in the order of the columns.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The project time of each frame, in seconds.
    pub fn times(&self) -> &[f64] {
        &self.times
    }

    pub fn frames(&self) -> usize {
        self.times.len()
    }

    /// The time of the last frame: how long the recording plays.
    pub fn duration(&self) -> f64 {
        self.times.last().copied().unwrap_or(0.0)
    }

    /// The values recorded for `name`, a value for each frame.
    pub fn column(&self, name: &str) -> Option<&[f32]> {
        let at = self.names.iter().position(|n| n == name)?;
        self.columns.get(at).map(Vec::as_slice)
    }

    /// The recording as a file.
    pub fn to_bytes(&self) -> Vec<u8> {
        let names: usize = self.names.iter().map(|n| 2 + n.len()).sum();
        let mut out = Vec::with_capacity(
            HEADER_BYTES + names + self.times.len() * (8 + 4 * self.columns.len()) + CHECK_BYTES,
        );
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.names.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.times.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.tracks.len() as u32).to_le_bytes());
        for name in &self.names {
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
        }
        for time in &self.times {
            out.extend_from_slice(&time.to_le_bytes());
        }
        for value in self.columns.iter().flatten() {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for track in &self.tracks {
            track.write(&mut out);
        }
        let check = crc32(&out);
        out.extend_from_slice(&check.to_le_bytes());
        out
    }

    /// Reads a file, refusing one that isn't what [`Recording::to_bytes`] writes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RecordingError> {
        if bytes.len() < MAGIC.len() || bytes[..MAGIC.len()] != MAGIC {
            return Err(RecordingError::NotARecording);
        }
        if bytes.len() < HEADER_BYTES {
            return Err(RecordingError::Truncated);
        }
        let mut reader = Reader {
            bytes: &bytes[..bytes.len().saturating_sub(CHECK_BYTES).max(HEADER_BYTES)],
            at: MAGIC.len(),
        };
        let version = reader.u32()?;
        if version != VERSION {
            return Err(RecordingError::Version(version));
        }
        let names = reader.u32()? as usize;
        let frames = reader.u32()? as usize;
        let tracks = reader.u32()? as usize;
        if names > MAX_NAMES {
            return Err(invalid(format!("it names more than {MAX_NAMES} values")));
        }
        if frames > MAX_FRAMES {
            return Err(invalid(format!("it has more than {MAX_FRAMES} frames")));
        }
        if tracks > MAX_TRACKS {
            return Err(invalid(format!("it has more than {MAX_TRACKS} tracks")));
        }
        let mut list = Vec::with_capacity(names);
        for _ in 0..names {
            let length = reader.u16()? as usize;
            let text = reader.take(length)?;
            let name = std::str::from_utf8(text).map_err(|_| invalid("a name isn't text"))?;
            list.push(name.to_owned());
        }
        let times = reader.f64s(frames)?;
        let mut columns = Vec::with_capacity(names);
        for _ in 0..names {
            columns.push(reader.f32s(frames)?);
        }
        let mut track_list = Vec::with_capacity(tracks);
        for _ in 0..tracks {
            track_list.push(Self::read_track(&mut reader, frames)?);
        }
        if reader.at != reader.bytes.len() {
            return Err(RecordingError::TrailingBytes);
        }
        let split = bytes.len() - CHECK_BYTES;
        let stored = u32::from_le_bytes([
            bytes[split],
            bytes[split + 1],
            bytes[split + 2],
            bytes[split + 3],
        ]);
        if stored != crc32(&bytes[..split]) {
            return Err(RecordingError::Checksum);
        }
        let recording = Self {
            names: list,
            times,
            columns,
            tracks: track_list,
        };
        recording.check()?;
        Ok(recording)
    }

    /// One track of a file of `frames` frames; its sizes are checked before anything is read.
    fn read_track(reader: &mut Reader<'_>, frames: usize) -> Result<Track, RecordingError> {
        let length = reader.u16()? as usize;
        let text = reader.take(length)?;
        let name = std::str::from_utf8(text).map_err(|_| invalid("a track's name isn't text"))?;
        let width = reader.u32()? as usize;
        if width == 0 || width > MAX_TRACK_WIDTH {
            return Err(invalid(format!(
                "a track has {width} channels, from 1 to {MAX_TRACK_WIDTH}"
            )));
        }
        let changes = reader.u32()? as usize;
        if changes == 0 || changes > frames {
            return Err(invalid(format!(
                "\"{name}\" changes {changes} times in {frames} frames"
            )));
        }
        let at = reader
            .u32s(changes)?
            .into_iter()
            .map(|f| f as usize)
            .collect();
        let mut channels = Vec::with_capacity(width);
        for _ in 0..width {
            match reader.take(1)?[0] {
                0 => channels.push(Channel::Constant(reader.f32s(1)?[0])),
                1 => channels.push(Channel::Varying(reader.f32s(changes)?)),
                _ => return Err(invalid(format!("a channel of \"{name}\" is of no kind"))),
            }
        }
        Track::from_channels(name.to_owned(), at, channels)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], RecordingError> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(RecordingError::Truncated)?;
        let part = &self.bytes[self.at..end];
        self.at = end;
        Ok(part)
    }

    fn u16(&mut self) -> Result<u16, RecordingError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, RecordingError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u32s(&mut self, count: usize) -> Result<Vec<u32>, RecordingError> {
        let b = self.take(count.checked_mul(4).ok_or(RecordingError::Truncated)?)?;
        Ok(b.as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect())
    }

    fn f64s(&mut self, count: usize) -> Result<Vec<f64>, RecordingError> {
        let b = self.take(count.checked_mul(8).ok_or(RecordingError::Truncated)?)?;
        Ok(b.as_chunks::<8>()
            .0
            .iter()
            .map(|c| f64::from_le_bytes(*c))
            .collect())
    }

    fn f32s(&mut self, count: usize) -> Result<Vec<f32>, RecordingError> {
        let b = self.take(count.checked_mul(4).ok_or(RecordingError::Truncated)?)?;
        Ok(b.as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect())
    }
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 (IEEE) of `bytes`.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |c, b| {
        CRC_TABLE[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8)
    })
}

/// A recording played along the project's time, in place of the devices.
#[derive(Clone, Debug)]
pub struct Playback {
    recording: Recording,
    index: HashMap<String, usize>,
    kinds: Vec<Kind>,
    /// For each event column, the column of the held state it implies.
    held: Vec<Option<usize>>,
    /// Whether each column is let go of past the recording's end.
    released: Vec<bool>,
    /// What each column gives at the time advanced to.
    values: Vec<f64>,
    /// The events of each column found and not shown yet.
    pending: Vec<u32>,
    /// The change of each track in effect at the time advanced to, and its channels.
    tracks: Vec<TrackState>,
    track_index: HashMap<String, usize>,
    last: Option<f64>,
    seeked: bool,
}

#[derive(Clone, Debug)]
struct TrackState {
    change: Option<usize>,
    values: Vec<f32>,
}

impl Playback {
    pub fn new(recording: Recording) -> Self {
        let names = recording.names();
        let index: HashMap<String, usize> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        let kinds = names.iter().map(|n| live::kind_of(n)).collect();
        let held = names
            .iter()
            .map(|n| live::held_by_event(n).and_then(|h| index.get(&h).copied()))
            .collect();
        let released = names.iter().map(|n| live::released_at_end(n)).collect();
        let values = names.iter().map(|n| live::default_of(n)).collect();
        let pending = vec![0; names.len()];
        let tracks = recording
            .tracks()
            .iter()
            .map(|t| TrackState {
                change: None,
                values: vec![0.0; t.width()],
            })
            .collect();
        let track_index = recording
            .tracks()
            .iter()
            .enumerate()
            .map(|(i, t)| (t.name().to_owned(), i))
            .collect();
        Self {
            recording,
            index,
            kinds,
            held,
            released,
            values,
            pending,
            tracks,
            track_index,
            last: None,
            seeked: true,
        }
    }

    pub fn recording(&self) -> &Recording {
        &self.recording
    }

    /// The channels of the track named `name` at the time advanced to, and the number of its change
    /// they are: a change holds until the next, so a host that has one of them skips it. `None`
    /// for a track that isn't recorded, or has no change yet at that time.
    pub fn track(&self, name: &str) -> Option<(&[f32], usize)> {
        self.track_index.get(name).and_then(|i| self.track_at(*i))
    }

    /// The same as [`track`](Self::track), for the track at `index` in the order of the file.
    pub fn track_at(&self, index: usize) -> Option<(&[f32], usize)> {
        let state = self.tracks.get(index)?;
        Some((state.values.as_slice(), state.change?))
    }

    /// The next [`advance`](Self::advance) gives the values at its time and replays no event or
    /// movement: a jump in the project's time, not a frame after the last.
    pub fn seek(&mut self) {
        self.seeked = true;
    }

    /// The value of `name` at the time advanced to, or `None` for a name that wasn't recorded
    /// (whose value is its default).
    pub fn value(&self, name: &str) -> Option<f64> {
        self.index.get(name).map(|i| self.values[*i])
    }

    /// Moves to the frame at project `time`. Called again for the time it is at, it does
    /// nothing: a frame drawn twice shows the same values.
    pub fn advance(&mut self, time: f64) {
        if !time.is_finite() || (!self.seeked && self.last == Some(time)) {
            return;
        }
        // A time before the one advanced to isn't a frame after it.
        if self.last.is_some_and(|last| time < last - TIME_TOLERANCE) {
            self.seeked = true;
        }
        let times = self.recording.times();
        let end = times.partition_point(|t| *t <= time + TIME_TOLERANCE);
        // The frame at the time is the last one recorded at or before it: a track is the change in
        // effect at that frame, levels all the way.
        let active = end.checked_sub(1);
        for (track, state) in self.recording.tracks().iter().zip(&mut self.tracks) {
            let change = active.and_then(|frame| track.change_at(frame));
            if change != state.change {
                if let Some(change) = change {
                    track.fill(change, &mut state.values);
                }
                state.change = change;
            }
        }
        let first_time = times[0];
        // The frames whose events and movements this frame is the first to show.
        let start = match self.last {
            Some(last) if !self.seeked && time > last => {
                times.partition_point(|t| *t <= last + TIME_TOLERANCE)
            }
            // Starting from the beginning, or going back to it, shows what the first frames hold.
            _ if time <= first_time + TIME_TOLERANCE => 0,
            _ => end,
        };
        if self.seeked {
            self.pending.fill(0);
        }
        let past_end = time > self.recording.duration() + TIME_TOLERANCE;
        for i in 0..self.values.len() {
            let column = &self.recording.columns[i];
            let name = &self.recording.names[i];
            match self.kinds[i] {
                Kind::Level => {
                    self.values[i] = match end.checked_sub(1) {
                        _ if past_end && self.released[i] => 0.0,
                        Some(at) => f64::from(column[at]),
                        None => live::default_of(name),
                    };
                }
                Kind::Sum => {
                    self.values[i] = column[start..end].iter().map(|v| f64::from(*v)).sum();
                }
                Kind::Event => {
                    self.pending[i] +=
                        column[start..end].iter().filter(|v| **v != 0.0).count() as u32;
                }
            }
        }
        // Events show one a frame, and have the button they press down for it.
        for i in 0..self.values.len() {
            if self.kinds[i] != Kind::Event {
                continue;
            }
            if self.pending[i] > 0 {
                self.pending[i] -= 1;
                self.values[i] = 1.0;
                if let Some(held) = self.held[i] {
                    self.values[held] = self.values[held].max(1.0);
                }
            } else {
                self.values[i] = 0.0;
            }
        }
        self.last = Some(time);
        self.seeked = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| (*n).to_owned()).collect()
    }

    /// A pointer at 60 frames a second: x moves, the left button is down for frames 3 to 5 and
    /// pressed at frame 3 and again at 7 and 8 (two presses in two frames).
    fn pointer(frames: usize) -> Recording {
        let times: Vec<f64> = (0..frames).map(|f| f as f64 / 60.0).collect();
        let x: Vec<f32> = (0..frames).map(|f| f as f32 / 100.0).collect();
        let down: Vec<f32> = (0..frames)
            .map(|f| f32::from(u8::from((3..=5).contains(&f) || f == 7 || f == 8)))
            .collect();
        let pressed: Vec<f32> = (0..frames)
            .map(|f| f32::from(u8::from(f == 3 || f == 7 || f == 8)))
            .collect();
        let wheel: Vec<f32> = (0..frames)
            .map(|f| if f % 2 == 1 { 3.0 } else { 0.0 })
            .collect();
        Recording::new(
            names(&[
                "cursor.x",
                "cursor.left.down",
                "cursor.left.pressed",
                "cursor.wheel.y",
            ]),
            times,
            vec![x, down, pressed, wheel],
        )
        .unwrap()
    }

    #[test]
    fn a_recording_reads_back_what_was_written() {
        let recording = pointer(30);
        let bytes = recording.to_bytes();
        assert_eq!(Recording::from_bytes(&bytes), Ok(recording.clone()));
        assert_eq!(&bytes[..4], b"WGNR");
        // The magic and header, the names (2 + length each), the times, the columns, the check.
        let names: usize = recording.names().iter().map(|n| 2 + n.len()).sum();
        assert_eq!(bytes.len(), 20 + names + 30 * 8 + 4 * 30 * 4 + 4);
        assert_eq!(recording.frames(), 30);
        assert!((recording.duration() - 29.0 / 60.0).abs() < 1e-12);
    }

    #[test]
    fn a_value_nobody_gave_is_the_default_of_its_name() {
        let recording = Recording::new(
            names(&["cursor.x", "cursor.inside"]),
            vec![0.0, 1.0],
            vec![vec![f32::NAN, 0.25], vec![f32::NAN, 1.0]],
        )
        .unwrap();
        assert_eq!(recording.column("cursor.x"), Some(&[0.5, 0.25][..]));
        assert_eq!(recording.column("cursor.inside"), Some(&[0.0, 1.0][..]));
        assert_eq!(recording.column("nobody"), None);
    }

    #[test]
    fn a_file_that_isnt_what_is_written_is_refused_with_why() {
        let good = pointer(10).to_bytes();
        let refused = |bytes: &[u8]| Recording::from_bytes(bytes).unwrap_err();

        assert_eq!(refused(b""), RecordingError::NotARecording);
        assert_eq!(
            refused(b"RIFF....................."),
            RecordingError::NotARecording
        );
        assert_eq!(refused(&good[..10]), RecordingError::Truncated);
        // Every shorter file is cut short or damaged, never accepted.
        for cut in 4..good.len() {
            assert!(Recording::from_bytes(&good[..cut]).is_err(), "cut at {cut}");
        }
        assert_eq!(refused(&good[..good.len() - 8]), RecordingError::Truncated);
        let mut longer = good.clone();
        longer.extend_from_slice(&[0; 4]);
        assert!(matches!(
            refused(&longer),
            RecordingError::TrailingBytes | RecordingError::Checksum
        ));

        let mut newer = good.clone();
        newer[4] = 9;
        assert_eq!(refused(&newer), RecordingError::Version(9));

        // A flipped bit anywhere past the version is found, in a name, a time or a value.
        for at in 8..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0x10;
            assert!(Recording::from_bytes(&bad).is_err(), "bit flipped at {at}");
        }
        let mut bad = good.clone();
        let last = bad.len() - 6;
        bad[last] ^= 0x01;
        assert_eq!(refused(&bad), RecordingError::Checksum);
        assert!(refused(&bad).to_string().contains("damaged"));
        assert!(refused(&good[..10]).to_string().contains("cut short"));
    }

    #[test]
    fn a_checksummed_file_with_values_that_cant_be_is_refused_too() {
        let write = |names: Vec<String>, times: Vec<f64>, columns: Vec<Vec<f32>>| {
            // Built by hand: `Recording::new` would refuse them.
            Recording {
                names,
                times,
                columns,
                tracks: Vec::new(),
            }
            .to_bytes()
        };
        let one = |name: &str, times: Vec<f64>, value: f32| {
            let column = vec![value; times.len()];
            write(names(&[name]), times, vec![column])
        };
        let why = |bytes: Vec<u8>| Recording::from_bytes(&bytes).unwrap_err().to_string();
        assert!(why(one("cursor.x", vec![0.0, 1.0, 1.0], 0.5)).contains("order of time"));
        assert!(why(one("cursor.x", vec![1.0, 0.5], 0.5)).contains("order of time"));
        assert!(why(one("cursor.x", vec![-1.0], 0.5)).contains("time"));
        assert!(why(one("cursor.x", vec![f64::NAN], 0.5)).contains("time"));
        assert!(why(one("cursor.x", vec![0.0], f32::INFINITY)).contains("isn't a number"));
        assert!(why(one("cursor.x", vec![], 0.5)).contains("no frames"));
        assert!(why(one("Cursor X", vec![0.0], 0.5)).contains("isn't the name"));
        assert!(why(one("", vec![0.0], 0.5)).contains("isn't the name"));
        assert!(
            why(write(
                names(&["a", "a"]),
                vec![0.0],
                vec![vec![0.0], vec![0.0]]
            ))
            .contains("twice")
        );
    }

    #[test]
    fn the_checksum_is_crc32() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    fn played(recording: &Recording, times: &[f64], name: &str) -> Vec<f64> {
        let mut playback = Playback::new(recording.clone());
        times
            .iter()
            .map(|t| {
                playback.advance(*t);
                playback.value(name).unwrap()
            })
            .collect()
    }

    #[test]
    fn at_the_frames_recorded_every_value_is_the_one_recorded_bit_for_bit() {
        let recording = pointer(30);
        let times = recording.times().to_vec();
        let mut playback = Playback::new(recording.clone());
        for (f, time) in times.iter().enumerate() {
            playback.advance(*time);
            for name in recording.names() {
                let recorded = f64::from(recording.column(name).unwrap()[f]);
                let given = playback.value(name).unwrap();
                assert_eq!(given.to_bits(), recorded.to_bits(), "{name} at frame {f}");
            }
        }
    }

    #[test]
    fn half_the_rate_loses_no_press_and_the_wheel_adds_up() {
        let recording = pointer(30);
        // Every other frame: 0, 2, 4... and the ones after the end.
        let times: Vec<f64> = (0..20).map(|f| f as f64 / 30.0).collect();
        let pressed = played(&recording, &times, "cursor.left.pressed");
        // Presses at frames 3, 7 and 8 fall between 2 and 4, 6 and 8, 6 and 8: three of them,
        // the third shown a frame late because the one before it took the frame.
        assert_eq!(pressed.iter().sum::<f64>(), 3.0);
        assert_eq!(&pressed[..7], &[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0]);
        let wheel = played(&recording, &times, "cursor.wheel.y");
        let total: f64 = f64::from(
            recording
                .column("cursor.wheel.y")
                .unwrap()
                .iter()
                .sum::<f32>(),
        );
        assert_eq!(wheel.iter().sum::<f64>(), total);
        // A frame that shows an event has the button down, if no recorded frame in it did.
        let mut playback = Playback::new(recording);
        let mut downs = Vec::new();
        for t in &times[..7] {
            playback.advance(*t);
            downs.push(playback.value("cursor.left.down").unwrap());
        }
        assert_eq!(downs[2], 1.0, "frame 4 is the first to show the press at 3");
    }

    #[test]
    fn double_the_rate_shows_each_event_once_and_levels_hold() {
        let recording = pointer(30);
        let times: Vec<f64> = (0..60).map(|f| f as f64 / 120.0).collect();
        let pressed = played(&recording, &times, "cursor.left.pressed");
        assert_eq!(pressed.iter().sum::<f64>(), 3.0);
        // The press at recorded frame 3 is at output frame 6, the ones at 7 and 8 at 14 and 16.
        assert_eq!(pressed[6], 1.0);
        assert_eq!(pressed[14], 1.0);
        assert_eq!(pressed[16], 1.0);
        let x = played(&recording, &times, "cursor.x");
        // Level: the last recorded value at or before the time, so 0.01 holds for two frames.
        assert_eq!(x[2] as f32, 0.01);
        assert_eq!(x[3] as f32, 0.01);
        assert_eq!(x[4] as f32, 0.02);
        let wheel = played(&recording, &times, "cursor.wheel.y");
        assert_eq!(wheel.iter().sum::<f64>(), 3.0 * 15.0);
        assert!(wheel.iter().all(|w| *w == 0.0 || *w == 3.0));
    }

    #[test]
    fn two_presses_in_one_frame_show_one_after_the_other_and_odd_rates_lose_none() {
        let recording = pointer(30);
        // 7 and 8 are one output frame apart or less at 25 a second: 0.04 s is 2.4 recorded frames.
        for fps in [7.0, 24.0, 25.0, 29.97, 45.0, 59.0, 61.0, 97.0, 144.0] {
            let count = (recording.duration() * fps) as usize + 40;
            let times: Vec<f64> = (0..count).map(|f| f as f64 / fps).collect();
            let pressed = played(&recording, &times, "cursor.left.pressed");
            assert_eq!(pressed.iter().sum::<f64>(), 3.0, "presses at {fps}");
            let wheel = played(&recording, &times, "cursor.wheel.y");
            assert_eq!(wheel.iter().sum::<f64>(), 45.0, "wheel at {fps}");
        }
        // Presses 1 recorded frame apart, played at a rate where both are in one frame, come one
        // frame after another.
        let times: Vec<f64> = (0..10).map(|f| f as f64 / 10.0).collect();
        let pressed = played(&recording, &times, "cursor.left.pressed");
        // The frame at 0.1 s holds recorded frames 1 to 6 (the press at 3), the one at 0.2 s holds 7
        // to 12 (the presses at 7 and 8, which come one after the other).
        assert_eq!(&pressed[..5], &[0.0, 1.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn a_seek_gives_the_values_at_its_time_and_replays_nothing() {
        let recording = pointer(30);
        let mut playback = Playback::new(recording.clone());
        for f in 0..30 {
            playback.advance(f as f64 / 60.0);
        }
        playback.seek();
        // Back to the frame of the first press: its level is there, its event is not.
        playback.advance(3.0 / 60.0);
        assert_eq!(playback.value("cursor.left.down"), Some(1.0));
        assert_eq!(playback.value("cursor.left.pressed"), Some(0.0));
        assert_eq!(playback.value("cursor.x").map(|x| x as f32), Some(0.03));
        // A jump forward over the presses at 7 and 8, with a seek, shows neither either.
        playback.seek();
        playback.advance(20.0 / 60.0);
        assert_eq!(playback.value("cursor.left.pressed"), Some(0.0));
        assert_eq!(playback.value("cursor.wheel.y"), Some(0.0));
        // And playing on from there shows what comes after.
        playback.advance(21.0 / 60.0);
        assert_eq!(playback.value("cursor.wheel.y"), Some(3.0));
        // A seek to the start has the first frame's own events, which a recording may hold.
        playback.seek();
        playback.advance(0.0);
        assert_eq!(playback.value("cursor.x"), Some(0.0));
        // Going back without saying so is a seek too.
        playback.advance(10.0 / 60.0);
        playback.advance(5.0 / 60.0);
        assert_eq!(playback.value("cursor.wheel.y"), Some(0.0));
    }

    #[test]
    fn a_frame_drawn_twice_shows_the_same_values() {
        let recording = pointer(30);
        let mut playback = Playback::new(recording);
        for f in 0..4 {
            playback.advance(f as f64 / 60.0);
        }
        assert_eq!(playback.value("cursor.left.pressed"), Some(1.0));
        playback.advance(3.0 / 60.0);
        assert_eq!(playback.value("cursor.left.pressed"), Some(1.0));
        playback.advance(3.0 / 60.0);
        assert_eq!(playback.value("cursor.left.down"), Some(1.0));
        playback.advance(4.0 / 60.0);
        assert_eq!(playback.value("cursor.left.pressed"), Some(0.0));
    }

    #[test]
    fn past_the_end_the_last_values_stay_buttons_are_up_and_nothing_happens() {
        let recording = Recording::new(
            names(&[
                "cursor.x",
                "cursor.left.down",
                "cursor.left.pressed",
                "cursor.wheel.x",
                "touch.count",
                "gamepad.0.left.x",
                "gamepad.0.button.south",
                "gamepad.0.trigger.left",
            ]),
            vec![0.0, 0.5, 1.0],
            vec![
                vec![0.1, 0.2, 0.3],
                vec![0.0, 1.0, 1.0],
                vec![0.0, 1.0, 0.0],
                vec![0.0, 0.0, 4.0],
                vec![0.0, 2.0, 2.0],
                vec![0.0, 0.5, 0.75],
                vec![0.0, 1.0, 1.0],
                vec![0.0, 0.5, 0.5],
            ],
        )
        .unwrap();
        let mut playback = Playback::new(recording);
        for t in [0.0, 0.5, 1.0] {
            playback.advance(t);
        }
        assert_eq!(playback.value("cursor.left.down"), Some(1.0));
        assert_eq!(playback.value("cursor.wheel.x"), Some(4.0));
        playback.advance(1.0 + 1.0 / 60.0);
        assert_eq!(playback.value("cursor.x").map(|x| x as f32), Some(0.3));
        assert_eq!(playback.value("gamepad.0.left.x"), Some(0.75));
        for name in [
            "cursor.left.down",
            "cursor.left.pressed",
            "cursor.wheel.x",
            "touch.count",
            "gamepad.0.button.south",
            "gamepad.0.trigger.left",
        ] {
            assert_eq!(playback.value(name), Some(0.0), "{name}");
        }
        playback.advance(100.0);
        assert_eq!(playback.value("cursor.x").map(|x| x as f32), Some(0.3));
        assert_eq!(playback.value("cursor.left.down"), Some(0.0));
    }

    #[test]
    fn a_name_the_recording_lacks_has_no_value_and_a_time_before_it_the_default() {
        let recording =
            Recording::new(names(&["cursor.x"]), vec![1.0, 2.0], vec![vec![0.25, 0.75]]).unwrap();
        let mut playback = Playback::new(recording);
        playback.advance(0.5);
        assert_eq!(playback.value("cursor.y"), None);
        assert_eq!(playback.value("cursor.x"), Some(0.5));
        playback.advance(1.0);
        assert_eq!(playback.value("cursor.x"), Some(0.25));
    }

    #[test]
    fn a_time_a_rounding_off_a_recorded_frame_is_that_frame() {
        let recording = pointer(30);
        let mut playback = Playback::new(recording.clone());
        for f in 0..30 {
            playback.advance(f as f64 / 60.0 - 1e-9);
            assert_eq!(
                playback.value("cursor.x").map(|x| x as f32),
                Some(f as f32 / 100.0)
            );
        }
    }

    type HandCase = (&'static str, Vec<usize>, Vec<Vec<f32>>);

    /// The tracks of a hand and a face: the name, the frame of each change and the channels of each.
    /// The first changes at the first and the last frame, its second channel never changes, the
    /// second starts late, the third has one change.
    fn hand_cases() -> Vec<HandCase> {
        vec![
            (
                "track.0.hand.points",
                vec![0, 10, 29],
                vec![
                    vec![0.5, 0.25, 2.0],
                    vec![1.5, 0.25, 2.0],
                    vec![2.5, 0.25, 3.0],
                ],
            ),
            ("track.0.hand.confidence", vec![5], vec![vec![0.75]]),
            ("track.1.face.two", vec![0], vec![vec![1.0, 2.0]]),
        ]
    }

    fn hand_recording() -> Recording {
        let tracks = hand_cases()
            .into_iter()
            .map(|(name, frames, values)| {
                let width = values[0].len();
                Track::new(name.to_owned(), width, frames, values.concat()).unwrap()
            })
            .collect();
        pointer(30).with_tracks(tracks).unwrap()
    }

    /// What a track gives at `frame` by its changes: the channels of the last change at or before
    /// it, and that change's number.
    fn expected(changes: &[usize], values: &[Vec<f32>], frame: usize) -> Option<(Vec<f32>, usize)> {
        let change = changes.partition_point(|c| *c <= frame).checked_sub(1)?;
        Some((values[change].clone(), change))
    }

    fn given(playback: &Playback, name: &str) -> Option<(Vec<f32>, usize)> {
        playback
            .track(name)
            .map(|(values, change)| (values.to_vec(), change))
    }

    #[test]
    fn a_track_reads_back_and_gives_the_change_in_effect_at_each_frame() {
        let recording = hand_recording();
        assert_eq!(recording.tracks().len(), 3);
        let bytes = recording.to_bytes();
        assert_eq!(Recording::from_bytes(&bytes), Ok(recording.clone()));
        let mut playback = Playback::new(recording);
        for frame in 0..30 {
            playback.advance(frame as f64 / 60.0);
            for (name, changes, values) in hand_cases() {
                assert_eq!(
                    given(&playback, name),
                    expected(&changes, &values, frame),
                    "{name} at frame {frame}"
                );
            }
        }
        assert_eq!(given(&playback, "track.9.nobody"), None);
        assert_eq!(
            playback.track_at(2).map(|(v, c)| (v.to_vec(), c)),
            Some((vec![1.0, 2.0], 0))
        );
        assert_eq!(playback.track_at(3), None);
    }

    #[test]
    fn a_track_stored_once_per_constant_channel_is_the_same_after_a_round_trip() {
        let track =
            Track::new("track.0.a".into(), 2, vec![0, 4], vec![1.0, 7.0, 1.0, 8.0]).unwrap();
        let recording = pointer(6).with_tracks(vec![track.clone()]).unwrap();
        let back = Recording::from_bytes(&recording.to_bytes()).unwrap();
        assert_eq!(back.tracks(), &[track]);
        assert_eq!(back.tracks()[0].change_frames(), &[0, 4]);
        assert_eq!(back.tracks()[0].width(), 2);
    }

    #[test]
    fn seeking_back_and_forth_gives_what_a_fresh_playback_gives() {
        let recording = hand_recording();
        let fresh = |frame: usize| {
            let mut playback = Playback::new(recording.clone());
            playback.advance(frame as f64 / 60.0);
            hand_cases()
                .iter()
                .map(|(name, _, _)| given(&playback, name))
                .collect::<Vec<_>>()
        };
        let mut playback = Playback::new(recording.clone());
        // Back and forth without a seek, then with one: each gives what a fresh playback gives.
        for (frame, seek) in [
            (0, false),
            (29, false),
            (12, false),
            (3, false),
            (20, true),
            (5, true),
            (9, false),
        ] {
            if seek {
                playback.seek();
            }
            playback.advance(frame as f64 / 60.0);
            let here: Vec<_> = hand_cases()
                .iter()
                .map(|(name, _, _)| given(&playback, name))
                .collect();
            assert_eq!(here, fresh(frame), "frame {frame}");
        }
    }

    #[test]
    fn other_frame_rates_give_the_change_at_or_before_each_time() {
        let recording = hand_recording();
        for fps in [7.0, 24.0, 59.0, 120.0, 144.0] {
            let count = (recording.duration() * fps) as usize + 40;
            let mut playback = Playback::new(recording.clone());
            for f in 0..count {
                let time = f as f64 / fps;
                playback.advance(time);
                let frame = recording
                    .times()
                    .partition_point(|t| *t <= time + TIME_TOLERANCE)
                    .checked_sub(1);
                for (name, changes, values) in hand_cases() {
                    let want = frame.and_then(|frame| expected(&changes, &values, frame));
                    assert_eq!(
                        given(&playback, name),
                        want,
                        "{name} at {time} s, {fps} a second"
                    );
                }
            }
        }
    }

    /// The file with its checksum made right again, so that only what it says is wrong.
    fn with_check(mut bytes: Vec<u8>) -> Vec<u8> {
        let split = bytes.len() - 4;
        let check = crc32(&bytes[..split]);
        bytes[split..].copy_from_slice(&check.to_le_bytes());
        bytes
    }

    #[test]
    fn a_damaged_file_with_tracks_is_refused_at_every_cut_and_every_byte() {
        let good = hand_recording().to_bytes();
        for cut in 4..good.len() {
            assert!(Recording::from_bytes(&good[..cut]).is_err(), "cut at {cut}");
        }
        for at in 8..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0x10;
            assert!(Recording::from_bytes(&bad).is_err(), "bit flipped at {at}");
        }
    }

    #[test]
    fn a_track_the_file_says_wrongly_is_refused_before_anything_is_read_for_it() {
        let track = Track::new("track.0.a".into(), 1, vec![0], vec![0.5]).unwrap();
        let good = Recording::new(vec![], vec![0.0, 1.0], vec![])
            .unwrap()
            .with_tracks(vec![track])
            .unwrap()
            .to_bytes();
        assert!(Recording::from_bytes(&with_check(good.clone())).is_ok());
        // Header 20, times 16, then the track: name length 2, name 9, width at 47, changes at 51,
        // the frame at 55, the kind of the channel at 59, its value at 60.
        let (tracks_at, width_at, changes_at, kind_at) = (16, 47, 51, 59);
        let refused = |edit: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = good.clone();
            edit(&mut bytes);
            Recording::from_bytes(&with_check(bytes))
                .unwrap_err()
                .to_string()
        };
        assert!(
            refused(&|b: &mut Vec<u8>| b[tracks_at..tracks_at + 4]
                .copy_from_slice(&300u32.to_le_bytes()))
            .contains("256 tracks")
        );
        assert!(
            refused(
                &|b: &mut Vec<u8>| b[width_at..width_at + 4].copy_from_slice(&0u32.to_le_bytes())
            )
            .contains("channels")
        );
        assert!(
            refused(&|b: &mut Vec<u8>| b[width_at..width_at + 4]
                .copy_from_slice(&9000u32.to_le_bytes()))
            .contains("channels")
        );
        assert!(
            refused(&|b: &mut Vec<u8>| b[changes_at..changes_at + 4]
                .copy_from_slice(&3u32.to_le_bytes()))
            .contains("in 2 frames")
        );
        assert!(refused(&|b: &mut Vec<u8>| b[kind_at] = 2).contains("no kind"));
    }

    #[test]
    fn a_track_the_recorder_gives_wrongly_is_refused_saying_why() {
        let why = |result: Result<Track, RecordingError>| result.unwrap_err().to_string();
        assert!(why(Track::new("track.0.a".into(), 0, vec![0], vec![])).contains("channels"));
        assert!(why(Track::new("track.0.a".into(), 1, vec![], vec![])).contains("never changes"));
        assert!(
            why(Track::new(
                "track.0.a".into(),
                1,
                vec![3, 1],
                vec![0.0, 0.0]
            ))
            .contains("order of frame")
        );
        assert!(
            why(Track::new("track.0.a".into(), 1, vec![0], vec![f32::NAN]))
                .contains("isn't a number")
        );
        assert!(
            why(Track::new("Track A".into(), 1, vec![0], vec![0.0])).contains("isn't the name")
        );
        assert!(
            why(Track::new("track.0.a".into(), 2, vec![0], vec![0.0])).contains("aren't a channel")
        );
        let two_frames =
            || Recording::new(names(&["cursor.x"]), vec![0.0, 1.0], vec![vec![0.5, 0.5]]).unwrap();
        let late = Track::new("track.0.a".into(), 1, vec![2], vec![0.5]).unwrap();
        assert!(
            two_frames()
                .with_tracks(vec![late])
                .unwrap_err()
                .to_string()
                .contains("doesn't have")
        );
        let one = || Track::new("track.0.a".into(), 1, vec![0], vec![0.5]).unwrap();
        assert!(
            two_frames()
                .with_tracks(vec![one(), one()])
                .unwrap_err()
                .to_string()
                .contains("named twice")
        );
    }
}

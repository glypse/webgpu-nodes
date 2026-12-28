use serde::{Deserialize, Serialize};

use crate::graph::{MAX_ASSET_SIDE, MAX_ID_LENGTH};

#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Image,
    Video,
    Audio,
    /// Live values recorded over time (`frame_ir::recording`), played back in place of the devices.
    Recording,
}

/// The media type of a recording's file.
pub const RECORDING_MIME: &str = "application/x-webgpu-nodes-recording";

impl AssetKind {
    /// Where a project bundle keeps the kind's files.
    pub const fn folder(self) -> &'static str {
        match self {
            Self::Image => "assets/images",
            Self::Video => "assets/videos",
            Self::Audio => "assets/audio",
            Self::Recording => "assets/recordings",
        }
    }
}

/// What every asset has.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct AssetFile {
    pub id: String,
    /// Shown to the user; the file's name without its extension when imported.
    pub name: String,
    /// The file's path in the project bundle (see `asset_file`).
    pub file: String,
    pub mime: String,
    pub bytes: u64,
    /// SHA-256 of the file, hex: importing the same file twice reuses the asset.
    pub hash: String,
    pub width: u32,
    pub height: u32,
}

/// A video's own metadata.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct VideoFile {
    #[serde(flatten)]
    pub file: AssetFile,
    /// Seconds.
    pub duration: f64,
    /// Frames per second, averaged for a variable frame rate.
    pub frame_rate: f64,
}

/// An audio file's own metadata. Its samples are resampled when they are
/// analysed; `duration` is in seconds at the file's own rate.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct AudioFile {
    #[serde(flatten)]
    pub file: AssetFile,
    pub channels: u32,
    /// Seconds.
    pub duration: f64,
}

/// A recording's own metadata: how long it plays, and how many frames it holds.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct RecordingFile {
    #[serde(flatten)]
    pub file: AssetFile,
    /// Seconds: the project time of its last frame.
    pub duration: f64,
    pub frames: u32,
}

/// A file the project uses, e.g. an image. Its bytes live outside the model.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Asset {
    Image(AssetFile),
    Video(VideoFile),
    Audio(AudioFile),
    Recording(RecordingFile),
}

impl Asset {
    pub fn kind(&self) -> AssetKind {
        match self {
            Self::Image(_) => AssetKind::Image,
            Self::Video(_) => AssetKind::Video,
            Self::Audio(_) => AssetKind::Audio,
            Self::Recording(_) => AssetKind::Recording,
        }
    }

    pub fn file_info(&self) -> &AssetFile {
        match self {
            Self::Image(file) => file,
            Self::Video(video) => &video.file,
            Self::Audio(audio) => &audio.file,
            Self::Recording(recording) => &recording.file,
        }
    }

    pub fn file_info_mut(&mut self) -> &mut AssetFile {
        match self {
            Self::Image(file) => file,
            Self::Video(video) => &mut video.file,
            Self::Audio(audio) => &mut audio.file,
            Self::Recording(recording) => &mut recording.file,
        }
    }

    pub fn id(&self) -> &str {
        &self.file_info().id
    }

    pub fn name(&self) -> &str {
        &self.file_info().name
    }

    /// The file's path in the project bundle.
    pub fn file(&self) -> &str {
        &self.file_info().file
    }

    pub fn hash(&self) -> &str {
        &self.file_info().hash
    }

    pub fn video(&self) -> Option<&VideoFile> {
        match self {
            Self::Video(video) => Some(video),
            Self::Image(_) | Self::Audio(_) | Self::Recording(_) => None,
        }
    }

    pub fn audio(&self) -> Option<&AudioFile> {
        match self {
            Self::Audio(audio) => Some(audio),
            Self::Image(_) | Self::Video(_) | Self::Recording(_) => None,
        }
    }

    pub fn recording(&self) -> Option<&RecordingFile> {
        match self {
            Self::Recording(recording) => Some(recording),
            Self::Image(_) | Self::Video(_) | Self::Audio(_) => None,
        }
    }

    /// Whether the metadata is what `asset_file` and `asset_kind_of` could have made.
    pub fn is_valid(&self) -> bool {
        let info = self.file_info();
        let finite = self.video().is_none_or(|v| {
            v.duration.is_finite()
                && v.duration >= 0.0
                && v.frame_rate.is_finite()
                && v.frame_rate >= 0.0
        }) && self
            .audio()
            .is_none_or(|a| a.duration.is_finite() && a.duration >= 0.0)
            && self
                .recording()
                .is_none_or(|r| r.duration.is_finite() && r.duration >= 0.0 && r.frames > 0);
        // Audio and recordings have no picture: their sizes stay zero.
        let sized = match self {
            Self::Recording(_) => info.width == 0 && info.height == 0,
            Self::Audio(_) => {
                info.width == 0
                    && info.height == 0
                    && (1..=MAX_AUDIO_CHANNELS).contains(&self.audio().map_or(0, |a| a.channels))
            }
            _ => valid_side(info.width) && valid_side(info.height),
        };
        !info.id.is_empty()
            && info.id.len() <= MAX_ID_LENGTH
            && info
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && info.hash.len() == 64
            && info
                .hash
                .chars()
                .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
            && sized
            && finite
            && asset_kind_of(&info.mime) == Some(self.kind())
            && asset_file(self.kind(), &info.id, &info.file) == info.file
    }
}

/// The most channels an audio file may have.
pub const MAX_AUDIO_CHANNELS: u32 = 8;

/// Whether `side` is a size an asset's pixels can have.
pub(super) fn valid_side(side: u32) -> bool {
    (1..=MAX_ASSET_SIDE).contains(&side)
}

/// The extension a bundle path keeps: tame ones only, as lowercase.
fn extension_of(filename: &str) -> String {
    let Some(dot) = filename.rfind('.').filter(|d| *d > 0) else {
        return String::new();
    };
    let extension = filename[dot..].to_ascii_lowercase();
    let tame = extension.len() >= 2
        && extension.len() <= 9
        && extension[1..]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if tame { extension } else { String::new() }
}

/// The bundle path of an asset's file: named by id, so names never collide
/// and renaming an asset never moves its file.
pub fn asset_file(kind: AssetKind, id: &str, filename: &str) -> String {
    format!("{}/{id}{}", kind.folder(), extension_of(filename))
}

/// Whether `path` is one `asset_file` gives. Bundle paths come from files,
/// and end up as zip entries: anything else could stand for the bundle's
/// JSON, or lead out of the folder it's extracted to.
pub fn is_asset_path(path: &str) -> bool {
    [
        AssetKind::Image,
        AssetKind::Video,
        AssetKind::Audio,
        AssetKind::Recording,
    ]
    .iter()
    .any(|kind| {
        path.strip_prefix(kind.folder())
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(is_file_name)
    })
}

/// A file's name in its folder: its asset's id, then the extension `asset_file` kept, if any.
fn is_file_name(name: &str) -> bool {
    let (stem, extension) = match name.find('.') {
        Some(dot) => (&name[..dot], &name[dot..]),
        None => (name, ""),
    };
    let tame = extension.is_empty()
        || (extension.len() >= 2
            && extension.len() <= 9
            && extension[1..]
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    !stem.is_empty()
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && tame
}

/// The kind of asset a file of `mime` type makes, if any. SVG is a
/// document: opened as one, it runs its scripts.
pub fn asset_kind_of(mime: &str) -> Option<AssetKind> {
    if mime == RECORDING_MIME {
        return Some(AssetKind::Recording);
    }
    let (kind, subtype) = mime.split_once('/')?;
    let valid = subtype
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && subtype
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '+' | '-'));
    if !valid || mime == "image/svg+xml" {
        return None;
    }
    match kind {
        "image" => Some(AssetKind::Image),
        "video" => Some(AssetKind::Video),
        "audio" => Some(AssetKind::Audio),
        _ => None,
    }
}

/// A file's name without its extension.
pub fn asset_name(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    }
}

/// What a video shows past its end: its start again, its last frame, or nothing.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum VideoEnd {
    Loop,
    Hold,
    Transparent,
}

/// How a Video node plays its file along the project's time.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
pub struct VideoPlayback {
    /// Project seconds at which the video's first frame shows.
    pub start: f64,
    /// Video seconds per project second.
    pub speed: f64,
    pub end: VideoEnd,
}

pub const DEFAULT_PLAYBACK: VideoPlayback = VideoPlayback {
    start: 0.0,
    speed: 1.0,
    end: VideoEnd::Loop,
};

impl Default for VideoPlayback {
    fn default() -> Self {
        DEFAULT_PLAYBACK
    }
}

/// The seconds between a video's frames: 0 when its frame rate isn't known.
pub fn frame_interval(asset: Option<&Asset>) -> f64 {
    match asset.and_then(Asset::video) {
        Some(video) if video.frame_rate > 0.0 => f64::from((1.0 / video.frame_rate) as f32),
        _ => 0.0,
    }
}

/// How far before a frame's start a time still shows it, in seconds. A time
/// from frame values is rounded to f32, and container timestamps to their
/// timescale (milliseconds in WebM), so a time meant for a frame's start can
/// land a hair before it. Less than a quarter of a frame up to 240 fps.
pub const VIDEO_TIME_TOLERANCE: f64 = 0.001;

/// The time in a video of `duration` seconds shown at project time `time`,
/// or `None` when nothing shows (before its start, or past its end when
/// `end` is `Transparent`). Frames are intervals, so the time is moved
/// forward by the tolerance: right at any speed, at the start and at a loop's wrap.
pub fn video_time(playback: &VideoPlayback, time: f64, duration: f64) -> Option<f64> {
    if time < playback.start - VIDEO_TIME_TOLERANCE {
        return None;
    }
    let t = (time - playback.start) * playback.speed + VIDEO_TIME_TOLERANCE;
    if duration <= 0.0 {
        return Some(0.0);
    }
    if (0.0..duration).contains(&t) {
        return Some(t);
    }
    match playback.end {
        VideoEnd::Loop => Some(((t % duration) + duration) % duration),
        VideoEnd::Hold => Some(t.clamp(0.0, duration)),
        VideoEnd::Transparent => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Asset {
        Asset::Image(AssetFile {
            id: "a1".into(),
            name: "Photo".into(),
            file: "assets/images/a1.png".into(),
            mime: "image/png".into(),
            bytes: 3,
            hash: "a".repeat(64),
            width: 4,
            height: 2,
        })
    }

    fn with(f: impl FnOnce(&mut AssetFile)) -> Asset {
        let mut asset = image();
        f(asset.file_info_mut());
        asset
    }

    #[test]
    fn files_assets_by_kind_and_id_keeping_the_extension() {
        assert_eq!(
            asset_file(AssetKind::Image, "a1", "Photo.JPG"),
            "assets/images/a1.jpg"
        );
        assert_eq!(asset_file(AssetKind::Video, "v", "clip"), "assets/videos/v");
        assert_eq!(
            asset_file(AssetKind::Image, "a", "x/../../evil"),
            "assets/images/a"
        );
        assert_eq!(
            asset_file(AssetKind::Image, "a", "b.tar/../../etc"),
            "assets/images/a"
        );
    }

    #[test]
    fn only_takes_paths_of_the_assets_own_folder_and_name() {
        assert!(image().is_valid());
        for file in [
            "project.json",
            "groups.json",
            "../../evil",
            "assets/images/../../project.json",
            "assets/images/a1/../../../evil.png",
            "assets/videos/a1.png",
            "assets/images/other.png",
            "assets/images/a1.png/x",
            "__proto__",
        ] {
            assert!(!with(|a| a.file = file.into()).is_valid(), "{file}");
        }
        assert!(!with(|a| a.id = "../a1".into()).is_valid());
        assert!(is_asset_path("assets/images/a.png"));
        assert!(!is_asset_path("assets/images/"));
        assert!(!is_asset_path("project.json"));
    }

    #[test]
    fn only_takes_hashes_and_media_types_that_can_be_real() {
        assert!(!with(|a| a.hash = "abc".into()).is_valid());
        assert!(!with(|a| a.mime = "text/html".into()).is_valid());
        assert!(!with(|a| a.mime = "image/svg+xml".into()).is_valid());
        assert!(!with(|a| a.mime = "video/mp4".into()).is_valid());
        assert_eq!(asset_kind_of("image/png; charset=x"), None);
    }

    #[test]
    fn a_video_without_a_frame_rate_is_rejected() {
        let json = r#"{"kind":"video","id":"v","name":"c","file":"assets/videos/v.mp4","mime":"video/mp4","bytes":1,"hash":"0000000000000000000000000000000000000000000000000000000000000000","width":1,"height":1,"duration":2,"frameRate":25}"#;
        assert!(serde_json::from_str::<Asset>(json).is_ok());
        assert!(serde_json::from_str::<Asset>(&json.replace(",\"frameRate\":25", "")).is_err());
    }

    #[test]
    fn videos_play_along_the_project_time() {
        let loops = DEFAULT_PLAYBACK;
        assert_close(video_time(&loops, 0.5, 2.0), 0.5 + VIDEO_TIME_TOLERANCE);
        assert_close(video_time(&loops, 2.5, 2.0), 0.5 + VIDEO_TIME_TOLERANCE);
        assert_eq!(
            video_time(
                &VideoPlayback {
                    start: 1.0,
                    ..loops
                },
                0.5,
                2.0
            ),
            None
        );
        let hold = VideoPlayback {
            end: VideoEnd::Hold,
            ..loops
        };
        assert_eq!(video_time(&hold, 5.0, 2.0), Some(2.0));
        let transparent = VideoPlayback {
            end: VideoEnd::Transparent,
            ..loops
        };
        assert_eq!(video_time(&transparent, 5.0, 2.0), None);
        assert_eq!(video_time(&loops, 3.0, 0.0), Some(0.0));
    }

    fn assert_close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("a time");
        assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
    }

    /// The frame a time shows at `fps`: the frame whose start it has reached.
    fn frame_shown(fps: f64, time: Option<f64>) -> Option<i64> {
        time.map(|t| (t * fps).floor() as i64)
    }

    #[test]
    fn a_frame_shows_at_its_rounded_start_and_the_one_before_at_a_frame_earlier() {
        let duration = 1000.0;
        for fps in [24.0, 25.0, 30.0, 29.97, 60.0] {
            for k in 1..=3000 {
                let time = f64::from((k as f64 / fps) as f32);
                assert_eq!(
                    frame_shown(fps, video_time(&DEFAULT_PLAYBACK, time, duration)),
                    Some(k),
                    "fps {fps}, frame {k}"
                );
                let before = f64::from((time - f64::from((1.0 / fps) as f32)) as f32);
                assert_eq!(
                    frame_shown(fps, video_time(&DEFAULT_PLAYBACK, before, duration)),
                    Some(k - 1),
                    "fps {fps}, frame {k} before"
                );
            }
        }
    }

    #[test]
    fn a_frame_shows_at_exactly_k_over_fps() {
        let duration = 1000.0;
        for fps in [24.0, 30.0, 29.97, 60.0] {
            for k in 0..=3000 {
                let t = video_time(&DEFAULT_PLAYBACK, k as f64 / fps, duration);
                assert_eq!(frame_shown(fps, t), Some(k), "fps {fps}, frame {k}");
            }
        }
    }

    #[test]
    fn a_time_a_hair_before_the_start_still_shows_the_first_frame() {
        let playback = VideoPlayback {
            start: 2.1,
            ..DEFAULT_PLAYBACK
        };
        assert_eq!(
            frame_shown(30.0, video_time(&playback, 2.0999999, 1000.0)),
            Some(0)
        );
        assert_eq!(
            video_time(&playback, 2.1 - 2.0 * VIDEO_TIME_TOLERANCE, 1000.0),
            None
        );
    }

    #[test]
    fn a_loops_end_a_hair_away_wraps_to_the_start() {
        let playback = VideoPlayback {
            end: VideoEnd::Loop,
            ..DEFAULT_PLAYBACK
        };
        assert!(video_time(&playback, 10.0 - 1e-6, 10.0).expect("a time") < 0.01);
        assert!(video_time(&playback, 10.0 - 1.0 / 30.0, 10.0).expect("a time") > 9.9);
    }

    #[test]
    fn the_tolerance_moves_forward_whatever_the_speed() {
        let backwards = VideoPlayback {
            start: 0.0,
            speed: -1.0,
            end: VideoEnd::Loop,
        };
        assert_close(
            video_time(&backwards, 1.0, 10.0),
            9.0 + VIDEO_TIME_TOLERANCE,
        );
        let fast = VideoPlayback {
            speed: 2.0,
            ..DEFAULT_PLAYBACK
        };
        assert_close(video_time(&fast, 1.0, 10.0), 2.0 + VIDEO_TIME_TOLERANCE);
    }
}

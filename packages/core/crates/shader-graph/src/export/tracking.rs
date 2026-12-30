//! The tracking an export carries. A camera tracker runs MediaPipe on the visitor's page, so the
//! export carries its worker, its runtime and the models it uses, under `tracking/`. A video or an
//! image tracker reads the points the editor analysed, which the export writes beside the element
//! as one points file for each picture, models, quality, people and processor.

use frame_ir::tracking::Set;
use player_plan::{Tracker, TrackerQuality, TrackerSource};
use serde::Serialize;

/// The folder the export carries the points files in, beside the element.
const POINTS_FOLDER: &str = "points";

/// The files a camera tracker loads, under the export's `tracking/` folder: the worker, MediaPipe's
/// loader and binary, and each model (see `model_file`).
pub(super) const WORKER: &str = "tracking/worker.js";
pub(super) const LOADER: &str = "tracking/wasm/vision_wasm_internal.js";
pub(super) const BINARY: &str = "tracking/wasm/vision_wasm_internal.wasm";

/// The body quality a camera tracker's body model runs at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BodyQuality {
    Lite,
    Full,
    Heavy,
}

impl BodyQuality {
    fn from_plan(quality: TrackerQuality) -> Self {
        match quality {
            TrackerQuality::Lite => Self::Lite,
            TrackerQuality::Full => Self::Full,
            TrackerQuality::Heavy => Self::Heavy,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Lite => "lite",
            Self::Full => "full",
            Self::Heavy => "heavy",
        }
    }
}

/// The tracking an export carries, when its plan has a tracker.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportTracking {
    /// The models the camera trackers run, as `TrackingModel` names them: `hands`, `face`,
    /// `body-lite`, `body-full` or `body-heavy`. Empty without a camera tracker.
    pub models: Vec<String>,
    /// The points files to write: one for each picture, models, quality, people and processor.
    pub points: Vec<ExportPoints>,
}

/// A points file the caller writes: the points its trackers read, analysed from their picture.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportPoints {
    /// The file's path in the export, such as `points/0.points`.
    pub file: String,
    /// The asset the points are of, by its id in the project.
    pub source: String,
    pub hands: bool,
    pub body: bool,
    pub face: bool,
    pub quality: BodyQuality,
    pub people: u32,
    pub gpu: bool,
    /// The sets of points read from the file, by their names as `TRACKING_SETS` has them: `body`,
    /// `leftHand`, `rightHand`, `face` and `expression`.
    pub sets: Vec<String>,
}

/// The tracking of an export: what it carries, and the points file each tracker of the plan reads
/// (by the tracker's id in the export).
pub(super) struct Tracking {
    pub export: ExportTracking,
    pub tracker_files: Vec<(String, String)>,
}

/// One points file: the trackers that read the same picture with the same models, quality, people
/// and processor. Playback and the id of a tracker are no part of it.
struct Group {
    key: Key,
    file: String,
    sets: Vec<u32>,
    trackers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Key {
    source: String,
    hands: bool,
    body: bool,
    face: bool,
    quality: TrackerQuality,
    people: u32,
    gpu: bool,
}

impl Key {
    fn of(tracker: &Tracker) -> Self {
        Self {
            source: tracker.source.clone(),
            hands: tracker.hands,
            body: tracker.body,
            face: tracker.face,
            quality: tracker.quality,
            people: tracker.people,
            gpu: tracker.gpu,
        }
    }
}

/// The tracking of `trackers`, the plan's trackers as the export writes them (ids and sources
/// already renamed), or `None` when there are none.
pub(super) fn of(trackers: &[Tracker]) -> Option<Tracking> {
    if trackers.is_empty() {
        return None;
    }
    let mut models: Vec<String> = Vec::new();
    for tracker in trackers.iter().filter(|t| t.kind == TrackerSource::Camera) {
        let mut add = |model: String| {
            if !models.contains(&model) {
                models.push(model);
            }
        };
        if tracker.hands {
            add("hands".to_owned());
        }
        if tracker.body {
            add(format!(
                "body-{}",
                BodyQuality::from_plan(tracker.quality).name()
            ));
        }
        if tracker.face {
            add("face".to_owned());
        }
    }

    let mut groups: Vec<Group> = Vec::new();
    let mut tracker_files: Vec<(String, String)> = Vec::new();
    for tracker in trackers.iter().filter(|t| t.kind != TrackerSource::Camera) {
        let key = Key::of(tracker);
        let index = match groups.iter().position(|g| g.key == key) {
            Some(index) => index,
            None => {
                groups.push(Group {
                    key,
                    file: format!("{POINTS_FOLDER}/{}.points", groups.len()),
                    sets: Vec::new(),
                    trackers: Vec::new(),
                });
                groups.len() - 1
            }
        };
        let group = &mut groups[index];
        for set in &tracker.sets {
            if !group.sets.contains(set) {
                group.sets.push(*set);
            }
        }
        group.trackers.push(tracker.id.clone());
        tracker_files.push((tracker.id.clone(), group.file.clone()));
    }

    let points = groups
        .iter()
        .map(|group| {
            let mut sets: Vec<u32> = group.sets.clone();
            sets.sort_unstable();
            ExportPoints {
                file: group.file.clone(),
                source: group.key.source.clone(),
                hands: group.key.hands,
                body: group.key.body,
                face: group.key.face,
                quality: BodyQuality::from_plan(group.key.quality),
                people: group.key.people,
                gpu: group.key.gpu,
                sets: sets
                    .into_iter()
                    .filter_map(|set| usize::try_from(set).ok().and_then(Set::from_index))
                    .map(set_name)
                    .collect(),
            }
        })
        .collect();
    Some(Tracking {
        export: ExportTracking { models, points },
        tracker_files,
    })
}

/// A set's name in the points file and in the element's `sets`: the player's `TRACKING_SETS`.
fn set_name(set: Set) -> String {
    match set {
        Set::Body => "body",
        Set::LeftHand => "leftHand",
        Set::RightHand => "rightHand",
        Set::Face => "face",
        Set::Expression => "expression",
    }
    .to_owned()
}

/// The file of a camera tracker's model under `tracking/`, for a model name `ExportTracking` gives.
pub(super) fn model_file(model: &str) -> Option<&'static str> {
    Some(match model {
        "hands" => "tracking/models/hand_landmarker.task",
        "face" => "tracking/models/face_landmarker.task",
        "body-lite" => "tracking/models/pose_landmarker_lite.task",
        "body-full" => "tracking/models/pose_landmarker_full.task",
        "body-heavy" => "tracking/models/pose_landmarker_heavy.task",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker(id: &str, source: &str, kind: TrackerSource) -> Tracker {
        Tracker {
            id: id.to_owned(),
            source: source.to_owned(),
            kind,
            video: None,
            hands: false,
            body: false,
            face: false,
            sets: Vec::new(),
            quality: TrackerQuality::Lite,
            people: 1,
            gpu: true,
            smoothing: player_plan::Arg::Literal(0.0),
        }
    }

    #[test]
    fn no_trackers_is_no_tracking() {
        assert!(of(&[]).is_none());
    }

    #[test]
    fn a_camera_lists_its_models_and_writes_no_points() {
        let mut cam = tracker("a", "camera:mirror:", TrackerSource::Camera);
        cam.hands = true;
        cam.body = true;
        cam.quality = TrackerQuality::Heavy;
        let found = of(&[cam]).expect("tracking");
        assert_eq!(found.export.models, ["hands", "body-heavy"]);
        assert!(found.export.points.is_empty());
        assert_eq!(found.tracker_files, []);
    }

    #[test]
    fn trackers_of_one_picture_and_models_share_one_points_file() {
        let mut first = tracker("a", "v1", TrackerSource::Video);
        first.body = true;
        first.sets = vec![0];
        let mut second = first.clone();
        second.id = "b".to_owned();
        second.sets = vec![0, 3];
        let mut other_quality = first.clone();
        other_quality.id = "c".to_owned();
        other_quality.quality = TrackerQuality::Full;
        let found = of(&[first, second, other_quality]).expect("tracking");
        assert!(found.export.models.is_empty());
        assert_eq!(found.export.points.len(), 2);
        assert_eq!(found.export.points[0].file, "points/0.points");
        assert_eq!(found.export.points[0].sets, ["body", "face"]);
        assert_eq!(found.export.points[1].file, "points/1.points");
        assert_eq!(
            found.tracker_files,
            [
                ("a".to_owned(), "points/0.points".to_owned()),
                ("b".to_owned(), "points/0.points".to_owned()),
                ("c".to_owned(), "points/1.points".to_owned()),
            ]
        );
    }

    #[test]
    fn a_set_is_named_as_the_player_names_it() {
        assert_eq!(set_name(Set::LeftHand), "leftHand");
        assert_eq!(set_name(Set::RightHand), "rightHand");
    }

    #[test]
    fn every_model_has_its_file_under_tracking() {
        for model in ["hands", "face", "body-lite", "body-full", "body-heavy"] {
            assert!(model_file(model).is_some_and(|f| f.starts_with("tracking/models/")));
        }
        assert!(model_file("body").is_none());
    }
}

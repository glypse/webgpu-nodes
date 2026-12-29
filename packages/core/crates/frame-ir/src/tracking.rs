//! What body tracking measures: the sets of points a tracker finds in a picture, the points'
//! names, and how a host hands them over. The names of the live values these become are in
//! [`live`](crate::live): `track.<tracker>.<person>.<set>.<point>.<channel>`.
//!
//! A host gives one person's one set at a time as flat `f32`s (`Set::len` points of
//! [`STRIDE`] numbers, in the order of [`CHANNELS`]; a point that isn't seen keeps its last
//! position and says `seen` is 0), or, for the expressions, one number each. The player turns
//! those into the values the frame reads and the buffers a Body Points shows.
//!
//! Left and right are the person's own, whatever the picture's mirroring. Positions are in UV
//! space of the picture as its source shows it: origin bottom left, y up, mirrored when the
//! source is.

/// A set of points of one person: the body, a hand, the face, or the face's expressions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Set {
    Body,
    LeftHand,
    RightHand,
    Face,
    Expression,
}

impl Set {
    /// Every set, in the order of `Set::index`.
    pub const ALL: [Set; 5] = [
        Set::Body,
        Set::LeftHand,
        Set::RightHand,
        Set::Face,
        Set::Expression,
    ];

    /// The sets of points a Body Points can show.
    pub const POINTS: [Set; 4] = [Set::RightHand, Set::LeftHand, Set::Body, Set::Face];

    pub const fn index(self) -> usize {
        match self {
            Set::Body => 0,
            Set::LeftHand => 1,
            Set::RightHand => 2,
            Set::Face => 3,
            Set::Expression => 4,
        }
    }

    pub fn from_index(index: usize) -> Option<Set> {
        Self::ALL.get(index).copied()
    }

    /// The set's part of a live name and of a menu value.
    pub const fn key(self) -> &'static str {
        match self {
            Set::Body => "body",
            Set::LeftHand => "lefthand",
            Set::RightHand => "righthand",
            Set::Face => "face",
            Set::Expression => "expression",
        }
    }

    pub fn from_key(key: &str) -> Option<Set> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// The set as a menu names it.
    pub const fn label(self) -> &'static str {
        match self {
            Set::Body => "Body",
            Set::LeftHand => "Left hand",
            Set::RightHand => "Right hand",
            Set::Face => "Face",
            Set::Expression => "Expression",
        }
    }

    /// How many points the set has (for the expressions, how many values).
    pub const fn len(self) -> usize {
        match self {
            Set::Body => BODY_POINTS.len(),
            Set::LeftHand | Set::RightHand => HAND_POINTS.len(),
            Set::Face => FACE_POINTS,
            Set::Expression => EXPRESSIONS.len(),
        }
    }

    pub const fn is_empty(self) -> bool {
        false
    }

    /// The numbers a host gives for each point of the set.
    pub const fn stride(self) -> usize {
        match self {
            Set::Expression => 1,
            _ => STRIDE,
        }
    }

    /// The model that finds the set.
    pub const fn model(self) -> Model {
        match self {
            Set::Body => Model::Body,
            Set::LeftHand | Set::RightHand => Model::Hands,
            Set::Face | Set::Expression => Model::Face,
        }
    }

    /// Whether the model measures the points in metres: the body and the hands do.
    pub const fn has_metres(self) -> bool {
        matches!(self, Set::Body | Set::LeftHand | Set::RightHand)
    }
}

/// The three models a tracker runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Model {
    Hands,
    Body,
    Face,
}

impl Model {
    /// The model as a node names it.
    pub const fn label(self) -> &'static str {
        match self {
            Model::Hands => "Hands",
            Model::Body => "Body",
            Model::Face => "Face",
        }
    }
}

/// The numbers a host gives for a point, in order: the position in UV space (x, y), the model's
/// relative depth (scaled as x is, larger is nearer), its confidence from 0 to 1, 1 when it is
/// seen in this frame, and its position in metres (x, y, z; y up).
pub const CHANNELS: [&str; STRIDE] = [
    "x",
    "y",
    "depth",
    "confidence",
    "seen",
    "metres.x",
    "metres.y",
    "metres.z",
];

/// How many numbers a host gives for each point.
pub const STRIDE: usize = 8;

/// The channel's place among a point's numbers, by the last part or parts of its live name.
pub fn channel_index(channel: &str) -> Option<usize> {
    CHANNELS.iter().position(|c| *c == channel)
}

/// The numbers of each point a Body Points' buffer holds: position, depth and confidence.
pub const BUFFER_STRIDE: usize = 4;

/// The face's points: the model's 468 landmarks and 10 of the irises.
pub const FACE_POINTS: usize = 478;

/// A named point: its label in a menu, and the key its live name takes.
#[derive(Clone, Copy, Debug)]
pub struct Named {
    pub label: &'static str,
}

impl Named {
    /// The point's part of a live name: its label in lowercase, letters and digits only.
    pub fn key(&self) -> String {
        key_of(self.label)
    }
}

/// A label as a live name's part: lowercase letters and digits.
pub fn key_of(label: &str) -> String {
    label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

const fn named<const N: usize>(labels: [&'static str; N]) -> [Named; N] {
    let mut list = [Named { label: "" }; N];
    let mut at = 0;
    while at < N {
        list[at] = Named { label: labels[at] };
        at += 1;
    }
    list
}

/// The body's 33 points in the pose model's order.
pub const BODY_POINTS: [Named; 33] = named([
    "Nose",
    "Left eye inner",
    "Left eye",
    "Left eye outer",
    "Right eye inner",
    "Right eye",
    "Right eye outer",
    "Left ear",
    "Right ear",
    "Mouth left",
    "Mouth right",
    "Left shoulder",
    "Right shoulder",
    "Left elbow",
    "Right elbow",
    "Left wrist",
    "Right wrist",
    "Left pinky",
    "Right pinky",
    "Left index",
    "Right index",
    "Left thumb",
    "Right thumb",
    "Left hip",
    "Right hip",
    "Left knee",
    "Right knee",
    "Left ankle",
    "Right ankle",
    "Left heel",
    "Right heel",
    "Left foot index",
    "Right foot index",
]);

/// A hand's 21 points in the hand model's order.
pub const HAND_POINTS: [Named; 21] = named([
    "Wrist",
    "Thumb CMC",
    "Thumb MCP",
    "Thumb IP",
    "Thumb tip",
    "Index MCP",
    "Index PIP",
    "Index DIP",
    "Index tip",
    "Middle MCP",
    "Middle PIP",
    "Middle DIP",
    "Middle tip",
    "Ring MCP",
    "Ring PIP",
    "Ring DIP",
    "Ring tip",
    "Pinky MCP",
    "Pinky PIP",
    "Pinky DIP",
    "Pinky tip",
]);

/// The face's named points, with their number in the face model's 478 (a left eye is the
/// person's own, so the one that is on the image's right when the person faces the camera).
pub const FACE_NAMED: [(&str, usize); 24] = [
    ("Nose tip", 1),
    ("Nose bridge", 6),
    ("Left eye", 473),
    ("Right eye", 468),
    ("Left eye inner corner", 362),
    ("Left eye outer corner", 263),
    ("Right eye inner corner", 133),
    ("Right eye outer corner", 33),
    ("Left brow inner", 336),
    ("Left brow", 334),
    ("Left brow outer", 276),
    ("Right brow inner", 107),
    ("Right brow", 105),
    ("Right brow outer", 46),
    ("Upper lip", 0),
    ("Lower lip", 17),
    ("Left mouth corner", 291),
    ("Right mouth corner", 61),
    ("Chin", 152),
    ("Left cheek", 425),
    ("Right cheek", 205),
    ("Left ear", 454),
    ("Right ear", 234),
    ("Forehead", 10),
];

/// The 52 expressions the face model gives, in its order: the key as the model spells it (the
/// text a live name and a menu value are made of), and a readable label.
pub const EXPRESSIONS: [(&str, &str); 52] = [
    ("neutral", "Neutral"),
    ("brow_down_left", "Brow down, left"),
    ("brow_down_right", "Brow down, right"),
    ("brow_inner_up", "Brow inner up"),
    ("brow_outer_up_left", "Brow outer up, left"),
    ("brow_outer_up_right", "Brow outer up, right"),
    ("cheek_puff", "Cheek puff"),
    ("cheek_squint_left", "Cheek squint, left"),
    ("cheek_squint_right", "Cheek squint, right"),
    ("eye_blink_left", "Eye blink, left"),
    ("eye_blink_right", "Eye blink, right"),
    ("eye_look_down_left", "Eye look down, left"),
    ("eye_look_down_right", "Eye look down, right"),
    ("eye_look_in_left", "Eye look in, left"),
    ("eye_look_in_right", "Eye look in, right"),
    ("eye_look_out_left", "Eye look out, left"),
    ("eye_look_out_right", "Eye look out, right"),
    ("eye_look_up_left", "Eye look up, left"),
    ("eye_look_up_right", "Eye look up, right"),
    ("eye_squint_left", "Eye squint, left"),
    ("eye_squint_right", "Eye squint, right"),
    ("eye_wide_left", "Eye wide, left"),
    ("eye_wide_right", "Eye wide, right"),
    ("jaw_forward", "Jaw forward"),
    ("jaw_left", "Jaw left"),
    ("jaw_open", "Jaw open"),
    ("jaw_right", "Jaw right"),
    ("mouth_close", "Mouth close"),
    ("mouth_dimple_left", "Mouth dimple, left"),
    ("mouth_dimple_right", "Mouth dimple, right"),
    ("mouth_frown_left", "Mouth frown, left"),
    ("mouth_frown_right", "Mouth frown, right"),
    ("mouth_funnel", "Mouth funnel"),
    ("mouth_left", "Mouth left"),
    ("mouth_lower_down_left", "Mouth lower down, left"),
    ("mouth_lower_down_right", "Mouth lower down, right"),
    ("mouth_press_left", "Mouth press, left"),
    ("mouth_press_right", "Mouth press, right"),
    ("mouth_pucker", "Mouth pucker"),
    ("mouth_right", "Mouth right"),
    ("mouth_roll_lower", "Mouth roll lower"),
    ("mouth_roll_upper", "Mouth roll upper"),
    ("mouth_shrug_lower", "Mouth shrug lower"),
    ("mouth_shrug_upper", "Mouth shrug upper"),
    ("mouth_smile_left", "Mouth smile, left"),
    ("mouth_smile_right", "Mouth smile, right"),
    ("mouth_stretch_left", "Mouth stretch, left"),
    ("mouth_stretch_right", "Mouth stretch, right"),
    ("mouth_upper_up_left", "Mouth upper up, left"),
    ("mouth_upper_up_right", "Mouth upper up, right"),
    ("nose_sneer_left", "Nose sneer, left"),
    ("nose_sneer_right", "Nose sneer, right"),
];

/// The menu value that picks a face point by its number.
pub const FACE_BY_NUMBER: &str = "face_number";

/// What a Body Point menu value picks: a point of a set, or (for the face) a point by the number
/// the node's input gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointChoice {
    At(Set, usize),
    /// A face point by the node's `index` input.
    FaceByNumber,
}

/// One entry of the Body Point menu: its stored value, its label and its group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub value: String,
    pub label: String,
    pub group: &'static str,
}

/// The Body Point menu's value for point `at` of a set (a named point of the face is picked by
/// its number in the 478).
pub fn point_value(set: Set, at: usize) -> String {
    let key = match set {
        Set::Body => BODY_POINTS[at].key(),
        Set::LeftHand | Set::RightHand => HAND_POINTS[at].key(),
        Set::Face => face_key(at),
        Set::Expression => EXPRESSIONS[at].0.replace('_', ""),
    };
    format!("{}_{key}", set.key())
}

/// A face point's part of a live name: `n` and its number.
pub fn face_key(index: usize) -> String {
    format!("n{index}")
}

/// The Body Point's default point: the Index tip of `HAND_POINTS`, of the right hand.
pub const DEFAULT_POINT: usize = 8;

/// The Body Point menu: each hand, the body and the face's named points, and the face by number.
pub fn point_menu() -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let listed = |set: Set, points: &[Named], entries: &mut Vec<MenuEntry>| {
        for point in points {
            entries.push(MenuEntry {
                value: format!("{}_{}", set.key(), point.key()),
                label: point.label.to_owned(),
                group: set.label(),
            });
        }
    };
    listed(Set::RightHand, &HAND_POINTS, &mut entries);
    listed(Set::LeftHand, &HAND_POINTS, &mut entries);
    listed(Set::Body, &BODY_POINTS, &mut entries);
    for (label, _) in FACE_NAMED {
        entries.push(MenuEntry {
            value: format!("face_{}", key_of(label)),
            label: label.to_owned(),
            group: Set::Face.label(),
        });
    }
    entries.push(MenuEntry {
        value: FACE_BY_NUMBER.to_owned(),
        label: "Face, by number".to_owned(),
        group: Set::Face.label(),
    });
    entries
}

/// What a Body Point menu value picks, or `None` for a value the menu doesn't have.
pub fn point_of(value: &str) -> Option<PointChoice> {
    if value == FACE_BY_NUMBER {
        return Some(PointChoice::FaceByNumber);
    }
    let (set, key) = value.split_once('_')?;
    let set = Set::from_key(set)?;
    let find = |points: &[Named]| points.iter().position(|p| p.key() == key);
    let at = match set {
        Set::Body => find(&BODY_POINTS)?,
        Set::LeftHand | Set::RightHand => find(&HAND_POINTS)?,
        Set::Face => FACE_NAMED.iter().find(|(l, _)| key_of(l) == key)?.1,
        Set::Expression => return None,
    };
    Some(PointChoice::At(set, at))
}

/// The Face Expression menu, in groups (`(value, label, group)`): the model's expressions but
/// neutral, which the model gives about 0 for. Jaw open comes first, so it's the default.
pub fn expression_menu() -> Vec<(&'static str, &'static str, &'static str)> {
    const GROUPS: [&str; 5] = ["Jaw", "Mouth", "Eyes", "Brows", "Cheeks and nose"];
    let group_of = |key: &str| match key.split('_').next() {
        Some("jaw") => GROUPS[0],
        Some("mouth") => GROUPS[1],
        Some("eye") => GROUPS[2],
        Some("brow") => GROUPS[3],
        _ => GROUPS[4],
    };
    let mut menu: Vec<(&'static str, &'static str, &'static str)> = EXPRESSIONS
        .iter()
        .filter(|(key, _)| *key != "neutral")
        .map(|(key, label)| (*key, *label, group_of(key)))
        .collect();
    menu.sort_by_key(|(key, _, group)| {
        let rank = GROUPS.iter().position(|g| g == group);
        (rank, *key != "jaw_open")
    });
    menu
}

/// The expression a Face Expression menu value picks.
pub fn expression_of(value: &str) -> Option<usize> {
    EXPRESSIONS.iter().position(|(key, _)| *key == value)
}

/// The set a Body Points menu value picks.
pub fn set_of(value: &str) -> Option<Set> {
    Set::POINTS.into_iter().find(|s| s.key() == value)
}

/// The parts of a tracked live name: `track.<tracker>.<person>.<set>.<point>.<channel>`, or for
/// an expression `track.<tracker>.<person>.expression.<key>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracked<'a> {
    pub tracker: &'a str,
    pub person: usize,
    pub set: Set,
    /// A point's number in its set, or an expression's.
    pub point: usize,
    /// For a point, the channel's place in its numbers (`channel_index`); 0 for an expression.
    pub channel: usize,
}

/// The live name of `channel` of point `point` of `set`, as a tracker's person has it. The face's
/// points are by number.
pub fn name(tracker: &str, person: usize, set: Set, point: usize, channel: &str) -> String {
    let key = match set {
        Set::Body => BODY_POINTS[point].key(),
        Set::LeftHand | Set::RightHand => HAND_POINTS[point].key(),
        Set::Face => face_key(point),
        Set::Expression => return expression_name(tracker, person, point),
    };
    format!("track.{tracker}.{person}.{}.{key}.{channel}", set.key())
}

/// The live name of expression `point`.
pub fn expression_name(tracker: &str, person: usize, point: usize) -> String {
    format!(
        "track.{tracker}.{person}.expression.{}",
        EXPRESSIONS[point].0.replace('_', "")
    )
}

/// Reads a live name made by `name`, or `None` for any other.
pub fn parse(name: &str) -> Option<Tracked<'_>> {
    let rest = name.strip_prefix("track.")?;
    let mut parts = rest.splitn(5, '.');
    let tracker = parts.next()?;
    let person: usize = parts.next()?.parse().ok()?;
    let set = Set::from_key(parts.next()?)?;
    let after = parts.next()?;
    let tail = parts.next();
    match set {
        Set::Expression => {
            if tail.is_some() {
                return None;
            }
            let point = EXPRESSIONS
                .iter()
                .position(|(key, _)| key.replace('_', "") == after)?;
            Some(Tracked {
                tracker,
                person,
                set,
                point,
                channel: 0,
            })
        }
        _ => {
            let point = match set {
                Set::Body => BODY_POINTS.iter().position(|p| p.key() == after)?,
                Set::LeftHand | Set::RightHand => {
                    HAND_POINTS.iter().position(|p| p.key() == after)?
                }
                _ => after
                    .strip_prefix('n')?
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n < FACE_POINTS)?,
            };
            let channel = channel_index(tail?)?;
            Some(Tracked {
                tracker,
                person,
                set,
                point,
                channel,
            })
        }
    }
}

/// The text a tracker is named by in live names: 8 hex digits made from what makes two trackers
/// the same one (`key`).
pub fn tracker_id(key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:08x}", (hash ^ (hash >> 32)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_point_of_a_set_has_its_own_key() {
        for points in [&BODY_POINTS[..], &HAND_POINTS[..]] {
            let keys: Vec<String> = points.iter().map(Named::key).collect();
            for (at, key) in keys.iter().enumerate() {
                assert!(!key.is_empty());
                assert_eq!(keys.iter().position(|k| k == key), Some(at), "{key}");
            }
        }
        let expressions: Vec<String> = EXPRESSIONS
            .iter()
            .map(|(k, _)| k.replace('_', ""))
            .collect();
        for (at, key) in expressions.iter().enumerate() {
            assert_eq!(expressions.iter().position(|k| k == key), Some(at), "{key}");
        }
        assert_eq!(Set::Body.len(), 33);
        assert_eq!(Set::LeftHand.len(), 21);
        assert_eq!(Set::Expression.len(), 52);
    }

    #[test]
    fn the_menu_has_every_point_once_and_each_value_picks_what_it_says() {
        let menu = point_menu();
        assert_eq!(menu.len(), 33 + 21 + 21 + FACE_NAMED.len() + 1);
        for (at, entry) in menu.iter().enumerate() {
            assert_eq!(
                menu.iter().position(|e| e.value == entry.value),
                Some(at),
                "{}",
                entry.value
            );
            assert!(point_of(&entry.value).is_some(), "{}", entry.value);
        }
        assert_eq!(
            point_of("body_leftshoulder"),
            Some(PointChoice::At(Set::Body, 11))
        );
        assert_eq!(
            point_of("righthand_indextip"),
            Some(PointChoice::At(Set::RightHand, 8))
        );
        assert_eq!(
            point_of("face_nosetip"),
            Some(PointChoice::At(Set::Face, 1))
        );
        assert_eq!(point_of(FACE_BY_NUMBER), Some(PointChoice::FaceByNumber));
        assert_eq!(point_of("body_nobody"), None);
        assert_eq!(expression_of("jaw_open"), Some(25));
    }

    #[test]
    fn a_live_name_reads_back_to_its_parts() {
        for (set, point) in [(Set::Body, 11), (Set::RightHand, 20), (Set::Face, 473)] {
            for channel in CHANNELS {
                let text = name("a1b2c3d4", 1, set, point, channel);
                let parsed = parse(&text).unwrap_or_else(|| panic!("{text}"));
                assert_eq!(
                    parsed,
                    Tracked {
                        tracker: "a1b2c3d4",
                        person: 1,
                        set,
                        point,
                        channel: channel_index(channel).unwrap()
                    },
                    "{text}"
                );
            }
        }
        let text = expression_name("a1b2c3d4", 0, 25);
        assert_eq!(text, "track.a1b2c3d4.0.expression.jawopen");
        assert_eq!(
            parse(&text).map(|t| (t.set, t.point)),
            Some((Set::Expression, 25))
        );
        assert_eq!(parse("cursor.x"), None);
        assert_eq!(parse("track.a.0.body.nose.nothing"), None);
        assert_eq!(parse("track.a.0.face.n478.x"), None);
    }

    #[test]
    fn a_tracker_is_named_by_what_makes_it_the_same_one() {
        assert_eq!(tracker_id("a"), tracker_id("a"));
        assert_ne!(tracker_id("a"), tracker_id("b"));
        assert_eq!(tracker_id("a").len(), 8);
    }
}

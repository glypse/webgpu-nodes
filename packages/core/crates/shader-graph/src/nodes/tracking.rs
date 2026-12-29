//! Body tracking: a Body Tracking node names what is tracked and in which picture, and the nodes
//! that read its points take it as a link of its own, `WgslType::Tracking`. The host measures the
//! points and gives them as live values and as buffers (`frame_ir::tracking`); like the cursor's,
//! these nodes have no shader code of their own.

use std::sync::OnceLock;

use crate::types::{
    InputControl, NodeCategory, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef, NodeSetting,
    WgslType,
};
use frame_ir::tracking::{
    DEFAULT_POINT, FACE_POINTS, PointChoice, Set, expression_menu, point_menu, point_of,
    point_value, set_of,
};

pub const BODY_TRACKING: &str = "body_tracking";
pub const BODY_POINT: &str = "body_point";
pub const BODY_POINTS: &str = "body_points";
pub const FACE_EXPRESSION: &str = "face_expression";

/// The Body Tracking's output, which the nodes that read points take.
pub const TRACKING: &str = "tracking";
/// The picture a Body Tracking reads.
pub const TRACKING_TEXTURE: &str = "texture";
/// How many people a Body Tracking looks for, compiled in.
pub const PEOPLE: &str = "people";
/// How much a Body Tracking steadies the points, from 0 to 1; read by the host each frame.
pub const SMOOTHING: &str = "smoothing";
/// The person a reading node follows, compiled in: the tracker's list order.
pub const PERSON: &str = "person";
/// A Body Point's face point number, for the menu's "Face, by number".
pub const POINT_NUMBER: &str = "index";

pub const HANDS: &str = "hands";
pub const BODY: &str = "body";
pub const FACE: &str = "face";
pub const QUALITY: &str = "quality";
pub const DELEGATE: &str = "delegate";
/// The setting of a Body Point that picks its point.
pub const POINT: &str = "point";
/// The setting of a Body Points that picks its set.
pub const SET: &str = "set";
/// The setting of a Face Expression that picks its expression.
pub const EXPRESSION: &str = "expression";

/// The most people one tracker looks for.
pub const MAX_PEOPLE: usize = 4;
/// What the Body Tracking's smoothing is until edited.
pub const DEFAULT_SMOOTHING: f64 = 0.5;

/// Whether a node type is one of body tracking's. Those have no shader code.
pub fn is_tracking_node(type_id: &str) -> bool {
    type_id == BODY_TRACKING || is_tracking_reader(type_id)
}

/// Whether a node type reads a tracker's values.
pub fn is_tracking_reader(type_id: &str) -> bool {
    matches!(type_id, BODY_POINT | BODY_POINTS | FACE_EXPRESSION)
}

/// The quality of the body model: how many parameters it has, which is its cost and its accuracy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Full,
    Lite,
    Heavy,
}

impl Quality {
    pub fn key(self) -> &'static str {
        match self {
            Quality::Full => "full",
            Quality::Lite => "lite",
            Quality::Heavy => "heavy",
        }
    }
}

fn on_off(key: &'static str, label: &'static str, on_first: bool) -> NodeSetting {
    let options: &[(&'static str, &'static str)] = if on_first {
        &[("on", "On"), ("off", "Off")]
    } else {
        &[("off", "Off"), ("on", "On")]
    };
    NodeSetting::new(key, label, options)
}

fn quality_setting() -> NodeSetting {
    NodeSetting::new(
        QUALITY,
        "Body quality",
        &[("full", "Full"), ("lite", "Lite"), ("heavy", "Heavy")],
    )
}

fn delegate_setting() -> NodeSetting {
    NodeSetting::new(
        DELEGATE,
        "Run on",
        &[("gpu", "Graphics card"), ("cpu", "Processor")],
    )
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

fn point_setting() -> NodeSetting {
    static MENU: OnceLock<NodeSetting> = OnceLock::new();
    MENU.get_or_init(|| {
        NodeSetting::grouped(
            POINT,
            "Point",
            point_menu()
                .into_iter()
                .map(|entry| (leak(&entry.value), leak(&entry.label), entry.group))
                .collect(),
        )
    })
    .clone()
}

fn set_setting() -> NodeSetting {
    NodeSetting::new(
        SET,
        "Points of",
        &Set::POINTS.map(|set| (set.key(), set.label())),
    )
}

fn expression_setting() -> NodeSetting {
    NodeSetting::grouped(EXPRESSION, "Expression", expression_menu())
}

/// An integer compiled in, within `min..=max`: editing it recompiles, as it picks which live
/// names the plan reads.
fn compiled_integer(id: &str, label: &str, min: usize, max: usize) -> NodeInputDef {
    NodeInputDef::new(id, label, &[WgslType::I32]).control(InputControl::Number {
        min: Some(min as f64),
        max: Some(max as f64),
        soft_min: None,
        soft_max: None,
        compiled: true,
    })
}

fn tracking_input() -> NodeInputDef {
    NodeInputDef::new(TRACKING, "tracking", &[WgslType::Tracking])
}

fn person_input() -> NodeInputDef {
    compiled_integer(PERSON, "person", 0, MAX_PEOPLE - 1)
}

/// The nodes of body tracking.
pub(super) fn tracking_nodes() -> Vec<NodeDescriptor> {
    vec![
        body_tracking_node(),
        body_point_node(),
        body_points_node(),
        face_expression_node(),
    ]
}

fn body_tracking_node() -> NodeDescriptor {
    let smoothing =
        NodeInputDef::new(SMOOTHING, "smoothing", &[WgslType::F32]).control(InputControl::Number {
            min: Some(0.0),
            max: Some(1.0),
            soft_min: None,
            soft_max: None,
            compiled: false,
        });
    NodeDescriptor::new(BODY_TRACKING, "Body Tracking", NodeCategory::Input)
        .aliases(&[
            "Hand Tracking",
            "Pose",
            "Pose Estimation",
            "Skeleton",
            "Face Tracking",
            "Face Landmarks",
            "Landmarks",
            "MediaPipe",
            "Motion Capture",
            "Mocap",
            "Gesture",
        ])
        .inputs(vec![
            NodeInputDef::new(TRACKING_TEXTURE, "texture", &[WgslType::Texture]),
            compiled_integer(PEOPLE, "people", 1, MAX_PEOPLE),
            smoothing,
        ])
        .settings(vec![
            on_off(HANDS, "Hands", true),
            on_off(BODY, "Body", false),
            on_off(FACE, "Face", false),
            quality_setting(),
            delegate_setting(),
        ])
        .defaults(NodeData::with_values([
            (PEOPLE, 1.0),
            (SMOOTHING, DEFAULT_SMOOTHING),
        ]))
        .static_outputs()
        .outputs(vec![NodeOutputDef::new(
            TRACKING,
            "tracking",
            WgslType::Tracking,
        )])
}

/// A Body Point's output handles.
pub const POINT_POSITION: &str = "position";
pub const POINT_DEPTH: &str = "depth";
pub const POINT_METRES: &str = "metres";
pub const POINT_CONFIDENCE: &str = "confidence";
pub const POINT_SEEN: &str = "seen";

fn body_point_node() -> NodeDescriptor {
    NodeDescriptor::new(BODY_POINT, "Body Point", NodeCategory::Input)
        .aliases(&[
            "Landmark",
            "Joint",
            "Hand Point",
            "Finger",
            "Face Point",
            "Keypoint",
            "Skeleton",
            "Pose",
        ])
        .inputs(vec![
            tracking_input(),
            person_input(),
            compiled_integer(POINT_NUMBER, "face point", 0, FACE_POINTS - 1),
        ])
        .settings(vec![point_setting()])
        .defaults(point_defaults())
        .static_outputs()
        .outputs(vec![
            NodeOutputDef::new(POINT_POSITION, "position", WgslType::Vec2f),
            NodeOutputDef::new(POINT_DEPTH, "depth", WgslType::F32),
            NodeOutputDef::new(POINT_METRES, "metres", WgslType::Vec3f),
            NodeOutputDef::new(POINT_CONFIDENCE, "confidence", WgslType::F32),
            NodeOutputDef::new(POINT_SEEN, "seen", WgslType::Bool),
        ])
}

/// A new Body Point: the right hand's Index tip, which its menu's setting stores.
fn point_defaults() -> NodeData {
    let mut data = NodeData::with_values([(PERSON, 0.0), (POINT_NUMBER, 0.0)]);
    data.settings
        .insert(POINT.to_owned(), point_value(Set::RightHand, DEFAULT_POINT));
    data
}

/// A Body Points' output handles.
pub const POINTS_BUFFER: &str = "points";
pub const POINTS_COUNT: &str = "count";

fn body_points_node() -> NodeDescriptor {
    NodeDescriptor::new(BODY_POINTS, "Body Points", NodeCategory::Input)
        .aliases(&[
            "Skeleton",
            "Landmarks",
            "Hand Points",
            "Face Mesh",
            "Keypoints",
            "Joints",
            "Pose",
        ])
        .inputs(vec![tracking_input(), person_input()])
        .settings(vec![set_setting()])
        .defaults(NodeData::with_values([(PERSON, 0.0)]))
        .static_outputs()
        .outputs(vec![
            NodeOutputDef::new(
                POINTS_BUFFER,
                "points",
                WgslType::Buffer(crate::types::BufferElement::Vec4f),
            ),
            NodeOutputDef::new(POINTS_COUNT, "count", WgslType::U32),
        ])
}

fn face_expression_node() -> NodeDescriptor {
    NodeDescriptor::new(FACE_EXPRESSION, "Face Expression", NodeCategory::Input)
        .aliases(&[
            "Blendshape",
            "Blend Shape",
            "Facial Expression",
            "Face Tracking",
            "Blink",
            "Smile",
            "Mouth Open",
        ])
        .inputs(vec![tracking_input(), person_input()])
        .settings(vec![expression_setting()])
        .defaults(NodeData::with_values([(PERSON, 0.0)]))
        .static_outputs()
        .outputs(vec![NodeOutputDef::new("amount", "amount", WgslType::F32)])
}

/// What a Body Point's menu value picks, as the node stores it.
pub fn point_choice(data: &NodeData) -> Option<PointChoice> {
    let menu = point_setting();
    point_of(menu.value(data))
}

/// The set a Body Points shows, as the node stores it.
pub fn points_set(data: &NodeData) -> Set {
    let menu = set_setting();
    set_of(menu.value(data)).unwrap_or(Set::Body)
}

/// The expression a Face Expression reads, by its number among the model's.
pub fn expression_index(data: &NodeData) -> usize {
    let menu = expression_setting();
    frame_ir::tracking::expression_of(menu.value(data)).unwrap_or(0)
}

/// Whether the setting `key` of a Body Tracking is on.
pub fn is_on(data: &NodeData, key: &'static str) -> bool {
    on_off(key, "", key == HANDS).value(data) == "on"
}

/// The body model's quality, as a Body Tracking stores it.
pub fn quality(data: &NodeData) -> Quality {
    match quality_setting().value(data) {
        "lite" => Quality::Lite,
        "heavy" => Quality::Heavy,
        _ => Quality::Full,
    }
}

/// Whether the tracker runs on the graphics card (not the processor).
pub fn on_gpu(data: &NodeData) -> bool {
    delegate_setting().value(data) != "cpu"
}

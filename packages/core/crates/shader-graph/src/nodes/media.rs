//! Nodes reading a project asset: Image and Video.

use super::block::AUDIO_IN;
use crate::assets::{AssetKind, frame_interval};
use crate::codegen::format_wgsl_literal;
use crate::types::{
    NodeCategory, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef, NodeSetting, NodeWidget,
    WgslType,
};

pub const IMAGE: &str = "image";
pub const VIDEO: &str = "video";
pub const WEBCAM: &str = "webcam";

/// The setting of a Webcam that flips its picture horizontally, as a mirror shows it.
pub const WEBCAM_MIRROR: &str = "mirror";
/// The key of a Webcam's `settings` holding the browser's id of the camera it reads, which has no
/// menu of options: no value is the default camera. A device id is the browser's own, for one
/// site, so another machine reads the default camera instead.
pub const WEBCAM_DEVICE: &str = "device";

/// The camera a Webcam node reads, as the plan names it (`frame_ir::live::camera_source`).
pub fn webcam_source(data: &NodeData) -> String {
    let device = data.settings.get(WEBCAM_DEVICE).map_or("", String::as_str);
    frame_ir::live::camera_source(device, webcam_mirrored(data))
}

/// Whether a Webcam is mirrored: it is until its setting says otherwise.
pub fn webcam_mirrored(data: &NodeData) -> bool {
    webcam_mirror_setting().value(data) == "on"
}

fn webcam_mirror_setting() -> NodeSetting {
    NodeSetting::new(WEBCAM_MIRROR, "Mirror", &[("on", "On"), ("off", "Off")])
}

/// The input of a Video node taking the time to show.
pub const VIDEO_TIME: &str = "time";
/// The output of a Video node giving the seconds between its file's frames.
pub const VIDEO_INTERVAL: &str = "interval";
/// The output of a Video node giving its file's length in seconds.
pub const VIDEO_DURATION: &str = "duration";

/// The outputs of a Video node that are its file's, known while compiling.
pub fn is_video_metadata(handle: &str) -> bool {
    handle == VIDEO_DURATION || handle == VIDEO_INTERVAL
}

/// The output of an Image or Video node giving its file's frames.
pub const MEDIA_TEXTURE: &str = "texture";

/// Node types reading a project asset (`NodeData.asset`).
pub const MEDIA_NODE_TYPES: [&str; 3] = [IMAGE, VIDEO, AUDIO_IN];

/// The node type showing an asset of each kind: none for a recording, which no node reads.
pub const fn media_node_of(kind: AssetKind) -> Option<&'static str> {
    match kind {
        AssetKind::Image => Some(IMAGE),
        AssetKind::Video => Some(VIDEO),
        AssetKind::Audio => Some(AUDIO_IN),
        AssetKind::Recording => None,
    }
}

fn number(n: f64) -> String {
    format_wgsl_literal(WgslType::F32, Some(&n.into()))
}

/// A file's frames, with its size in pixels.
pub(super) fn image_node() -> NodeDescriptor {
    let mut d = NodeDescriptor::new(IMAGE, "Image", NodeCategory::Texture)
        .aliases(&[
            "Image Texture",
            "Picture",
            "Photo",
            "Bitmap",
            "Movie File In",
            "Texture Sample",
        ])
        .static_outputs()
        .outputs(vec![
            NodeOutputDef::new(MEDIA_TEXTURE, "texture", WgslType::Texture),
            NodeOutputDef::new("size", "size", WgslType::Vec2f),
        ])
        .wgsl(|ctx| {
            let texture = ctx.texture(MEDIA_TEXTURE);
            vec![format!(
                "let {} = vec2f(textureDimensions({texture}));",
                ctx.output_var("size")
            )]
        });
    d.widget = Some(NodeWidget::Asset(AssetKind::Image));
    d
}

/// A video file's frame at a time, played as its node's `playback` says. The
/// time is the project's unless `time` is linked, which gives the project
/// time to show instead.
pub(super) fn video_node() -> NodeDescriptor {
    let mut time = NodeInputDef::new(VIDEO_TIME, "time", &[WgslType::F32]);
    time.frame = true;
    time.fallback = true;
    let mut d = NodeDescriptor::new(VIDEO, "Video", NodeCategory::Texture)
        .aliases(&["Movie", "Movie File In", "Footage", "Clip", "Video Texture"])
        .static_outputs()
        .inputs(vec![time])
        .outputs(vec![
            NodeOutputDef::new(MEDIA_TEXTURE, "texture", WgslType::Texture),
            NodeOutputDef::new("size", "size", WgslType::Vec2f),
            NodeOutputDef::new(VIDEO_DURATION, "duration", WgslType::F32),
            NodeOutputDef::new(VIDEO_INTERVAL, "frame interval", WgslType::F32),
        ])
        .defaults(NodeData::default())
        .wgsl(|ctx| {
            let asset = ctx.asset();
            let duration = asset
                .as_ref()
                .and_then(|a| a.video())
                .map_or(0.0, |v| v.duration);
            let texture = ctx.texture(MEDIA_TEXTURE);
            vec![
                format!(
                    "let {} = vec2f(textureDimensions({texture}));",
                    ctx.output_var("size")
                ),
                format!(
                    "let {} = {};",
                    ctx.output_var(VIDEO_DURATION),
                    number(duration)
                ),
                format!(
                    "let {} = {};",
                    ctx.output_var(VIDEO_INTERVAL),
                    number(frame_interval(asset.as_ref()))
                ),
            ]
        });
    d.widget = Some(NodeWidget::Asset(AssetKind::Video));
    d
}

/// The picture of a camera, sized and sampled as an image is. It is 1 by 1 and transparent until
/// the host has a picture, which it can't without permission, a device or support.
pub(super) fn webcam_node() -> NodeDescriptor {
    let mut d = NodeDescriptor::new(WEBCAM, "Webcam", NodeCategory::Input)
        .aliases(&["Camera", "Video Capture", "Live Video"])
        .settings(vec![webcam_mirror_setting()])
        .static_outputs()
        .outputs(vec![
            NodeOutputDef::new(MEDIA_TEXTURE, "texture", WgslType::Texture),
            NodeOutputDef::new("size", "size", WgslType::Vec2f),
        ])
        .defaults(NodeData::default())
        .wgsl(|ctx| {
            let texture = ctx.texture(MEDIA_TEXTURE);
            vec![format!(
                "let {} = vec2f(textureDimensions({texture}));",
                ctx.output_var("size")
            )]
        });
    d.widget = Some(NodeWidget::Camera);
    d
}

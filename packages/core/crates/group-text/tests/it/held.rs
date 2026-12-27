//! Curves, colour ramps and media nodes in group text: what they print as, that the text
//! builds them back, that an edit moving one point or stop leaves the rest, and the messages.

use group_text::edit::{apply, compile};
use serde_json::{Value, json};
use shader_graph::assets::{Asset, AssetFile, VideoFile};
use shader_graph::curve::{CurvePoint, CurvePointKind, Vec2};
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{GraphModel, GraphNode, GraphProject, IdSource};

fn file(kind: &str, id: &str, name: &str, mime: &str) -> AssetFile {
    AssetFile {
        id: id.to_owned(),
        name: name.to_owned(),
        file: format!("assets/{kind}/{id}.bin"),
        mime: mime.to_owned(),
        bytes: 10,
        hash: format!("{id:0<64}").replace(|c: char| !c.is_ascii_hexdigit(), "a"),
        width: 4,
        height: 4,
    }
}

/// An empty project with two images named `photo` and `sky`, a second `sky`, and a video `clip`.
fn model() -> GraphModel {
    let mut model = GraphModel::with_ids(GraphProject::default(), IdSource::sequential());
    let mut photo = file("images", "a1", "photo", "image/png");
    photo.hash = "1".repeat(64);
    let mut sky = file("images", "a2", "sky", "image/png");
    sky.hash = "2".repeat(64);
    let mut sky_again = file("images", "a3", "sky", "image/png");
    sky_again.hash = "3".repeat(64);
    let mut clip = file("videos", "v1", "clip", "video/mp4");
    clip.hash = "4".repeat(64);
    for asset in [
        Asset::Image(photo),
        Asset::Image(sky),
        Asset::Image(sky_again),
        Asset::Video(VideoFile {
            file: clip,
            duration: 4.0,
            frame_rate: 30.0,
        }),
    ] {
        assert!(model.add_asset(asset));
    }
    model
}

fn printed(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

fn applied(model: &mut GraphModel, text: &str) {
    if let Err(error) = apply(text, model, &[]) {
        panic!("{error:?}\n{text}");
    }
}

fn errors(model: &GraphModel, text: &str) -> Vec<String> {
    match compile(text, model, &[]) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

/// The commands of `text` that change anything.
fn changes(model: &GraphModel, text: &str) -> Vec<Value> {
    compile(text, model, &[])
        .unwrap_or_else(|e| panic!("{e:?}\n{text}"))
        .commands
        .into_iter()
        .filter(|c| c["kind"] != "jumpToPath")
        .collect()
}

/// Applies `text`, then checks that its printed form is itself a no-op and prints as it did.
fn settles(model: &mut GraphModel, text: &str) -> String {
    applied(model, text);
    let first = printed(model);
    let before = project_json_text(model).expect("saves");
    assert_eq!(changes(model, &first), Vec::<Value>::new(), "{first}");
    applied(model, &first);
    assert_eq!(project_json_text(model).expect("saves"), before);
    assert_eq!(printed(model), first);
    first
}

/// `settles` with the model's own printed text.
fn settled(model: &mut GraphModel) -> String {
    let text = printed(model);
    settles(model, &text)
}

fn node_of<'m>(model: &'m GraphModel, node_type: &str) -> &'m GraphNode {
    model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == node_type)
        .unwrap_or_else(|| panic!("no {node_type} node"))
}

fn point(x: f64, y: f64, kind: CurvePointKind, left: (f64, f64), right: (f64, f64)) -> CurvePoint {
    CurvePoint {
        x,
        y,
        kind,
        left: Vec2::new(left.0, left.1),
        right: Vec2::new(right.0, right.1),
    }
}

const CURVE: &str = "let x = time().seconds
let curved = curve(value = x, points = [point(0, 0, vector), point(0.25, 0.5, free, left = vec2f(-0.1, 0), right = vec2f(0.1, 0.2)), point(0.5, 0.8, aligned, left = vec2f(-0.2, 0), right = vec2f(0.2, 0)), point(0.75, 0.2, mirrored, left = vec2f(-0.1, 0.05), right = vec2f(0.1, -0.05)), point(1, 1)])
frag_output(color = curved)
";

#[test]
fn a_curve_of_every_kind_is_written_and_read_back() {
    let mut model = model();
    let text = settles(&mut model, CURVE);
    let line = text
        .lines()
        .find(|l| l.contains("curve("))
        .expect("a curve line");
    assert!(
        line.contains("points = [point(0, 0, vector, left = vec2f(")
            || line.contains("points = [point(0, 0, vector"),
        "{text}"
    );
    let points = node_of(&model, "curve").data.curve.clone().expect("points");
    assert_eq!(points.len(), 5);
    let kinds: Vec<CurvePointKind> = points.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        [
            CurvePointKind::Vector,
            CurvePointKind::Free,
            CurvePointKind::Aligned,
            CurvePointKind::Mirrored,
            CurvePointKind::Aligned
        ]
    );
    assert_eq!(
        points[2],
        point(0.5, 0.8, CurvePointKind::Aligned, (-0.2, 0.0), (0.2, 0.0))
    );
    assert_eq!(points[1].right, Vec2::new(0.1, 0.2));
    assert_eq!(points[3].left, Vec2::new(-0.1, 0.05));
}

#[test]
fn a_curve_as_the_editor_leaves_it_is_written_and_read_back() {
    let mut model = model();
    applied(
        &mut model,
        "let x = time().seconds\nlet curved = curve(value = x)\nfrag_output(color = curved)\n",
    );
    let id = node_of(&model, "curve").id.clone();
    let curve = vec![
        point(0.0, 0.1, CurvePointKind::Vector, (-0.3, 0.0), (0.3, 0.1)),
        point(0.4, 0.9, CurvePointKind::Free, (-0.05, 0.1), (0.2, -0.3)),
        point(1.0, 0.7, CurvePointKind::Mirrored, (-0.2, 0.0), (0.2, 0.0)),
    ];
    let command: shader_graph::graph::Command = serde_json::from_value(
        json!({ "kind": "setCurve", "args": { "nodeId": id, "curve": curve } }),
    )
    .expect("a command");
    model.apply(&command).expect("applies");
    let text = settled(&mut model);
    assert!(
        text.contains("points = [point(0, 0.1, vector, left = vec2f(-0.3, 0)"),
        "{text}"
    );
    assert_eq!(node_of(&model, "curve").data.curve, Some(curve));
}

#[test]
fn the_default_curve_is_not_written() {
    let mut model = model();
    let text = settles(
        &mut model,
        "let x = time().seconds\nlet curved = curve(value = x, points = [point(0, 0), point(1, 1)])\nfrag_output(color = curved)\n",
    );
    assert!(!text.contains("points"), "{text}");
    assert_eq!(
        node_of(&model, "curve").data.curve,
        Some(shader_graph::curve::linear_curve())
    );
}

#[test]
fn an_edit_moving_one_point_keeps_the_rest() {
    let mut model = model();
    settles(&mut model, CURVE);
    let node = node_of(&model, "curve").id.clone();
    let before = node_of(&model, "curve").data.curve.clone().expect("points");
    let moved = printed(&model).replace("point(0.5, 0.8,", "point(0.5, 0.6,");
    assert_ne!(moved, printed(&model));
    let found = changes(&model, &moved);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["kind"], "setCurve");
    assert_eq!(found[0]["args"]["nodeId"], node);
    applied(&mut model, &moved);
    let after = node_of(&model, "curve").data.curve.clone().expect("points");
    assert_eq!(node_of(&model, "curve").id, node);
    assert_eq!(after.len(), before.len());
    for (k, (a, b)) in after.iter().zip(&before).enumerate() {
        if k == 2 {
            assert_eq!((a.x, a.y), (0.5, 0.6));
        } else {
            assert_eq!(a, b, "point {k}");
        }
    }
    // Leaving `points` out is the default curve.
    let text = printed(&model);
    let plain = text
        .lines()
        .map(|l| match l.find(", points = ") {
            Some(at) => format!("{})", &l[..at]),
            None => l.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let found = changes(&model, &plain);
    assert_eq!(found.len(), 1, "{found:?}");
    applied(&mut model, &plain);
    assert_eq!(
        node_of(&model, "curve").data.curve,
        Some(shader_graph::curve::linear_curve())
    );
}

const RAMP: &str = "let tint = vec4f(1, 0.5, 0, 1)
let ramped = color_ramp(factor = time().seconds, stops = [stop(0, vec4f(0, 0, 0, 1)), stop(0.4, tint), stop(1, vec4f(1, 1, 1, 1))])
frag_output(color = ramped)
";

#[test]
fn a_ramp_with_a_linked_stop_is_written_and_read_back() {
    let mut model = model();
    let text = settles(&mut model, RAMP);
    assert!(
        text.contains("stops = [stop(0, vec4f(0, 0, 0, 1)), stop(0.4, "),
        "{text}"
    );
    let ramp = node_of(&model, "color-ramp");
    let stops = ramp.data.ramp.clone().expect("stops");
    assert_eq!(stops.len(), 3);
    assert_eq!(
        stops.iter().map(|s| s.position).collect::<Vec<_>>(),
        [0.0, 0.4, 1.0]
    );
    let linked: Vec<String> = model
        .project()
        .root()
        .edges()
        .iter()
        .filter(|e| e.target == ramp.id)
        .map(|e| e.target_handle.clone())
        .collect();
    assert!(linked.contains(&stops[1].id), "{linked:?}");
}

#[test]
fn the_default_ramp_is_not_written() {
    let mut model = model();
    let text = settles(
        &mut model,
        "let ramped = color_ramp(factor = time().seconds)\nfrag_output(color = ramped)\n",
    );
    assert!(!text.contains("stops"), "{text}");
}

#[test]
fn moving_a_stop_keeps_its_link_and_the_others_ids() {
    let mut model = model();
    settles(&mut model, RAMP);
    let before = node_of(&model, "color-ramp")
        .data
        .ramp
        .clone()
        .expect("stops");
    let moved = printed(&model).replace("stop(0.4,", "stop(0.55,");
    let found = changes(&model, &moved);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["kind"], "setColorRamp");
    applied(&mut model, &moved);
    let after = node_of(&model, "color-ramp")
        .data
        .ramp
        .clone()
        .expect("stops");
    assert_eq!(
        after
            .iter()
            .map(|s| (&s.id, s.position))
            .collect::<Vec<_>>(),
        vec![
            (&before[0].id, 0.0),
            (&before[1].id, 0.55),
            (&before[2].id, 1.0)
        ]
    );
    // The link still reaches the stop that moved.
    let ramp = node_of(&model, "color-ramp");
    assert!(
        model
            .project()
            .root()
            .edges()
            .iter()
            .any(|e| e.target == ramp.id && e.target_handle == before[1].id)
    );
    settled(&mut model);
}

#[test]
fn a_ramp_as_the_editor_leaves_it_is_written_and_read_back() {
    let mut model = model();
    applied(
        &mut model,
        "let ramped = color_ramp(factor = time().seconds)\nfrag_output(color = ramped)\n",
    );
    let id = node_of(&model, "color-ramp").id.clone();
    // Ids that don't follow the positions, as adding and moving stops leaves them.
    let command: shader_graph::graph::Command = serde_json::from_value(json!({
        "kind": "setColorRamp",
        "args": {
            "nodeId": id,
            "stops": [
                { "id": "stop-0", "position": 0.0 },
                { "id": "stop-3", "position": 0.5 },
                { "id": "stop-1", "position": 1.0 }
            ],
            "colors": { "stop-3": [0.2, 0.4, 0.6, 1.0] }
        }
    }))
    .expect("a command");
    model.apply(&command).expect("applies");
    let text = settled(&mut model);
    assert!(
        text.contains("stop(0.5, vec4f(0.2, 0.4, 0.6, 1))"),
        "{text}"
    );
}

#[test]
fn an_image_is_written_by_its_name() {
    let mut model = model();
    let text = settles(
        &mut model,
        "let picture = image(\"photo\")\nlet s = sample_texture(picture.texture, uv())\nfrag_output(color = s.color)\n",
    );
    assert!(text.contains("image(\"photo\")"), "{text}");
    assert_eq!(node_of(&model, "image").data.asset.as_deref(), Some("a1"));
    // The same text, with a node that has none.
    let mut model = self::model();
    let text = settles(
        &mut model,
        "let picture = image()\nlet s = sample_texture(picture.texture, uv())\nfrag_output(color = s.color)\n",
    );
    assert!(text.contains("image()"), "{text}");
    assert_eq!(node_of(&model, "image").data.asset, None);
}

#[test]
fn two_assets_of_one_name_are_told_apart_by_id() {
    let mut model = model();
    let text = settles(
        &mut model,
        "let picture = image(asset = \"a3\")\nlet s = sample_texture(picture.texture, uv())\nfrag_output(color = s.color)\n",
    );
    assert!(text.contains("image(asset = \"a3\")"), "{text}");
    assert_eq!(node_of(&model, "image").data.asset.as_deref(), Some("a3"));
    let found = errors(
        &model,
        "let picture = image(\"sky\")\nfrag_output(color = sample_texture(picture.texture, uv()).color)\n",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("2 images are named \"sky\"")
            && found[0].contains("image(asset = \"a2\")"),
        "{found:?}"
    );
}

#[test]
fn a_name_that_is_gone_is_written_by_id() {
    let mut model = model();
    applied(
        &mut model,
        "let picture = image(asset = \"gone\")\nlet s = sample_texture(picture.texture, uv())\nfrag_output(color = s.color)\n",
    );
    let text = settled(&mut model);
    assert!(text.contains("image(asset = \"gone\")"), "{text}");
}

#[test]
fn an_unknown_name_lists_the_assets_of_that_kind() {
    let model = model();
    let found = errors(
        &model,
        "let picture = image(\"photos\")\nfrag_output(color = sample_texture(picture.texture, uv()).color)\n",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("no image named \"photos\"")
            && found[0].contains("did you mean photo")
            && found[0].contains("the project's images: photo, sky, sky"),
        "{found:?}"
    );
    let found = errors(
        &model,
        "let clip = video(\"photo\")\nfrag_output(color = sample_texture(clip.texture, uv()).color)\n",
    );
    assert!(
        found[0].contains("no video named \"photo\"")
            && found[0].contains("the project's videos: clip"),
        "{found:?}"
    );
}

#[test]
fn a_video_is_written_with_its_playback() {
    let mut model = model();
    let text = settles(
        &mut model,
        "let clip = video(\"clip\", start = 2, speed = 0.5, end = hold)\nlet s = sample_texture(clip.texture, uv())\nfrag_output(color = s.color)\n",
    );
    assert!(
        text.contains("video(\"clip\", start = 2, speed = 0.5, end = hold)"),
        "{text}"
    );
    let node = node_of(&model, "video");
    assert_eq!(node.data.asset.as_deref(), Some("v1"));
    let playback = node.data.playback.expect("playback");
    assert_eq!((playback.start, playback.speed), (2.0, 0.5));
    // A change of the playback alone is one command.
    let slower = text.replace("speed = 0.5", "speed = 0.25");
    let found = changes(&model, &slower);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["kind"], "setVideoPlayback");
    // Leaving the playback out is the default one, and the time stays an input.
    let plain = "let clip = video(\"clip\", time = time().seconds)\nlet s = sample_texture(clip.texture, uv())\nfrag_output(color = s.color)\n";
    applied(&mut model, plain);
    let text = settled(&mut model);
    assert!(text.contains("video(\"clip\", time = "), "{text}");
    assert_eq!(
        node_of(&model, "video").data.playback.unwrap_or_default(),
        shader_graph::assets::DEFAULT_PLAYBACK
    );
}

#[test]
fn another_asset_is_one_command() {
    let mut model = model();
    settles(
        &mut model,
        "let picture = image(\"photo\")\nlet s = sample_texture(picture.texture, uv())\nfrag_output(color = s.color)\n",
    );
    let found = changes(
        &model,
        &printed(&model)
            .replace("image(\"photo\")", "image(\"sky\", )")
            .replace("\"sky\"", "\"photo\""),
    );
    assert!(found.is_empty(), "{found:?}");
    let found = changes(
        &model,
        &printed(&model).replace("image(\"photo\")", "image()"),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["kind"], "setNodeAsset");
}

const GROUP: &str = "group tools \"Tools\" {
  in x: f32
  out shaped = curve(value = x, points = [point(0, 0, vector), point(0.5, 0.7, mirrored, left = vec2f(-0.2, 0), right = vec2f(0.2, 0)), point(1, 1, vector)])
  out tinted = color_ramp(factor = x, stops = [stop(0, vec4f(0, 0, 0, 1)), stop(0.3, vec4f(1, 0, 0, 1)), stop(1, vec4f(1, 1, 1, 1))])
  out shown = image(\"photo\").texture
}
let t = tools(0.5)
frag_output(color = t.tinted)
";

#[test]
fn a_group_holding_these_nodes_is_written_and_read_back() {
    let mut model = model();
    applied(&mut model, GROUP);
    let query: Query = serde_json::from_value(json!({
        "kind": "groupAsText",
        "args": { "reference": project_group_key(&model) }
    }))
    .expect("parses");
    let source = model.query(&query).expect("answers")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    assert!(source.contains("points = [point(0, 0, vector"), "{source}");
    assert!(
        source.contains("stops = [stop(0, vec4f(0, 0, 0, 1)), stop(0.3, vec4f(1, 0, 0, 1))"),
        "{source}"
    );
    assert!(source.contains("image(\"photo\")"), "{source}");
    // The group's text is a no-op where the group is, and so is the document's.
    settled(&mut model);
    let before = project_json_text(&model).expect("saves");
    let path = vec![instance_id(&model)];
    apply(&source, &mut model, &path).expect("applies");
    assert_eq!(project_json_text(&model).expect("saves"), before);
}

/// The reference of the group the root's instance calls.
fn project_group_key(model: &GraphModel) -> String {
    model
        .project()
        .root()
        .nodes()
        .iter()
        .find_map(|n| n.definition_ref().map(str::to_owned))
        .expect("a group instance")
}

/// The id of the root's group instance.
fn instance_id(model: &GraphModel) -> String {
    model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.definition_ref().is_some())
        .expect("a group instance")
        .id
        .clone()
}

fn fails_with(model: &GraphModel, text: &str, message: &str) {
    let found = errors(model, text);
    assert!(
        found.iter().any(|e| e.contains(message)),
        "{message:?} not in {found:?}\n{text}"
    );
}

#[test]
fn a_curve_text_that_breaks_a_rule_says_which() {
    let model = model();
    let with = |points: &str| {
        format!(
            "let c = curve(value = time().seconds, points = {points})\nfrag_output(color = c)\n"
        )
    };
    fails_with(
        &model,
        &with("[point(0, 0), point(1.5, 1)]"),
        "a point's x is 1.5, outside 0 to 1",
    );
    fails_with(
        &model,
        &with("[point(0, -0.5), point(1, 1)]"),
        "a point's y is -0.5, outside 0 to 1",
    );
    fails_with(
        &model,
        &with("[point(0, 0)]"),
        "a curve needs at least two points, given 1",
    );
    fails_with(
        &model,
        &with("[]"),
        "a curve needs at least two points, given 0",
    );
    fails_with(
        &model,
        &with("[point(0, 0), point(1, 1, curvy)]"),
        "\"curvy\" isn't a kind",
    );
    fails_with(
        &model,
        &with("[point(0, 0), point(1, 1, free, left = vec2f(0.2, 0))]"),
        "the left handle points left, so its x is at most 0; it is 0.2",
    );
    fails_with(
        &model,
        &with("[point(0, 0, free, right = vec2f(-0.2, 0)), point(1, 1)]"),
        "the right handle points right, so its x is at least 0; it is -0.2",
    );
    fails_with(
        &model,
        &with("point(0, 0)"),
        "a curve's points takes a list",
    );
    fails_with(
        &model,
        &with("[3, 4]"),
        "a curve's points are point(…) items",
    );
    fails_with(
        &model,
        &with("[point(0), point(1, 1)]"),
        "a point takes its x and y",
    );
}

#[test]
fn points_sorted_by_x_are_noted() {
    let model = model();
    let text = "let c = curve(value = time().seconds, points = [point(1, 1), point(0, 0), point(0.5, 0.2)])\nfrag_output(color = c)\n";
    let edit = compile(text, &model, &[]).expect("compiles");
    assert!(
        edit.notes
            .iter()
            .any(|n| n.message.contains("the points aren't in order of x")),
        "{:?}",
        edit.notes
    );
    let mut model = model;
    applied(&mut model, text);
    let xs: Vec<f64> = node_of(&model, "curve")
        .data
        .curve
        .as_ref()
        .expect("points")
        .iter()
        .map(|p| p.x)
        .collect();
    assert_eq!(xs, [0.0, 0.5, 1.0]);
}

#[test]
fn a_ramp_text_that_breaks_a_rule_says_which() {
    let model = model();
    let with = |stops: &str| {
        format!(
            "let r = color_ramp(factor = time().seconds, stops = {stops})\nfrag_output(color = r)\n"
        )
    };
    fails_with(
        &model,
        &with("[stop(1.2, vec4f(1))]"),
        "a stop's position is 1.2, outside 0 to 1",
    );
    fails_with(&model, &with("[]"), "a color ramp needs at least one stop");
    fails_with(
        &model,
        &with("[stop(0.5)]"),
        "a stop takes a position and a colour, given 1",
    );
    fails_with(
        &model,
        &with("[0.5]"),
        "a color ramp's stops are stop(…) items",
    );
    fails_with(
        &model,
        &with("stop(0, vec4f(1))"),
        "a color ramp's stops takes a list",
    );
    let edit =
        compile(&with("[stop(1, vec4f(1)), stop(0, vec4f(0))]"), &model, &[]).expect("compiles");
    assert!(
        edit.notes
            .iter()
            .any(|n| n.message.contains("the stops aren't in order of position")),
        "{:?}",
        edit.notes
    );
}

#[test]
fn point_stop_and_lists_are_only_valid_where_they_belong() {
    let model = model();
    fails_with(
        &model,
        "let p = point(0, 0)\nfrag_output(color = p)\n",
        "point(…) is only valid inside the `points` list of a curve",
    );
    fails_with(
        &model,
        "let p = stop(0, vec4f(1))\nfrag_output(color = p)\n",
        "stop(…) is only valid inside the `stops` list of a color ramp",
    );
    fails_with(
        &model,
        "let l = [1, 2, 3]\nfrag_output(color = l)\n",
        "a list is only valid as a curve's `points` or a color ramp's `stops`",
    );
    fails_with(
        &model,
        "let m = mix([1, 2], 3, 0.5)\nfrag_output(color = m)\n",
        "a list is only valid as a curve's `points`",
    );
}

#[test]
fn media_arguments_are_checked() {
    let model = model();
    fails_with(
        &model,
        "let v = video(\"clip\", end = repeat)\nfrag_output(color = sample_texture(v.texture, uv()).color)\n",
        "\"repeat\" isn't an end",
    );
    fails_with(
        &model,
        "let i = image(asset = \"v1\")\nfrag_output(color = sample_texture(i.texture, uv()).color)\n",
        "asset \"v1\" is a video, not an image",
    );
}

/// Completes with the cursor at the end of `text`.
fn completions(model: &GraphModel, text: &str) -> Vec<(String, group_text::complete::Kind)> {
    group_text::complete::complete(text, text.len(), model, &[])
        .into_iter()
        .map(|c| (c.label, c.kind))
        .collect()
}

#[test]
fn completion_offers_the_items_the_names_and_the_arguments_of_these_nodes() {
    use group_text::complete::Kind;
    let model = model();
    let items = completions(&model, "let c = curve(value = 0.5, points = [");
    assert_eq!(items, [("point".to_owned(), Kind::Node)]);
    let items = completions(&model, "let r = color_ramp(stops = [stop(0, vec4f(1)), ");
    assert_eq!(items, [("stop".to_owned(), Kind::Node)]);
    let kinds = completions(&model, "let c = curve(points = [point(0, 0), point(1, 1, ");
    for kind in ["vector", "free", "aligned", "mirrored"] {
        assert!(
            kinds.contains(&(kind.to_owned(), Kind::Variant)),
            "{kinds:?}"
        );
    }
    let ends = completions(&model, "let v = video(\"clip\", end = ");
    assert_eq!(
        ends.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
        ["loop", "hold", "transparent"]
    );
    let sockets = |text: &str| -> Vec<String> {
        completions(&model, text)
            .into_iter()
            .filter(|(_, k)| *k == Kind::Socket)
            .map(|(l, _)| l)
            .collect()
    };
    let ramp = sockets("let r = color_ramp(");
    assert!(
        ramp.contains(&"stops".to_owned()) && ramp.contains(&"space".to_owned()),
        "{ramp:?}"
    );
    assert!(!ramp.iter().any(|s| s.starts_with("stop-")), "{ramp:?}");
    assert!(sockets("let c = curve(").contains(&"points".to_owned()));
    let video = sockets("let v = video(");
    for name in ["asset", "start", "speed", "end", "time"] {
        assert!(video.contains(&name.to_owned()), "{video:?}");
    }
}

#[test]
fn point_and_stop_have_hover_and_highlighting() {
    use group_text::analysis::{Analysis, TokenKind};
    use group_text::ast::Pos;
    let model = model();
    let text = "let c = curve(value = 0.5, points = [point(0, 0), point(1, 1)])\nlet r = color_ramp(stops = [stop(0, vec4f(0)), stop(1, vec4f(1))])\nlet i = image(\"photo\")\nfrag_output(color = r + c)\n";
    let analysis = Analysis::analyze_in_project(text, &model, &[]);
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let hover = analysis
        .hover(Pos {
            line: 1,
            column: 39,
        })
        .expect("a hover on point");
    assert_eq!(hover.text, "point(x, y, kind, left, right)");
    let hover = analysis
        .hover(Pos {
            line: 2,
            column: 31,
        })
        .expect("a hover on stop");
    assert_eq!(hover.text, "stop(position, color)");
    let functions = |line: u32| {
        analysis
            .tokens()
            .iter()
            .filter(|t| t.kind == TokenKind::Function && t.span.start.line == line)
            .count()
    };
    assert_eq!(functions(1), 3, "curve, point, point");
    assert_eq!(functions(2), 5, "color_ramp, stop, vec4f, stop, vec4f");
    // The asset's name is a string, and the arguments of the items are named like any.
    assert!(
        analysis
            .tokens()
            .iter()
            .any(|t| t.kind == TokenKind::String && t.span.start.line == 3)
    );
}

// Strings the printer writes are read back as they were, whatever characters they hold.

const AWKWARD: &str = "Cafe\u{301} \u{1F468}\u{200D}\u{1F469} \"q\" \\ tab\t bell\u{7} nul\0 end\r";

/// `AWKWARD` as the lexer reads it, written with its escapes.
const AWKWARD_ESCAPED: &str =
    r#""Cafe\u{301} \u{1F468}\u{200D}\u{1F469} \"q\" \\ tab\t bell\u{7} nul\0 end\r""#;

#[test]
fn the_lexer_reads_a_unicode_escape() {
    let model = model();
    let ok = format!(
        "@label({AWKWARD_ESCAPED}) let a = time()\nfrag_output(color = vec4f(a.seconds))\n"
    );
    let mut model = model;
    applied(&mut model, &ok);
    assert_eq!(node_of(&model, "time").data.label.as_deref(), Some(AWKWARD));
    for bad in [
        r#"@label("\u301") let a = time()"#,
        r#"@label("\u{110000}") let a = time()"#,
        r#"@label("\u{}") let a = time()"#,
        r#"@label("\u{12") let a = time()"#,
    ] {
        assert!(!errors(&model, bad).is_empty(), "{bad}");
    }
}

#[test]
fn awkward_strings_print_as_text_that_reads_back() {
    let mut model = model();
    assert!(model.add_asset(Asset::Image({
        let mut f = file(
            "images",
            "a9",
            "Cafe\u{301}\u{1F468}\u{200D}\u{1F469}",
            "image/png",
        );
        f.hash = "9".repeat(64);
        f
    })));
    let text = format!(
        "@label({AWKWARD_ESCAPED}) let a = time()\nlet picture = image(\"Cafe\u{301}\u{1F468}\u{200D}\u{1F469}\")\nframe {AWKWARD_ESCAPED} {AWKWARD_ESCAPED} {{\n  let b = a.seconds + 1\n}}\nlet s = sample_texture(picture.texture, uv())\nfrag_output(color = s.color * b)\n"
    );
    let printed = settles(&mut model, &text);
    assert!(
        !printed.contains("\\u{301}") || printed.contains("\\u{7}"),
        "{printed}"
    );
    assert!(printed.contains("Cafe\u{301}"), "{printed}");
    assert!(printed.contains("\u{200D}"), "{printed}");
    assert!(printed.contains("\\u{7}"), "{printed}");
    assert_eq!(node_of(&model, "time").data.label.as_deref(), Some(AWKWARD));
}

#[test]
fn awkward_strings_in_a_group_print_as_text_that_reads_back() {
    let mut model = model();
    let text = format!(
        "@aliases({AWKWARD_ESCAPED}, \"plain\")\ngroup lab {AWKWARD_ESCAPED} {{\n  in x: f32 {AWKWARD_ESCAPED}\n  in mode: enum {{ first {AWKWARD_ESCAPED}, second }} = first\n  out y {AWKWARD_ESCAPED} = x + 1\n}}\nlet n = lab(1)\nfrag_output(color = vec4f(n))\n"
    );
    let first = settles(&mut model, &text);
    let query: Query = serde_json::from_value(json!({
        "kind": "groupAsText",
        "args": { "reference": project_group_key(&model) }
    }))
    .expect("parses");
    let source = model.query(&query).expect("answers")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    assert!(source.contains("\\u{7}"), "{source}");
    assert!(source.contains("Cafe\u{301}"), "{source}");
    assert!(source.contains("\u{200D}"), "{source}");
    assert!(first.contains("lab"), "{first}");
    let before = project_json_text(&model).expect("saves");
    let path = vec![instance_id(&model)];
    apply(&source, &mut model, &path).expect("applies");
    assert_eq!(project_json_text(&model).expect("saves"), before);
}

#[test]
fn a_labelled_render_is_written_and_read_back() {
    let mut model = model();
    let text = "@label(\"Blur \\\"pass\\\"\") let target = render @size(px(64, 64)) {\n  out color \"Colour\" = vec4f(uv(), 0, 1)\n}\nfrag_output(color = sample_texture(target.color, uv()).color)\n";
    let printed = settles(&mut model, text);
    assert!(
        printed.contains("@label(\"Blur \\\"pass\\\"\") let target = render"),
        "{printed}"
    );
    assert_eq!(
        node_of(&model, "render-texture").data.label.as_deref(),
        Some("Blur \"pass\"")
    );
    // Taking the label off is one command.
    let without = printed.replace("@label(\"Blur \\\"pass\\\"\") ", "");
    let found = changes(&model, &without);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_compute_zone_in_a_zone_keeps_its_nesting_link_until_it_moves() {
    let text = "let ai = vec4f(-1, -1, -1, 1)\nlet sv = vec4f(1, 1, 1, 0)\nlet un = uv()\nlet sb = image(\"photo\")\npasses 3 as i {\n  @label(\"Item\") @size(scale(1)) state item: texture = sb.texture\n  compute as cell {\n    @label(\"Item\") @format(rgba16float) state item2: vec4f\n    let tx = sample_texture(item, cell.uv).color * ai + sv\n    item2 = tx\n  }\n  let oj = render {\n    out item \"Item\" = sample_texture(item2, un).color\n  }\n  item = oj\n}\nfrag_output(item)\n";
    let mut model = model();
    applied(&mut model, text);
    let zin = node_of(&model, "compute-input").id.clone();
    // The editor nests the zone by linking the zone's item into `from`.
    let item = model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "pass-repeat-input")
        .map(|n| n.id.clone())
        .expect("the passes zone");
    let handle = model
        .project()
        .root()
        .edges()
        .iter()
        .find(|e| e.source == item && e.target_handle != "iterations")
        .map(|e| e.source_handle.clone())
        .expect("a zone item is read");
    model
        .apply(&shader_graph::graph::Command::Connect {
            connection: shader_graph::graph::Connection {
                source: item.clone(),
                source_handle: handle,
                target: zin.clone(),
                target_handle: "from".to_owned(),
            },
        })
        .expect("links");
    let before = project_json_text(&model).expect("saves");
    let own = printed(&model);
    assert_eq!(changes(&model, &own), Vec::<Value>::new(), "{own}");
    applied(&mut model, &own);
    assert_eq!(project_json_text(&model).expect("saves"), before);
    // Moving the zone out of the block is a change, and the link goes.
    let moved = "let ai = vec4f(-1, -1, -1, 1)\nlet sv = vec4f(1, 1, 1, 0)\nlet un = uv()\nlet sb = image(\"photo\")\ncompute as cell {\n  @label(\"Item\") @format(rgba16float) state item2: vec4f\n  let tx = sample_texture(sb.texture, cell.uv).color * ai + sv\n  item2 = tx\n}\npasses 3 as i {\n  @label(\"Item\") @size(scale(1)) state item: texture = sb.texture\n  let oj = render {\n    out item \"Item\" = sample_texture(item2, un).color\n  }\n  item = oj\n}\nfrag_output(item)\n";
    applied(&mut model, moved);
    assert!(
        !model
            .project()
            .root()
            .edges()
            .iter()
            .any(|e| e.target_handle == "from"),
        "{}",
        printed(&model)
    );
}

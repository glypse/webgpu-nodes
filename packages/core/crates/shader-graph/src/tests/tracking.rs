//! Body tracking: a Body Tracking names what is tracked in which picture, the nodes that read its
//! points take its link, and the plan lists each tracker once with the models something reads.

use crate::codegen::{ResourceDecl, ShaderOptions, plan_uniforms_text, to_player_plan};
use crate::graph::PlaybackChange;
use crate::graph::ROOT_ID;
use crate::testing::TestGraph;
use crate::types::WgslType;
use frame_ir::tracking::{self, Set};
use player_plan::{Resource, Tracker};

/// A Webcam into a Body Tracking, with its node ids.
fn rig() -> (TestGraph, String, String) {
    let mut g = TestGraph::new();
    let cam = g.add("webcam");
    let bt = g.add("body_tracking");
    g.link((&cam, "texture"), (&bt, "texture"));
    (g, cam, bt)
}

/// A node of `node_type` reading `tracker`, with its point (a Body Point), set (a Body Points)
/// or expression, and drawn through `handle` into the output.
fn reader(
    g: &mut TestGraph,
    tracker: &str,
    node_type: &str,
    setting: (&str, &str),
    handle: &str,
) -> String {
    let node = g.add(node_type);
    let from = if g
        .model
        .node(tracker)
        .is_some_and(|n| n.node_type == "reroute")
    {
        "out"
    } else {
        "tracking"
    };
    g.link((tracker, from), (&node, "tracking"));
    g.model.set_setting(&node, setting.0, setting.1);
    // Everything read is added up into the output, so each stays in the plan.
    let sum = g
        .model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "add")
        .map(|n| n.id.clone());
    let sum = sum.unwrap_or_else(|| {
        let sum = g.add("add");
        let out = g.output();
        g.link((&sum, "result"), (&out, "color"));
        sum
    });
    g.link((&node, handle), (&sum, "operands"));
    node
}

fn point(g: &mut TestGraph, tracker: &str, value: &str, handle: &str) -> String {
    reader(g, tracker, "body_point", ("point", value), handle)
}

/// The trackers the player's plan of `g` lists.
fn trackers(g: &TestGraph) -> Vec<Tracker> {
    let plan = g.program().plan;
    to_player_plan(&plan).expect("lowers").0.trackers
}

fn live_names(g: &TestGraph) -> Vec<String> {
    let plan = g.program().plan;
    to_player_plan(&plan).expect("lowers").1.live
}

#[test]
fn a_body_point_reads_the_live_values_of_the_tracker_its_link_leads_to() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    point(&mut g, &bt, "body_leftshoulder", "position");
    let list = trackers(&g);
    assert_eq!(list.len(), 1);
    let id = &list[0].id;
    let names = live_names(&g);
    assert_eq!(
        names,
        [
            format!("track.{id}.0.body.leftshoulder.x"),
            format!("track.{id}.0.body.leftshoulder.y"),
        ]
    );
    assert_eq!(list[0].source, "camera:mirror:");
    assert_eq!(list[0].kind, player_plan::TrackerSource::Camera);
}

#[test]
fn only_the_models_that_are_on_and_read_are_listed() {
    let (mut g, _, bt) = rig();
    // Hands are on by default; nothing reads them, the body is off, and the face isn't read.
    g.model.set_setting(&bt, "face", "on");
    point(&mut g, &bt, "body_nose", "position");

    assert!(
        trackers(&g).is_empty(),
        "a body nothing may read is off, so no model runs"
    );
    g.model.set_setting(&bt, "body", "on");
    let list = trackers(&g);
    assert_eq!(list.len(), 1);
    assert!(list[0].body && !list[0].hands && !list[0].face, "{list:?}");
    let expression = reader(
        &mut g,
        &bt,
        "face_expression",
        ("expression", "jaw_open"),
        "amount",
    );
    let _ = expression;
    let list = trackers(&g);
    assert!(list[0].body && list[0].face && !list[0].hands, "{list:?}");
    point(&mut g, &bt, "righthand_indextip", "position");
    let list = trackers(&g);
    assert!(list[0].body && list[0].face && list[0].hands, "{list:?}");
}

#[test]
fn a_tracker_lists_the_sets_its_nodes_read_and_not_the_others_of_its_models() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "face", "on");
    reader(
        &mut g,
        &bt,
        "face_expression",
        ("expression", "jaw_open"),
        "amount",
    );
    // The face model is on for the expression, but no face point is read.
    let list = trackers(&g);
    assert_eq!(
        list[0].sets,
        vec![Set::Expression.index() as u32],
        "{list:?}"
    );
    point(&mut g, &bt, "face_nosetip", "position");
    let list = trackers(&g);
    assert_eq!(
        list[0].sets,
        vec![Set::Face.index() as u32, Set::Expression.index() as u32],
        "{list:?}"
    );
}

#[test]
fn a_body_tracking_that_nothing_reads_costs_nothing() {
    let (g, _, _) = rig();
    assert!(trackers(&g).is_empty());
    assert!(live_names(&g).is_empty());
}

#[test]
fn two_body_trackings_of_one_picture_and_settings_are_one_tracker() {
    let (mut g, cam, a) = rig();
    let b = g.add("body_tracking");
    g.link((&cam, "texture"), (&b, "texture"));
    point(&mut g, &a, "righthand_wrist", "position");
    point(&mut g, &b, "righthand_indextip", "position");
    let list = trackers(&g);
    assert_eq!(list.len(), 1, "{list:?}");
    let id = &list[0].id;
    let names = live_names(&g);
    assert!(
        names
            .iter()
            .all(|n| n.starts_with(&format!("track.{id}.0.righthand."))),
        "{names:?}"
    );
    // Another quality is another tracker, and so is another people count.
    g.model.set_setting(&b, "quality", "lite");
    assert_eq!(trackers(&g).len(), 2);
    g.model.set_setting(&b, "quality", "full");
    assert_eq!(trackers(&g).len(), 1);
    g.set(&b, "people", 3.0);
    let list = trackers(&g);
    assert_eq!(list.len(), 2);
    assert_eq!(list.iter().map(|t| t.people).max(), Some(3));
}

#[test]
fn a_tracker_keeps_its_settings_and_smoothing_is_no_part_of_its_name() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "quality", "heavy");
    g.model.set_setting(&bt, "delegate", "cpu");
    g.model.set_setting(&bt, "body", "on");
    g.set(&bt, "people", 2.0);
    point(&mut g, &bt, "body_nose", "position");
    let before = trackers(&g);
    assert_eq!(before[0].quality, player_plan::TrackerQuality::Heavy);
    assert!(!before[0].gpu);
    assert_eq!(before[0].people, 2);
    // Smoothing is a frame value the player reads each frame, not a number the plan holds.
    assert!(matches!(before[0].smoothing, player_plan::Arg::Frame(_)));
    let names = live_names(&g);
    g.set(&bt, "smoothing", 0.9);
    assert_eq!(trackers(&g), before, "editing the smoothing keeps the plan");
    assert_eq!(live_names(&g), names, "and the live names stay the same");
    g.set(&bt, "smoothing", 0.1);
    assert_eq!(trackers(&g), before);
}

#[test]
fn a_linked_smoothing_is_a_frame_value_the_frame_program_reads() {
    let reads_time = |plan: &crate::codegen::RenderPlan| {
        plan.frame.inputs().any(|input| {
            matches!(
                &input.from,
                crate::frame::InputFrom::Source {
                    source: crate::frame::FrameSource::Time
                }
            )
        })
    };
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    point(&mut g, &bt, "body_nose", "position");
    assert!(!reads_time(&g.program().plan));
    let time = g.add("time");
    g.link((&time, "seconds"), (&bt, "smoothing"));
    let linked = trackers(&g);
    assert!(
        reads_time(&g.program().plan),
        "a Time node linked in is read each frame"
    );
    assert!(matches!(linked[0].smoothing, player_plan::Arg::Frame(_)));
}

#[test]
fn a_picture_that_is_no_webcam_video_or_image_is_refused_by_the_tracker() {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let bt = g.add("body_tracking");
    g.link((&uv, "uv"), (&bt, "texture"));
    let sources = crate::passes::TextureSources::new(crate::codegen::CodegenGraph {
        project: g.model.project(),
        resolver: g.model.resolver(),
    });
    let at = crate::passes::TrackerRef {
        path: vec![],
        node: bt.clone(),
    };
    let reason = sources.tracker(&at).expect_err("a value is no picture");
    assert!(reason.contains("Webcam, a Video or an Image"), "{reason}");
    // Nothing linked says so too.
    let mut g = TestGraph::new();
    let bt = g.add("body_tracking");
    let sources = crate::passes::TextureSources::new(crate::codegen::CodegenGraph {
        project: g.model.project(),
        resolver: g.model.resolver(),
    });
    let at = crate::passes::TrackerRef {
        path: vec![],
        node: bt,
    };
    assert!(sources.tracker(&at).is_err());
}

#[test]
fn a_tracking_link_fits_only_a_tracking_input() {
    let (mut g, _, bt) = rig();
    let node = g.add("body_point");
    let connection =
        |target: &str, handle: &str| crate::graph::Connection::new(&bt, "tracking", target, handle);
    assert!(g.model.is_valid_connection(&connection(&node, "tracking")));
    let out = g.output();
    assert!(!g.model.is_valid_connection(&connection(&out, "color")));
    let add = g.add("add");
    assert!(!g.model.is_valid_connection(&connection(&add, "operands")));
    // Nothing else links into a tracking input.
    let uv = g.add("uv");
    let from = |source: &str, handle: &str| {
        crate::graph::Connection::new(source, handle, &node, "tracking")
    };
    assert!(!g.model.is_valid_connection(&from(&uv, "uv")));
    let cam = g.add("webcam");
    assert!(!g.model.is_valid_connection(&from(&cam, "texture")));
}

#[test]
fn a_body_points_buffer_is_one_resource_for_a_person_and_a_set() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "face", "on");
    let points = g.add("body_points");
    g.link((&bt, "tracking"), (&points, "tracking"));
    g.model.set_setting(&points, "set", "face");
    let count = g.add("body_points");
    let _ = count;
    let plan = g.program().plan;
    // Nothing reads the buffer yet.
    assert!(
        !plan
            .resources
            .iter()
            .any(|r| matches!(r, ResourceDecl::Tracked { .. }))
    );
    let source = crate::passes::BufferSource::tracked("abcd1234", 1, Set::Face);
    assert_eq!(source.element(), crate::types::BufferElement::Vec4f);
    assert_eq!(
        source.length(),
        &crate::passes::FrameArg::Literal(tracking::FACE_POINTS as f64)
    );
    assert_eq!(source.id(), "tracked:abcd1234:1:face");
}

#[test]
fn the_nodes_have_the_outputs_and_types_that_were_decided() {
    let node = |ty: &str| {
        crate::nodes::registered_nodes()
            .iter()
            .find(|d| d.type_id == ty)
            .unwrap_or_else(|| panic!("{ty}"))
            .clone()
    };
    let outputs = |ty: &str| -> Vec<(String, WgslType)> {
        node(ty)
            .outputs
            .iter()
            .map(|o| (o.id.clone(), o.ty))
            .collect()
    };
    assert_eq!(
        outputs("body_point"),
        [
            ("position".to_owned(), WgslType::Vec2f),
            ("depth".to_owned(), WgslType::F32),
            ("metres".to_owned(), WgslType::Vec3f),
            ("confidence".to_owned(), WgslType::F32),
            ("seen".to_owned(), WgslType::Bool),
        ]
    );
    assert_eq!(
        outputs("body_tracking"),
        [("tracking".to_owned(), WgslType::Tracking)]
    );
    assert_eq!(outputs("face_expression")[0].1, WgslType::F32);
    // The Body Point's menu is in groups and every value picks a point.
    let menu = node("body_point").settings[0].clone();
    assert_eq!(menu.options.len(), menu.groups.len());
    let groups: Vec<&str> = menu.groups.iter().fold(Vec::new(), |mut all, g| {
        if all.last() != Some(g) {
            all.push(g);
        }
        all
    });
    assert_eq!(groups, ["Right hand", "Left hand", "Body", "Face"]);
    // A new Body Point starts on the right hand's Index tip, a new Body Points on the right hand.
    let unset = crate::types::NodeData::default();
    assert_eq!(
        menu.value(&node("body_point").default_data),
        "righthand_indextip"
    );
    assert_eq!(node("body_points").settings[0].value(&unset), "righthand");
    // The Face Expression's menu leaves out neutral and starts on jaw open, in five groups.
    let expressions = node("face_expression").settings[0].clone();
    assert_eq!(expressions.options.len(), 51);
    assert!(
        expressions
            .options
            .iter()
            .all(|(value, _)| *value != "neutral")
    );
    assert_eq!(expressions.value(&unset), "jaw_open");
    let groups: Vec<&str> = expressions.groups.iter().fold(Vec::new(), |mut all, g| {
        if all.last() != Some(g) {
            all.push(g);
        }
        all
    });
    assert_eq!(groups, ["Jaw", "Mouth", "Eyes", "Brows", "Cheeks and nose"]);
}

#[test]
fn a_body_points_buffer_and_its_resource_reach_the_players_plan() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    let points = g.add("body_points");
    g.link((&bt, "tracking"), (&points, "tracking"));
    g.model.set_setting(&points, "set", "body");
    // A Read Buffer reads the points, so the plan holds them.
    let read = g.add("read-buffer");
    g.link((&points, "points"), (&read, "buffer"));
    let out = g.output();
    g.link((&read, "value"), (&out, "color"));
    let plan = g.program().plan;
    // Reading a buffer needs the compute tier, which WebGL 2 has none of.
    assert_eq!(
        crate::compatibility::tier_requirements(&plan),
        [crate::compatibility::Requirement::Compute]
    );
    // WebGL 2 and a component refuse it, naming the Body Points.
    let found = crate::compatibility::of_plan(&plan);
    for target in [
        crate::compatibility::Target::WebGl2,
        crate::compatibility::Target::Component,
    ] {
        assert!(
            found.iter().any(|i| i.target == target
                && i.requirement == crate::compatibility::Requirement::Compute
                && i.nodes.iter().any(|n| n.node == points)),
            "{target:?}: {found:?}"
        );
    }
    let (player, _) = to_player_plan(&plan).expect("lowers");
    let tracked: Vec<&Resource> = player
        .resources
        .iter()
        .filter(|r| matches!(r, Resource::Tracked { .. }))
        .collect();
    assert_eq!(tracked.len(), 1, "{:?}", player.resources);
    let Resource::Tracked {
        tracker,
        person,
        set,
        length,
        ..
    } = tracked[0]
    else {
        unreachable!()
    };
    assert_eq!((*person, *set, *length), (0, Set::Body.index() as u32, 33));
    assert_eq!(player.trackers.len(), 1);
    assert_eq!(*tracker, 0);
    assert!(player.trackers[0].body);
}

fn codes(g: &TestGraph, node: &str) -> Vec<String> {
    g.model
        .diagnostics(&[], None)
        .into_iter()
        .filter(|d| d.node_id.as_deref() == Some(node))
        .map(|d| d.code)
        .collect()
}

#[test]
fn the_node_says_what_is_wrong_with_the_picture_and_with_what_reads_it() {
    // A picture that is no Webcam, Video or Image: an error on the Body Tracking.
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let bt = g.add("body_tracking");
    g.link((&uv, "uv"), (&bt, "texture"));
    assert_eq!(codes(&g, &bt), ["tracking-source"]);
    let message = g
        .model
        .diagnostics(&[], None)
        .into_iter()
        .find(|d| d.code == "tracking-source")
        .map(|d| d.message)
        .unwrap_or_default();
    assert!(message.contains("Webcam, a Video or an Image"), "{message}");
    // Nothing at all linked says so too, and a Webcam makes it right.
    let (g, _, bt) = rig();
    assert!(codes(&g, &bt).is_empty());
    let mut g = TestGraph::new();
    let bt = g.add("body_tracking");
    assert_eq!(codes(&g, &bt), ["tracking-source"]);
}

#[test]
fn a_reader_with_no_tracker_a_model_that_is_off_or_a_person_who_isnt_looked_for_is_warned() {
    let mut g = TestGraph::new();
    let lone = g.add("body_point");
    assert_eq!(codes(&g, &lone), ["tracking-unlinked"]);
    let (mut g, _, bt) = rig();
    let body = point(&mut g, &bt, "body_nose", "position");
    // The body is off by default: the model the point needs.
    assert_eq!(codes(&g, &body), ["tracking-model-off"]);
    g.model.set_setting(&bt, "body", "on");
    assert!(codes(&g, &body).is_empty());
    g.set(&body, "person", 2.0);
    assert_eq!(codes(&g, &body), ["tracking-person"]);
    g.set(&bt, "people", 3.0);
    assert!(codes(&g, &body).is_empty());
    // A link into what is compiled in is ignored, and said so.
    let number = g.add("declare");
    g.link((&number, "value"), (&body, "person"));
    assert_eq!(codes(&g, &body), ["tracking-input-link"]);
}

#[test]
fn a_tracker_is_found_through_reroutes_and_groups_in_either_direction() {
    // The Body Tracking inside a group, its link out of the group's output and a reroute.
    let (mut g, cam, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    let route = g.add("reroute");
    g.link((&bt, "tracking"), (&route, "in"));
    let reader = point(&mut g, &route, "body_nose", "position");
    let before = live_names(&g);
    assert_eq!(before.len(), 2, "{before:?}");
    g.model.group_selection(&[cam, bt]).expect("groups");
    assert!(codes(&g, &reader).is_empty(), "{:?}", codes(&g, &reader));
    assert_eq!(
        live_names(&g),
        before,
        "the group changes nothing about what is read"
    );
    let list = trackers(&g);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].source, "camera:mirror:");

    // The Body Tracking outside, the reader inside a group that takes it as an input.
    let (mut g, cam, bt) = rig();
    let route = g.add("reroute");
    g.link((&bt, "tracking"), (&route, "in"));
    let reader = point(&mut g, &route, "body_nose", "position");
    g.model.set_setting(&bt, "body", "on");
    let before = live_names(&g);
    let group = g.model.group_selection(&[reader]).expect("groups");
    let _ = (cam, group);
    assert_eq!(
        live_names(&g),
        before,
        "grouping changes nothing about what is read"
    );
    assert_eq!(trackers(&g).len(), 1);
}

#[test]
fn the_library_search_finds_the_tracking_nodes_by_name_and_alias() {
    use crate::catalog::{add_menu_entries, search_entries};
    let menu = add_menu_entries(&crate::graph::GraphModel::default());
    let finds = |query: &str, key: &str| {
        search_entries(&menu, query, &|_| true)
            .iter()
            .any(|hit| hit.entry.key.split('~').next() == Some(&format!("node:{key}")))
    };
    for (query, key) in [
        ("body tracking", "body_tracking"),
        ("hand tracking", "body_tracking"),
        ("pose", "body_tracking"),
        ("body point", "body_point"),
        ("skeleton", "body_points"),
        ("face expression", "face_expression"),
        ("blendshape", "face_expression"),
    ] {
        assert!(
            finds(query, key),
            "\"{query}\" doesn't find {key}: {:?}",
            menu.iter()
                .filter(|e| e.label.contains("Body"))
                .map(|e| e.key.clone())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn the_nodes_menus_and_link_type_are_written_in_group_text() {
    use serde_json::json;
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    point(&mut g, &bt, "lefthand_indextip", "position");
    let query: crate::graph::queries::Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    let answer = g.model.query(&query).expect("answers");
    let text = answer["text"].as_str().expect("text");
    for part in [
        "body_tracking",
        "body_point",
        "lefthand_indextip",
        "body = on",
    ] {
        assert!(text.contains(part), "{part} is missing from\n{text}");
    }
}

#[test]
fn a_mirrored_webcam_and_a_plain_one_are_two_trackers_the_host_gives_their_own_pictures() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    point(&mut g, &bt, "body_nose", "position");
    let plain = g.add("webcam");
    g.model.set_setting(&plain, "mirror", "off");
    let other = g.add("body_tracking");
    g.link((&plain, "texture"), (&other, "texture"));
    g.model.set_setting(&other, "body", "on");
    point(&mut g, &other, "body_nose", "position");
    let list = trackers(&g);
    assert_eq!(list.len(), 2, "{list:?}");
    let sources: Vec<&str> = list.iter().map(|t| t.source.as_str()).collect();
    assert!(
        sources.contains(&"camera:mirror:") && sources.contains(&"camera:plain:"),
        "{sources:?}"
    );
    assert_ne!(list[0].id, list[1].id);
}

/// A Video of the test file `v1` (added once), with its node id.
fn video_node(g: &mut TestGraph) -> String {
    if g.model.asset("v1").is_none() {
        g.model.add_asset(super::assets::video());
    }
    let vid = g.add("video");
    g.model.set_node_asset(&vid, Some("v1"));
    vid
}

/// A Body Tracking with the body on, reading the texture of `picture`.
fn tracking_of(g: &mut TestGraph, picture: &str) -> String {
    let bt = g.add("body_tracking");
    g.link((picture, "texture"), (&bt, "texture"));
    g.model.set_setting(&bt, "body", "on");
    bt
}

/// The assets the player's plan of `g` lists.
fn plan_assets(g: &TestGraph) -> Vec<String> {
    let plan = g.program().plan;
    to_player_plan(&plan).expect("lowers").0.assets
}

#[test]
fn two_video_nodes_of_one_file_are_two_trackers_and_one_video_is_one() {
    let mut g = TestGraph::new();
    let (a, b) = (video_node(&mut g), video_node(&mut g));
    let (bt_a, bt_b) = (tracking_of(&mut g, &a), tracking_of(&mut g, &b));
    point(&mut g, &bt_a, "body_nose", "position");
    point(&mut g, &bt_b, "body_nose", "position");
    let list = trackers(&g);
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(list.iter().all(|t| t.source == "v1"), "{list:?}");
    assert!(list.iter().all(|t| t.video.is_some()), "{list:?}");
    assert_ne!(list[0].id, list[1].id);

    // The same Video read by a second Body Tracking with the same settings is the same picture.
    let mut g = TestGraph::new();
    let vid = video_node(&mut g);
    let (first, second) = (tracking_of(&mut g, &vid), tracking_of(&mut g, &vid));
    point(&mut g, &first, "body_nose", "position");
    point(&mut g, &second, "body_nose", "position");
    assert_eq!(trackers(&g).len(), 1, "{:?}", trackers(&g));
}

#[test]
fn a_video_tracker_has_its_playback_and_its_time_as_a_frame_value_when_linked() {
    let mut g = TestGraph::new();
    let vid = video_node(&mut g);
    let bt = tracking_of(&mut g, &vid);
    point(&mut g, &bt, "body_nose", "position");
    let before = trackers(&g);
    let video = before[0].video.expect("a video tracker");
    assert_eq!((video.playback.speed, video.time), (1.0, None));
    assert!(plan_assets(&g).contains(&"v1".to_owned()));

    // A speed edit reaches the plan the next time it is lowered.
    g.model.set_video_playback(
        &vid,
        PlaybackChange {
            speed: Some(2.0),
            ..Default::default()
        },
    );
    let after = trackers(&g);
    assert_eq!(after[0].video.expect("a video").playback.speed, 2.0);

    // A linked time is a frame value of the plan, which the frame program reads.
    let time = g.add("time");
    g.link((&time, "seconds"), (&vid, "time"));
    let linked = trackers(&g);
    let video = linked[0].video.expect("a video");
    assert!(matches!(video.time, Some(player_plan::Arg::Frame(_))));
    assert_eq!(video.playback.speed, 2.0);
}

/// The seconds of the video the tracker of `g` shows at each project time, lowered and loaded as
/// the editor loads a plan: with the root as a uniform scope, and the uniform values the plan has.
fn tracker_seconds_of(g: &mut TestGraph, times: &[f64]) -> Vec<f64> {
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: false,
    };
    let render = g.model.render_plan(&options).expect("a plan");
    let (plan, program) = to_player_plan(&render.plan).expect("lowers");
    let values: Vec<(String, Vec<f64>)> = plan_uniforms_text(&render.plan, &g.model.project)
        .into_iter()
        .map(|(name, value)| (name, value.values))
        .collect();
    let mut player = player_core::player::Player::load(plan, program).expect("the plan loads");
    player.set_uniforms(values);
    player.set_canvas(8, 8);
    player.set_media(
        0,
        player_core::player::MediaInfo {
            width: 4,
            height: 2,
            duration: 1.0,
        },
    );
    times
        .iter()
        .map(|&time| {
            player.tracker_seconds(player_core::player::FrameInputs {
                time,
                delta: 1.0 / 60.0,
                frame: 0.0,
            })[0]
                .seconds
        })
        .collect()
}

/// The player's tolerance: a video shows a little past its start (`video_time`).
fn assert_near(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 0.01, "{actual:?} != {expected:?}");
    }
}

#[test]
fn a_linked_time_through_arithmetic_gives_the_tracker_its_seconds() {
    let times = [0.4, 0.8];
    // Control: the project time straight into the Video's time.
    let mut direct = TestGraph::new();
    let vid = video_node(&mut direct);
    let bt = tracking_of(&mut direct, &vid);
    point(&mut direct, &bt, "body_nose", "position");
    let time = direct.add("time");
    direct.link((&time, "seconds"), (&vid, "time"));
    assert_near(&tracker_seconds_of(&mut direct, &times), &[0.4, 0.8]);

    // Time x 0.5 into the Video's time: the seconds are half the project time.
    let mut scaled = TestGraph::new();
    let vid = video_node(&mut scaled);
    let bt = tracking_of(&mut scaled, &vid);
    point(&mut scaled, &bt, "body_nose", "position");
    let time = scaled.add("time");
    let half = scaled.add("declare");
    scaled.force_type(&half, WgslType::F32);
    scaled.set(&half, "x", 0.5);
    let scale = scaled.add("mul");
    scaled.link((&time, "seconds"), (&scale, "operands"));
    scaled.link((&half, "value"), (&scale, "operands"));
    scaled.link((&scale, "result"), (&vid, "time"));
    assert_near(&tracker_seconds_of(&mut scaled, &times), &[0.2, 0.4]);
}

/// The export of `g`'s project: the element's text, and the export itself.
fn export_of(g: &TestGraph) -> Result<crate::export::Export, crate::export::ExportError> {
    use crate::export::{ExportMode, ExportOptions, Language, Renderer};
    g.model.export_project(&ExportOptions {
        tag: "tracked-shader".to_owned(),
        renderers: vec![Renderer::Webgpu],
        language: Language::Typescript,
        mode: ExportMode::Npm,
        framework: None,
        touch: None,
    })
}

fn element_of(export: &crate::export::Export) -> String {
    use crate::export::ExportContents;
    let file = export
        .files
        .iter()
        .find(|f| f.path == "tracked-shader.ts")
        .expect("the element is written");
    match &file.contents {
        ExportContents::Text { text } => text.clone(),
        ExportContents::Base64 { .. } => panic!("the element is text"),
    }
}

#[test]
fn a_camera_with_hands_carries_the_hands_model_and_no_points() {
    let (mut g, _, bt) = rig();
    point(&mut g, &bt, "righthand_indextip", "position");
    let export = export_of(&g).expect("exports");
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert_eq!(tracking.models, ["hands"]);
    assert!(tracking.points.is_empty());
    let element = element_of(&export);
    assert!(element.contains("static override readonly trackingUrls = {"));
    assert!(element.contains("worker: new URL(\"./tracking/worker.js\", import.meta.url).href"));
    assert!(element.contains("hands: new URL(\"./tracking/models/hand_landmarker.task\""));
    assert!(!element.contains("pointUrls"), "{element}");
}

#[test]
fn a_camera_with_a_heavy_body_and_a_face_names_each_model_once() {
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    g.model.set_setting(&bt, "quality", "heavy");
    g.model.set_setting(&bt, "face", "on");
    point(&mut g, &bt, "body_nose", "position");
    let expression = reader(
        &mut g,
        &bt,
        "face_expression",
        ("expression", "jaw_open"),
        "amount",
    );
    let _ = expression;
    let export = export_of(&g).expect("exports");
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert_eq!(tracking.models, ["body-heavy", "face"]);
    let element = element_of(&export);
    assert!(
        element.contains("body: { heavy: new URL(\"./tracking/models/pose_landmarker_heavy.task\"")
    );
    assert!(element.contains("face: new URL(\"./tracking/models/face_landmarker.task\""));
    assert!(!element.contains("hands:"), "hands are off: {element}");
}

#[test]
fn a_video_carries_its_points_file_and_no_model() {
    let mut g = TestGraph::new();
    let vid = video_node(&mut g);
    let bt = tracking_of(&mut g, &vid);
    point(&mut g, &bt, "body_nose", "position");
    let export = export_of(&g).expect("exports");
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert!(tracking.models.is_empty());
    assert_eq!(tracking.points.len(), 1);
    let points = &tracking.points[0];
    assert_eq!(
        (points.file.as_str(), points.source.as_str(), points.body),
        ("points/0.points", "v1", true)
    );
    assert_eq!(points.sets, ["body"]);
    let element = element_of(&export);
    assert!(element.contains("static override readonly pointUrls = {"));
    assert!(element.contains("new URL(\"./points/0.points\", import.meta.url).href"));
    assert!(!element.contains("trackingUrls"), "{element}");
}

#[test]
fn an_image_carries_its_points_file() {
    let mut g = TestGraph::new();
    g.model.add_asset(super::assets::image());
    let img = g.add("image");
    g.model.set_node_asset(&img, Some("a1"));
    let bt = tracking_of(&mut g, &img);
    point(&mut g, &bt, "body_nose", "position");
    let export = export_of(&g).expect("exports");
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert_eq!(tracking.points.len(), 1);
    assert_eq!(tracking.points[0].source, "a1");
    assert!(tracking.models.is_empty());
}

#[test]
fn two_videos_of_one_file_share_one_points_file() {
    let mut g = TestGraph::new();
    let (a, b) = (video_node(&mut g), video_node(&mut g));
    let (bt_a, bt_b) = (tracking_of(&mut g, &a), tracking_of(&mut g, &b));
    point(&mut g, &bt_a, "body_nose", "position");
    point(&mut g, &bt_b, "body_nose", "position");
    let export = export_of(&g).expect("exports");
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert_eq!(tracking.points.len(), 1, "{:?}", tracking.points);
    let element = element_of(&export);
    let entries = element.matches("./points/0.points").count();
    assert_eq!(entries, 2, "each tracker names the file: {element}");
}

#[test]
fn a_camera_and_a_video_carry_both() {
    let (mut g, _, bt) = rig();
    point(&mut g, &bt, "righthand_indextip", "position");
    let vid = video_node(&mut g);
    let video_bt = tracking_of(&mut g, &vid);
    point(&mut g, &video_bt, "body_nose", "position");
    let export = export_of(&g).expect("exports");
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert_eq!(tracking.models, ["hands"]);
    assert_eq!(tracking.points.len(), 1);
    let element = element_of(&export);
    assert!(element.contains("trackingUrls") && element.contains("pointUrls"));
}

#[test]
fn a_plan_without_a_tracker_carries_none() {
    let g = TestGraph::new();
    let export = export_of(&g).expect("exports");
    assert!(export.tracking.is_none());
    let element = element_of(&export);
    assert!(!element.contains("trackingUrls") && !element.contains("pointUrls"));
    assert!(
        export
            .files
            .iter()
            .all(|f| !f.path.starts_with("tracking/"))
    );
}

#[test]
fn body_points_are_refused_by_the_webgl2_and_component_targets_with_their_node() {
    use crate::compatibility::Target;
    use crate::export::ExportError;
    let (mut g, _, bt) = rig();
    g.model.set_setting(&bt, "body", "on");
    let points = g.add("body_points");
    g.link((&bt, "tracking"), (&points, "tracking"));
    g.model.set_setting(&points, "set", "body");
    let read = g.add("read-buffer");
    g.link((&points, "points"), (&read, "buffer"));
    let out = g.output();
    g.link((&read, "value"), (&out, "color"));
    // The export names the component's refusal; WebGL 2 is checked only when it is chosen.
    let Err(ExportError::Incompatible(found)) = export_of(&g) else {
        panic!("a Body Points export is refused");
    };
    let refused = |found: &[crate::compatibility::Incompatibility], target: Target| {
        found
            .iter()
            .any(|i| i.target == target && i.nodes.iter().any(|n| n.node == points))
    };
    assert!(refused(&found, Target::Component), "{found:?}");
    let all = crate::compatibility::of_plan(&g.program().plan);
    for target in [Target::WebGl2, Target::Component] {
        assert!(refused(&all, target), "{target:?}: {all:?}");
    }
}

/// A Video drawn into the output: its texture sampled at a uv, added up into the output as the
/// readers of a tracker are, so a point read after it stays in the plan.
fn drawn(g: &mut TestGraph, picture: &str) {
    let read = g.add("sample-texture");
    let uv = g.add("uv");
    let sum = g.add("add");
    let out = g.output();
    g.link((&uv, "uv"), (&read, "uv"));
    g.link((picture, "texture"), (&read, "texture"));
    g.link((&read, "color"), (&sum, "operands"));
    g.link((&sum, "result"), (&out, "color"));
}

#[test]
fn a_video_only_trackers_read_is_no_asset_of_the_export() {
    let mut g = TestGraph::new();
    let vid = video_node(&mut g);
    let bt = tracking_of(&mut g, &vid);
    point(&mut g, &bt, "body_nose", "position");
    let export = export_of(&g).expect("exports");
    assert!(export.assets.is_empty(), "{:?}", export.assets);
    let tracking = export.tracking.clone().expect("a tracker is carried");
    assert_eq!(tracking.points.len(), 1);
    assert_eq!(tracking.points[0].source, "v1");
}

#[test]
fn a_video_some_pass_draws_is_an_asset_of_the_export_as_well_as_tracked() {
    let mut g = TestGraph::new();
    let vid = video_node(&mut g);
    drawn(&mut g, &vid);
    let bt = tracking_of(&mut g, &vid);
    point(&mut g, &bt, "body_nose", "position");
    let export = export_of(&g).expect("exports");
    assert_eq!(
        export
            .assets
            .iter()
            .map(|a| a.id.as_str())
            .collect::<Vec<_>>(),
        ["v1"]
    );
    assert_eq!(
        export.tracking.expect("a tracker is carried").points.len(),
        1
    );
}

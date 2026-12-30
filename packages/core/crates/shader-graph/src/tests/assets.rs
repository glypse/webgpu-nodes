use crate::assets::{
    Asset, AssetFile, AssetKind, BundleKind, ImportFile, NoVideos, RECORDING_MIME, VideoEnd,
    VideoFile, asset_file, describe_asset, pack_bundle, unpack_bundle, verified_files,
};
use crate::graph::{GraphModel, GraphProject, PlaybackChange};
use crate::testing::TestGraph;

pub(super) fn image() -> Asset {
    Asset::Image(AssetFile {
        id: "a1".into(),
        name: "Photo".into(),
        file: asset_file(AssetKind::Image, "a1", "Photo.JPG"),
        mime: "image/jpeg".into(),
        bytes: 3,
        hash: "a".repeat(64),
        width: 4,
        height: 2,
    })
}

pub(super) fn video() -> Asset {
    Asset::Video(VideoFile {
        file: AssetFile {
            id: "v1".into(),
            name: "Clip".into(),
            file: asset_file(AssetKind::Video, "v1", "clip.mp4"),
            mime: "video/mp4".into(),
            bytes: 3,
            hash: "b".repeat(64),
            width: 4,
            height: 2,
        },
        duration: 1.0,
        frame_rate: 30.0,
    })
}

#[test]
fn assets_round_trip_through_a_saved_project() {
    let mut model = GraphModel::default();
    assert!(model.add_asset(image()));
    let loaded = GraphProject::from_json(&model.project().to_json()).expect("loads");
    assert_eq!(loaded.assets, [image()]);
    assert!(!GraphModel::new(loaded).has_unsaved_changes());
}

#[test]
fn an_asset_is_added_once_and_only_if_it_is_what_an_import_makes() {
    let mut model = GraphModel::default();
    assert!(model.add_asset(image()));
    assert!(!model.add_asset(image()), "its id is taken");
    let mut bad = image();
    bad.file_info_mut().file = "project.json".into();
    bad.file_info_mut().id = "other".into();
    assert!(!model.add_asset(bad));
    assert_eq!(model.assets().len(), 1);
    assert_eq!(
        model.asset_by_hash(&"a".repeat(64)).map(Asset::id),
        Some("a1")
    );
}

#[test]
fn adding_renaming_and_removing_assets_undo() {
    let mut model = GraphModel::default();
    model.add_asset(image());
    model.rename_asset("a1", "  Holiday ");
    assert_eq!(model.asset("a1").map(Asset::name), Some("Holiday"));
    model.rename_asset("a1", "   ");
    assert_eq!(model.asset("a1").map(Asset::name), Some("Holiday"));
    model.remove_asset("a1");
    assert!(model.assets().is_empty());

    model.undo();
    assert_eq!(model.asset("a1").map(Asset::name), Some("Holiday"));
    model.undo();
    assert_eq!(model.asset("a1").map(Asset::name), Some("Photo"));
    model.undo();
    assert!(model.assets().is_empty());
    assert!(!model.has_unsaved_changes());
}

#[test]
fn nodes_read_assets_of_their_own_kind() {
    let mut g = TestGraph::new();
    g.model.add_asset(image());
    g.model.add_asset(video());
    let (img, vid) = (g.add("image"), g.add("video"));
    g.model.set_node_asset(&img, Some("v1"));
    assert_eq!(
        g.model.node(&img).and_then(|n| n.data.asset.clone()),
        None,
        "a video isn't an image"
    );
    g.model.set_node_asset(&img, Some("a1"));
    g.model.set_node_asset(&vid, Some("v1"));
    assert_eq!(g.model.asset_usages().get("a1"), Some(&1));
    assert_eq!(g.model.asset_usages().get("v1"), Some(&1));
    assert!(!g.model.missing_asset(&img, |_| true));
    assert!(g.model.missing_asset(&img, |_| false));
    g.model.set_node_asset(&img, None);
    assert_eq!(g.model.asset_usages().get("a1"), None);
}

#[test]
fn a_video_plays_as_its_node_says() {
    let mut g = TestGraph::new();
    let vid = g.add("video");
    g.model.set_video_playback(
        &vid,
        PlaybackChange {
            speed: Some(2.0),
            ..Default::default()
        },
    );
    g.model.set_video_playback(
        &vid,
        PlaybackChange {
            end: Some(VideoEnd::Hold),
            ..Default::default()
        },
    );
    let playback = g
        .model
        .node(&vid)
        .and_then(|n| n.data.playback)
        .expect("set");
    assert_eq!(
        (playback.start, playback.speed, playback.end),
        (0.0, 2.0, VideoEnd::Hold)
    );
}

#[test]
fn an_image_node_generates_its_size_and_a_missing_asset_reads_nothing() {
    let mut g = TestGraph::new();
    g.model.add_asset(image());
    let img = g.add("image");
    let out = g.output();
    g.link((&img, "size"), (&out, "color"));
    g.model.set_node_asset(&img, Some("a1"));
    let plan = g.wgsl();
    assert!(plan.contains("textureDimensions"), "{plan}");
    let plan = g.program().plan;
    assert!(plan.resources.iter().any(|r| r.id() == "media:a1"));
    g.model.remove_asset("a1");
    let plan = g.program().plan;
    assert!(!plan.resources.iter().any(|r| r.id() == "media:a1"));
}

/// The media a plan reads, as `(resource id, asset name)`, in the order the plan lists them.
fn media_of(g: &TestGraph) -> Vec<(String, String)> {
    g.program()
        .plan
        .resources
        .iter()
        .filter_map(|r| match r {
            crate::codegen::ResourceDecl::Media { id, asset, .. } => {
                Some((id.clone(), asset.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_webcam_reads_a_camera_named_by_its_device_and_mirroring_and_generates_its_size() {
    let mut g = TestGraph::new();
    let cam = g.add("webcam");
    let out = g.output();
    g.link((&cam, "size"), (&out, "color"));
    assert!(g.wgsl().contains("textureDimensions"));
    assert_eq!(
        media_of(&g),
        [(
            "media:camera:mirror:".to_owned(),
            "camera:mirror:".to_owned()
        )],
        "mirrored, on the default camera, until the node says otherwise"
    );
    g.model.set_setting(&cam, "mirror", "off");
    g.model.set_setting(&cam, "device", "a1b2");
    assert_eq!(
        media_of(&g),
        [(
            "media:camera:plain:a1b2".to_owned(),
            "camera:plain:a1b2".to_owned()
        )]
    );
    assert_eq!(
        frame_ir::live::camera_of("camera:plain:a1b2"),
        Some(("a1b2", false))
    );
}

#[test]
fn webcams_of_one_camera_share_a_texture_and_another_device_has_its_own() {
    let mut g = TestGraph::new();
    let (a, b, c) = (g.add("webcam"), g.add("webcam"), g.add("webcam"));
    let sum = g.add("add");
    let out = g.output();
    g.link((&a, "size"), (&sum, "operands"));
    g.link((&b, "size"), (&sum, "operands"));
    g.link((&c, "size"), (&sum, "operands"));
    g.link((&sum, "result"), (&out, "color"));
    g.model.set_setting(&c, "device", "other");
    let mut media = media_of(&g);
    media.sort();
    assert_eq!(media.len(), 2, "{media:?}");
    assert_eq!(media[0].1, "camera:mirror:");
    assert_eq!(media[1].1, "camera:mirror:other");
}

/// A recording of a cursor over a second, as a file, and its asset.
fn recording() -> (Vec<u8>, Asset) {
    let recording = frame_ir::recording::Recording::new(
        vec!["cursor.x".to_owned()],
        vec![0.0, 0.5, 1.0],
        vec![vec![0.1, 0.5, 0.9]],
    )
    .expect("a recording");
    let bytes = recording.to_bytes();
    let file = ImportFile {
        name: "Take 1.wgrec",
        mime: RECORDING_MIME,
        bytes: &bytes,
    };
    let asset = describe_asset("r1", file, &NoVideos).expect("describes");
    (bytes, asset)
}

#[test]
fn a_recording_is_an_asset_that_is_saved_bundled_and_undone_but_no_node_reads() {
    let (bytes, asset) = recording();
    assert_eq!(asset.kind(), AssetKind::Recording);
    let mut g = TestGraph::new();
    assert!(g.model.add_asset(asset.clone()));
    assert!(g.model.add_asset(image()));

    // No Image, Video or Audio In node takes it, and dropping it adds nothing.
    for node_type in ["image", "video", "audio-in"] {
        let id = g.add(node_type);
        g.model.set_node_asset(&id, Some("r1"));
        assert_eq!(g.model.node(&id).and_then(|n| n.data.asset.clone()), None);
    }
    assert_eq!(g.model.add_asset_node("r1", Default::default()), None);
    assert!(
        g.model
            .drop_assets(&["r1".to_owned()], Default::default(), None)
            .is_empty()
    );

    // Saved and loaded as it is; bundled beside the project's JSON with its bytes checked.
    let json = g.model.project().to_json();
    let loaded = GraphProject::from_json(&json).expect("loads");
    assert_eq!(loaded.assets, [asset.clone(), image()]);
    let bundle = pack_bundle(
        BundleKind::Project,
        &json,
        [(asset.file(), bytes.as_slice())],
    )
    .expect("packs");
    let unpacked = unpack_bundle(&bundle, BundleKind::Project).expect("unpacks");
    let verified = verified_files(unpacked, &loaded.assets);
    assert_eq!(verified.files.get("r1"), Some(&bytes));
    assert!(verified.altered.is_empty());

    // Renamed, removed and brought back by undo like the others.
    g.model.rename_asset("r1", "Dance");
    g.model.remove_asset("r1");
    assert!(g.model.asset("r1").is_none());
    g.model.undo();
    assert_eq!(g.model.asset("r1").map(Asset::name), Some("Dance"));
}

#[test]
fn a_recording_asset_is_only_valid_with_a_recordings_own_media_type_folder_and_no_picture() {
    let (_, asset) = recording();
    assert!(asset.is_valid());
    let broken = |f: &dyn Fn(&mut Asset)| {
        let mut asset = asset.clone();
        f(&mut asset);
        asset.is_valid()
    };
    assert!(!broken(&|a| a.file_info_mut().mime = "audio/wav".into()));
    assert!(!broken(&|a| a.file_info_mut().width = 4));
    assert!(!broken(
        &|a| a.file_info_mut().file = "assets/audio/r1.wgrec".into()
    ));
    assert!(!broken(&|a| {
        if let Asset::Recording(r) = a {
            r.frames = 0;
        }
    }));
    assert!(!broken(&|a| {
        if let Asset::Recording(r) = a {
            r.duration = f64::NAN;
        }
    }));
}

#[test]
fn an_asset_nothing_reads_leaves_the_shader_hash_and_the_plan_as_they_were() {
    use std::rc::Rc;

    use crate::codegen::ShaderOptions;

    let mut g = TestGraph::new();
    assert!(g.model.add_asset(image()));
    let reader = g.add("image");
    g.model.set_node_asset(&reader, Some("a1"));
    let options = ShaderOptions::default();
    let hash = g.model.plan_shader_hash(&options).expect("hashes");
    let plan = g.model.render_plan(&options).expect("plans");
    let unchanged = |g: &TestGraph, step: &str| {
        assert_eq!(
            g.model.plan_shader_hash(&options).expect("hashes"),
            hash,
            "{step}"
        );
        assert!(
            Rc::ptr_eq(&plan, &g.model.render_plan(&options).expect("plans")),
            "{step}: the plan was made again"
        );
    };

    let (_, take) = recording();
    assert!(g.model.add_asset(take));
    unchanged(&g, "adding a recording");
    assert!(g.model.add_asset(video()));
    unchanged(&g, "adding a video");
    g.model.rename_asset("r1", "Take 2");
    g.model.rename_asset("v1", "Other");
    unchanged(&g, "renaming");
    g.model.remove_asset("r1");
    g.model.remove_asset("v1");
    unchanged(&g, "removing");

    // What a node reads still counts.
    g.model.rename_asset("a1", "Renamed");
    assert_ne!(g.model.plan_shader_hash(&options).expect("hashes"), hash);
}

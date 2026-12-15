//! Audio assets and the block tier over them, against the fixtures in
//! `fixtures/audio` (written by the `audio_fixtures` example) and answers
//! worked out from how each signal was made.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use frame_ir::block::{Spacing, band_ranges};

use crate::assets::{
    Asset, DecodedAudio, ImportError, ImportFile, NoVideos, decode_wav, describe_asset,
};
use crate::frame::{BlockTrack, analyse, analyse_project, audio_samples, lower_block_tier};
use crate::graph::{Connection, GraphEdge, GraphNode, GraphProject, Point};
use crate::nodes::block::{
    ARRAY_TO_TEXTURE, AUDIO_IN, BANDS, BLOCK_LENGTH, BLOCK_RATE, BLOCK_TO_FRAME, LEVEL, ONSET,
    SPECTRUM,
};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures/audio")
        .join(name)
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name)).unwrap_or_else(|e| {
        panic!("{name}: {e}; run `cargo run -p shader-graph --example audio_fixtures`")
    })
}

fn decoded(name: &str) -> DecodedAudio {
    decode_wav(&fixture(name)).expect("the fixture decodes")
}

fn node(id: &str, node_type: &str) -> GraphNode {
    GraphNode::new(id, node_type, Point::default())
}

/// A project with one Audio In, `"a"`, reading the asset `"a1"`, plus `nodes`
/// and the links `(source, source handle, target, target handle)`.
fn project(
    name: &str,
    bytes: &[u8],
    nodes: Vec<GraphNode>,
    links: Vec<(&str, &str, &str, &str)>,
) -> GraphProject {
    let mut audio = node("a", AUDIO_IN);
    audio.data.asset = Some("a1".to_owned());
    project_with(name, bytes, audio, nodes, links)
}

fn project_with(
    name: &str,
    bytes: &[u8],
    audio: GraphNode,
    nodes: Vec<GraphNode>,
    links: Vec<(&str, &str, &str, &str)>,
) -> GraphProject {
    let mut project = GraphProject::from_definitions(Default::default());
    let file = ImportFile {
        name,
        mime: "audio/wav",
        bytes,
    };
    project
        .assets
        .push(describe_asset("a1", file, &NoVideos).expect("describes"));
    let mut all = vec![audio];
    all.extend(nodes);
    project.root_mut().add_nodes(all);
    let edges: Vec<GraphEdge> = links
        .into_iter()
        .enumerate()
        .map(|(i, (s, sh, t, th))| Connection::new(s, sh, t, th).into_edge(format!("e{i}")))
        .collect();
    project.root_mut().add_edges(edges);
    project
}

/// Analyses the fixture `name` through `project`'s block tier, keeping `taps`.
fn analysis(name: &str, project: &GraphProject, taps: &[(&str, &str)]) -> BlockTrack {
    let tier = lower_block_tier(project).expect("lowers");
    let assets = BTreeMap::from([("a1".to_owned(), decoded(name))]);
    let samples = audio_samples(&tier, &assets).expect("the audio is there");
    analyse(&tier, &samples, taps).expect("analyses")
}

fn with_setting(mut node: GraphNode, key: &str, value: &str) -> GraphNode {
    node.data.settings.insert(key.to_owned(), value.to_owned());
    node
}

#[test]
fn the_fixtures_decode_to_the_block_rate_with_their_length() {
    for name in [
        "sine-1000hz-44100.wav",
        "noise-44100.wav",
        "two-tones-48000.wav",
        "clicks-48000.wav",
    ] {
        let frames = decoded(name).samples(None).expect("a mix").len();
        assert!(
            (11_900..=12_100).contains(&frames),
            "{name}: {frames} frames"
        );
    }
}

#[test]
fn a_sines_level_is_its_amplitude_over_root_two() {
    let p = project(
        "sine-1000hz-44100.wav",
        &fixture("sine-1000hz-44100.wav"),
        vec![node("l", LEVEL)],
        vec![("a", "samples", "l", "samples")],
    );
    let track = analysis("sine-1000hz-44100.wav", &p, &[("l", "rms"), ("l", "peak")]);
    let blocks = track.blocks();
    let rms: f64 = (10..blocks)
        .map(|b| f64::from(track.block(b, 0).expect("a block")[0]))
        .sum::<f64>()
        / (blocks - 10) as f64;
    assert!((rms - 0.5 / 2f64.sqrt()).abs() < 0.01, "rms {rms}");
    let peak = (0..blocks)
        .map(|b| f64::from(track.block(b, 1).expect("a block")[0]))
        .fold(0.0, f64::max);
    assert!((peak - 0.5).abs() < 0.01, "peak {peak}");
}

#[test]
fn a_sines_spectrum_peaks_at_its_bin_with_its_amplitude() {
    // A 1024 window has bins 46.875 Hz apart: 1000 Hz lies between bins 21 and 22, nearer 21.
    let p = project(
        "sine-1000hz-44100.wav",
        &fixture("sine-1000hz-44100.wav"),
        vec![with_setting(node("s", SPECTRUM), "window", "1024")],
        vec![("a", "samples", "s", "samples")],
    );
    let track = analysis("sine-1000hz-44100.wav", &p, &[("s", "spectrum")]);
    let bins = track.at(0.2, 0).expect("a block");
    assert_eq!(bins.len(), 512);
    let peak = bins
        .iter()
        .enumerate()
        .fold(
            (0, f32::MIN),
            |best, (k, &m)| if m > best.1 { (k, m) } else { best },
        )
        .0;
    assert_eq!(peak, 21);
    // Hann's scalloping loss at a third of a bin off-centre takes about 15% off the amplitude.
    assert!((0.38..=0.5).contains(&bins[21]), "{}", bins[21]);
}

#[test]
fn two_tones_peak_in_their_two_bins_at_their_amplitudes() {
    // 1875 Hz is bin 40 and 6000 Hz is bin 128 of a 1024 window at 48 kHz: both exact.
    let p = project(
        "two-tones-48000.wav",
        &fixture("two-tones-48000.wav"),
        vec![with_setting(node("s", SPECTRUM), "window", "1024")],
        vec![("a", "samples", "s", "samples")],
    );
    let track = analysis("two-tones-48000.wav", &p, &[("s", "spectrum")]);
    let bins = track.at(0.2, 0).expect("a block");
    let peaks: Vec<usize> = (1..bins.len() - 1)
        .filter(|&k| bins[k] > 0.05 && bins[k] > bins[k - 1] && bins[k] >= bins[k + 1])
        .collect();
    assert_eq!(peaks, vec![40, 128]);
    assert!((bins[40] - 0.5).abs() < 0.01, "{}", bins[40]);
    assert!((bins[128] - 0.25).abs() < 0.01, "{}", bins[128]);
}

#[test]
fn noise_has_flat_bands_where_bands_hold_enough_bins() {
    // White noise has the same expected power in every bin, so a band's level
    // only depends on how many bins it holds: those with 16 or more agree.
    let count = 8;
    let ranges = band_ranges(count, Spacing::Log, 1024, 48_000.0);
    let p = project(
        "noise-44100.wav",
        &fixture("noise-44100.wav"),
        vec![
            with_setting(node("s", SPECTRUM), "window", "1024"),
            with_setting(
                with_setting(node("b", BANDS), "count", "8"),
                "spacing",
                "log",
            ),
        ],
        vec![
            ("a", "samples", "s", "samples"),
            ("s", "spectrum", "b", "spectrum"),
        ],
    );
    let track = analysis("noise-44100.wav", &p, &[("b", "bands")]);
    let blocks = track.blocks();
    let means: Vec<f64> = (0..count)
        .map(|band| {
            (10..blocks)
                .map(|b| f64::from(track.block(b, 0).expect("a block")[band]))
                .sum::<f64>()
                / (blocks - 10) as f64
        })
        .collect();
    let overall = means.iter().sum::<f64>() / count as f64;
    let mut checked = 0;
    for (band, (first, end)) in ranges.iter().enumerate() {
        if end - first < 16 {
            continue;
        }
        checked += 1;
        let db = 20.0 * (means[band] / overall).log10();
        assert!(db.abs() < 1.0, "band {band} is {db:.2} dB from the mean");
    }
    assert!(checked >= 4, "{checked} bands hold 16 bins");
}

#[test]
fn clicks_are_onsets_in_the_blocks_they_are_in() {
    // The clicks start 37 samples into blocks 18 and 46.
    let p = project(
        "clicks-48000.wav",
        &fixture("clicks-48000.wav"),
        vec![
            with_setting(node("s", SPECTRUM), "window", "1024"),
            node("o", ONSET),
        ],
        vec![
            ("a", "samples", "s", "samples"),
            ("s", "spectrum", "o", "spectrum"),
        ],
    );
    let track = analysis("clicks-48000.wav", &p, &[("o", "trigger")]);
    let fired: Vec<usize> = (0..track.blocks())
        .filter(|&b| track.block(b, 0).expect("a block")[0] >= 0.5)
        .collect();
    assert_eq!(fired, vec![18, 46]);
}

#[test]
fn audio_in_takes_the_mix_or_the_channel_it_names() {
    let bytes = stereo_wav();
    let mut audio = node("a", AUDIO_IN);
    audio.data.asset = Some("a1".to_owned());
    let mix = project_with("stereo.wav", &bytes, audio.clone(), vec![], vec![]);
    let tier = lower_block_tier(&mix).expect("lowers");
    assert_eq!(tier.audio_inputs[0].channel, None);

    let second = project_with(
        "stereo.wav",
        &bytes,
        with_setting(audio, "channel", "2"),
        vec![],
        vec![],
    );
    let tier = lower_block_tier(&second).expect("lowers");
    assert_eq!(tier.audio_inputs[0].channel, Some(1));
}

/// A 480-frame stereo WAV at 48 kHz: left at 0.5, right at -0.25.
fn stereo_wav() -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut bytes = Vec::new();
    {
        let mut writer = hound::WavWriter::new(Cursor::new(&mut bytes), spec).expect("a writer");
        for _ in 0..480 {
            writer.write_sample((0.5 * 32767.0) as i16).expect("left");
            writer
                .write_sample((-0.25 * 32768.0) as i16)
                .expect("right");
        }
        writer.finalize().expect("finish");
    }
    bytes
}

#[test]
fn channels_decode_separately_and_the_mix_averages_them() {
    let audio = decode_wav(&stereo_wav()).expect("decodes");
    assert_eq!(audio.channel_count(), 2);
    let left = audio.samples(Some(0)).expect("left");
    assert!(left.iter().all(|&x| (x - 0.5).abs() < 1e-4));
    let right = audio.samples(Some(1)).expect("right");
    assert!(right.iter().all(|&x| (x + 0.25).abs() < 1e-4));
    let mix = audio.samples(None).expect("the mix");
    assert!(mix.iter().all(|&x| (x - 0.125).abs() < 1e-4));
    assert_eq!(audio.samples(Some(2)), None);
}

#[test]
fn an_audio_file_is_described_by_its_channels_and_length() {
    let bytes = stereo_wav();
    let file = ImportFile {
        name: "stereo.wav",
        mime: "audio/wav",
        bytes: &bytes,
    };
    let Ok(Asset::Audio(audio)) = describe_asset("s1", file, &NoVideos) else {
        panic!("a WAV is an audio asset");
    };
    assert_eq!(audio.channels, 2);
    assert!((audio.duration - 0.01).abs() < 1e-9);
    assert!(Asset::Audio(audio.clone()).is_valid());
    assert_eq!(audio.file.file, "assets/audio/s1.wav");

    let compressed = ImportFile {
        name: "song.mp3",
        mime: "audio/mpeg",
        bytes: b"ID3\x04\x00",
    };
    assert!(matches!(
        describe_asset("s2", compressed, &NoVideos),
        Err(ImportError::UnreadableAudio(_))
    ));
}

/// Per-block values of the fixtures' features, written and compared as JSON
/// under `tests/audio_features`. `UPDATE_AUDIO_FEATURES=1` writes them.
#[test]
fn recorded_features_match_their_snapshots() {
    let level = node("l", LEVEL);
    let p = project(
        "sine-1000hz-44100.wav",
        &fixture("sine-1000hz-44100.wav"),
        vec![level],
        vec![("a", "samples", "l", "samples")],
    );
    let track = analysis("sine-1000hz-44100.wav", &p, &[("l", "rms")]);
    let sine: Vec<f64> = (0..track.blocks())
        .map(|b| (f64::from(track.block(b, 0).expect("a block")[0]) * 1e4).round() / 1e4)
        .collect();

    let p = project(
        "clicks-48000.wav",
        &fixture("clicks-48000.wav"),
        vec![
            with_setting(node("s", SPECTRUM), "window", "1024"),
            node("o", ONSET),
        ],
        vec![
            ("a", "samples", "s", "samples"),
            ("s", "spectrum", "o", "spectrum"),
        ],
    );
    let track = analysis("clicks-48000.wav", &p, &[("o", "trigger")]);
    let clicks: Vec<u8> = (0..track.blocks())
        .map(|b| u8::from(track.block(b, 0).expect("a block")[0] >= 0.5))
        .collect();

    let snapshots = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/audio_features");
    for (name, value) in [
        (
            "sine-level.json",
            serde_json::to_string_pretty(&sine).expect("json"),
        ),
        (
            "clicks-onset.json",
            serde_json::to_string_pretty(&clicks).expect("json"),
        ),
    ] {
        let path = snapshots.join(name);
        if std::env::var_os("UPDATE_AUDIO_FEATURES").is_some() {
            std::fs::create_dir_all(&snapshots).expect("the folder");
            std::fs::write(&path, format!("{value}\n")).expect("the snapshot");
            continue;
        }
        let recorded = std::fs::read_to_string(&path).unwrap_or_else(|_| {
            panic!("{name} has no snapshot: regenerate with UPDATE_AUDIO_FEATURES=1")
        });
        // Compared as values: the formatter reflows the files, and optimised builds
        // can differ in the last place of a level.
        let recorded: serde_json::Value =
            serde_json::from_str(&recorded).expect("a snapshot is JSON");
        let expected: serde_json::Value = serde_json::from_str(&value).expect("a snapshot is JSON");
        let close = |a: &serde_json::Value, b: &serde_json::Value| match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 2e-4,
            _ => a == b,
        };
        let same = recorded
            .as_array()
            .zip(expected.as_array())
            .is_some_and(|(r, e)| r.len() == e.len() && r.iter().zip(e).all(|(a, b)| close(a, b)));
        assert!(same, "{name} differs from its snapshot");
    }
}

/// The block containing the sample `seconds` ends by: the last block a frame at that time has.
fn last_ended(seconds: f64) -> usize {
    (seconds * 48_000.0 / 128.0).floor() as usize - 1
}

#[test]
fn a_block_to_frame_holds_the_last_block_or_the_peak_since_the_last_frame() {
    let bytes = fixture("sine-1000hz-44100.wav");
    let mut to_frame = node("b", BLOCK_TO_FRAME);
    to_frame = with_setting(to_frame, "reduce", "latest");
    let mut peak = node("p", BLOCK_TO_FRAME);
    peak = with_setting(peak, "reduce", "peak");
    let p = project(
        "sine-1000hz-44100.wav",
        &bytes,
        vec![node("l", LEVEL), to_frame, peak],
        vec![
            ("a", "samples", "l", "samples"),
            ("l", "rms", "b", "value"),
            ("l", "peak", "p", "value"),
        ],
    );
    let track = analysis("sine-1000hz-44100.wav", &p, &[("l", "rms"), ("l", "peak")]);

    let rms = |b: usize| f64::from(track.block(b, 0).expect("a block")[0]);
    let at = 0.2;
    let latest = track.hold("b", at, 1.0 / 60.0).expect("a block to frame");
    let block = last_ended(at);
    assert!(
        (latest - rms(block)).abs() < 1e-6,
        "latest {latest} vs block {block}"
    );

    // A frame of 0.1 s after 0.2 s has the blocks that ended in between: the level's peak over them.
    let peak_value = track.hold("p", 0.2, 0.1).expect("a peak");
    let expected = (last_ended(0.1) + 1..=last_ended(0.2))
        .map(|b| f64::from(track.block(b, 1).expect("a block")[0]))
        .fold(0.0, f64::max);
    assert!(
        (peak_value - expected).abs() < 1e-6,
        "peak {peak_value} vs {expected}"
    );

    assert_eq!(track.hold("b", 0.0, 1.0 / 60.0), Some(0.0));
    assert_eq!(track.hold("missing", at, 0.1), None);
}

#[test]
fn an_array_to_texture_reads_the_spectrum_of_the_last_block_that_ended() {
    let bytes = fixture("two-tones-48000.wav");
    let texture = node("t", ARRAY_TO_TEXTURE);
    let p = project_with(
        "two-tones-48000.wav",
        &bytes,
        {
            let mut audio = node("a", AUDIO_IN);
            audio.data.asset = Some("a1".to_owned());
            audio
        },
        vec![with_setting(node("s", SPECTRUM), "window", "512"), texture],
        vec![
            ("a", "samples", "s", "samples"),
            ("s", "spectrum", "t", "array"),
        ],
    );
    let assets = BTreeMap::from([("a1".to_owned(), decoded("two-tones-48000.wav"))]);
    let track = analyse_project(&p, &assets).expect("analyses");
    let bins = track.array_at("s", "spectrum", 0.2).expect("tapped");
    assert_eq!(bins.len(), 256);
    assert_eq!(
        bins,
        track
            .block(last_ended(0.2), track.tap_of("s", "spectrum").unwrap())
            .unwrap()
    );
    assert_eq!(
        track.array_at("s", "spectrum", 0.0).expect("tapped"),
        vec![0.0; 256]
    );
    assert!(track.array_at("s", "other", 0.2).is_none());
}

/// The fixture project of the GPU fixture `audio-level-spectrum`, analysed as the browser analyses it.
fn audio_level_spectrum() -> (GraphProject, BlockTrack) {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/gpu/audio-level-spectrum");
    let text = std::fs::read_to_string(root.join("project.json")).expect("the fixture is there");
    let project = GraphProject::from_json(&text).expect("the fixture loads");
    let wav = std::fs::read(root.join("assets/audio/two-tones.wav")).expect("its audio is there");
    let assets = BTreeMap::from([("two-tones".to_owned(), decode_wav(&wav).expect("decodes"))]);
    let track = crate::frame::analyse_project(&project, &assets).expect("analyses");
    (project, track)
}

/// The GPU fixture `audio-level-spectrum` reads the Level and the Spectrum's bin
/// 20 of each frame: its expected pixels are the analysis at the frame's time.
#[test]
fn the_audio_gpu_fixture_expects_the_analysis() {
    let (_, track) = audio_level_spectrum();
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/gpu/audio-level-spectrum");
    let expect: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("expect.json")).expect("it's there"),
    )
    .expect("it's JSON");
    let checks = expect["checks"].as_array().expect("checks");
    assert!(!checks.is_empty());
    for check in checks {
        let frame = &expect["frames"][check["frame"].as_u64().expect("a frame") as usize];
        let time = frame["time"].as_f64().expect("a time");
        let delta = frame["delta"].as_f64().expect("a delta");
        let rgba = check["pixels"][0]["rgba"].as_array().expect("rgba");
        let level = track.hold("b", time, delta).expect("a block to frame");
        let bin = f64::from(track.array_at("s", "spectrum", time).expect("tapped")[20]);
        let expected = [rgba[0].as_f64().unwrap(), rgba[1].as_f64().unwrap()];
        assert!(
            (level - expected[0]).abs() < 1e-4,
            "level {level} at {time} s vs {}",
            expected[0]
        );
        assert!(
            (bin - expected[1]).abs() < 1e-4,
            "bin 20 {bin} at {time} s vs {}",
            expected[1]
        );
    }
}

/// The live program, run a block at a time as the worklet runs it, writes the
/// offline analysis's array and hold for every block.
#[test]
fn the_live_program_writes_the_offline_analysis_block_by_block() {
    let name = "two-tones-48000.wav";
    let bytes = fixture(name);
    let microphone = with_setting(node("a", AUDIO_IN), "source", "microphone");
    let nodes = || {
        vec![
            with_setting(node("s", SPECTRUM), "window", "512"),
            node("t", ARRAY_TO_TEXTURE),
            node("l", LEVEL),
            with_setting(node("b", BLOCK_TO_FRAME), "reduce", "peak"),
        ]
    };
    let links = vec![
        ("a", "samples", "s", "samples"),
        ("s", "spectrum", "t", "array"),
        ("a", "samples", "l", "samples"),
        ("l", "rms", "b", "value"),
    ];
    let live_project = project_with(name, &bytes, microphone, nodes(), links.clone());
    let file_project = project(name, &bytes, nodes(), links);

    let assets = BTreeMap::from([("a1".to_owned(), decoded(name))]);
    let track = analyse_project(&file_project, &assets).expect("analyses");
    let (program, _) = crate::frame::live_tier(&live_project).expect("lowers live");

    let samples = decoded(name).samples(None).expect("the mix");
    let bins = track.tap_of("s", "spectrum").expect("tapped");
    let block_len = BLOCK_LENGTH as usize;
    let mut run = program.program().run_state();
    let mut slot = vec![0f32; program.slot_len()];
    let mut holds = Vec::new();
    let blocks = samples.len().div_ceil(block_len);
    for block in 0..blocks {
        let mut input = [0f32; 128];
        for (i, value) in input.iter_mut().enumerate() {
            *value = samples.get(block * block_len + i).copied().unwrap_or(0.0);
        }
        program.run_into(&mut run, &[&input], &mut slot, &mut holds);

        let row = track.block(block, bins).expect("a block");
        assert_eq!(&slot[..row.len()], row, "the spectrum of block {block}");

        // Nudged inside the block's own interval, so float rounding can't take in the block before.
        let nudge = 1e-7;
        let end = (block + 1) as f64 * block_len as f64 / BLOCK_RATE + nudge;
        let window = block_len as f64 / BLOCK_RATE - nudge;
        let offline = track.hold("b", end, window).expect("a block to frame");
        let live = f64::from(slot[slot.len() - 4 + 1]);
        assert!(
            (offline - live).abs() < 1e-6,
            "block {block}: peak {live} vs {offline}"
        );
    }
}

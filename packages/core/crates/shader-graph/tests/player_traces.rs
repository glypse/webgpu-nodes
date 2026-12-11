//! Command traces: the first frames of every GPU fixture and of both perf
//! projects, as the player's command lists, with each draw's frame and frame
//! value blocks decoded. Written under `fixtures/traces/` with `UPDATE_TRACES=1`,
//! checked otherwise, so a change to what gets drawn shows up as a diff.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use player_core::clock::Timing;
use player_core::commands::{DRAW, WRITE_UNIFORMS};
use player_core::generate::format_commands;
use player_core::player::{ColourSpace, FrameInputs, Player};
use player_plan::{Block, Node, Pass, Scalar};
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::{GraphModel, GraphProject};

/// Frames traced for each project, at a fixed rate.
const FRAMES: usize = 3;
const FPS: f64 = 60.0;
/// The canvas the perf projects are traced at; the GPU fixtures state their own.
const PERF_CANVAS: (u32, u32) = (512, 512);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

struct Case {
    kind: &'static str,
    name: String,
    project: String,
    canvas: (u32, u32),
}

fn cases() -> Vec<Case> {
    let root = repo_root();
    let mut found = Vec::new();
    let mut dirs: Vec<PathBuf> = fs::read_dir(root.join("fixtures/gpu"))
        .expect("the GPU fixtures are there")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("project.json").is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        let expect: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.join("expect.json")).expect("expect.json"),
        )
        .expect("expect.json parses");
        let size = &expect["size"];
        let canvas = (
            size["width"].as_u64().unwrap_or(16) as u32,
            size["height"].as_u64().unwrap_or(16) as u32,
        );
        found.push(Case {
            kind: "gpu",
            name: dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            project: fs::read_to_string(dir.join("project.json")).expect("project.json"),
            canvas,
        });
    }
    for name in ["demo", "large"] {
        found.push(Case {
            kind: "perf",
            name: name.to_owned(),
            project: fs::read_to_string(root.join(format!("fixtures/perf/{name}.json")))
                .expect("the perf project is there"),
            canvas: PERF_CANVAS,
        });
    }
    found
}

/// The passes of a plan by index, the order they run in.
fn passes_by_index(nodes: &[Node], out: &mut Vec<Option<Pass>>) {
    for node in nodes {
        match node {
            Node::Pass(pass) => {
                let index = pass.index as usize;
                if out.len() <= index {
                    out.resize(index + 1, None);
                }
                out[index] = Some(pass.clone());
            }
            Node::Loop(l) => {
                passes_by_index(&l.start, out);
                passes_by_index(&l.body, out);
                passes_by_index(&l.next, out);
            }
        }
    }
}

/// A block's fields as text, read from `data` at `at`: `name=[components]`.
fn describe(block: &Block, data: &[u8], at: usize) -> String {
    let mut parts = Vec::new();
    for field in &block.fields {
        let mut values = Vec::new();
        for i in 0..field.components as usize {
            let start = at + field.offset as usize + 4 * i;
            let bytes: [u8; 4] = data[start..start + 4].try_into().expect("four bytes");
            values.push(match field.scalar {
                Scalar::F32 => f32::from_le_bytes(bytes).to_string(),
                Scalar::U32 => u32::from_le_bytes(bytes).to_string(),
                Scalar::I32 => i32::from_le_bytes(bytes).to_string(),
            });
        }
        parts.push(format!("{}=[{}]", field.name, values.join(" ")));
    }
    parts.join(" ")
}

/// The trace of the first frames of one project.
fn trace(case: &Case) -> String {
    let project = GraphProject::from_json(&case.project).expect("the project loads");
    let plan = GraphModel::new(project)
        .generate()
        .unwrap_or_else(|e| panic!("{}: {e}", case.name))
        .plan;
    let (player_plan, program) =
        to_player_plan(&plan).unwrap_or_else(|e| panic!("{}: {e}", case.name));
    let mut passes = Vec::new();
    passes_by_index(&player_plan.nodes, &mut passes);
    let mut player = Player::load(player_plan, program)
        .unwrap_or_else(|code| panic!("{}: load failed with {code}", case.name));
    player.set_canvas(case.canvas.0, case.canvas.1);
    player.clock.set_timing(Timing {
        fps: FPS,
        realtime: false,
    });
    player.clock.seek(0.0);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# {} {}: {}x{} canvas, {FRAMES} frames at {FPS} fps, from time 0",
        case.kind, case.name, case.canvas.0, case.canvas.1
    );
    for index in 0..FRAMES {
        let clock = player.clock;
        let inputs = FrameInputs {
            time: clock.time,
            delta: clock.delta,
            frame: clock.frame as f64,
        };
        player
            .frame(inputs, ColourSpace::Srgb, None, false)
            .unwrap_or_else(|code| panic!("{}: frame {index} failed with {code}", case.name));
        let _ = writeln!(
            out,
            "\nframe {index}: time={} delta={} frame={}",
            inputs.time, inputs.delta, inputs.frame
        );
        let words = player.commands().to_vec();
        let data = player.data().to_vec();
        for line in format_commands(&words).lines() {
            let _ = writeln!(out, "{line}");
        }
        let mut at = 0;
        while at + 1 < words.len() {
            let op = words[at];
            let length = words[at + 1] as usize;
            if op == WRITE_UNIFORMS {
                let pass = &passes[words[at + 2] as usize].as_ref().expect("the pass");
                let offset = words[at + 3] as usize;
                let _ = writeln!(
                    out,
                    "  uniforms: {}",
                    describe(&pass.uniforms, &data, offset)
                );
            }
            if op == DRAW {
                let pass = passes[words[at + 2] as usize].as_ref().expect("the pass");
                let frame = words[at + 5] as usize;
                let values = words[at + 6] as usize;
                let _ = writeln!(
                    out,
                    "  frame block: {}",
                    describe(&pass.frame, &data, frame)
                );
                if !pass.values.fields.is_empty() {
                    let _ = writeln!(
                        out,
                        "  frame values: {}",
                        describe(&pass.values, &data, values)
                    );
                }
            }
            at += length;
        }
        player.clock.tick(1.0 / FPS);
        player.clock.drawn();
    }
    out
}

#[test]
fn command_traces_are_current() {
    let update = std::env::var_os("UPDATE_TRACES").is_some();
    let mut stale = Vec::new();
    let mut count = 0;
    for case in cases() {
        let text = trace(&case);
        let dir = repo_root().join("fixtures/traces").join(case.kind);
        let path = dir.join(format!("{}.txt", case.name));
        count += 1;
        if update {
            fs::create_dir_all(&dir).expect("the trace folder is made");
            fs::write(&path, &text).expect("the trace is written");
            continue;
        }
        let recorded = fs::read_to_string(&path).unwrap_or_default();
        if recorded != text {
            stale.push(format!("{}/{}", case.kind, case.name));
        }
    }
    assert!(
        stale.is_empty(),
        "{count} traces checked, {} differ (or are missing): {stale:?}; run UPDATE_TRACES=1 cargo test -p shader-graph --test player_traces",
        stale.len()
    );
}

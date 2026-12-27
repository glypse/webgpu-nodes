//! Times a fixture's frame on the native renderer, and one whose shaders have text replaced,
//! to see what a change to the WGSL is worth. Run by hand:
//!
//! ```text
//! TIMING="blur-time-1080p-gaussian-0.1" TIMING_PATCH=patch.json \
//!   cargo test -p player-wgpu --test it pass_timing:: -- --ignored --nocapture
//! ```
//!
//! `TIMING_PATCH` is a JSON list of `{ "find": "...", "replace": "..." }`, each applied to every
//! pass's code (every occurrence). The frame is drawn whole each time (`set_draw_all`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use player_core::player::{ColourSpace, FrameInputs, Player};
use player_plan::Format;
use player_wgpu::{FrameRequest, PlanInput, Renderer, shaders_from_render};
use serde_json::Value;
use shader_graph::codegen::{
    ShaderOptions, editable_scopes, render_plan_wire_json, to_player_plan,
};
use shader_graph::graph::{GraphModel, GraphProject};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn patch(wire: &mut Value, patches: &[(String, String)]) -> usize {
    let mut changed = 0;
    match wire {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if key == "code" {
                    if let Value::String(code) = value {
                        for (find, replace) in patches {
                            if code.contains(find.as_str()) {
                                *code = code.replace(find.as_str(), replace);
                                changed += 1;
                            }
                        }
                    }
                } else {
                    changed += patch(value, patches);
                }
            }
        }
        Value::Array(list) => {
            for value in list {
                changed += patch(value, patches);
            }
        }
        _ => {}
    }
    changed
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn time_fixture(renderer: &mut Renderer, name: &str, patches: &[(String, String)], runs: usize) {
    // A fixture of `fixtures/gpu`, or a project file (relative to the repository) at 1080p.
    let (dir, project, expect) = if name.ends_with(".json") {
        let file = repo_root().join(name);
        let expect = serde_json::json!({ "size": { "width": 1920, "height": 1080 } });
        (file.parent().expect("a folder").to_owned(), file, expect)
    } else {
        let dir = repo_root().join("fixtures/gpu").join(name);
        let expect: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("expect.json")).expect("expect"))
                .expect("expect parses");
        (dir.clone(), dir.join("project.json"), expect)
    };
    let text = fs::read_to_string(project).expect("the project");
    let project_json: Value = serde_json::from_str(&text).expect("project parses");
    let mut media = HashMap::new();
    let mut videos = HashSet::new();
    for asset in project_json["assets"].as_array().into_iter().flatten() {
        let id = asset["id"].as_str().expect("id");
        let file = asset["file"].as_str().expect("file");
        if asset["kind"].as_str() == Some("video") {
            videos.insert(id.to_owned());
            continue;
        }
        media.insert(id.to_owned(), fs::read(dir.join(file)).expect("asset"));
    }
    let model = GraphModel::new(GraphProject::from_json(&text).expect("loads"));
    let options = ShaderOptions {
        uniform_scopes: editable_scopes(model.project()),
        ..ShaderOptions::default()
    };
    let graph_plan = model.generate_with(&options).expect("generates").plan;
    let mut wire = render_plan_wire_json(&graph_plan);
    let changed = patch(&mut wire, patches);
    let shaders = shaders_from_render(&wire).expect("shaders");
    let (plan, program) = to_player_plan(&graph_plan).expect("plan");
    let mut player = Player::load(plan, program).expect("loads");
    let format = match expect["format"].as_str().unwrap_or("rgba32float") {
        "rgba16float" => Format::Rgba16Float,
        _ => Format::Rgba32Float,
    };
    player.set_target_format(format);
    let size = (
        expect["size"]["width"].as_u64().expect("width") as u32,
        expect["size"]["height"].as_u64().expect("height") as u32,
    );
    let mut compiled = renderer
        .compile(PlanInput {
            player,
            shaders,
            media,
            videos,
        })
        .expect("compiles");
    compiled.set_draw_all(true);
    let mut samples = Vec::new();
    for run in 0..runs + 3 {
        let frame = run as f64;
        let start = Instant::now();
        renderer
            .draw(
                &mut compiled,
                FrameRequest {
                    inputs: FrameInputs {
                        time: frame / 60.0,
                        delta: 1.0 / 60.0,
                        frame,
                    },
                    canvas: size,
                    colour: ColourSpace::Srgb,
                    present: None,
                    exact_media: true,
                    surface: None,
                },
            )
            .expect("draws");
        renderer
            .device()
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("polls");
        if run >= 3 {
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    println!(
        "TIMING {name}: median {:.3} ms, min {:.3} ms ({} runs, {changed} patched)",
        median(samples.clone()),
        samples.iter().copied().fold(f64::INFINITY, f64::min),
        samples.len()
    );
}

#[test]
#[ignore = "a measurement, run by hand"]
fn fixture_frame_time() {
    let names = std::env::var("TIMING").expect("TIMING names the fixtures, comma separated");
    let patches: Vec<(String, String)> = std::env::var("TIMING_PATCH")
        .ok()
        .map(|file| {
            let list: Value =
                serde_json::from_str(&fs::read_to_string(file).expect("the patch")).expect("json");
            list.as_array()
                .expect("a list")
                .iter()
                .map(|p| {
                    (
                        p["find"].as_str().expect("find").to_owned(),
                        p["replace"].as_str().expect("replace").to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let runs: usize = std::env::var("TIMING_RUNS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(30);
    let mut renderer = Renderer::headless().expect("a renderer");
    for name in names.split(',') {
        time_fixture(&mut renderer, name, &patches, runs);
    }
}

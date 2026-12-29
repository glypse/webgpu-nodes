//! A lowered frame program gives the values the snapshots in `tests/frame_values`
//! record, for every output of every step outside loops of the plans of the
//! fixtures, at several frames, pass sizes, loop iterations and texture sizes.
//!
//! The snapshots hold, per project, scope set and environment, an xxh3-64 of
//! the values' f32 bit patterns, and their first values to read. Regenerate
//! them with `UPDATE_FRAME_VALUES=1`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use shader_graph::codegen::{
    CodegenGraph, RenderPlan, ShaderOptions, UniformValue, editable_scopes, generate_render_plan,
};
use shader_graph::frame::{
    FrameEnv, FrameProgram, FrameRef, StepKind, frame_source_values, locate_value, loop_bodies,
    lower_frame,
};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::passes::Size;
use xxhash_rust::xxh3::xxh3_64;

use frame_ir::{Reuse, Schedule};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn snapshot_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/frame_values")
}

fn snapshot_path(project: &str) -> PathBuf {
    snapshot_dir().join(format!("{project}.json"))
}

fn projects() -> Vec<(String, String)> {
    let root = repo_root();
    let mut found = Vec::new();
    for name in ["demo", "large"] {
        let path = root.join(format!("fixtures/perf/{name}.json"));
        found.push((
            name.to_owned(),
            fs::read_to_string(path).expect("the fixture is there"),
        ));
    }
    found.push((
        "frame-graph-maths".to_owned(),
        fs::read_to_string(root.join("fixtures/frame-graph-maths/project.json"))
            .expect("the graph maths fixture is there"),
    ));
    let mut dirs: Vec<_> = fs::read_dir(root.join("fixtures/gpu"))
        .expect("the GPU fixtures are there")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        if let Ok(text) = fs::read_to_string(dir.join("project.json")) {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            found.push((name, text));
        }
    }
    found
}

/// The outputs of each step outside loops, as references.
fn refs_of(program: &FrameProgram) -> Vec<FrameRef> {
    let mut refs = Vec::new();
    for (step, decl) in program.steps.iter().enumerate() {
        if decl.loop_id.is_some() {
            continue;
        }
        let handles: Vec<String> = match decl.kind() {
            StepKind::Node(node) => node.output_types.keys().cloned().collect(),
            StepKind::Repeat(repeat) => repeat.items.iter().map(|i| i.id.clone()).collect(),
            StepKind::Read { .. } => vec!["value".to_owned()],
            StepKind::Texel { .. } => vec!["size".into(), "texel".into(), "levels".into()],
        };
        for output in handles {
            refs.push(FrameRef {
                step,
                output: output.as_str().into(),
                component: None,
            });
            refs.push(FrameRef {
                step,
                output: output.into(),
                component: Some(1),
            });
        }
    }
    refs
}

/// The frame, pass size and loop iteration of each environment the values are taken in.
const ENVIRONMENTS: [(u32, Option<u32>); 4] =
    [(1, None), (600, Some(2)), (13, Some(0)), (1, Some(7))];

/// Runs `body` with the environment `index` of `ENVIRONMENTS`.
fn with_environment<R>(
    index: usize,
    uniforms: &[(String, UniformValue)],
    body: impl FnOnce(FrameEnv<'_>) -> R,
) -> R {
    let frame = index as f64 * 3.0;
    let (pass, iteration) = ENVIRONMENTS[index];
    let iteration_of = |_: &str| iteration.map(f64::from);
    let texture_of = |id: &str| {
        Some((
            Size::new(17 + id.len() as u32, 9),
            id.len().is_multiple_of(2).then_some(4),
        ))
    };
    body(FrameEnv {
        time: frame / 60.0,
        delta: 1.0 / 60.0,
        frame,
        canvas: Size::new(640, 360),
        pass_size: Size::new(pass, pass / 2 + 1),
        iteration: Some(&iteration_of),
        texture_size: Some(&texture_of),
        blocks: None,
        live: None,
        uniforms,
    })
}

/// The plan of a project under the given scopes, if it generates.
fn plan_of(model: &GraphModel, scopes: Vec<String>) -> Option<RenderPlan> {
    let graph = CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    generate_render_plan(
        graph,
        &ShaderOptions {
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: scopes,
            interface_only: false,
        },
    )
    .ok()
}

/// The uniform scope sets each project is planned under, by label.
fn scope_sets(model: &GraphModel) -> Vec<(&'static str, Vec<String>)> {
    vec![
        ("none", Vec::new()),
        ("editable", editable_scopes(model.project())),
    ]
}

/// The f32 bit patterns of one environment's values, with each reference's length.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Digest {
    hash: String,
    first: Vec<f32>,
}

fn digest(values: &[Vec<f32>]) -> Digest {
    let mut bytes = Vec::new();
    for value in values {
        bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
        for v in value {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    Digest {
        hash: format!("{:016x}", xxh3_64(&bytes)),
        first: values.iter().flatten().copied().take(16).collect(),
    }
}

/// The digests of `plan`'s values in each environment, as `compiled` gives them.
/// Each environment is run twice: the second run of a frame reads what the
/// first kept, so both must match the snapshot.
fn compiled_digests(plan: &RenderPlan, compiled: &frame_ir::Program) -> Vec<(Digest, Digest)> {
    let located: Vec<frame_ir::Ref> = refs_of(&plan.frame)
        .iter()
        .map(|r| locate_value(compiled, r).expect("every reference is located"))
        .collect();
    let mut run = compiled.run_state();
    (0..ENVIRONMENTS.len())
        .map(|index| {
            let sources = with_environment(index, &plan.uniforms_text(), |env| {
                frame_source_values(compiled, &env)
            });
            let schedule = compiled.schedule(&located);
            let mut runs = Vec::with_capacity(2);
            for again in [false, true] {
                let mut got: Vec<Vec<f32>> = vec![Vec::new(); located.len()];
                assert!(compiled.run(&mut run, &sources, !again, &schedule, |i, v| {
                    got[i] = v.iter().map(|x| *x as f32).collect();
                }));
                runs.push(digest(&got));
            }
            let second = runs.pop().expect("two runs");
            let first = runs.pop().expect("two runs");
            (first, second)
        })
        .collect()
}

/// A project's digests: per scope label, one per environment of `ENVIRONMENTS`.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct ProjectSnapshot {
    plans: BTreeMap<String, Vec<Digest>>,
}

/// Writes the snapshots from the compiled programs. Only runs with `UPDATE_FRAME_VALUES` set.
#[test]
fn update_frame_values_snapshots() {
    if std::env::var_os("UPDATE_FRAME_VALUES").is_none() {
        return;
    }
    fs::create_dir_all(snapshot_dir()).expect("the snapshot directory can be made");
    for (name, text) in projects() {
        let Ok(project) = GraphProject::from_json(&text) else {
            continue;
        };
        let model = GraphModel::with_ids(project, IdSource::sequential());
        let mut snapshot = ProjectSnapshot::default();
        for (label, scopes) in scope_sets(&model) {
            let Some(plan) = plan_of(&model, scopes) else {
                continue;
            };
            let compiled =
                lower_frame(&plan.frame, &loop_bodies(&plan.frame)).expect("the program compiles");
            let digests = compiled_digests(&plan, &compiled)
                .into_iter()
                .map(|(first, _)| first)
                .collect();
            snapshot.plans.insert(label.to_owned(), digests);
        }
        if snapshot.plans.is_empty() {
            continue;
        }
        // The recorded files are formatted by the repository's formatter: a rewrite would undo it.
        let path = snapshot_path(&name);
        let recorded = fs::read_to_string(&path).ok();
        if recorded
            .and_then(|text| serde_json::from_str(&text).ok())
            .as_ref()
            == Some(&snapshot)
        {
            continue;
        }
        let text = serde_json::to_string_pretty(&snapshot).expect("the snapshot serialises");
        fs::write(path, text + "\n").expect("the snapshot is written");
    }
}

/// Every project's frame program, per scope set, is planned and lowered once
/// and checked three ways: its digests match the snapshots, a reference
/// computed alone has the value it has beside the others, and its binary form
/// decodes to the same program. The planning is the slow part, so it isn't
/// repeated for each check.
#[test]
fn compiled_frame_programs_match_the_snapshots() {
    // While `update_frame_values_snapshots` writes the files (they run in parallel), there is
    // nothing to compare against yet.
    if std::env::var_os("UPDATE_FRAME_VALUES").is_some() {
        return;
    }
    let mut compiled_count = 0;
    for (name, text) in projects() {
        let Ok(project) = GraphProject::from_json(&text) else {
            continue;
        };
        let model = GraphModel::with_ids(project, IdSource::sequential());
        let stored: ProjectSnapshot = match fs::read_to_string(snapshot_path(&name)) {
            Ok(text) => serde_json::from_str(&text).expect("the snapshot parses"),
            Err(_) => ProjectSnapshot::default(),
        };
        for (label, scopes) in scope_sets(&model) {
            let Some(plan) = plan_of(&model, scopes) else {
                continue;
            };
            let expected = stored.plans.get(label).unwrap_or_else(|| {
                panic!("{name}/{label} has no snapshot: regenerate with UPDATE_FRAME_VALUES=1")
            });
            let compiled =
                lower_frame(&plan.frame, &loop_bodies(&plan.frame)).expect("the program compiles");
            compiled_count += 1;
            check_snapshot(&name, label, &plan, &compiled, expected);
            check_alone(&name, label, &plan, &compiled);
            check_binary_form(&name, label, &compiled);
        }
    }
    assert!(
        compiled_count > 10,
        "only {compiled_count} programs compiled"
    );
}

fn check_snapshot(
    name: &str,
    label: &str,
    plan: &RenderPlan,
    compiled: &frame_ir::Program,
    expected: &[Digest],
) {
    for (index, (first, second)) in compiled_digests(plan, compiled).iter().enumerate() {
        assert_eq!(
            first, &expected[index],
            "{name}/{label}, environment {index}"
        );
        assert_eq!(
            second, &expected[index],
            "{name}/{label}, environment {index}, run again"
        );
    }
}

/// How many of a program's references are each computed alone.
const ALONE: usize = 200;

/// A reference computed alone has the value it has beside every other one.
/// Together, every step is asked for, so nothing a pick leaves out is skipped.
/// The sources the schedule doesn't list are NaN, which would show in a value.
fn check_alone(name: &str, label: &str, plan: &RenderPlan, compiled: &frame_ir::Program) {
    let refs = refs_of(&plan.frame);
    let located: Vec<frame_ir::Ref> = refs
        .iter()
        .map(|r| locate_value(compiled, r).expect("every reference is located"))
        .collect();
    let sources = with_environment(1, &plan.uniforms_text(), |env| {
        frame_source_values(compiled, &env)
    });
    let values = |asked: &[frame_ir::Ref]| {
        let schedule = compiled.schedule(asked);
        let mut read = vec![frame_ir::Lanes::scalar(f64::NAN); sources.len()];
        for &source in schedule.sources() {
            read[source as usize] = sources[source as usize];
        }
        let mut got: Vec<Vec<u64>> = vec![Vec::new(); asked.len()];
        let mut run = compiled.run_state();
        assert!(compiled.run(&mut run, &read, true, &schedule, |i, v| {
            got[i] = v.iter().map(|x| x.to_bits()).collect();
        }));
        got
    };
    let together = values(&located);
    // From the end, where the values that read the most are.
    let step = located.len().div_ceil(ALONE).max(1);
    for i in (0..located.len()).rev().step_by(step) {
        assert_eq!(
            values(&located[i..=i])[0],
            together[i],
            "{name}/{label}: {:?} alone",
            refs[i]
        );
    }
}

/// The lowered program's binary form decodes to the same program.
fn check_binary_form(name: &str, label: &str, compiled: &frame_ir::Program) {
    let bytes = postcard::to_allocvec(compiled).expect("the program serialises");
    let decoded: frame_ir::Program = postcard::from_bytes(&bytes).expect("the binary form decodes");
    assert!(
        decoded == *compiled,
        "{name} ({label}): the decoded program differs"
    );
}

/// Frames of a scripted run: time moves on, seeks back once, the canvas is resized, a uniform
/// changes, and the run starts over once. Long enough for each of those to happen several times.
const SCRIPT_FRAMES: usize = 120;

/// The frame values of the scripted run, as bit patterns, per frame and reference. With `fresh`,
/// each frame runs in a new `Run`, which computes everything: the reference the stamps are
/// compared with.
fn scripted_values(
    plan: &RenderPlan,
    compiled: &frame_ir::Program,
    located: &[frame_ir::Ref],
    schedule: &Schedule,
    fresh: bool,
) -> Vec<Vec<Vec<u64>>> {
    let mut uniforms = plan.uniforms_text();
    let mut run = compiled.run_state();
    let mut last_key = None;
    let mut uniform_changes = 0u32;
    let mut frames = Vec::with_capacity(SCRIPT_FRAMES);
    for frame in 0..SCRIPT_FRAMES {
        // A seek jumps back to 0.25 s, and the run starts over at frame 90, as a reset does.
        let time = if frame < 60 {
            frame as f64 / 60.0
        } else {
            0.25 + (frame - 60) as f64 / 60.0
        };
        if frame == 90 {
            run = compiled.run_state();
        }
        if frame > 0 && frame % 10 == 0 {
            uniform_changes += 1;
            for (_, value) in &mut uniforms {
                value.values.iter_mut().for_each(|v| *v += 1.0);
            }
        }
        let canvas = if frame % 25 < 12 {
            Size::new(640, 360)
        } else {
            Size::new(800, 450)
        };
        let (pass, iteration) = ENVIRONMENTS[frame % ENVIRONMENTS.len()];
        let iteration_of = |_: &str| iteration.map(f64::from);
        let texture_of = |id: &str| {
            Some((
                Size::new(17 + id.len() as u32, 9),
                id.len().is_multiple_of(2).then_some(4),
            ))
        };
        let sources = frame_source_values(
            compiled,
            &FrameEnv {
                time,
                delta: 1.0 / 60.0,
                frame: frame as f64,
                canvas,
                pass_size: Size::new(pass, pass / 2 + 1),
                iteration: Some(&iteration_of),
                texture_size: Some(&texture_of),
                blocks: None,
                live: None,
                uniforms: &uniforms,
            },
        );
        // As the player does: values kept for a frame stay while its inputs are the same.
        let key = (time.to_bits(), canvas, uniform_changes);
        let mut new_frame = last_key != Some(key);
        last_key = Some(key);
        if fresh {
            run = compiled.run_state();
            new_frame = true;
        }
        let mut got: Vec<Vec<u64>> = vec![Vec::new(); located.len()];
        assert!(
            compiled.run(&mut run, &sources, new_frame, schedule, |i, v| {
                got[i] = v.iter().map(|x| x.to_bits()).collect();
            })
        );
        frames.push(got);
    }
    frames
}

/// The first frame whose values differ between two scripted runs.
fn first_difference(a: &[Vec<Vec<u64>>], b: &[Vec<Vec<u64>>]) -> Option<usize> {
    a.iter().zip(b).position(|(x, y)| x != y)
}

/// Every program of the fixtures, over a scripted run, gives the same frame values bit for bit
/// whether its stable values are kept between frames or every value is recomputed. Running the
/// same script with every step wrongly taken as stable gives different values, which shows
/// the check sees a stale value.
#[test]
fn stable_values_match_recomputing_every_value() {
    let mut checked = 0;
    let mut demo_caught = false;
    for (name, text) in projects() {
        let Ok(project) = GraphProject::from_json(&text) else {
            continue;
        };
        let model = GraphModel::with_ids(project, IdSource::sequential());
        for (label, scopes) in scope_sets(&model) {
            let Some(plan) = plan_of(&model, scopes) else {
                continue;
            };
            let compiled =
                lower_frame(&plan.frame, &loop_bodies(&plan.frame)).expect("the program compiles");
            let located: Vec<frame_ir::Ref> = refs_of(&plan.frame)
                .iter()
                .map(|r| locate_value(&compiled, r).expect("every reference is located"))
                .collect();
            let schedule = compiled.schedule(&located);
            let stable = compiled
                .steps
                .iter()
                .filter(|s| s.reuse == Reuse::Stable)
                .count();
            eprintln!(
                "{name}/{label}: {stable} of {} steps are stable",
                compiled.steps.len()
            );
            assert!(
                compiled
                    .steps
                    .iter()
                    .all(|s| s.reuse != Reuse::Stable || s.scope == 0),
                "{name}/{label}: a stable step is inside a loop"
            );

            let reference = scripted_values(&plan, &compiled, &located, &schedule, true);
            let stamped = scripted_values(&plan, &compiled, &located, &schedule, false);
            if let Some(frame) = first_difference(&stamped, &reference) {
                panic!(
                    "{name}/{label}: stable values differ from recomputed ones at frame {frame}"
                );
            }

            // A wrong classification: every step marked stable, in a copy of the program.
            let mut wrong = compiled.clone();
            wrong.steps.iter_mut().for_each(|s| s.reuse = Reuse::Stable);
            let wrong_schedule = wrong.schedule(&located);
            let mistaken = scripted_values(&plan, &wrong, &located, &wrong_schedule, false);
            if name == "demo" && first_difference(&mistaken, &reference).is_some() {
                demo_caught = true;
            }
            checked += 1;
        }
    }
    assert!(checked > 10, "only {checked} programs compiled");
    assert!(
        demo_caught,
        "the demo's values did not differ when every step was taken as stable"
    );
}

/// Native time per frame of the perf projects' frame values, with every top-level
/// reference evaluated each frame. Run with `--ignored --nocapture`.
#[test]
#[ignore = "a timing, run by hand in release"]
fn frame_evaluation_time_per_frame() {
    const FRAMES: u32 = 20_000;
    for (name, text) in projects() {
        if name != "demo" && name != "large" {
            continue;
        }
        let project = GraphProject::from_json(&text).expect("the project parses");
        let model = GraphModel::with_ids(project, IdSource::sequential());
        let plan = plan_of(&model, Vec::new()).expect("the plan generates");
        let compiled =
            lower_frame(&plan.frame, &loop_bodies(&plan.frame)).expect("the program compiles");
        let located: Vec<frame_ir::Ref> = refs_of(&plan.frame)
            .iter()
            .map(|r| locate_value(&compiled, r).expect("every reference is located"))
            .collect();
        let mut run = compiled.run_state();
        let schedule = compiled.schedule(&located);
        let mut sink = 0.0f64;
        let start = std::time::Instant::now();
        for frame in 0..FRAMES {
            let env_index = (frame as usize) % ENVIRONMENTS.len();
            let sources = with_environment(env_index, &plan.uniforms_text(), |env| {
                frame_source_values(&compiled, &env)
            });
            assert!(compiled.run(&mut run, &sources, true, &schedule, |_, v| {
                sink += v.first().copied().unwrap_or(0.0);
            }));
        }
        let per_frame = start.elapsed().as_secs_f64() * 1e6 / f64::from(FRAMES);
        println!(
            "{name}: {} references, {per_frame:.2} us per frame (native, frame-ir; sink {sink})",
            located.len()
        );
    }
}

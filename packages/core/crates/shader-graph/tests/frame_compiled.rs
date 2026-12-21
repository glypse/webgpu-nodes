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
        let handles: Vec<String> = match &decl.kind {
            StepKind::Node(node) => node.output_types.keys().cloned().collect(),
            StepKind::Repeat(repeat) => repeat.items.iter().map(|i| i.id.clone()).collect(),
            StepKind::Read { .. } => vec!["value".to_owned()],
            StepKind::Texel { .. } => vec!["size".into(), "texel".into(), "levels".into()],
        };
        for output in handles {
            refs.push(FrameRef {
                step,
                output: output.clone(),
                component: None,
            });
            refs.push(FrameRef {
                step,
                output,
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
            let sources = with_environment(index, &plan.uniforms, |env| {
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

#[test]
fn compiled_frame_programs_match_the_snapshots() {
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
            for (index, (first, second)) in compiled_digests(&plan, &compiled).iter().enumerate() {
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
    }
    assert!(
        compiled_count > 10,
        "only {compiled_count} programs compiled"
    );
}

/// How many of a program's references are each computed alone.
const ALONE: usize = 200;

/// A reference computed alone has the value it has beside every other one.
/// Together, every step is asked for, so nothing a pick leaves out is skipped.
/// The sources the schedule doesn't list are NaN, which would show in a value.
#[test]
fn a_reference_alone_has_the_value_it_has_beside_the_others() {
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
            let refs = refs_of(&plan.frame);
            let located: Vec<frame_ir::Ref> = refs
                .iter()
                .map(|r| locate_value(&compiled, r).expect("every reference is located"))
                .collect();
            let sources = with_environment(1, &plan.uniforms, |env| {
                frame_source_values(&compiled, &env)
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
    }
}

/// The lowered program's binary form decodes to the same program, for every
/// project, scope set and environment the snapshots cover.
#[test]
fn the_binary_form_decodes_to_the_same_program() {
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
            let bytes = postcard::to_allocvec(&compiled).expect("the program serialises");
            let decoded: frame_ir::Program =
                postcard::from_bytes(&bytes).expect("the binary form decodes");
            assert!(
                decoded == compiled,
                "{name} ({label}): the decoded program differs"
            );
        }
    }
}

/// Native time per frame of the perf projects' frame values, with every top-level
/// reference evaluated each frame. Run with `--ignored --nocapture`.
#[test]
#[ignore]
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
            let sources = with_environment(env_index, &plan.uniforms, |env| {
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

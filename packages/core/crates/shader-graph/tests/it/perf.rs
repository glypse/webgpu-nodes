//! Timings of the model on `fixtures/perf/large.json`. Ignored by default;
//! run with `cargo test --release -p shader-graph --test it perf:: -- --ignored --nocapture`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};
use shader_graph::codegen::{
    CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan, plan_uniforms,
    reachable_shader_hash,
};
use shader_graph::evaluate::EvalOptions;
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource, Point, ROOT_ID};
use shader_graph::types::{InputValue, TypeBindings};

const RUNS: usize = 30;
const WARM_UP: usize = 3;

fn large_json() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/perf/large.json");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Milliseconds of each timed run of `op`, after warm-up runs.
fn time<T>(mut op: impl FnMut() -> T) -> Vec<f64> {
    for _ in 0..WARM_UP {
        std::hint::black_box(op());
    }
    (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(op());
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect()
}

fn report(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
    println!("| {name:<60} | {median:>10.2} | {p95:>10.2} |");
}

/// Each step of loading the fixture, timed on its own, in the order `from_json` runs them.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn large_project_load_phases() {
    let text = large_json();
    println!(
        "| {:<60} | {:>10} | {:>10} |",
        "Load phase (ms)", "median", "p95"
    );
    let value: serde_json::Value = serde_json::from_str(&text).expect("the fixture parses");
    report(
        "Parse JSON to a value",
        time(|| serde_json::from_str::<serde_json::Value>(&text)),
    );
    report(
        "Value clone (for the test below only)",
        time(|| value.clone()),
    );
    report(
        "Deserialise the project (incl. the clone above)",
        time(|| serde_json::from_value::<shader_graph::graph::GraphProject>(value.clone())),
    );
    let project: shader_graph::graph::GraphProject =
        serde_json::from_value(value.clone()).expect("the fixture deserialises");
    report(
        "Schema issues",
        time(|| shader_graph::graph::schema_issues(&project)),
    );
    report(
        "Normalise the nodes' defaults",
        time(|| {
            let mut copy = project.clone();
            for doc in copy.definitions.values_mut() {
                shader_graph::graph::normalise_document(doc);
            }
            copy
        }),
    );
    report(
        "Register the library (on a copy of the project)",
        time(|| {
            let mut copy = project.clone();
            shader_graph::library::register(&mut copy);
            copy
        }),
    );
    report(
        "Index (reindex, on a copy)",
        time(|| {
            let mut copy = project.clone();
            copy.reindex();
            copy
        }),
    );
    report(
        "Project issues (on a copy)",
        time(|| {
            let mut copy = project.clone();
            copy.reindex();
            shader_graph::graph::project_issues(&copy)
        }),
    );
    report(
        "from_json (all of the above)",
        time(|| GraphProject::from_json(&text).expect("the fixture loads")),
    );
    report(
        "GraphModel::with_ids (no types)",
        time(|| {
            GraphModel::with_ids(
                GraphProject::from_json(&text).expect("loads"),
                IdSource::sequential(),
            )
        }),
    );
}

/// Types of every node of the root document, as the editor reads them after an edit.
fn root_types(model: &GraphModel) -> usize {
    model
        .resolver()
        .compute_all(model.project(), ROOT_ID, &TypeBindings::new())
        .len()
}

/// Types of every node of every document, as the model's cache holds them.
fn resolve_everything(model: &GraphModel) {
    for key in model.project().definitions.keys() {
        std::hint::black_box(model.resolver().compute_all(
            model.project(),
            key,
            &TypeBindings::new(),
        ));
    }
}

#[test]
#[ignore = "timing, run in release with --nocapture"]
fn large_project_timings() {
    let text = large_json();
    println!(
        "| {:<60} | {:>10} | {:>10} |",
        "Measurement (ms)", "median", "p95"
    );

    report(
        "Load (from_json + model; types are computed on first use)",
        time(|| {
            let project = GraphProject::from_json(&text).expect("the fixture loads");
            GraphModel::with_ids(project, IdSource::sequential())
        }),
    );
    report(
        "Types of every node of every document (first use, after load)",
        time(|| {
            let project = GraphProject::from_json(&text).expect("the fixture loads");
            let model = GraphModel::with_ids(project, IdSource::sequential());
            resolve_everything(&model);
            model
        }),
    );

    let project = GraphProject::from_json(&text).expect("the fixture loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    resolve_everything(&model);

    let value_node = "root-0";
    let mut value = 0.0;
    report(
        "Value edit: set_input_value + root types",
        time(|| {
            value += 0.5;
            model.set_input_value(value_node, "x", Some(InputValue::from(value)));
            root_types(&model)
        }),
    );

    let (source, target) = find_connection(&model);
    report(
        "Connect: connect + root types (then undo)",
        time(|| {
            model.connect(shader_graph::graph::Connection::new(
                source.clone(),
                "value",
                target.clone(),
                "operands",
            ));
            let types = root_types(&model);
            model.undo();
            types
        }),
    );

    let root = model.root().nodes().to_vec();
    let moving: BTreeMap<String, Point> = root
        .iter()
        .filter(|n| n.id.starts_with("root-"))
        .take(10)
        .map(|n| (n.id.clone(), n.position))
        .collect();
    let mut step = 0.0;
    report(
        "Move 10 nodes: move_nodes",
        time(|| {
            step += 1.0;
            model.move_nodes(&moving, Point::new(step, 0.0));
        }),
    );
    assert_eq!(model.root().nodes().len(), root.len());
}

/// The link the connect timing makes: a `declare` node's value into an `add` node.
fn find_connection(model: &GraphModel) -> (String, String) {
    let root = model.root();
    let target = root
        .nodes()
        .iter()
        .find(|n| n.node_type == "add")
        .map(|n| n.id.clone())
        .expect("the fixture has an add node");
    ("root-0".to_owned(), target)
}

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../../../fixtures/perf/{name}.json"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Codegen and the shader hash on a warm model, as the editor runs them per edit.
fn codegen_timings(name: &str) {
    let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    resolve_everything(&model);
    let project = model.project();
    let resolver = model.resolver();
    let options = ShaderOptions {
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(project),
    };
    let graph = CodegenGraph { project, resolver };
    let plan = generate_render_plan(graph, &options).expect("the plan generates");

    let ignored = rustc_hash::FxHashSet::default();
    report(
        &format!("{name}: codegen (generate_render_plan)"),
        time(|| generate_render_plan(graph, &options)),
    );
    report(
        &format!("{name}: plan wire JSON (value)"),
        time(|| shader_graph::codegen::render_plan_wire_json(&plan)),
    );
    report(
        &format!("{name}: plan wire JSON (text)"),
        time(|| serde_json::to_string(&shader_graph::codegen::render_plan_wire_json(&plan))),
    );
    report(
        &format!("{name}: reachable_shader_hash"),
        time(|| reachable_shader_hash(project, model.assets(), &ignored)),
    );
    report(
        &format!("{name}: plan_uniforms"),
        time(|| plan_uniforms(&plan, project)),
    );
    let query = serde_json::from_value::<Query>(
        serde_json::json!({ "kind": "frameValueAnalysis", "args": { "path": [] } }),
    )
    .expect("the query parses");
    report(
        &format!("{name}: frameValueAnalysis query (cold analysis)"),
        time(|| model.query(&query).expect("the query answers")),
    );
}

/// Generates the demo's plan repeatedly, for a profiler to sample.
#[test]
#[ignore = "profiling loop, run in release"]
fn profile_codegen() {
    let name = std::env::var("PROFILE_FIXTURE").unwrap_or_else(|_| "demo".to_owned());
    let runs: usize = std::env::var("PROFILE_RUNS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(200);
    let project = GraphProject::from_json(&fixture(&name)).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    resolve_everything(&model);
    let options = ShaderOptions {
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
    };
    let graph = CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    let query = serde_json::from_value::<Query>(
        serde_json::json!({ "kind": "frameValueAnalysis", "args": { "path": [] } }),
    )
    .expect("the query parses");
    for _ in 0..runs {
        std::hint::black_box(generate_render_plan(graph, &options).expect("the plan generates"));
        if std::env::var_os("PROFILE_FVA").is_some() {
            std::hint::black_box(model.query(&query).expect("the query answers"));
        }
    }
}

/// Codegen alone, cold: a fresh model's first plan, nothing kept from an earlier one.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn codegen_cold_timings() {
    for name in ["demo", "large"] {
        let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
        let model = GraphModel::with_ids(project, IdSource::sequential());
        resolve_everything(&model);
        let options = ShaderOptions {
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: editable_scopes(model.project()),
        };
        let graph = CodegenGraph {
            project: model.project(),
            resolver: model.resolver(),
        };
        report(
            &format!("{name}: codegen, cold (generate_render_plan)"),
            time(|| generate_render_plan(graph, &options)),
        );
        let plan = generate_render_plan(graph, &options).expect("the plan generates");
        report(
            &format!(
                "{name}: frame program clone ({} steps)",
                plan.frame.steps.len()
            ),
            time(|| plan.frame.clone()),
        );
    }
}

/// Links from `declare` nodes into the operands of `add` and `mul` nodes near
/// the root's output, each into another node.
fn links_to_make(model: &GraphModel) -> Vec<shader_graph::graph::Connection> {
    let root = model.root();
    let sources: Vec<&str> = root
        .nodes()
        .iter()
        .filter(|n| n.node_type == "declare")
        .map(|n| n.id.as_str())
        .collect();
    let mut links = Vec::new();
    'find: for target in root
        .nodes()
        .iter()
        .rev()
        .filter(|n| n.node_type == "add" || n.node_type == "mul")
    {
        for source in &sources {
            let link = shader_graph::graph::Connection::new(
                *source,
                "value",
                target.id.clone(),
                "operands",
            );
            if model.is_valid_connection(&link) {
                links.push(link);
                if links.len() == 12 {
                    break 'find;
                }
                continue 'find;
            }
        }
    }
    assert!(links.len() > 8, "enough links to try");
    links
}

/// Makes a link, then the plan, then undoes it, over and over, for a profiler to sample.
#[test]
#[ignore = "profiling loop, run in release"]
fn profile_edit_plan() {
    let name = std::env::var("PROFILE_FIXTURE").unwrap_or_else(|_| "demo".to_owned());
    let runs: usize = std::env::var("PROFILE_RUNS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(200);
    let project = GraphProject::from_json(&fixture(&name)).expect("the fixture loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let options = ShaderOptions {
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
    };
    model.render_plan(&options).expect("the plan generates");
    let links = links_to_make(&model);
    for i in 0..runs {
        assert!(model.connect(links[i % links.len()].clone()));
        std::hint::black_box(model.render_plan(&options).expect("the plan generates"));
        model.undo();
        model.render_plan(&options).expect("the plan generates");
    }
}

/// The plan after a link is made, through the model, as the editor asks for
/// it: each run makes a link not made in the runs just before (so no plan
/// kept for undo matches), then undoes it, which is not timed. Then the same
/// link made and undone over and over, which plans kept for undo answer.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn codegen_after_an_edit_timings() {
    for name in ["demo", "large"] {
        let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let options = ShaderOptions {
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: editable_scopes(model.project()),
        };
        model.render_plan(&options).expect("the plan generates");
        let links = links_to_make(&model);
        let mut at = 0;
        let mut fresh = Vec::new();
        let mut repeated = Vec::new();
        for i in 0..(RUNS + WARM_UP) * 2 {
            let link = if i % 2 == 0 {
                at = (at + 1) % links.len();
                links[at].clone()
            } else {
                links[0].clone()
            };
            assert!(model.connect(link));
            let start = Instant::now();
            std::hint::black_box(model.render_plan(&options).expect("the plan generates"));
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            if i >= WARM_UP * 2 {
                if i % 2 == 0 {
                    fresh.push(ms)
                } else {
                    repeated.push(ms)
                }
            }
            model.undo();
            model.render_plan(&options).expect("the plan generates");
            // The editor is idle between edits: the plan the cache let go of is dropped then.
            model.release_retired_plan();
        }
        report(
            &format!("{name}: plan after a new link (model.render_plan)"),
            fresh,
        );
        report(&format!("{name}: plan after a link made before"), repeated);
    }
}

#[test]
#[ignore = "timing, run in release with --nocapture"]
fn codegen_and_hash_timings() {
    codegen_timings("demo");
    codegen_timings("large");
}

/// Evaluating the frame values every pass of the plan reads, once per pass,
/// as the runtime does each frame. What's the same for the whole frame is
/// computed by the first pass only.
fn frame_value_timings(name: &str) {
    use shader_graph::frame::{
        FrameEnv, FrameRef, frame_source_values, locate_value, loop_bodies, lower_frame,
    };
    use shader_graph::passes::Size;
    let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let options = ShaderOptions {
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
    };
    let graph = CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    let plan = generate_render_plan(graph, &options).expect("the plan generates");
    let passes: Vec<Vec<FrameRef>> = plan
        .flat_passes()
        .iter()
        .map(|p| p.program.frame_value_refs().values().cloned().collect())
        .collect();
    let bodies = loop_bodies(&plan.frame);
    let compiled = lower_frame(&plan.frame, &bodies).expect("the program compiles");
    let mut run = compiled.run_state();
    let located: Vec<Vec<_>> = passes
        .iter()
        .map(|refs| {
            refs.iter()
                .map(|r| locate_value(&compiled, r).expect("a value outside loops"))
                .collect()
        })
        .collect();
    let schedules: Vec<_> = located.iter().map(|refs| compiled.schedule(refs)).collect();
    let size = Size::new(1600, 1000);
    let mut frame = 0.0;
    let mut sum = 0.0;
    report(
        &format!("{name}: frame values, compiled"),
        time(|| {
            frame += 1.0;
            let env = FrameEnv {
                time: frame / 60.0,
                delta: 1.0 / 60.0,
                frame,
                canvas: size,
                pass_size: size,
                ..FrameEnv::default()
            };
            let sources = frame_source_values(&compiled, &env);
            for (i, schedule) in schedules.iter().enumerate() {
                compiled.run(&mut run, &sources, i == 0, schedule, |_, v| {
                    sum += v.first().copied().unwrap_or(0.0);
                });
            }
        }),
    );
    std::hint::black_box(sum);
}

#[test]
#[ignore = "timing, run in release with --nocapture"]
fn frame_value_evaluation_timings() {
    frame_value_timings("demo");
    frame_value_timings("large");
}

/// What the editor runs after a value edit and after a move, step by step,
/// through the JSON commands and queries the WebAssembly bindings take.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn editor_steps_after_an_edit() {
    use serde_json::{Value, json};

    fn timed(steps: &mut BTreeMap<String, Vec<f64>>, name: String, op: impl FnOnce()) {
        let start = Instant::now();
        op();
        steps
            .entry(name)
            .or_default()
            .push(start.elapsed().as_secs_f64() * 1000.0);
    }

    let project = GraphProject::from_json(&large_json()).expect("the fixture loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let root = model.root();
    let declare = root
        .nodes()
        .iter()
        .find(|n| n.node_type == "declare")
        .expect("a declare")
        .id
        .clone();
    let moved: serde_json::Map<String, Value> = root
        .nodes()
        .iter()
        .filter(|n| ["add", "mul", "sin"].contains(&n.node_type.as_str()))
        .take(10)
        .map(|n| {
            (
                n.id.clone(),
                json!({ "x": n.position.x, "y": n.position.y }),
            )
        })
        .collect();
    let query = |model: &GraphModel, kind: &str, args: Value| {
        let query = parse_query(kind, args);
        model.query_text(&query).expect("the query answers")
    };
    let scopes: Value =
        serde_json::from_str(&query(&model, "editableScopes", Value::Null)).expect("scopes parse");
    let options = json!({ "uniformScopes": scopes });
    let reads = [
        (
            "zoneAnalysis",
            json!({ "document": { "definition": ROOT_ID } }),
        ),
        ("unavailableLinks", json!({ "path": [] })),
        ("editableScopes", Value::Null),
        ("reachableShaderHash", json!({})),
        ("planShaderHash", json!({ "options": options })),
        ("planUniformChanges", json!({ "options": options })),
    ];
    query(&model, "renderPlan", json!({ "options": options }));

    let mut steps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for i in 0..RUNS {
        let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
        let edits = [
            (
                "value edit",
                json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": 0.5 + 0.25 * sign } }),
            ),
            (
                "move",
                json!({ "kind": "moveNodes", "args": { "from": moved, "offset": { "x": 10.0 * sign, "y": 0 } } }),
            ),
        ];
        for (edit, command) in edits {
            timed(&mut steps, format!("{edit}: apply"), || {
                let command: shader_graph::graph::Command =
                    serde_json::from_value(command).expect("a command");
                let applied = model.apply(&command).expect("applies");
                std::hint::black_box(applied.to_json_text().expect("serialises"));
            });
            for (kind, args) in &reads {
                timed(&mut steps, format!("{edit}: {kind}"), || {
                    std::hint::black_box(query(&model, kind, args.clone()));
                });
            }
        }
    }
    for (name, samples) in steps {
        report(&name, samples);
    }
}

/// A query from its kind and named arguments; `Null` args is a query without any.
fn parse_query(kind: &str, args: Value) -> Query {
    let mut query = json!({ "kind": kind });
    if !args.is_null() {
        query["args"] = args;
    }
    serde_json::from_value(query).expect("the query parses")
}

/// Times `$e` into `$steps` under `$name` when `$on`, and yields its value.
macro_rules! lap {
    ($steps:expr, $on:expr, $name:expr, $e:expr) => {{
        let start = Instant::now();
        let value = std::hint::black_box($e);
        if $on {
            $steps
                .entry($name.to_owned())
                .or_default()
                .push(start.elapsed().as_secs_f64() * 1000.0);
        }
        value
    }};
}

/// The steps the editor's recompute runs after an edit, each timed into `steps` when `on`.
fn recompute_steps(
    model: &GraphModel,
    options: &ShaderOptions,
    ignored: &rustc_hash::FxHashSet<String>,
    steps: &mut BTreeMap<String, Vec<f64>>,
    on: bool,
) {
    let root = model.root();
    lap!(steps, on, "root types", root_types(model));
    lap!(steps, on, "zone_analysis (root)", model.zone_analysis(root));
    lap!(
        steps,
        on,
        "frame_analysis (root)",
        model.frame_analysis(root)
    );
    lap!(
        steps,
        on,
        "unavailable_links (root)",
        model.unavailable_links(ROOT_ID, &[])
    );
    lap!(
        steps,
        on,
        "editable_scopes",
        editable_scopes(model.project())
    );
    // Once per link the root draws: each edge's view asks for its target's hidden inputs.
    let targets: Vec<&str> = root.edges().iter().map(|e| e.target.as_str()).collect();
    lap!(
        steps,
        on,
        "hidden_inputs, once per root link",
        for target in &targets {
            std::hint::black_box(model.hidden_inputs(target));
        }
    );
    lap!(
        steps,
        on,
        "reachable_shader_hash",
        reachable_shader_hash(model.project(), model.assets(), ignored)
    );
    lap!(
        steps,
        on,
        "plan_shader_hash",
        model.plan_shader_hash(options).expect("hashes")
    );
}

/// Adding, then removing, a `sin` node no link touches: `apply` alone, then
/// the editor's recompute steps after it, then the project-wide passes an
/// edit runs inside `apply`. Undo is not timed. An unlinked node can't change
/// the shader, so the hash should be the same before and after the add.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn unlinked_node_edit_timings() {
    let ignored = rustc_hash::FxHashSet::default();
    for name in ["demo", "large"] {
        let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        resolve_everything(&model);
        let options = ShaderOptions {
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: editable_scopes(model.project()),
        };
        model.render_plan(&options).expect("the plan generates");
        let hash_before = reachable_shader_hash(model.project(), model.assets(), &ignored);
        println!("{name}: {} links in the root", model.root().edges().len());

        let add: Command = serde_json::from_value(json!({
            "kind": "addNode",
            "args": { "nodeType": "sin", "position": { "x": 0, "y": 0 } }
        }))
        .expect("a command");
        let mut add_steps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for i in 0..RUNS + WARM_UP {
            let on = i >= WARM_UP;
            lap!(
                add_steps,
                on,
                "apply addNode",
                model.apply(&add).expect("applies")
            );
            if i == 0 {
                assert_eq!(
                    hash_before,
                    reachable_shader_hash(model.project(), model.assets(), &ignored),
                    "an unlinked node leaves the shader hash alone"
                );
            }
            recompute_steps(&model, &options, &ignored, &mut add_steps, on);
            model.undo();
        }

        let id = model
            .apply(&add)
            .expect("applies")
            .result
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let remove: Command = serde_json::from_value(json!({
            "kind": "deleteNodes",
            "args": { "nodeIds": [id] }
        }))
        .expect("a command");
        let mut remove_steps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for i in 0..RUNS + WARM_UP {
            let on = i >= WARM_UP;
            lap!(
                remove_steps,
                on,
                "apply deleteNodes",
                model.apply(&remove).expect("applies")
            );
            recompute_steps(&model, &options, &ignored, &mut remove_steps, on);
            model.undo();
        }

        // The project-wide passes an edit runs, on copies, so the clone's cost is shown too.
        let copy = model.project().clone();
        let mut clone_only = Vec::new();
        let mut reindex = Vec::new();
        let mut register = Vec::new();
        for _ in 0..RUNS + WARM_UP {
            let start = Instant::now();
            let mut project = copy.clone();
            clone_only.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Instant::now();
            project.reindex();
            reindex.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Instant::now();
            shader_graph::library::register(&mut project);
            register.push(start.elapsed().as_secs_f64() * 1000.0);
        }

        println!("== {name}: unlinked sin node ==");
        for (label, steps) in [("add", add_steps), ("remove", remove_steps)] {
            for (step, samples) in steps {
                report(&format!("{name}: {label}: {step}"), samples);
            }
        }
        report(
            &format!("{name}: copy of the project (cost of the copy below)"),
            clone_only,
        );
        report(&format!("{name}: project.reindex (on a copy)"), reindex);
        report(&format!("{name}: library::register (on a copy)"), register);
    }
}

/// `renders` on a fresh analysis, as hovering a pass label asks for it, on the default scene.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn pass_renders_timings() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/scenes/default.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let project = GraphProject::from_json(&text).expect("the scene loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    resolve_everything(&model);
    println!(
        "| {:<60} | {:>10} | {:>10} |",
        "Measurement (ms)", "median", "p95"
    );
    report(
        "PassAnalysis::renders (default scene, fresh analysis)",
        time(|| model.pass_analysis().renders()),
    );
}

/// The CPU reference on `fixtures/perf/large.json`: the colour of the root's frag output
/// at every pixel of a 256 by 256 canvas, per run.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn large_project_cpu_reference_pixels() {
    const SIDE: usize = 256;
    const CPU_RUNS: usize = 5;
    let project = GraphProject::from_json(&large_json()).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let output = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "frag-output")
        .map(|n| n.id.clone())
        .expect("the fixture has a frag output");
    let edge = model
        .root()
        .edges_into(&output)
        .find(|e| e.target_handle == "color")
        .expect("the frag output has a link into its color");
    let options = EvalOptions {
        resolution: [SIDE as f64, SIDE as f64],
        ..EvalOptions::default()
    };
    let pixels: Vec<[f64; 2]> = (0..SIDE)
        .flat_map(|y| {
            (0..SIDE).map(move |x| {
                [
                    (x as f64 + 0.5) / SIDE as f64,
                    1.0 - (y as f64 + 0.5) / SIDE as f64,
                ]
            })
        })
        .collect();
    let mut samples = Vec::with_capacity(CPU_RUNS);
    for _ in 0..CPU_RUNS {
        let start = Instant::now();
        std::hint::black_box(
            model
                .cpu_evaluate_pixels(&edge.source, &edge.source_handle, &options, &pixels)
                .expect("the reference evaluates"),
        );
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "large.json, {SIDE}x{SIDE} CPU reference: median {:.1} ms, min {:.1} ms over {CPU_RUNS} runs",
        samples[samples.len() / 2],
        samples[0]
    );
}

/// The median and the quartiles of `samples`, in milliseconds.
fn quartiles(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    let at = |q: usize| samples[(samples.len() * q / 100).min(samples.len() - 1)];
    println!(
        "| {name:<64} | {:>9.3} | {:>9.3} | {:>9.3} |",
        at(50),
        at(25),
        at(75)
    );
}

/// What a value edit, a new link and a layout cost, split into the steps the editor takes, as
/// median, first and third quartile over 30 runs. The queries are those the editor asks the core
/// after a content change.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn edit_step_timings() {
    let json_command =
        |value: Value| -> Command { serde_json::from_value(value).expect("a command") };
    println!(
        "| {:<64} | {:>9} | {:>9} | {:>9} |",
        "Step (ms)", "median", "q1", "q3"
    );
    for name in ["demo", "large"] {
        let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let options = ShaderOptions {
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: editable_scopes(model.project()),
        };
        model.render_plan(&options).expect("the plan generates");
        let declare = model
            .root()
            .nodes()
            .iter()
            .find(|n| n.node_type == "declare")
            .expect("a declare")
            .id
            .clone();
        let analyses = [
            ("passLinks", json!({ "path": [] })),
            ("frameValueAnalysis", json!({ "path": [] })),
            ("hiddenInputs", json!({ "path": [] })),
        ];
        let mut steps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for i in 0..RUNS + WARM_UP {
            let on = i >= WARM_UP;
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let command = json_command(json!({
                "kind": "setInputValue",
                "args": { "nodeId": declare, "input": "x", "value": 0.5 + 0.25 * sign }
            }));
            let base = lap!(steps, on, "tick: patch_base", model.patch_base());
            let applied = lap!(steps, on, "tick: apply (command, snapshot, patch)", {
                model.apply(&command).expect("applies")
            });
            lap!(
                steps,
                on,
                "tick: patch_from, again",
                model.patch_from(&base)
            );
            lap!(
                steps,
                on,
                "tick: patch to JSON text",
                applied.to_json_text().expect("serialises")
            );
            for (kind, args) in &analyses {
                lap!(steps, on, format!("tick: query {kind}"), {
                    model
                        .query_text(&parse_query(kind, args.clone()))
                        .expect("answers")
                });
            }
        }
        for (step, samples) in steps {
            quartiles(&format!("{name}: {step}"), samples);
        }

        // A new link each run, then undone.
        let links = links_to_make(&model);
        let mut steps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for i in 0..RUNS + WARM_UP {
            let on = i >= WARM_UP;
            let link = &links[i % links.len()];
            let command = json_command(json!({
                "kind": "connect",
                "args": { "connection": {
                    "source": link.source, "sourceHandle": link.source_handle,
                    "target": link.target, "targetHandle": link.target_handle
                } }
            }));
            let applied = lap!(
                steps,
                on,
                "link: apply",
                model.apply(&command).expect("applies")
            );
            lap!(
                steps,
                on,
                "link: patch to JSON text",
                applied.to_json_text().expect("serialises")
            );
            for (kind, args) in &analyses {
                lap!(steps, on, format!("link: query {kind}"), {
                    model
                        .query_text(&parse_query(kind, args.clone()))
                        .expect("answers")
                });
            }
            lap!(
                steps,
                on,
                "link: render_plan",
                model.render_plan(&options).expect("the plan generates")
            );
            model.undo();
            model.render_plan(&options).expect("the plan generates");
        }
        for (step, samples) in steps {
            quartiles(&format!("{name}: {step}"), samples);
        }

        // Asking for a layout: the ELK graphs of the root, before the engine runs.
        let layout = json_command(json!({ "kind": "layoutDocument", "args": {} }));
        let mut steps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for i in 0..RUNS + WARM_UP {
            let on = i >= WARM_UP;
            lap!(steps, on, "layout: model clone", model.clone());
            lap!(
                steps,
                on,
                "layout: layout_graphs (Ask)",
                model.layout_graphs(&layout).expect("asks")
            );
        }
        for (step, samples) in steps {
            quartiles(&format!("{name}: {step}"), samples);
        }
    }
}

/// Asks one query over and over, for a profiler to sample.
#[test]
#[ignore = "profiling loop, run in release"]
fn profile_query() {
    let name = std::env::var("PROFILE_FIXTURE").unwrap_or_else(|_| "demo".to_owned());
    let kind = std::env::var("PROFILE_QUERY").unwrap_or_else(|_| "frameValueAnalysis".to_owned());
    let runs: usize = std::env::var("PROFILE_RUNS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(300);
    let project = GraphProject::from_json(&fixture(&name)).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query = parse_query(&kind, json!({ "path": [] }));
    for _ in 0..runs {
        std::hint::black_box(model.query_text(&query).expect("answers"));
    }
}

/// Value edits through `apply`, over and over, for a profiler to sample.
#[test]
#[ignore = "profiling loop, run in release"]
fn profile_ticks() {
    let name = std::env::var("PROFILE_FIXTURE").unwrap_or_else(|_| "large".to_owned());
    let runs: usize = std::env::var("PROFILE_RUNS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(5000);
    let project = GraphProject::from_json(&fixture(&name)).expect("the fixture loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let declare = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "declare")
        .expect("a declare")
        .id
        .clone();
    for i in 0..runs {
        let command: Command = serde_json::from_value(json!({
            "kind": "setInputValue",
            "args": { "nodeId": declare, "input": "x", "value": 0.25 + (i % 2) as f64 * 0.5 }
        }))
        .expect("a command");
        std::hint::black_box(
            model
                .apply(&command)
                .expect("applies")
                .to_json_text()
                .expect("json"),
        );
    }
}

/// A layout asked for over and over, for a profiler to sample.
#[test]
#[ignore = "profiling loop, run in release"]
fn profile_layout() {
    let name = std::env::var("PROFILE_FIXTURE").unwrap_or_else(|_| "large".to_owned());
    let runs: usize = std::env::var("PROFILE_RUNS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(100);
    let project = GraphProject::from_json(&fixture(&name)).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let layout: Command =
        serde_json::from_value(json!({ "kind": "layoutDocument", "args": {} })).expect("a command");
    for _ in 0..runs {
        std::hint::black_box(model.layout_graphs(&layout).expect("asks"));
    }
}

/// What lowering the frame program costs after a new link, as the editor asks for it: each run
/// lowers the plan of a link not made in the runs just before, taking up from the plan before
/// it (lowered too), then undoes it. Beside it the parts of lowering, timed on their own.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn lowering_after_a_link_timings() {
    for name in ["demo", "large"] {
        let project = GraphProject::from_json(&fixture(name)).expect("the fixture loads");
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let options = ShaderOptions {
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: editable_scopes(model.project()),
        };
        let first = model.render_plan(&options).expect("the plan generates");
        first.lowered_frame().expect("lowers");
        let links = links_to_make(&model);
        let (mut lower, mut reuse, mut bodies, mut fresh) = (vec![], vec![], vec![], vec![]);
        let mut steps = 0;
        for i in 0..RUNS + WARM_UP {
            assert!(model.connect(links[i % links.len()].clone()));
            let plan = model.render_plan(&options).expect("the plan generates");
            let start = Instant::now();
            let lowered = plan.lowered_frame().expect("lowers");
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            if i >= WARM_UP {
                lower.push(ms);
                let program = &plan.plan.frame;
                steps = program.steps.len();
                let start = Instant::now();
                let b = std::hint::black_box(shader_graph::frame::loop_bodies(program));
                bodies.push(start.elapsed().as_secs_f64() * 1000.0);
                let start = Instant::now();
                std::hint::black_box(shader_graph::frame::frame_reuse(program, &b));
                reuse.push(start.elapsed().as_secs_f64() * 1000.0);
                let start = Instant::now();
                std::hint::black_box(
                    shader_graph::frame::lower_frame(program, &b).expect("lowers"),
                );
                fresh.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            drop(lowered);
            model.undo();
            model
                .render_plan(&options)
                .expect("the plan generates")
                .lowered_frame()
                .expect("lowers");
        }
        println!("{name}: {steps} steps");
        report(&format!("{name}: lowered_frame after a link"), lower);
        report(&format!("{name}: loop_bodies"), bodies);
        report(&format!("{name}: frame_reuse"), reuse);
        report(&format!("{name}: lower_frame, fresh"), fresh);
    }
}

//! Timings of the model on `fixtures/perf/large.json`, to set against the
//! TypeScript core's table in `docs/plans/perf-baselines.md`. Ignored by
//! default; run with `cargo test --release -p shader-graph --test perf -- --ignored --nocapture`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use shader_graph::graph::{GraphModel, GraphProject, IdSource, Point, ROOT_ID};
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

/// Types of every node of the root document, as the editor reads them after an edit.
fn root_types(model: &GraphModel) -> usize {
    model
        .resolver()
        .compute_all(model.project(), ROOT_ID, &TypeBindings::new())
        .len()
}

/// Types of every node of every document, as the TS model's cache holds them.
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
    println!("| {:<60} | {:>10} | {:>10} |", "Measurement (ms)", "median", "p95");

    report(
        "Load (from_json + model + types of every node)",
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

    let root = model.root().nodes.clone();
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
    assert_eq!(model.root().nodes.len(), root.len());
}

/// The link the connect timing makes: a `declare` node's value into an `add` node.
fn find_connection(model: &GraphModel) -> (String, String) {
    let root = model.root();
    let target = root
        .nodes
        .iter()
        .find(|n| n.node_type == "add")
        .map(|n| n.id.clone())
        .expect("the fixture has an add node");
    ("root-0".to_owned(), target)
}

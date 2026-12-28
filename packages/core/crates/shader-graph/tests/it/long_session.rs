//! Long editing sessions on `fixtures/perf/large.json`: an edit and the
//! reads the editor makes after it, repeated, must not get slower, and the
//! model's caches must not keep growing. Run with `LONG_SESSION_TRACE=1` and
//! `--nocapture` for each iteration's time.

use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{CacheSizes, GraphModel, GraphProject, IdSource};

fn large_model() -> GraphModel {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/perf/large.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    GraphModel::with_ids(
        GraphProject::from_json(&text).expect("the fixture loads"),
        IdSource::sequential(),
    )
}

fn query(model: &GraphModel, kind: &str, args: Value) -> String {
    let query = parse_query(kind, args);
    model.query_text(&query).expect("the query answers")
}

/// What the editor reads after an edit: the hashes, and the plan or its uniforms.
fn editor_reads(model: &GraphModel) {
    let scopes: Value =
        serde_json::from_str(&query(model, "editableScopes", Value::Null)).expect("scopes parse");
    let options = json!({ "options": { "uniformScopes": scopes } });
    query(model, "reachableShaderHash", json!({}));
    query(model, "planShaderHash", options.clone());
    query(model, "planUniforms", options.clone());
    query(model, "planUniformChanges", options.clone());
    query(model, "renderPlan", options);
}

/// The time of the quick runs, a quarter in: a run the machine holds up counts for nothing.
fn quick(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 4]
}

/// Runs `step` `runs` times, then checks it takes no longer than on a model just opened, and that
/// the caches stopped growing once `settled` runs were done. The two models take turns, so that
/// whatever else the machine does slows both.
fn session(name: &str, runs: usize, settled: usize, mut step: impl FnMut(&mut GraphModel, usize)) {
    const WARM: usize = 3;
    const TURNS: usize = 20;
    let mut timed = |model: &mut GraphModel, i: usize| {
        let start = Instant::now();
        step(model, i);
        start.elapsed().as_secs_f64() * 1000.0
    };
    let mut model = large_model();
    let mut samples = Vec::with_capacity(runs);
    let mut sizes = CacheSizes::default();
    for i in 0..runs {
        samples.push(timed(&mut model, i));
        if i + 1 == settled {
            sizes = model.cache_sizes();
        }
    }
    let end = model.cache_sizes();
    let mut fresh = large_model();
    for i in 0..WARM {
        timed(&mut fresh, i);
    }
    let (first, last): (Vec<f64>, Vec<f64>) = (runs..runs + TURNS)
        .map(|i| (timed(&mut fresh, i), timed(&mut model, i)))
        .unzip();
    let (first, last) = (quick(&first), quick(&last));
    println!("{name}: a fresh model {first:.2} ms, after {runs} runs {last:.2} ms, {end:?}");
    if std::env::var_os("LONG_SESSION_TRACE").is_some() {
        for (i, ms) in samples.iter().enumerate() {
            println!("  {i:>4} {ms:>8.2}");
        }
    }
    assert!(
        last <= 1.5 * first,
        "{name}: a run took {last:.2} ms after {runs} runs, {first:.2} ms on a fresh model"
    );
    assert!(
        within(end, sizes),
        "{name}: the caches grew after run {settled}: {sizes:?} to {end:?}"
    );
}

/// Whether no cache of `end` holds more than `settled`'s, but for what's
/// pruned only once there's enough of it.
fn within(end: CacheSizes, settled: CacheSizes) -> bool {
    let slack = 128;
    let fields = |s: CacheSizes| {
        [
            s.resolved_types,
            s.identities,
            s.zone_analyses,
            s.group_handles,
            s.group_descriptors,
            s.removed_nodes,
            s.removed_edges,
            s.index,
            s.history,
            s.snapshot_docs,
            s.plan_steps,
        ]
    };
    fields(end)
        .iter()
        .zip(fields(settled))
        .all(|(end, settled)| *end <= settled + slack)
}

/// Release builds run the full sessions; debug builds, short ones.
fn runs(release: usize) -> usize {
    if cfg!(debug_assertions) {
        release / 10
    } else {
        release
    }
}

/// In one test, so that no session's timings share the machine with another's.
#[test]
fn long_sessions_stay_fast_and_bounded() {
    let add = large_model()
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "add")
        .map(|n| n.id.clone())
        .expect("the fixture has an add node");
    let connect = command(json!({ "kind": "connect", "args": { "connection": {
        "source": "root-0", "sourceHandle": "value", "target": add, "targetHandle": "operands",
    } } }));
    let undo = command(json!({ "kind": "undo" }));
    let n = runs(200);
    session("connect, undo", n, n / 10, |model, _| {
        model.apply(&connect).expect("connects");
        editor_reads(model);
        model.apply(&undo).expect("undoes");
        editor_reads(model);
    });

    // Every edit is a history step, so the caches settle once the history is full.
    let n = runs(1000);
    session("value edits", n, n.min(250), |model, i| {
        let value = command(
            json!({ "kind": "setInputValue", "args": { "nodeId": "root-0", "input": "x", "value": i as f64 * 0.5 } }),
        );
        model.apply(&value).expect("sets the value");
        editor_reads(model);
    });

    let moving: serde_json::Map<String, Value> = large_model()
        .root()
        .nodes()
        .iter()
        .filter(|n| n.id.starts_with("root-"))
        .take(10)
        .map(|n| {
            (
                n.id.clone(),
                json!({ "x": n.position.x, "y": n.position.y }),
            )
        })
        .collect();
    session("moves", n, n.min(250), |model, i| {
        let moved = command(
            json!({ "kind": "moveNodes", "args": { "from": moving, "offset": { "x": i as f64, "y": 0 } } }),
        );
        model.apply(&moved).expect("moves");
        editor_reads(model);
    });
}

fn command(value: Value) -> shader_graph::graph::Command {
    serde_json::from_value(value).expect("a command")
}

/// A query from its kind and named arguments; `Null` args is a query without any.
fn parse_query(kind: &str, args: Value) -> Query {
    let mut query = json!({ "kind": kind });
    if !args.is_null() {
        query["args"] = args;
    }
    serde_json::from_value(query).expect("the query parses")
}

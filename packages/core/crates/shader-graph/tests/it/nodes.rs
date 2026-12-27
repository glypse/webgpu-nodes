//! The agreement tables in `fixtures/nodes`, each case on the CPU evaluator.
//! The projects come from `shader_graph::node_tables`, which the browser runs
//! too. Sweeps are GPU-against-CPU checks and are run by player-wgpu's tests.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::GraphModel;
use shader_graph::library;
use shader_graph::node_tables::{self, Exact, NodeFixture, NodeTable, Tolerance};
use shader_graph::nodes::registered_nodes;

const SUBJECT: &str = "subject";

fn tables_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/nodes")
}

fn load_tables() -> Vec<(String, NodeTable)> {
    let mut files: Vec<PathBuf> = fs::read_dir(tables_dir())
        .expect("fixtures/nodes is there")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let text = fs::read_to_string(&path).expect("a table reads");
            let table = node_tables::parse(&text)
                .unwrap_or_else(|e| panic!("{} isn't a node table: {e}", path.display()));
            (name, table)
        })
        .collect()
}

/// Within the case's tolerance, or bitwise equality without one (NaN equals NaN, -0 is distinct).
fn matches(actual: f64, expected: f64, tolerance: Option<Tolerance>) -> bool {
    if (actual.is_nan() && expected.is_nan()) || actual.to_bits() == expected.to_bits() {
        return true;
    }
    let Some(tol) = tolerance else { return false };
    if !actual.is_finite() || !expected.is_finite() {
        return false;
    }
    let off = (actual - expected).abs();
    off <= tol.abs || off <= tol.rel * expected.abs()
}

fn mismatches(actual: &[f64], expected: &[Exact], tolerance: Option<Tolerance>) -> Vec<String> {
    if actual.len() != expected.len() {
        return vec![format!(
            "{} components for {} expected",
            actual.len(),
            expected.len()
        )];
    }
    actual
        .iter()
        .zip(expected)
        .enumerate()
        .filter_map(|(i, (a, e))| {
            let want = e.value();
            (!matches(*a, want, tolerance)).then(|| format!("component {i}: {a}, expected {want}"))
        })
        .collect()
}

/// Builds and evaluates one case, returning the mismatches (empty on a pass).
fn run_case(fixture: &NodeFixture) -> Result<Vec<String>, String> {
    let expect = fixture
        .expect
        .as_ref()
        .ok_or("a sweep has no CPU expectation")?;
    let model = GraphModel::new(fixture.project.clone());
    let options = EvalOptions {
        color_space: expect.color_space,
        ..EvalOptions::default()
    };
    let actual = evaluate_with(&model, SUBJECT, &expect.output, &options, [0.5, 0.5])
        .map_err(|e| format!("evaluation failed: {e}"))?;
    Ok(mismatches(&actual, &expect.values, expect.tolerance))
}

#[test]
fn node_tables_pass_on_the_cpu() {
    let tables = load_tables();
    let files: BTreeSet<&str> = tables.iter().map(|(name, _)| name.as_str()).collect();

    let mut problems: Vec<String> = Vec::new();
    for node_type in registered_nodes().iter().map(|d| d.type_id.as_str()) {
        if !files.contains(node_type) {
            problems.push(format!("no table for the node \"{node_type}\""));
        }
    }
    for entry in library::entries() {
        if !files.contains(entry.id.as_str()) {
            problems.push(format!("no table for the group \"{}\"", entry.id));
        }
    }

    let mut report: Vec<String> = Vec::new();
    let mut failing_tables = 0usize;
    let mut passing_tables = 0usize;
    let mut skipped_tables = 0usize;
    for (name, table) in &tables {
        if table.node != *name {
            problems.push(format!("{name}.json names the node \"{}\"", table.node));
        }
        if let Some(reason) = &table.skip {
            skipped_tables += 1;
            report.push(format!("SKIP {name}: {reason}"));
            if !table.cases.is_empty() || !table.sweeps.is_empty() {
                problems.push(format!("{name} is skipped but has cases or sweeps"));
            }
            continue;
        }
        let fixtures = match node_tables::expand(table) {
            Ok(fixtures) => fixtures,
            Err(error) => {
                problems.push(format!("{name}: {error}"));
                continue;
            }
        };
        let mut table_failures: Vec<String> = Vec::new();
        for fixture in fixtures.iter().filter(|f| f.expect.is_some()) {
            for reason in [&fixture.backends.webgpu, &fixture.backends.webgl2]
                .into_iter()
                .flatten()
            {
                if reason.trim().is_empty() {
                    problems.push(format!("{} has an empty backend exemption", fixture.name));
                }
            }
            match run_case(fixture) {
                Ok(found) if found.is_empty() => {}
                Ok(found) => table_failures.push(format!("{}: {}", fixture.name, found.join("; "))),
                Err(error) => table_failures.push(format!("{}: {error}", fixture.name)),
            }
        }
        if table_failures.is_empty() {
            passing_tables += 1;
            report.push(format!("PASS {name} ({} cases)", table.cases.len()));
        } else {
            failing_tables += 1;
            report.push(format!(
                "FAIL {name} ({} of {} cases)",
                table_failures.len(),
                table.cases.len()
            ));
            problems.extend(table_failures.into_iter().map(|f| format!("  {f}")));
        }
    }

    eprintln!("{}", report.join("\n"));
    eprintln!(
        "node tables: {passing_tables} passing, {failing_tables} failing, {skipped_tables} skipped"
    );
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

fn chain_node(id: &str, node_type: &str, data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "id": id, "type": node_type, "data": data, "position": { "x": 0, "y": 0 } })
}

fn chain_edge(
    source: &str,
    source_handle: &str,
    target: &str,
    target_handle: &str,
) -> serde_json::Value {
    serde_json::json!({
        "id": format!("{source}.{source_handle}->{target}.{target_handle}"),
        "source": source,
        "sourceHandle": source_handle,
        "target": target,
        "targetHandle": target_handle,
    })
}

/// A chain as long as a large graph's: evaluating its end must not
/// recurse once per link (the default test thread's stack is small).
#[test]
fn a_chain_of_twenty_thousand_links_evaluates() {
    use serde_json::json;
    const LINKS: usize = 20_000;
    let mut nodes = vec![chain_node("out", "frag-output", json!({}))];
    let mut edges = Vec::new();
    nodes.push(chain_node(
        "n0",
        "declare",
        json!({ "types": { "declare": "f32" }, "values": { "x": 1 } }),
    ));
    for i in 1..=LINKS {
        nodes.push(chain_node(&format!("n{i}"), "add", json!({})));
        edges.push(chain_edge(
            &format!("n{}", i - 1),
            if i == 1 { "value" } else { "result" },
            &format!("n{i}"),
            "operands",
        ));
    }
    let last = format!("n{LINKS}");
    edges.push(chain_edge(&last, "result", "out", "color"));
    let project = serde_json::from_value(json!({
        "definitions": { shader_graph::graph::ROOT_ID: { "nodes": nodes, "edges": edges } }
    }))
    .expect("the chain parses");
    let model = GraphModel::new(project);
    let value = evaluate_with(&model, &last, "result", &EvalOptions::default(), [0.5, 0.5])
        .expect("the chain evaluates");
    // Each add has the one operand before it, so the value passes down unchanged.
    assert_eq!(value, vec![1.0]);
}

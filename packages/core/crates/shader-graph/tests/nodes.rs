//! The agreement tables in `fixtures/nodes`, each case on the CPU evaluator.
//! Each case is built into a project and its result compared with the table's
//! expectation. Sweeps are GPU-against-CPU checks and are not run here.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::{ColorSpace, GraphModel, GraphProject, GroupSide, ROOT_ID};
use shader_graph::library::{self, LibraryEntry};
use shader_graph::nodes::registered_nodes;
use shader_graph::types::{HandleType, InputValue, ScalarKind, ScalarValue, WgslType};

const SUBJECT: &str = "subject";
const CHANNELS: [&str; 4] = ["x", "y", "z", "w"];

#[derive(Deserialize, Clone, Copy)]
struct Tolerance {
    abs: f64,
    #[serde(default)]
    rel: f64,
}

/// A number JSON can't always hold: `"NaN"`, `"Infinity"`, `"-Infinity"` or `"-0"`.
#[derive(Deserialize, Clone)]
#[serde(untagged)]
enum Exact {
    Number(f64),
    Text(String),
}

impl Exact {
    fn value(&self) -> f64 {
        match self {
            Exact::Number(n) => *n,
            Exact::Text(t) => match t.as_str() {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                "-0" => -0.0,
                other => panic!("\"{other}\" isn't an exact number"),
            },
        }
    }
}

/// The node data a case sets on the node under test.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Setup {
    types: Option<Map<String, Value>>,
    settings: Option<Map<String, Value>>,
    values: Option<Map<String, Value>>,
    data: Option<Map<String, Value>>,
    color_space: Option<ColorSpace>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    #[serde(flatten)]
    setup: Setup,
    note: Option<String>,
    inputs: BTreeMap<String, Vec<Vec<Exact>>>,
    output: String,
    expect: Vec<Exact>,
    tolerance: Option<Tolerance>,
    /// Backends that don't check this case, with why. The CPU still checks it.
    #[serde(default)]
    backends: Backends,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Backends {
    webgpu: Option<String>,
    webgl2: Option<String>,
}

#[derive(Deserialize)]
struct Table {
    node: String,
    skip: Option<String>,
    #[serde(default)]
    cases: Vec<Case>,
    /// Sweeps are GPU checks, not run here.
    #[serde(default)]
    sweeps: Vec<Value>,
}

fn tables_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/nodes")
}

fn load_tables() -> Vec<(String, Table)> {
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
            let table: Table = serde_json::from_str(&text)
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

/// The id of the boundary socket labelled `label`.
fn library_handle(entry: &LibraryEntry, side: GroupSide, label: &str) -> Result<String, String> {
    entry
        .definition
        .interface(side)
        .iter()
        .find(|h| h.label == label)
        .map(|h| h.id.clone())
        .ok_or_else(|| format!("no {side:?} handle \"{label}\" in \"{}\"", entry.id))
}

/// The type variable of the socket labelled `label`: the key a group's `types` use.
fn type_variable_of(entry: &LibraryEntry, label: &str) -> Result<String, String> {
    for side in [GroupSide::Input, GroupSide::Output] {
        for socket in entry.definition.interface(side) {
            if let (true, HandleType::Variable { variable }) = (socket.label == label, &socket.ty) {
                return Ok(variable.clone());
            }
        }
    }
    Err(format!(
        "\"{label}\" has no type variable in \"{}\"",
        entry.id
    ))
}

fn node(id: &str, node_type: &str, data: Value) -> Value {
    json!({ "id": id, "type": node_type, "data": data, "position": { "x": 0, "y": 0 } })
}

fn edge(source: &str, source_handle: &str, target: &str, target_handle: &str) -> Value {
    json!({
        "id": format!("{source}.{source_handle}->{target}.{target_handle}"),
        "source": source,
        "sourceHandle": source_handle,
        "target": target,
        "targetHandle": target_handle,
    })
}

/// A one-document project of `nodes` and `edges`, the `out` frag-output included.
fn project_of(nodes: Vec<Value>, edges: Vec<Value>) -> Result<GraphProject, String> {
    let project = json!({ "definitions": { ROOT_ID: { "nodes": nodes, "edges": edges } } });
    serde_json::from_value(project).map_err(|e| format!("the project doesn't parse: {e}"))
}

/// The nodes and links of a case being built, with ids that never repeat.
#[derive(Default)]
struct Graph {
    nodes: Vec<Value>,
    edges: Vec<Value>,
    /// The values of each declare, which JSON can't carry when they are NaN or infinite.
    declared: Vec<(String, Vec<f64>)>,
    next: usize,
}

impl Graph {
    fn node(&mut self, node_type: &str, data: Value) -> String {
        let id = format!("n{}", self.next);
        self.next += 1;
        self.nodes.push(node(&id, node_type, data));
        id
    }

    fn link(&mut self, source: (&str, &str), target: (&str, &str)) {
        self.edges
            .push(edge(source.0, source.1, target.0, target.1));
    }

    /// A Declare of `ty` holding `values`, one per component.
    fn declare(&mut self, ty: WgslType, values: &[f64]) -> Result<String, String> {
        if values.len() != ty.components() {
            return Err(format!("{} values for a {}", values.len(), ty.id()));
        }
        let id = self.node("declare", json!({ "types": { "declare": ty.id() } }));
        self.declared.push((id.clone(), values.to_vec()));
        Ok(id)
    }
}

/// The output read into the canvas: integers and booleans go through To Float,
/// and the components land in R, G, B, A with w = 1 when the output has fewer.
fn readout(graph: &mut Graph, ty: WgslType, source: (&str, &str)) {
    let mut float = (source.0.to_owned(), source.1.to_owned());
    if ty.kind() != ScalarKind::F32 {
        let convert = graph.node("to-float", json!({}));
        graph.link(source, (&convert, "e"));
        float = (convert, "result".to_owned());
    }
    let count = ty.components();
    let mut components = vec![float.clone()];
    if count > 1 {
        let split = graph.node("separate-vector", json!({}));
        graph.link((&float.0, &float.1), (&split, "v"));
        components = CHANNELS[..count]
            .iter()
            .map(|c| (split.clone(), (*c).to_owned()))
            .collect();
    }
    let color = graph.node(
        "declare",
        json!({ "types": { "declare": "vec4f" }, "values": { "x": 0, "y": 0, "z": 0, "w": 1 } }),
    );
    for (k, (src, handle)) in components.iter().enumerate() {
        graph.link((src, handle), (&color, CHANNELS[k]));
    }
    graph.link((&color, "value"), ("out", "color"));
}

/// A case built as its project, with the output handle to evaluate.
struct Built {
    project: GraphProject,
    output: String,
}

/// The subject's node data: the setup's `data` merged in as it is, with the
/// types, values and settings of the setup. A group's values and types are
/// keyed by socket id and type variable.
fn subject_data(setup: &Setup, group: Option<&LibraryEntry>) -> Result<Map<String, Value>, String> {
    let mut data = setup.data.clone().unwrap_or_default();
    let (values, types) = match group {
        Some(entry) => {
            let values = setup
                .values
                .as_ref()
                .map(|v| {
                    v.iter()
                        .map(|(label, value)| {
                            Ok((
                                library_handle(entry, GroupSide::Input, label)?,
                                value.clone(),
                            ))
                        })
                        .collect::<Result<Map<_, _>, String>>()
                })
                .transpose()?;
            let types = setup
                .types
                .as_ref()
                .map(|t| {
                    t.iter()
                        .map(|(label, ty)| Ok((type_variable_of(entry, label)?, ty.clone())))
                        .collect::<Result<Map<_, _>, String>>()
                })
                .transpose()?;
            (values, types)
        }
        None => (setup.values.clone(), setup.types.clone()),
    };
    if let Some(types) = types {
        data.insert("types".into(), Value::Object(types));
    }
    if let Some(settings) = &setup.settings {
        data.insert("settings".into(), Value::Object(settings.clone()));
    }
    if let Some(values) = values {
        data.insert("values".into(), Value::Object(values));
    }
    Ok(data)
}

fn build_case(table: &Table, case: &Case, group: Option<&LibraryEntry>) -> Result<Built, String> {
    let handle_of = |side: GroupSide, key: &str| match group {
        Some(entry) => library_handle(entry, side, key),
        None => Ok(key.to_owned()),
    };

    let mut subject = match group {
        Some(_) => node(
            SUBJECT,
            "node-group",
            Value::Object(subject_data(&case.setup, group)?),
        ),
        None => node(
            SUBJECT,
            &table.node,
            Value::Object(subject_data(&case.setup, None)?),
        ),
    };
    if let Some(entry) = group {
        subject["group"] = json!({ "definitionRef": entry.reference, "locked": true });
    }

    // The subject alone, to read each fed input's and the output's resolved type.
    let probe = GraphModel::new(project_of(
        vec![node("out", "frag-output", json!({})), subject.clone()],
        vec![],
    )?);

    let mut graph = Graph {
        nodes: vec![node("out", "frag-output", json!({})), subject],
        ..Graph::default()
    };
    for (key, lists) in &case.inputs {
        let handle = handle_of(GroupSide::Input, key)?;
        let ty = probe.resolve_input_type(SUBJECT, &handle);
        if ty.is_texture() {
            return Err(format!("{key} input is a texture"));
        }
        for list in lists {
            let values: Vec<f64> = list.iter().map(Exact::value).collect();
            let id = graph.declare(ty, &values)?;
            graph.link((&id, "value"), (SUBJECT, &handle));
        }
    }
    let output = handle_of(GroupSide::Output, &case.output)?;
    let output_ty = probe.resolve_output_handle_type(SUBJECT, &output);
    if output_ty.is_texture() {
        return Err(format!("{} output is a texture", case.output));
    }
    readout(&mut graph, output_ty, (SUBJECT, &output));

    let mut project = project_of(graph.nodes, graph.edges)?;
    let document = project
        .definitions
        .get_mut(ROOT_ID)
        .ok_or("the root document is missing")?;
    for (id, values) in graph.declared {
        document
            .edit_node(&id, |declare| {
                for (k, v) in values.into_iter().enumerate() {
                    declare.data.values.insert(
                        CHANNELS[k].to_owned(),
                        InputValue::Scalar(ScalarValue::Num(v)),
                    );
                }
            })
            .ok_or("a declare is missing")?;
    }
    Ok(Built { project, output })
}

/// Builds and evaluates one case, returning the mismatches (empty on a pass).
fn run_case(
    table: &Table,
    case: &Case,
    group: Option<&LibraryEntry>,
) -> Result<Vec<String>, String> {
    let built = build_case(table, case, group)?;
    let model = GraphModel::new(built.project);
    let options = EvalOptions {
        color_space: case.setup.color_space.unwrap_or_default(),
        ..EvalOptions::default()
    };
    let actual = evaluate_with(&model, SUBJECT, &built.output, &options, [0.5, 0.5])
        .map_err(|e| format!("evaluation failed: {e}"))?;
    Ok(mismatches(&actual, &case.expect, case.tolerance))
}

/// The case's name: its note, or its index.
fn case_name(table_name: &str, index: usize, case: &Case) -> String {
    match &case.note {
        Some(note) => format!("{table_name}: {note}"),
        None => format!("{table_name}: {index}"),
    }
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
        let group = if name.starts_with("std-") {
            library::entries().iter().find(|e| e.id == *name)
        } else {
            None
        };
        let mut table_failures: Vec<String> = Vec::new();
        for (index, case) in table.cases.iter().enumerate() {
            for reason in [&case.backends.webgpu, &case.backends.webgl2]
                .into_iter()
                .flatten()
            {
                if reason.trim().is_empty() {
                    problems.push(format!(
                        "{name} case {index} has an empty backend exemption"
                    ));
                }
            }
            let label = case_name(name, index, case);
            match run_case(table, case, group) {
                Ok(found) if found.is_empty() => {}
                Ok(found) => table_failures.push(format!("{label}: {}", found.join("; "))),
                Err(error) => table_failures.push(format!("{label}: {error}")),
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

/// A chain of links as long as a large graph's: evaluating its end must not
/// recurse once per link (the default test thread's stack is small).
#[test]
fn a_chain_of_twenty_thousand_links_evaluates() {
    const LINKS: usize = 20_000;
    let mut nodes = vec![node("out", "frag-output", json!({}))];
    let mut edges = Vec::new();
    nodes.push(node(
        "n0",
        "declare",
        json!({ "types": { "declare": "f32" }, "values": { "x": 1 } }),
    ));
    for i in 1..=LINKS {
        nodes.push(node(&format!("n{i}"), "add", json!({})));
        edges.push(edge(
            &format!("n{}", i - 1),
            if i == 1 { "value" } else { "result" },
            &format!("n{i}"),
            "operands",
        ));
    }
    let last = format!("n{LINKS}");
    edges.push(edge(&last, "result", "out", "color"));
    let project = project_of(nodes, edges).expect("the chain parses");
    let model = GraphModel::new(project);
    let value = evaluate_with(&model, &last, "result", &EvalOptions::default(), [0.5, 0.5])
        .expect("the chain evaluates");
    // Each add has the one operand before it, so the value passes down unchanged.
    assert_eq!(value, vec![1.0]);
}

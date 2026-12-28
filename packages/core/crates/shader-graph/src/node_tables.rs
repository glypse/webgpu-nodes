//! The node agreement tables in `fixtures/nodes`, expanded into the projects
//! they test. A case becomes a project whose output is read into a one-pixel
//! canvas, checked on the CPU and on the GPU; a sweep becomes a project drawn
//! on a canvas and compared with the CPU. The browser and the native tests run
//! the same expansion.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::graph::{ColorSpace, GraphModel, GraphProject, GroupSide, ROOT_ID};
use crate::library::{self, LibraryEntry};
use crate::types::{HandleType, InputValue, ScalarKind, ScalarValue, WgslType};

const SUBJECT: &str = "subject";
const CHANNELS: [&str; 4] = ["x", "y", "z", "w"];
const FULL_CANVAS: (u32, u32) = (16, 16);
const ONE_PIXEL: (u32, u32) = (1, 1);

#[derive(Deserialize, Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Tolerance {
    pub abs: f64,
    #[serde(default)]
    pub rel: f64,
}

/// A number JSON can't always hold: `"NaN"`, `"Infinity"`, `"-Infinity"` or `"-0"`.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Exact {
    Number(f64),
    Text(String),
}

impl Exact {
    pub fn value(&self) -> f64 {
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

    fn of(x: f64) -> Exact {
        if x.is_nan() {
            Exact::Text("NaN".into())
        } else if x == f64::INFINITY {
            Exact::Text("Infinity".into())
        } else if x == f64::NEG_INFINITY {
            Exact::Text("-Infinity".into())
        } else if x == 0.0 && x.is_sign_negative() {
            Exact::Text("-0".into())
        } else {
            Exact::Number(x)
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Backends {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgl2: Option<String>,
}

/// The node under test's data, as a table's case or sweep sets it.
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
pub struct Case {
    #[serde(flatten)]
    setup: Setup,
    note: Option<String>,
    inputs: IndexMap<String, Vec<Vec<Exact>>>,
    output: String,
    expect: Vec<Exact>,
    tolerance: Option<Tolerance>,
    #[serde(default)]
    backends: Backends,
}

#[derive(Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Feed {
    Constant { value: Vec<Exact> },
    Uv { from: f64, to: f64 },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Feeds {
    Many(Vec<Feed>),
    One(Feed),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sweep {
    #[serde(flatten)]
    setup: Setup,
    note: Option<String>,
    inputs: IndexMap<String, Feeds>,
    output: String,
    tolerance: Tolerance,
    max_off: Option<f64>,
    stride: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeTable {
    pub node: String,
    pub skip: Option<String>,
    #[serde(default)]
    pub cases: Vec<Case>,
    #[serde(default)]
    pub sweeps: Vec<Sweep>,
}

/// What a case's evaluation must give at `output`, read as the CPU evaluator does.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Expect {
    pub output: String,
    pub values: Vec<Exact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<Tolerance>,
    pub color_space: ColorSpace,
}

/// One case or sweep: its project, what the CPU must give (cases only), and the
/// GPU fixture that draws and checks it, in the shape the GPU runners read.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeFixture {
    pub name: String,
    pub project: GraphProject,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    pub gpu: Value,
    pub backends: Backends,
}

pub fn parse(text: &str) -> Result<NodeTable, String> {
    serde_json::from_str(text).map_err(|e| format!("not a node table: {e}"))
}

/// Every case, then every sweep, of `table`. A table with `skip` set is expanded
/// too: the caller decides whether to run it.
pub fn expand(table: &NodeTable) -> Result<Vec<NodeFixture>, String> {
    let group = group_of(&table.node)?;
    let mut fixtures: Vec<NodeFixture> = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    let mut add = |fixture: NodeFixture| -> Result<(), String> {
        if !names.insert(fixture.name.clone()) {
            return Err(format!("duplicate fixture \"{}\"", fixture.name));
        }
        fixtures.push(fixture);
        Ok(())
    };

    for (i, case) in table.cases.iter().enumerate() {
        let name = format!(
            "{}: {}",
            table.node,
            case.note.clone().unwrap_or(i.to_string())
        );
        let feeds: Vec<(String, Vec<Feed>)> = case
            .inputs
            .iter()
            .map(|(key, lists)| {
                let feeds = lists
                    .iter()
                    .map(|values| Feed::Constant {
                        value: values.clone(),
                    })
                    .collect();
                (key.clone(), feeds)
            })
            .collect();
        let built = assemble(table, &case.setup, group, &feeds, &case.output)
            .map_err(|e| format!("{name}: {e}"))?;
        let count = built.output_ty.components();
        if case.expect.len() != count {
            return Err(format!(
                "{name}: {} values for a {}",
                case.expect.len(),
                built.output_ty.id()
            ));
        }
        let colour = case.setup.color_space.unwrap_or_default();
        let tolerance = case.tolerance.unwrap_or_default();
        let pixel: Vec<Value> = (0..4)
            .map(|k| {
                let component = if k < count {
                    let value = case.expect[k].value();
                    Some(Exact::of(f64::from(value as f32)))
                } else if k == 3 {
                    Some(Exact::Number(1.0))
                } else {
                    None
                };
                serde_json::to_value(component).expect("a pixel component serialises")
            })
            .collect();
        add(NodeFixture {
            name: name.clone(),
            project: built.project,
            expect: Some(Expect {
                output: built.output,
                values: case.expect.clone(),
                tolerance: case.tolerance,
                color_space: colour,
            }),
            gpu: pixels_fixture(
                &name,
                ONE_PIXEL,
                colour,
                json!([{
                    "kind": "pixels",
                    "tolerance": tolerance,
                    "pixels": [{ "x": 0, "y": 0, "rgba": pixel }],
                }]),
            ),
            backends: case.backends.clone(),
        })?;
    }

    for (i, sweep) in table.sweeps.iter().enumerate() {
        let name = format!(
            "{}: {}",
            table.node,
            sweep.note.clone().unwrap_or(i.to_string())
        );
        let feeds: Vec<(String, Vec<Feed>)> = sweep
            .inputs
            .iter()
            .map(|(key, feeds)| (key.clone(), feeds.clone_list()))
            .collect();
        let built = assemble(table, &sweep.setup, group, &feeds, &sweep.output)
            .map_err(|e| format!("{name}: {e}"))?;
        let count = built.output_ty.components();
        let colour = sweep.setup.color_space.unwrap_or_default();
        add(NodeFixture {
            name: name.clone(),
            project: built.project,
            expect: None,
            gpu: pixels_fixture(
                &name,
                FULL_CANVAS,
                colour,
                json!([{
                    "kind": "cpu",
                    "channels": (0..count).collect::<Vec<_>>(),
                    "stride": sweep.stride.unwrap_or(1),
                    "tolerance": sweep.tolerance,
                    "maxOff": sweep.max_off.unwrap_or(0.0),
                }]),
            ),
            backends: Backends::default(),
        })?;
    }

    Ok(fixtures)
}

impl Feeds {
    fn clone_list(&self) -> Vec<Feed> {
        match self {
            Feeds::Many(list) => list.clone(),
            Feeds::One(feed) => vec![feed.clone()],
        }
    }
}

fn pixels_fixture(name: &str, size: (u32, u32), colour: ColorSpace, checks: Value) -> Value {
    json!({
        "description": name,
        "size": { "width": size.0, "height": size.1 },
        "format": "rgba32float",
        "colorSpace": colour,
        "frames": [{ "time": 0, "delta": 1.0 / 60.0, "frame": 0 }],
        "checks": checks,
        "timed": false,
    })
}

fn group_of(node: &str) -> Result<Option<&'static LibraryEntry>, String> {
    if !node.starts_with("std-") {
        return Ok(None);
    }
    library::entries()
        .iter()
        .find(|e| e.id == node)
        .map(Some)
        .ok_or_else(|| format!("no library entry \"{node}\""))
}

/// The id of the boundary socket labelled `label`, or `key` itself for a node
/// type, whose handles are their own ids.
fn handle_of(group: Option<&LibraryEntry>, side: GroupSide, key: &str) -> Result<String, String> {
    match group {
        Some(entry) => library_handle(entry, side, key),
        None => Ok(key.to_owned()),
    }
}

fn library_handle(entry: &LibraryEntry, side: GroupSide, label: &str) -> Result<String, String> {
    entry
        .definition()
        .interface(side)
        .iter()
        .find(|h| h.label == label)
        .map(|h| h.id.clone())
        .ok_or_else(|| format!("no {side:?} handle \"{label}\" in \"{}\"", entry.id))
}

/// The type variable of the socket labelled `label`: the key a group's `types` use.
fn type_variable_of(entry: &LibraryEntry, label: &str) -> Result<String, String> {
    for side in [GroupSide::Input, GroupSide::Output] {
        for socket in entry.definition().interface(side) {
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

/// The subject's node data: the setup's `data` with its types, values and
/// settings. A group's values and types are keyed by socket id and type variable.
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

/// A project of the nodes and links given, with the root's `out` frag-output.
fn root_project(nodes: Vec<Value>, edges: Vec<Value>) -> Result<GraphProject, String> {
    let mut all = vec![node("out", "frag-output", json!({}))];
    all.extend(nodes);
    let project = json!({ "definitions": { ROOT_ID: { "nodes": all, "edges": edges } } });
    serde_json::from_value(project).map_err(|e| format!("the project doesn't parse: {e}"))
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

/// The nodes and links of a case being built, with ids that never repeat.
#[derive(Default)]
struct Graph {
    nodes: Vec<Value>,
    edges: Vec<Value>,
    /// Declares' values, which JSON can't carry when they are NaN or infinite:
    /// they are set on the project once it parses.
    declared: Vec<(String, Vec<f64>)>,
    next: usize,
}

type Ref<'a> = (&'a str, &'a str);

impl Graph {
    fn node(&mut self, node_type: &str, data: Value) -> String {
        let id = format!("n{}", self.next);
        self.next += 1;
        self.nodes.push(node(&id, node_type, data));
        id
    }

    fn link(&mut self, source: Ref, target: Ref) {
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

    /// The UV sweep of `ty` from `from` to `to`, as `sweep_declare` in the TypeScript did.
    fn sweep(&mut self, ty: WgslType, from: f64, to: f64) -> Result<String, String> {
        let uv = self.node("uv", json!({}));
        let split = self.node("separate-vector", json!({}));
        self.link((&uv, "uv"), (&split, "v"));
        let from_declare = self.declare(WgslType::F32, &[from])?;
        let to_declare = self.declare(WgslType::F32, &[to])?;
        let span = self.node("sub", json!({}));
        self.link((&to_declare, "value"), (&span, "a"));
        self.link((&from_declare, "value"), (&span, "b"));

        let mut components: Vec<(String, String)> = Vec::new();
        for (k, channel) in CHANNELS.iter().enumerate().take(ty.components()) {
            let t: (String, String) = if k < 2 {
                (split.clone(), (*channel).to_owned())
            } else {
                let one = self.declare(WgslType::F32, &[1.0])?;
                let flip = self.node("sub", json!({}));
                self.link((&one, "value"), (&flip, "a"));
                let source = if k == 2 { "x" } else { "y" };
                self.link((&split, source), (&flip, "b"));
                (flip.clone(), "result".to_owned())
            };
            let scaled = self.node("mul", json!({}));
            self.link((&span, "result"), (&scaled, "operands"));
            self.link((&t.0, &t.1), (&scaled, "operands"));
            let value = self.node("add", json!({}));
            self.link((&scaled, "result"), (&value, "operands"));
            self.link((&from_declare, "value"), (&value, "operands"));

            match ty.kind() {
                ScalarKind::F32 => components.push((value, "result".to_owned())),
                kind => {
                    let convert_type = match kind {
                        ScalarKind::I32 => "to-int",
                        ScalarKind::U32 => "to-uint",
                        _ => "to-bool",
                    };
                    let convert = self.node(convert_type, json!({}));
                    self.link((&value, "result"), (&convert, "e"));
                    components.push((convert, "result".to_owned()));
                }
            }
        }

        let composed = self.node(
            "declare",
            json!({ "types": { "declare": ty.id() }, "values": {} }),
        );
        for (k, (source, handle)) in components.iter().enumerate() {
            self.link((source, handle), (&composed, CHANNELS[k]));
        }
        Ok(composed)
    }
}

/// One input's feed: its constant values, or a sweep.
fn wire_feed(graph: &mut Graph, ty: WgslType, target: Ref, feed: &Feed) -> Result<(), String> {
    let source = match feed {
        Feed::Constant { value } => {
            let values: Vec<f64> = value.iter().map(Exact::value).collect();
            graph.declare(ty, &values)?
        }
        Feed::Uv { from, to } => graph.sweep(ty, *from, *to)?,
    };
    graph.link((&source, "value"), target);
    Ok(())
}

/// The output read into the canvas: integers and booleans go through To Float,
/// and the components land in R, G, B, A with w = 1 when the output has fewer.
fn readout(graph: &mut Graph, ty: WgslType, source: Ref) {
    let mut float: (String, String) = (source.0.to_owned(), source.1.to_owned());
    if ty.kind() != ScalarKind::F32 {
        let convert = graph.node("to-float", json!({}));
        graph.link(source, (&convert, "e"));
        float = (convert, "result".to_owned());
    }
    let count = ty.components();
    let mut components: Vec<(String, String)> = vec![float.clone()];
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

struct Assembled {
    project: GraphProject,
    output: String,
    output_ty: WgslType,
}

/// Builds the project for one case or sweep. The subject is first built alone
/// to read each fed input's and the output's resolved type; the project built
/// with the wires must then resolve to the same types.
fn assemble(
    table: &NodeTable,
    setup: &Setup,
    group: Option<&LibraryEntry>,
    feeds: &[(String, Vec<Feed>)],
    output_key: &str,
) -> Result<Assembled, String> {
    let data = subject_data(setup, group)?;
    let mut subject = match group {
        Some(_) => node(SUBJECT, "node-group", Value::Object(data)),
        None => node(SUBJECT, &table.node, Value::Object(data)),
    };
    if let Some(entry) = group {
        subject["group"] = json!({ "definitionRef": entry.reference, "locked": true });
    }

    let probe = GraphModel::new(root_project(vec![subject.clone()], vec![])?);
    let mut inputs: Vec<(String, WgslType, &[Feed])> = Vec::new();
    for (key, list) in feeds {
        let handle = handle_of(group, GroupSide::Input, key)?;
        let ty = probe.resolve_input_type(SUBJECT, &handle);
        if ty.is_resource() {
            return Err(format!("{key} input is a texture or a buffer"));
        }
        inputs.push((handle, ty, list));
    }
    let output = handle_of(group, GroupSide::Output, output_key)?;
    let output_ty = probe.resolve_output_handle_type(SUBJECT, &output);
    if output_ty.is_resource() {
        return Err(format!("{output_key} output is a texture or a buffer"));
    }

    let mut graph = Graph {
        nodes: vec![subject],
        ..Graph::default()
    };
    for (handle, ty, list) in &inputs {
        for feed in *list {
            wire_feed(&mut graph, *ty, (SUBJECT, handle), feed)?;
        }
    }
    readout(&mut graph, output_ty, (SUBJECT, &output));

    let mut project = root_project(graph.nodes, graph.edges)?;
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

    let built = GraphModel::new(project.clone());
    for (handle, ty, _) in &inputs {
        let resolved = built.resolve_input_type(SUBJECT, handle);
        if resolved != *ty {
            return Err(format!("\"{handle}\" resolves to {resolved:?}, not {ty:?}"));
        }
    }
    if built.resolve_output_handle_type(SUBJECT, &output) != output_ty {
        return Err(format!("\"{output}\" resolves to another type once fed"));
    }
    Ok(Assembled {
        project,
        output,
        output_ty,
    })
}

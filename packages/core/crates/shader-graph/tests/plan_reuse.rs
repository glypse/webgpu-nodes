//! A plan made after edits, reusing the frame values of the plans before it,
//! is the plan made from scratch for the same graph: the same passes, code,
//! resources and uniforms, and frame values computed by the same steps,
//! though the steps may be numbered otherwise.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use rustc_hash::FxHashMap;
use serde_json::{Map, Value};
use shader_graph::codegen::{
    CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan, render_plan_json,
    render_plan_wire_json, render_plan_wire_text,
};
use shader_graph::frame::FrameProgram;
use shader_graph::graph::{Connection, GraphModel, GraphProject, IdSource, Point, ROOT_ID};
use shader_graph::types::InputValue;

fn fixture(path: &str) -> GraphModel {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures")
        .join(path);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    GraphModel::with_ids(
        GraphProject::from_json(&text).expect("the fixture loads"),
        IdSource::sequential(),
    )
}

/// A digest of each step's structure, with the steps it reads written as theirs, so equal
/// computations compare equal wherever they are in their programs.
struct Canonical<'p> {
    program: &'p FrameProgram,
    known: FxHashMap<usize, String>,
}

impl Canonical<'_> {
    fn step(&mut self, index: usize) -> String {
        // Steps read only earlier ones: canonicalise from the first up to `index`.
        for at in 0..=index {
            if self.known.contains_key(&at) {
                continue;
            }
            let Some(step) = self.program.steps.get(at) else {
                return format!("missing {at}");
            };
            let mut value = serde_json::to_value(&**step).expect("a step serialises");
            // Steps read their inputs' values through `inputs`; a plan kept
            // through a uniform's edit keeps the value it was made with here.
            if let Some(data) = value.get_mut("data").and_then(Value::as_object_mut) {
                data.remove("values");
            }
            self.refs(&mut value);
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(&value.to_string(), &mut hasher);
            self.known
                .insert(at, format!("{:016x}", std::hash::Hasher::finish(&hasher)));
        }
        self.known.get(&index).cloned().unwrap_or_default()
    }

    /// Replaces each frame reference's step in `value` by the step's canonical form.
    fn refs(&mut self, value: &mut Value) {
        match value {
            Value::Object(map) => {
                if let (Some(Value::Number(step)), true) =
                    (map.get("step"), map.contains_key("output"))
                    && let Some(step) = step.as_u64()
                {
                    let canonical = self.known.get(&(step as usize)).cloned();
                    let canonical = match canonical {
                        Some(c) => c,
                        None => self.step(step as usize),
                    };
                    map.insert("step".to_owned(), Value::String(canonical));
                }
                for (_, child) in map.iter_mut() {
                    self.refs(child);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.refs(item)),
            _ => {}
        }
    }
}

/// The plan as JSON, its frame references canonical, and its uniforms by
/// name, without their values: a plan is kept through edits to those.
fn comparable(plan: &shader_graph::codegen::RenderPlan) -> Value {
    let mut value = render_plan_json(plan);
    let Value::Object(map) = &mut value else {
        panic!("a plan is an object");
    };
    map.remove("frame");
    for key in ["uniforms", "uniformInputs"] {
        if let Some(Value::Object(entries)) = map.get(key) {
            let sorted: std::collections::BTreeMap<String, Value> = entries
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        if key == "uniforms" {
                            Value::Null
                        } else {
                            v.clone()
                        },
                    )
                })
                .collect();
            map.insert(
                key.to_owned(),
                Value::Object(sorted.into_iter().collect::<Map<_, _>>()),
            );
        }
    }
    let mut canonical = Canonical {
        program: &plan.frame,
        known: FxHashMap::default(),
    };
    canonical.refs(&mut value);
    value
}

/// Compares the two plans; `false` when the graph has none.
fn check(model: &GraphModel, what: &str) -> bool {
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    let warm = model.render_plan(&options);
    let cold = generate_render_plan(
        CodegenGraph {
            project: model.project(),
            resolver: model.resolver(),
        },
        &options,
    );
    // Some graphs have no plan: then neither way makes one.
    let (warm, cold) = match (warm, cold) {
        (Ok(warm), Ok(cold)) => (warm, cold),
        (Err(_), Err(_)) => return false,
        (warm, cold) => panic!(
            "{what}: the reusing plan's error {:?}, the fresh one's {:?}",
            warm.err(),
            cold.err()
        ),
    };
    let text = render_plan_wire_text(&warm.plan).expect("the plan serialises");
    assert_eq!(
        serde_json::from_str::<Value>(&text).expect("the text parses"),
        render_plan_wire_json(&warm.plan),
        "{what}: the wire text, with passes' kept from earlier plans, is the plan's"
    );
    let (warm, cold) = (comparable(&warm.plan), comparable(&cold));
    if warm != cold {
        let (w, c) = (warm.to_string(), cold.to_string());
        let at = w
            .bytes()
            .zip(c.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        let from = at.saturating_sub(300);
        panic!(
            "{what}: the reusing plan differs\n warm: {}\n cold: {}",
            &w[from..(at + 300).min(w.len())],
            &c[from..(at + 300).min(c.len())]
        );
    }
    true
}

/// Links into the operands of `add` and `mul` nodes of a document, from `declare` nodes.
fn links(model: &GraphModel, doc: &str, count: usize) -> Vec<Connection> {
    let Some(document) = model.project().document(doc) else {
        return Vec::new();
    };
    let sources: Vec<&str> = document
        .nodes()
        .iter()
        .filter(|n| n.node_type == "declare")
        .map(|n| n.id.as_str())
        .collect();
    let mut found = Vec::new();
    'targets: for target in document
        .nodes()
        .iter()
        .rev()
        .filter(|n| n.node_type == "add" || n.node_type == "mul")
    {
        for source in &sources {
            let link = Connection::new(*source, "value", target.id.clone(), "operands");
            if model.is_valid_connection(&link) {
                found.push(link);
                if found.len() == count {
                    break 'targets;
                }
                continue 'targets;
            }
        }
    }
    found
}

/// A `declare` node of a document, to edit the value of.
fn declare(model: &GraphModel, doc: &str) -> Option<String> {
    model
        .project()
        .document(doc)?
        .nodes()
        .iter()
        .find(|n| n.node_type == "declare")
        .map(|n| n.id.clone())
}

/// Numbers that look random, the same every run.
struct Random(u64);

impl Random {
    fn below(&mut self, count: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % count.max(1)
    }
}

/// A valid link of the open document between ends its links or math nodes have.
fn random_link(model: &GraphModel, random: &mut Random) -> Option<Connection> {
    let document = model.active_document();
    let mut sources: Vec<(&str, &str)> = document
        .edges()
        .iter()
        .map(|e| (e.source.as_str(), e.source_handle.as_str()))
        .collect();
    let mut targets: Vec<(&str, &str)> = document
        .edges()
        .iter()
        .map(|e| (e.target.as_str(), e.target_handle.as_str()))
        .collect();
    for node in document.nodes() {
        match node.node_type.as_str() {
            "declare" => sources.push((&node.id, "value")),
            "add" | "mul" => {
                sources.push((&node.id, "result"));
                targets.push((&node.id, "operands"));
            }
            _ => {}
        }
    }
    if sources.is_empty() || targets.is_empty() {
        return None;
    }
    (0..50).find_map(|_| {
        let (source, from) = sources[random.below(sources.len())];
        let (target, to) = targets[random.below(targets.len())];
        let link = Connection::new(source, from, target, to);
        model.is_valid_connection(&link).then_some(link)
    })
}

/// Random edits of the root and the project's groups, each plan compared with a fresh one.
fn random_session(path: &str, edits: usize) {
    let mut model = fixture(path);
    let mut random = Random(0x5eed);
    let documents: Vec<Vec<String>> = model
        .project()
        .definitions
        .keys()
        .filter(|k| !shader_graph::library::is_library_ref(k))
        .filter_map(|k| model.path_to_definition(k))
        .collect();
    let mut links = 0;
    for edit in 0..edits {
        // Mostly the root, which most of a plan is computed from.
        let at = if random.below(2) == 0 || documents.is_empty() {
            Vec::new()
        } else {
            documents[random.below(documents.len())].clone()
        };
        model.jump_to_path(at.clone());
        let what = match random.below(10) {
            0..=3 => {
                links += usize::from(
                    random_link(&model, &mut random).is_some_and(|link| model.connect(link)),
                );
                "link"
            }
            4 => {
                let edges = model.active_document().edges();
                if !edges.is_empty() {
                    let id = edges[random.below(edges.len())].id.clone();
                    model.delete_nodes(&[], &[id]);
                }
                "link removed"
            }
            5 => {
                let declares: Vec<&str> = model
                    .active_document()
                    .nodes()
                    .iter()
                    .filter(|n| n.node_type == "declare")
                    .map(|n| n.id.as_str())
                    .collect();
                if !declares.is_empty() {
                    let node = declares[random.below(declares.len())].to_owned();
                    let value = random.below(100) as f64 / 100.0;
                    model.set_input_value(&node, "x", Some(InputValue::from(value)));
                }
                "value"
            }
            6 => {
                let kind = ["add", "mul", "declare"][random.below(3)];
                model.add_node(kind, Point { x: 0.0, y: 0.0 });
                "node added"
            }
            7 => {
                let math: Vec<&str> = model
                    .active_document()
                    .nodes()
                    .iter()
                    .filter(|n| n.node_type == "add" || n.node_type == "mul")
                    .map(|n| n.id.as_str())
                    .collect();
                if !math.is_empty() {
                    let node = math[random.below(math.len())].to_owned();
                    model.delete_nodes(&[node], &[]);
                }
                "node removed"
            }
            8 => {
                model.undo();
                "undo"
            }
            _ => {
                model.redo();
                "redo"
            }
        };
        // A link that validity allows can leave a graph without a plan: it's taken back, so
        // that the edits after it still have plans to compare.
        if !check(&model, &format!("{path}, edit {edit} ({what} in {at:?})")) {
            model.undo();
        }
    }
    assert!(links > edits / 8, "{path}: only {links} links were made");
}

#[test]
fn random_edits_of_the_demo_reusing_plans_match_fresh_ones() {
    random_session("perf/demo.json", 100);
}

#[test]
fn random_edits_of_compute_projects_reusing_plans_match_fresh_ones() {
    for name in [
        "feature-compute-zone-group-share",
        "feature-compute-zone-in-repeat",
        "compute-state-buffer-histogram",
        "compute-texture-statistics-mean",
    ] {
        random_session(&format!("gpu/{name}/project.json"), 100);
    }
}

#[test]
fn links_made_one_after_another_keep_the_program_near_a_fresh_one() {
    let mut model = fixture("perf/large.json");
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    let steps = |model: &GraphModel| {
        model
            .render_plan(&options)
            .expect("the plan generates")
            .plan
            .frame
            .steps
            .len()
    };
    let fresh = |model: &GraphModel| {
        generate_render_plan(
            CodegenGraph {
                project: model.project(),
                resolver: model.resolver(),
            },
            &options,
        )
        .ok()
        .map(|plan| plan.frame.steps.len())
    };
    steps(&model);
    let mut random = Random(0x5eed);
    let (mut made, mut total, mut largest) = (0, 0.0, 0);
    while made < 50 {
        let Some(link) = random_link(&model, &mut random) else {
            panic!("no link to make after {made}");
        };
        if !model.connect(link) {
            continue;
        }
        let Some(fresh) = fresh(&model) else {
            model.undo();
            continue;
        };
        made += 1;
        let now = steps(&model);
        largest = largest.max(now);
        total += now as f64 / fresh as f64;
        // A plan starts over only after the one that passes the bound, so one can be
        // most of a fresh program over it.
        assert!(
            now <= 2 * fresh,
            "link {made}: {now} steps, a fresh plan's {fresh}"
        );
    }
    let mean = total / f64::from(made);
    assert!(
        mean <= 1.2,
        "programs are {mean:.2} of fresh ones on average"
    );
    let kept = model.cache_sizes().plan_steps;
    assert!(kept <= 4 * largest, "the kept plans hold {kept} steps");
    check(&model, "after the links");
}

fn session(path: &str) {
    let mut model = fixture(path);
    check(&model, "first plan");
    let group = model
        .project()
        .definitions
        .keys()
        .find(|k| *k != ROOT_ID && !shader_graph::library::is_library_ref(k))
        .cloned();
    for (i, link) in links(&model, ROOT_ID, 4).into_iter().enumerate() {
        assert!(model.connect(link.clone()));
        check(&model, &format!("root link {i}"));
        if i % 2 == 0 {
            model.undo();
            check(&model, &format!("root link {i} undone"));
        }
    }
    if let Some(node) = declare(&model, ROOT_ID) {
        model.set_input_value(&node, "x", Some(InputValue::from(0.375)));
        check(&model, "root value");
    }
    if let Some(group) = &group {
        for (i, link) in links(&model, group, 2).into_iter().enumerate() {
            if model.connect(link) {
                check(&model, &format!("group link {i}"));
            }
        }
        if let Some(node) = declare(&model, group) {
            model.set_input_value(&node, "x", Some(InputValue::from(0.625)));
            check(&model, "group value");
        }
    }
    let root = model.root();
    if let Some(edge) = root.edges().first().map(|e| e.id.clone()) {
        assert!(model.delete_nodes(&[], &[edge]));
        check(&model, "link removed");
    }
    let removable = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "add")
        .map(|n| n.id.clone());
    if let Some(node) = removable {
        assert!(model.delete_nodes(&[node], &[]));
        check(&model, "node removed");
    }
    for i in 0..4 {
        model.undo();
        check(&model, &format!("undo {i}"));
    }
    // Programs reusing steps keep those no longer read, up to a bound.
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    let fresh = model
        .render_plan(&options)
        .expect("the plan generates")
        .plan
        .frame
        .steps
        .len();
    for (i, link) in links(&model, ROOT_ID, 6)
        .into_iter()
        .cycle()
        .take(30)
        .enumerate()
    {
        if model.connect(link) {
            let steps = model
                .render_plan(&options)
                .expect("the plan generates")
                .plan
                .frame
                .steps
                .len();
            assert!(
                steps <= fresh + fresh / 2 + 512,
                "edit {i}: {steps} steps, from {fresh}"
            );
            model.undo();
        }
    }
    check(&model, "after many links");
    for i in 0..2 {
        model.redo();
        check(&model, &format!("redo {i}"));
    }
}

#[test]
fn the_demo_reusing_plans_match_fresh_ones() {
    session("perf/demo.json");
}

#[test]
fn the_large_scene_reusing_plans_match_fresh_ones() {
    session("perf/large.json");
}

#[test]
fn feature_projects_reusing_plans_match_fresh_ones() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/gpu");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("the fixtures are there")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("project.json").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(!names.is_empty());
    // Each session builds its own model, so the fixtures run on every core.
    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(names.len());
    let names = &names;
    let next = &next;
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                        session(&format!("gpu/{name}/project.json"));
                    }
                })
            })
            .collect();
        for handle in handles {
            if let Err(panic) = handle.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}

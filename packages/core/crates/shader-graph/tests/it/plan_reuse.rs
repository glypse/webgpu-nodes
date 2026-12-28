//! A plan made after edits, reusing the frame values of the plans before it,
//! is the plan made from scratch for the same graph: the same passes, code,
//! resources and uniforms, and frame values computed by the same steps,
//! though the steps may be numbered otherwise.

use std::path::Path;

use rustc_hash::FxHashMap;
use serde_json::{Map, Value};
use shader_graph::codegen::{
    CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan, render_plan_json,
    render_plan_wire_json, render_plan_wire_text,
};
use shader_graph::frame::FrameProgram;
use shader_graph::frame::{loop_bodies, lower_frame};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Connection, GraphModel, GraphProject, IdSource, Point, ROOT_ID};
use shader_graph::types::InputValue;

use crate::common::on_every_core;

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
            let mut value = self
                .program
                .with_names(|| serde_json::to_value(&**step))
                .expect("a step serialises");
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

/// The plan as JSON, its frame references canonical, and its uniforms with the values they have
/// in `project` now when `now`: a plan kept through edits to those holds the values it was made
/// with, and `plan_uniforms` gives the current ones. A plan just made has the current ones.
fn comparable(
    plan: &shader_graph::codegen::RenderPlan,
    project: &GraphProject,
    now: bool,
) -> Value {
    let mut value = render_plan_json(plan);
    let Value::Object(map) = &mut value else {
        panic!("a plan is an object");
    };
    map.remove("frame");
    let current: FxHashMap<String, Value> = if now {
        shader_graph::codegen::plan_uniforms_text(plan, project)
            .into_iter()
            .map(|(name, value)| (name, Value::String(format!("{value:?}"))))
            .collect()
    } else {
        plan.uniforms_text()
            .into_iter()
            .map(|(name, value)| (name, Value::String(format!("{value:?}"))))
            .collect()
    };
    if let Some(Value::Object(entries)) = map.get("uniforms") {
        let sorted: std::collections::BTreeMap<String, Value> = entries
            .keys()
            .map(|k| (k.clone(), current.get(k).cloned().unwrap_or(Value::Null)))
            .collect();
        map.insert(
            "uniforms".to_owned(),
            Value::Object(sorted.into_iter().collect::<Map<_, _>>()),
        );
    }
    if let Some(Value::Object(entries)) = map.get("uniformInputs") {
        let sorted: std::collections::BTreeMap<String, Value> = entries
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        map.insert(
            "uniformInputs".to_owned(),
            Value::Object(sorted.into_iter().collect::<Map<_, _>>()),
        );
    }
    let mut canonical = Canonical {
        program: &plan.frame,
        known: FxHashMap::default(),
    };
    canonical.refs(&mut value);
    value
}

/// The frame value analysis the editor asks after an edit, which takes what the last plan found,
/// is what a model with no plan made before it answers.
fn same_analysis(model: &GraphModel, what: &str) {
    let query: Query = serde_json::from_value(serde_json::json!({
        "kind": "frameValueAnalysis",
        "args": { "path": [] }
    }))
    .expect("a query");
    same_link_analysis(model, what);
    let fresh = GraphModel::with_ids(model.project().clone(), IdSource::sequential());
    assert_eq!(
        model.query_text(&query).expect("answers"),
        fresh.query_text(&query).expect("answers"),
        "{what}: the frame value analysis after a plan differs from a fresh one"
    );
}

/// What a front end holds of `linkAnalysis`, as the facade keeps it.
#[derive(Default)]
struct Mirror {
    version: Option<u64>,
    pass: std::collections::BTreeMap<String, Value>,
    outputs: std::collections::BTreeMap<String, Value>,
    frame: std::collections::BTreeMap<String, Value>,
}

thread_local! {
    static MIRRORS: std::cell::RefCell<std::collections::BTreeMap<String, Mirror>> =
        std::cell::RefCell::default();
}

/// `linkAnalysis`, asked with the version the last answer for the path gave, and its changes
/// applied to what was held, is `passLinks` and `frameValueAnalysis`, which answer whole.
fn same_link_analysis(model: &GraphModel, what: &str) {
    let ask = |kind: &str, args: Value| -> Value {
        let query: Query =
            serde_json::from_value(serde_json::json!({ "kind": kind, "args": args }))
                .expect("a query");
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON")
    };
    let mut paths: Vec<Vec<String>> = vec![Vec::new()];
    paths.extend(
        model
            .root()
            .nodes()
            .iter()
            .filter(|n| n.definition_ref().is_some())
            .take(2)
            .map(|n| vec![n.id.clone()]),
    );
    for path in paths {
        let key = format!("{path:?}");
        let held = MIRRORS
            .with(|m| m.borrow_mut().remove(&key))
            .unwrap_or_default();
        let mut mirror = held;
        let answer = ask(
            "linkAnalysis",
            serde_json::json!({ "path": path, "since": mirror.version }),
        );
        if answer["full"] == true {
            mirror = Mirror::default();
        }
        let apply =
            |held: &mut std::collections::BTreeMap<String, Value>, set: &str, gone: &str| {
                for (id, value) in answer[set].as_object().expect("an object") {
                    held.insert(id.clone(), value.clone());
                }
                for id in answer[gone].as_array().expect("an array") {
                    held.remove(id.as_str().expect("an id"));
                }
            };
        apply(&mut mirror.pass, "pass", "passRemoved");
        apply(&mut mirror.outputs, "outputs", "outputsRemoved");
        apply(&mut mirror.frame, "frame", "frameRemoved");
        mirror.version = answer["version"].as_u64();
        let whole_pass = ask("passLinks", serde_json::json!({ "path": path }));
        let whole_frame = ask("frameValueAnalysis", serde_json::json!({ "path": path }));
        let same = |held: &std::collections::BTreeMap<String, Value>, whole: &Value, name: &str| {
            let whole: std::collections::BTreeMap<String, Value> = whole
                .as_object()
                .expect("an object")
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(
                held, &whole,
                "{what}: the held {name} of {path:?} differ from a whole answer"
            );
        };
        same(&mirror.pass, &whole_pass, "texture links");
        same(&mirror.outputs, &whole_frame["outputs"], "frame outputs");
        same(&mirror.frame, &whole_frame["links"], "frame links");
        MIRRORS.with(|m| m.borrow_mut().insert(key, mirror));
    }
}

/// Which parts of two plans' JSON differ: the plan's keys, and the passes by id.
fn differences(warm: &Value, cold: &Value) -> String {
    let (Value::Object(warm), Value::Object(cold)) = (warm, cold) else {
        return "the plans".to_owned();
    };
    let mut found: Vec<String> = Vec::new();
    for (key, value) in warm {
        if key == "passes" {
            continue;
        }
        if cold.get(key) != Some(value) {
            found.push(key.clone());
            if let (Value::Object(w), Some(Value::Object(c))) = (value, cold.get(key)) {
                for name in w.keys().filter(|name| !c.contains_key(*name)) {
                    found.push(format!("{key} {name} only in the reusing plan"));
                }
                for name in c.keys().filter(|name| !w.contains_key(*name)) {
                    found.push(format!("{key} {name} only in the fresh plan"));
                }
            }
            // What is only in one of the lists, by id.
            if let (Some(Value::Array(w)), Some(Value::Array(c))) = (Some(value), cold.get(key)) {
                let ids = |list: &[Value]| -> Vec<String> {
                    list.iter()
                        .map(|item| item["id"].as_str().unwrap_or("?").to_owned())
                        .collect()
                };
                let (w_ids, c_ids) = (ids(w), ids(c));
                for id in w_ids.iter().filter(|id| !c_ids.contains(id)) {
                    found.push(format!("{key} {id} only in the reusing plan"));
                }
                for id in c_ids.iter().filter(|id| !w_ids.contains(id)) {
                    found.push(format!("{key} {id} only in the fresh plan"));
                }
                for item in w {
                    let id = item["id"].as_str().unwrap_or("?");
                    if let Some(other) = c.iter().find(|o| o["id"].as_str() == Some(id))
                        && other != item
                    {
                        found.push(format!("{key} {id}: {item} against {other}"));
                    }
                }
            }
        }
    }
    let passes = |plan: &Map<String, Value>| -> Vec<(String, Value)> {
        plan.get("passes")
            .and_then(Value::as_array)
            .map(|passes| {
                passes
                    .iter()
                    .map(|p| (p["id"].as_str().unwrap_or("?").to_owned(), p.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (warm_passes, cold_passes) = (passes(warm), passes(cold));
    for (id, pass) in &warm_passes {
        match cold_passes.iter().find(|(other, _)| other == id) {
            None => found.push(format!("pass {id} only in the reusing plan")),
            Some((_, other)) if other != pass => {
                let fields: Vec<&String> = pass
                    .as_object()
                    .map(|o| {
                        o.keys()
                            .filter(|k| other.get(k.as_str()) != pass.get(k.as_str()))
                            .collect()
                    })
                    .unwrap_or_default();
                found.push(format!("pass {id}: {fields:?}"));
            }
            _ => {}
        }
    }
    for (id, _) in &cold_passes {
        if !warm_passes.iter().any(|(other, _)| other == id) {
            found.push(format!("pass {id} only in the fresh plan"));
        }
    }
    found.join(", ")
}

/// What the plans a session made remade of the passes of the plan before them.
#[derive(Default)]
struct Tally {
    model: usize,
    last: Option<std::rc::Rc<shader_graph::graph::queries::CachedPlan>>,
    /// The passes of every plan made after another, those made again, and of those the ones
    /// that came out as they were.
    passes: usize,
    remade: usize,
    identical: usize,
}

thread_local! {
    static TALLY: std::cell::RefCell<Tally> = std::cell::RefCell::default();
}

/// Counts what `plan` made again of the plan `check` was given before it for the same model.
fn tally(model: &GraphModel, plan: &std::rc::Rc<shader_graph::graph::queries::CachedPlan>) {
    TALLY.with_borrow_mut(|tally| {
        let model = std::ptr::from_ref(model) as usize;
        if tally.model != model {
            *tally = Tally {
                model,
                ..Tally::default()
            };
        }
        if let Some(old) = &tally.last
            && !std::rc::Rc::ptr_eq(old, plan)
        {
            let before: FxHashMap<&str, &shader_graph::codegen::PassDecl> = old
                .plan
                .flat_passes()
                .into_iter()
                .map(|pass| (pass.id.as_str(), pass))
                .collect();
            for pass in plan.plan.flat_passes() {
                let Some(old) = before.get(pass.id.as_str()) else {
                    continue;
                };
                tally.passes += 1;
                if !std::rc::Rc::ptr_eq(&pass.wire.0, &old.wire.0) {
                    tally.remade += 1;
                    tally.identical += usize::from(&pass == old);
                }
            }
        }
        tally.last = Some(plan.clone());
    });
}

/// Whether no check or edit of this thread was given `plan` before.
fn first_seen(plan: &std::rc::Rc<shader_graph::graph::queries::CachedPlan>) -> bool {
    SEEN.with_borrow_mut(|seen| {
        let new = !seen.iter().any(|p| std::rc::Rc::ptr_eq(p, plan));
        if new {
            seen.push(plan.clone());
            // The cache keeps few plans, so only the latest can be given back.
            if seen.len() > 64 {
                seen.remove(0);
            }
        }
        new
    })
}

/// Compares the two plans; `false` when the graph has none.
fn check(model: &GraphModel, what: &str) -> bool {
    // The analysis is asked before the plan is made, as the editor does.
    same_analysis(model, what);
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
    tally(model, &warm);
    let made_now = first_seen(&warm);
    given_out_is_fresh(model, &options, &warm, &cold, what);
    // Lowered in part from the plan before it, the program is the one a fresh lowering gives.
    let fresh = lower_frame(&warm.plan.frame, &loop_bodies(&warm.plan.frame));
    match (warm.lowered_frame(), fresh) {
        (Ok(kept), Ok(fresh)) => assert!(
            *kept == fresh,
            "{what}: the lowering kept in part differs from a fresh one"
        ),
        (Err(_), Err(_)) => {}
        (kept, fresh) => panic!(
            "{what}: the lowering kept in part gave {:?}, a fresh one {:?}",
            kept.err(),
            fresh.err()
        ),
    }
    let text = render_plan_wire_text(&warm.plan).expect("the plan serialises");
    assert_eq!(
        serde_json::from_str::<Value>(&text).expect("the text parses"),
        render_plan_wire_json(&warm.plan),
        "{what}: the wire text, with passes' kept from earlier plans, is the plan's"
    );
    let (warm, cold) = (
        // A plan the cache gave back holds the values it was made with, which the changes
        // `given_out_is_fresh` checks correct; one just made has the project's.
        comparable(&warm.plan, model.project(), !made_now),
        comparable(&cold, model.project(), false),
    );
    if warm != cold {
        let (w, c) = (warm.to_string(), cold.to_string());
        let at = w
            .bytes()
            .zip(c.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        let from = at.saturating_sub(300);
        panic!(
            "{what}: the reusing plan differs in {}\n warm: {}\n cold: {}",
            differences(&warm, &cold),
            &w[from..(at + 3000).min(w.len())],
            &c[from..(at + 3000).min(c.len())]
        );
    }
    // The editor is idle after each answer: the plan the cache let go of is dropped then, and the
    // next checks reuse what is kept.
    model.release_retired_plan();
    true
}

/// The plan the editor holds, and the uniform values it was given.
type Held = (
    std::rc::Rc<shader_graph::graph::queries::CachedPlan>,
    FxHashMap<String, shader_graph::UniformValue>,
);

thread_local! {
    /// The plans the checks of this thread have seen.
    static SEEN: std::cell::RefCell<Vec<std::rc::Rc<shader_graph::graph::queries::CachedPlan>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The values are those of the plan's JSON, then each change `uniform_changes` gave.
    static GIVEN: std::cell::RefCell<Option<Held>> = const { std::cell::RefCell::new(None) };
}

/// What the editor is given of the plan, as `Editor.svelte` takes it (the plan's JSON when the
/// plan is another one, then the changes since), has the values of a fresh plan's uniform inputs.
fn given_out_is_fresh(
    model: &GraphModel,
    options: &ShaderOptions,
    warm: &std::rc::Rc<shader_graph::graph::queries::CachedPlan>,
    cold: &shader_graph::codegen::RenderPlan,
    what: &str,
) {
    GIVEN.with(|held| {
        let mut held = held.borrow_mut();
        if !held
            .as_ref()
            .is_some_and(|(p, _)| std::rc::Rc::ptr_eq(p, warm))
        {
            model.render_plan_text(options).expect("the plan's text");
            *held = Some((
                warm.clone(),
                warm.plan.uniforms_text().into_iter().collect(),
            ));
        }
        let (_, given) = held.as_mut().expect("a held plan");
        for (name, value) in warm.uniform_changes(model.project()) {
            given.insert(name, value);
        }
        let cold_uniforms = cold.uniforms_text();
        for (name, _) in &cold.uniform_inputs_text() {
            let fresh = cold_uniforms
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v);
            assert_eq!(
                given.get(name),
                fresh,
                "{what}: the uniform {name} the editor holds is not a fresh plan's"
            );
        }
    });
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

/// Edits of every kind the editor makes, mostly one after another without an undo: links made
/// and removed, nodes deleted, added, duplicated and pasted, undo and redo, values, types, zone
/// items and zones, grouping, and the edits of a group the root shows. After each, the plan and
/// the frame value analysis are compared with fresh ones.
fn wide_session(path: &str, edits: usize, seed: u64) {
    wide_session_with(path, edits, seed, false, 0, false);
}

/// `wide_session` of `edits` edits, whose plans are compared with fresh ones from the edit
/// `from` on: the earlier ones are made (each reusing the one before it) and not compared, which
/// is what a session that only shows its last edits needs of them.
fn wide_session_from(path: &str, edits: usize, seed: u64, from: usize) {
    wide_session_with(path, edits, seed, false, from, false);
}

/// The plan the editor asks for after an edit, made and not compared with a fresh one; `false`
/// when the graph has none.
fn advance(model: &GraphModel, what: &str) -> bool {
    same_link_analysis(model, what);
    let query: Query = serde_json::from_value(serde_json::json!({
        "kind": "frameValueAnalysis",
        "args": { "path": [] }
    }))
    .expect("a query");
    model.query_text(&query).expect("answers");
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    model.render_plan(&options).is_ok()
}

/// Changes, every other time, a number the plan reads as a uniform from one of the nodes `ids` of
/// the open document. The edit after it often makes a plan that keeps the pass reading it.
fn number_edited(model: &mut GraphModel, ids: &[String], random: &mut Random) {
    use shader_graph::types::WgslType;
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    if random.below(2) == 0 {
        return;
    }
    let Ok(cached) = model.render_plan(&options) else {
        return;
    };
    // It may be made here, after an undo, and then holds the values before this edit.
    first_seen(&cached);
    // A Curve's and a Color Ramp's own numbers aren't input values.
    let inputs: Vec<(&str, &str)> = cached
        .plan
        .uniform_inputs
        .iter()
        .filter(|(_, input)| input.ty == WgslType::F32 && ids.iter().any(|id| **id == *input.node))
        .filter(|(_, input)| {
            model
                .project()
                .resolve_node(&input.node)
                .is_some_and(|n| !["curve", "color-ramp"].contains(&n.node_type.as_str()))
        })
        .map(|(_, input)| (&*input.node, &*input.input))
        .collect();
    if let Some(&(node, input)) = inputs.get(random.below(inputs.len().max(1))) {
        let value = random.below(100) as f64 / 100.0;
        model.set_input_value(node, input, Some(InputValue::from(value)));
    }
}

/// `wide_session_from`, in groups alone if `in_groups`, and `with_numbers` with numbers changed
/// between the edits. The sessions named for a bug go without, their edits being those that showed it.
fn wide_session_with(
    path: &str,
    edits: usize,
    seed: u64,
    in_groups: bool,
    from: usize,
    with_numbers: bool,
) {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::WgslType;
    use shader_graph::zones::ZoneKind;
    let mut model = fixture(path);
    let mut random = Random(seed);
    // Of its own, so a seed's other edits don't depend on it.
    let mut numbers = Random(seed ^ 0x6e75_6d62);
    let documents: Vec<Vec<String>> = model
        .project()
        .definitions
        .keys()
        .filter(|k| !shader_graph::library::is_library_ref(k))
        .filter_map(|k| model.path_to_definition(k))
        .collect();
    let types = [
        WgslType::F32,
        WgslType::Vec2f,
        WgslType::Vec3f,
        WgslType::Vec4f,
    ];
    for edit in 0..edits {
        let at = if (in_groups || random.below(3) == 0) && !documents.is_empty() {
            documents[random.below(documents.len())].clone()
        } else {
            Vec::new()
        };
        model.jump_to_path(at.clone());
        let ids: Vec<String> = model
            .active_document()
            .nodes()
            .iter()
            .map(|n| n.id.clone())
            .collect();
        if with_numbers {
            number_edited(&mut model, &ids, &mut numbers);
        }
        let some_id = |random: &mut Random| ids.get(random.below(ids.len())).cloned();
        let zones: Vec<(String, String, String)> = model
            .zone_analysis(model.active_document())
            .zones
            .values()
            .map(|z| (z.id.clone(), z.input_id.clone(), z.output_id.clone()))
            .collect();
        let definition = model.active_definition_ref();
        let mut kind = random.below(30);
        // Half the edits make, change and delete zones, and add nodes nothing reads.
        if std::env::var_os("PLAN_REUSE_ZONES").is_some() && random.below(2) == 0 {
            kind = [9, 16, 17, 18, 19][random.below(5)];
        }
        let what = match kind {
            0..=3 => {
                if let Some(link) = random_link(&model, &mut random) {
                    model.connect(link);
                }
                "connect"
            }
            4 | 5 => {
                let edges = model.active_document().edges();
                if !edges.is_empty() {
                    let id = edges[random.below(edges.len())].id.clone();
                    model.delete_nodes(&[], &[id]);
                }
                "disconnect"
            }
            6 | 7 => {
                if let Some(id) = some_id(&mut random) {
                    model.delete_nodes(&[id], &[]);
                }
                "delete"
            }
            8 => {
                let kind = ["add", "mul", "declare", "sin"][random.below(4)];
                model.add_node(kind, Point { x: 0.0, y: 0.0 });
                "add"
            }
            9 => {
                if let Some(id) = some_id(&mut random) {
                    model.duplicate_nodes(&[id]);
                }
                "duplicate"
            }
            10 => {
                if let Some(id) = some_id(&mut random)
                    && let Some(clipboard) = model.copy_nodes(&[id])
                {
                    model.paste_nodes(&clipboard, Some(Point { x: 40.0, y: 40.0 }));
                }
                "paste"
            }
            11 => {
                for _ in 0..=random.below(3) {
                    model.undo();
                }
                "undo"
            }
            12 => {
                for _ in 0..=random.below(3) {
                    model.redo();
                }
                "redo"
            }
            13 => {
                if let Some(node) = declare(&model, &definition) {
                    let value = random.below(100) as f64 / 100.0;
                    model.set_input_value(&node, "x", Some(InputValue::from(value)));
                }
                "value"
            }
            14 => {
                if let Some(id) = some_id(&mut random) {
                    model.set_node_type(&id, Some(types[random.below(types.len())]));
                }
                "type"
            }
            15 => {
                if let Some(id) = some_id(&mut random) {
                    model.set_node_label(&id, Some(format!("label {edit}")));
                }
                "setting"
            }
            16 => {
                if let Some((zone, ..)) = zones.get(random.below(zones.len().max(1))) {
                    model.add_zone_item(zone, types[random.below(types.len())].into(), None);
                }
                "zone item added"
            }
            17 => {
                if let Some((zone, ..)) = zones.get(random.below(zones.len().max(1))) {
                    let items = model.zone_items_of(zone);
                    if !items.is_empty() {
                        model.remove_zone_item(zone, &items[random.below(items.len())].id);
                    }
                }
                "zone item removed"
            }
            18 => {
                let kind =
                    [ZoneKind::Repeat, ZoneKind::Simulation, ZoneKind::Passes][random.below(3)];
                model.create_zone(kind, Point { x: 0.0, y: 0.0 });
                "zone created"
            }
            19 => {
                if let Some((_, input, output)) = zones.get(random.below(zones.len().max(1))) {
                    model.delete_nodes(&[input.clone(), output.clone()], &[]);
                }
                "zone deleted"
            }
            20 => {
                if random.below(2) == 0 {
                    let picked: Vec<String> = (0..2 + random.below(2))
                        .filter_map(|_| some_id(&mut random))
                        .collect();
                    model.set_selected_node_ids(picked.clone());
                    model.group_selection(&picked);
                    "group"
                } else {
                    let groups: Vec<String> = model
                        .active_document()
                        .nodes()
                        .iter()
                        .filter(|n| n.definition_ref().is_some())
                        .map(|n| n.id.clone())
                        .collect();
                    if !groups.is_empty() {
                        let id = groups[random.below(groups.len())].clone();
                        model.ungroup_selection(&[id]);
                    }
                    "ungroup"
                }
            }
            // Names: a handle's label, a group node's.
            22 | 23 => {
                if kind == 22 {
                    let side = if random.below(2) == 0 {
                        GroupSide::Input
                    } else {
                        GroupSide::Output
                    };
                    let handles: Vec<String> = match side {
                        GroupSide::Input => model.active_document().inputs.iter(),
                        GroupSide::Output => model.active_document().outputs.iter(),
                    }
                    .map(|h| h.id.clone())
                    .collect();
                    if !handles.is_empty() {
                        model.set_handle_label(
                            &definition,
                            side,
                            &handles[random.below(handles.len())],
                            &format!("name {edit}"),
                        );
                    }
                } else {
                    let groups: Vec<String> = model
                        .active_document()
                        .nodes()
                        .iter()
                        .filter(|n| n.definition_ref().is_some())
                        .map(|n| n.id.clone())
                        .collect();
                    if !groups.is_empty() {
                        model.set_group_label(
                            &groups[random.below(groups.len())],
                            &format!("Name {edit}"),
                        );
                    }
                }
                "name"
            }
            // An input made an enum or a toggle, or a plain input again, or compiled in or out.
            24 | 25 => {
                let inputs: Vec<String> = model
                    .active_document()
                    .inputs
                    .iter()
                    .map(|h| h.id.clone())
                    .collect();
                if !inputs.is_empty() {
                    let handle = &inputs[random.below(inputs.len())];
                    if kind == 24 {
                        let variants = (random.below(3) > 0).then(GraphModel::toggle_variants);
                        model.set_handle_variants(&definition, handle, variants);
                    } else {
                        model.set_handle_compiled(&definition, handle, random.below(2) == 0);
                    }
                }
                "enum"
            }
            // Type variables of the open group, and the types its nodes give them.
            26 | 27 => {
                let variables: Vec<String> = model
                    .active_document()
                    .type_variables
                    .iter()
                    .map(|v| v.id.clone())
                    .collect();
                let mut what = "type variable";
                match random.below(4) {
                    0 => {
                        what = "type variable added";
                        model.add_type_variable(&definition, &types[..2 + random.below(3)]);
                    }
                    1 if !variables.is_empty() => {
                        what = "type variable retyped";
                        model.set_type_variable(
                            &definition,
                            &variables[random.below(variables.len())],
                            None,
                            Some(&types[..1 + random.below(4)]),
                        );
                    }
                    2 if !variables.is_empty() => {
                        what = "type variable removed";
                        model.remove_type_variable(
                            &definition,
                            &variables[random.below(variables.len())],
                        );
                    }
                    _ => {
                        // A handle typed by a variable, or a node that gives it a type.
                        let inputs: Vec<String> = model
                            .active_document()
                            .inputs
                            .iter()
                            .map(|h| h.id.clone())
                            .collect();
                        if !variables.is_empty() && !inputs.is_empty() {
                            what = "input typed by a variable";
                            model.set_handle_type(
                                &definition,
                                GroupSide::Input,
                                &inputs[random.below(inputs.len())],
                                shader_graph::types::HandleType::Variable {
                                    variable: variables[random.below(variables.len())].clone(),
                                },
                            );
                        }
                    }
                }
                what
            }
            // A value given to an input of a group node, a value, or the group made local, or
            // another instance of a library group.
            28 | 29 => {
                let groups: Vec<(String, String)> = model
                    .active_document()
                    .nodes()
                    .iter()
                    .filter_map(|n| n.definition_ref().map(|d| (n.id.clone(), d.to_owned())))
                    .collect();
                if kind == 28 && !groups.is_empty() {
                    let (node, definition) = &groups[random.below(groups.len())];
                    let inputs: Vec<String> = model
                        .project()
                        .document(definition)
                        .map(|d| d.inputs.iter().map(|h| h.id.clone()).collect())
                        .unwrap_or_default();
                    if !inputs.is_empty() {
                        let value = random.below(100) as f64 / 100.0;
                        model.set_input_value(
                            node,
                            &inputs[random.below(inputs.len())],
                            Some(InputValue::from(value)),
                        );
                    }
                    "group value"
                } else if random.below(2) == 0 {
                    let library = shader_graph::library::entries();
                    if !library.is_empty() {
                        let entry = &library[random.below(library.len())];
                        model.add_group_instance(&entry.reference, Point { x: 0.0, y: 0.0 });
                    }
                    "library group"
                } else {
                    let library: Vec<String> = groups
                        .iter()
                        .filter(|(_, d)| shader_graph::library::is_library_ref(d))
                        .map(|(n, _)| n.clone())
                        .collect();
                    if !library.is_empty() {
                        model.deep_clone_group(&library[random.below(library.len())]);
                    }
                    "made local"
                }
            }
            _ => {
                // The interface of the open document, a group the root may show.
                let side = if random.below(2) == 0 {
                    GroupSide::Input
                } else {
                    GroupSide::Output
                };
                let handles: Vec<String> = match side {
                    GroupSide::Input => model.active_document().inputs.iter(),
                    GroupSide::Output => model.active_document().outputs.iter(),
                }
                .map(|h| h.id.clone())
                .collect();
                match random.below(4) {
                    0 => {
                        model.add_handle(
                            &definition,
                            side,
                            types[random.below(types.len())].into(),
                            None,
                            None,
                        );
                    }
                    1 if !handles.is_empty() => {
                        model.remove_handle(
                            &definition,
                            side,
                            &handles[random.below(handles.len())],
                        );
                    }
                    2 if !handles.is_empty() => {
                        model.set_handle_type(
                            &definition,
                            side,
                            &handles[random.below(handles.len())],
                            types[random.below(types.len())].into(),
                        );
                    }
                    _ if !handles.is_empty() && side == GroupSide::Input => {
                        let value = random.below(100) as f64 / 100.0;
                        model.set_handle_default(
                            &definition,
                            &handles[random.below(handles.len())],
                            Some(InputValue::from(value)),
                        );
                    }
                    _ => {}
                }
                "interface"
            }
        };
        let label = format!("{path}, seed {seed}, edit {edit} ({what} in {at:?})");
        if std::env::var_os("PLAN_REUSE_TRACE").is_some() {
            eprintln!("{label}");
        }
        let planned = if edit < from {
            advance(&model, &label)
        } else {
            check(&model, &label)
        };
        if !planned {
            model.undo();
        }
    }
}

#[test]
fn every_kind_of_edit_leaves_plans_and_analyses_as_fresh_ones() {
    on_every_core(&[1, 2, 3], |&seed| {
        wide_session_with("perf/demo.json", 80, seed, false, 0, true);
    });
    fn session(path: &str) {
        wide_session_with(path, 14, 7, false, 0, true);
    }
    on_feature_projects(session);
}

/// The interface of the root edited under nodes that read it: the nodes aren't changed, what
/// they read is.
#[test]
fn edits_to_the_root_interface_leave_plans_as_fresh_ones() {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::WgslType;
    let mut model = GraphModel::default();
    let tint = model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::Vec3f.into(),
            None,
            None,
        )
        .expect("added");
    let input = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.is(shader_graph::graph::GROUP_INPUT))
        .expect("the root's input")
        .id
        .clone();
    let sin = model.add_node("sin", Point::default()).expect("added");
    let out = model
        .add_node("frag-output", Point::default())
        .expect("added");
    assert!(model.connect(Connection::new(&input, &tint.id, &sin, "e")));
    assert!(model.connect(Connection::new(&sin, "result", &out, "color")));
    assert!(check(&model, "first"));
    for ty in [WgslType::Vec2f, WgslType::F32, WgslType::Vec4f] {
        model.set_handle_type(ROOT_ID, GroupSide::Input, &tint.id, ty.into());
        check(&model, &format!("retyped {ty:?}"));
    }
    model.set_handle_default(ROOT_ID, &tint.id, Some(InputValue::from(0.25)));
    check(&model, "default");
    model.remove_handle(ROOT_ID, GroupSide::Input, &tint.id);
    check(&model, "removed");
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

/// A plan made after a node is deleted compiles the frame values the deletion reached, not the
/// whole program again.
#[test]
fn deleting_nodes_one_after_another_grows_the_program_by_what_they_reached() {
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
    let mut before = steps(&model);
    let math: Vec<String> = model
        .root()
        .nodes()
        .iter()
        .filter(|n| ["add", "mul", "sin"].contains(&n.node_type.as_str()))
        .map(|n| n.id.clone())
        .collect();
    let mut deleted = 0;
    for id in math.iter().step_by(math.len() / 40 + 1) {
        assert!(model.delete_nodes(std::slice::from_ref(id), &[]));
        let now = steps(&model);
        // A plan that starts over is shorter, and so isn't the growth looked for.
        assert!(
            now <= before + before / 10,
            "{id} deleted: the program went from {before} to {now} steps"
        );
        before = now;
        deleted += 1;
    }
    assert!(deleted >= 20, "only {deleted} nodes were deleted");
    check(&model, "after the deletions");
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

/// Every feature project's path.
fn feature_projects() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/gpu");
    let mut paths: Vec<String> = std::fs::read_dir(&dir)
        .expect("the fixtures are there")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("project.json").exists())
        .map(|e| format!("gpu/{}/project.json", e.file_name().to_string_lossy()))
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    paths
}

/// Runs `session` on every feature project, on every core: each session builds its own model.
fn on_feature_projects(session: fn(&str)) {
    on_every_core(&feature_projects(), |path| session(path));
}

#[test]
fn feature_projects_reusing_plans_match_fresh_ones() {
    on_feature_projects(session);
}

/// Nodes of the root deleted in turn and brought back (a project of many nodes, every few):
/// a deleted node leaves its zone's boundaries, its neighbours' links and the passes that read
/// it, which the plan after it must not keep.
fn deleting_each_node(path: &str) {
    let mut model = fixture(path);
    if !check(&model, "first plan") {
        return;
    }
    let zones = model.zone_analysis(model.root());
    let ids: Vec<String> = model.root().nodes().iter().map(|n| n.id.clone()).collect();
    let every = ids.len() / 5 + 1;
    // The nodes that bound a zone, and a few of the others.
    let chosen: Vec<String> = ids
        .into_iter()
        .enumerate()
        .filter(|(at, id)| at % every == 0 || zones.zone_of_boundary.contains_key(id))
        .map(|(_, id)| id)
        .collect();
    for id in chosen {
        if !model.delete_nodes(std::slice::from_ref(&id), &[]) {
            continue;
        }
        let what = format!("{path}, {id} deleted");
        let planned = check(&model, &what);
        model.undo();
        if planned {
            check(&model, &format!("{what}, then undone"));
        }
    }
}

/// The same, without the undo, so that each plan follows another edit's.
fn deleting_nodes_one_after_another(path: &str) {
    let mut model = fixture(path);
    if !check(&model, "first plan") {
        return;
    }
    let ids: Vec<String> = model.root().nodes().iter().map(|n| n.id.clone()).collect();
    for id in ids.iter().step_by(ids.len() / 8 + 1) {
        if model.delete_nodes(std::slice::from_ref(id), &[]) {
            check(&model, &format!("{path}, {id} deleted"));
        }
    }
}

/// A group that holds a Workgroup Share its outputs don't read still gets a function for each
/// call in a compute zone; one that doesn't, a function the calls share. Deleting the Share, which
/// no node the calls are made from reaches, changes what a plan makes of them.
#[test]
fn deleting_what_makes_calls_share_no_function_remakes_the_pass_that_calls_them() {
    let mut model = fixture("gpu/feature-compute-zone-group-share/project.json");
    assert!(check(&model, "first plan"));
    let definition = model
        .root()
        .nodes()
        .iter()
        .find_map(|n| n.definition_ref().map(str::to_owned))
        .expect("a group call");
    let path = model.path_to_definition(&definition).expect("a path");
    model.jump_to_path(path);
    // The Workgroup Read goes: the group's output no longer reaches the Share.
    assert!(model.delete_nodes(&["tile-read".to_owned()], &[]));
    model.jump_to_path(Vec::new());
    assert!(check(&model, "the read deleted"));
    let path = model.path_to_definition(&definition).expect("a path");
    model.jump_to_path(path);
    assert!(model.delete_nodes(&["tile-share".to_owned()], &[]));
    model.jump_to_path(Vec::new());
    assert!(check(&model, "the share deleted"));
}

// Deleting a node leaves a plan reusing the earlier one as a fresh one.

#[test]
fn deleting_each_node_of_the_large_project_leaves_plans_as_fresh_ones() {
    deleting_each_node("perf/large.json");
}

#[test]
fn deleting_nodes_of_the_large_project_one_after_another_leaves_plans_as_fresh_ones() {
    deleting_nodes_one_after_another("perf/large.json");
}

#[test]
fn deleting_nodes_of_the_demo_leaves_plans_as_fresh_ones() {
    deleting_each_node("perf/demo.json");
    deleting_nodes_one_after_another("perf/demo.json");
}

#[test]
fn deleting_nodes_of_feature_projects_leaves_plans_as_fresh_ones() {
    on_every_core(&feature_projects(), |path| deleting_each_node(path));
}

// ---- What a reused pass is checked against ----

/// A small project to edit, whose plan is compared with a fresh one after each edit.
struct Scene {
    model: GraphModel,
}

impl Scene {
    fn new() -> Self {
        Self {
            model: GraphModel::default(),
        }
    }

    fn add(&mut self, kind: &str) -> String {
        self.model
            .add_node(kind, Point { x: 0.0, y: 0.0 })
            .unwrap_or_else(|| panic!("adds {kind}"))
    }

    fn link(&mut self, from: (&str, &str), to: (&str, &str)) {
        let link = Connection::new(from.0, from.1, to.0, to.1);
        assert!(self.model.is_valid_connection(&link), "invalid {link:?}");
        assert!(self.model.connect(link));
    }

    fn output(&mut self) -> String {
        let found = self
            .model
            .root()
            .nodes()
            .iter()
            .find(|n| n.is(shader_graph::graph::FRAG_OUTPUT))
            .map(|n| n.id.clone());
        found.unwrap_or_else(|| self.add("frag-output"))
    }

    /// A Declare of a vec2f holding `x` and `y`.
    fn declared_vec2(&mut self, x: f64, y: f64) -> String {
        let declared = self.add("declare");
        self.set_type(&declared, shader_graph::types::WgslType::Vec2f);
        self.model.set_input_value(&declared, "x", Some(x.into()));
        self.model.set_input_value(&declared, "y", Some(y.into()));
        declared
    }

    fn set_type(&mut self, node: &str, ty: shader_graph::types::WgslType) {
        self.model.set_node_type(node, Some(ty));
    }

    fn check(&self, what: &str) {
        assert!(check(&self.model, what), "{what}: the project has no plan");
    }
}

/// A repeat zone of four iterations adding the pixel's position to its item, shown through a declare.
fn counted_zone(s: &mut Scene) -> (String, String, String, String) {
    use shader_graph::types::WgslType;
    use shader_graph::zones::ZoneKind;
    let input = s
        .model
        .create_zone(ZoneKind::Repeat, Point::default())
        .expect("a zone");
    let item = s.model.zone_items_of(&input)[0].id.clone();
    let output_id = s.model.zone_nodes(&input).expect("its nodes").output.id;
    s.model
        .set_input_value(&input, "iterations", Some(InputValue::from(4.0)));
    let uv = s.add("uv");
    let split = s.add("separate-vector");
    let add = s.add("add");
    let declare = s.add("declare");
    let out = s.output();
    s.set_type(&declare, WgslType::Vec4f);
    s.link((&uv, "uv"), (&split, "v"));
    s.link((&input, &item), (&add, "operands"));
    s.link((&split, "x"), (&add, "operands"));
    s.link((&add, "result"), (&output_id, &item));
    s.link((&output_id, &item), (&declare, "x"));
    s.link((&declare, "value"), (&out, "color"));
    (input, item, split, add)
}

/// A node of the root drawn after a link into the pixel's `uv`.
fn uv_into_sin(s: &mut Scene) -> (String, String) {
    let uv = s.add("uv");
    let sin = s.add("sin");
    let out = s.output();
    s.link((&uv, "uv"), (&sin, "e"));
    s.link((&sin, "result"), (&out, "color"));
    (uv, sin)
}

fn node_data_edit() {
    let mut s = Scene::new();
    let (zone, ..) = counted_zone(&mut s);
    s.check("a loop");
    s.model.set_zone_unroll(&zone, true);
    s.check("unrolled");
}

fn link_replaced() {
    let mut s = Scene::new();
    let (_, sin) = uv_into_sin(&mut s);
    s.check("first");
    let other = s.add("uv");
    s.link((&other, "uv"), (&sin, "e"));
    s.check("the link's source changed");
}

fn zone_gained() {
    let mut s = Scene::new();
    let (zone, item, split, add) = counted_zone(&mut s);
    // A chain computed per pixel before the loop, which the loop adds.
    let (first, second) = (s.add("sin"), s.add("sin"));
    s.link((&split, "y"), (&first, "e"));
    s.link((&first, "result"), (&second, "e"));
    s.link((&second, "result"), (&add, "operands"));
    s.check("outside the zone");
    // The chain now depends on the zone's item, so it is inside the loop.
    s.link((&zone, &item), (&first, "e"));
    s.check("inside the zone");
}

fn interface_compiled_in() {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::WgslType;
    let mut s = Scene::new();
    let count = s
        .model
        .add_handle(ROOT_ID, GroupSide::Input, WgslType::I32.into(), None, None)
        .expect("added");
    s.model.set_handle_compiled(ROOT_ID, &count.id, true);
    s.model
        .set_handle_default(ROOT_ID, &count.id, Some(InputValue::from(3.0)));
    let input = s
        .model
        .root()
        .nodes()
        .iter()
        .find(|n| n.is(shader_graph::graph::GROUP_INPUT))
        .expect("the root's input")
        .id
        .clone();
    let declare = s.add("declare");
    s.set_type(&declare, WgslType::I32);
    let out = s.output();
    s.link((&input, &count.id), (&declare, "x"));
    s.link((&declare, "value"), (&out, "color"));
    s.check("three");
    s.model
        .set_handle_default(ROOT_ID, &count.id, Some(InputValue::from(5.0)));
    s.check("five");
}

fn type_forced_upstream() {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::WgslType;
    let mut s = Scene::new();
    let tint = s
        .model
        .add_handle(
            ROOT_ID,
            GroupSide::Input,
            WgslType::Vec3f.into(),
            None,
            None,
        )
        .expect("added");
    let input = s
        .model
        .root()
        .nodes()
        .iter()
        .find(|n| n.is(shader_graph::graph::GROUP_INPUT))
        .expect("the root's input")
        .id
        .clone();
    let uv = s.add("uv");
    let mul = s.add("mul");
    let out = s.output();
    s.link((&input, &tint.id), (&mul, "operands"));
    s.link((&uv, "uv"), (&mul, "operands"));
    s.link((&mul, "result"), (&out, "color"));
    s.check("a vector");
    s.model
        .set_handle_type(ROOT_ID, GroupSide::Input, &tint.id, WgslType::Vec2f.into());
    s.check("a vector of two");
}

/// A value hoisted out of the shader that stops being a frame value: what feeds it goes per pixel.
fn frame_value_lost() {
    let mut s = Scene::new();
    let (value, feeder, hoisted) = (s.add("declare"), s.add("sin"), s.add("sin"));
    let (uv, split, mul) = (s.add("uv"), s.add("separate-vector"), s.add("mul"));
    let out = s.output();
    s.link((&value, "value"), (&feeder, "e"));
    s.link((&feeder, "result"), (&hoisted, "e"));
    s.link((&uv, "uv"), (&split, "v"));
    s.link((&split, "x"), (&mul, "operands"));
    s.link((&hoisted, "result"), (&mul, "operands"));
    s.link((&mul, "result"), (&out, "color"));
    s.check("a frame value");
    // The feeder is no longer computed once a frame, which what it feeds is made of.
    s.link((&split, "y"), (&feeder, "e"));
    s.check("per pixel");
}

/// An Aspect UV drawn, then given a value for the input it falls back on by a Declare, then
/// left without again.
fn fallback_value_given() {
    use shader_graph::library::entries;
    let mut s = Scene::new();
    let aspect = entries()
        .iter()
        .find(|e| e.id == "std-aspect-uv")
        .expect("in the library");
    let input = aspect
        .definition()
        .inputs
        .iter()
        .find(|h| h.label == "Coordinates")
        .map(|h| h.id.clone())
        .expect("its coordinates");
    let output = aspect
        .definition()
        .outputs
        .first()
        .map(|h| h.id.clone())
        .expect("its output");
    let group = s
        .model
        .add_group_instance(&aspect.reference, Point { x: 0.0, y: 0.0 })
        .expect("added");
    let out = s.output();
    s.link((&group, &output), (&out, "color"));
    s.check("falling back");
    let declared = s.declared_vec2(0.25, 0.75);
    s.link((&declared, "value"), (&group, &input));
    s.check("given a value");
    assert!(s.model.delete_nodes(&[declared], &[]));
    s.check("without again");
}

/// A Sample Texture sampling at the pixel's uv, then at a Declare's, then at the pixel's again.
fn sample_uv_given() {
    use shader_graph::passes::TextureFormat;
    let mut s = Scene::new();
    let uv = s.add("uv");
    let texture = s.add("render-texture");
    let item = s.model.render_items_of(&texture)[0].id.clone();
    s.model
        .set_render_item_format(&texture, &item, TextureFormat::Rgba32Float);
    s.link((&uv, "uv"), (&texture, &item));
    let sample = s.add("sample-texture");
    s.link((&texture, &item), (&sample, "texture"));
    let out = s.output();
    s.link((&sample, "color"), (&out, "color"));
    s.check("falling back");
    let declared = s.declared_vec2(0.25, 0.75);
    s.link((&declared, "value"), (&sample, "uv"));
    s.check("given a value");
    assert!(s.model.delete_nodes(&[declared], &[]));
    s.check("without again");
}

/// One thing a pass is made from, an edit to it, and the checks a reused pass passes for it.
///
/// Where several checks are listed, each of them alone sees the edit and they are all needed to
/// miss it: what one catches directly, another catches through what it changes. No test shows
/// `Check::Seeds` (no edit through the model brings an output ahead of the one drawn, as an
/// output can't be deleted), `Check::Buffers`, `Check::Refusals`, `Check::Varying` or
/// `Check::Dynamics` (the digest of what a hoisting decision looks at sees what its answers
/// depend on: 61 demo sessions and 304 of the fixtures' with it off made plans as fresh ones)
/// seeing an edit that the others miss; they answer questions generation asks, and stay.
struct Aimed {
    what: &'static str,
    off: &'static [shader_graph::codegen::Check],
    run: fn(),
}

fn aimed() -> Vec<Aimed> {
    use shader_graph::codegen::Check;
    vec![
        Aimed {
            what: "a node's data, with nothing else changed",
            off: &[
                Check::Node,
                Check::FrameValues,
                Check::Hoists,
                Check::Dynamics,
            ],
            run: node_data_edit,
        },
        Aimed {
            what: "a link into a node replaced",
            off: &[Check::Links],
            run: link_replaced,
        },
        Aimed {
            what: "the zone a node is in",
            off: &[Check::Zone, Check::Links],
            run: zone_gained,
        },
        Aimed {
            what: "the root's interface compiled in",
            off: &[Check::Meta],
            run: interface_compiled_in,
        },
        Aimed {
            what: "the type a root input has",
            off: &[Check::Types, Check::Meta, Check::Links],
            run: type_forced_upstream,
        },
        Aimed {
            what: "a link inside a group replaced",
            off: &[Check::GroupLinks, Check::Hoists],
            run: group_link_replaced,
        },
        Aimed {
            what: "a link inside a group the group calls replaced",
            off: &[Check::GroupNested, Check::Hoists],
            run: nested_link_replaced,
        },
        Aimed {
            what: "the default of a group's input",
            off: &[Check::GroupInterface],
            run: default_edited,
        },
        Aimed {
            what: "a hoisted value that goes per pixel",
            off: &[Check::FrameValues, Check::Hoists, Check::Dynamics],
            run: frame_value_lost,
        },
    ]
}

/// A link given to an input that falls back, and taken away again, is an edit like any other:
/// the plans reusing earlier ones are the fresh ones.
#[test]
fn a_link_given_to_an_input_that_falls_back_leaves_plans_as_fresh_ones() {
    fallback_value_given();
    sample_uv_given();
}

/// Runs `run` with `checks` off, and whether a plan then differed from a fresh one.
fn differs_without(checks: &[shader_graph::codegen::Check], run: impl FnOnce()) -> bool {
    shader_graph::codegen::disable_checks(checks);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    std::panic::set_hook(hook);
    shader_graph::codegen::disable_checks(&[]);
    result.is_err()
}

#[test]
fn an_edit_to_what_a_pass_was_made_from_remakes_it() {
    for scene in aimed() {
        (scene.run)();
        assert!(
            differs_without(scene.off, scene.run),
            "{}: with {:?} off, the plans are still fresh ones",
            scene.what,
            scene.off
        );
    }
}

/// Edits of every kind in sessions, which hold the answers the aimed edits don't reach.
#[test]
fn the_other_checks_of_a_reused_pass_are_needed_by_sessions() {
    use shader_graph::codegen::Check;
    type Session = (&'static [Check], fn());
    // Each session is the first edits of a seed, up to the one the check is needed for.
    let sessions: [Session; 5] = [
        (&[Check::Links], || wide_session("perf/demo.json", 2, 36)),
        (&[Check::Group], || wide_session("perf/demo.json", 3, 15)),
        (&[Check::Textures], || wide_session("perf/demo.json", 2, 13)),
        (&[Check::States], || {
            wide_session("gpu/loop-value-0/project.json", 9, 7)
        }),
        (&[Check::Hoists], || wide_session("perf/demo.json", 2, 28)),
    ];
    for (off, run) in sessions {
        assert!(
            differs_without(off, run),
            "with {off:?} off, the sessions' plans are still fresh ones"
        );
    }
}

/// What the plans of links made and undone one after another made again, and of that what came out
/// as it was.
fn remade_by_links(path: &str, edits: usize) -> (usize, usize, usize) {
    let mut model = fixture(path);
    assert!(check(&model, "the project"));
    let connections = links(&model, ROOT_ID, 60);
    let mut made = 0;
    for link in connections.iter().take(edits) {
        if model.connect(link.clone()) {
            made += 1;
            assert!(check(&model, "a link"));
        }
    }
    for _ in 0..made {
        model.undo();
        assert!(check(&model, "an undone link"));
    }
    TALLY.with_borrow(|tally| (tally.passes, tally.remade, tally.identical))
}

/// `remade_by_links` for nodes added and linked, then nodes deleted.
fn remade_by_nodes(path: &str, edits: usize) -> (usize, usize, usize) {
    let mut model = fixture(path);
    assert!(check(&model, "the project"));
    let connections = links(&model, ROOT_ID, 60);
    let sources: Vec<String> = model
        .root()
        .nodes()
        .iter()
        .filter(|n| n.node_type == "declare")
        .map(|n| n.id.clone())
        .collect();
    for (i, target) in connections
        .iter()
        .take(edits)
        .map(|c| &c.target)
        .enumerate()
    {
        let node = model
            .add_node("sin", Point { x: 0.0, y: 0.0 })
            .expect("added");
        let linked_in = Connection::new(&sources[i % sources.len()], "value", &node, "e");
        let linked_out = Connection::new(&node, "result", target, "operands");
        assert!(model.connect(linked_in));
        check(&model, "a node linked in");
        if model.connect(linked_out) {
            assert!(check(&model, "a node linked out"));
        }
    }
    let math: Vec<String> = model
        .root()
        .nodes()
        .iter()
        .filter(|n| ["add", "mul", "sin"].contains(&n.node_type.as_str()))
        .map(|n| n.id.clone())
        .collect();
    for id in math.iter().step_by(math.len() / edits + 1) {
        if model.delete_nodes(std::slice::from_ref(id), &[]) {
            check(&model, "a node deleted");
        }
    }
    TALLY.with_borrow(|tally| (tally.passes, tally.remade, tally.identical))
}

/// What the plans of edits inside groups made again, and of that what came out as it was: a node
/// dropped in, two nodes linked that nothing reads, a value edited upstream of one of several
/// outputs, and a second output linked.
fn remade_in_group_edits(path: &str, links: bool) -> (usize, usize, usize) {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::WgslType;
    let mut model = fixture(path);
    assert!(check(&model, "the project"));
    // With `links`, the edits before a link are made and not compared: the other variant
    // compares them.
    let step = |model: &GraphModel, what: &str| {
        if links {
            advance(model, what);
        } else {
            check(model, what);
        }
    };
    let documents: Vec<(String, Vec<String>)> = {
        let mut keys: Vec<&String> = model
            .project()
            .definitions
            .keys()
            .filter(|k| !shader_graph::library::is_library_ref(k))
            .collect();
        keys.sort();
        keys.into_iter()
            .filter_map(|k| model.path_to_definition(k).map(|p| (k.clone(), p)))
            .collect()
    };
    for (key, at) in documents {
        model.jump_to_path(at.clone());
        let at = format!("{path}: {key}");
        model.add_node("add", Point { x: 0.0, y: 0.0 });
        step(&model, &format!("{at}: a node dropped"));
        let declare_node = model
            .add_node("declare", Point { x: 0.0, y: 0.0 })
            .expect("added");
        let mul = model
            .add_node("mul", Point { x: 0.0, y: 0.0 })
            .expect("added");
        step(&model, &format!("{at}: two nodes added"));
        let unread = Connection::new(&declare_node, "value", &mul, "operands");
        if model.connect(unread) {
            step(&model, &format!("{at}: two nodes nothing reads linked"));
        }
        model.set_input_value(&declare_node, "x", Some(InputValue::from(0.3)));
        step(&model, &format!("{at}: an unread value edited"));
        // What feeds the output: the value of a declare node that something reads.
        let feeding: Vec<String> = model
            .active_document()
            .edges()
            .iter()
            .filter(|e| {
                model
                    .active_document()
                    .node(&e.source)
                    .is_some_and(|n| n.node_type == "declare")
            })
            .map(|e| e.source.clone())
            .take(3)
            .collect();
        for (i, node) in feeding.iter().enumerate() {
            model.set_input_value(node, "x", Some(InputValue::from(0.1 + i as f64 / 10.0)));
            step(&model, &format!("{at}: a value upstream edited"));
        }
        // A second output, linked from the new nodes, then edited.
        let output = model
            .active_document()
            .nodes()
            .iter()
            .find(|n| n.node_type == "group-output")
            .map(|n| n.id.clone());
        let definition = model.active_definition_ref();
        if let (Some(output), Some(handle)) = (
            output,
            model.add_handle(
                &definition,
                GroupSide::Output,
                WgslType::F32.into(),
                None,
                None,
            ),
        ) {
            step(&model, &format!("{at}: an output added"));
            let link = Connection::new(&mul, "result", &output, &handle.id);
            if model.connect(link) {
                step(&model, &format!("{at}: the second output linked"));
            }
            let source = Connection::new(&declare_node, "value", &mul, "operands");
            model.connect(source);
            step(&model, &format!("{at}: the second output fed"));
            model.set_input_value(&declare_node, "x", Some(InputValue::from(0.9)));
            step(
                &model,
                &format!("{at}: what feeds the second output edited"),
            );
        }
        // A link between nodes the first output reads, and its removal.
        if links
            && let Some(link) = random_link(&model, &mut Random(7))
            && model.connect(link)
        {
            check(&model, &format!("{at}: a link made"));
        }
    }
    TALLY.with_borrow(|tally| (tally.passes, tally.remade, tally.identical))
}

/// Random edits of every kind inside groups leave plans as fresh ones.
#[test]
fn random_edits_inside_groups_reusing_plans_match_fresh_ones() {
    on_every_core(&[11, 12, 13, 14, 15], |&seed| {
        wide_session_with("perf/demo.json", 60, seed, true, 0, true);
    });
}

/// Edits inside groups make again the passes calling them, and almost none of them as they were.
#[test]
fn edits_inside_groups_leave_the_passes_they_did_not_change_as_they_were() {
    let (path, most_remade, most_identical) = ("perf/demo.json", 135, 45);
    let (passes, remade, identical) = remade_in_group_edits(path, false);
    eprintln!(
        "GROUPS {path}: of {passes} passes, {remade} were made again, {identical} of them as they were"
    );
    assert!(remade <= most_remade && identical <= most_identical);
}

/// A link made inside one group, then edits inside the others, leave the plans as fresh ones: the
/// frame uniforms of the groups' nodes included (the large project's groups give the same).
#[test]
fn a_link_in_one_group_and_edits_in_another_keep_the_frame_uniforms() {
    remade_in_group_edits("perf/demo.json", true);
}

/// A plan after an edit makes again the passes the edit changed, and almost none it left as they
/// were: `most` of each. A test for each project and kind of edit, as together they take longer
/// than the rest of the suite.
fn remakes_at_most(
    (passes, remade, identical): (usize, usize, usize),
    (most_remade, most_identical): (usize, usize),
) {
    assert!(
        remade <= most_remade && identical <= most_identical,
        "of {passes} passes, {remade} were made again (at most {most_remade}), {identical} of them as they were (at most {most_identical})"
    );
}

#[test]
fn links_leave_the_passes_of_the_demo_they_did_not_change() {
    remakes_at_most(remade_by_links("perf/demo.json", 30), (26, 2));
}

#[test]
fn links_leave_the_passes_of_the_large_project_they_did_not_change() {
    remakes_at_most(remade_by_links("perf/large.json", 12), (26, 0));
}

#[test]
fn nodes_leave_the_passes_of_the_demo_they_did_not_change() {
    remakes_at_most(remade_by_nodes("perf/demo.json", 30), (29, 7));
}

#[test]
fn nodes_leave_the_passes_of_the_large_project_they_did_not_change() {
    remakes_at_most(remade_by_nodes("perf/large.json", 12), (33, 0));
}

#[test]
fn an_edit_after_an_undo_starts_from_the_state_the_undo_returned_to() {
    let mut model = fixture("perf/large.json");
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    let links = links(&model, ROOT_ID, 8);
    let before = model.render_plan(&options).expect("the plan generates");
    assert!(model.connect(links[0].clone()));
    let first = model.render_plan(&options).expect("the plan generates");
    assert!(model.undo());
    // No plan is made after the undo.
    assert!(model.connect(links[1].clone()));
    let second = model.render_plan(&options).expect("the plan generates");
    // Each link adds as many steps as the other: from the plan undone, the program keeps the
    // steps of both, from the state undone to it keeps those of the one link.
    let (undone, now) = (first.plan.frame.steps.len(), second.plan.frame.steps.len());
    assert!(
        now < undone + 12,
        "the plan has {now} steps, the one undone {undone} and the one undone to {}",
        before.plan.frame.steps.len()
    );
    assert!(check(&model, "after an undo and an edit"));
}

#[test]
fn an_edit_that_changes_no_link_analysis_gives_an_empty_change() {
    let mut model = fixture("perf/demo.json");
    let ask = |model: &GraphModel, since: Value| -> Value {
        let query: Query = serde_json::from_value(
            serde_json::json!({ "kind": "linkAnalysis", "args": { "path": [], "since": since } }),
        )
        .expect("a query");
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON")
    };
    let first = ask(&model, Value::Null);
    assert_eq!(first["full"], true);
    assert!(!first["pass"].as_object().expect("an object").is_empty());
    let node = model.root().nodes()[0].id.clone();
    model
        .apply(
            &serde_json::from_value(serde_json::json!({
                "kind": "moveNodes",
                "args": { "from": { node.clone(): { "x": 0.0, "y": 0.0 } }, "offset": { "x": 5.0, "y": 0.0 } }
            }))
            .expect("a command"),
        )
        .expect("applies");
    let second = ask(&model, first["version"].clone());
    assert_eq!(second["full"], false);
    for key in ["pass", "outputs", "frame"] {
        assert!(
            second[key].as_object().expect("an object").is_empty(),
            "{key}"
        );
    }
    assert_eq!(second["version"], first["version"]);
    // Asked with a version it doesn't hold, it answers whole.
    assert_eq!(
        ask(
            &model,
            serde_json::json!(first["version"].as_u64().unwrap_or(0) + 1000)
        )["full"],
        true
    );
}

/// Sessions named by the environment, for sweeping many seeds:
/// `PLAN_REUSE_SWEEP=<fixture>:<first seed>:<count>:<edits>:<groups|all>`; with
/// `PLAN_REUSE_FROM=<edit>`, plans are compared from that edit on (see `wide_session_from`).
#[test]
fn sessions_named_by_the_environment_match_fresh_ones() {
    let Ok(sweep) = std::env::var("PLAN_REUSE_SWEEP") else {
        return;
    };
    let parts: Vec<&str> = sweep.split(':').collect();
    let [path, first, count, edits, scope] = parts[..] else {
        panic!("PLAN_REUSE_SWEEP is <fixture>:<first seed>:<count>:<edits>:<groups|all>");
    };
    let (first, count): (u64, u64) = (
        first.parse().expect("a seed"),
        count.parse().expect("a count"),
    );
    // `PLAN_REUSE_OFF=GroupLinks,Links` switches checks off, to see whether sessions need them.
    if let Ok(off) = std::env::var("PLAN_REUSE_OFF") {
        use shader_graph::codegen::Check::*;
        let all = [
            Node,
            Links,
            Types,
            Zone,
            Group,
            GroupLinks,
            GroupNested,
            GroupInterface,
            Meta,
            Seeds,
            Textures,
            Buffers,
            States,
            FrameValues,
            Refusals,
            Varying,
            Hoists,
            Dynamics,
        ];
        let off: Vec<_> = off
            .split(',')
            .map(|name| {
                *all.iter()
                    .find(|check| format!("{check:?}") == name)
                    .unwrap_or_else(|| panic!("no check named {name}"))
            })
            .collect();
        shader_graph::codegen::disable_checks(&off);
    }
    for seed in first..first + count {
        let from =
            std::env::var("PLAN_REUSE_FROM").map_or(0, |from| from.parse().expect("an edit"));
        wide_session_with(
            path,
            edits.parse().expect("edits"),
            seed,
            scope == "groups",
            from,
            true,
        );
    }
}

/// A group in the open document, with an input of a type and a scalar output: its node, its
/// definition, and the two handles.
fn new_group(
    s: &mut Scene,
    input_type: shader_graph::types::WgslType,
) -> (String, String, String, String) {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::WgslType;
    let node = s
        .model
        .create_group(Point::default())
        .expect("a group node");
    let definition = s
        .model
        .active_document()
        .node(&node)
        .and_then(|n| n.definition_ref().map(str::to_owned))
        .expect("its definition");
    let input = s
        .model
        .add_handle(&definition, GroupSide::Input, input_type.into(), None, None)
        .expect("an input");
    let output = s
        .model
        .add_handle(
            &definition,
            GroupSide::Output,
            WgslType::F32.into(),
            None,
            None,
        )
        .expect("an output");
    (node, definition, input.id, output.id)
}

/// The open document's node of a kind.
fn node_of(s: &Scene, kind: &str) -> String {
    s.model
        .active_document()
        .nodes()
        .iter()
        .find(|n| n.is(kind))
        .map(|n| n.id.clone())
        .unwrap_or_else(|| panic!("a {kind} node"))
}

/// Opens a group's definition, runs `f` there, and returns to the document the scene was in.
fn inside<R>(s: &mut Scene, definition: &str, f: impl FnOnce(&mut Scene) -> R) -> R {
    let back = s.model.path().to_vec();
    let at = s.model.path_to_definition(definition).expect("a path");
    s.model.jump_to_path(at);
    let result = f(s);
    s.model.jump_to_path(back);
    result
}

/// What a group draws: the sine of the x of its input, from a Separate Vector. Returns the
/// Separate Vector and the sine.
fn sine_of_x(s: &mut Scene, definition: &str, input: &str, output: &str) -> (String, String) {
    inside(s, definition, |s| {
        let (group_in, group_out) = (
            node_of(s, shader_graph::graph::GROUP_INPUT),
            node_of(s, shader_graph::graph::GROUP_OUTPUT),
        );
        let (split, sin) = (s.add("separate-vector"), s.add("sin"));
        s.link((&group_in, input), (&split, "v"));
        s.link((&split, "x"), (&sin, "e"));
        s.link((&sin, "result"), (&group_out, output));
        (split, sin)
    })
}

/// The root drawing a group's output times the pixel's x, the group's input the pixel's uv.
fn draw_group(s: &mut Scene, group: &str, input: &str, output: &str) {
    let (uv, split, mul) = (s.add("uv"), s.add("separate-vector"), s.add("mul"));
    let out = s.output();
    s.link((&uv, "uv"), (&split, "v"));
    s.link((&uv, "uv"), (group, input));
    s.link((&split, "x"), (&mul, "operands"));
    s.link((group, output), (&mul, "operands"));
    s.link((&mul, "result"), (&out, "color"));
}

/// The default of a group's input, which the group's node falls back on, edited.
fn default_edited() {
    let mut s = Scene::new();
    let (group, definition, input, output) = new_group(&mut s, shader_graph::types::WgslType::F32);
    inside(&mut s, &definition, |s| {
        let (group_in, group_out) = (
            node_of(s, shader_graph::graph::GROUP_INPUT),
            node_of(s, shader_graph::graph::GROUP_OUTPUT),
        );
        // Per pixel, so the group's code is in the shader and its input is a uniform of it.
        let (uv, split, mul) = (s.add("uv"), s.add("separate-vector"), s.add("mul"));
        s.link((&uv, "uv"), (&split, "v"));
        s.link((&split, "x"), (&mul, "operands"));
        s.link((&group_in, &input), (&mul, "operands"));
        s.link((&mul, "result"), (&group_out, &output));
    });
    let out = s.output();
    s.link((&group, &output), (&out, "color"));
    s.model
        .set_handle_default(&definition, &input, Some(InputValue::from(0.25)));
    s.check("a default");
    s.model
        .set_handle_default(&definition, &input, Some(InputValue::from(0.75)));
    s.check("another default");
}

#[test]
fn a_default_edited_on_a_groups_input_is_the_value_its_calls_fall_back_on() {
    default_edited();
}

/// The types a group's input can take, which a call that links nothing to it falls back on,
/// widened and narrowed.
fn type_variable_retyped() {
    use shader_graph::graph::GroupSide;
    use shader_graph::types::{HandleType, WgslType};
    let mut s = Scene::new();
    let (group, definition, input, output) = new_group(&mut s, WgslType::F32);
    inside(&mut s, &definition, |s| {
        let (group_in, group_out) = (
            node_of(s, shader_graph::graph::GROUP_INPUT),
            node_of(s, shader_graph::graph::GROUP_OUTPUT),
        );
        s.link((&group_in, &input), (&group_out, &output));
    });
    let variable = s
        .model
        .add_type_variable(&definition, &[WgslType::F32, WgslType::Vec2f])
        .expect("a variable")
        .id;
    for side in [GroupSide::Input, GroupSide::Output] {
        let handle = if side == GroupSide::Input {
            &input
        } else {
            &output
        };
        s.model.set_handle_type(
            &definition,
            side,
            handle,
            HandleType::Variable {
                variable: variable.clone(),
            },
        );
    }
    let out = s.output();
    s.link((&group, &output), (&out, "color"));
    s.check("two types");
    for types in [
        &[WgslType::Vec3f, WgslType::F32][..],
        &[WgslType::Vec4f][..],
    ] {
        s.model
            .set_type_variable(&definition, &variable, None, Some(types));
        s.check(&format!("{types:?}"));
    }
}

#[test]
fn a_type_variable_retyped_is_not_the_plan_it_was() {
    type_variable_retyped();
}

/// A link inside a group that draws the sine of the x of its input replaced by one from the y:
/// no node, value or type of the group changes.
fn group_link_replaced() {
    let mut s = Scene::new();
    let (group, definition, input, output) =
        new_group(&mut s, shader_graph::types::WgslType::Vec2f);
    let (split, sin) = sine_of_x(&mut s, &definition, &input, &output);
    draw_group(&mut s, &group, &input, &output);
    s.check("x");
    inside(&mut s, &definition, |s| s.link((&split, "y"), (&sin, "e")));
    s.check("y");
}

/// The same inside a group the group calls.
fn nested_link_replaced() {
    let mut s = Scene::new();
    let (outer, outer_definition, outer_input, outer_output) =
        new_group(&mut s, shader_graph::types::WgslType::Vec2f);
    let (inner_definition, split, sin) = inside(&mut s, &outer_definition, |s| {
        let (inner, definition, input, output) = new_group(s, shader_graph::types::WgslType::Vec2f);
        let (split, sin) = sine_of_x(s, &definition, &input, &output);
        let (group_in, group_out) = (
            node_of(s, shader_graph::graph::GROUP_INPUT),
            node_of(s, shader_graph::graph::GROUP_OUTPUT),
        );
        s.link((&group_in, &outer_input), (&inner, &input));
        s.link((&inner, &output), (&group_out, &outer_output));
        (definition, split, sin)
    });
    draw_group(&mut s, &outer, &outer_input, &outer_output);
    s.check("x");
    inside(&mut s, &inner_definition, |s| {
        s.link((&split, "y"), (&sin, "e"));
    });
    s.check("y");
}

/// A group added to a definition, which nothing it makes reaches, decides whether the call of
/// the definition hoists its values to the frame block. (32 edits of the demo from seed 268.)
#[test]
fn a_node_nothing_reaches_can_make_a_group_call_hoist() {
    wide_session_from("perf/demo.json", 32, 268, 29);
}

/// A link removed from a node in a zone changes what the zone's boundary answers, with no link
/// from the node to it. (44 edits of the blue noise fixture from seed 32.)
#[test]
fn a_zone_boundary_is_asked_again_when_a_node_in_the_zone_is_reached() {
    wide_session("gpu/blue-noise-tile/project.json", 44, 32);
}

#[test]
fn a_value_read_twice_is_one_step_in_a_fresh_plan_too() {
    wide_session_from("perf/demo.json", 51, 155, 48);
}

/// A step an earlier plan kept that no value read, found again by a value read from the same
/// uniform, is read by a plan whose earlier plan doesn't hold the uniform: the plan registered it
/// itself. (58 edits of the demo from seed 3, which stopped on the earlier plan's assertion.)
#[test]
fn a_uniform_read_again_by_a_step_nothing_read_is_registered() {
    wide_session_from("perf/demo.json", 58, 3, 55);
}

/// What the analysis found of an output that needed its own result holds where the walk began,
/// not for the output: a later analysis asks again. (110 edits of a components fixture from
/// seed 46; the stabilize fixture's 79 from the same seed fail alike.)
#[test]
fn an_answer_that_needed_its_own_result_is_not_taken_by_a_later_analysis() {
    wide_session("gpu/components-roundtrip-luma/project.json", 110, 46);
}

/// The order a pass writes its statements in doesn't depend on the order of the links, which its
/// reads don't hold. (7 edits of the compute zone fixture from seed 13.)
#[test]
fn the_order_of_statements_does_not_depend_on_the_order_of_links() {
    wide_session("gpu/feature-compute-zone-group-share/project.json", 7, 13);
}

/// Whether a call of a group hoists a value depends on what its inputs are linked to, not only
/// on whether they vary with the frame: a call asked first doesn't decide for the others that
/// call the same group. (9 edits of the simplex noise fixture from seed 12.)
#[test]
fn calls_of_one_group_decide_whether_they_hoist_each_for_itself() {
    wide_session("gpu/noise-time-1080p-simplex-3d/project.json", 9, 12);
}

/// A plan the cache hands back is the plan a fresh one is, though the edit changed only what no
/// output reads: removing a zone item moved the root into or out of the groups that hold a
/// Workgroup Share outside a compute zone. (Seed 32 of the global motion fixture, from edit 109.)
#[test]
fn an_edit_of_what_nothing_reads_leaves_the_plan_of_what_is_read_as_a_fresh_one() {
    wide_session_from("gpu/global-motion-black/project.json", 112, 32, 109);
}

use shader_graph::curve::{CurvePoint, HandleSide, Vec2, linear_curve, move_curve_handle};

/// The identity curve with its first point's right handle at `(x, 0.5)`.
fn bent(x: f64) -> Vec<CurvePoint> {
    move_curve_handle(&linear_curve(), 0, HandleSide::Right, Vec2::new(x, 0.5))
}

/// A curve node reading the pixel's uv, drawn.
fn curve_scene(s: &mut Scene) -> String {
    let (uv, curve) = (s.add("uv"), s.add("curve"));
    let out = s.output();
    s.link((&uv, "uv"), (&curve, "value"));
    s.link((&curve, "result"), (&out, "color"));
    curve
}

/// A curve set to `A`, `B`, then `A` again, and a factor changed after each: what the editor is
/// given is what a fresh plan has, which scrubbing a handle through round steps often returns to.
fn scrubbed_there_and_back(s: &mut Scene, curve: &str, curves: [Vec<CurvePoint>; 3]) {
    let [a, b, c] = curves;
    for (step, points) in [&a, &b, &a, &c, &b, &a].into_iter().enumerate() {
        s.model.set_curve(curve, points.clone());
        s.check(&format!("curve step {step}"));
        s.model
            .set_input_value(curve, "factor", Some((0.9 - step as f64 / 10.0).into()));
        s.check(&format!("factor after curve step {step}"));
    }
}

#[test]
fn a_curve_scrubbed_there_and_back_is_given_out_as_a_fresh_one() {
    let mut s = Scene::new();
    let curve = curve_scene(&mut s);
    scrubbed_there_and_back(&mut s, &curve, [bent(0.1), bent(0.2), bent(0.3)]);
}

#[test]
fn a_curve_of_one_point_scrubbed_there_and_back_is_given_out_as_a_fresh_one() {
    let mut s = Scene::new();
    let curve = curve_scene(&mut s);
    let level = |y: f64| {
        vec![CurvePoint {
            y,
            ..linear_curve()[0]
        }]
    };
    scrubbed_there_and_back(&mut s, &curve, [level(0.2), level(0.4), level(0.6)]);
}

#[test]
fn a_curve_in_a_group_scrubbed_there_and_back_is_given_out_as_a_fresh_one() {
    let mut s = Scene::new();
    let (group, definition, input, output) =
        new_group(&mut s, shader_graph::types::WgslType::Vec2f);
    let curve = inside(&mut s, &definition, |s| {
        let (group_in, group_out) = (
            node_of(s, shader_graph::graph::GROUP_INPUT),
            node_of(s, shader_graph::graph::GROUP_OUTPUT),
        );
        let (split, curve) = (s.add("separate-vector"), s.add("curve"));
        s.link((&group_in, &input), (&split, "v"));
        s.link((&split, "x"), (&curve, "value"));
        s.link((&curve, "result"), (&group_out, &output));
        curve
    });
    draw_group(&mut s, &group, &input, &output);
    inside(&mut s, &definition, |s| {
        scrubbed_there_and_back(s, &curve, [bent(0.1), bent(0.2), bent(0.3)]);
    });
}

#[test]
fn a_color_ramps_stops_moved_there_and_back_are_given_out_as_a_fresh_one() {
    use shader_graph::ramp::RampStop;
    let mut s = Scene::new();
    let (uv, split, ramp) = (s.add("uv"), s.add("separate-vector"), s.add("color-ramp"));
    let out = s.output();
    s.link((&uv, "uv"), (&split, "v"));
    s.link((&split, "x"), (&ramp, "factor"));
    s.link((&ramp, "color"), (&out, "color"));
    let stops = |middle: f64| {
        [("stop-0", 0.0), ("stop-1", middle), ("stop-2", 1.0)]
            .map(|(id, position)| RampStop {
                id: id.into(),
                position,
            })
            .to_vec()
    };
    for (step, middle) in [0.3, 0.4, 0.3, 0.5, 0.4, 0.3].into_iter().enumerate() {
        s.model
            .set_color_ramp(&ramp, &stops(middle), &std::collections::BTreeMap::new());
        s.check(&format!("ramp step {step}"));
    }
}

/// Curves and ramp stops edited at random, going back to earlier ones, with the pixel's value
/// or a frame value read, and the uniforms the editor holds compared after each edit.
#[test]
fn curves_and_ramp_stops_edited_at_random_are_given_out_as_fresh_ones() {
    use shader_graph::ramp::RampStop;
    for seed in 1..=20u64 {
        let mut s = Scene::new();
        let mut random = Random(seed);
        let (uv, split) = (s.add("uv"), s.add("separate-vector"));
        s.link((&uv, "uv"), (&split, "v"));
        let time = s.add("time");
        let curves = [s.add("curve"), s.add("curve")];
        let ramp = s.add("color-ramp");
        let out = s.output();
        s.link((&split, "x"), (&curves[0], "value"));
        s.link((&time, "seconds"), (&curves[1], "value"));
        // One curve is read per pixel and the other per frame, until an edit links them again.
        let sum = s.add("add");
        s.link((&curves[0], "result"), (&sum, "operands"));
        s.link((&curves[1], "result"), (&sum, "operands"));
        s.link((&sum, "result"), (&ramp, "factor"));
        s.link((&ramp, "color"), (&out, "color"));
        let pool: Vec<Vec<CurvePoint>> = (1..=4)
            .map(|i| bent(f64::from(i) / 10.0))
            .chain([linear_curve(), vec![linear_curve()[0]]])
            .collect();
        for edit in 0..40 {
            let what = match random.below(5) {
                0 | 1 => {
                    let curve = &curves[random.below(2)];
                    s.model
                        .set_curve(curve, pool[random.below(pool.len())].clone());
                    "curve"
                }
                2 => {
                    let curve = &curves[random.below(2)];
                    let factor = random.below(11) as f64 / 10.0;
                    s.model
                        .set_input_value(curve, "factor", Some(factor.into()));
                    "factor"
                }
                3 => {
                    let curve = &curves[random.below(2)];
                    match random.below(2) {
                        0 => s.link((&split, "x"), (curve, "value")),
                        _ => s.link((&time, "seconds"), (curve, "value")),
                    };
                    "link"
                }
                _ => {
                    let middle = [0.3, 0.4, 0.5][random.below(3)];
                    let count = 2 + random.below(2);
                    let stops: Vec<RampStop> = (0..count)
                        .map(|i| RampStop {
                            id: format!("stop-{i}"),
                            position: if i == 1 && count == 3 {
                                middle
                            } else {
                                i as f64 / (count - 1) as f64
                            },
                        })
                        .collect();
                    s.model
                        .set_color_ramp(&ramp, &stops, &std::collections::BTreeMap::new());
                    "ramp"
                }
            };
            s.check(&format!("seed {seed}, edit {edit} ({what})"));
        }
    }
}

/// The hash a plan is found by, with the curve a segment longer or not.
fn plan_hash(model: &GraphModel) -> String {
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    model.plan_shader_hash(&options).expect("a hash")
}

#[test]
fn a_curve_edited_to_as_many_segments_is_the_same_shader_and_one_more_is_not() {
    let mut s = Scene::new();
    let curve = curve_scene(&mut s);
    s.model.set_curve(&curve, bent(0.1));
    s.check("first");
    let first = plan_hash(&s.model);
    s.model.set_curve(&curve, bent(0.2));
    s.check("same segments");
    assert_eq!(plan_hash(&s.model), first);
    let longer = move_curve_handle(&bent(0.2), 0, HandleSide::Right, Vec2::new(0.2, 0.2));
    let mut longer = longer;
    longer.insert(
        1,
        CurvePoint {
            x: 0.5,
            y: 0.7,
            ..longer[0]
        },
    );
    s.model.set_curve(&curve, longer);
    s.check("one segment more");
    assert_ne!(plan_hash(&s.model), first);
}

#[test]
fn a_curve_a_frame_step_holds_makes_the_shader_again_when_edited() {
    let mut s = Scene::new();
    let (time, curve) = (s.add("time"), s.add("curve"));
    let out = s.output();
    s.link((&time, "seconds"), (&curve, "value"));
    s.link((&curve, "result"), (&out, "color"));
    s.model.set_curve(&curve, bent(0.1));
    s.check("first");
    let first = plan_hash(&s.model);
    s.model.set_curve(&curve, bent(0.2));
    s.check("edited");
    assert_ne!(plan_hash(&s.model), first);
}

/// A group's curve read per pixel by one call and per frame by another.
#[test]
fn a_curve_in_a_group_called_per_pixel_and_per_frame_is_made_again_when_edited() {
    let mut s = Scene::new();
    let (group, definition, input, output) = new_group(&mut s, shader_graph::types::WgslType::F32);
    let curve = inside(&mut s, &definition, |s| {
        let (group_in, group_out) = (
            node_of(s, shader_graph::graph::GROUP_INPUT),
            node_of(s, shader_graph::graph::GROUP_OUTPUT),
        );
        let curve = s.add("curve");
        s.link((&group_in, &input), (&curve, "value"));
        s.link((&curve, "result"), (&group_out, &output));
        curve
    });
    let (uv, split, time, again, sum) = (
        s.add("uv"),
        s.add("separate-vector"),
        s.add("time"),
        s.model
            .add_group_instance(&definition, Point::default())
            .expect("a second call"),
        s.add("add"),
    );
    let out = s.output();
    s.link((&uv, "uv"), (&split, "v"));
    s.link((&split, "x"), (&group, &input));
    s.link((&time, "seconds"), (&again, &input));
    s.link((&group, &output), (&sum, "operands"));
    s.link((&again, &output), (&sum, "operands"));
    s.link((&sum, "result"), (&out, "color"));
    s.check("first");
    let first = plan_hash(&s.model);
    for (step, x) in [0.2, 0.3, 0.2].into_iter().enumerate() {
        inside(&mut s, &definition, |s| {
            s.model.set_curve(&curve, bent(x));
        });
        s.check(&format!("edit {step}"));
    }
    let _ = first;
}

/// A number of a node edited, then another of its inputs linked again: the plan made after it
/// holds the edited number in its own values, as a fresh plan does, wherever the node is read.
/// `per` is the source of the linked input, read by the frame program (`time`) or by each pixel
/// (`uv`), and the node a Power.
fn number_edited_then_a_link_replaced(per: &str, handle: &str) {
    let mut s = Scene::new();
    let (source, power) = (s.add(per), s.add("pow"));
    let out = s.output();
    let value = if per == "uv" {
        let split = s.add("separate-vector");
        s.link((&source, handle), (&split, "v"));
        (split, "x")
    } else {
        (source.clone(), handle)
    };
    s.link((&value.0, value.1), (&power, "e1"));
    s.link((&power, "result"), (&out, "color"));
    s.check("first");
    s.model.set_input_value(&power, "e2", Some(0.5.into()));
    s.check("the number edited");
    s.link((&value.0, value.1), (&power, "e1"));
    s.check("the link replaced");
}

#[test]
fn a_number_edited_is_kept_by_a_plan_made_after_it_with_a_frame_step_reused() {
    number_edited_then_a_link_replaced("time", "seconds");
}

#[test]
fn a_number_edited_is_kept_by_a_plan_made_after_it_with_a_pass_reused() {
    number_edited_then_a_link_replaced("uv", "uv");
}

/// A number of a node drawn in a pass of its own, edited before several plans that keep that pass
/// as it was made: each has the edited number, not only the first.
#[test]
fn a_number_edited_is_kept_by_every_plan_that_keeps_its_pass() {
    let mut s = Scene::new();
    let (uv, split, power) = (s.add("uv"), s.add("separate-vector"), s.add("pow"));
    s.link((&uv, "uv"), (&split, "v"));
    s.link((&split, "x"), (&power, "e1"));
    let texture = s.add("render-texture");
    let item = s.model.render_items_of(&texture)[0].id.clone();
    s.link((&power, "result"), (&texture, &item));
    let sample = s.add("sample-texture");
    s.link((&texture, &item), (&sample, "texture"));
    let (kept, out) = (s.add("pow"), s.output());
    s.link((&sample, "color"), (&kept, "e1"));
    s.link((&kept, "result"), (&out, "color"));
    s.check("first");
    s.model.set_input_value(&power, "e2", Some(0.5.into()));
    s.check("the number edited");
    for round in 0..3 {
        for node in ["sin", "cos"] {
            let between = s.add(node);
            s.link((&sample, "color"), (&between, "e"));
            s.link((&between, "result"), (&kept, "e1"));
            s.check(&format!("round {round}, through a {node}"));
        }
    }
}

/// A Curve read per frame, its factor changed, then linked again.
#[test]
fn a_curves_factor_changed_is_kept_by_a_plan_made_after_it() {
    for (per, handle) in [("time", "seconds"), ("uv", "uv")] {
        let mut s = Scene::new();
        let (source, curve) = (s.add(per), s.add("curve"));
        let out = s.output();
        let value = if per == "uv" {
            let split = s.add("separate-vector");
            s.link((&source, handle), (&split, "v"));
            (split, "x")
        } else {
            (source.clone(), handle)
        };
        s.link((&value.0, value.1), (&curve, "value"));
        s.link((&curve, "result"), (&out, "color"));
        s.check("first");
        s.model.set_curve(&curve, bent(0.2));
        s.check("the curve scrubbed");
        s.model.set_input_value(&curve, "factor", Some(0.5.into()));
        s.check("the factor changed");
        s.link((&value.0, value.1), (&curve, "value"));
        s.check("the link replaced");
    }
}

/// A value edit of what a texture's size is made from, then a link: the passes that read or
/// draw into textures sized from it are numbered otherwise, and the ones whose code is the same
/// are kept, not made again. The loop's passes are, as their code depends on whether a size is
/// the same on every iteration, which a step's number does not say.
#[test]
fn a_size_numbered_otherwise_leaves_the_passes_made_from_the_same_graph_kept() {
    let mut model = fixture("perf/demo.json");
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    let declare = "6c451309-e665-4cfb-af39-ee3865ccd3a1";
    model.render_plan(&options).expect("a plan");
    for t in 0..3 {
        let value = if t % 2 == 1 { 0.75 } else { 0.25 };
        model
            .apply_json(&format!(
                r#"{{"kind":"setInputValue","args":{{"nodeId":"{declare}","input":"x","value":{value}}}}}"#
            ))
            .expect("the value is set");
        check(&model, &format!("value {t}"));
    }
    let links = [
        ("2303bd98-6d5e-46cb-af42-003df142346b", "operands"),
        ("d2d886ff-94ba-4c7b-bd38-d10174f1f7fd", "operands"),
        ("b7d3361c-b58c-4dbc-9548-f9894244a1b9", "operands"),
    ];
    let mut made = Vec::new();
    for (target, handle) in links {
        assert!(model.connect(Connection::new(declare, "value", target, handle)));
        check(&model, &format!("link into {target}"));
        made.push(model.render_plan(&options).expect("a plan").passes_made());
        model.undo();
        check(&model, "undone");
    }
    assert!(
        made.iter().all(|&made| made <= 8),
        "passes made after each link: {made:?}"
    );
}

/// Asks `linkAnalysis` of the root as a front end that holds `since` does.
fn ask_links(model: &GraphModel, since: Option<u64>) -> Value {
    let query: Query = serde_json::from_value(
        serde_json::json!({ "kind": "linkAnalysis", "args": { "path": [], "since": since } }),
    )
    .expect("a query");
    serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON")
}

/// Whether a loop's values are the frame's depends on its body: both ends answer again after an
/// edit that reaches one of them through links.
#[test]
fn a_loops_ends_answer_again_together() {
    let mut s = Scene::new();
    let (_, _, split, add) = counted_zone(&mut s);
    let (sin, time) = (s.add("sin"), s.add("time"));
    s.link((&split, "y"), (&sin, "e"));
    s.link((&sin, "result"), (&add, "operands"));
    let from_uv = s
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == split && e.target == add);
    let from_uv = from_uv.expect("the link from the pixel").id.clone();
    assert!(s.model.delete_nodes(&[], &[from_uv]));
    s.check("a value per pixel in the loop");
    s.link((&time, "time"), (&sin, "e"));
    s.check("a frame value in the loop");
    s.link((&split, "y"), (&sin, "e"));
    s.check("a value per pixel again");
}

/// An edit's answers are found for what the edit reaches, not the whole document, and are the
/// answers a fresh walk gives (the debug build checks every answer kept against one).
#[test]
fn link_analysis_answers_for_what_an_edit_reaches() {
    let mut model = fixture("perf/demo.json");
    let held = ask_links(&model, None);
    let (all_links, all_nodes) = model.link_analysis_work();
    assert_eq!(all_links, model.root().edges().len());
    assert_eq!(all_nodes, model.root().nodes().len());
    let mut since = held["version"].as_u64();

    let apply = |model: &mut GraphModel, command: Value| -> Value {
        model
            .apply(&serde_json::from_value(command).expect("a command"))
            .expect("applies")
            .result
    };
    let mut step = |model: &GraphModel, what: &str| -> (usize, usize) {
        let answer = ask_links(model, since);
        since = answer["version"].as_u64();
        assert!(since.is_some(), "{what}");
        model.link_analysis_work()
    };

    // A node with no links changes nothing else.
    let added = apply(
        &mut model,
        serde_json::json!({ "kind": "addNode", "args": { "nodeType": "sin", "position": { "x": 0, "y": 0 } } }),
    );
    assert_eq!(step(&model, "a node added"), (0, 1));
    assert!(model.undo());
    step(&model, "the node added, undone");
    assert!(model.redo());
    step(&model, "the node added, redone");
    let node = added.as_str().expect("an id").to_owned();

    // A link answers what is downstream of it: for some of the links a document can be given,
    // a few of its links and nodes.
    let mut least = (all_links, all_nodes);
    for link in links(&model, ROOT_ID, 12) {
        model
            .apply(&shader_graph::graph::Command::Connect { connection: link })
            .expect("applies");
        let work = step(&model, "a link made");
        if work.0 + work.1 < least.0 + least.1 {
            least = work;
        }
        assert!(model.undo());
        step(&model, "the link made, undone");
    }
    assert!(
        least.0 < all_links && least.1 < all_nodes,
        "{least:?} answered for a link of {all_links} links and {all_nodes} nodes"
    );

    // A node with its links removed, and its links.
    let doomed = model
        .root()
        .edges()
        .first()
        .map(|e| e.target.clone())
        .expect("a link");
    apply(
        &mut model,
        serde_json::json!({ "kind": "deleteNodes", "args": { "nodeIds": [doomed] } }),
    );
    step(&model, "a node with links deleted");
    apply(
        &mut model,
        serde_json::json!({ "kind": "deleteNodes", "args": { "nodeIds": [node] } }),
    );
    step(&model, "the node added, deleted");

    // A value, and a path opened and closed, leave the answers as fresh ones.
    let declare = declare(&model, ROOT_ID).expect("a declare");
    apply(
        &mut model,
        serde_json::json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": 0.5 } }),
    );
    step(&model, "a value set");
    same_link_analysis(&model, "after the edits");
}

//! Uniform names are numbers of a table that lives with the plans of a model: whatever happens
//! to the model, a plan is the plan made from nothing, and a table doesn't keep the names of
//! nodes that are gone.

use shader_graph::codegen::{CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan};
use shader_graph::graph::{Connection, GraphModel, GraphProject, IdSource, Point};

fn fixture(path: &str) -> GraphModel {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures")
        .join(path);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    GraphModel::with_ids(
        GraphProject::from_json(&text).expect("the fixture loads"),
        IdSource::sequential(),
    )
}

fn options(model: &GraphModel) -> ShaderOptions {
    ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    }
}

fn sorted<T>(mut list: Vec<(String, T)>) -> Vec<(String, T)> {
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

/// The plan the model gives equals the one made from nothing: the same uniforms and inputs, with
/// the same values.
fn is_the_plan_from_nothing(model: &GraphModel, what: &str) {
    let options = options(model);
    let warm = model.render_plan(&options).expect("the plan generates");
    let cold = generate_render_plan(
        CodegenGraph {
            project: model.project(),
            resolver: model.resolver(),
        },
        &options,
    )
    .expect("the plan generates");
    // A plan reusing an earlier one meets its uniforms in another order.
    assert_eq!(
        sorted(warm.plan.uniform_inputs_text()),
        sorted(cold.uniform_inputs_text()),
        "{what}: the uniform inputs"
    );
    let now = shader_graph::codegen::plan_uniforms_text(&warm.plan, model.project());
    let fresh = shader_graph::codegen::plan_uniforms_text(&cold, model.project());
    assert_eq!(sorted(now), sorted(fresh), "{what}: the uniforms");
    model.release_retired_plan();
}

#[test]
fn edits_deletions_and_undo_leave_the_plan_as_the_one_from_nothing() {
    let mut model = fixture("perf/demo.json");
    is_the_plan_from_nothing(&model, "first");
    let ids: Vec<String> = model.root().nodes().iter().map(|n| n.id.clone()).collect();
    for id in ids.iter().step_by(ids.len() / 24 + 1) {
        if !model.delete_nodes(std::slice::from_ref(id), &[]) {
            continue;
        }
        is_the_plan_from_nothing(&model, &format!("{id} deleted"));
        model.undo();
        is_the_plan_from_nothing(&model, &format!("{id} deleted, undone"));
        model.redo();
        is_the_plan_from_nothing(&model, &format!("{id} deleted, redone"));
        model.undo();
    }
}

#[test]
fn models_and_replaced_projects_have_tables_of_their_own() {
    let names_of = |model: &GraphModel| {
        model
            .render_plan(&options(model))
            .expect("the plan generates")
            .plan
            .frame
            .names
            .clone()
    };
    let mut model = fixture("perf/demo.json");
    let before = names_of(&model);
    let other = names_of(&fixture("perf/demo.json"));
    assert!(!std::rc::Rc::ptr_eq(&before, &other));
    model.set_project(fixture("perf/large.json").project().clone());
    let after = names_of(&model);
    is_the_plan_from_nothing(&model, "replaced");
    assert!(before.len() <= after.len() || !std::rc::Rc::ptr_eq(&before, &after));
}

/// Nodes added, read by the plan and deleted again, over and over: their names are gone from the
/// table once the table has outgrown what plans read.
#[test]
fn a_table_does_not_keep_the_names_of_deleted_nodes() {
    /// Many at a time, as it is the names that fill the table and the plans that take the time.
    const AT_ONCE: usize = 64;
    let mut model = fixture("perf/demo.json");
    let target = model
        .root()
        .nodes()
        .iter()
        .rev()
        .find(|n| n.node_type == "add" || n.node_type == "mul")
        .map(|n| n.id.clone())
        .expect("the demo adds");
    let plan = model.render_plan(&options(&model)).expect("plans");
    let live = plan.plan.uniforms.len();
    let mut largest = 0;
    let mut table = plan.plan.frame.names.clone();
    let mut started_over = 0;
    for _ in 0..30 {
        let added: Vec<String> = (0..AT_ONCE)
            .map(|_| {
                let node = model
                    .add_node("sin", Point { x: 0.0, y: 0.0 })
                    .expect("a node is added");
                let link = Connection::new(node.clone(), "result", target.clone(), "operands");
                assert!(model.connect(link), "the node is read");
                node
            })
            .collect();
        let plan = model.render_plan(&options(&model)).expect("plans");
        largest = largest.max(plan.plan.frame.names.len());
        if !std::rc::Rc::ptr_eq(&table, &plan.plan.frame.names) {
            table = plan.plan.frame.names.clone();
            started_over += 1;
            is_the_plan_from_nothing(&model, "with a new table");
        }
        model.delete_nodes(&added, &[]);
        model.render_plan(&options(&model)).expect("plans");
        model.release_retired_plan();
    }
    let plan = model.render_plan(&options(&model)).expect("plans");
    assert!(
        plan.plan.frame.names.len() <= live * 2 + 1024 + 2 * AT_ONCE,
        "the table holds {} names for {live} uniforms",
        plan.plan.frame.names.len()
    );
    assert!(largest > live + 1024, "the cycles made {largest} names");
    assert!(started_over > 0, "no plan started over");
    is_the_plan_from_nothing(&model, "after the cycles");
}

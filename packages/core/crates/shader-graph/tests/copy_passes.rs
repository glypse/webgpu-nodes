//! The passes that only copy a texture, which the player leaves out (`Pass::copy`): counted for
//! the projects whose frames hold them, so that losing one is a failure that says which.

use std::fs;
use std::path::{Path, PathBuf};

use player_plan::{Node, Pass};
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::{GraphModel, GraphProject};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn passes<'a>(nodes: &'a [Node], context: &str, out: &mut Vec<(String, &'a Pass)>) {
    for node in nodes {
        match node {
            Node::Pass(pass) => out.push((context.to_owned(), pass)),
            Node::Loop(l) => {
                passes(&l.start, &format!("{context}/loop{}.start", l.index), out);
                passes(&l.body, &format!("{context}/loop{}.body", l.index), out);
                passes(&l.next, &format!("{context}/loop{}.next", l.index), out);
            }
            Node::Copy(_) => {}
        }
    }
}

/// The places of a project's copy passes: the loop part each is in, and its pass's id.
fn copies(path: &str) -> Vec<String> {
    let json = fs::read_to_string(root().join(path)).expect("the project is there");
    let plan = GraphModel::new(GraphProject::from_json(&json).expect("the project loads"))
        .generate()
        .expect("the project generates")
        .plan;
    let (plan, _) = to_player_plan(&plan).expect("the plan reads");
    let mut all = Vec::new();
    passes(&plan.nodes, "top", &mut all);
    all.into_iter()
        .filter(|(_, pass)| pass.copy)
        .map(|(context, pass)| format!("{context}: {}", pass.id))
        .collect()
}

fn expect(path: &str, count: usize) {
    let found = copies(path);
    assert_eq!(
        found.len(),
        count,
        "{path} has {} passes that only copy a texture, and {count} are expected; the copies the player leaves out would be drawn again. Found:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn the_demo_has_its_copy_passes() {
    expect("fixtures/perf/demo.json", 5);
}

#[test]
fn flow_at_1080p_has_its_copy_passes() {
    expect("fixtures/gpu/flow-time-1080p/project.json", 3);
}

#[test]
fn a_nested_loop_has_its_copy_passes() {
    expect("fixtures/gpu/flow-zoom/project.json", 3);
}

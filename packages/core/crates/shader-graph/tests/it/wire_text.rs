//! The plan's wire text, written without building a tree first, is the tree's text byte for byte:
//! for every GPU fixture, with the GLSL and without.

use std::fs;
use std::path::{Path, PathBuf};

use shader_graph::codegen::{
    ShaderOptions, editable_scopes, render_plan_wire_json, render_plan_wire_text,
};
use shader_graph::graph::{GraphModel, GraphProject};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[test]
fn wire_text_is_the_trees_text_for_every_fixture() {
    let mut projects: Vec<PathBuf> = fs::read_dir(root().join("fixtures/gpu"))
        .expect("the fixtures are there")
        .filter_map(|entry| Some(entry.ok()?.path().join("project.json")))
        .filter(|path| path.exists())
        .collect();
    projects.push(root().join("fixtures/perf/demo.json"));
    projects.sort();
    let mut compared = 0;
    for path in projects {
        let json = fs::read_to_string(&path).expect("the project is there");
        let Ok(project) = GraphProject::from_json(&json) else {
            continue;
        };
        let model = GraphModel::new(project);
        for glsl in [false, true] {
            let options = ShaderOptions {
                glsl,
                uniform_scopes: editable_scopes(model.project()),
                interface_only: false,
                no_folding: false,
                no_hoisting: false,
            };
            let Ok(plan) = model.render_plan(&options) else {
                continue;
            };
            let text = render_plan_wire_text(&plan.plan).expect("the plan writes");
            let tree =
                serde_json::to_string(&render_plan_wire_json(&plan.plan)).expect("the tree writes");
            assert_eq!(text, tree, "{} (glsl {glsl})", path.display());
            compared += 1;
        }
    }
    assert!(compared > 500, "only {compared} plans were compared");
}

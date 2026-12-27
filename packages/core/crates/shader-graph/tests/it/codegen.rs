//! WGSL codegen over the shared fixtures: every shader of every project
//! validates with naga, and Repeat Passes zones are plan loops of passes.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shader_graph::codegen::{PlanNode, plan_loops, plan_passes};
use shader_graph::graph::{GraphModel, GraphProject};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{} can't be read: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
}

/// Every project the fixtures hold, as the project it is.
fn projects() -> Vec<(PathBuf, GraphProject)> {
    let fixtures = repo_root().join("fixtures");
    let scenes = repo_root().join("packages/core/src/scenes");
    let mut paths: Vec<PathBuf> = json_files(&fixtures.join("scenarios"));
    for dir in fs::read_dir(fixtures.join("gpu"))
        .expect("the gpu fixtures are there")
        .filter_map(|e| e.ok().map(|e| e.path().join("project.json")))
        .filter(|p| p.exists())
    {
        paths.push(dir);
    }
    paths.extend(json_files(&fixtures.join("perf")));
    paths.extend(json_files(&scenes));
    paths
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).expect("readable");
            let value: Value = serde_json::from_str(&text).expect("JSON");
            let project = value.get("project").cloned().unwrap_or(value);
            let project = if project.get("definitions").is_some() {
                project
            } else {
                return (path, None);
            };
            let project = GraphProject::from_json(&project.to_string());
            (path, project.ok())
        })
        .filter_map(|(path, project)| project.map(|p| (path, p)))
        .collect()
}

/// Panics with naga's diagnostics if `code` isn't valid WGSL.
fn validate(code: &str) {
    let module = naga::front::wgsl::parse_str(code)
        .unwrap_or_else(|e| panic!("{}\n{code}", e.emit_to_string(code)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{e:?}\n{code}"));
}

#[test]
fn every_shader_of_every_project_validates() {
    let projects = projects();
    assert!(!projects.is_empty(), "the fixtures hold projects");
    let mut checked = 0;
    for (path, project) in projects {
        let model = GraphModel::new(project);
        let program = match model.generate() {
            Ok(program) => program,
            Err(error) => panic!("{}: {error}", path.display()),
        };
        for pass in program.plan.flat_passes() {
            validate(pass.program.code());
            checked += 1;
        }
    }
    assert!(checked > 0);
}

/// A passes zone's loop holds its start, body and next passes, and its items live in a pair of loop textures.
#[test]
fn a_repeat_passes_zone_is_a_loop_of_passes() {
    let path = repo_root().join("fixtures/gpu/feature-passes-several-items/project.json");
    let text = fs::read_to_string(path).expect("the fixture is there");
    let project = GraphProject::from_json(&text).expect("the fixture loads");
    let program = GraphModel::new(project).generate().expect("generates");
    let plan = &program.plan;

    let loops = plan_loops(&plan.passes);
    assert_eq!(loops.len(), 1, "one Repeat Passes zone, one loop");
    let looped = loops[0];
    assert!(
        !looped.start.is_empty(),
        "start passes draw the items' initial values"
    );
    assert!(
        !looped.next.is_empty(),
        "next passes draw the items' next values"
    );
    for pass in plan_passes(&looped.start)
        .into_iter()
        .chain(plan_passes(&looped.next))
    {
        validate(pass.program.code());
        assert!(
            !pass.program.code().contains("for (var"),
            "no per-pixel loop over the zone"
        );
    }
    assert!(looped.items.iter().all(|i| i.texture.starts_with("loop:")));
    assert!(
        plan.resources.iter().any(|r| r.id().ends_with(":final")),
        "the zone's final values are a resource"
    );
    assert!(
        matches!(plan.passes.last(), Some(PlanNode::Pass(_))),
        "the frame is drawn last"
    );
}

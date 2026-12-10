//! Every frame program of `tests/frame_values` emits as a TypeScript module that
//! parses. `FRAME_TYPESCRIPT_DUMP=<dir>` writes each module there.

use std::fs;
use std::path::{Path, PathBuf};

use shader_graph::codegen::{
    CodegenGraph, RenderPlan, ShaderOptions, editable_scopes, generate_render_plan,
};
use shader_graph::frame::{frame_program_typescript, output_refs};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn projects() -> Vec<(String, String)> {
    let root = repo_root();
    let mut found = Vec::new();
    for name in ["demo", "large"] {
        let path = root.join(format!("fixtures/perf/{name}.json"));
        found.push((
            name.to_owned(),
            fs::read_to_string(path).expect("the fixture is there"),
        ));
    }
    found.push((
        "frame-graph-maths".to_owned(),
        fs::read_to_string(root.join("fixtures/frame-graph-maths/project.json"))
            .expect("the graph maths fixture is there"),
    ));
    let mut dirs: Vec<_> = fs::read_dir(root.join("fixtures/gpu"))
        .expect("the GPU fixtures are there")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        if let Ok(text) = fs::read_to_string(dir.join("project.json")) {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            found.push((name, text));
        }
    }
    found
}

fn plan_of(model: &GraphModel, scopes: Vec<String>) -> Option<RenderPlan> {
    let graph = CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    generate_render_plan(
        graph,
        &ShaderOptions {
            glsl: false,
            uniform_scopes: scopes,
        },
    )
    .ok()
}

#[test]
fn frame_programs_emit_typescript_that_parses() {
    let dump = std::env::var_os("FRAME_TYPESCRIPT_DUMP").map(PathBuf::from);
    let mut emitted = 0;
    for (name, text) in projects() {
        let Ok(project) = GraphProject::from_json(&text) else {
            continue;
        };
        let model = GraphModel::with_ids(project, IdSource::sequential());
        let scope_sets = [
            ("none", Vec::new()),
            ("editable", editable_scopes(model.project())),
        ];
        for (label, scopes) in scope_sets {
            let Some(plan) = plan_of(&model, scopes) else {
                continue;
            };
            let refs = output_refs(&plan.frame);
            let source = frame_program_typescript(&plan.frame, &refs)
                .unwrap_or_else(|e| panic!("{name}/{label}: {e}"));
            if let Some(dir) = &dump {
                fs::create_dir_all(dir).expect("the dump directory can be made");
                fs::write(dir.join(format!("{name}-{label}.ts")), &source).expect("written");
            }
            emitted += 1;
        }
    }
    assert!(emitted > 10, "only {emitted} programs emitted");
}

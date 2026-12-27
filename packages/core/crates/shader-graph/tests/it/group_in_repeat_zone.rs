//! `fixtures/gpu/group-in-repeat-zone` without a GPU: a group used in a repeat
//! zone runs in every iteration, with the values its group node stores.

use std::path::{Path, PathBuf};

use shader_graph::codegen::{CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan};
use shader_graph::evaluate::{Clock, EvalOptions, evaluate_with};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures")
}

fn model() -> GraphModel {
    let path = fixtures().join("gpu/group-in-repeat-zone/project.json");
    let text = std::fs::read_to_string(&path).expect("the fixture is there");
    GraphModel::with_ids(
        GraphProject::from_json(&text).expect("the fixture loads"),
        IdSource::sequential(),
    )
}

#[test]
fn the_zone_doubles_time_three_times_on_the_cpu() {
    let options = EvalOptions {
        clock: Clock {
            time: 3.0,
            delta: 1.0 / 60.0,
            frame: 180.0,
        },
        ..EvalOptions::default()
    };
    let value =
        evaluate_with(&model(), "end", "item", &options, [0.5, 0.5]).expect("the zone evaluates");
    assert_eq!(value.first().copied(), Some(24.0));
}

#[test]
fn the_group_is_called_in_the_loop_with_its_stored_ranges() {
    let model = model();
    let project = model.project();
    for options in [
        ShaderOptions::default(),
        ShaderOptions {
            no_folding: false,
            no_hoisting: false,
            glsl: false,
            uniform_scopes: editable_scopes(project),
            interface_only: false,
        },
    ] {
        let graph = CodegenGraph {
            project,
            resolver: model.resolver(),
        };
        let plan = generate_render_plan(graph, &options).expect("the plan generates");
        let code = &plan.target().expect("a target pass").program.code();
        let lines: Vec<&str> = code.lines().map(str::trim).collect();
        let open = lines
            .iter()
            .position(|l| l.starts_with("for (var z_start_i"))
            .expect("the zone is a loop");
        let close = open
            + lines[open..]
                .iter()
                .position(|l| *l == "}")
                .expect("it ends");
        let call = lines[open..close]
            .iter()
            .find(|l| l.starts_with("let v_double = group_"))
            .expect("the group is called in the loop");
        assert!(
            call.contains("(z_start_s0,"),
            "the call reads the item's value of the iteration: {call}"
        );
        if options.uniform_scopes.is_empty() {
            assert!(
                call.ends_with("f32(0.0), f32(1.0), f32(0.0), f32(2.0));"),
                "the call passes the stored ranges: {call}"
            );
        }
    }
}

/// Every value a group node of a fixture stores is for an input its definition has.
#[test]
fn group_values_name_the_inputs_of_their_definitions() {
    let mut stale = Vec::new();
    for entry in std::fs::read_dir(fixtures().join("gpu")).expect("the fixtures are there") {
        let path = entry.expect("an entry").path().join("project.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let model = GraphModel::with_ids(
            GraphProject::from_json(&text).expect("the fixture loads"),
            IdSource::sequential(),
        );
        let project = model.project();
        for (key, doc) in &project.definitions {
            for node in doc.nodes() {
                let Some(definition) = node.definition_ref().and_then(|r| project.document(r))
                else {
                    continue;
                };
                for id in node.data.values.keys() {
                    if !definition.inputs.iter().any(|h| h.id == *id) {
                        stale.push(format!("{}: {key}/{}: {id}", path.display(), node.id));
                    }
                }
            }
        }
    }
    assert!(
        stale.is_empty(),
        "values for inputs groups don't have:\n{}",
        stale.join("\n")
    );
}

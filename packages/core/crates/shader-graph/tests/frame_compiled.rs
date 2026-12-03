//! A compiled frame program gives what `FrameValues` gives, for every output
//! of every step outside loops of the plans of the fixtures, at several frames,
//! pass sizes, loop iterations and texture sizes.

use std::fs;
use std::path::{Path, PathBuf};

use shader_graph::codegen::{CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan};
use shader_graph::frame::{
    CompiledFrame, FrameEnv, FrameRef, FrameValues, SourceFrame, StepKind, loop_bodies,
    source_lanes,
};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::nodes::cpu::Lanes;
use shader_graph::passes::Size;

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

/// The outputs of each step outside loops, as references.
fn refs_of(program: &shader_graph::frame::FrameProgram) -> Vec<FrameRef> {
    let mut refs = Vec::new();
    for (step, decl) in program.steps.iter().enumerate() {
        if decl.loop_id.is_some() {
            continue;
        }
        let handles: Vec<String> = match &decl.kind {
            StepKind::Node(node) => node.output_types.keys().cloned().collect(),
            StepKind::Repeat(repeat) => repeat.items.iter().map(|i| i.id.clone()).collect(),
            StepKind::Read { .. } => vec!["value".to_owned()],
            StepKind::Texel { .. } => vec!["size".into(), "texel".into(), "levels".into()],
        };
        for output in handles {
            refs.push(FrameRef {
                step,
                output: output.clone(),
                component: None,
            });
            refs.push(FrameRef {
                step,
                output,
                component: Some(1),
            });
        }
    }
    refs
}

#[test]
fn compiled_frame_programs_give_what_frame_values_give() {
    let mut compiled_count = 0;
    for (name, text) in projects() {
        let Ok(project) = GraphProject::from_json(&text) else {
            continue;
        };
        let model = GraphModel::with_ids(project, IdSource::sequential());
        for scopes in [Vec::new(), editable_scopes(model.project())] {
            let graph = CodegenGraph {
                project: model.project(),
                resolver: model.resolver(),
            };
            let Ok(plan) = generate_render_plan(
                graph,
                &ShaderOptions {
                    uniform_scopes: scopes,
                },
            ) else {
                continue;
            };
            let program = &plan.frame;
            let bodies = loop_bodies(program);
            let Some(compiled) = CompiledFrame::new(program, &bodies) else {
                continue;
            };
            compiled_count += 1;
            let refs = refs_of(program);
            let located: Vec<_> = refs.iter().map(|r| compiled.locate(r)).collect();
            let wanted: Vec<_> = located.iter().flatten().copied().collect();
            let mut run = compiled.run_state();
            for (frame, (pass, iteration)) in
                [(1u32, None), (600, Some(2u32)), (13, Some(0)), (1, Some(7))]
                    .into_iter()
                    .enumerate()
            {
                let frame = frame as f64 * 3.0;
                let canvas = Size::new(640, 360);
                let pass_size = Size::new(pass, pass / 2 + 1);
                let iteration_of = |_: &str| iteration.map(f64::from);
                let texture_of = |id: &str| {
                    Some((
                        Size::new(17 + id.len() as u32, 9),
                        id.len().is_multiple_of(2).then_some(4),
                    ))
                };
                let env = FrameEnv {
                    time: frame / 60.0,
                    delta: 1.0 / 60.0,
                    frame,
                    canvas,
                    pass_size,
                    iteration: Some(&iteration_of),
                    texture_size: Some(&texture_of),
                    uniforms: &plan.uniforms,
                };
                let sources: Vec<Lanes> = compiled
                    .sources()
                    .iter()
                    .map(|source| {
                        source_lanes(
                            source,
                            SourceFrame {
                                time: env.time,
                                delta: env.delta,
                                frame: env.frame,
                                canvas,
                                pass_size,
                            },
                            iteration_of,
                            texture_of,
                            |name| {
                                plan.uniforms.iter().find(|(n, _)| n == name).map(|(_, v)| {
                                    Lanes::of(
                                        &v.0.iter().map(|c| f64::from(*c)).collect::<Vec<_>>(),
                                    )
                                })
                            },
                        )
                    })
                    .collect();
                let mut got = vec![Vec::new(); wanted.len()];
                // The same frame twice: the second run reads what the first kept.
                for again in [false, true] {
                    assert!(
                        compiled.run(program, &mut run, &sources, !again, &wanted, |i, v| {
                            got[i] = v.to_vec();
                        })
                    );
                }
                let values = FrameValues::new(program, env);
                let mut at = 0;
                for (reference, place) in refs.iter().zip(&located) {
                    if place.is_none() {
                        continue;
                    }
                    let expected = values.value(reference);
                    let same = expected.len() == got[at].len()
                        && expected
                            .iter()
                            .zip(&got[at])
                            .all(|(a, b)| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()));
                    assert!(same, "{name}: {reference:?}: {expected:?} vs {:?}", got[at]);
                    at += 1;
                }
            }
        }
    }
    assert!(
        compiled_count > 10,
        "only {compiled_count} programs compiled"
    );
}

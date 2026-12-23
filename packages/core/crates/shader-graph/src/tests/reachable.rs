//! A program holds only functions its entry points can reach: the others still
//! cost compile time and export size, and what they read counts as the pass's.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use naga::{Block, Function, Handle, Module, Statement};

use crate::codegen::ShaderOptions;
use crate::graph::{GraphModel, GraphProject, ROOT_ID};

fn called(block: &Block, found: &mut Vec<Handle<Function>>) {
    for statement in block {
        match statement {
            Statement::Call { function, .. } => found.push(*function),
            Statement::Block(inner) => called(inner, found),
            Statement::If { accept, reject, .. } => {
                called(accept, found);
                called(reject, found);
            }
            Statement::Switch { cases, .. } => {
                cases.iter().for_each(|c| called(&c.body, found));
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                called(body, found);
                called(continuing, found);
            }
            _ => {}
        }
    }
}

fn unreachable_functions(module: &Module) -> Vec<String> {
    let mut queue = Vec::new();
    for entry in &module.entry_points {
        called(&entry.function.body, &mut queue);
    }
    let mut reached = BTreeSet::new();
    while let Some(function) = queue.pop() {
        if reached.insert(function) {
            called(&module.functions[function].body, &mut queue);
        }
    }
    module
        .functions
        .iter()
        .filter(|(handle, _)| !reached.contains(handle))
        .map(|(_, f)| f.name.clone().unwrap_or_default())
        .collect()
}

/// Every project of the GPU fixtures and the scenes.
fn projects() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let listed = |folder: &str| {
        fs::read_dir(root.join(folder))
            .expect("the folder is there")
            .map(|entry| entry.expect("readable").path())
    };
    let mut found: Vec<PathBuf> = listed("fixtures/gpu")
        .map(|dir| dir.join("project.json"))
        .filter(|path| path.is_file())
        .chain(listed("packages/core/src/scenes"))
        .collect();
    found.sort();
    found
}

#[test]
fn every_function_of_every_program_is_reached_from_its_entry_point() {
    let mut failures = Vec::new();
    let mut programs = 0;
    for path in projects() {
        let text = fs::read_to_string(&path).expect("readable");
        let project = GraphProject::from_json(&text).expect("the project loads");
        let plan = GraphModel::new(project)
            .render_plan(&ShaderOptions {
                uniform_scopes: vec![ROOT_ID.to_owned()],
                ..ShaderOptions::default()
            })
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for pass in plan.plan.flat_passes() {
            programs += 1;
            let module = naga::front::wgsl::parse_str(pass.program.code()).expect("parses");
            let found = unreachable_functions(&module);
            if !found.is_empty() {
                failures.push(format!("{} {}: {found:?}", path.display(), pass.id));
            }
        }
    }
    assert!(programs > 300, "only {programs} programs checked");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

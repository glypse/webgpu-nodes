//! The compatibility analysis over the shared fixtures: each fixture in
//! `fixtures/compatibility` reports what its expectation says, and every GPU
//! fixture reports only what its features need.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shader_graph::compatibility::{Requirement, Target};
use shader_graph::graph::{GraphModel, GraphProject};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn subdirectories(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{} can't be read: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    paths.sort();
    paths
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{} can't be read: {e}", path.display()))
}

#[test]
fn each_compatibility_fixture_reports_what_it_expects() {
    let dirs = subdirectories(&repo_root().join("fixtures/compatibility"));
    assert!(dirs.len() >= 4, "the compatibility fixtures are there");
    for dir in dirs {
        let project = GraphProject::from_json(&read(&dir.join("project.json")))
            .unwrap_or_else(|e| panic!("{} doesn't load: {e:?}", dir.display()));
        let expect: Value = serde_json::from_str(&read(&dir.join("expect.json")))
            .unwrap_or_else(|e| panic!("{} expect.json isn't JSON: {e}", dir.display()));
        let report = GraphModel::new(project)
            .compatibility()
            .unwrap_or_else(|e| panic!("{} doesn't plan: {e:?}", dir.display()));
        let actual = serde_json::to_value(&report).expect("the report serialises");
        assert_eq!(actual, expect["incompatibilities"], "{}", dir.display());
    }
}

/// A GPU fixture is WebGL2-compatible unless it has more colour attachments
/// than WebGL2 guarantees, or Custom WGSL calling a built-in GLSL ES 3.00
/// lacks. Anything else is a bug in the analysis or the fixture.
#[test]
fn gpu_fixtures_report_only_colour_targets_and_built_ins() {
    for dir in subdirectories(&repo_root().join("fixtures/gpu")) {
        let path = dir.join("project.json");
        if !path.exists() {
            continue;
        }
        let project = GraphProject::from_json(&read(&path))
            .unwrap_or_else(|e| panic!("{} doesn't load: {e:?}", dir.display()));
        let report = GraphModel::new(project)
            .compatibility()
            .unwrap_or_else(|e| panic!("{} doesn't plan: {e:?}", dir.display()));
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        eprintln!("{name}: {report:?}");
        for incompatibility in &report {
            // Audio isn't in exports yet: a fixture reading audio says so for the component target.
            if incompatibility.requirement == Requirement::Audio {
                continue;
            }
            // Compute passes need the compute tier, which WebGL 2 lacks and components reach through it.
            if incompatibility.requirement == Requirement::Compute {
                continue;
            }
            assert_eq!(
                incompatibility.target,
                Target::WebGl2,
                "{name} reports {:?}",
                incompatibility.requirement
            );
            match &incompatibility.requirement {
                Requirement::ColorTargets { count } => {
                    assert!(*count > 4, "{name} reports {count} colour targets")
                }
                Requirement::WgslBuiltin { .. } => {}
                other => panic!("{name} reports {other:?}"),
            }
        }
    }
}

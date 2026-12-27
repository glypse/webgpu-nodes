//! The props schema over the shared fixtures in `fixtures/props`: each fixture
//! gives the props `props()` must return, in the order of the root interface.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shader_graph::graph::{GraphModel, GraphProject};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[test]
fn each_props_fixture_gives_the_schema_it_expects() {
    let dir = repo_root().join("fixtures/props");
    let mut fixtures: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("fixtures/props exists")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    fixtures.sort();
    assert!(!fixtures.is_empty(), "there are props fixtures");
    for fixture in fixtures {
        let project = GraphProject::from_json(
            &fs::read_to_string(fixture.join("project.json")).expect("project.json"),
        )
        .unwrap_or_else(|e| panic!("{} doesn't load: {e:?}", fixture.display()));
        let expect: Value = serde_json::from_str(
            &fs::read_to_string(fixture.join("expect.json")).expect("expect.json"),
        )
        .expect("expect.json is JSON");
        let schema = GraphModel::new(project)
            .props()
            .unwrap_or_else(|e| panic!("{} doesn't plan: {e:?}", fixture.display()));
        let actual = serde_json::to_value(&schema).expect("the schema serialises");
        assert_eq!(actual["props"], expect["props"], "{}", fixture.display());
    }
}

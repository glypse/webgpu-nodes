//! The library's files against their sources.

use stdlib::{files, json, source, validate};

#[test]
fn every_library_file_matches_its_source() {
    let built = source::build_all().expect("the sources build");
    for group in &built {
        let file = files::read_value(&group.id)
            .expect("the file reads")
            .unwrap_or_else(|| {
                panic!(
                    "{} has no library file: run `cargo run -p stdlib`",
                    group.id
                )
            });
        let built = json::unplaced(json::file_value(group).expect("a value"));
        assert!(
            built == json::unplaced(file),
            "{} drifted from its source: run `cargo run -p stdlib`",
            group.id
        );
    }
}

#[test]
fn every_source_is_a_library_file() {
    let mut library: Vec<&str> = shader_graph::library::entries()
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    let built = source::build_all().expect("the sources build");
    let mut sources: Vec<&str> = built.iter().map(|g| g.id.as_str()).collect();
    library.sort_unstable();
    sources.sort_unstable();
    assert_eq!(library, sources);
}

#[test]
fn building_twice_gives_identical_files() {
    let first = source::build_all().expect("the sources build");
    let second = source::build_all().expect("the sources build");
    for (a, b) in first.iter().zip(&second) {
        let text = |g| serde_json::to_string(&json::file_value(g).expect("a value")).expect("text");
        assert_eq!(text(a), text(b), "{} builds differently twice", a.id);
    }
}

#[test]
fn every_group_validates_as_wgsl() {
    let built = source::build_all().expect("the sources build");
    let ids: Vec<&str> = built.iter().map(|g| g.id.as_str()).collect();
    let problems = validate::validate_groups(&built, &ids);
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

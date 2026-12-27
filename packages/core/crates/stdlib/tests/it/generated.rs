//! The generated sources: each is what its Rust description prints, and each
//! description has one.

use std::collections::BTreeSet;

use stdlib::{generate, groups, source};

#[test]
fn generated_sources_match_their_descriptions() {
    let mut stale = Vec::new();
    for spec in groups::all() {
        let path = generate::source_path(spec.id).expect("a source file");
        let file = std::fs::read_to_string(&path).expect("the source reads");
        let text = generate::text(&spec).expect("the description prints");
        if file != text {
            stale.push(spec.id);
        }
    }
    assert!(
        stale.is_empty(),
        "{stale:?} differ from their descriptions: run `cargo test -p stdlib --test it -- --ignored generated::regenerate`"
    );
}

#[test]
fn every_generated_source_has_a_description() {
    let described: BTreeSet<&str> = groups::all().iter().map(|s| s.id).collect();
    let mut generated = BTreeSet::new();
    for path in source::files(&source::root()).expect("the sources list") {
        let text = std::fs::read_to_string(&path).expect("the source reads");
        if text.starts_with(generate::HEADER) {
            generated.insert(
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
    }
    let generated: BTreeSet<&str> = generated.iter().map(String::as_str).collect();
    assert_eq!(generated, described);
}

#[test]
#[ignore = "writes the generated sources"]
fn regenerate() {
    generate::write(&groups::all()).expect("the sources are written");
}

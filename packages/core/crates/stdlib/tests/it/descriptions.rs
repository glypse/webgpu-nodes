//! The library's files against their sources.

use stdlib::{files, json, source};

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

/// A call can't give an enum input a `match` over variants, so sources number
/// the colour spaces and the gamut handling themselves.
#[test]
fn numbers_passed_for_enums_name_their_variant() {
    const SPACES: [&str; 6] = ["srgb", "linear_rgb", "hsv", "oklab", "oklch", "luma"];
    let built = source::build_all().expect("the sources build");
    let names = |id: &str, input: &str| -> Vec<(String, i64)> {
        let group = built.iter().find(|g| g.id == id).expect("the group");
        let variants = group
            .entry
            .definition
            .inputs
            .iter()
            .find(|h| h.label == input)
            .and_then(|h| h.variants.as_ref())
            .expect("an enum input");
        variants
            .iter()
            .map(|v| (v.label.to_lowercase().replace(' ', "_"), v.value))
            .collect()
    };
    let spaces: Vec<(String, i64)> = SPACES.iter().map(|&n| n.to_owned()).zip(0..).collect();
    for id in [
        "std-color-to-components",
        "std-components-to-color",
        "std-diffusion-value",
    ] {
        assert_eq!(names(id, "Space"), spaces, "{id}");
    }
    assert_eq!(
        names("std-components-to-color", "Out of Gamut")[1],
        ("clip".to_owned(), 1)
    );

    let mut checked = 0;
    for group in &built {
        let path = stdlib::generate::source_path(&group.id).expect("a source");
        let text = std::fs::read_to_string(path).expect("the source reads");
        for body in text
            .split("match ")
            .skip(1)
            .filter_map(|rest| rest.split_once('{')?.1.split_once('}'))
        {
            let arms: Option<Vec<(&str, usize)>> = body
                .0
                .split(',')
                .map(|arm| {
                    let (name, number) = arm.split_once("=>")?;
                    let name = name.trim();
                    SPACES.contains(&name).then_some(())?;
                    Some((name, number.trim().parse().ok()?))
                })
                .collect();
            for (name, number) in arms.into_iter().flatten() {
                assert_eq!(SPACES.get(number), Some(&name), "{}", group.id);
                checked += 1;
            }
        }
    }
    assert!(checked >= SPACES.len(), "the scan finds the matches");
}

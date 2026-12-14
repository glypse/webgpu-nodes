//! Each standard library group written in group text builds the library's own
//! entry: the same ref (which hashes what the group computes), and the same
//! definition apart from where its nodes sit, which the layout decides.

use group_text::build;
use serde_json::Value;
use shader_graph::graph::{GraphDocument, GroupEntry};
use shader_graph::library;

/// The standard library groups the text covers, by id. `std-box-blur` is
/// missing: it runs a Repeat Passes zone, which the text doesn't write yet.
const GROUPS: &[&str] = &[
    "std-flow-error",
    "std-flow-legend",
    "std-flow-to-color",
    "std-gradient-noise-1d",
    "std-linear-rgb-to-oklab",
    "std-linear-rgb-to-oklch",
    "std-linear-rgb-to-xyz",
    "std-luma",
    "std-noise-coordinates",
    "std-octave-shift",
    "std-oklab-to-linear-rgb",
    "std-oklab-to-oklch",
    "std-oklab-to-xyz",
    "std-oklch-to-linear-rgb",
    "std-oklch-to-oklab",
    "std-remap",
    "std-sample-cubic",
    "std-simplex-kernel",
    "std-voronoi-point",
    "std-warp",
    "std-xyz-to-linear-rgb",
    "std-xyz-to-oklab",
];

/// Groups the text doesn't cover, with the reason. Each is named so the gap stays visible.
const SKIPPED: &[(&str, &str)] = &[
    ("std-box-blur", "runs a Repeat Passes zone"),
    (
        "std-in-display-gamut",
        "its output is keyed `in-gamut`, and text names can't have a hyphen",
    ),
    (
        "std-fractal-noise",
        "its `normalize` is a plain bool input; the spec makes every bool a toggle",
    ),
];

fn unplaced(document: &GraphDocument) -> Value {
    let mut value = serde_json::to_value(document).expect("a definition serialises");
    if let Some(nodes) = value.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes {
            if let Some(object) = node.as_object_mut() {
                object.remove("position");
            }
        }
    }
    value
}

/// Every difference between the group text's entry and the library's, or none.
fn differences(built: &GroupEntry, library: &library::LibraryEntry) -> Vec<String> {
    let mut found = Vec::new();
    if built.id != library.reference {
        found.push(format!("ref {} != {}", built.id, library.reference));
    }
    if built.label != library.label {
        found.push(format!("label {:?} != {:?}", built.label, library.label));
    }
    if built.category != library.category {
        found.push(format!(
            "category {:?} != {:?}",
            built.category, library.category
        ));
    }
    if built.aliases != library.aliases {
        found.push(format!(
            "aliases {:?} != {:?}",
            built.aliases, library.aliases
        ));
    }
    if built.section != library.section {
        found.push(format!(
            "section {:?} != {:?}",
            built.section, library.section
        ));
    }
    if built.search_section != library.search_section {
        found.push(format!(
            "search section {:?} != {:?}",
            built.search_section, library.search_section
        ));
    }
    if built.dependencies != library.dependencies {
        found.push(format!(
            "dependencies {:?} != {:?}",
            built.dependencies, library.dependencies
        ));
    }
    let (ours, theirs) = (unplaced(&built.definition), unplaced(&library.definition));
    if let Some(dir) = std::env::var_os("GROUP_TEXT_DUMP") {
        let dir = std::path::PathBuf::from(dir);
        let id = &library.id;
        let write = |name: &str, value: &Value| {
            let text = serde_json::to_string_pretty(value).expect("JSON");
            std::fs::write(dir.join(format!("{id}.{name}.json")), text).expect("write dump");
        };
        write("library", &theirs);
        write("text", &ours);
    }
    if ours != theirs {
        found.push(format!(
            "definition differs:\n--- library\n{}\n--- text\n{}",
            serde_json::to_string_pretty(&theirs).expect("JSON"),
            serde_json::to_string_pretty(&ours).expect("JSON"),
        ));
    }
    found
}

fn source_of(id: &str) -> std::io::Result<String> {
    std::fs::read_to_string(format!(
        "{}/tests/library/{id}.wgn",
        env!("CARGO_MANIFEST_DIR")
    ))
}

#[test]
fn library_groups_match_their_text() {
    let mut failures = Vec::new();
    for id in GROUPS {
        let source = match source_of(id) {
            Ok(source) => source,
            Err(e) => {
                failures.push(format!("{id}: no text: {e}"));
                continue;
            }
        };
        let entries = match build(&source) {
            Ok(entries) => entries,
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                failures.push(format!("{id}: errors\n{}", lines.join("\n")));
                continue;
            }
        };
        let Some(built) = entries.iter().find(|e| e.id.starts_with(&format!("{id}@"))) else {
            failures.push(format!("{id}: the text builds no entry for it"));
            continue;
        };
        let Some(expected) = library::entries().iter().find(|e| e.id == *id) else {
            failures.push(format!("{id}: not in the library"));
            continue;
        };
        let found = differences(built, expected);
        if !found.is_empty() {
            failures.push(format!("{id}:\n{}", found.join("\n")));
        }
    }
    let skipped: Vec<String> = SKIPPED
        .iter()
        .map(|(id, why)| format!("{id} ({why})"))
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} groups don't match (skipped: {})\n\n{}",
        failures.len(),
        GROUPS.len(),
        skipped.join(", "),
        failures.join("\n\n")
    );
}

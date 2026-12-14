//! Each standard library group written in group text builds the library's own
//! entry: the same ref (which hashes what the group computes), and the same
//! definition apart from where its nodes sit, which the layout decides.

use group_text::build;
use serde_json::Value;
use shader_graph::graph::group_source::GroupMeta;
use shader_graph::graph::group_text::group_as_text;
use shader_graph::graph::{GraphDocument, GroupEntry};
use shader_graph::library;

/// The standard library groups the text covers, by id: every group whose
/// constructs the text writes (zones included, but not switches, match or render textures).
const GROUPS: &[&str] = &[
    "std-box-blur",
    "std-box-blur-1d",
    "std-box-blur-2d",
    "std-gaussian-blur-1d",
    "std-gaussian-blur-2d",
    "std-motion-arrows",
    "std-previous-frame",
    "std-flow-error",
    "std-flow-legend",
    "std-flow-to-color",
    "std-fractal-noise",
    "std-gradient-noise-1d",
    "std-in-display-gamut",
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
const SKIPPED: &[(&str, &str)] = &[];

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

fn printed(definition: &GraphDocument, meta: Meta<'_>) -> Result<String, String> {
    group_as_text(&meta.as_group_meta(), definition, &|r: &str| {
        library::entry_for_ref(r).map(|entry| &entry.definition)
    })
}

/// The fields of a group's menu entry, as the printer reads them.
struct Meta<'a> {
    id: &'a str,
    label: &'a str,
    category: &'a str,
    aliases: &'a [String],
    section: &'a [String],
    search_section: Option<&'a str>,
}

impl<'a> Meta<'a> {
    fn as_group_meta(&self) -> GroupMeta<'a> {
        GroupMeta {
            id: self.id,
            label: self.label,
            category: self.category,
            aliases: self.aliases,
            section: self.section,
            search_section: self.search_section,
        }
    }
}

/// Every difference between two built entries, or none.
fn same_entry(built: &GroupEntry, expected: &GroupEntry) -> Vec<String> {
    let mut found = Vec::new();
    if built.id != expected.id {
        found.push(format!("ref {} != {}", built.id, expected.id));
    }
    if built.label != expected.label {
        found.push(format!("label {:?} != {:?}", built.label, expected.label));
    }
    if built.category != expected.category {
        found.push(format!(
            "category {:?} != {:?}",
            built.category, expected.category
        ));
    }
    if built.aliases != expected.aliases {
        found.push(format!(
            "aliases {:?} != {:?}",
            built.aliases, expected.aliases
        ));
    }
    if built.section != expected.section {
        found.push(format!(
            "section {:?} != {:?}",
            built.section, expected.section
        ));
    }
    if built.search_section != expected.search_section {
        found.push(format!(
            "search section {:?} != {:?}",
            built.search_section, expected.search_section
        ));
    }
    if unplaced(&built.definition) != unplaced(&expected.definition) {
        found.push("definition differs".to_owned());
    }
    found
}

/// Each library group in scope prints as group text, and the text builds the same entry.
#[test]
fn library_groups_print_and_build_back() {
    let mut failures = Vec::new();
    for id in GROUPS {
        let Some(entry) = library::entries().iter().find(|e| e.id == *id) else {
            failures.push(format!("{id}: not in the library"));
            continue;
        };
        let text = match printed(
            &entry.definition,
            Meta {
                id: &entry.id,
                label: &entry.label,
                category: &entry.category,
                aliases: &entry.aliases,
                section: &entry.section,
                search_section: entry.search_section.as_deref(),
            },
        ) {
            Ok(text) => text,
            Err(message) => {
                failures.push(format!("{id}: the printer refuses it: {message}"));
                continue;
            }
        };
        let entries = match build(&text) {
            Ok(entries) => entries,
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                failures.push(format!(
                    "{id}: the printed text has errors\n{}\n{text}",
                    lines.join("\n")
                ));
                continue;
            }
        };
        let Some(built) = entries.iter().find(|e| e.id.starts_with(&format!("{id}@"))) else {
            failures.push(format!("{id}: the printed text builds no entry for it"));
            continue;
        };
        let differing = differences(built, entry);
        if !differing.is_empty() {
            failures.push(format!("{id}:\n{}\n{text}", differing.join("\n")));
        }
    }
    assert!(
        failures.is_empty(),
        "{} groups fail\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Each group of the hand-written texts prints as group text that builds the same entry.
#[test]
fn hand_written_groups_print_and_build_back() {
    let dir = format!("{}/tests/library", env!("CARGO_MANIFEST_DIR"));
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .expect("read library texts")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "wgn"))
        .collect();
    paths.sort();
    let mut failures = Vec::new();
    for path in &paths {
        let source = std::fs::read_to_string(path).expect("read text");
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let entries = match build(&source) {
            Ok(entries) => entries,
            Err(errors) => {
                failures.push(format!("{name}: errors {errors:?}"));
                continue;
            }
        };
        for entry in &entries {
            let bare = entry.id.split('@').next().unwrap_or(&entry.id);
            let text = match printed(
                &entry.definition,
                Meta {
                    id: bare,
                    label: &entry.label,
                    category: &entry.category,
                    aliases: &entry.aliases,
                    section: &entry.section,
                    search_section: entry.search_section.as_deref(),
                },
            ) {
                Ok(text) => text,
                Err(message) => {
                    failures.push(format!("{name}: the printer refuses it: {message}"));
                    continue;
                }
            };
            match build(&text) {
                Ok(rebuilt) => match rebuilt.iter().find(|e| e.id == entry.id) {
                    Some(again) => {
                        let differing = same_entry(again, entry);
                        if !differing.is_empty() {
                            failures
                                .push(format!("{name} {bare}:\n{}\n{text}", differing.join("\n")));
                        }
                    }
                    None => {
                        failures.push(format!("{name} {bare}: the printed text builds no entry"))
                    }
                },
                Err(errors) => {
                    let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                    failures.push(format!(
                        "{name} {bare}: printed text errors\n{}\n{text}",
                        lines.join("\n")
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} hand-written groups fail\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// The printer names what it can't write yet, rather than writing something that builds differently.
#[test]
fn printer_refuses_what_text_cant_say_yet() {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == "std-box-blur-once")
        .expect("std-box-blur-once is in the library");
    let refused = printed(
        &entry.definition,
        Meta {
            id: &entry.id,
            label: &entry.label,
            category: &entry.category,
            aliases: &entry.aliases,
            section: &entry.section,
            search_section: entry.search_section.as_deref(),
        },
    );
    let message = refused.expect_err("a match isn't written yet");
    assert!(message.contains("match"), "{message}");
}

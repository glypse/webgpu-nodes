//! Each standard library group's source (`stdlib/groups`) builds the library's own
//! entry: the same ref (which hashes what the group computes), and the same
//! definition apart from where its nodes sit, which the layout decides.

use group_text::build;
use serde_json::Value;
use shader_graph::graph::group_text::GroupMeta;
use shader_graph::graph::group_text::group_as_text;
use shader_graph::graph::{GraphDocument, GroupEntry};
use shader_graph::library;

/// The library's sources: each group's id and its text, in the ids' order.
fn sources() -> Vec<(String, String)> {
    let groups = concat!(env!("CARGO_MANIFEST_DIR"), "/../stdlib/groups");
    let mut found = Vec::new();
    for family in std::fs::read_dir(groups).expect("the library's sources") {
        for file in std::fs::read_dir(family.expect("a folder").path()).expect("a family") {
            let path = file.expect("a file").path();
            if path.extension().is_some_and(|ext| ext == "wgn") {
                let id = path.file_stem().expect("a name").to_string_lossy();
                let text = std::fs::read_to_string(&path).expect("a text");
                found.push((id.into_owned(), text));
            }
        }
    }
    found.sort();
    found
}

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
    if built.definition.widget != library.definition().widget {
        found.push(format!(
            "widget {:?} != {:?}",
            built.definition.widget,
            library.definition().widget
        ));
    }
    if built.dependencies != library.dependencies {
        found.push(format!(
            "dependencies {:?} != {:?}",
            built.dependencies, library.dependencies
        ));
    }
    let (ours, theirs) = (unplaced(&built.definition), unplaced(library.definition()));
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

#[test]
fn library_groups_match_their_text() {
    let mut failures = Vec::new();
    let sources = sources();
    assert!(!sources.is_empty(), "no sources");
    for (id, source) in &sources {
        let entries = match build(source) {
            Ok(built) => built.entries,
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
    assert!(
        failures.is_empty(),
        "{} of {} groups don't match\n\n{}",
        failures.len(),
        sources.len(),
        failures.join("\n\n")
    );
}

fn printed(definition: &GraphDocument, meta: Meta<'_>) -> Result<String, String> {
    group_as_text(
        &meta.as_group_meta(),
        definition,
        &|r: &str| library::entry_for_ref(r).map(|entry| entry.definition().as_ref()),
        Default::default(),
        &[],
    )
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
    if built.definition.widget != expected.definition.widget {
        found.push("widget differs".to_owned());
    }
    if unplaced(&built.definition) != unplaced(&expected.definition) {
        found.push("definition differs".to_owned());
    }
    found
}

/// Each library group prints as group text, and the text builds the same entry.
#[test]
fn library_groups_print_and_build_back() {
    let mut failures = Vec::new();
    for entry in library::entries() {
        let id = entry.id.as_str();
        let text = match printed(
            entry.definition(),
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
            Ok(built) => built.entries,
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
        "{} of {} groups fail\n\n{}",
        failures.len(),
        library::entries().len(),
        failures.join("\n\n")
    );
}

/// Each group of the library's sources prints as group text that builds the same entry.
#[test]
fn the_librarys_sources_print_and_build_back() {
    let mut failures = Vec::new();
    let sources = sources();
    for (name, source) in &sources {
        let entries = match build(source) {
            Ok(built) => built.entries,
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
                Ok(rebuilt) => match rebuilt.entries.iter().find(|e| e.id == entry.id) {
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
        "{} of the library's sources fail\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

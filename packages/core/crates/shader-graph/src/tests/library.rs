use std::sync::Arc;

use rustc_hash::FxHashSet;

use crate::catalog::{EntryKind, Pending, add_menu_entries, connectable_entries};
use crate::codegen::Program;
use crate::graph::{
    Connection, GraphIssue, GraphModel, GraphProject, IdSource, LoadError, Point, ROOT_ID,
};
use crate::library::{self, LibraryEntry, entries, is_library_ref};
use crate::nodes::block::AUDIO_IN;
use crate::testing::TestGraph;
use crate::types::{HandleType, WgslType};
use crate::zones::ZoneKind;

#[test]
fn the_library_loads() {
    assert!(
        library::load_error().is_none(),
        "{:?}",
        library::load_error()
    );
    assert!(entries().len() >= 40);
    let ids: FxHashSet<&str> = entries().iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids.len(), entries().len(), "library ids are unique");
    let (first, second) = (
        library::load().expect("loads").entries,
        library::load().expect("loads").entries,
    );
    let refs = |loaded: &[library::LibraryEntry]| {
        loaded
            .iter()
            .map(|e| e.reference.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(refs(&first), refs(&second), "library versions are stable");
}

#[test]
fn the_compact_form_holds_what_the_files_do() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/library");
    let files: Vec<serde_json::Value> = library::IDS
        .iter()
        .map(|id| {
            let text =
                std::fs::read_to_string(dir.join(format!("{id}.json"))).expect("a library file");
            serde_json::from_str(&text).expect("a library file is JSON")
        })
        .collect();
    let sources: Vec<_> = library::IDS
        .iter()
        .zip(&files)
        .map(|(id, value)| crate::library_encode::SourceFile { id, value })
        .collect();
    // What the build embeds, and what the encoder writes now, which is the same.
    let encoded = crate::library_encode::encode(&sources);
    assert!(
        encoded == library::LIBRARY_BYTES,
        "the embedded form is stale"
    );
    let (table, headers) =
        crate::library_reader::read_headers::<serde_json::Value>(library::LIBRARY_BYTES)
            .expect("the compact form reads");
    assert_eq!(headers.len(), files.len());
    for ((id, (header, range)), file) in library::IDS.iter().zip(&headers).zip(&files) {
        let definition = crate::library_reader::read_definition::<serde_json::Value>(
            &table,
            id,
            library::LIBRARY_BYTES,
            range.clone(),
        )
        .expect("a definition reads");
        // Each file's keys in their order, the definition put back where the file has it.
        let serde_json::Value::Object(header) = header else {
            panic!("{id}'s header is an object");
        };
        let file = file.as_object().expect("a library file is an object");
        assert_eq!(
            header.len() + 1,
            file.len(),
            "{id}'s header has its keys but the definition"
        );
        let read: serde_json::Map<String, serde_json::Value> = file
            .keys()
            .map(|key| {
                let value = if key == "definition" {
                    definition.clone()
                } else {
                    header[key].clone()
                };
                (key.clone(), value)
            })
            .collect();
        // Compared as text: it also holds the order of each object's keys.
        assert!(
            serde_json::to_string(&read).expect("JSON")
                == serde_json::to_string(&file).expect("JSON"),
            "{id} reads back differently from its file"
        );
    }
}

#[test]
fn every_definition_decodes_as_its_file_holds_it() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/library");
    for entry in entries() {
        let text = std::fs::read_to_string(dir.join(format!("{}.json", entry.id)))
            .expect("a library file");
        let file: serde_json::Value = serde_json::from_str(&text).expect("a library file is JSON");
        let decoded = library::decode_definition(entry)
            .unwrap_or_else(|e| panic!("{} doesn't decode: {e}", entry.id));
        let from_file: crate::graph::GraphDocument =
            serde_json::from_value(file["definition"].clone()).expect("a definition");
        assert!(
            serde_json::to_string(&decoded).expect("JSON")
                == serde_json::to_string(&from_file).expect("JSON"),
            "{} decodes differently from its file",
            entry.id
        );
    }
}

#[test]
fn nested_groups_are_in_the_library() {
    for entry in entries() {
        for reference in entry
            .definition()
            .group_refs()
            .chain(entry.dependencies.iter().map(String::as_str))
        {
            assert!(
                library::entry_for_ref(reference).is_some(),
                "{} nests {reference}, which isn't in the library",
                entry.id
            );
        }
    }
}

#[test]
fn entries_are_listed_in_the_add_menu_under_their_headings() {
    let model = GraphModel::default();
    let menu = add_menu_entries(&model);
    for entry in entries() {
        let listed = menu
            .iter()
            .find(|m| m.key == format!("group:{}", entry.id))
            .unwrap_or_else(|| panic!("{} isn't in the menu", entry.id));
        assert_eq!(
            listed.kind,
            EntryKind::Group {
                definition_ref: entry.reference.clone()
            }
        );
        assert_eq!(listed.section, entry.section);
        assert!(!listed.deletable);
    }
    let remap = menu
        .iter()
        .find(|m| m.label == "Remap")
        .expect("remap is listed");
    assert_eq!(remap.heading, "Math");
    let noise = menu
        .iter()
        .find(|m| m.label == "Voronoi Distance")
        .expect("voronoi is listed");
    assert_eq!(noise.heading, "Texture");
    assert_eq!(noise.section, ["Helpers", "Voronoi"]);
}

#[test]
fn library_definitions_are_locked_and_never_saved() {
    let mut model = GraphModel::default();
    let entry = library::entries().first().expect("an entry");
    let node = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    assert!(model.project().definitions[&entry.reference].locked);
    model.enter_group(&node);
    assert!(model.is_locked());
    assert!(model.add_node("add", Point::default()).is_none());
    model.exit_group();
    let json = serde_json::to_string(model.project()).expect("serialises");
    let saved: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
    let keys: Vec<&String> = saved["definitions"]
        .as_object()
        .expect("definitions")
        .keys()
        .collect();
    assert_eq!(keys, [ROOT_ID]);
    assert!(model.prunable_refs().iter().all(|r| !is_library_ref(r)));

    let reloaded: GraphProject = serde_json::from_str(&json).expect("loads");
    let model = GraphModel::new(reloaded);
    assert!(model.project().definitions.contains_key(&entry.reference));
    assert!(model.project().definitions.contains_key(ROOT_ID));
}

#[test]
fn an_exact_stored_older_version_resolves_to_its_own_definition() {
    let entry = library::entries().first().expect("an entry");
    let (lib, old) = library::library_with_older_version(&entry.id);
    let mut model = GraphModel::default();
    let node = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    model.edit(|project| {
        project.root_mut().edit_node(&node, |n| {
            if let Some(group) = n.group.as_mut() {
                group.definition_ref = old.clone();
            }
        });
    });
    let mut project = model.project().clone();
    project.definitions.shift_remove(&old);
    library::register_with(&mut project, &lib);
    assert_eq!(
        project.definitions[&old].label.as_deref(),
        Some("Older test version")
    );
    assert_eq!(
        project.definitions[&entry.reference].label,
        entry.definition().label
    );
}

#[test]
fn an_unknown_version_of_a_known_entry_resolves_to_the_latest() {
    let entry = library::entries().first().expect("an entry");
    let (lib, _) = library::library_with_older_version(&entry.id);
    let unknown = format!("{}@000000000000000b", entry.id);
    assert_eq!(
        library::resolve_with(&lib, &unknown).map(|e| e.reference.as_str()),
        Some(entry.reference.as_str())
    );
    assert_eq!(
        library::newer_version_label_with(&lib, &unknown),
        Some(entry.label.clone())
    );
}

#[test]
fn an_unknown_library_id_is_not_resolved() {
    let entry = library::entries().first().expect("an entry");
    let (lib, _) = library::library_with_older_version(&entry.id);
    let unknown = "no-such-entry@000000000000000b";
    assert!(library::resolve_with(&lib, unknown).is_none());
    assert!(library::newer_version_label_with(&lib, unknown).is_none());
}

#[test]
fn a_ref_to_an_older_version_loads_and_an_unknown_id_fails() {
    let entry = library::entries().first().expect("an entry");
    let mut model = GraphModel::default();
    model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    let json = model.project().to_json();
    let older = format!("{}@000000000000000a", entry.id);
    let stale = json.replace(&entry.reference, &older);
    assert_ne!(stale, json, "the saved project names the library group");
    assert!(GraphProject::from_json(&stale).is_ok());

    let unknown = "no-such-entry@000000000000000a";
    let missing = json.replace(&entry.reference, unknown);
    match GraphProject::from_json(&missing) {
        Err(LoadError::InvalidGraph(issues)) => assert!(
            issues.iter().any(|issue| matches!(
                issue,
                GraphIssue::MissingDefinition { reference, .. } if reference == unknown
            )),
            "{issues:?}"
        ),
        other => panic!("expected a missing definition, got {other:?}"),
    }
    assert!(GraphProject::from_json(&json).is_ok());
}

/// The compiled program of an instance of `reference` with every output linked, summed into the
/// fragment output. A group whose values exist only in a compute zone is summed into one's item,
/// which the output samples.
fn program_of(reference: &str, bindings: &[(String, WgslType)]) -> Program {
    let mut g = TestGraph::new();
    let node = g
        .model
        .add_group_instance(reference, Point::default())
        .expect("adds");
    for (variable, ty) in bindings {
        let (variable, ty) = (variable.clone(), *ty);
        g.model.update_node_data(&node, |d| {
            d.types.insert(variable, ty);
        });
    }
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    // A buffer is no value to sum: an element of it is.
    let outputs: Vec<(String, String)> = g
        .model
        .resolve_node_outputs(&node)
        .into_iter()
        .map(|output| {
            if !matches!(output.ty, WgslType::Buffer(_)) {
                return (node.clone(), output.id);
            }
            let read = g.add("read-buffer");
            g.link((&node, &output.id), (&read, "buffer"));
            (read, "value".to_owned())
        })
        .collect();
    let probe = g.add("to-float");
    let in_zone = !outputs.iter().all(|(source, handle)| {
        let link = Connection::new(source, handle, &probe, "e");
        g.model.is_valid_connection(&link)
    });
    let zone = in_zone.then(|| {
        let zone = g
            .model
            .create_zone(ZoneKind::Compute, Point::default())
            .expect("a compute zone");
        let output = g.model.zone_nodes(&zone).expect("paired").output.id;
        let item = g.model.zone_items_of(&zone)[0].id.clone();
        g.link((&sum, "result"), (&output, &item));
        (output, item)
    });
    for (source, handle) in &outputs {
        let float = g.add("to-float");
        // From the zone up: a link is valid once what it feeds is in the zone.
        g.link((&float, "result"), (&sum, "operands"));
        g.link((source, handle), (&float, "e"));
    }
    let out = g.output();
    match zone {
        Some((output, item)) => {
            let sample = g.add("sample-texture");
            g.link((&output, &item), (&sample, "texture"));
            g.link((&sample, "color"), (&out, "color"));
        }
        None => {
            g.link((&sum, "result"), (&out, "color"));
        }
    }
    g.program()
}

/// An instance of `reference` generates valid WGSL, in each of its passes.
fn check(reference: &str, bindings: &[(String, WgslType)]) {
    let program = program_of(reference, bindings);
    let codes: Vec<&str> = crate::codegen::plan_passes(&program.plan.passes)
        .iter()
        .map(|pass| pass.program.code())
        .collect();
    let result = std::panic::catch_unwind(|| {
        for code in &codes {
            crate::testing::validate_wgsl(code);
        }
    });
    assert!(
        result.is_ok(),
        "{reference} with {bindings:?} generated invalid WGSL"
    );
}

#[test]
fn every_library_group_generates_valid_wgsl() {
    for entry in entries() {
        check(&entry.reference, &[]);
        for variable in &entry.definition().type_variables {
            for ty in &variable.types {
                check(&entry.reference, &[(variable.id.clone(), *ty)]);
            }
        }
    }
}

/// WebGPU guarantees a stage at most 16 sampled textures and 16 samplers: a pass over that
/// binds more and fails on a browser that keeps the guarantee.
const PER_STAGE_LIMIT: usize = 16;

#[test]
fn no_library_pass_binds_more_than_16_sampled_textures() {
    for entry in entries() {
        let program = program_of(&entry.reference, &[]);
        for pass in crate::codegen::plan_passes(&program.plan.passes) {
            let textures = pass.program.textures().len();
            let samplers = pass.program.samplers().len();
            assert!(
                textures <= PER_STAGE_LIMIT && samplers <= PER_STAGE_LIMIT,
                "{} has a pass with {textures} sampled textures and {samplers} samplers",
                entry.reference
            );
        }
    }
}

#[test]
fn library_inputs_and_outputs_resolve_to_types() {
    for entry in entries() {
        for handle in entry
            .definition()
            .inputs
            .iter()
            .chain(&entry.definition().outputs)
        {
            if let HandleType::Variable { variable } = &handle.ty {
                assert!(
                    entry
                        .definition()
                        .type_variables
                        .iter()
                        .any(|v| &v.id == variable),
                    "{} has a socket of an unknown type variable",
                    entry.id
                );
            }
        }
    }
}

#[test]
fn helper_groups_are_searched_after_the_main_results() {
    let model = GraphModel::default();
    let menu = add_menu_entries(&model);
    let results = crate::catalog::search_entries(&menu, "voronoi", &|_| true);
    let sections = crate::catalog::group_by_search_section(&results);
    assert_eq!(sections.first().map(|(s, _)| s.clone()), Some(None));
    assert!(
        sections
            .iter()
            .any(|(s, _)| s.as_deref() == Some("Helpers"))
    );
}

#[test]
fn the_texture_groups_are_in_the_library() {
    for id in [
        "std-fit-uv",
        "std-gaussian-blur",
        "std-gaussian-blur-1d",
        "std-gaussian-blur-2d",
        "std-box-blur",
        "std-box-blur-1d",
        "std-box-blur-2d",
        "std-box-blur-once",
        "std-variable-blur",
    ] {
        assert!(
            entries().iter().any(|e| e.id == id),
            "{id} is in the library"
        );
    }
}

#[test]
fn a_blur_takes_and_gives_a_texture() {
    let entry = entries()
        .iter()
        .find(|e| e.id == "std-gaussian-blur")
        .expect("the blur");
    let texture = HandleType::Fixed(WgslType::Texture);
    assert!(entry.definition().inputs.iter().any(|h| h.ty == texture));
    assert_eq!(
        entry
            .definition()
            .outputs
            .iter()
            .map(|h| &h.ty)
            .collect::<Vec<_>>(),
        [&texture]
    );
}

#[test]
fn projects_share_the_library_documents_until_one_changes_its_copy() {
    let entry = &entries()[0];
    let mut first = GraphProject::default();
    library::register(&mut first);
    let mut second = GraphProject::default();
    library::register(&mut second);
    let shared = |project: &GraphProject| {
        project
            .definitions
            .shared(&entry.reference)
            .cloned()
            .expect("the entry is registered")
    };
    assert!(Arc::ptr_eq(&shared(&first), entry.definition()));
    assert!(Arc::ptr_eq(&shared(&first), &shared(&second)));

    first
        .definitions
        .get_mut(&entry.reference)
        .expect("the entry is registered")
        .label = Some("Edited".to_owned());

    assert_eq!(
        first
            .definitions
            .get(&entry.reference)
            .and_then(|doc| doc.label.as_deref()),
        Some("Edited")
    );
    assert!(!Arc::ptr_eq(&shared(&first), entry.definition()));
    assert!(Arc::ptr_eq(&shared(&second), entry.definition()));
    assert_eq!(
        entry.definition().label.as_deref(),
        Some(entry.label.as_str())
    );
}

/// A project calling `reference` once, from the JSON a model saves.
fn project_calling(reference: &str) -> String {
    let mut model = GraphModel::with_ids(GraphProject::default(), IdSource::sequential());
    model
        .add_group_instance(reference, Point::default())
        .expect("the group is placed");
    model.project().to_json()
}

#[test]
fn a_project_loaded_from_json_holds_what_it_reaches_and_answers_as_the_whole_library() {
    let near = entries()
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has std-color");
    let far = entries()
        .iter()
        .find(|e| e.id == "std-pixel-sort")
        .expect("the library has std-pixel-sort");
    let json = project_calling(&near.reference);

    let loaded = GraphProject::from_json(&json).expect("loads");
    assert!(loaded.definitions.contains_key(&near.reference));
    assert!(!loaded.definitions.contains_key(&far.reference));
    assert!(loaded.definitions.len() < entries().len() / 2);
    assert!(loaded.document(&far.reference) == Some(far.definition().as_ref()));
    // What it holds of the library is the library's own, never a copy.
    for key in loaded.definitions.keys().filter(|k| is_library_ref(k)) {
        assert!(loaded.definitions.is_librarys(key), "{key} is a copy");
    }

    let instance = loaded
        .root()
        .nodes()
        .iter()
        .find(|n| n.group.is_some())
        .expect("the root holds the instance")
        .id
        .clone();
    let reached = GraphModel::with_ids_replacing_reached(loaded, IdSource::sequential(), &[]);
    let whole = GraphModel::with_ids_replacing(
        GraphProject::from_json(&json).expect("loads"),
        IdSource::sequential(),
        &[],
    );
    assert!(whole.project().definitions.contains_key(&far.reference));

    let reached_menu = add_menu_entries(&reached);
    let menu = add_menu_entries(&whole);
    assert_eq!(
        reached_menu.iter().map(|e| &e.key).collect::<Vec<_>>(),
        menu.iter().map(|e| &e.key).collect::<Vec<_>>(),
    );
    assert!(reached_menu == menu, "the add menu entries differ");
    for (handle, from_output) in entry_handles(near) {
        let pending = Pending {
            node: instance.clone(),
            handle,
            from_output,
        };
        assert_eq!(
            connectable_entries(&reached, &reached_menu, &pending)
                .iter()
                .map(|e| &e.key)
                .collect::<Vec<_>>(),
            connectable_entries(&whole, &menu, &pending)
                .iter()
                .map(|e| &e.key)
                .collect::<Vec<_>>(),
            "the connectable entries differ for {pending:?}",
        );
    }
}

/// The handles of a library group as `(id, from_output)`: its outputs, then its inputs.
fn entry_handles(entry: &library::LibraryEntry) -> Vec<(String, bool)> {
    let outputs = entry
        .definition()
        .outputs
        .iter()
        .map(|h| (h.id.clone(), true));
    let inputs = entry
        .definition()
        .inputs
        .iter()
        .map(|h| (h.id.clone(), false));
    outputs.chain(inputs).collect()
}

#[test]
fn placing_a_library_group_the_project_does_not_hold_holds_it_and_undo_and_redo_keep_it() {
    let near = entries()
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has std-color");
    let far = entries()
        .iter()
        .find(|e| e.id == "std-pixel-sort")
        .expect("the library has std-pixel-sort");
    let loaded = GraphProject::from_json(&project_calling(&near.reference)).expect("loads");
    let mut model = GraphModel::with_ids_replacing_reached(loaded, IdSource::Random, &[]);
    assert!(!model.project().definitions.contains_key(&far.reference));

    let placed = model
        .add_group_instance(&far.reference, Point::default())
        .expect("the unheld group is placed");
    assert!(model.project().definitions.contains_key(&far.reference));
    assert!(model.root().node(&placed).is_some());

    assert!(model.undo());
    assert!(model.root().node(&placed).is_none());
    assert!(model.redo());
    assert!(model.root().node(&placed).is_some());
    assert!(model.project().definitions.contains_key(&far.reference));
}

#[test]
fn a_fresh_library_decodes_nothing_until_a_definition_is_read() {
    let library = library::load().expect("loads");
    assert!(library.entries.iter().all(|e| !e.is_decoded()));
}

#[test]
fn a_project_decodes_only_what_it_reaches() {
    let library = library::load().expect("loads");
    let near = library
        .entries
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has std-color");
    // Deserialised as it is, so that nothing registers the library but this test.
    let mut project: GraphProject =
        serde_json::from_str(&project_calling(&near.reference)).expect("loads");
    library::register_reached_with(&mut project, &library);
    let decoded: Vec<&LibraryEntry> = library.entries.iter().filter(|e| e.is_decoded()).collect();
    assert!(decoded.iter().any(|e| e.reference == near.reference));
    assert!(decoded.len() < library.entries.len() / 2);
    for entry in decoded {
        assert!(
            project.definitions.contains_key(&entry.reference),
            "{} was decoded but isn't held",
            entry.id
        );
    }
}

#[test]
fn no_library_group_reads_the_microphone() {
    for entry in entries() {
        let microphone = entry.definition().nodes().iter().any(|node| {
            node.is(AUDIO_IN)
                && node.data.settings.get("source").map(String::as_str) == Some("microphone")
        });
        assert!(!microphone, "{} reads the microphone", entry.id);
    }
}

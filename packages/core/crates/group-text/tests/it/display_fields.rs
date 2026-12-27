//! What only shows on screen (a node's label, its hidden unlinked sockets, a reroute's
//! hidden links, a frame's note and tint) is written in group text and read back: the
//! text of a document with them, applied to the document without them, gives the document.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use group_text::edit::{apply, check, compile};
use serde_json::{Value, json};
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{
    Command, FrameTint, GROUP_INPUT, GROUP_OUTPUT, GraphModel, GraphProject, IdSource,
    LAYOUT_FRAME, REROUTE, ROOT_ID,
};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn model_from(text: &str) -> GraphModel {
    let project = GraphProject::from_json(text).expect("the project loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

/// The default scene, the demo, and every scenario whose commands all apply.
fn fixture_models() -> Vec<(String, GraphModel)> {
    let read = |path: &str| fs::read_to_string(repo().join(path)).expect("a fixture");
    let mut models = vec![
        (
            "default scene".to_owned(),
            model_from(&read("packages/core/src/scenes/default.json")),
        ),
        (
            "demo".to_owned(),
            model_from(&read("fixtures/perf/demo.json")),
        ),
    ];
    let mut scenarios: Vec<PathBuf> = fs::read_dir(repo().join("fixtures/scenarios"))
        .expect("the scenarios")
        .map(|entry| entry.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    scenarios.sort();
    for path in scenarios {
        let name = path
            .file_stem()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let Ok(scenario) = serde_json::from_str::<Value>(&fs::read_to_string(&path).expect("read"))
        else {
            continue;
        };
        let Ok(project) = GraphProject::from_json(&scenario["project"].to_string()) else {
            continue;
        };
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let applied = scenario["commands"].as_array().is_some_and(|commands| {
            commands.iter().all(|command| {
                serde_json::from_value::<Command>(command.clone())
                    .is_ok_and(|command| model.apply(&command).is_ok())
            })
        });
        // The one whose invalid link applying its text repairs (see `round_trip.rs`).
        if applied && name != "passes-zone-in-repeat-invalid" {
            models.push((format!("scenario {name}"), model));
        }
    }
    models
}

fn document_text(model: &GraphModel) -> Result<String, String> {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("a query");
    let answer = model.query(&query).map_err(|e| e.to_string())?;
    Ok(answer["text"].as_str().expect("text").to_owned())
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// Sets the display fields of a document's nodes at random. Returns how many it set.
fn perturb(model: &mut GraphModel, key: &str, random: &mut Random) -> usize {
    let nodes: Vec<(String, String, bool)> = model
        .project()
        .document(key)
        .expect("a document")
        .nodes()
        .iter()
        .map(|n| (n.id.clone(), n.node_type.clone(), n.data.label.is_some()))
        .collect();
    let mut set = 0;
    for (id, node_type, labelled) in nodes {
        if node_type == GROUP_INPUT || node_type == GROUP_OUTPUT {
            continue;
        }
        if node_type == REROUTE {
            if labelled {
                let hide = random.chance(50);
                model.update_node_data(&id, |d| d.hide_links = hide.then_some(true));
                set += 1;
            }
            continue;
        }
        if node_type == LAYOUT_FRAME {
            if random.chance(50) {
                model.update_node_data(&id, |d| {
                    d.tint = Some(FrameTint::ALL[0]);
                    d.note = Some("a note \"quoted\"".to_owned());
                });
                set += 1;
            }
            continue;
        }
        let (hide, name) = (random.chance(40), random.chance(30));
        if hide {
            model.update_node_data(&id, |d| d.hide_unlinked = Some(true));
            set += 1;
        }
        if name {
            let label = format!("Label {set} \"q\"");
            model.update_node_data(&id, |d| d.label = Some(label));
            set += 1;
        }
    }
    set
}

/// What shows of each node of a document, by id.
fn display(model: &GraphModel, key: &str) -> BTreeMap<String, Value> {
    model
        .project()
        .document(key)
        .expect("a document")
        .nodes()
        .iter()
        .map(|n| {
            (
                n.id.clone(),
                json!([
                    n.node_type,
                    n.data.label,
                    n.data.hide_links,
                    n.data.hide_unlinked,
                    n.data.note,
                    n.data.tint,
                ]),
            )
        })
        .collect()
}

/// What shows of the nodes of a group that text writes, those that show anything, as sorted lines.
fn shown_nodes(doc: &shader_graph::graph::GraphDocument) -> Vec<String> {
    let mut lines: Vec<String> = doc
        .nodes()
        .iter()
        .filter(|n| n.node_type != GROUP_INPUT && n.node_type != GROUP_OUTPUT)
        .filter(|n| !(n.is(REROUTE) && n.data.label.is_none()))
        .filter(|n| {
            n.data.label.is_some()
                || n.data.hide_unlinked.is_some()
                || n.data.hide_links.is_some()
                || n.data.note.is_some()
                || n.data.tint.is_some()
        })
        .map(|n| {
            format!(
                "{} {:?} links {:?} unlinked {:?} note {:?} tint {:?}",
                n.node_type,
                n.data.label,
                n.data.hide_links,
                n.data.hide_unlinked,
                n.data.note,
                n.data.tint
            )
        })
        .collect();
    lines.sort();
    lines
}

#[test]
fn display_fields_set_at_random_in_groups_are_written_and_read_back() {
    let mut failures = Vec::new();
    let mut total = 0;
    for (name, original) in fixture_models() {
        let keys: Vec<String> = original
            .project()
            .definitions
            .keys()
            .filter(|k| k.as_str() != ROOT_ID && !k.starts_with("std-"))
            .cloned()
            .collect();
        for key in keys {
            for seed in 1..=4u64 {
                let mut perturbed = model_from(&project_json_text(&original).expect("saves"));
                let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
                total += perturb(&mut perturbed, &key, &mut random);
                let query: Query = serde_json::from_value(
                    json!({ "kind": "groupAsText", "args": { "reference": key } }),
                )
                .expect("a query");
                let Ok(answer) = perturbed.query(&query) else {
                    failures.push(format!("{name} {key} #{seed}: doesn't print"));
                    continue;
                };
                let text = answer["source"].as_str().expect("source").to_owned();
                let built = match group_text::build(&text) {
                    Ok(built) => built,
                    Err(errors) => {
                        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                        failures.push(format!("{name} {key} #{seed}: {}", lines.join("; ")));
                        continue;
                    }
                };
                let wanted = shown_nodes(perturbed.project().document(&key).expect("a group"));
                let got = shown_nodes(&built.entries[0].definition);
                if got != wanted {
                    let missing: Vec<&String> =
                        wanted.iter().filter(|l| !got.contains(l)).collect();
                    let extra: Vec<&String> = got.iter().filter(|l| !wanted.contains(l)).collect();
                    failures.push(format!(
                        "{name} {key} #{seed}: missing {missing:?}, extra {extra:?}"
                    ));
                }
            }
        }
    }
    assert!(total > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn display_fields_set_at_random_are_written_and_read_back() {
    let mut failures = Vec::new();
    let mut total = 0;
    for (name, original) in fixture_models() {
        for seed in 1..=8u64 {
            let mut perturbed = model_from(&project_json_text(&original).expect("saves"));
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            total += perturb(&mut perturbed, ROOT_ID, &mut random);
            let text = match document_text(&perturbed) {
                Ok(text) => text,
                Err(error) => {
                    failures.push(format!("{name} #{seed}: doesn't print: {error}"));
                    continue;
                }
            };
            let checked = check(&text, &perturbed, &[]);
            if !checked.errors.is_empty() {
                let errors: Vec<String> = checked.errors.iter().map(ToString::to_string).collect();
                failures.push(format!(
                    "{name} #{seed}: the text doesn't check: {}",
                    errors.join("; ")
                ));
                continue;
            }
            // Applied to the document it was printed from, and to the one without the fields.
            let mut plain = model_from(&project_json_text(&original).expect("saves"));
            if let Err(error) = apply(&text, &mut plain, &[]) {
                failures.push(format!("{name} #{seed}: {error:?}"));
                continue;
            }
            let (got, wanted) = (display(&plain, ROOT_ID), display(&perturbed, ROOT_ID));
            for (id, wanted) in &wanted {
                if got.get(id) != Some(wanted) {
                    failures.push(format!(
                        "{name} #{seed}: {id} is {:?}, not {wanted}",
                        got.get(id)
                    ));
                    break;
                }
            }
        }
    }
    assert!(total > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn empty() -> GraphModel {
    GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
}

fn applied(model: &mut GraphModel, text: &str) {
    if let Err(error) = apply(text, model, &[]) {
        panic!("{error:?}\n{text}");
    }
}

fn errors(model: &GraphModel, text: &str) -> Vec<String> {
    match compile(text, model, &[]) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

/// Applies `text`, then checks that what it prints is a no-op that prints the same.
fn settles(model: &mut GraphModel, text: &str) -> String {
    applied(model, text);
    let first = document_text(model).expect("prints");
    let before = project_json_text(model).expect("saves");
    let changes: Vec<Value> = compile(&first, model, &[])
        .unwrap_or_else(|e| panic!("{e:?}\n{first}"))
        .commands
        .into_iter()
        .filter(|c| c["kind"] != "jumpToPath")
        .collect();
    assert_eq!(changes, Vec::<Value>::new(), "{first}");
    applied(model, &first);
    assert_eq!(project_json_text(model).expect("saves"), before);
    assert_eq!(document_text(model).expect("prints"), first);
    first
}

fn node_with<'m>(model: &'m GraphModel, label: &str) -> &'m shader_graph::graph::GraphNode {
    model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.data.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no node labelled {label}"))
}

const SHOWN: &str = r#"let x = time().seconds
@label("Doubled") @hide_unlinked_sockets let doubled = x * 2
@label("Wire") @wireless @hide_links(false) let wire = doubled
@label("Tag") @wireless let tag = x
@hide_unlinked_sockets @tint(blue) frame "Frame" "a note" {
  @hide_unlinked_sockets let inside = x + 1
}
@label(input = "Start", output = "End") @hide_unlinked_sockets(input) repeat 3 as i {
  state s: f32 = 0
  s += 1
}
@label("Sink") @hide_unlinked_sockets frag_output(color = vec4f(doubled, wire, tag, 1))
"#;

#[test]
fn each_display_field_is_written_and_read_back() {
    let mut model = empty();
    let text = settles(&mut model, SHOWN);
    for line in [
        "@label(\"Doubled\") @hide_unlinked_sockets let doubled = ",
        "@wireless @hide_links(false) let wire = doubled",
        "@wireless let tag = ",
        "@tint(blue) @hide_unlinked_sockets frame \"Frame\" \"a note\" {",
        "@label(input = \"Start\", output = \"End\") @hide_unlinked_sockets(input) repeat 3 as i {",
        "@label(\"Sink\") @hide_unlinked_sockets frag_output(",
    ] {
        assert!(text.lines().any(|l| l.contains(line)), "{line}\n{text}");
    }
    let nodes = model.project().root().nodes();
    let get = |label: &str| {
        nodes
            .iter()
            .find(|n| n.data.label.as_deref() == Some(label))
    };
    assert_eq!(
        get("Doubled").and_then(|n| n.data.hide_unlinked),
        Some(true)
    );
    assert_eq!(get("Wire").and_then(|n| n.data.hide_links), None);
    assert_eq!(get("Tag").and_then(|n| n.data.hide_links), Some(true));
    assert_eq!(get("Sink").and_then(|n| n.data.hide_unlinked), Some(true));
    let input = nodes
        .iter()
        .find(|n| n.node_type == "repeat-input")
        .expect("zone");
    assert_eq!(input.data.label.as_deref(), Some("Start"));
    assert_eq!(input.data.hide_unlinked, Some(true));
    let output = nodes
        .iter()
        .find(|n| n.node_type == "repeat-output")
        .expect("zone");
    assert_eq!(output.data.label.as_deref(), Some("End"));
    assert_eq!(output.data.hide_unlinked, None);
    let frame = nodes
        .iter()
        .find(|n| n.node_type == LAYOUT_FRAME)
        .expect("frame");
    assert_eq!(frame.data.hide_unlinked, Some(true));
}

#[test]
fn a_group_keeps_them_too() {
    let source = "group shown \"Shown\" {\n  in a: f32\n  @hide_unlinked_sockets let doubled = a * 2\n  @label(\"Wire\") @wireless @hide_links(false) let wire = doubled\n  @hide_unlinked_sockets frame \"Frame\" {\n    let inside = wire + 1\n  }\n  out r = inside\n}\n";
    let built = group_text::build(source).unwrap_or_else(|e| panic!("{e:?}"));
    let entry = &built.entries[0];
    let doc = &entry.definition;
    assert!(
        doc.nodes()
            .iter()
            .any(|n| n.data.hide_unlinked == Some(true))
    );
    let mut project = GraphProject::default();
    project
        .definitions
        .insert_shared(entry.id.clone(), entry.definition.clone());
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": entry.id } }))
            .expect("parses");
    let printed = model.query(&query).expect("answers")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    assert!(
        printed.contains("@hide_unlinked_sockets let mul_value"),
        "{printed}"
    );
    assert!(
        printed.contains("@wireless @hide_links(false) let wire"),
        "{printed}"
    );
    assert!(
        printed.contains("@hide_unlinked_sockets frame \"Frame\""),
        "{printed}"
    );
    let again = group_text::build(&printed).unwrap_or_else(|e| panic!("{e:?}\n{printed}"));
    assert_eq!(again.entries[0].definition, entry.definition);
}

#[test]
fn an_edit_that_leaves_them_out_keeps_them_and_false_clears_them() {
    let mut model = empty();
    settles(&mut model, SHOWN);
    let before = project_json_text(&model).expect("saves");
    // The same text with each attribute taken off by hand keeps what the nodes have.
    let bare = SHOWN
        .replace("@hide_unlinked_sockets(input) ", "")
        .replace("@hide_unlinked_sockets ", "")
        .replace(" @hide_links(false)", "");
    applied(&mut model, &bare);
    assert_eq!(project_json_text(&model).expect("saves"), before);
    // `false` clears, and a clear one comes back.
    let cleared = SHOWN
        .replace(
            "@hide_unlinked_sockets(input) ",
            "@hide_unlinked_sockets(false) ",
        )
        .replace(
            "@label(\"Doubled\") @hide_unlinked_sockets ",
            "@label(\"Doubled\") @hide_unlinked_sockets(false) ",
        )
        .replace("@wireless let tag", "@wireless @hide_links(false) let tag");
    applied(&mut model, &cleared);
    assert_eq!(node_with(&model, "Doubled").data.hide_unlinked, None);
    assert_eq!(node_with(&model, "Tag").data.hide_links, None);
    let nodes = model.project().root().nodes();
    let input = nodes
        .iter()
        .find(|n| n.node_type == "repeat-input")
        .expect("zone");
    assert_eq!(input.data.hide_unlinked, None);
    let text = document_text(&model).expect("prints");
    assert!(
        !text.contains("@label(\"Doubled\") @hide_unlinked_sockets"),
        "{text}"
    );
}

#[test]
fn the_attributes_say_what_they_cannot_take() {
    let model = empty();
    let cases = [
        (
            "let x = time().seconds\n@hide_unlinked_sockets let y = x\n",
            "@hide_unlinked_sockets and @hide_links name a node, and this makes none",
        ),
        (
            "let x = time().seconds\n@hide_links(false) let y = x + 1\n",
            "@hide_links is for a wireless reroute",
        ),
        (
            "let x = time().seconds\n@hide_unlinked_sockets(maybe) let y = x + 1\n",
            "@hide_unlinked_sockets takes no arguments, or false",
        ),
        (
            "@label(\"x\") repeat 2 as i {\n  state s: f32 = 0\n  s += 1\n}\n",
            "a zone has two nodes: @label(input =",
        ),
    ];
    for (text, message) in cases {
        let found = errors(&model, text);
        assert!(
            found.iter().any(|e| e.contains(message)),
            "{message}\n{found:?}\n{text}"
        );
    }
}

#[test]
fn a_frame_with_a_note_and_no_title_states_it_before_the_frame() {
    let mut model = empty();
    let text = settles(
        &mut model,
        "let x = time().seconds\n@tint(red) @note(\"Only a note\") frame {\n  let y = x + 1\n}\nfrag_output(color = vec4f(x, x, x, 1))\n",
    );
    assert!(
        text.contains("@tint(red) @note(\"Only a note\") frame {"),
        "{text}"
    );
    let frame = model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == LAYOUT_FRAME)
        .expect("a frame");
    assert_eq!(frame.data.label, None);
    assert_eq!(frame.data.note.as_deref(), Some("Only a note"));
    let found = errors(&model, "@note(\"n\") frame \"Title\" {\n}\n");
    assert!(
        found
            .iter()
            .any(|e| e.contains("@note is for a frame with no title")),
        "{found:?}"
    );
}

#[test]
fn a_note_a_tint_and_hidden_links_on_a_plain_node_print_and_an_edit_keeps_them() {
    let mut model = empty();
    applied(
        &mut model,
        "let x = time().seconds\nlet y = x + 1\nfrag_output(color = vec4f(y, y, y, 1))\n",
    );
    let ids: Vec<String> = model
        .project()
        .root()
        .nodes()
        .iter()
        .filter(|n| n.node_type == "add" || n.node_type == "time")
        .map(|n| n.id.clone())
        .collect();
    for id in &ids {
        model.update_node_data(id, |d| {
            d.note = Some("stray".to_owned());
            d.tint = Some(FrameTint::ALL[0]);
            d.hide_links = Some(true);
        });
    }
    let text = document_text(&model).expect("a document with them prints");
    let before = project_json_text(&model).expect("saves");
    applied(&mut model, &text);
    assert_eq!(project_json_text(&model).expect("saves"), before);
    // An edit that changes another thing leaves them.
    applied(&mut model, &text.replace("+ 1", "+ 2"));
    for node in model
        .project()
        .root()
        .nodes()
        .iter()
        .filter(|n| ids.contains(&n.id))
    {
        assert_eq!(
            node.data.note.as_deref(),
            Some("stray"),
            "{}",
            node.node_type
        );
        assert_eq!(node.data.tint, Some(FrameTint::ALL[0]));
        assert_eq!(node.data.hide_links, Some(true));
    }
}

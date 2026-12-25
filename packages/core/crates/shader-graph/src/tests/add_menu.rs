//! The add menu's entries for a dragged link: each one the menu offers, found by
//! its label or by search, adds a node through its key alone, as the editor sends
//! it, and that node is linked to the handle the link was dragged from.

use std::collections::BTreeMap;

use serde_json::json;

use super::builders::{declare, model_for, node};
use crate::catalog::{
    AddMenuEntry, Pending, accepts_link, add_entry_connected, add_menu_entries,
    connectable_entries, search_entries, typed_entries,
};
use crate::graph::{Connection, GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphModel, Point};
use crate::types::WgslType;
use crate::zones::{ZoneKind, is_zone_input, is_zone_output};

/// A Declare of `ty` feeding a reroute: the Declare's output and the reroute's
/// input are both handles of type `ty`, which a link can be dragged from.
fn scene(ty: WgslType) -> GraphModel {
    model_for(
        vec![declare("d", ty, &[]), node("r", "reroute")],
        &[("d", "value", "r", "in")],
    )
}

/// The pending link dragged from the Declare's output, or from the reroute's input.
fn pending_of(from_output: bool) -> Pending {
    if from_output {
        Pending {
            node: "d".to_owned(),
            handle: "value".to_owned(),
            from_output,
        }
    } else {
        Pending {
            node: "r".to_owned(),
            handle: "in".to_owned(),
            from_output,
        }
    }
}

/// Adds the entry the way the editor does: its key and the pending link, nothing else.
fn add_by_key(model: &mut GraphModel, key: &str, pending: &Pending) -> Result<String, String> {
    let handle_type = if pending.from_output {
        "source"
    } else {
        "target"
    };
    let applied = model
        .apply_json(
            &json!({
                "kind": "addMenuEntryConnected",
                "args": {
                    "entry": { "key": key },
                    "position": { "x": 0.0, "y": 0.0 },
                    "pending": {
                        "nodeId": pending.node,
                        "handleId": pending.handle,
                        "handleType": handle_type,
                    },
                },
            })
            .to_string(),
        )
        .map_err(|error| format!("\"{key}\" was refused: {error:?}"))?;
    applied
        .result
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("\"{key}\" made no node: {}", applied.result))
}

/// Adds `entry` on a copy of `base`, checks the node is linked to the pending handle
/// with the type its label says.
fn check_added(base: &GraphModel, from_output: bool, entry: &AddMenuEntry) -> Result<(), String> {
    let mut model = base.clone();
    let pending = pending_of(from_output);
    let id = add_by_key(&mut model, &entry.key, &pending)?;
    let created = model
        .active_document()
        .node(&id)
        .ok_or_else(|| format!("\"{}\" made no node", entry.label))?;
    let end = linked_node(model.active_document(), &id, &pending).to_owned();
    // From an output, the new node takes the link; from an input, it feeds it.
    let linked = model.active_document().edges().iter().any(|edge| {
        if pending.from_output {
            edge.source == pending.node
                && edge.source_handle == pending.handle
                && edge.target == end
        } else {
            edge.target == pending.node
                && edge.target_handle == pending.handle
                && edge.source == end
        }
    });
    if !linked {
        return Err(format!("\"{}\" was added but not linked", entry.label));
    }
    let typed = created.data.types.get("declare").copied();
    let label_type = entry
        .label
        .strip_prefix("Declare ")
        .and_then(|name| WgslType::ALL.iter().find(|t| t.id() == name).copied());
    if label_type.is_some() && typed != label_type {
        return Err(format!(
            "\"{}\" made a node of {typed:?}, not {label_type:?}",
            entry.label
        ));
    }
    Ok(())
}

/// Typing an entry's full label finds it, for every entry of the menu.
#[test]
fn typing_every_entrys_full_label_finds_it() {
    let plain = scene(WgslType::F32);
    let menu = add_menu_entries(&plain);
    let failures: Vec<String> = menu
        .iter()
        .filter(|entry| {
            let hits = search_entries(&menu, &entry.label, &|_| true);
            !hits.iter().any(|hit| hit.entry.key == entry.key)
        })
        .map(|entry| format!("typing \"{}\" doesn't find it", entry.label))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_entry_the_menu_offers_for_a_dragged_link_adds_a_linked_node() {
    let mut failures = Vec::new();

    for ty in WgslType::ALL {
        for from_output in [true, false] {
            let model = scene(ty);
            let pending = pending_of(from_output);
            assert_eq!(
                if from_output {
                    model.resolve_output_handle_type(&pending.node, &pending.handle)
                } else {
                    model.resolve_input_type(&pending.node, &pending.handle)
                },
                ty,
                "the pending handle has the type under test"
            );
            let menu = add_menu_entries(&model);
            let offered = connectable_entries(&model, &menu, &pending);
            let accepts = accepts_link(&model, &pending);
            // Each typed variant is found by its full label, as a search with the link finds it.
            let mut found: BTreeMap<String, AddMenuEntry> = BTreeMap::new();
            for entry in &offered {
                found
                    .entry(entry.key.clone())
                    .or_insert_with(|| entry.clone());
                if entry.key.starts_with("node:declare~") {
                    let hits = search_entries(&offered, &entry.label, &accepts);
                    if !hits.iter().any(|hit| hit.entry.key == entry.key) {
                        failures.push(format!(
                            "{ty:?} from_output={from_output}: typing \"{}\" doesn't find it",
                            entry.label
                        ));
                    }
                    for hit in hits {
                        found.entry(hit.entry.key.clone()).or_insert(hit.entry);
                    }
                }
            }
            // Adding by key: every offer for vec3f from an input (a dropped link's menu),
            // and each typed Declare for every type and direction.
            let every = ty == WgslType::Vec3f && !from_output;
            for entry in found.values() {
                if !every && !entry.key.starts_with("node:declare~") {
                    continue;
                }
                if let Err(error) = check_added(&model, from_output, entry) {
                    failures.push(format!("{ty:?} from_output={from_output}: {error}"));
                }
            }
            if !from_output && ty == WgslType::Vec3f {
                let labels: Vec<&str> = offered.iter().map(|e| e.label.as_str()).collect();
                assert!(labels.contains(&"Declare vec3f"), "{labels:?}");
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_key_naming_an_option_the_entry_lacks_adds_nothing() {
    let mut model = scene(WgslType::F32);
    let before = model.active_document().nodes().len();
    let error = model
        .apply_json(
            &json!({
                "kind": "addMenuEntry",
                "args": { "entry": { "key": "node:declare~nope" }, "position": { "x": 0.0, "y": 0.0 } },
            })
            .to_string(),
        )
        .expect_err("an unknown option is refused");
    assert!(format!("{error:?}").contains("nope"), "{error:?}");
    assert_eq!(model.active_document().nodes().len(), before);
}

/// Every handle of every node of the active document, as a link dragged from it.
/// The node a link dragged from `pending` is linked to once `created` is added: a zone's
/// link runs from its paired output when it feeds an input, and from its input when it is fed.
fn linked_node<'a>(doc: &'a GraphDocument, created: &'a str, pending: &Pending) -> &'a str {
    if pending.from_output {
        return created;
    }
    doc.node(created)
        .and_then(crate::zones::paired_output_id)
        .unwrap_or(created)
}

/// Whether adding `entry` for a link dragged from `pending`, on a copy of `model`, makes
/// that link. This is the real add the menu's answers are checked against.
fn links_on(model: &GraphModel, entry: &AddMenuEntry, pending: &Pending) -> bool {
    let mut probe = model.clone();
    let Some(created) = add_entry_connected(&mut probe, entry, Point::default(), pending) else {
        return false;
    };
    let doc = probe.active_document();
    let end = linked_node(doc, &created, pending);
    doc.edges().iter().any(|edge| {
        if pending.from_output {
            edge.source == pending.node
                && edge.source_handle == pending.handle
                && edge.target == end
        } else {
            edge.target == pending.node
                && edge.target_handle == pending.handle
                && edge.source == end
        }
    })
}

#[test]
fn nothing_is_offered_for_a_link_inside_a_locked_group() {
    let mut model = GraphModel::default();
    let entry = crate::library::entries()
        .iter()
        .find(|e| e.id == "std-color")
        .expect("the library has std-color");
    let locked = model
        .add_group_instance(&entry.reference, Point::default())
        .expect("adds");
    model.enter_group(&locked);
    assert!(model.is_locked());
    let node = model
        .active_document()
        .nodes()
        .first()
        .expect("the group has nodes")
        .id
        .clone();
    let pending = Pending {
        node,
        handle: "out".to_owned(),
        from_output: true,
    };
    let menu = add_menu_entries(&model);
    assert!(connectable_entries(&model, &menu, &pending).is_empty());
    assert!(menu.iter().all(|e| !links_on(&model, e, &pending)));
}

fn every_pending(model: &GraphModel) -> Vec<Pending> {
    let mut pendings = Vec::new();
    for node in model.active_document().nodes() {
        for input in model.resolve_node_inputs(&node.id) {
            pendings.push(Pending {
                node: node.id.clone(),
                handle: input.id,
                from_output: false,
            });
        }
        for output in model.resolve_node_outputs(&node.id) {
            pendings.push(Pending {
                node: node.id.clone(),
                handle: output.id,
                from_output: true,
            });
        }
    }
    pendings
}

/// The entries that differ between the menu's answer and the real add on the model
/// itself, for every entry and every typed variant of it.
fn answers_that_differ(model: &GraphModel, pending: &Pending) -> Vec<String> {
    let menu = add_menu_entries(model);
    let mut candidates = Vec::new();
    for entry in &menu {
        candidates.push(entry.clone());
        candidates.extend(typed_entries(model, entry, pending));
    }
    candidates
        .iter()
        .filter_map(|entry| {
            let fast = accepts_link(model, pending)(entry);
            let real = links_on(model, entry, pending);
            (fast != real).then(|| {
                format!(
                    "{} from {} {}: menu {fast}, add {real}",
                    entry.key, pending.node, pending.handle
                )
            })
        })
        .collect()
}

/// A model with one body per zone of `kinds`, each zone fed from the one before it, and
/// the body of the innermost one fed by the root's time node.
fn zoned(kinds: &[ZoneKind]) -> GraphModel {
    let mut model = model_for(vec![node("t", "time")], &[]);
    let mut feed: Option<(String, String)> = None;
    for kind in kinds {
        let zone = model
            .create_zone(*kind, Point::default())
            .expect("zone created");
        let output = model.zone_nodes(&zone).expect("paired").output.id;
        let item = model.zone_items_of(&zone)[0].id.clone();
        if let Some((outer, outer_item)) = feed.take() {
            assert!(model.connect(Connection::new(
                outer,
                outer_item,
                zone.as_str(),
                item.as_str()
            )));
        }
        let body = model.add_node("sin", Point::default()).expect("body added");
        assert!(model.connect(Connection::new(
            zone.as_str(),
            item.as_str(),
            body.as_str(),
            "e"
        )));
        assert!(model.connect(Connection::new(
            body.as_str(),
            "result",
            output.as_str(),
            item.as_str()
        )));
        feed = Some((zone, item));
    }
    model
}

/// The entries that differ for the handles of `pending`'s nodes, as the real add
/// links them, in a model of `kinds`: from the nodes inside the zones.
fn zone_case(kinds: &[ZoneKind], boundaries: bool) {
    let model = zoned(kinds);
    let differ: Vec<String> = every_pending(&model)
        .iter()
        .filter(|pending| boundaries || !is_boundary_node(&model, &pending.node))
        .flat_map(|pending| answers_that_differ(&model, pending))
        .collect();
    assert!(differ.is_empty(), "{kinds:?}:\n{}", differ.join("\n"));
}

#[test]
fn links_from_a_repeat_zones_nodes_are_offered_as_the_real_add_links_them() {
    zone_case(&[ZoneKind::Repeat], true);
}

#[test]
fn links_from_a_simulation_zones_nodes_are_offered_as_the_real_add_links_them() {
    zone_case(&[ZoneKind::Simulation], false);
}

#[test]
fn links_from_a_passes_zones_nodes_are_offered_as_the_real_add_links_them() {
    zone_case(&[ZoneKind::Passes], false);
}

#[test]
fn links_from_a_compute_zones_nodes_are_offered_as_the_real_add_links_them() {
    zone_case(&[ZoneKind::Compute], false);
}

#[test]
fn links_from_nested_zones_nodes_are_offered_as_the_real_add_links_them() {
    zone_case(&[ZoneKind::Repeat, ZoneKind::Simulation], false);
}

/// Whether the node is a zone or group boundary.
fn is_boundary_node(model: &GraphModel, node: &str) -> bool {
    model.active_document().node(node).is_some_and(|n| {
        is_zone_input(&n.node_type)
            || is_zone_output(&n.node_type)
            || n.node_type == GROUP_INPUT
            || n.node_type == GROUP_OUTPUT
    })
}

#[test]
fn links_from_the_demo_and_from_an_entered_group_are_offered_as_the_real_add_links_them() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../fixtures/perf/demo.json"
    ))
    .expect("the demo fixture");
    let project: crate::graph::GraphProject = serde_json::from_str(&text).expect("a project");
    let mut model = GraphModel::new(project);
    let mut differ = Vec::new();
    for edge in model
        .active_document()
        .edges()
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
    {
        for pending in [
            Pending {
                node: edge.source.clone(),
                handle: edge.source_handle.clone(),
                from_output: true,
            },
            Pending {
                node: edge.target.clone(),
                handle: edge.target_handle.clone(),
                from_output: false,
            },
        ] {
            differ.extend(answers_that_differ(&model, &pending));
        }
    }
    let group = model
        .active_document()
        .nodes()
        .iter()
        .find(|n| n.definition_ref().is_some())
        .map(|n| n.id.clone())
        .expect("the demo has a group");
    model.enter_group(&group);
    for pending in every_pending(&model).iter().take(2) {
        differ.extend(answers_that_differ(&model, pending));
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

#[test]
fn an_edit_after_an_offer_keeps_its_answers_true() {
    let mut model = zoned(&[ZoneKind::Repeat]);
    let pendings: Vec<Pending> = every_pending(&model)
        .into_iter()
        .filter(|pending| !is_boundary_node(&model, &pending.node))
        .collect();
    for pending in &pendings {
        answers_that_differ(&model, pending);
    }
    let node = model.add_node("sin", Point::default()).expect("added");
    assert!(model.connect(Connection::new("t", "seconds", node.as_str(), "e")));
    let differ: Vec<String> = pendings
        .iter()
        .flat_map(|pending| answers_that_differ(&model, pending))
        .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

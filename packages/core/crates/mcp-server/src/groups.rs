//! Group bundles (`.wggroups`): the open project's groups listed, a selection
//! exported to a bundle file, and a bundle's groups imported into the project.
//! The core reads, packs and imports them; this forwards and reports.

use std::fs;
use std::path::Path;

use serde_json::json;
use shader_graph::assets::{self, Asset, BundleKind};
use shader_graph::graph::{
    BatchOp, Command, GraphModel, GroupEntry, GroupsFile, ROOT_ID, read_groups,
};
use shader_graph::library::is_library_ref;

use crate::session::Loaded;

/// One line per group: its id, label, node count, and the groups it nests.
fn line(id: &str, label: Option<&str>, nodes: usize, nests: &[String]) -> String {
    let mut text = format!("{id} \"{}\" ({nodes} node(s))", label.unwrap_or("Group"));
    if !nests.is_empty() {
        text.push_str(&format!(", nests {}", nests.join(", ")));
    }
    text
}

pub fn list_open(model: &GraphModel) -> Result<String, String> {
    let project = model.project();
    let lines: Vec<String> = project
        .definitions
        .iter()
        .filter(|(key, _)| key.as_str() != ROOT_ID && !is_library_ref(key))
        .map(|(key, doc)| {
            let nests: Vec<String> = doc.group_refs().map(str::to_owned).collect();
            line(key, doc.label.as_deref(), doc.nodes().len(), &nests)
        })
        .collect();
    if lines.is_empty() {
        return Ok("the open project has no groups".to_owned());
    }
    Ok(format!("{} group(s):\n{}", lines.len(), lines.join("\n")))
}

pub fn list_bundle(bytes: &[u8]) -> Result<String, String> {
    let bundle = read_groups(bytes)
        .map_err(|e| format!("This isn't a readable groups bundle: {e}. Pass a .wggroups file."))?;
    let lines: Vec<String> = bundle
        .file
        .groups
        .iter()
        .map(|group| {
            line(
                &group.id,
                Some(&group.label),
                group.definition.nodes().len(),
                &group.dependencies,
            )
        })
        .collect();
    Ok(format!("{} group(s):\n{}", lines.len(), lines.join("\n")))
}

/// Writes the groups `ids` of the open project, with the user groups they
/// nest and the assets they read, as a `.wggroups` bundle at `out`.
pub fn export(loaded: &Loaded, ids: &[String], out: &Path) -> Result<String, String> {
    if out.extension().is_none_or(|ext| ext != "wggroups") {
        return Err(format!(
            "{} doesn't end in .wggroups. Give a path such as \"my-groups.wggroups\".",
            out.display()
        ));
    }
    if ids.is_empty() {
        return Err("Pass the ids of the groups to export, as groups_list shows them.".to_owned());
    }
    let project = loaded.model.project();
    let mut groups: Vec<GroupEntry> = Vec::new();
    let mut assets: Vec<Asset> = Vec::new();
    for id in ids {
        if id == ROOT_ID {
            return Err("The root isn't a group; export the groups inside it.".to_owned());
        }
        if is_library_ref(id) {
            return Err(format!(
                "\"{id}\" is a standard library group. It's in the library already, so only the open project's groups can be exported."
            ));
        }
        if project.document(id).is_none() {
            return Err(format!(
                "There is no group \"{id}\" in the open project. groups_list shows the ids."
            ));
        }
        let export = loaded
            .model
            .export_group(id)
            .ok_or_else(|| format!("The group \"{id}\" couldn't be exported."))?;
        let file: GroupsFile = serde_json::from_str(&export.json)
            .map_err(|e| format!("The group \"{id}\" couldn't be read back: {e}"))?;
        for group in file.groups {
            if !groups.iter().any(|g| g.id == group.id) {
                groups.push(group);
            }
        }
        for asset in export.assets {
            if !assets.iter().any(|a| a.id() == asset.id()) {
                assets.push(asset);
            }
        }
    }

    let mut files: Vec<(&str, &[u8])> = Vec::new();
    for asset in &assets {
        let data = loaded.files.get(asset.file()).ok_or_else(|| {
            format!(
                "The asset \"{}\" has no file loaded, so the bundle can't include it. Open the bundle or the folder that holds {}.",
                asset.id(),
                asset.file()
            )
        })?;
        files.push((asset.file(), data.as_slice()));
    }
    let count = groups.len();
    let json = serde_json::to_string_pretty(&GroupsFile {
        groups,
        assets: assets.clone(),
    })
    .map_err(|e| e.to_string())?;
    let bytes = assets::pack_bundle(BundleKind::Groups, &json, files).map_err(|e| e.to_string())?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
    }
    fs::write(out, &bytes).map_err(|e| format!("Can't write {}: {e}", out.display()))?;
    Ok(format!(
        "exported {count} group(s) and {} asset(s) to {}",
        assets.len(),
        out.display()
    ))
}

/// Imports the groups of a bundle's bytes into the open project as one undo step.
/// Nothing is imported when a group can't be.
pub fn import(loaded: &mut Loaded, bytes: &[u8]) -> Result<String, String> {
    let bundle = read_groups(bytes)
        .map_err(|e| format!("This isn't a readable groups bundle: {e}. Pass a .wggroups file."))?;
    let file = serde_json::to_value(&bundle.file).map_err(|e| e.to_string())?;
    let op = BatchOp {
        name: None,
        command: json!({ "kind": "importGroups", "args": { "files": [file] } }),
    };
    let applied = loaded
        .model
        .apply(&Command::Batch {
            ops: vec![op],
            dry_run: None,
        })
        .map_err(|e| format!("The groups weren't imported: {e}. Nothing was imported."))?;
    let outcome = &applied.result["results"][0];
    if outcome["ok"] != true {
        return Err(format!(
            "The groups weren't imported: {}. Nothing was imported.",
            outcome["error"]
        ));
    }
    let value = &outcome["value"];
    for entry in value["added"].as_array().into_iter().flatten() {
        let id = entry["asset"]["id"].as_str().unwrap_or_default();
        let path = entry["source"]["path"].as_str().unwrap_or_default();
        let Some(data) = bundle.files.get(path) else {
            continue;
        };
        let Some(asset) = loaded.model.project().assets.iter().find(|a| a.id() == id) else {
            continue;
        };
        let name = asset.file().to_owned();
        loaded.files.insert(name, data.clone());
    }

    let missing: Vec<String> = value["missing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_owned))
        .collect();
    let altered: Vec<&str> = bundle.altered.iter().map(Asset::id).collect();
    let mut text = format!(
        "imported {} group(s); {} asset(s) added",
        value["imported"],
        value["added"].as_array().map_or(0, Vec::len)
    );
    if !missing.is_empty() {
        text.push_str(&format!("\nmissing dependencies: {}", missing.join("; ")));
    }
    if !altered.is_empty() {
        text.push_str(&format!(
            "\nleft out, their files don't match their hashes: {}",
            altered.join(", ")
        ));
    }
    Ok(text)
}

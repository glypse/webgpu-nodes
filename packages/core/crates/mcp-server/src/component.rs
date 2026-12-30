//! The component export: the open project as the editor's export writes it,
//! into a folder. The core makes every file (`project.bin`, the element and
//! the framework wrapper); this writes them, the assets' files beside them,
//! and a `manifest.json`. An inline export needs the player's bundle, which
//! only the editor's build has, so it's refused here, as is a project that
//! tracks: its points are the editor's analysis.

use std::borrow::Cow;
use std::fs;
use std::path::Path;

use base64::Engine as _;
use serde_json::json;
use shader_graph::export::{ExportContents, ExportMode, ExportOptions};

use crate::session::Loaded;

pub fn write(
    loaded: &Loaded,
    out_dir: &Path,
    options: &ExportOptions,
    overwrite: bool,
) -> Result<String, String> {
    if options.mode == ExportMode::Inline {
        return Err(
            "An inline export carries the player's bundle, which the editor builds with `player:build-inline`. The MCP server doesn't have that bundle, so use mode \"npm\", which imports the player from its package."
                .to_owned(),
        );
    }
    if out_dir.exists() && !out_dir.is_dir() {
        return Err(format!(
            "{} exists and isn't a folder. Pass a folder to write the export into.",
            out_dir.display()
        ));
    }
    let exported = loaded
        .model
        .export_project(options)
        .map_err(|e| e.to_string())?;
    if exported.player.is_some() {
        return Err("The export needs the player's bundle, which the MCP server doesn't have. Use mode \"npm\".".to_owned());
    }
    if exported.tracking.is_some() {
        return Err("This project tracks something: its points come from the editor's analysis, which the MCP server can't make, so the component would lack them. Export it from the editor.".to_owned());
    }

    let mut writes: Vec<(String, Cow<'_, [u8]>)> = Vec::new();
    for file in &exported.files {
        let bytes = match &file.contents {
            ExportContents::Text { text } => Cow::Owned(text.clone().into_bytes()),
            ExportContents::Base64 { base64 } => Cow::Owned(
                base64::engine::general_purpose::STANDARD
                    .decode(base64)
                    .map_err(|e| format!("{} isn't base64: {e}", file.path))?,
            ),
        };
        writes.push((file.path.clone(), bytes));
    }

    let project = loaded.model.project();
    for asset in &exported.assets {
        let source = project
            .assets
            .iter()
            .find(|a| a.id() == asset.id)
            .ok_or_else(|| {
                format!(
                    "The export reads the asset \"{}\", which the project lacks.",
                    asset.id
                )
            })?;
        let data = loaded.files.get(source.file()).ok_or_else(|| {
            format!(
                "The asset \"{}\" has no file loaded, so the export can't include it. Open the bundle or the folder that holds {}.",
                asset.id,
                source.file()
            )
        })?;
        writes.push((
            format!("assets/{}", asset.file),
            Cow::Borrowed(data.as_slice()),
        ));
    }

    let mut names: Vec<&str> = writes.iter().map(|(path, _)| path.as_str()).collect();
    names.push("manifest.json");
    let manifest = json!({
        "tag": options.tag,
        "renderers": serde_json::to_value(&options.renderers).map_err(|e| e.to_string())?,
        "language": serde_json::to_value(options.language).map_err(|e| e.to_string())?,
        "mode": serde_json::to_value(options.mode).map_err(|e| e.to_string())?,
        "framework": serde_json::to_value(options.framework).map_err(|e| e.to_string())?,
        "files": names,
        "assets": exported.assets,
    });
    let manifest_text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    writes.push((
        "manifest.json".to_owned(),
        Cow::Owned(manifest_text.into_bytes()),
    ));

    // A folder an earlier export wrote is refreshed; a file of anyone else's in the way is kept
    // unless `overwrite` says otherwise.
    if !overwrite && !out_dir.join("manifest.json").is_file() {
        let taken = writes
            .iter()
            .map(|(path, _)| out_dir.join(path))
            .find(|file| file.exists());
        if let Some(file) = taken {
            return Err(format!(
                "{} exists and wasn't written by an export. Pass `overwrite: true` to replace it.",
                file.display()
            ));
        }
    }

    for (path, bytes) in &writes {
        let file = out_dir.join(path);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
        }
        fs::write(&file, bytes).map_err(|e| format!("Can't write {}: {e}", file.display()))?;
    }

    let listed: Vec<&str> = writes.iter().map(|(path, _)| path.as_str()).collect();
    Ok(format!(
        "exported \"{}\" to {}: {} file(s), {} asset(s)\n{}",
        options.tag,
        out_dir.display(),
        listed.len(),
        exported.assets.len(),
        listed.join("\n")
    ))
}

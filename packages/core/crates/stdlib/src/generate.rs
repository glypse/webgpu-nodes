//! The `.wgn` source of a generated group: its description in Rust, printed.
//! Numbers a formula computes are written into the source this way, so a
//! change to the formula shows as a change to the checked-in file.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use shader_graph::graph::group_text::{GroupMeta, group_as_text};
use shader_graph::library;

use crate::build::{describe, library_group};
use crate::builder::GroupSpec;
use crate::source;

/// The text of the group `spec` describes.
pub fn text(spec: &GroupSpec) -> Result<String> {
    let finished = describe(spec, &library_group).map_err(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        anyhow::anyhow!("{}: {}", spec.id, lines.join("; "))
    })?;
    let definition = finished.document;
    let aliases: Vec<String> = spec.aliases.iter().map(|a| (*a).to_owned()).collect();
    let section: Vec<String> = spec.section.iter().map(|s| (*s).to_owned()).collect();
    let meta = GroupMeta {
        id: spec.id,
        label: spec.name,
        category: spec.category,
        aliases: &aliases,
        section: &section,
        search_section: spec.search_section,
    };
    let body = group_as_text(
        &meta,
        &definition,
        &|r: &str| library::entry_for_ref(r).map(|e| e.definition().as_ref()),
        Default::default(),
        &[],
    )
    .map_err(|message| anyhow::anyhow!("{}: {message}", spec.id))?;
    Ok(format!("{HEADER}{body}"))
}

/// The first line of every generated source.
pub const HEADER: &str = "// Generated from its description in crates/stdlib/src/groups: change that, then regenerate.\n";

/// The checked-in source of `id`, found by its file name under `groups/`.
pub fn source_path(id: &str) -> Result<PathBuf> {
    let found: Vec<PathBuf> = source::files(&source::root())?
        .into_iter()
        .filter(|p| p.file_stem().is_some_and(|s| s == id))
        .collect();
    match found.as_slice() {
        [path] => Ok(path.clone()),
        _ => bail!("{id} has {} source files", found.len()),
    }
}

/// Writes the source of each of `specs`, as `text` gives it.
pub fn write(specs: &[GroupSpec]) -> Result<()> {
    for spec in specs {
        let path = source_path(spec.id)?;
        let text = text(spec)?;
        fs::write(&path, text).with_context(|| path.display().to_string())?;
    }
    Ok(())
}
